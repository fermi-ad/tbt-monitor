//! The overview: node grid, its definitions, the BPM table, the orbit summary and
//! the H and V orbit plots.

use super::state::DringState;
use super::ui::{chip, fg, put, Hits, Tone};
use super::{Action, Ui};
use crate::theme;
use crate::widgets::dense_plot::{DensePlot, DenseTrace, XAxis};
use bpm_registry::dring::listing::visible_rows;
use bpm_registry::dring::orbit::{OrbitState, PosKind};
use bpm_registry::dring::orbit_order;
use bpm_registry::dring::status::{
    fmt_clock_utc, hb_health, ms_text, node_acq_health, num_text, pair_text, seen_change_text,
    since_seen_change, NodeStack, ACQ_OK_WITHIN, STATUS_ROWS,
};
use bpm_registry::dring::tbt::series_stats;
use bpm_registry::dring::test_mode::BpmVerdict;
use bpm_registry::dring::{
    bpm_at, bpm_pv, channel_of, house_of, house_of_node, node_index_of, node_pv, plane_of, HOUSES,
    NODES, NODE_BPMS, ROTATED,
};
use bpm_registry::Plane;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;

const GRID_LABEL: u16 = 8;
const DEFS_MIN: u16 = 44;
const DEFS_TWO_COLUMNS: u16 = 72;
const TABLE_WIDTH: u16 = 62;

pub fn render(s: &mut DringState, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    let test = s.test_mode_on();
    let grid_h = (STATUS_ROWS.len() as u16 + 3 + u16::from(test)).min(area.height);
    let grid_area = Rect {
        height: grid_h,
        ..area
    };
    let rest = Rect {
        y: area.y + grid_h,
        height: area.height - grid_h,
        ..area
    };
    status_pane(s, &mut ui.hits, frame, grid_area);
    let table_w = TABLE_WIDTH.min(rest.width.saturating_sub(24).max(rest.width / 2));
    let table_area = Rect {
        width: table_w,
        ..rest
    };
    let right = Rect {
        x: rest.x + table_w,
        width: rest.width - table_w,
        ..rest
    };
    table(s, ui, frame, table_area);
    orbit_side(s, frame, right);
}

fn dot(frame: &mut Frame, x: u16, y: u16, c: Color) {
    put(frame, x, y, 1, "\u{25cf}", fg(c));
}

fn status_pane(s: &DringState, hits: &mut Hits, frame: &mut Frame, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(fg(theme::DIM))
        .title(ratatui::text::Span::styled(" Nodes ", fg(theme::FG)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    // Copy, at the right of the title row, clear of the Grid/Defs switch.
    let copy_x = (area.x + area.width).saturating_sub(1 + 6);
    if copy_x >= area.x + 24 {
        let action = Action::Ops(super::ops::OpsAction::CopyGrid);
        let right = area.x + area.width - 1;
        chip(
            frame,
            hits,
            copy_x,
            area.y,
            right,
            "Copy",
            Tone::Plain,
            action,
        );
    }
    if inner.width < 20 || inner.height < 2 {
        return;
    }
    let (cw, free) = grid_columns(inner.width);
    let grid_w = GRID_LABEL + 5 + 30 * cw;
    let show_defs = free >= DEFS_MIN;
    let tabbed = !show_defs && s.defs_tab;
    if tabbed {
        defs(s, frame, inner);
    } else {
        grid(
            s,
            hits,
            frame,
            Rect {
                width: grid_w.min(inner.width),
                ..inner
            },
            cw,
        );
    }
    if show_defs {
        let d = Rect {
            x: inner.x + grid_w + 1,
            width: free,
            ..inner
        };
        defs(s, frame, d);
    } else {
        // Too narrow for both: a small switch in the pane's top border.
        let (x, y) = (area.x + 9, area.y);
        let right = area.x + area.width;
        let n = chip(
            frame,
            hits,
            x,
            y,
            right,
            "Grid",
            if tabbed { Tone::Plain } else { Tone::On },
            Action::Defs(false),
        );
        chip(
            frame,
            hits,
            n,
            y,
            right,
            "Defs",
            if tabbed { Tone::On } else { Tone::Plain },
            Action::Defs(true),
        );
    }
}

/// `(cell width, columns left for the definitions)`: the widest cells that still
/// leave the definitions room for two columns, else one, else whatever fits.
pub fn grid_columns(width: u16) -> (u16, u16) {
    let left = |cw: u16| width.saturating_sub(GRID_LABEL + 5 + 30 * cw + 1);
    let fit = (width.saturating_sub(GRID_LABEL + 5) / 30).clamp(1, 4);
    let cw = (2..=fit)
        .rev()
        .find(|c| left(*c) >= DEFS_TWO_COLUMNS)
        .or_else(|| (2..=fit).rev().find(|c| left(*c) >= DEFS_MIN))
        .unwrap_or(fit);
    (cw, left(cw))
}

fn column_x(inner: Rect, cw: u16, n: usize) -> u16 {
    inner.x + GRID_LABEL + n as u16 * cw + (n / 5) as u16
}

fn grid(s: &DringState, hits: &mut Hits, frame: &mut Frame, inner: Rect, cw: u16) {
    let bottom = inner.y + inner.height;
    let label = fg(theme::DIM);
    let test = s.test_mode_on();
    let verdicts = if test { s.bpm_verdicts() } else { Vec::new() };
    // An idle ring, or an orbit with no beam anywhere, is a state: dim, not red.
    let idle = super::ops::ring_idle(s);
    let any_beam = (0..NODES.len()).any(|n| s.orbit.node_beam(n).is_some_and(|k| k > 0));
    for (n, name) in NODES.iter().enumerate() {
        let x = column_x(inner, cw, n);
        if x + cw > inner.x + inner.width {
            break;
        }
        let selected = n == s.node;
        let head = if selected {
            Style::default()
                .fg(theme::INK)
                .bg(theme::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            fg(theme::FG)
        };
        let short = name.trim_start_matches("digit");
        put(frame, x, inner.y, cw, short, head);
        hits.push((Rect::new(x, inner.y, cw, inner.height), Action::Node(n)));
        let mut y = inner.y + 1;
        let hb = hb_health(s.node_since_beat(n));
        dot(frame, x, y, theme::health_color(hb));
        y += 1;
        let acq = since_seen_change(
            s.feed.seen(&node_pv(name, "LAST_TRIGGER_TIME")),
            s.now,
            ACQ_OK_WITHIN,
        );
        if y < bottom {
            dot(frame, x, y, theme::health_color(node_acq_health(acq, idle)));
        }
        y += 1;
        let stack = s.node_stack(n);
        let stk = match stack {
            NodeStack::Ours => theme::OK,
            NodeStack::Legacy => theme::WARN,
            NodeStack::Unknown => theme::DIM,
        };
        if y < bottom {
            put(frame, x, y, cw, stack.short(), fg(stk));
        }
        y += 1;
        for leaf in ["READOUT_TIME", "PROCESSING_TIME"] {
            if y < bottom {
                put(
                    frame,
                    x,
                    y,
                    cw,
                    &ms_text(s.feed.int(&node_pv(name, leaf))),
                    fg(theme::FG),
                );
            }
            y += 1;
        }
        if y < bottom {
            let (text, c) = match s.orbit.node_beam(n) {
                Some(0) if !any_beam => ("0".to_string(), theme::DIM),
                Some(0) => ("0".to_string(), theme::ALERT),
                Some(k) if k < 4 => (k.to_string(), theme::WARN),
                Some(k) => (k.to_string(), theme::OK),
                None => ("\u{2014}".to_string(), theme::DIM),
            };
            put(frame, x, y, cw, &text, fg(c));
        }
        y += 1;
        if test && y < bottom {
            let v = &verdicts[n * 4..n * 4 + 4];
            let c = if v.contains(&BpmVerdict::Fail) {
                Some(theme::ALERT)
            } else if v.contains(&BpmVerdict::Pass) {
                Some(theme::OK)
            } else {
                None
            };
            if let Some(c) = c {
                dot(frame, x, y, c);
            }
        }
    }
    for (i, r) in STATUS_ROWS.iter().enumerate() {
        let y = inner.y + 1 + i as u16;
        if y < bottom {
            put(frame, inner.x, y, GRID_LABEL, r, label);
        }
    }
    let y = inner.y + 1 + STATUS_ROWS.len() as u16;
    if test && y < bottom {
        put(frame, inner.x, y, GRID_LABEL, "TEST", label);
    }
}

/// The selected node in words: the status on the left, each BPM's gain and delay
/// on the right when there is room.
fn defs(s: &DringState, frame: &mut Frame, area: Rect) {
    let n = s.node;
    let name = NODES[n];
    let pv = |l: &str| node_pv(name, l);
    let feed = &s.feed;
    let dash = || "\u{2014}".to_string();
    let title = format!(
        "{name} \u{b7} house {} \u{b7} {}",
        house_of_node(n),
        NODE_BPMS[n].join(" ")
    );
    put(frame, area.x, area.y, area.width, &title, fg(theme::ACCENT));
    let stack = s.node_stack(n);
    let beat = feed
        .int(&pv("CONTROLLER_HEARTBEAT"))
        .map_or_else(dash, |v| match stack {
            NodeStack::Legacy => format!("ping {v} \u{b5}s"),
            _ => format!("count {v}"),
        });
    let seen = |l: &str| seen_change_text(feed.seen(&pv(l)), s.now);
    let acq = match (stack, feed.scalar(&pv("LAST_TRIGGER_TIME"))) {
        (_, None) => dash(),
        (NodeStack::Legacy, Some(t)) => format!("raw {}", num_text(t)),
        (_, Some(t)) => fmt_clock_utc(t / 1e9),
    };
    let stk = match stack {
        NodeStack::Ours => format!(
            "new stack \u{b7} PROCESSING_DONE {}",
            feed.int(&pv("PROCESSING_DONE"))
                .map_or_else(dash, |v| v.to_string())
        ),
        NodeStack::Legacy => "legacy DAQ".to_string(),
        NodeStack::Unknown => "unknown yet".to_string(),
    };
    let us = |l: &str| {
        feed.int(&pv(l))
            .map_or_else(dash, |v| format!("{v} \u{b5}s"))
    };
    let left = [
        format!("HB   {beat} \u{b7} {}", seen("CONTROLLER_HEARTBEAT")),
        format!("ACQ  {acq} \u{b7} {}", seen("LAST_TRIGGER_TIME")),
        format!("STK  {stk}"),
        format!(
            "RD   {} \u{b7} PROC {}",
            us("READOUT_TIME"),
            us("PROCESSING_TIME")
        ),
        format!(
            "BEAM {}",
            s.orbit
                .node_beam(n)
                .map_or("no orbit".to_string(), |k| format!("{k} of 4 BPMs"))
        ),
        format!(
            "GATE {}",
            feed.int(&pv("GATE_MARKER_DELAY"))
                .map_or_else(dash, |v| v.to_string())
        ),
    ];
    let two = area.width >= DEFS_TWO_COLUMNS;
    let left_w = if two { area.width / 2 } else { area.width };
    for (i, t) in left.iter().enumerate() {
        let y = area.y + 1 + i as u16;
        if y < area.y + area.height {
            put(frame, area.x, y, left_w.saturating_sub(1), t, fg(theme::FG));
        }
    }
    if two {
        for (d, bpm) in NODE_BPMS[n].iter().enumerate() {
            let y = area.y + 1 + d as u16;
            if y < area.y + area.height {
                let t = format!(
                    "{bpm} gain {} delay {}",
                    pair_text(feed.array(&pv("GAIN")), d),
                    pair_text(feed.array(&pv("DELAY")), d)
                );
                put(
                    frame,
                    area.x + left_w,
                    y,
                    area.width - left_w,
                    &t,
                    fg(theme::DIM),
                );
            }
        }
    }
}

pub fn value_cell(orbit: &OrbitState, i: usize) -> String {
    let v = orbit.position(i);
    if v.is_finite() {
        format!("{v:.3}")
    } else {
        "\u{2014}".to_string()
    }
}

fn int_cell(orbit: &OrbitState, i: usize) -> String {
    let v = orbit.intensity(i);
    if v.is_finite() {
        format!("{v:.0}")
    } else {
        "\u{2014}".to_string()
    }
}

/// The table's filter chips; returns nothing, draws one row.
pub fn filter_row(s: &DringState, hits: &mut Hits, frame: &mut Frame, area: Rect) {
    let (y, right) = (area.y, area.x + area.width);
    let mut x = area.x;
    let f = &s.filter;
    for (label, plane) in [
        ("All", None),
        ("H", Some(Plane::Horizontal)),
        ("V", Some(Plane::Vertical)),
    ] {
        let tone = if f.plane == plane {
            Tone::On
        } else {
            Tone::Plain
        };
        x = chip(frame, hits, x, y, right, label, tone, Action::Plane(plane));
    }
    for h in HOUSES {
        let tone = if f.houses.contains(&h) {
            Tone::On
        } else {
            Tone::Plain
        };
        x = chip(
            frame,
            hits,
            x,
            y,
            right,
            &h.to_string(),
            tone,
            Action::House(h),
        );
    }
    let q = if f.query.is_empty() {
        "search".to_string()
    } else {
        format!("/{}", f.query)
    };
    x = chip(frame, hits, x, y, right, &q, Tone::Plain, Action::Search);
    let shown = visible_rows(f).len();
    put(
        frame,
        x,
        y,
        right.saturating_sub(x),
        &format!("{shown}/120"),
        fg(theme::DIM),
    );
}

/// `BPM · digitNN · house H · ch C · horizontal[ · stored rotated by one turn]`.
pub fn info_line(i: usize) -> String {
    let b = bpm_at(i);
    let node = node_index_of(b).map_or("", |n| NODES[n]);
    let plane = if plane_of(b) == Plane::Horizontal {
        "horizontal"
    } else {
        "vertical"
    };
    let rot = if ROTATED.contains(&b) {
        " \u{b7} stored rotated by one turn"
    } else {
        ""
    };
    format!(
        "{b} \u{b7} {node} \u{b7} house {} \u{b7} ch {} \u{b7} {plane}{rot}",
        house_of(b).unwrap_or(0),
        channel_of(b).unwrap_or(0)
    )
}

/// First row to draw so the cursor stays on screen when following it.
pub fn scroll_for(cursor_row: Option<usize>, scroll: usize, shown: usize, total: usize) -> usize {
    let max = total.saturating_sub(shown);
    let s = scroll.min(max);
    match cursor_row {
        Some(c) if c < s => c,
        Some(c) if shown > 0 && c >= s + shown => c + 1 - shown,
        _ => s,
    }
    .min(max)
}

fn table(s: &mut DringState, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    if area.height < 4 || area.width < 20 {
        return;
    }
    filter_row(s, &mut ui.hits, frame, Rect { height: 1, ..area });
    put(
        frame,
        area.x,
        area.y + 1,
        area.width,
        &info_line(s.cursor),
        fg(theme::ACCENT),
    );
    let type_label = format!("{} mm", s.orbit.orbit_type.label());
    let header = format!(
        "{:<6}{:<3}{:<6}{:<8}{:>11} {:>7} {:>5} {:<2}{}",
        "BPM", "pl", "house", "node", type_label, "int", "thr", "T", "flags"
    );
    put(
        frame,
        area.x,
        area.y + 2,
        area.width,
        &header,
        fg(theme::DIM),
    );
    let body = Rect {
        y: area.y + 3,
        height: area.height - 3,
        ..area
    };
    ui.table = body;
    let rows = s.rows();
    let cursor_row = rows.iter().position(|r| *r == s.cursor);
    let shown = usize::from(body.height);
    let follow = s.table_follow.then_some(cursor_row).flatten();
    s.table_scroll = scroll_for(follow, s.table_scroll, shown, rows.len());
    let test = s.test_mode_on();
    let verdicts = if test { s.bpm_verdicts() } else { Vec::new() };
    for (k, &i) in rows.iter().skip(s.table_scroll).take(shown).enumerate() {
        let y = body.y + k as u16;
        let b = bpm_at(i);
        let selected = i == s.cursor;
        let n = node_index_of(b).unwrap_or(0);
        let thr = s
            .feed
            .int(&bpm_pv(b, "THRESHOLD"))
            .map_or("\u{2014}".to_string(), |v| v.to_string());
        let (mark, mark_c) = match verdicts.get(i) {
            Some(BpmVerdict::Pass) => ("\u{2713}", theme::OK),
            Some(BpmVerdict::Fail) => ("\u{2717}", theme::ALERT),
            _ => ("", theme::DIM),
        };
        let mut flags = Vec::new();
        match s.orbit.kind(i) {
            PosKind::Real => {}
            PosKind::NoData => flags.push("no data"),
            PosKind::Missing => flags.push(if s.orbit.seen.is_some() {
                "no cycle"
            } else {
                "pending"
            }),
        }
        if ROTATED.contains(&b) {
            flags.push("rot");
        }
        let pl = if plane_of(b) == Plane::Horizontal {
            "H"
        } else {
            "V"
        };
        let text = format!(
            "{:<6}{:<3}{:<6}{:<8}{:>11} {:>7} {:>5} ",
            b,
            pl,
            house_of(b).unwrap_or(0),
            NODES[n],
            value_cell(&s.orbit, i),
            int_cell(&s.orbit, i),
            thr
        );
        let base = if selected {
            Style::default().fg(theme::INK).bg(theme::ACCENT)
        } else {
            fg(theme::FG)
        };
        let used = put(frame, body.x, y, body.width, &text, base);
        let x = body.x + used;
        let room = body.width.saturating_sub(used);
        let style = if selected { base } else { fg(mark_c) };
        put(frame, x, y, room.min(2), &format!("{mark:<2}"), style);
        let tail = if selected { base } else { fg(theme::WARN) };
        put(
            frame,
            x + 2,
            y,
            room.saturating_sub(2),
            &flags.join(" "),
            tail,
        );
        ui.hits
            .push((Rect::new(body.x, y, body.width, 1), Action::Row(i)));
    }
    if rows.is_empty() {
        put(
            frame,
            body.x,
            body.y,
            body.width,
            "no BPM matches the filter",
            fg(theme::DIM),
        );
    }
}

fn plane_summary(s: &DringState, vertical: bool) -> String {
    let name = if vertical { "V" } else { "H" };
    let delta = if s.orbit.active_reference().is_some() && s.orbit.delta_mode {
        " \u{394}"
    } else {
        ""
    };
    let vals = s.orbit.plane_values(vertical);
    let kinds = s.orbit.plane_kinds(vertical);
    let real: Vec<f64> = vals
        .iter()
        .zip(&kinds)
        .filter(|(_, k)| **k == PosKind::Real)
        .map(|(v, _)| *v)
        .collect();
    let count = |k: PosKind| kinds.iter().filter(|x| **x == k).count();
    let data = format!(
        "data {}/{} \u{b7} no data {} \u{b7} missing {}",
        count(PosKind::Real),
        kinds.len(),
        count(PosKind::NoData),
        count(PosKind::Missing)
    );
    let waiting = s.orbit.seen.is_none() && count(PosKind::Missing) == kinds.len();
    let hp201 = orbit_order::hp201_slot();
    let gap = if vertical || waiting || kinds[hp201] == PosKind::Real {
        ""
    } else if s.orbit.kind(orbit_order::ring_indices(false)[hp201]) == PosKind::Real {
        " · HP201 ref gap"
    } else {
        " · HP201 gap"
    };
    match series_stats(&real) {
        Some(st) => format!(
            "{name}{delta}{gap}  mean {:.3}  rms {:.3}  min {:.3}  max {:.3} mm \u{b7} {data}",
            st.mean, st.rms, st.min, st.max
        ),
        None if waiting => format!("{name}{delta}  awaiting orbit · {data}"),
        None => format!("{name}{delta}{gap}  no position data · {data}"),
    }
}

fn orbit_side(s: &mut DringState, frame: &mut Frame, area: Rect) {
    if area.height < 4 || area.width < 16 {
        return;
    }
    put(
        frame,
        area.x,
        area.y,
        area.width,
        &plane_summary(s, false),
        fg(theme::FG),
    );
    let mut second = plane_summary(s, true);
    if s.orbit.seen.is_some() {
        second.push_str(&format!(
            " \u{b7} {}",
            seen_change_text(s.orbit.seen, s.now)
        ));
    }
    if let Some(r) = s.orbit.active_reference().filter(|_| s.orbit.delta_mode) {
        second.push_str(&format!(
            " \u{b7} \u{394} vs ref {}",
            fmt_clock_utc(r.captured_at)
        ));
    }
    put(
        frame,
        area.x,
        area.y + 1,
        area.width,
        &second,
        fg(theme::FG),
    );
    let body = Rect {
        y: area.y + 2,
        height: area.height - 2,
        ..area
    };
    let h = body.height / 2;
    let (top, bot) = (
        Rect { height: h, ..body },
        Rect {
            y: body.y + h,
            height: body.height - h,
            ..body
        },
    );
    plane_plot(s, frame, top, false);
    plane_plot(s, frame, bot, true);
}

fn plane_plot(s: &mut DringState, frame: &mut Frame, area: Rect, vertical: bool) {
    let mut plot_state = std::mem::take(if vertical {
        &mut s.v_plot
    } else {
        &mut s.h_plot
    });
    {
        let s = &*s;
        let values = s.orbit.plane_values(vertical);
        let intensity = s.orbit.plane_intensity(vertical);
        let ghosts = s.visible_ghosts(vertical);
        let names = OrbitState::plane_labels(vertical);
        let idx = orbit_order::ring_indices(vertical);
        // No data at a BPM is a fault only while others of the plane have it.
        let kinds = s.orbit.plane_kinds(vertical);
        let any_real = kinds.contains(&PosKind::Real);
        let colors: Vec<Option<Color>> = kinds
            .iter()
            .map(|k| (any_real && *k == PosKind::NoData).then_some(theme::ALERT))
            .collect();
        // The reference as a dim line while delta is off.
        let reference = (!s.orbit.delta_mode)
            .then(|| s.orbit.reference_plane(vertical))
            .flatten();
        let color = if vertical {
            theme::ORBIT_V
        } else {
            theme::ORBIT_H
        };
        // What the test cycle should produce, once it has published it.
        let expected_of = |leaf: &str| -> Vec<f64> {
            if !s.test_mode_on() {
                return Vec::new();
            }
            let all = s.expected(leaf);
            let v: Vec<f64> = idx
                .iter()
                .map(|i| all.get(*i).copied().unwrap_or(f64::NAN))
                .collect();
            if v.iter().any(|x| x.is_finite()) {
                v
            } else {
                Vec::new()
            }
        };
        let expected = expected_of("EXPECTED_POSITION");
        let expected_int = expected_of("EXPECTED_INTENSITY");
        let mut title = format!(
            "{} \u{2014} {}",
            if vertical { "Vertical" } else { "Horizontal" },
            s.orbit.name()
        );
        if let Some(r) = s.orbit.active_reference().filter(|_| s.orbit.delta_mode) {
            title.push_str(&format!(
                " \u{b7} \u{394} vs ref {}",
                fmt_clock_utc(r.captured_at)
            ));
        }
        if s.ghosts_on {
            title.push_str(&format!(" \u{b7} ghosts {}", s.ghost_depth));
        }
        if !any_real && kinds.contains(&PosKind::NoData) {
            title.push_str(" \u{b7} no beam in this orbit's window");
        }
        let mut traces = vec![DenseTrace::bars("intensity", theme::DIM, &intensity).right()];
        if let Some(r) = &reference {
            traces.push(DenseTrace::line("ref", theme::DIM, r).unit(" mm"));
        }
        traces.push(
            DenseTrace::line(if vertical { "V mm" } else { "H mm" }, color, &values)
                .unit(" mm")
                .ghosts(&ghosts),
        );
        if !expected.is_empty() {
            traces.push(DenseTrace::line("expected", theme::WARN, &expected).unit(" mm"));
        }
        if !expected_int.is_empty() {
            traces.push(DenseTrace::line("expected int", theme::WARN, &expected_int).right());
        }
        let plot = DensePlot {
            title,
            title_color: color,
            badges: vec![],
            traces,
            x_auto: [0.0, names.len().saturating_sub(1).max(1) as f64],
            x_axis: XAxis::Names {
                names: &names,
                colors: &colors,
                word: "",
            },
            highlight: idx.iter().position(|i| *i == s.cursor),
            scale_color: None,
        };
        plot_state.render(frame, area, &plot);
    }
    *(if vertical {
        &mut s.v_plot
    } else {
        &mut s.h_plot
    }) = plot_state;
}

/// The BPM a click at x in a plane's plot lands on.
pub fn bpm_at_x(vertical: bool, x: f64) -> Option<usize> {
    let idx = orbit_order::ring_indices(vertical);
    let slot = x.round();
    (0.0..idx.len() as f64)
        .contains(&slot)
        .then(|| idx[slot as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_stays_on_screen_while_following() {
        assert_eq!(scroll_for(Some(0), 5, 10, 120), 0);
        assert_eq!(scroll_for(Some(50), 5, 10, 120), 41);
        assert_eq!(scroll_for(Some(7), 5, 10, 120), 5);
        assert_eq!(scroll_for(None, 500, 10, 120), 110);
        assert_eq!(scroll_for(Some(3), 0, 10, 4), 0);
    }

    #[test]
    fn the_grid_narrows_its_cells_to_leave_the_definitions_room() {
        assert_eq!(grid_columns(178), (3, 74));
        assert_eq!(grid_columns(260), (4, 126));
        // Too narrow for two columns of definitions, wide enough for one.
        assert_eq!(grid_columns(120), (2, 46));
        // Narrower still: the cells take what there is, no definitions.
        assert_eq!(grid_columns(60), (1, 16));
    }

    #[test]
    fn info_names_the_node_house_channel_and_rotation() {
        let i = bpm_registry::dring::index_of("HP303").unwrap();
        let t = info_line(i);
        assert!(
            t.starts_with("HP303 \u{b7} digit30 \u{b7} house 30 \u{b7} ch"),
            "{t}"
        );
        assert!(t.ends_with("stored rotated by one turn"), "{t}");
    }

    #[test]
    fn a_click_lands_on_a_bpm_of_that_plane() {
        for (vertical, first) in [
            (false, ["HP301", "HP201", "HP203"]),
            (true, ["VP302", "VP202", "VP204"]),
        ] {
            for (x, name) in first.iter().enumerate() {
                assert_eq!(bpm_at_x(vertical, x as f64 + 0.2).map(bpm_at), Some(*name));
            }
        }
        assert_eq!(bpm_at_x(false, 1000.0), None);
        assert_eq!(bpm_at_x(true, -2.0), None);
        assert_eq!(bpm_at_x(false, f64::NAN), None);
    }

    #[test]
    fn overview_hp201_gap_fits_at_80_columns_and_clears_on_valid_beam() {
        use bpm_registry::dring::orbit::orbit_slots;
        use ratatui::{backend::TestBackend, Terminal};

        let _tier = crate::test_env::tier(false);
        let _drawing = crate::test_env::drawing();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut screen = |s: &mut DringState| {
            terminal
                .draw(|f| render(s, &mut Ui::default(), f, f.area()))
                .unwrap();
            let b = terminal.backend().buffer();
            (0..24)
                .map(|y| (0..80).map(|x| b[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut s = DringState::new();
        let empty = screen(&mut s);
        assert!(empty.contains("H  awaiting orbit"), "{empty}");
        assert!(!empty.contains("HP201 gap"));
        let slots = orbit_slots(Some("HP203,HP301,HP201"));
        s.orbit
            .set(Some(&[3., 1., f64::NAN]), None, &slots, None, None, None);
        let missing = screen(&mut s);
        assert!(missing.contains("H · HP201 gap"), "{missing}");
        s.orbit.capture_reference(1.);
        s.orbit
            .set(Some(&[3., 1., 2.]), None, &slots, None, None, None);
        assert!(!screen(&mut s).contains("HP201 gap"));
        s.orbit.toggle_delta();
        let delta = screen(&mut s);
        assert!(delta.contains("H Δ · HP201 ref gap"), "{delta}");
    }

    #[test]
    fn held_orbits_ghosts_and_references_use_the_same_physical_slots() {
        use bpm_registry::dring::{orbit_builder_pv, orbit_pv};
        use pv_registry::{PvStatus, PvValue, Registry};

        let registry = Registry::spawn();
        let mut s = DringState::new();
        s.replan(&registry);
        s.ghosts_on = true;
        let pos = orbit_pv(&s.orbit.name(), "POSITION");
        let names = orbit_builder_pv("BPMS");
        s.feed.ingest(
            &names,
            PvStatus::Connected,
            Some(PvValue::String(
                "VP206 HP203 HP201 VP202 HP301 VP204 VP302".into(),
            )),
            1.,
        );
        let put = |s: &mut DringState, positions: Vec<f64>, now| {
            s.feed.ingest(
                &pos,
                PvStatus::Connected,
                Some(PvValue::DoubleArray(positions)),
                now,
            );
            s.tick_at(&registry, now);
            s.tick_at(&registry, now + 0.1);
        };
        put(
            &mut s,
            vec![24., 13., f64::NAN, 22., 11., f64::NAN, 21.],
            1.,
        );
        assert!(plane_summary(&s, false).contains("data 2/60 · no data 1 · missing 57"));
        assert!(plane_summary(&s, true).contains("data 3/60 · no data 1 · missing 56"));
        s.orbit.capture_reference(1.);
        s.ops.live.pause(2., None);
        put(&mut s, vec![34., 23., 22., 32., 21., 33., 31.], 3.);
        assert!(s.orbit.plane_values(false)[1].is_nan());
        assert!(s.orbit.plane_values(true)[2].is_nan());
        assert_eq!(s.visible_ghosts(false).len(), 1);
        s.ops.live.live();
        s.tick_at(&registry, 4.);
        s.tick_at(&registry, 4.1);
        assert_eq!(&s.orbit.plane_values(false)[..3], [21., 22., 23.]);
        assert_eq!(&s.orbit.plane_values(true)[..4], [31., 32., 33., 34.]);
        s.orbit.toggle_delta();
        for (vertical, gap) in [(false, 1), (true, 2)] {
            let ghosts = s.visible_ghosts(vertical);
            assert_eq!(ghosts.len(), 2);
            assert_eq!((ghosts[0][0], ghosts[1][0]), (0., 10.));
            assert!(ghosts[0][gap].is_nan() && ghosts[1][gap].is_nan());
            assert!(s.orbit.plane_values(vertical)[gap].is_nan());
        }
    }
}
