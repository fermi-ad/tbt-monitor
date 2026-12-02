//! The TBT view's left column: `TBT n/8 Clear`, the filter row and the BPM
//! list with its pick boxes; and a picked BPM's beam, age and state cells,
//! which the legend repeats.

use super::overview::filter_row;
use super::state::DringState;
use super::ui::{chip, fg, put, Tone};
use super::{Action, Ui};
use crate::theme;
use bpm_registry::dring::status::seen_age_cell;
use bpm_registry::dring::tbt::MAX_TRACES;
use bpm_registry::dring::{bpm_at, bpm_pv, house_of, plane_of};
use bpm_registry::Plane;
use pv_registry::PvStatus;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::Frame;

pub(super) fn picker(s: &mut DringState, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    if area.height < 4 || area.width < 20 {
        return;
    }
    // Row 1 of the view, beside the pane row, as on the Booster page.
    let count = format!("TBT {}/{MAX_TRACES}", s.tbt.traces().len());
    let used = put(frame, area.x, area.y, 10, &count, fg(theme::ACCENT));
    let tone = if s.tbt.traces().is_empty() {
        Tone::Off
    } else {
        Tone::Plain
    };
    chip(
        frame,
        &mut ui.hits,
        area.x + used + 1,
        area.y,
        area.x + area.width,
        "Clear",
        tone,
        Action::ClearTbt,
    );
    filter_row(
        s,
        &mut ui.hits,
        frame,
        Rect {
            y: area.y + 1,
            height: 1,
            ..area
        },
    );
    let header = format!(
        "{:<3}{:<6}{:<3}{:<6}{:<12}{:<6}{}",
        "", "BPM", "pl", "house", "beam", "age", "state"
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
        height: area.height.saturating_sub(3),
        ..area
    };
    ui.table = body;
    let rows = s.rows();
    let cursor_row = rows.iter().position(|r| *r == s.cursor);
    let shown = usize::from(body.height);
    let follow = s.table_follow.then_some(cursor_row).flatten();
    s.table_scroll = super::overview::scroll_for(follow, s.table_scroll, shown, rows.len());
    for (k, &i) in rows.iter().skip(s.table_scroll).take(shown).enumerate() {
        let y = body.y + k as u16;
        let b = bpm_at(i);
        let picked = s.tbt.traces().iter().find(|t| t.0 == i).map(|t| t.1);
        let selected = i == s.cursor;
        let base = if selected {
            Style::default().fg(theme::INK).bg(theme::ACCENT)
        } else {
            fg(theme::FG)
        };
        let boxed = if picked.is_some() { "[x]" } else { "[ ]" };
        let box_style = match picked {
            Some(slot) if !selected => fg(theme::wave_color(slot)),
            _ => base,
        };
        put(frame, body.x, y, 3, boxed, box_style);
        let (beam, age, state, state_c) = trace_cells(s, i, picked.is_some());
        let pl = if plane_of(b) == Plane::Horizontal {
            "H"
        } else {
            "V"
        };
        let text = format!(
            "{:<6}{:<3}{:<6}{:<12}{:<6}",
            b,
            pl,
            house_of(b).unwrap_or(0),
            beam,
            age
        );
        let used = put(
            frame,
            body.x + 3,
            y,
            body.width.saturating_sub(3),
            &text,
            base,
        );
        let tail = if selected { base } else { fg(state_c) };
        put(
            frame,
            body.x + 3 + used,
            y,
            body.width.saturating_sub(3 + used),
            &state,
            tail,
        );
        ui.hits.push((
            Rect::new(body.x + 3, y, body.width.saturating_sub(3), 1),
            Action::Row(i),
        ));
        ui.hits.push((Rect::new(body.x, y, 3, 1), Action::Pick(i)));
    }
}

/// `(beam, age, state, state colour)` of a BPM; blank unless it is picked, since
/// only picked BPMs have their arrays watched.
pub(super) fn trace_cells(
    s: &DringState,
    i: usize,
    picked: bool,
) -> (String, String, String, Color) {
    if !picked {
        return (String::new(), String::new(), String::new(), theme::DIM);
    }
    let b = bpm_at(i);
    let pv = bpm_pv(b, "POSITION");
    let age = seen_age_cell(s.feed.seen(&pv), s.now);
    if s.held_back(i) {
        let state = "picked while paused \u{2014} Live loads it".to_string();
        return ("\u{2014}".to_string(), age, state, theme::WARN);
    }
    let Some(d) = s.turns(i).filter(|d| !d.position.is_empty()) else {
        let state = match s.feed.sample(&pv).map(|x| x.status) {
            Some(PvStatus::Disconnected) => ("lost".to_string(), theme::ALERT),
            Some(PvStatus::TypeUnsupported) => ("error: type".to_string(), theme::ALERT),
            _ => ("waiting".to_string(), theme::DIM),
        };
        return ("\u{2014}".to_string(), age, state.0, state.1);
    };
    let total = d.position.len();
    let beam = d
        .beam_turns
        .map_or(format!("?/{total}"), |n| format!("{n}/{total}"));
    let (state, c) = if !d.masked {
        ("not masked (no intensity)".to_string(), theme::WARN)
    } else if d.beam_turns == Some(0) {
        ("no beam".to_string(), theme::ALERT)
    } else if d.unrotated {
        ("ok \u{b7} un-rotated".to_string(), theme::OK)
    } else {
        ("ok".to_string(), theme::OK)
    };
    (beam, age, state, c)
}
