//! The TBT view's pane row, as on the Booster page: `Position  Intensity
//! FFT  Waterfall`, each a toggle, the panes stacked in that order under it;
//! at least one stays on. While the waterfall is on, its window stepper and
//! source chips follow (`◀ 1024 ▶  Server  Local`), then its tune range and
//! Copy if they fit too; what does not fit goes on the waterfall's own title
//! row (`fall_draw.rs`; the controls are `fall_controls.rs`). The Delivery Ring serves only POSITION and
//! INTENSITY per BPM, so there are no magnitude panes. UI state only:
//! nothing here writes a PV.

use super::super::state::DringState;
use super::super::ui::{chip, Hits, Tone};
use super::super::Action;
use super::fall::server_shown;
use super::fall_controls::{draw_items, q_and_copy, stepper_and_sources, width};
use super::{fall_actions, OpsAction};
use pv_registry::Handle;
use ratatui::layout::Rect;
use ratatui::Frame;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Position,
    Intensity,
    Fft,
    Waterfall,
}

pub const PANES: [Pane; 4] = [Pane::Position, Pane::Intensity, Pane::Fft, Pane::Waterfall];

impl Pane {
    /// Full and short labels (short under [`SHORT_UNDER`] columns, as on
    /// the Booster page).
    fn labels(self) -> (&'static str, &'static str) {
        match self {
            Pane::Position => ("Position", "Pos"),
            Pane::Intensity => ("Intensity", "Int"),
            Pane::Fft => ("FFT", "FFT"),
            Pane::Waterfall => ("Waterfall", "Fall"),
        }
    }
}

/// A pane row narrower than this gets the short labels.
pub const SHORT_UNDER: u16 = 72;

/// The position and intensity panes (the FFT is `fft.on`, the waterfall
/// `ops.fall.on`).
#[derive(Debug, Clone, Copy)]
pub struct TurnPanes {
    pub pos: bool,
    pub int: bool,
}

impl Default for TurnPanes {
    fn default() -> Self {
        Self {
            pos: true,
            int: true,
        }
    }
}

pub fn is_on(s: &DringState, p: Pane) -> bool {
    match p {
        Pane::Position => s.ops.panes.pos,
        Pane::Intensity => s.ops.panes.int,
        Pane::Fft => s.fft.on,
        Pane::Waterfall => s.ops.fall.on,
    }
}

/// Said when the last pane on is clicked: it stays on.
pub const LAST_PANE: &str = "one pane stays on: turn another on first";

/// `p` is the only pane on, so it stays (and says why).
pub fn keeps_last(s: &mut DringState, p: Pane) -> bool {
    let on = PANES.iter().filter(|q| is_on(s, **q)).count();
    let last = on == 1 && is_on(s, p);
    if last {
        let now = s.now;
        s.ops.say(LAST_PANE, now);
    }
    last
}

/// A pane chip's click (and `f`, `w`): that pane on or off.
pub fn toggle(s: &mut DringState, p: Pane, registry: &Handle) {
    if p == Pane::Waterfall {
        return fall_actions::toggle(s, registry);
    }
    if keeps_last(s, p) {
        return;
    }
    match p {
        Pane::Position => s.ops.panes.pos = !s.ops.panes.pos,
        Pane::Intensity => s.ops.panes.int = !s.ops.panes.int,
        Pane::Fft => s.fft.on = !s.fft.on,
        Pane::Waterfall => {}
    }
}

/// What of the waterfall's controls the pane row carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnRow {
    /// All of them (the tune range with its long label or not).
    All { q_long: bool },
    /// The stepper and sources; the tune range and Copy are on its title row.
    Stepper,
    /// None: its title row carries every control.
    Nothing,
}

/// Short labels or not, and what of the waterfall's controls fit, in a pane
/// row `w` wide.
pub fn plan(s: &DringState, w: u16) -> (bool, OnRow) {
    let short = w < SHORT_UNDER;
    if !s.ops.fall.on {
        return (short, OnRow::All { q_long: true });
    }
    let panes: u16 = PANES
        .iter()
        .map(|p| {
            let (l, b) = p.labels();
            super::super::ui::width_of(if short { b } else { l }) + 3
        })
        .sum();
    let server = server_shown(s);
    // Chips' own gaps space them, as on the Booster page; the last chip
    // needs no gap.
    let base = panes + width(&stepper_and_sources(s, server));
    let fits = |n: u16| n.saturating_sub(1) <= w;
    let on_row = if fits(base + width(&q_and_copy(s, server, true))) {
        OnRow::All { q_long: true }
    } else if fits(base + width(&q_and_copy(s, server, false))) {
        OnRow::All { q_long: false }
    } else if fits(base) {
        OnRow::Stepper
    } else {
        OnRow::Nothing
    };
    (short, on_row)
}

/// Draws the pane row in `r`; returns what of the waterfall's controls it
/// drew.
pub fn pane_row(s: &DringState, hits: &mut Hits, frame: &mut Frame, r: Rect) -> OnRow {
    let (short, on_row) = plan(s, r.width);
    let right = r.x + r.width;
    let mut x = r.x;
    for p in PANES {
        let (l, b) = p.labels();
        let tone = if is_on(s, p) { Tone::On } else { Tone::Plain };
        let a = Action::Ops(OpsAction::Pane(p));
        x = chip(
            frame,
            hits,
            x,
            r.y,
            right,
            if short { b } else { l },
            tone,
            a,
        );
    }
    if !s.ops.fall.on || on_row == OnRow::Nothing {
        return on_row;
    }
    let server = server_shown(s);
    let mut items = stepper_and_sources(s, server);
    if let OnRow::All { q_long } = on_row {
        items.extend(q_and_copy(s, server, q_long));
    }
    draw_items(frame, hits, x, r.y, right, items);
    on_row
}

impl DringState {
    /// The turns the TBT panes show: the position plot's, else the
    /// intensity plot's, else (no turn pane on) all of them.
    pub fn turns_shown(&self) -> [f64; 2] {
        if self.ops.panes.pos {
            self.pos_plot.x_now()
        } else if self.ops.panes.int {
            self.int_plot.x_now()
        } else {
            self.pos_plot
                .vp
                .x_override()
                .unwrap_or_else(|| self.turn_axis())
        }
    }
}
