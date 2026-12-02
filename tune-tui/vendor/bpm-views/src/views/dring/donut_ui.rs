//! The Delivery Ring's 3D view on screen: a title row naming the orbit and
//! its reference, then the shared donut widget; its pointer and keys (the
//! widget's first, the page's on `None`), and the axis boxes its Scale and
//! Tolerance chips open, and the stats table Copy / Export take. UI state
//! only: nothing here writes a PV.

use super::donut::{input, reference};
use super::ops::AxisTarget;
use super::state::{DringState, View};
use super::ui::{fg, put};
use crate::export::Table;
use crate::theme;
use crate::views::DashEvent;
use crate::widgets::axis::{AxisDialog, Outcome};
use crate::widgets::donut::{self, DonutEvent};
use bpm_registry::dring::orbit::OrbitType;
use bpm_registry::orbit3d::RefKind;
use crossterm::event::{KeyCode, KeyEvent, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::Frame;

/// The title row's words after the orbit name: what the orbits are
/// measured from, said plainly (a missing closed orbit is not a fault);
/// `shown` is how many orbits the widget draws (a mean needs 2).
pub fn title(s: &DringState, kind: &RefKind, shown: usize) -> String {
    let against = match kind {
        RefKind::Mean(_) if shown < 2 => "no reference yet (a mean needs 2 orbits)".to_string(),
        RefKind::Closed(n) => format!("against closed orbit {n}"),
        RefKind::Loaded(l) => format!("against reference {l} (\u{394})"),
        RefKind::None => "no reference".to_string(),
        RefKind::Mean(_) => match s.orbit.orbit_type {
            OrbitType::Flash => {
                let c = OrbitType::Closed.orbit_name(&s.orbit.event);
                format!("against their mean ({c} not available)")
            }
            OrbitType::Closed => "against their mean".to_string(),
            t => format!("against their mean ({} has no event)", t.label()),
        },
    };
    format!("3D orbits \u{b7} {} \u{b7} {against}", s.orbit.name())
}

/// Draws the view in `area`: the title row, then the widget.
pub fn render(s: &mut DringState, frame: &mut Frame, area: Rect) {
    s.donut.area = area;
    s.donut.hits.clear();
    if area.height < 2 {
        return;
    }
    let refr = reference(s);
    // The count rule now, so the title and the widget agree on it.
    let avail = s.donut_avail();
    s.donut.st.follow(avail);
    let words = title(s, &refr.0, s.donut.st.count);
    put(frame, area.x, area.y, area.width, &words, fg(theme::DIM));
    put(
        frame,
        area.x,
        area.y,
        area.width,
        "3D orbits",
        fg(theme::FG),
    );
    let (name, paused) = (s.orbit.name(), s.ops.live.is_paused());
    let body = Rect {
        y: area.y + 1,
        height: area.height - 1,
        ..area
    };
    let d = &mut s.donut;
    let inp = input(&d.stacks, &d.ring, &name, refr, paused);
    donut::draw(frame, body, &mut d.st, &inp, &mut d.hits);
}

fn inside(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

fn event(s: &mut DringState, e: DonutEvent) -> DashEvent {
    match e {
        DonutEvent::Scale => open_scale(s),
        DonutEvent::Tolerance => open_tol(s),
        DonutEvent::Changed | DonutEvent::None => {}
    }
    DashEvent::Consumed
}

/// The pointer over the view, or a drag it began: the widget's.
pub fn mouse(s: &mut DringState, m: &MouseEvent) -> Option<DashEvent> {
    if s.view != View::Donut {
        return None;
    }
    let held = s.donut.st.cam.drag.is_some() || s.donut.st.slide;
    let tail = matches!(m.kind, MouseEventKind::Drag(_) | MouseEventKind::Up(_));
    if !(inside(s.donut.area, m.column, m.row) || held && tail) {
        return None;
    }
    let avail = s.donut_avail();
    let d = &mut s.donut;
    let e = donut::mouse(&mut d.st, *m, &d.hits, avail);
    Some(event(s, e))
}

/// The widget's keys first; `e` opens the scale box; the rest is the page's.
pub fn key(s: &mut DringState, k: &KeyEvent) -> Option<DashEvent> {
    if s.view != View::Donut {
        return None;
    }
    let avail = s.donut_avail();
    match donut::key(&mut s.donut.st, *k, avail) {
        DonutEvent::None if k.code == KeyCode::Char('e') => Some(event(s, DonutEvent::Scale)),
        DonutEvent::None => None,
        e => Some(event(s, e)),
    }
}

/// The scale box: the mm that reach a quarter of the ring radius.
pub fn open_scale(s: &mut DringState) {
    let hi = 0.25 / f64::from(s.donut.st.ring_units());
    let title = "3D scale (mm at \u{bc} ring radius)";
    s.ops.axis = Some(AxisDialog::new(AxisTarget::DonutScale, title, [0.0, hi]));
}

/// The tolerance box: one number, mm.
pub fn open_tol(s: &mut DringState) {
    let t = s.donut.st.tol;
    let d = AxisDialog::new(AxisTarget::DonutTol, "3D tolerance (mm)", [t, t]).one_number();
    s.ops.axis = Some(d);
}

/// What the scale or tolerance box asked for.
pub fn finish(s: &mut DringState, t: AxisTarget, o: Outcome) {
    let st = &mut s.donut.st;
    let now = s.now;
    match (t, o) {
        (AxisTarget::DonutScale, Outcome::Set([lo, hi])) => {
            if let Err(e) = st.scale.set(lo, hi) {
                s.ops.say(format!("3D scale: {e}"), now);
            }
        }
        (AxisTarget::DonutScale, Outcome::Auto) => st.scale.auto(),
        (AxisTarget::DonutScale, Outcome::Fit) => st.scale.fit(),
        (AxisTarget::DonutTol, Outcome::Set([v, _])) => {
            st.tol = v;
            s.ops.say(format!("3D tolerance {v:.2} mm"), now);
        }
        _ => {}
    }
}

fn num(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.4}")
    } else {
        String::new()
    }
}

/// Copy / Export on the 3D view: per BPM of each drawn plane, rms and max
/// |orbit − reference| over the orbits shown, as the screen measures them.
pub fn stats_table(s: &DringState) -> Table {
    let input = s.donut_input();
    let st = &s.donut.st;
    let mut rows = Vec::new();
    for (vertical, on, names) in [
        (false, st.planes.h(), &s.donut.ring.h_names),
        (true, st.planes.v(), &s.donut.ring.v_names),
    ] {
        let Some(p) = on.then(|| donut::stats(st, &input, vertical)).flatten() else {
            continue;
        };
        let plane = if vertical { "V" } else { "H" };
        for (k, name) in names.iter().enumerate() {
            let at = |v: &[f64]| v.get(k).copied().unwrap_or(f64::NAN);
            rows.push(vec![
                plane.to_string(),
                name.clone(),
                num(at(&p.per_bpm_rms)),
                num(at(&p.per_bpm_max)),
            ]);
        }
    }
    Table {
        headers: ["plane", "BPM", "rms mm", "max mm"]
            .iter()
            .map(|h| h.to_string())
            .collect(),
        rows,
    }
}

/// The stats table in words, for the status row.
pub fn stats_what(s: &DringState) -> String {
    let n = s.donut.st.count.min(s.donut_avail());
    format!("3D stats of {n} orbits, {}", s.orbit.name())
}

/// The hub help's Delivery Ring 3D block (`machine.rs`).
#[rustfmt::skip]
pub const HELP: crate::widgets::help::Rows = &[
    ("DELIVERY RING 3D (pixel terminals only)", ""),
    ("  D / 3D chip", "the orbits as loops around the ring (H in or out within the ring plane, V above or below it) · D or Esc goes back"),
    ("  xterm", "only in a pixel terminal (Ghostty, kitty): in xterm or tmux no 3D chip, and D says so"),
    ("  orbits", "each settled orbit of the source shown while Live, up to 500 per orbit name · a pause holds them · another source shows its own"),
    ("  slider", "click or drag the bar, ◀ ▶, , . Home End: the newest 1 … all · newest bright, older fading"),
    ("  reference", "FLASH: CLOSED_<event> (watched only while the view is on; held while paused, read once if the view opens paused) · its own mean on CLOSED, DISPLAY, SNAPSHOT or with the closed orbit off · Δ on: the reference"),
    ("  stats", "per plane: within / beyond the tolerance of the reference · rms, max and the worst BPMs · no-data BPMs are gaps"),
    ("  tol / scale", "click tol for one number (0.50 mm) · click scale or e for the mm at ¼ ring radius · auto only grows"),
    ("  camera", "H V H+V · Top Tilt Flat (chips; t is still TBT) · drag spins, wheel zooms · 0 resets"),
    ("  Copy / Export", "per BPM rms and max of each plane drawn · CSV dring-donut-<UTC> and a PNG"),
];
