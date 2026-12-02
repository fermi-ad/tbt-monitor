//! What the waterfall's chips and keys do: `w` on/off, `[ ]` / `◀ ▶` the
//! window, the source chips, the Q box (`Q`), Copy. UI state only: nothing
//! here writes a PV.

use super::super::state::{DringState, View};
use super::fall::{server_shown, FallSource, LOCAL_Q, SERVER_Q};
use super::server_tune::ServerTune;
use super::{copy, fall_tables, AxisTarget, OpsAction};
use crate::widgets::axis::{AxisDialog, Outcome};
use bpm_registry::dring::tbt_tune;
use pv_registry::Handle;

/// The waterfall's actions; any other is left alone.
pub fn apply(s: &mut DringState, a: &OpsAction, registry: &Handle) {
    match a {
        OpsAction::Waterfall => toggle(s, registry),
        OpsAction::Window(dir) => step(s, *dir),
        OpsAction::FallQ => open_q_box(s),
        OpsAction::CopyFall => {
            let t = fall_tables::fall_table(s);
            copy::copy(s, &t, "tune waterfall");
        }
        OpsAction::CopyFft => {
            let t = fall_tables::fft_table(s);
            copy::copy(s, &t, "FFT spectra");
        }
        OpsAction::FallSource(src) => choose(s, *src),
        _ => {}
    }
}

/// `w`: from the Overview, TBT with the cursor's BPM, then the waterfall;
/// in TBT, the waterfall on or off (unless it is the last pane on).
pub fn toggle(s: &mut DringState, registry: &Handle) {
    if s.view == View::Overview {
        let c = s.cursor;
        s.open_tbt(c, registry);
        s.ops.fall.on = true;
    } else if !super::panes::keeps_last(s, super::panes::Pane::Waterfall) {
        s.ops.fall.on = !s.ops.fall.on;
    }
    if !s.ops.fall.on {
        // Its PVs go with it; a later RESULT starts afresh.
        s.ops.fall.server = ServerTune::default();
        s.ops.fall.follow = FallSource::Local;
    }
    s.replan(registry);
}

/// `[` / `]` and `◀ ▶`: the next window length (Local only).
pub fn step(s: &mut DringState, dir: i32) {
    if server_shown(s) {
        let now = s.now;
        s.ops.say(
            "the server sets its own windows: \u{25c0} \u{25b6} step Local's",
            now,
        );
        return;
    }
    s.ops.fall.window = tbt_tune::step_window(s.ops.fall.window, dir);
}

/// A source chip's click.
pub fn choose(s: &mut DringState, src: FallSource) {
    if src == FallSource::Server {
        if let Some(why) = s.ops.fall.server.unavailable(&s.feed) {
            let now = s.now;
            s.ops.say(why, now);
            return;
        }
    }
    s.ops.fall.chosen = Some(src);
}

/// The Q box for the source shown: Server's real tune 0 to 1, Local's
/// folded tune 0 to 0.5.
pub fn open_q_box(s: &mut DringState) {
    let server = server_shown(s);
    let f = &mut s.ops.fall;
    f.q_box_server = server;
    let (title, shown, limits) = if server {
        let shown = match f.q_server.range().filter(|_| f.q_server.is_set()) {
            Some(r) => r,
            None => f.server.auto_union(),
        };
        ("Server tune range (Q)", shown, SERVER_Q)
    } else {
        ("Local tune range (Q, folded)", f.q_hold(), LOCAL_Q)
    };
    let d = AxisDialog::new(AxisTarget::FallQ, title, shown).with_limits(limits);
    s.ops.axis = Some(d);
}

/// Set, Auto, or Fit (Auto, and the colour scales start again) on the
/// range of the source the box was opened on.
pub fn finish_q_box(s: &mut DringState, o: Outcome) {
    let f = &mut s.ops.fall;
    let hold = if f.q_box_server {
        &mut f.q_server
    } else {
        &mut f.q
    };
    match o {
        Outcome::Set([lo, hi]) => {
            let _ = hold.set(lo, hi);
        }
        Outcome::Auto => hold.auto(),
        Outcome::Fit => {
            hold.fit();
            f.refit_colours();
        }
        Outcome::Cancel | Outcome::Open => {}
    }
}

/// The waterfall's own switch, said: unchosen, Local gives way to Server
/// on its first valid RESULT, and Server then stays.
pub const TO_SERVER: &str =
    "tune waterfall: Server (DR:BPM:TUNE:RESULT) \u{b7} click Local for the picked BPMs";

/// Called each tick while not paused (so a pause never changes the source):
/// the newest RESULT is taken in, and what it says (or why it was refused)
/// said when that changes; the first valid one, unchosen, switches to
/// Server, said.
pub fn tick(s: &mut DringState) -> bool {
    if !s.ops.fall.on || s.view != View::Tbt {
        return false;
    }
    let (mut changed, said) = s.ops.fall.server.take(&s.feed);
    let now = s.now;
    let f = &mut s.ops.fall;
    if f.follow == FallSource::Local && f.server.valid(&s.feed) {
        f.follow = FallSource::Server;
        if f.chosen.is_none() {
            s.ops.say(TO_SERVER, now);
        }
        changed = true;
    }
    // Said last, so the server's own words stay on the status row.
    if let Some(m) = said {
        s.ops.say(m, now);
    }
    changed
}
