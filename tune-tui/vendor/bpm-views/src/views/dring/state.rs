//! The Delivery Ring page's state: what is selected, what is subscribed, the
//! orbit shown, the TBT traces and their spectra. No drawing here. Writes live in
//! `controls.rs`.

use super::controls::ControlsState;
use super::feed::{Feed, Level};
use super::writes::Writes;
use crate::widgets::dense_plot::DensePlotState;
use bpm_registry::dring::listing::{
    first_shown_of_node, snap_rows, step_rows, visible_rows, Filter,
};
use bpm_registry::dring::orbit::{event_time, orbit_slots, orbit_window, OrbitState, OrbitType};
use bpm_registry::dring::spectrum::{turn_spectrum, Gaps, SpectrumError, TurnSpectrum};
use bpm_registry::dring::status::{since_seen_change, NodeStack, HB_OK_WITHIN};
use bpm_registry::dring::tbt::{turn_data, TbtSet, TurnData};
use bpm_registry::dring::test_mode::{
    bpm_verdicts, is_test_mode, per_ring, test_mode_leftovers, test_mode_of, BpmVerdict,
    TestModeState,
};
use bpm_registry::dring::{
    bpm_at, bpm_pv, node_pv, orbit_builder_pv, orbit_pv, setting_pv, test_pv, BPM_COUNT, NODES,
    SETTINGS,
};
use pv_registry::Handle;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

pub const GHOST_DEPTHS: [usize; 4] = [4, 8, 16, 32];
/// One settled orbit's H and V positions.
type GhostFrame = (Vec<f64>, Vec<f64>);
const GHOST_KEEP: usize = 32;

/// A trace waits this long for its other array before it is drawn as it stands.
const PAIR_WAIT: f64 = 1.5;
/// How long after first sight a silent `PROCESSING_DONE` means the legacy stack.
const STACK_GRACE: f64 = 5.0;

pub const NODE_LEAVES: [&str; 8] = [
    "CONTROLLER_HEARTBEAT",
    "LAST_TRIGGER_TIME",
    "READOUT_TIME",
    "PROCESSING_TIME",
    "PROCESSING_DONE",
    "GATE_MARKER_DELAY",
    "GAIN",
    "DELAY",
];
pub const TEST_SETTINGS: [&str; 4] = [
    "TEST_MODE",
    "TEST_MODE_MINUTES",
    "TEST_MODE_EXPIRES",
    "TEST_MODE_STATUS",
];
pub const TEST_LEAVES: [&str; 8] = [
    "RESULT",
    "TIME",
    "STAGES",
    "STAGE_RESULT",
    "BPM_RESULT",
    "EXPECTED_POSITION",
    "EXPECTED_INTENSITY",
    "FAILURES",
];

pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Overview,
    Tbt,
    /// The server's measurement, its provenance and shared settings.
    Tune,
    /// The 3D orbit donut (`donut.rs`, `donut_ui.rs`).
    Donut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Settings,
    Test,
    Log,
}

/// What the spectrum transforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FftSource {
    Position,
    Intensity,
}

struct TurnCache {
    /// The arm's shot taken in, while armed (`arm.rs`).
    arm_seq: Option<u64>,
    p_seq: u64,
    i_seq: u64,
    moved_at: Option<f64>,
    version: u64,
    data: TurnData,
}

pub struct TraceSpectrum {
    pub bpm: usize,
    pub slot: usize,
    pub result: Result<TurnSpectrum, SpectrumError>,
    pub mags: Vec<f64>,
    pub x_scale: f64,
}

type FftKey = (Vec<(usize, u64)>, usize, usize, Gaps, FftSource);

/// The spectrum's switches and its last result.
pub struct FftState {
    pub on: bool,
    pub source: FftSource,
    pub gaps: Gaps,
    key: Option<FftKey>,
    pub spectra: Vec<TraceSpectrum>,
}

/// One PV list for the whole page. Over direct PVA a monitor costs little and
/// sends only on change, so everything is watched all the time except the TBT
/// arrays (30000 elements each): those only for the BPMs picked, while the view
/// is open. The waterfall and the TUNE view use the same four result and
/// health monitors. Only the TUNE editor or an outstanding request adds
/// settings monitors in `replan`.
pub fn plan(orbit_name: &str, tbt: Option<&[usize]>, tune: bool) -> Vec<String> {
    let mut p = Vec::with_capacity(500);
    for n in NODES {
        p.extend(NODE_LEAVES.iter().map(|l| node_pv(n, l)));
    }
    for leaf in ["POSITION", "INTENSITY", "EVENT_TIME", "WINDOW"] {
        p.push(orbit_pv(orbit_name, leaf));
    }
    p.push(orbit_builder_pv("BPMS"));
    p.push(orbit_builder_pv("HEARTBEAT"));
    for s in SETTINGS {
        p.push(setting_pv(s.name));
    }
    p.extend(TEST_SETTINGS.iter().map(|s| setting_pv(s)));
    p.extend(TEST_LEAVES.iter().map(|l| test_pv(l)));
    for i in 0..BPM_COUNT {
        p.push(bpm_pv(bpm_at(i), "THRESHOLD"));
    }
    for i in tbt.unwrap_or(&[]) {
        p.push(bpm_pv(bpm_at(*i), "POSITION"));
        p.push(bpm_pv(bpm_at(*i), "INTENSITY"));
    }
    if tune {
        use bpm_registry::dring::tune_result::{pv, WATCHED};
        p.extend(WATCHED.iter().map(|l| pv(l)));
    }
    p
}

#[derive(PartialEq)]
struct PlanKey {
    orbit: String,
    picks: Option<Vec<usize>>,
    tune_result: bool,
    injection: bool,
    tune_settings: bool,
    closed: Option<String>,
    /// The event arm's clock PV while armed in TBT (`arm.rs`).
    arm: Vec<String>,
}

pub struct DringState {
    pub feed: Feed,
    pub writes: Writes,
    pub controls: ControlsState,
    pub view: View,
    pub panel: Option<Panel>,
    pub node: usize,
    pub cursor: usize,
    pub filter: Filter,
    pub orbit: OrbitState,
    pub ghosts_on: bool,
    pub ghost_depth: usize,
    ghost_rings: HashMap<String, VecDeque<GhostFrame>>,
    settle_pending: bool,
    orbit_seq: (u64, u64, u64, u64, u64),
    pub tbt: TbtSet,
    turns: BTreeMap<usize, TurnCache>,
    pub fft: FftState,
    pub tune: super::tune::TuneState,
    left_gains: HashSet<String>,
    left_values: HashMap<String, Option<f64>>,
    left_status: Option<String>,
    last_mode: Option<TestModeState>,
    pub test_ended_at: Option<f64>,
    plan_key: Option<PlanKey>,
    pub plan_builds: u32,
    pub now: f64,
    pub h_plot: DensePlotState,
    pub v_plot: DensePlotState,
    pub pos_plot: DensePlotState,
    pub int_plot: DensePlotState,
    pub fft_plot: DensePlotState,
    pub table_scroll: usize,
    pub table_follow: bool,
    pub defs_tab: bool,
    pub ops: super::ops::OpsState,
    pub donut: super::donut::Donut3,
    /// The TBT event arm (`arm.rs`); Off draws the newest arrays as before.
    pub arm: crate::views::event_arm::Arm,
}

impl Default for DringState {
    fn default() -> Self {
        Self::new()
    }
}

impl DringState {
    pub fn new() -> Self {
        Self {
            feed: Feed::new(),
            writes: Writes::new(),
            controls: ControlsState::new(),
            view: View::Overview,
            panel: None,
            node: 0,
            cursor: 0,
            filter: Filter::default(),
            orbit: OrbitState::new(),
            ghosts_on: false,
            ghost_depth: 16,
            ghost_rings: HashMap::new(),
            settle_pending: false,
            orbit_seq: (0, 0, 0, 0, 0),
            tbt: TbtSet::default(),
            turns: BTreeMap::new(),
            fft: FftState {
                on: false,
                source: FftSource::Position,
                gaps: Gaps::LongestRun,
                key: None,
                spectra: Vec::new(),
            },
            tune: super::tune::TuneState::default(),
            left_gains: HashSet::new(),
            left_values: HashMap::new(),
            left_status: None,
            last_mode: None,
            test_ended_at: None,
            plan_key: None,
            plan_builds: 0,
            now: now_secs(),
            h_plot: DensePlotState::new().with_pixels(true),
            v_plot: DensePlotState::new().with_pixels(true),
            pos_plot: DensePlotState::new().with_pixels(true),
            int_plot: DensePlotState::new().with_pixels(true),
            fft_plot: DensePlotState::new().with_pixels(true),
            table_scroll: 0,
            table_follow: true,
            defs_tab: false,
            ops: super::ops::OpsState::default(),
            donut: super::donut::Donut3::default(),
            arm: crate::views::event_arm::Arm::new(
                bpm_registry::event_arm::DR_DEFAULT_EVENT,
                bpm_registry::event_arm::DR_RULE,
            ),
        }
    }

    // ---- plan ------------------------------------------------------------

    /// Subscribes to what the page needs now. Built only when the orbit, the view
    /// or the picks change, not on every tick: it is some 400 strings.
    pub fn replan(&mut self, registry: &Handle) {
        self.sync_arm();
        let picks = (self.view == View::Tbt)
            .then(|| self.tbt.traces().iter().map(|t| t.0).collect::<Vec<_>>());
        let key = PlanKey {
            orbit: self.orbit.name(),
            picks,
            injection: self.view == View::Tune,
            tune_result: self.view == View::Tune || (self.view == View::Tbt && self.ops.fall.on),
            tune_settings: (self.view == View::Tune
                && (self.tune.editor.open
                    || (self.tune.browser.open
                        && self.tune.browser.pane == super::tune::browser::Pane::Private)))
                || self.tune.pending.is_some(),
            closed: super::donut::closed_name(self),
            arm: if self.view == View::Tbt {
                self.arm.pvs()
            } else {
                Vec::new()
            },
        };
        if self.plan_key.as_ref() == Some(&key) {
            return;
        }
        let mut p = plan(&key.orbit, key.picks.as_deref(), key.tune_result);
        if key.injection {
            p.push(bpm_registry::dring::tune_result::pv(
                bpm_registry::dring::injection::RESULT_LEAF,
            ));
        }
        if key.tune_settings {
            use super::tune::transport::SETTINGS_LEAVES;
            use bpm_registry::dring::tune_result::pv;
            p.extend(SETTINGS_LEAVES.iter().map(|leaf| pv(leaf)));
        }
        p.extend(key.closed.as_ref().map(|c| orbit_pv(c, "POSITION")));
        p.extend(key.arm.iter().cloned());
        // Feed drops samples with their monitors. A new monitor can start
        // at the same sequence number as the old one.
        if let Some(old) = &self.plan_key {
            if old.picks.is_some() && key.picks.is_none() {
                for trace in self.turns.values_mut() {
                    trace.p_seq = 0;
                    trace.i_seq = 0;
                    trace.moved_at = None;
                }
            }
            if old.injection && !key.injection {
                self.tune.reset_injection();
            }
            if old.tune_result && !key.tune_result {
                self.tune.reset_result_monitor();
            }
            if old.tune_settings && !key.tune_settings {
                self.tune.reset_settings_monitors();
            }
        }
        self.feed.apply_plan(registry, &p);
        self.plan_key = Some(key);
        self.plan_builds += 1;
    }

    // ---- selection -------------------------------------------------------

    pub fn rows(&self) -> Vec<usize> {
        visible_rows(&self.filter)
    }

    pub fn set_cursor(&mut self, i: usize) {
        self.cursor = i;
        self.select_node_only(i / 4);
        self.table_follow = true;
    }

    fn select_node_only(&mut self, n: usize) {
        self.node = n;
        self.controls.follow_node(n);
    }

    /// A node column clicked: its first BPM the table shows takes the cursor.
    pub fn select_node(&mut self, n: usize) {
        self.select_node_only(n);
        if let Some(i) = first_shown_of_node(n, &self.filter) {
            self.cursor = i;
            self.table_follow = true;
        }
    }

    /// The next (`delta` +1) or previous node with a BPM the table shows.
    pub fn step_node(&mut self, delta: i32) {
        for k in 1..=30_i32 {
            let n = (self.node as i32 + k * delta).rem_euclid(30) as usize;
            if first_shown_of_node(n, &self.filter).is_some() {
                self.select_node(n);
                return;
            }
        }
    }

    pub fn move_cursor(&mut self, delta: i32) {
        let next = step_rows(self.cursor, delta, &self.rows());
        self.set_cursor(next);
    }

    pub fn snap_cursor(&mut self) {
        let next = snap_rows(self.cursor, &self.rows());
        self.set_cursor(next);
    }

    // ---- view ------------------------------------------------------------

    /// TBT opens with the selected BPM if nothing is picked yet.
    pub fn show_view(&mut self, v: View, registry: &Handle) {
        // The 3D view only where the terminal draws pixels; xterm says so.
        if v == View::Donut && !crate::widgets::donut::available() {
            let now = self.now;
            self.ops.say(crate::widgets::donut::NEEDS_PIXELS, now);
            return;
        }
        if v == View::Tbt && self.tbt.traces().is_empty() {
            self.tbt.toggle(self.cursor);
        }
        if v == View::Donut && self.view != View::Donut {
            self.donut.back = self.view;
        }
        if v == View::Tune {
            self.panel = None;
        } else if self.view == View::Tune {
            self.tune.action(
                super::tune::TuneAction::Close,
                registry,
                &self.feed,
                self.now,
            );
        }
        self.view = v;
        self.replan(registry);
    }

    /// Enter or double-click: the TBT view with this BPM picked.
    pub fn open_tbt(&mut self, i: usize, registry: &Handle) {
        self.set_cursor(i);
        if !self.tbt.contains(i) {
            self.tbt.toggle(i);
        }
        self.show_view(View::Tbt, registry);
    }

    pub fn toggle_tbt(&mut self, i: usize, registry: &Handle) {
        self.tbt.toggle(i);
        if !self.tbt.contains(i) {
            self.turns.remove(&i);
        }
        self.replan(registry);
    }

    pub fn clear_tbt(&mut self, registry: &Handle) {
        self.tbt.clear();
        self.turns.clear();
        self.replan(registry);
    }

    /// Esc closes the panel before the view. The donut returns to its origin.
    pub fn close_top(&mut self, registry: &Handle) -> bool {
        if self.panel.take().is_some() {
            return true;
        }
        if self.view == View::Donut {
            self.toggle_donut(registry);
            return true;
        }
        if matches!(self.view, View::Tbt | View::Tune) {
            self.show_view(View::Overview, registry);
            return true;
        }
        false
    }

    // ---- orbit -----------------------------------------------------------

    pub fn set_type(&mut self, t: OrbitType, registry: &Handle) {
        if t != self.orbit.orbit_type {
            self.orbit.orbit_type = t;
            self.switch_orbit(registry);
        }
    }

    pub fn set_event(&mut self, e: &str, registry: &Handle) {
        if e != self.orbit.event {
            self.orbit.event = e.to_string();
            self.switch_orbit(registry);
        }
    }

    fn switch_orbit(&mut self, registry: &Handle) {
        self.orbit.clear();
        self.orbit.delta_mode = self.orbit.delta_mode && self.orbit.reference().is_some();
        self.orbit_seq = (0, 0, 0, 0, 0);
        self.settle_pending = false;
        // Another orbit's data was not held: Live. A set axis stays as set.
        if self.ops.live.live() {
            let now = self.now;
            self.ops.say("Live: orbit changed", now);
        }
        self.h_plot.refit();
        self.v_plot.refit();
        self.donut.st.scale.refit();
        self.replan(registry);
    }

    fn update_orbit(&mut self) -> bool {
        let name = self.orbit.name();
        let (pos, int, ev, win, bpms) = (
            orbit_pv(&name, "POSITION"),
            orbit_pv(&name, "INTENSITY"),
            orbit_pv(&name, "EVENT_TIME"),
            orbit_pv(&name, "WINDOW"),
            orbit_builder_pv("BPMS"),
        );
        let f = &self.feed;
        let seq = (
            f.seq(&pos),
            f.seq(&int),
            f.seq(&ev),
            f.seq(&win),
            f.seq(&bpms),
        );
        let updated = seq != self.orbit_seq;
        if updated {
            self.orbit_seq = seq;
            let slots = orbit_slots(f.text(&bpms));
            self.orbit.set(
                f.array(&pos),
                f.array(&int),
                &slots,
                f.seen(&pos),
                event_time(f.scalar(&ev)),
                orbit_window(f.array(&win)),
            );
        }
        // A frame per settled acquisition, never per array: the first quiet tick
        // after a burst pushes one.
        if updated {
            self.settle_pending = true;
        } else if self.settle_pending {
            self.settle_pending = false;
            let frame = (self.orbit.plane_raw(false), self.orbit.plane_raw(true));
            if frame.0.iter().chain(&frame.1).any(|v| v.is_finite()) {
                let ring = self.ghost_rings.entry(name).or_default();
                if ring.len() == GHOST_KEEP {
                    ring.pop_front();
                }
                ring.push_back(frame);
            }
            self.push_orbit3();
        }
        updated
    }

    /// The ghost frames to draw for a plane, oldest first; a capture's delta
    /// applies to them too.
    pub fn visible_ghosts(&self, vertical: bool) -> Vec<Vec<f64>> {
        if !self.ghosts_on {
            return Vec::new();
        }
        let Some(ring) = self.ghost_rings.get(&self.orbit.name()) else {
            return Vec::new();
        };
        let skip = ring.len().saturating_sub(self.ghost_depth);
        ring.iter()
            .skip(skip)
            .map(|f| {
                let raw = if vertical { f.1.clone() } else { f.0.clone() };
                self.orbit.apply_delta(raw, vertical)
            })
            .collect()
    }

    pub fn cycle_depth(&mut self) {
        let i = GHOST_DEPTHS
            .iter()
            .position(|d| *d == self.ghost_depth)
            .unwrap_or(0);
        self.ghost_depth = GHOST_DEPTHS[(i + 1) % GHOST_DEPTHS.len()];
    }

    // ---- TBT -------------------------------------------------------------

    fn update_turns(&mut self) -> bool {
        if self.arm.armed() {
            return self.update_armed_turns();
        }
        let mut changed = false;
        let now = self.now;
        let traces: Vec<usize> = self.tbt.traces().iter().map(|t| t.0).collect();
        for i in traces {
            let bpm = bpm_at(i);
            let (p_pv, i_pv) = (bpm_pv(bpm, "POSITION"), bpm_pv(bpm, "INTENSITY"));
            let (p, s) = (self.feed.seq(&p_pv), self.feed.seq(&i_pv));
            let c = self.turns.entry(i).or_insert(TurnCache {
                arm_seq: None,
                p_seq: 0,
                i_seq: 0,
                moved_at: None,
                version: 0,
                data: TurnData::default(),
            });
            // Back from armed: the newest loads at once.
            if c.arm_seq.take().is_some() {
                c.p_seq = 0;
                c.i_seq = 0;
                c.moved_at = None;
            }
            if p == c.p_seq && s == c.i_seq {
                continue;
            }
            // POSITION and INTENSITY arrive as two updates of one acquisition:
            // wait for both, briefly, so one is never masked with the other's.
            let both = p != c.p_seq && s != c.i_seq;
            let moved = *c.moved_at.get_or_insert(now);
            if !(both
                || now - moved >= PAIR_WAIT
                || (c.p_seq == 0 && c.i_seq == 0 && p > 0 && s > 0))
            {
                continue;
            }
            c.data = turn_data(bpm, self.feed.array(&p_pv), self.feed.array(&i_pv));
            c.p_seq = p;
            c.i_seq = s;
            c.moved_at = None;
            c.version += 1;
            changed = true;
        }
        changed
    }

    /// Pick `i`'s turns from the arm's shot `seq` (`arm.rs`); true if new.
    pub(super) fn take_armed_turns(&mut self, i: usize, seq: u64, data: TurnData) -> bool {
        let c = self.turns.entry(i).or_insert(TurnCache {
            arm_seq: None,
            p_seq: 0,
            i_seq: 0,
            moved_at: None,
            version: 0,
            data: TurnData::default(),
        });
        if c.arm_seq == Some(seq) {
            return false;
        }
        c.arm_seq = Some(seq);
        c.data = data;
        c.version += 1;
        true
    }

    pub fn turns(&self, i: usize) -> Option<&TurnData> {
        self.turns.get(&i).map(|c| &c.data)
    }

    /// Bumped each time a pick's arrays are taken in; 0 before the first.
    pub fn turn_version(&self, i: usize) -> u64 {
        self.turns.get(&i).map_or(0, |c| c.version)
    }

    pub fn longest_turns(&self) -> usize {
        self.tbt
            .traces()
            .iter()
            .filter_map(|t| self.turns(t.0))
            .map(|d| d.position.len().max(d.intensity.len()))
            .max()
            .unwrap_or(0)
    }

    pub fn turn_axis(&self) -> [f64; 2] {
        [0.0, (self.longest_turns().max(2) - 1) as f64]
    }

    /// Recomputes the spectra when a trace, the turns on screen or a switch has
    /// changed. Runs off a snapshot of each array, never per frame.
    pub fn refresh_spectra(&mut self) {
        if !self.fft.on {
            return;
        }
        let x = self.turns_shown();
        let n = self.longest_turns();
        let a = x[0].floor().max(0.0) as usize;
        let b = ((x[1].ceil().max(0.0) as usize) + 1).min(n.max(1));
        let versions: Vec<(usize, u64)> = self
            .tbt
            .traces()
            .iter()
            .map(|t| (t.0, self.turns.get(&t.0).map_or(0, |c| c.version)))
            .collect();
        let key = (versions, a, b, self.fft.gaps, self.fft.source);
        if self.fft.key.as_ref() == Some(&key) {
            return;
        }
        let mut spectra = Vec::with_capacity(self.tbt.traces().len());
        for &(bpm, slot) in self.tbt.traces() {
            let empty = Vec::new();
            let values = self.turns(bpm).map_or(&empty, |d| match self.fft.source {
                FftSource::Position => &d.position,
                FftSource::Intensity => &d.intensity,
            });
            let result = turn_spectrum(values, a..b, self.fft.gaps);
            let (mags, x_scale) = match &result {
                Ok(s) => (
                    s.points.iter().map(|p| p.1).collect(),
                    s.points.get(1).map_or(1.0, |p| p.0),
                ),
                Err(_) => (Vec::new(), 1.0),
            };
            spectra.push(TraceSpectrum {
                bpm,
                slot,
                result,
                mags,
                x_scale,
            });
        }
        self.fft.key = Some(key);
        self.fft.spectra = spectra;
    }

    // ---- node status -----------------------------------------------------

    pub fn node_since_beat(&self, n: usize) -> Option<f64> {
        since_seen_change(
            self.feed.seen(&node_pv(NODES[n], "CONTROLLER_HEARTBEAT")),
            self.now,
            HB_OK_WITHIN,
        )
    }

    pub fn node_stack(&self, n: usize) -> NodeStack {
        let done = self.feed.sample(&node_pv(NODES[n], "PROCESSING_DONE"));
        if done.is_some_and(|s| s.connected()) {
            return NodeStack::Ours;
        }
        // Absence means legacy only while the node itself answers: a dead IOC
        // looks the same as a missing PV.
        let hb = self.feed.sample(&node_pv(NODES[n], "CONTROLLER_HEARTBEAT"));
        let answers = hb.is_some_and(|s| {
            s.connected()
                && s.seen
                    .is_some_and(|c| self.now - c.first_seen > STACK_GRACE)
        });
        bpm_registry::dring::status::node_stack(false, answers)
    }

    // ---- test mode -------------------------------------------------------

    pub fn test_mode(&self) -> Option<TestModeState> {
        test_mode_of(self.feed.scalar(&setting_pv("TEST_MODE")))
    }

    pub fn test_mode_on(&self) -> bool {
        is_test_mode(self.test_mode())
    }

    pub fn test_served(&self) -> bool {
        self.feed
            .sample(&setting_pv("TEST_MODE"))
            .is_some_and(|s| s.connected())
    }

    pub fn test_status(&self) -> Option<&str> {
        self.feed.text(&setting_pv("TEST_MODE_STATUS"))
    }

    pub fn test_expires(&self) -> Option<i64> {
        self.feed.int(&setting_pv("TEST_MODE_EXPIRES"))
    }

    pub fn test_minutes(&self) -> Option<i64> {
        self.feed.int(&setting_pv("TEST_MODE_MINUTES"))
    }

    pub fn test_result(&self) -> Option<i64> {
        self.feed.int(&test_pv("RESULT"))
    }

    /// A start resets `RESULT` and a cycle publishes it last, so the other
    /// results hold the previous run's until it is not 0.
    pub fn test_has_verdict(&self) -> bool {
        self.test_result().unwrap_or(0) != 0
    }

    pub fn bpm_verdicts(&self) -> Vec<BpmVerdict> {
        if !self.test_has_verdict() {
            return vec![BpmVerdict::Untested; BPM_COUNT];
        }
        bpm_verdicts(
            self.feed.array(&test_pv("BPM_RESULT")),
            self.feed.text(&orbit_builder_pv("BPMS")),
        )
    }

    pub fn expected(&self, leaf: &str) -> Vec<f64> {
        per_ring(
            self.feed.array(&test_pv(leaf)),
            self.feed.text(&orbit_builder_pv("BPMS")),
        )
    }

    /// A status can name nodes a stop left behind; a later status must not make
    /// the page forget them.
    fn track_leftovers(&mut self) {
        let mode = self.test_mode();
        if mode == Some(TestModeState::Off) && is_test_mode(self.last_mode) {
            self.test_ended_at = Some(self.now);
        }
        if mode.is_some() {
            self.last_mode = mode;
        }
        if mode == Some(TestModeState::On) {
            self.left_gains.clear();
        }
        let status = self.test_status().map(str::to_string);
        if status.is_some() && status != self.left_status {
            let left = test_mode_leftovers(status.as_deref());
            self.left_status = status;
            self.left_gains.extend(left.gains);
            for n in left.values {
                let t = self.feed.scalar(&node_pv(&n, "LAST_TRIGGER_TIME"));
                self.left_values.insert(n, t);
            }
        }
        let feed = &self.feed;
        self.left_values.retain(|n, base| {
            let Some(t) = feed.scalar(&node_pv(n, "LAST_TRIGGER_TIME")) else {
                return true;
            };
            match base {
                None => {
                    *base = Some(t);
                    true
                }
                Some(b) => *b == t,
            }
        });
    }

    pub fn leftover_nodes(&self) -> Vec<&'static str> {
        NODES
            .iter()
            .copied()
            .filter(|n| self.left_gains.contains(*n) || self.left_values.contains_key(*n))
            .collect()
    }

    // ---- tick ------------------------------------------------------------

    /// Advances one frame at `now`; returns whether the screen changed.
    pub fn tick_at(&mut self, registry: &Handle, now: f64) -> bool {
        // The clock runs the ages, so the page redraws once a second regardless.
        let second = now.floor() != self.now.floor();
        self.now = now;
        // The 3D view leaves a terminal that stopped drawing pixels.
        // Its scale and tolerance boxes close with it.
        let left = self.view == View::Donut && !crate::widgets::donut::available();
        if left {
            use super::ops::AxisTarget;
            let ours = |t: &AxisTarget| matches!(t, AxisTarget::DonutScale | AxisTarget::DonutTol);
            if self.ops.axis.as_ref().is_some_and(|a| ours(&a.target)) {
                self.ops.axis = None;
            }
            self.toggle_donut(registry);
        }
        self.replan(registry);
        let tune = &mut self.tune;
        let arm = &mut self.arm;
        let mut changed = self.feed.drain_stamped(now, |pv, value, stamp| {
            arm.observe(pv, value, stamp, now);
            if pv == "DR:BPM:TUNE:RESULT" {
                if let pv_registry::PvValue::String(raw) = value {
                    tune.observe_capture(raw);
                }
            }
        }) || left;
        changed |= self.view == View::Tbt && self.arm_tick();
        let tune_visible = self.view == View::Tune;
        if tune_visible
            && self
                .feed
                .recover_injection(registry, std::time::Instant::now())
        {
            self.tune.reset_injection();
            self.feed.log(
                Level::Info,
                "Reopening missing injection monitor".into(),
                now,
            );
            changed = true;
        }
        let pending = self.tune.pending.is_some();
        if tune_visible
            || pending
            || self.tune.browser.pending.is_some()
            || self.tune.browser.queued.is_some()
            || self.tune.browser.retry.is_some()
        {
            let read_result = tune_visible && self.tune.browser.following;
            changed |= self.tune.tick(&self.feed, now, read_result);
            changed |= self.tune.tick_capture_rpc(registry, now);
            changed |= self.tune.recent.tick(registry, now);
            if pending && self.tune.pending.is_none() {
                self.replan(registry);
            }
        }
        // Paused, the orbit and the picks' arrays hold; health keeps going.
        if !self.ops.live.is_paused() {
            changed |= self.update_orbit();
            changed |= self.view == View::Tbt && self.update_turns();
            changed |= super::ops::fall::tick(self);
            changed |= super::donut::tick(self);
        } else if super::donut::unread_while_paused(self) {
            // The 3D view opened (or its event changed) while paused: its
            // closed orbit is read once, when it first arrives, then held.
            changed |= super::donut::tick(self);
        }
        self.track_leftovers();
        changed |= self.writes.poll(&mut self.feed, now);
        changed |= super::controls::advance(self, registry);
        changed || second
    }

    pub fn log(&mut self, level: Level, text: String) {
        self.feed.log(level, text, self.now);
    }
}

#[cfg(test)]
impl DringState {
    /// Stands in for a render: the plots report the x window they drew.
    fn render_for_test(&mut self) {
        use crate::widgets::dense_plot::{DensePlot, DenseTrace, XAxis};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
        let axis = self.turn_axis();
        let plot_state = &mut self.pos_plot;
        let v = vec![0.0; 2];
        term.draw(|f| {
            plot_state.render(
                f,
                f.area(),
                &DensePlot {
                    title: String::new(),
                    title_color: crate::theme::FG,
                    badges: vec![],
                    traces: vec![DenseTrace::line("x", crate::theme::FG, &v)],
                    x_auto: axis,
                    x_axis: XAxis::Index,
                    highlight: None,
                    scale_color: None,
                },
            );
        })
        .unwrap();
    }
}

#[cfg(test)]
impl DringState {
    pub fn update_turns_for_test(&mut self) {
        self.update_turns();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bpm_registry::Plane;
    use pv_registry::{PvStatus, PvValue, Registry};

    fn state() -> (DringState, Handle) {
        (DringState::new(), Registry::spawn())
    }

    #[test]
    fn plan_watches_thresholds_settings_and_only_picked_arrays() {
        let p = plan("FLASH_LAST", None, false);
        assert!(p.contains(&"DR:BPM:HP101:THRESHOLD".to_string()));
        assert!(p.contains(&"DR:BPM:digit10:GAIN".to_string()));
        assert!(p.contains(&"DR:BPM:ORBIT:FLASH_LAST:WINDOW".to_string()));
        assert!(p.contains(&"DR:BPM:TEST:BPM_RESULT".to_string()));
        assert!(!p
            .iter()
            .any(|x| x.ends_with(":POSITION") && !x.contains("ORBIT")));
        let p = plan("DISPLAY", Some(&[0, 42]), false);
        assert!(p.contains(&"DR:BPM:HP101:POSITION".to_string()));
        assert!(p.contains(&"DR:BPM:HP303:INTENSITY".to_string()));
        assert!(!p.contains(&"DR:BPM:VP102:POSITION".to_string()));
        let unique: HashSet<&String> = p.iter().collect();
        assert_eq!(unique.len(), p.len(), "no PV twice");
    }

    #[test]
    fn arrays_are_dropped_when_the_tbt_view_closes() {
        let (mut s, r) = state();
        s.open_tbt(0, &r);
        assert!(s.feed.subscribed("DR:BPM:HP101:POSITION"));
        assert!(s.close_top(&r));
        assert!(!s.feed.subscribed("DR:BPM:HP101:POSITION"));
        assert_eq!(s.tbt.traces().len(), 1, "the pick survives");
    }

    #[test]
    fn esc_closes_the_panel_then_tbt_then_reports_nothing_open() {
        let (mut s, r) = state();
        s.open_tbt(3, &r);
        s.panel = Some(Panel::Log);
        assert!(s.close_top(&r));
        assert_eq!(s.panel, None);
        assert_eq!(s.view, View::Tbt);
        assert!(s.close_top(&r));
        assert_eq!(s.view, View::Overview);
        assert!(!s.close_top(&r));
    }

    #[test]
    fn tbt_opens_with_the_selection_when_nothing_is_picked() {
        let (mut s, r) = state();
        s.set_cursor(7);
        s.show_view(View::Tbt, &r);
        assert_eq!(s.tbt.traces(), &[(7, 0)]);
        s.toggle_tbt(7, &r);
        s.view = View::Overview;
        s.tbt.toggle(9);
        s.show_view(View::Tbt, &r);
        assert_eq!(
            s.tbt.traces().len(),
            1,
            "a pick already there is left alone"
        );
    }

    #[test]
    fn node_stepping_skips_nodes_the_filter_hides() {
        let (mut s, _r) = state();
        s.filter.houses = vec![30];
        s.snap_cursor();
        s.select_node(10);
        s.step_node(-1);
        assert_eq!(s.node, 14, "digit10 wraps back inside house 30");
        s.step_node(1);
        assert_eq!(s.node, 10);
    }

    #[test]
    fn selecting_a_node_moves_the_cursor_within_the_filter() {
        let (mut s, _r) = state();
        s.filter.plane = Some(Plane::Vertical);
        s.select_node(0);
        assert_eq!(bpm_at(s.cursor), "VP102");
        assert_eq!(s.node, 0);
        s.set_cursor(5 * 4);
        assert_eq!(s.node, 5);
    }

    #[test]
    fn a_filter_hiding_the_cursor_snaps_it_to_the_nearest_row() {
        let (mut s, _r) = state();
        s.set_cursor(0);
        s.filter.plane = Some(Plane::Vertical);
        s.snap_cursor();
        assert_eq!(bpm_at(s.cursor), "VP102");
    }

    #[test]
    fn switching_orbit_clears_what_was_shown() {
        let (mut s, r) = state();
        s.replan(&r);
        let pos = orbit_pv("FLASH_LAST", "POSITION");
        s.feed.ingest(
            &pos,
            PvStatus::Connected,
            Some(PvValue::DoubleArray(vec![1.0; 120])),
            1.0,
        );
        s.update_orbit();
        assert_eq!(s.orbit.position(0), 1.0);
        s.set_type(OrbitType::Display, &r);
        assert!(s.orbit.position(0).is_nan());
        assert!(s.feed.subscribed("DR:BPM:ORBIT:DISPLAY:POSITION"));
        assert!(!s.feed.subscribed(&pos));
    }

    #[test]
    fn ghosts_take_one_frame_per_settled_orbit() {
        let (mut s, r) = state();
        s.replan(&r);
        s.ghosts_on = true;
        let pos = orbit_pv("FLASH_LAST", "POSITION");
        let int = orbit_pv("FLASH_LAST", "INTENSITY");
        s.feed.ingest(
            &pos,
            PvStatus::Connected,
            Some(PvValue::DoubleArray(vec![1.0; 120])),
            1.0,
        );
        s.update_orbit();
        s.feed.ingest(
            &int,
            PvStatus::Connected,
            Some(PvValue::DoubleArray(vec![9.0; 120])),
            1.0,
        );
        s.update_orbit();
        assert!(s.visible_ghosts(false).is_empty(), "still arriving");
        s.update_orbit();
        assert_eq!(
            s.visible_ghosts(false).len(),
            1,
            "the first quiet tick pushes it"
        );
        s.update_orbit();
        assert_eq!(s.visible_ghosts(false).len(), 1, "once");
        s.ghosts_on = false;
        assert!(s.visible_ghosts(false).is_empty());
    }

    fn turn_arrays(s: &mut DringState, bpm: &str, p: Vec<f64>, i: Vec<f64>, now: f64) {
        s.feed.ingest(
            &bpm_pv(bpm, "POSITION"),
            PvStatus::Connected,
            Some(PvValue::DoubleArray(p)),
            now,
        );
        s.feed.ingest(
            &bpm_pv(bpm, "INTENSITY"),
            PvStatus::Connected,
            Some(PvValue::DoubleArray(i)),
            now,
        );
    }

    #[test]
    fn a_new_position_waits_briefly_for_its_intensity() {
        let (mut s, r) = state();
        s.open_tbt(0, &r);
        turn_arrays(&mut s, "HP101", vec![1.0, 2.0], vec![1500.0, 1500.0], 1.0);
        s.now = 1.0;
        s.update_turns();
        assert_eq!(s.turns(0).unwrap().beam_turns, Some(2));
        s.feed.ingest(
            &bpm_pv("HP101", "POSITION"),
            PvStatus::Connected,
            Some(PvValue::DoubleArray(vec![3.0, 4.0])),
            2.0,
        );
        s.now = 2.0;
        s.update_turns();
        assert_eq!(
            s.turns(0).unwrap().position[0],
            1.0,
            "held for its intensity"
        );
        s.now = 3.6;
        s.update_turns();
        assert_eq!(s.turns(0).unwrap().position[0], 3.0, "not forever");
    }

    #[test]
    fn spectra_recompute_only_when_something_changed() {
        let (mut s, r) = state();
        s.open_tbt(0, &r);
        let p: Vec<f64> = (0..1024)
            .map(|t| (t as f64 * 0.25 * std::f64::consts::TAU).sin())
            .collect();
        let i = vec![1500.0; 1024];
        turn_arrays(&mut s, "HP101", p, i, 1.0);
        s.now = 1.0;
        s.update_turns();
        s.pos_plot.vp.set_x(None);
        s.fft.on = true;
        // x_now is what the last render drew; give it the whole array.
        s.render_for_test();
        s.refresh_spectra();
        let t = &s.fft.spectra[0];
        let tune = t.result.as_ref().unwrap().peaks[0].tune;
        assert!((tune - 0.25).abs() < 0.002, "{tune}");
        let k = s.fft.key.clone();
        s.refresh_spectra();
        assert_eq!(s.fft.key, k);
    }
}
