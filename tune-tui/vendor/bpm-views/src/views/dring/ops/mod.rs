//! The Delivery Ring page's operations features, ported from the Booster page:
//! what the row-1 operations chips do (`head.rs` draws them), their messages,
//! Copy and Export, the help hook and the modal boxes. Wired into
//! `dring/mod.rs` only at named hook points, so the page's own files stay as
//! they are.
//!
//! - `chips.rs`: the status row: the action message, the idle ring, the
//!   orbit and the builder heartbeat (plain text; paused is the Pause chip's).
//! - `copy.rs`: Copy over OSC 52 and Export (CSV plus a PNG of the page), of
//!   the tables in `tables.rs` (BPM table, node grid, turns on screen).
//! - `axis_live.rs`: the axis box (Set, Auto, Fit) and Pause/Live.
//! - `refs.rs`, `picker.rs`: Save ref, Load ref and its modal picker.
//! - `panes.rs`: the TBT pane row (Position, Intensity, FFT, Waterfall
//!   toggles, and the waterfall's stepper and sources while it is on).
//! - `fall.rs` (state, compute), `fall_actions.rs`, `fall_draw.rs`,
//!   `fall_controls.rs`, `fall_titles.rs`, `fall_tables.rs`, `server_tune.rs`, `server_paint.rs`:
//!   the tune waterfall, Local from the picked BPMs' arrays or Server from
//!   `DR:BPM:TUNE:RESULT` (read only).
//! - [`ring_idle`]: no node triggered lately is a state, not a fault.
//!
//! UI state only: nothing here writes a PV.

pub mod arm_row;
mod axis_live;
mod chips;
pub mod copy;
pub mod fall;
mod fall_actions;
mod fall_controls;
mod fall_draw;
pub mod fall_tables;
mod fall_titles;
mod idle;
pub mod panes;
pub mod picker;
pub mod refs;
mod server_paint;
pub mod server_tune;
mod tables;

use super::controls::PlotId;
use super::feed::Level;
use super::state::DringState;
use super::DringDashboard;
use crate::views::DashEvent;
use crate::widgets::axis::{AxisDialog, AxisSide, Outcome};
use crate::widgets::live::LiveGate;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use pv_registry::Handle;
use ratatui::layout::Rect;
use ratatui::Frame;

pub(super) use self::axis_live::plot_mut;
pub use self::axis_live::{capture_time, open_axis, toggle_pause};
pub use self::copy::PendingPng;
pub use self::idle::{idle_since, ring_idle};
pub use self::picker::Picker;
pub use self::refs::{load_entry, open_picker, save_ref};

/// How long an action's result stays on the status row.
pub const MESSAGE_SECS: f64 = 8.0;

/// What a click on an operations chip does. Later tasks add references and
/// the waterfall.
#[derive(Debug, Clone, PartialEq)]
pub enum OpsAction {
    /// Pause holds the picture; Live shows the newest.
    Pause,
    /// Opens the axis box for this axis.
    Axis(AxisTarget),
    /// The open axis box's Set, Auto, Fit or Cancel.
    AxisOutcome(Outcome),
    /// The view's main table on the clipboard.
    Copy,
    /// The view's main table as CSV, and a PNG of the page.
    Export,
    /// The host's help box.
    Help,
    /// The node grid on the clipboard.
    CopyGrid,
    /// A dim chip's click: says why it has nothing to act on.
    Why(&'static str),
    /// Opens the Load ref picker (closes it when open).
    LoadRef,
    /// Saves the reference of the orbit shown.
    SaveRef,
    /// Loads the picker's row.
    Pick(usize),
    /// Closes the picker.
    ClosePicker,
    /// The tune waterfall on or off (from the Overview: TBT, then on).
    Waterfall,
    /// The waterfall's window, one step longer (> 0) or shorter.
    Window(i32),
    /// Opens the axis box for the waterfall's tune range.
    FallQ,
    /// The waterfall's rows on the clipboard.
    CopyFall,
    /// The FFT pane's spectra on the clipboard.
    CopyFft,
    /// The waterfall's source.
    FallSource(fall::FallSource),
    /// A TBT pane on or off (`panes.rs`).
    Pane(panes::Pane),
    /// The event arm: Off → Single → Live (`a`).
    ArmCycle,
    /// A mode chip; Single on a held shot re-arms.
    ArmMode(bpm_registry::event_arm::Mode),
    /// The event chip: opens the event box (`A`).
    ArmEvent,
}

/// Which axis an axis dialog sets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AxisTarget {
    Plot(PlotId, AxisSide),
    FallQ,
    /// The 3D view's scale and tolerance (`donut_ui.rs`).
    DonutScale,
    DonutTol,
}

/// The operations state the page carries (`DringState::ops`).
#[derive(Default)]
pub struct OpsState {
    pub live: LiveGate,
    pub axis: Option<AxisDialog<AxisTarget>>,
    /// The open Load ref picker.
    pub picker: Option<Picker>,
    /// The last action's result and when it was said.
    pub message: Option<(String, f64)>,
    help_request: bool,
    png: Option<PendingPng>,
    /// Said but not yet in the page's Log.
    unlogged: Vec<String>,
    /// The tune waterfall.
    pub fall: fall::FallState,
    /// The TBT view's position and intensity panes.
    pub panes: panes::TurnPanes,
}

impl OpsState {
    /// Shown on the status row for [`MESSAGE_SECS`], and logged as Info.
    pub fn say(&mut self, text: impl Into<String>, now: f64) {
        let text = text.into();
        self.unlogged.push(text.clone());
        self.show(text, now);
    }

    /// Shown on the status row only: the caller logs its own, fuller line.
    pub fn show(&mut self, text: impl Into<String>, now: f64) {
        self.message = Some((text.into(), now));
    }

    /// The message while it is fresh at `now`.
    pub fn fresh_message(&self, now: f64) -> Option<&str> {
        self.message
            .as_ref()
            .filter(|(_, at)| now - at < MESSAGE_SECS)
            .map(|(m, _)| m.as_str())
    }
}

/// Moves what was said into the page's Log.
pub(super) fn flush_log(s: &mut DringState) {
    for t in std::mem::take(&mut s.ops.unlogged) {
        s.log(Level::Info, t);
    }
}

pub fn apply(s: &mut DringState, a: OpsAction, registry: &Handle) {
    match a {
        OpsAction::Pause => toggle_pause(s),
        OpsAction::Axis(t) => axis_live::open_target(s, t),
        OpsAction::AxisOutcome(o) => axis_live::finish(s, o),
        OpsAction::Copy | OpsAction::Export
            if s.view == super::state::View::Tune && copy::main_len(s) == 0 =>
        {
            s.ops
                .say("No measured tune windows in the selected planes", s.now);
        }
        OpsAction::Copy => {
            let t = copy::main_table(s);
            let what = copy::main_what(s);
            copy::copy(s, &t, &what);
        }
        OpsAction::Export => s.ops.png = copy::export(s),
        OpsAction::Help => s.ops.help_request = true,
        OpsAction::CopyGrid => {
            let t = copy::grid_table(s);
            copy::copy(s, &t, "node grid");
        }
        OpsAction::Why(why) => {
            let now = s.now;
            s.ops.say(why, now);
        }
        OpsAction::LoadRef => match s.ops.picker {
            Some(_) => s.ops.picker = None,
            None => open_picker(s),
        },
        OpsAction::SaveRef => save_ref(s),
        OpsAction::Pick(k) => load_entry(s, k),
        OpsAction::ClosePicker => s.ops.picker = None,
        OpsAction::Pane(p) => panes::toggle(s, p, registry),
        OpsAction::ArmCycle => s.arm.cycle(),
        OpsAction::ArmMode(m) => s.arm.click_mode(m),
        OpsAction::ArmEvent => s.arm.entry = Some(String::new()),
        a @ (OpsAction::Waterfall
        | OpsAction::Window(_)
        | OpsAction::FallQ
        | OpsAction::CopyFall
        | OpsAction::CopyFft
        | OpsAction::FallSource(_)) => fall::apply(s, &a, registry),
    }
    flush_log(s);
}

/// The page's keys for these features: `p` Pause/Live, `y` Copy, `E` Export,
/// `L` Load ref, `S` Save ref, `w` waterfall, and while the waterfall is on
/// screen `[` / `]` its window, `Q` its tune range.
pub fn key(s: &mut DringState, k: &KeyEvent, registry: &Handle) -> DashEvent {
    let tbt = s.view == super::state::View::Tbt;
    let fall = tbt && s.ops.fall.on;
    match k.code {
        KeyCode::Char('L') => apply(s, OpsAction::LoadRef, registry),
        KeyCode::Char('S') => apply(s, OpsAction::SaveRef, registry),
        KeyCode::Char('p') => apply(s, OpsAction::Pause, registry),
        KeyCode::Char('y') => apply(s, OpsAction::Copy, registry),
        KeyCode::Char('E') => apply(s, OpsAction::Export, registry),
        KeyCode::Char('w') => apply(s, OpsAction::Waterfall, registry),
        KeyCode::Char('a') if tbt => apply(s, OpsAction::ArmCycle, registry),
        KeyCode::Char('A') if tbt => apply(s, OpsAction::ArmEvent, registry),
        KeyCode::Char('[') if fall => apply(s, OpsAction::Window(-1), registry),
        KeyCode::Char(']') if fall => apply(s, OpsAction::Window(1), registry),
        KeyCode::Char('Q') if fall => apply(s, OpsAction::FallQ, registry),
        _ => return DashEvent::NotConsumed,
    }
    DashEvent::Consumed
}

/// An open picker takes every key: Esc closes, Up/Down move, Enter loads
/// the highlighted row. An open axis box takes every key: Enter sets, Esc
/// cancels, the rest is text (`?` included).
pub fn modal_key(d: &mut DringDashboard, k: &KeyEvent, registry: &Handle) -> Option<DashEvent> {
    if let Some(p) = d.state.ops.picker.as_mut() {
        match k.code {
            KeyCode::Esc => apply(&mut d.state, OpsAction::ClosePicker, registry),
            KeyCode::Up => p.step(-1),
            KeyCode::Down => p.step(1),
            KeyCode::Enter => {
                let k = p.cursor;
                apply(&mut d.state, OpsAction::Pick(k), registry);
            }
            _ => {}
        }
        return Some(DashEvent::Consumed);
    }
    let o = d.state.ops.axis.as_mut()?.key(k);
    if o != Outcome::Open {
        apply(&mut d.state, OpsAction::AxisOutcome(o), registry);
    }
    Some(DashEvent::Consumed)
}

/// Pasted text goes to an open axis box; otherwise nothing takes it.
pub fn paste(d: &mut DringDashboard, text: &str) -> DashEvent {
    match d.state.ops.axis.as_mut() {
        Some(axis) => {
            axis.paste(text);
            DashEvent::Consumed
        }
        None => DashEvent::NotConsumed,
    }
}

/// An open picker or axis box takes every click; nothing behind it can be
/// clicked. The picker's rows and Cancel are its own targets, drawn last.
pub fn modal_mouse(d: &mut DringDashboard, m: &MouseEvent, registry: &Handle) -> Option<DashEvent> {
    if let Some(p) = d.state.ops.picker.as_mut() {
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let (x, y) = (m.column, m.row);
                let hit = d.ui.hits.iter().rev().find_map(|(r, a)| match a {
                    super::Action::Ops(o @ (OpsAction::Pick(_) | OpsAction::ClosePicker))
                        if x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height =>
                    {
                        Some(o.clone())
                    }
                    _ => None,
                });
                if let Some(o) = hit {
                    apply(&mut d.state, o, registry);
                }
            }
            MouseEventKind::ScrollDown => p.step(1),
            MouseEventKind::ScrollUp => p.step(-1),
            _ => {}
        }
        return Some(DashEvent::Consumed);
    }
    let axis = d.state.ops.axis.as_mut()?;
    if let MouseEventKind::Down(MouseButton::Left) = m.kind {
        let o = axis.click(m.column, m.row);
        if o != Outcome::Open {
            apply(&mut d.state, OpsAction::AxisOutcome(o), registry);
        }
    }
    Some(DashEvent::Consumed)
}

impl DringDashboard {
    /// The `? help` chip asked for the host's help box; asked once.
    pub fn take_help_request(&mut self) -> bool {
        std::mem::take(&mut self.state.ops.help_request)
    }

    /// Drawn after everything else: the axis box, then the PNG an Export
    /// asked for, taken from the finished cells (and any pictures), so xterm
    /// gets one too.
    pub(crate) fn ops_overlays(&mut self, f: &mut Frame, area: Rect) {
        if let Some(axis) = self.state.ops.axis.as_mut() {
            axis.render(f, area);
        }
        if let Some(p) = self.state.ops.picker.as_ref() {
            picker::render(p, &mut self.ui.hits, f, area);
        }
        if let Some(job) = self.state.ops.png.take() {
            let png = crate::term_out::shot_png(f.buffer_mut());
            copy::export_png(&mut self.state, &job, &png);
            flush_log(&mut self.state);
        }
    }
}

#[cfg(test)]
pub(super) mod test_util;
#[cfg(test)]
mod tests_axis;
#[cfg(test)]
mod tests_copy;
#[cfg(test)]
mod tests_fall;
#[cfg(test)]
mod tests_fall_health;
#[cfg(test)]
mod tests_fall_hold;
#[cfg(test)]
mod tests_fall_nowrite;
#[cfg(test)]
mod tests_fall_server;
#[cfg(test)]
mod tests_head;
#[cfg(test)]
mod tests_head_fit;
#[cfg(test)]
mod tests_live;
#[cfg(test)]
mod tests_panes;
#[cfg(test)]
mod tests_refs_idle;
#[cfg(test)]
mod tests_shell;
#[cfg(test)]
mod tests_tbt_room;
#[cfg(test)]
mod tests_tune_nav;
