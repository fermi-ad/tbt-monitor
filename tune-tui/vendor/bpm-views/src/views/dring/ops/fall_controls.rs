//! The tune waterfall's controls, drawn on the TBT pane row while there is
//! room (`panes.rs`) and on the waterfall's own title row otherwise
//! (`fall_draw.rs`): the window stepper, the Server / Local source chips, the
//! tune range chip and Copy. UI state only: nothing here writes a PV.

use super::super::state::DringState;
use super::super::ui::{chip, fg, put, width_of, Hits, Tone};
use super::super::Action;
use super::fall::FallSource;
use super::{fall_tables, OpsAction};
use crate::theme;
use ratatui::Frame;

/// A control: plain text, or a chip.
pub(super) enum Item {
    Text(String, Tone),
    Chip(String, Tone, OpsAction),
}

/// Columns `items` take, a chip's gap included.
pub(super) fn width(items: &[Item]) -> u16 {
    items
        .iter()
        .map(|i| match i {
            Item::Text(t, _) => width_of(t),
            Item::Chip(t, _, _) => width_of(t) + 3,
        })
        .sum()
}

/// `◀ 1024 ▶  Server  Local`: the window stepper (dim on Server, which
/// sets its own windows; a click says so) and the source chips. Server is
/// amber while RESULT is connected but refused: it is there, not usable.
pub(super) fn stepper_and_sources(s: &DringState, server: bool) -> Vec<Item> {
    let f = &s.ops.fall;
    let srv = match f.server.unavailable(&s.feed) {
        Some(why) => (Tone::Idle, OpsAction::Why(why)),
        None if f.server.invalid(&s.feed) => {
            (Tone::Danger, OpsAction::FallSource(FallSource::Server))
        }
        None if server => (Tone::On, OpsAction::FallSource(FallSource::Server)),
        None => (Tone::Plain, OpsAction::FallSource(FallSource::Server)),
    };
    let local = if server { Tone::Plain } else { Tone::On };
    let step = if server { Tone::Idle } else { Tone::Plain };
    vec![
        Item::Chip("\u{25c0}".into(), step, OpsAction::Window(-1)),
        Item::Text(format!("{} ", f.window), step),
        Item::Chip("\u{25b6}".into(), step, OpsAction::Window(1)),
        Item::Chip("Server".into(), srv.0, srv.1),
        Item::Chip(
            "Local".into(),
            local,
            OpsAction::FallSource(FallSource::Local),
        ),
    ]
}

/// The tune range chip (opens the Q box) and Copy.
pub(super) fn q_and_copy(s: &DringState, server: bool, long: bool) -> Vec<Item> {
    let f = &s.ops.fall;
    let hold = if server { &f.q_server } else { &f.q };
    let q_label = match (long, server, hold.is_set()) {
        (false, _, _) => format!("Q {}", hold.tag()),
        (true, true, false) => "Q server auto".to_string(),
        (true, true, true) => {
            let q = f.q_server_range(0);
            format!("Q {:.2}\u{2013}{:.2} set", q[0], q[1])
        }
        (true, false, _) => {
            let q = f.q_hold();
            format!("Q {:.2}\u{2013}{:.2} {}", q[0], q[1], hold.tag())
        }
    };
    let copy = if !fall_tables::has_rows(s, server) {
        (
            Tone::Idle,
            OpsAction::Why("nothing to copy: no waterfall rows"),
        )
    } else {
        (Tone::Plain, OpsAction::CopyFall)
    };
    vec![
        Item::Chip(q_label, Tone::Plain, OpsAction::FallQ),
        Item::Chip("Copy".into(), copy.0, copy.1),
    ]
}

/// Draws `items` from `x`; returns the next free column.
pub(super) fn draw_items(
    frame: &mut Frame,
    hits: &mut Hits,
    mut x: u16,
    y: u16,
    right: u16,
    items: Vec<Item>,
) -> u16 {
    for it in items {
        match it {
            Item::Text(t, tone) => {
                let c = if tone == Tone::Idle {
                    theme::DIM
                } else {
                    theme::FG
                };
                x += put(frame, x, y, right.saturating_sub(x), &t, fg(c));
            }
            Item::Chip(t, tone, a) => {
                x = chip(frame, hits, x, y, right, &t, tone, Action::Ops(a));
            }
        }
    }
    x
}
