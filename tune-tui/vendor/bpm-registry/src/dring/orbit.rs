//! The orbits orbit-builder computes and the IOC serves as
//! `DR:BPM:ORBIT:<name>:<LEAF>`: `FLASH_<event>` and `CLOSED_<event>` per event,
//! `DISPLAY` and `SNAPSHOT`. `POSITION` and `INTENSITY` hold one float64 per
//! ring BPM in `DR:BPM:ORBIT:BPMS` order; a BPM without a new acquisition with
//! beam in the window is NaN, and before an orbit's first cycle both are empty.

use super::status::SeenChange;
use super::{orbit_order, ring_bpms, BPM_COUNT};
use std::collections::HashMap;

/// The TCLK events FLASH and CLOSED orbits are computed on.
pub const ORBIT_EVENTS: [&str; 9] = ["9A", "9B", "9C", "9D", "9E", "96", "97", "98", "LAST"];

/// One of an orbit window's two numbers: a system setting orbit-builder reads
/// (`value` is its default), or a number it fixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPart {
    pub label: &'static str,
    pub setting: Option<&'static str>,
    pub value: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrbitType {
    Flash,
    Closed,
    Display,
    Snapshot,
}

impl OrbitType {
    pub const ALL: [OrbitType; 4] = [
        OrbitType::Flash,
        OrbitType::Closed,
        OrbitType::Display,
        OrbitType::Snapshot,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OrbitType::Flash => "FLASH",
            OrbitType::Closed => "CLOSED",
            OrbitType::Display => "DISPLAY",
            OrbitType::Snapshot => "SNAPSHOT",
        }
    }

    /// Whether there is one orbit per TCLK event.
    pub fn events(self) -> bool {
        matches!(self, OrbitType::Flash | OrbitType::Closed)
    }

    pub fn start(self) -> WindowPart {
        let fixed = WindowPart {
            label: "start turn",
            setting: None,
            value: 0,
        };
        match self {
            OrbitType::Flash => WindowPart {
                setting: Some("FLASH_ORBIT_START_TURN"),
                ..fixed
            },
            OrbitType::Display => WindowPart {
                setting: Some("DISPLAY_ORBIT_START_TURN"),
                ..fixed
            },
            OrbitType::Closed | OrbitType::Snapshot => fixed,
        }
    }

    pub fn turns(self) -> WindowPart {
        match self {
            OrbitType::Flash => WindowPart {
                label: "turns",
                setting: None,
                value: 1,
            },
            OrbitType::Display => WindowPart {
                label: "turns",
                setting: Some("DISPLAY_ORBIT_SIZE"),
                value: 1,
            },
            OrbitType::Closed | OrbitType::Snapshot => WindowPart {
                label: "turns",
                setting: None,
                value: 2000,
            },
        }
    }

    /// Whether `name` is an orbit of this type: the bare label, or for the
    /// per-event types `<LABEL>_<event>` with an alphanumeric event.
    pub fn is_orbit_name(self, name: &str) -> bool {
        if !self.events() {
            return name == self.label();
        }
        name.strip_prefix(self.label())
            .and_then(|r| r.strip_prefix('_'))
            .is_some_and(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
    }

    pub fn orbit_name(self, event: &str) -> String {
        if self.events() {
            format!("{}_{event}", self.label())
        } else {
            self.label().to_string()
        }
    }

    /// The system settings the window reads.
    pub fn settings(self) -> Vec<&'static str> {
        [self.start().setting, self.turns().setting]
            .into_iter()
            .flatten()
            .collect()
    }
}

/// What the orbit says about one BPM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosKind {
    Real,
    /// NaN in the orbit: no new acquisition with beam in its window (red).
    NoData,
    /// No array here, or a BPM the list leaves out (dim).
    Missing,
}

/// Each ring index's slot in the orbit arrays, from `DR:BPM:ORBIT:BPMS` (names
/// separated by commas or spaces). Without the list slot *i* is ring index *i*.
pub fn orbit_slots(bpms: Option<&str>) -> Vec<Option<usize>> {
    let names: Vec<&str> = bpms
        .unwrap_or("")
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|n| !n.is_empty())
        .map(|n| n.strip_prefix("D:").unwrap_or(n))
        .collect();
    if names.is_empty() {
        return (0..BPM_COUNT).map(Some).collect();
    }
    ring_bpms()
        .iter()
        .map(|b| names.iter().position(|n| n == b))
        .collect()
}

/// `WINDOW` as (start turn, turns), or `None` while it has no two finite numbers.
pub fn orbit_window(w: Option<&[f64]>) -> Option<(i64, i64)> {
    match w {
        Some([a, b, ..]) if a.is_finite() && b.is_finite() => {
            Some((a.round() as i64, b.round() as i64))
        }
        _ => None,
    }
}

/// `EVENT_TIME` in ns as unix seconds, or `None` before the first cycle (0).
pub fn event_time(ns: Option<f64>) -> Option<f64> {
    ns.filter(|n| n.is_finite() && *n > 0.0).map(|n| n / 1e9)
}

#[derive(Debug, Clone)]
pub struct DecodedOrbit {
    pub position: Vec<f64>,
    pub intensity: Vec<f64>,
    pub kinds: Vec<PosKind>,
}

pub fn decode_orbit(
    position: Option<&[f64]>,
    intensity: Option<&[f64]>,
    slots: &[Option<usize>],
) -> DecodedOrbit {
    let mut d = DecodedOrbit {
        position: Vec::with_capacity(BPM_COUNT),
        intensity: Vec::with_capacity(BPM_COUNT),
        kinds: Vec::with_capacity(BPM_COUNT),
    };
    for i in 0..BPM_COUNT {
        let slot = slots.get(i).copied().flatten();
        d.intensity.push(
            slot.and_then(|s| intensity.and_then(|a| a.get(s)).copied())
                .unwrap_or(f64::NAN),
        );
        match slot.and_then(|s| position.and_then(|a| a.get(s)).copied()) {
            None => {
                d.kinds.push(PosKind::Missing);
                d.position.push(f64::NAN);
            }
            Some(v) if !v.is_finite() => {
                d.kinds.push(PosKind::NoData);
                d.position.push(f64::NAN);
            }
            Some(v) => {
                d.kinds.push(PosKind::Real);
                d.position.push(v);
            }
        }
    }
    d
}

/// A captured reference: per ring index, NaN where there was no data.
#[derive(Debug, Clone)]
pub struct Reference {
    pub orbit: String,
    pub captured_at: f64,
    pub position: Vec<f64>,
}

impl Reference {
    pub fn position_at(&self, ring_index: usize) -> f64 {
        self.position.get(ring_index).copied().unwrap_or(f64::NAN)
    }

    pub fn positions_at(&self, indices: &[usize]) -> Vec<f64> {
        indices.iter().map(|&i| self.position_at(i)).collect()
    }
}

/// The ring orbit shown, with a reference per orbit and the delta view.
#[derive(Debug, Clone)]
pub struct OrbitState {
    pub orbit_type: OrbitType,
    pub event: String,
    position: Vec<f64>,
    intensity: Vec<f64>,
    kinds: Vec<PosKind>,
    pub seen: Option<SeenChange>,
    pub event_time: Option<f64>,
    pub window: Option<(i64, i64)>,
    refs: HashMap<String, Reference>,
    pub delta_mode: bool,
    pub notice: Option<String>,
}

impl Default for OrbitState {
    fn default() -> Self {
        Self::new()
    }
}

impl OrbitState {
    pub fn new() -> Self {
        Self {
            orbit_type: OrbitType::Flash,
            event: "LAST".into(),
            position: vec![f64::NAN; BPM_COUNT],
            intensity: vec![f64::NAN; BPM_COUNT],
            kinds: vec![PosKind::Missing; BPM_COUNT],
            seen: None,
            event_time: None,
            window: None,
            refs: HashMap::new(),
            delta_mode: false,
            notice: None,
        }
    }

    pub fn name(&self) -> String {
        self.orbit_type.orbit_name(&self.event)
    }

    pub fn position(&self, i: usize) -> f64 {
        self.position[i]
    }

    pub fn intensity(&self, i: usize) -> f64 {
        self.intensity[i]
    }

    pub fn kind(&self, i: usize) -> PosKind {
        self.kinds[i]
    }

    pub fn set(
        &mut self,
        position: Option<&[f64]>,
        intensity: Option<&[f64]>,
        slots: &[Option<usize>],
        seen: Option<SeenChange>,
        event_time: Option<f64>,
        window: Option<(i64, i64)>,
    ) {
        let d = decode_orbit(position, intensity, slots);
        self.position = d.position;
        self.intensity = d.intensity;
        self.kinds = d.kinds;
        self.seen = seen;
        self.event_time = event_time;
        self.window = window;
    }

    /// Forgets the orbit (another one is chosen).
    pub fn clear(&mut self) {
        self.set(None, None, &[], None, None, None);
    }

    pub fn reference(&self) -> Option<&Reference> {
        self.refs.get(&self.name())
    }

    /// The reference delta subtracts right now.
    pub fn active_reference(&self) -> Option<&Reference> {
        if self.delta_mode {
            self.reference()
        } else {
            None
        }
    }

    pub fn capture_reference(&mut self, now: f64) {
        let position = (0..BPM_COUNT)
            .map(|i| {
                if self.kinds[i] == PosKind::Real {
                    self.position[i]
                } else {
                    f64::NAN
                }
            })
            .collect();
        let orbit = self.name();
        self.refs.insert(
            orbit.clone(),
            Reference {
                orbit,
                captured_at: now,
                position,
            },
        );
        self.notice = None;
    }

    /// Adopts a loaded reference for the orbit shown; `r.orbit` stays the
    /// orbit it was captured under.
    pub fn set_reference(&mut self, r: Reference) {
        self.refs.insert(self.name(), r);
        self.notice = None;
    }

    /// The reference for the selected 2-D plot in beam order from injection.
    pub fn reference_plane(&self, vertical: bool) -> Option<Vec<f64>> {
        Some(
            self.reference()?
                .positions_at(orbit_order::ring_indices(vertical)),
        )
    }

    /// Delta on or off; refused (with `notice`) without a reference.
    pub fn toggle_delta(&mut self) {
        if self.delta_mode {
            self.delta_mode = false;
            self.notice = None;
            return;
        }
        if self.reference().is_none() {
            self.notice = Some(format!(
                "\u{394}: no reference under {} \u{2014} capture one first",
                self.name()
            ));
            return;
        }
        self.delta_mode = true;
        self.notice = None;
    }

    pub fn plane(vertical: bool) -> Vec<usize> {
        orbit_order::ring_indices(vertical).to_vec()
    }

    /// Decoding stores NaN at every index without a real orbit position.
    pub fn positions_at(&self, indices: &[usize]) -> Vec<f64> {
        indices.iter().map(|&i| self.position(i)).collect()
    }

    /// A 2-D plane's positions before any delta (the ghost frames).
    pub fn plane_raw(&self, vertical: bool) -> Vec<f64> {
        self.positions_at(orbit_order::ring_indices(vertical))
    }

    /// What a plane's plot draws: raw with the delta applied.
    pub fn plane_values(&self, vertical: bool) -> Vec<f64> {
        self.apply_delta(self.plane_raw(vertical), vertical)
    }

    pub fn apply_delta(&self, values: Vec<f64>, vertical: bool) -> Vec<f64> {
        let Some(r) = self.active_reference() else {
            return values;
        };
        orbit_order::ring_indices(vertical)
            .iter()
            .zip(values)
            .map(|(&i, v)| v - r.position_at(i))
            .collect()
    }

    pub fn plane_kinds(&self, vertical: bool) -> Vec<PosKind> {
        let reference = self.active_reference();
        orbit_order::ring_indices(vertical)
            .iter()
            .map(|&i| match self.kinds[i] {
                PosKind::Real if reference.is_some_and(|r| !r.position_at(i).is_finite()) => {
                    PosKind::Missing
                }
                kind => kind,
            })
            .collect()
    }

    pub fn plane_intensity(&self, vertical: bool) -> Vec<f64> {
        orbit_order::ring_indices(vertical)
            .iter()
            .map(|&i| self.intensity[i])
            .collect()
    }

    /// Full BPM names in the order used by both 2-D plot axes.
    pub fn plane_labels(vertical: bool) -> Vec<String> {
        orbit_order::names(vertical)
            .iter()
            .map(|&name| name.to_owned())
            .collect()
    }

    /// How many of a node's BPMs have data; `None` while none is in an array.
    pub fn node_beam(&self, node: usize) -> Option<usize> {
        let k = &self.kinds[node * 4..node * 4 + 4];
        if k.iter().all(|x| *x == PosKind::Missing) {
            return None;
        }
        Some(k.iter().filter(|x| **x == PosKind::Real).count())
    }
}
