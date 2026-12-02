//! The tune waterfall, a mode of the TBT view: tune against turn, one panel
//! per plane, from one of two sources.
//!
//! - **Local**: the panel's BPM ([`fall_bpms`]) — its 30000-turn position
//!   array cut into windows of `window` turns, step half a window, each
//!   detrended and searched for a clear line in `tbt_tune::BAND`. One BPM
//!   sees the tune folded into 0..0.5, so its titles name `1 − q` too.
//! - **Server**: the measurement `DR:BPM:TUNE:RESULT` (`server_tune.rs`),
//!   read only, drawn at the real tune it reports.
//!
//! Each source has its own tune range (`q`, `q_server`). A local panel is
//! recomputed only when its BPM, that BPM's arrays (`turn_version`) or the
//! window change, never per frame; paused, the arrays are held, so is the
//! picture. The colour scale holds like an auto axis: its maximum only grows,
//! `Fit` in the Q box resets it. Actions are in `fall_actions.rs`, drawing in
//! `fall_draw.rs`. Nothing here writes a PV.

use super::super::state::DringState;
use super::server_tune::ServerTune;
use crate::widgets::axis::AxisHold;
use bpm_registry::dring::tbt_tune::{self, BAND, WINDOW};
use bpm_registry::dring::{bpm_at, plane_of};
use bpm_registry::tune_scan::{in_band, TuneRow};
use bpm_registry::Plane;
use ratatui::layout::Rect;

pub use super::fall_actions::{apply, tick};
pub use super::fall_draw::render;

/// Where the waterfall's rows come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallSource {
    Server,
    Local,
}

/// One plane's local waterfall.
#[derive(Debug, Clone)]
pub struct FallPanel {
    pub bpm: Option<usize>,
    /// The rows, or why there are none (said in dim text).
    pub rows: Result<Vec<TuneRow>, String>,
    /// Colours, 0..1, one row per window (`norm_for`).
    pub norm: Vec<Vec<f64>>,
}

impl Default for FallPanel {
    fn default() -> Self {
        Self {
            bpm: None,
            rows: Err(String::new()),
            norm: Vec::new(),
        }
    }
}

/// What a local panel was computed from: its BPM, that BPM's arrays, the
/// window.
type PanelKey = (Option<usize>, u64, usize);

pub struct FallState {
    pub on: bool,
    /// Turns per window, one of `tbt_tune::WINDOWS`.
    pub window: usize,
    /// Local's tune range (0..0.5); auto is all of it.
    pub q: AxisHold,
    /// Server's tune range (0..1); auto is its own band or grid.
    pub q_server: AxisHold,
    /// The open Q box sets Server's range (it was opened on Server).
    pub q_box_server: bool,
    /// H, V.
    pub panels: [FallPanel; 2],
    keys: [Option<PanelKey>; 2],
    color_max: [f64; 2],
    /// The operator's choice; `None` follows [`FallState::follow`].
    pub chosen: Option<FallSource>,
    /// What the waterfall shows unchosen: Local until a valid RESULT first
    /// arrives (while Live), then Server for good: an invalid or lost RESULT
    /// is shown dim with its reason, never swapped for Local.
    pub follow: FallSource,
    pub server: ServerTune,
    /// Where each panel's picture was drawn last (H, V).
    pub drawn: [Rect; 2],
}

impl Default for FallState {
    fn default() -> Self {
        Self {
            on: false,
            window: WINDOW,
            q: AxisHold::default(),
            q_server: AxisHold::default(),
            q_box_server: false,
            panels: Default::default(),
            keys: [None; 2],
            color_max: [0.0; 2],
            chosen: None,
            follow: FallSource::Local,
            server: ServerTune::default(),
            drawn: [Rect::default(); 2],
        }
    }
}

pub const PLANES: [&str; 2] = ["H", "V"];

/// Local's limits, and Server's (the real tune).
pub const LOCAL_Q: [f64; 2] = [0.0, 0.5];
pub const SERVER_Q: [f64; 2] = [0.0, 1.0];

impl FallState {
    /// Local's tune range: set, else all of 0..0.5.
    pub fn q_hold(&self) -> [f64; 2] {
        self.q
            .range()
            .filter(|_| self.q.is_set())
            .unwrap_or(LOCAL_Q)
    }

    /// Server panel `k`'s tune range: set, else its own auto range.
    pub fn q_server_range(&self, k: usize) -> [f64; 2] {
        match self.q_server.range().filter(|_| self.q_server.is_set()) {
            Some(r) => r,
            None => self.server.auto_range(k),
        }
    }

    /// `Fit`: the colour scales start again from the data shown.
    pub fn refit_colours(&mut self) {
        self.color_max = [0.0; 2];
        self.keys = [None; 2];
        self.server.refit_colours();
    }

    pub fn color_max(&self) -> [f64; 2] {
        self.color_max
    }
}

/// Per plane: the cursor if it is picked and of that plane, else the first
/// pick of that plane (Delivery Ring BPMs are single-plane).
pub fn fall_bpms(s: &DringState) -> [Option<usize>; 2] {
    let picks: Vec<usize> = s.tbt.traces().iter().map(|t| t.0).collect();
    let mut out = [None; 2];
    for (k, plane) in [Plane::Horizontal, Plane::Vertical].into_iter().enumerate() {
        let of = |i: &usize| plane_of(bpm_at(*i)) == plane;
        out[k] = picks
            .iter()
            .find(|i| **i == s.cursor && of(i))
            .or_else(|| picks.iter().find(|i| of(i)))
            .copied();
    }
    out
}

/// The Server source is shown: chosen, or followed (`FallState::follow`).
pub fn server_shown(s: &DringState) -> bool {
    s.ops.fall.chosen.unwrap_or(s.ops.fall.follow) == FallSource::Server
}

/// Recomputes each local panel whose BPM, arrays or window changed.
pub fn refresh(s: &mut DringState) {
    if !s.ops.fall.on {
        return;
    }
    let window = s.ops.fall.window;
    for (k, bpm) in fall_bpms(s).into_iter().enumerate() {
        let key = (bpm, bpm.map_or(0, |i| s.turn_version(i)), window);
        if s.ops.fall.keys[k] == Some(key) {
            continue;
        }
        let rows = match bpm {
            None => Err(format!("pick a {} BPM", PLANES[k])),
            Some(i) if s.held_back(i) => Err("picked while paused \u{2014} Live loads it".into()),
            Some(i) => match s.turns(i).filter(|d| !d.position.is_empty()) {
                Some(d) => tbt_tune::waterfall(&d.position, window),
                None => Err("waiting for the array".into()),
            },
        };
        let fall = &mut s.ops.fall;
        if fall.panels[k].bpm != bpm {
            fall.color_max[k] = 0.0;
        }
        let norm = match &rows {
            Ok(r) => norm_for(r, window, &mut fall.color_max[k]),
            Err(_) => Vec::new(),
        };
        fall.panels[k] = FallPanel { bpm, rows, norm };
        fall.keys[k] = Some(key);
    }
}

/// `ln(1 + m)` of each row's in-band magnitudes over a held maximum, which
/// grows to the largest seen and never shrinks.
fn norm_for(rows: &[TuneRow], window: usize, held: &mut f64) -> Vec<Vec<f64>> {
    let banded: Vec<Vec<f64>> = rows
        .iter()
        .map(|r| {
            in_band(&r.mags, window, &BAND)
                .into_iter()
                .map(|m| (1.0 + m.max(0.0)).ln())
                .collect()
        })
        .collect();
    let now = banded.iter().flatten().fold(0.0_f64, |a, &b| a.max(b));
    *held = held.max(now);
    let top = held.max(1e-12);
    banded
        .into_iter()
        .map(|r| r.into_iter().map(|v| v / top).collect())
        .collect()
}
