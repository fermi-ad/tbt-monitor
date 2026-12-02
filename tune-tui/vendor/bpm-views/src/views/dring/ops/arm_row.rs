//! The event arm's row on the TBT view, under the pane row, as on the
//! Booster page: `Event [9A]  Off  Single  Live  <status>`; the status
//! follows on the row when it fits, else on the row below, never cut
//! mid-word. The logic is the shared `views::event_arm`'s.

use super::super::arm::UNIT;
use super::super::state::DringState;
use super::super::ui::{chip, fg, put, Hits, Tone};
use super::super::Action;
use super::OpsAction;
use crate::theme;
use crate::views::event_arm::{fit, status_color, MODES};
use ratatui::layout::Rect;
use ratatui::Frame;

/// Rows the arm takes at `w`: 1, or 2 when the status goes below.
pub fn rows(s: &DringState, w: u16) -> u16 {
    s.arm.rows(w, UNIT)
}

pub fn render(s: &DringState, hits: &mut Hits, frame: &mut Frame, area: Rect) {
    let arm = &s.arm;
    let right = area.x + area.width;
    let mut x = area.x;
    x += put(frame, x, area.y, area.width, "Event ", fg(theme::DIM));
    let tone = if arm.entry.is_some() {
        Tone::On
    } else {
        Tone::Plain
    };
    let a = Action::Ops(OpsAction::ArmEvent);
    x = chip(frame, hits, x, area.y, right, &arm.event_label(), tone, a) + 1;
    for m in MODES {
        let tone = if arm.mode == m { Tone::On } else { Tone::Plain };
        let a = Action::Ops(OpsAction::ArmMode(m));
        x = chip(frame, hits, x, area.y, right, m.label(), tone, a) + 1;
    }
    let t = arm.text(UNIT);
    if t.is_empty() || area.height == 0 {
        return;
    }
    let (sx, sy) = if rows(s, area.width) == 1 || area.height < 2 {
        (x, area.y)
    } else {
        (area.x, area.y + 1)
    };
    let w = right.saturating_sub(sx);
    let style = fg(status_color(&arm.status));
    put(frame, sx, sy, w, &fit(&t, usize::from(w)), style);
}

/// A key while the event box is open. True when it was taken.
pub fn entry_key(s: &mut DringState, code: crossterm::event::KeyCode) -> bool {
    if s.view != super::super::state::View::Tbt {
        s.arm.entry = None;
        return false;
    }
    match s.arm.entry_key(code) {
        None => false,
        Some(Ok(())) => true,
        Some(Err(m)) => {
            let now = s.now;
            s.ops.say(m, now);
            true
        }
    }
}
