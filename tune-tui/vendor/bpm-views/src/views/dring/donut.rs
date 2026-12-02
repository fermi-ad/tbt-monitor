//! The Delivery Ring's 3D view, the data side: one orbit stack per orbit
//! name (pushed once per settled acquisition while Live), the reference the
//! view measures from, and the widget's input. Drawing, keys and the axis
//! boxes are `donut_ui.rs`; the widget is `widgets::donut`.
//!
//! Reference: Δ on with a reference → that reference (`Loaded`); a FLASH
//! orbit → `CLOSED_<event>` POSITION, watched **only while the view is on**
//! (`DringState::replan`); the closed orbit off, empty or lost, a CLOSED
//! source, or DISPLAY / SNAPSHOT (no event) → the mean of the orbits shown,
//! which the widget takes itself. Only in a pixel terminal
//! (`widgets::donut::available`): in xterm the view, the closed-orbit watch
//! and the stacking are all off. Read only: nothing here writes a PV.

use super::state::{DringState, View};
use crate::widgets::donut::{available, DonutInput, DonutState, Hits};
use bpm_registry::dring::orbit::{decode_orbit, orbit_slots, OrbitType, PosKind};
use bpm_registry::dring::status::fmt_clock_utc;
use bpm_registry::dring::{bpm_at, h_indices, orbit_builder_pv, orbit_pv, v_indices, BPM_COUNT};
use bpm_registry::orbit3d::{valid, Orbit3, OrbitStack, RefKind};
use ratatui::layout::Rect;
use std::collections::HashMap;

/// Orbits kept per orbit name.
pub const HISTORY: usize = 500;
/// Default max |orbit − reference| still on it, mm.
pub const TOLERANCE_MM: f64 = 0.5;

/// The ring's BPMs per plane: ring indices and names.
pub struct Ring {
    pub h_idx: Vec<usize>,
    pub v_idx: Vec<usize>,
    pub h_names: Vec<String>,
    pub v_names: Vec<String>,
}

/// The same-event closed orbit, as last read while Live.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosedRef {
    pub name: String,
    pub h: Vec<f64>,
    pub v: Vec<f64>,
    seq: u64,
}

/// The view's state (`DringState::donut`).
pub struct Donut3 {
    pub st: DonutState,
    /// The widget's click targets, refilled by each draw.
    pub hits: Hits,
    pub stacks: HashMap<String, OrbitStack>,
    /// The view `D` (or Esc) goes back to.
    pub back: View,
    /// Where the view was last drawn (pointer routing).
    pub area: Rect,
    pub closed: Option<ClosedRef>,
    pub ring: Ring,
}

impl Default for Donut3 {
    fn default() -> Self {
        let names = |idx: &[usize]| idx.iter().map(|&i| bpm_at(i).to_string()).collect();
        let (h_idx, v_idx) = (h_indices(), v_indices());
        Self {
            st: DonutState::new(TOLERANCE_MM),
            hits: Hits::new(),
            stacks: HashMap::new(),
            back: View::Overview,
            area: Rect::default(),
            closed: None,
            ring: Ring {
                h_names: names(&h_idx),
                v_names: names(&v_idx),
                h_idx,
                v_idx,
            },
        }
    }
}

/// The closed orbit the view would measure from, while it is on and the
/// source is FLASH: `CLOSED_<event>`.
pub fn closed_name(s: &DringState) -> Option<String> {
    (s.view == View::Donut && s.orbit.orbit_type == OrbitType::Flash && available())
        .then(|| OrbitType::Closed.orbit_name(&s.orbit.event))
}

/// Paused, with the view wanting a closed orbit it does not have yet (it
/// opened while paused): read it once, when it arrives.
pub fn unread_while_paused(s: &DringState) -> bool {
    let want = closed_name(s);
    want.is_some() && s.donut.closed.as_ref().map(|c| &c.name) != want.as_ref()
}

/// Takes in the closed orbit (called while Live, and once while paused
/// for a view opened then); true when it changed.
pub fn tick(s: &mut DringState) -> bool {
    let next = closed_name(s).and_then(|name| {
        let pv = orbit_pv(&name, "POSITION");
        let sample = s.feed.sample(&pv).filter(|x| x.connected())?;
        let seq = sample.seq;
        if let Some(c) = s
            .donut
            .closed
            .as_ref()
            .filter(|c| c.name == name && c.seq == seq)
        {
            return Some(c.clone());
        }
        let slots = orbit_slots(s.feed.text(&orbit_builder_pv("BPMS")));
        let d = decode_orbit(s.feed.array(&pv), None, &slots);
        let plane = |idx: &[usize]| -> Vec<f64> {
            idx.iter()
                .map(|&i| match d.kinds[i] {
                    PosKind::Real => d.position[i],
                    _ => f64::NAN,
                })
                .collect()
        };
        let (h, v) = (plane(&s.donut.ring.h_idx), plane(&s.donut.ring.v_idx));
        h.iter()
            .chain(&v)
            .any(|x| valid(*x))
            .then_some(ClosedRef { name, h, v, seq })
    });
    let changed = next != s.donut.closed;
    s.donut.closed = next;
    changed
}

/// What the view measures from now: kind and H, V vectors (empty under
/// `Mean`, which the widget takes over the orbits it shows).
pub fn reference(s: &DringState) -> (RefKind, Vec<f64>, Vec<f64>) {
    if let Some(r) = s.orbit.active_reference() {
        let label = format!("{} {} UTC", r.orbit, fmt_clock_utc(r.captured_at));
        return (
            RefKind::Loaded(label),
            r.positions_at(&s.donut.ring.h_idx),
            r.positions_at(&s.donut.ring.v_idx),
        );
    }
    match (&s.donut.closed, s.orbit.orbit_type) {
        (Some(c), OrbitType::Flash) => (RefKind::Closed(c.name.clone()), c.h.clone(), c.v.clone()),
        _ => (RefKind::Mean(0), vec![], vec![]),
    }
}

/// The widget's input from the page's parts (split so `draw` can take the
/// widget state mutably beside it).
pub fn input<'a>(
    stacks: &'a HashMap<String, OrbitStack>,
    ring: &'a Ring,
    name: &str,
    (ref_kind, reference, reference_v): (RefKind, Vec<f64>, Vec<f64>),
    paused: bool,
) -> DonutInput<'a> {
    DonutInput {
        orbits: stacks.get(name).map_or(Vec::new(), |k| k.last(k.len())),
        reference,
        reference_v,
        ref_kind,
        ref_note: None,
        h_names: &ring.h_names,
        v_names: &ring.v_names,
        n_ring: BPM_COUNT,
        h_ring_index: &ring.h_idx,
        v_ring_index: &ring.v_idx,
        paused,
    }
}

impl DringState {
    pub fn donut_input(&self) -> DonutInput<'_> {
        let paused = self.ops.live.is_paused();
        let r = reference(self);
        input(
            &self.donut.stacks,
            &self.donut.ring,
            &self.orbit.name(),
            r,
            paused,
        )
    }

    /// Orbits of the orbit shown (its stack's length).
    pub fn donut_avail(&self) -> usize {
        self.donut
            .stacks
            .get(&self.orbit.name())
            .map_or(0, OrbitStack::len)
    }

    /// A settled orbit landed while Live: onto its name's stack, both planes
    /// before any Δ, stamped with its event time (or when it changed).
    /// POSITION and EVENT_TIME can settle on separate ticks, in either
    /// order, so a half-arrived orbit is never pushed: an event orbit waits
    /// for its event time, positions equal to the newest's are the same
    /// orbit (its event time came first), and a stamp already on the stack
    /// is an old event time (its positions came first).
    pub fn push_orbit3(&mut self) {
        // No stacking where the view is never offered (a text terminal).
        if !available() {
            return;
        }
        let h = self.orbit.positions_at(&self.donut.ring.h_idx);
        let v = self.orbit.positions_at(&self.donut.ring.v_idx);
        if !h.iter().chain(&v).any(|x| valid(*x)) {
            return;
        }
        let event = self.orbit.event_time;
        if self.orbit.orbit_type.events() && event.is_none() {
            return;
        }
        let stamp = event
            .or(self.orbit.seen.map(|c| c.changed))
            .unwrap_or(self.now);
        let stack = self
            .donut
            .stacks
            .entry(self.orbit.name())
            .or_insert_with(|| OrbitStack::new(HISTORY));
        let all = stack.last(stack.len());
        let repeat = all.last().is_some_and(|o| same(&o.h, &h) && same(&o.v, &v));
        if repeat || all.iter().any(|o| o.stamp == stamp) {
            return;
        }
        stack.push(Orbit3 {
            stamp,
            label: fmt_clock_utc(stamp),
            h,
            v,
        });
    }

    /// `D`: the 3D view, or back to the view it was opened from.
    pub fn toggle_donut(&mut self, registry: &pv_registry::Handle) {
        let v = if self.view == View::Donut {
            self.donut.back
        } else {
            View::Donut
        };
        self.show_view(v, registry);
    }
}

/// Equal value for value, a gap equal to a gap.
fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x == y || (x.is_nan() && y.is_nan()))
}
