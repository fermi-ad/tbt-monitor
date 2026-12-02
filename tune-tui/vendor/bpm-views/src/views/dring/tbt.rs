//! The turn-by-turn view: a picker of up to 8 BPMs on the left
//! (`tbt_picker.rs`); on the right the pane row (`ops/panes.rs`) and the panes
//! that are on, stacked: position and intensity on one turn axis, the
//! spectrum (`tbt_fft.rs`), the tune waterfall; a legend below.

use super::state::DringState;
use super::tbt_fft::{fft_cell, fft_plot};
use super::tbt_layout::{TbtLayout, FFT_NO_ROOM};
use super::tbt_picker::{picker, trace_cells};
use super::ui::{fg, put};
use super::Ui;
use crate::theme;
use crate::widgets::dense_plot::{render_empty, DensePlot, DenseTrace, XAxis};
use crate::widgets::plot::fade;
use bpm_registry::dring::bpm_at;
use bpm_registry::dring::tbt::{turn_stats, MAX_TRACES};
use ratatui::layout::Rect;
use ratatui::Frame;

const PICKER_WIDTH: u16 = 44;

pub fn render(s: &mut DringState, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    let left = PICKER_WIDTH.min(area.width / 3).max(area.width.min(24));
    let picker_area = Rect {
        width: left,
        ..area
    };
    let right = Rect {
        x: area.x + left,
        width: area.width - left,
        ..area
    };
    picker(s, ui, frame, picker_area);
    let l = TbtLayout::new(s, right);
    let on_row = super::ops::panes::pane_row(s, &mut ui.hits, frame, l.row);
    if l.arm.height > 0 {
        super::ops::arm_row::render(s, &mut ui.hits, frame, l.arm);
    }
    turn_plots(s, frame, l.pos, l.int);
    if s.fft.on {
        s.refresh_spectra();
        fft_plot(s, ui, frame, l.fft);
    }
    if s.ops.fall.on {
        super::ops::fall::render(s, &mut ui.hits, frame, l.fall, on_row);
    }
    if let Some(r) = l.note {
        put(frame, r.x, r.y, r.width, FFT_NO_ROOM, fg(theme::DIM));
    }
    legend(s, ui, frame, l.legend);
}

fn turn_plots(s: &mut DringState, frame: &mut Frame, pos_area: Rect, int_area: Rect) {
    let x_auto = s.turn_axis();
    let mut pos_state = std::mem::take(&mut s.pos_plot);
    let mut int_state = std::mem::take(&mut s.int_plot);
    {
        let st = &*s;
        let traces = st.tbt.traces();
        let empty = Vec::new();
        let test = st.test_mode_on();
        let expected_pos = if test {
            st.expected("EXPECTED_POSITION")
        } else {
            Vec::new()
        };
        let expected_int = if test {
            st.expected("EXPECTED_INTENSITY")
        } else {
            Vec::new()
        };
        let mut exp_p = Vec::new();
        let mut exp_i = Vec::new();
        if test {
            for &(i, _) in traces {
                let n = st.turns(i).map_or(0, |d| d.position.len());
                exp_p.push(vec![expected_pos.get(i).copied().unwrap_or(f64::NAN); n]);
                exp_i.push(vec![expected_int.get(i).copied().unwrap_or(f64::NAN); n]);
            }
        }
        let mut p_traces = Vec::new();
        let mut i_traces = Vec::new();
        let mut unmasked = Vec::new();
        for (k, &(i, slot)) in traces.iter().enumerate() {
            let c = theme::wave_color(slot);
            let name = bpm_at(i);
            let d = st.turns(i);
            p_traces.push(DenseTrace::line(name, c, d.map_or(&empty, |d| &d.position)).unit(" mm"));
            i_traces.push(DenseTrace::bars(
                name,
                fade(c, 0.6),
                d.map_or(&empty, |d| &d.intensity),
            ));
            if d.is_some_and(|d| !d.masked && !d.position.is_empty()) {
                unmasked.push(name);
            }
            if test {
                p_traces.push(DenseTrace::line("", theme::WARN, &exp_p[k]).quiet());
                i_traces.push(DenseTrace::line("", theme::WARN, &exp_i[k]).quiet());
            }
        }
        if traces.is_empty() {
            let hint = "Tick up to 8 BPMs on the left \u{b7} no-beam turns have no position, only intensity \u{b7} Esc returns to the overview";
            let (first, second) = if pos_area.height > 0 {
                (pos_area, int_area)
            } else {
                (int_area, pos_area)
            };
            let titles = if pos_area.height > 0 {
                ("TBT position (0/8)", "TBT intensity")
            } else {
                ("TBT intensity", "")
            };
            if first.height > 0 {
                render_empty(frame, first, titles.0, hint);
            }
            if second.height > 0 {
                render_empty(frame, second, titles.1, "");
            }
        } else {
            let mut badges = Vec::new();
            if !unmasked.is_empty() {
                badges.push((format!("not masked: {}", unmasked.join(" ")), theme::WARN));
            }
            if let Some(n) = &st.tbt.notice {
                badges.push((n.clone(), theme::WARN));
            }
            let lone = (traces.len() == 1).then(|| theme::wave_color(traces[0].1));
            let title = format!("TBT position ({}/{MAX_TRACES})", traces.len());
            if pos_area.height > 0 {
                pos_state.render(
                    frame,
                    pos_area,
                    &DensePlot {
                        title,
                        title_color: theme::FG,
                        badges,
                        traces: p_traces,
                        x_auto,
                        x_axis: XAxis::Index,
                        highlight: None,
                        scale_color: lone,
                    },
                );
            }
            if int_area.height > 0 {
                int_state.render(
                    frame,
                    int_area,
                    &DensePlot {
                        title: "TBT intensity".into(),
                        title_color: theme::FG,
                        badges: vec![],
                        traces: i_traces,
                        x_auto,
                        x_axis: XAxis::Index,
                        highlight: None,
                        scale_color: lone,
                    },
                );
            }
        }
    }
    s.pos_plot = pos_state;
    s.int_plot = int_state;
}

fn legend(s: &DringState, _ui: &mut Ui, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let fft = s.fft.on;
    let tail = if fft { "peak" } else { "state" };
    let head = format!(
        "{:<6} {:>8} {:>8} {:>8} {:>8} {:>13} {:>6}  {tail}",
        "BPM", "mean", "rms", "min", "max", "beam", "age"
    );
    put(frame, area.x, area.y, area.width, &head, fg(theme::DIM));
    let f3 = |v: Option<f64>| v.map_or("\u{2014}".to_string(), |x| format!("{x:.3}"));
    for (k, &(i, slot)) in s.tbt.traces().iter().enumerate() {
        let y = area.y + 1 + k as u16;
        if y >= area.y + area.height {
            break;
        }
        let stats = s.turns(i).and_then(turn_stats);
        let (beam, age, state, c) = trace_cells(s, i, true);
        let text = format!(
            "{:<6} {:>8} {:>8} {:>8} {:>8} {:>13} {:>6}  ",
            bpm_at(i),
            f3(stats.as_ref().map(|t| t.mean)),
            f3(stats.as_ref().map(|t| t.rms)),
            f3(stats.as_ref().map(|t| t.min)),
            f3(stats.as_ref().map(|t| t.max)),
            beam,
            age
        );
        let used = put(
            frame,
            area.x,
            y,
            area.width,
            &text,
            fg(theme::wave_color(slot)),
        );
        let room = area.width.saturating_sub(used);
        if fft && !s.held_back(i) {
            put(
                frame,
                area.x + used,
                y,
                room,
                &fft_cell(s, i),
                fg(theme::FG),
            );
        } else {
            put(frame, area.x + used, y, room, &state, fg(c));
        }
    }
}
