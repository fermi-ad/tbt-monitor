//! The three recent-injection plots share one immutable, acquisition-ordered snapshot.
pub(super) mod archive;
mod orbit;
mod replay;
pub use replay::RecentReplay;
use replay::ReplayQuery;

use super::rpc;
use bpm_registry::dring::injection::{EARLY_TURNS, LATE_TURNS};
use crossbeam_channel::{Receiver, TryRecvError};
use crossterm::event::{KeyCode, KeyEvent};
use epics_client::{data::PvData, pva::PvaError};
use pv_registry::Handle;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    sync::Arc,
    time::Duration,
};

pub const FIT_TURNS: u16 = 128;
pub const FIT_STEP: u16 = 24;
const FIRST_TURN: u16 = EARLY_TURNS[0];
const LAST_TURN: u16 = 1000;
pub const FULL_TUNE_FIT_COUNT: usize =
    ((LAST_TURN - FIRST_TURN + 1 - FIT_TURNS) / FIT_STEP + 1) as usize;
pub const DEFAULT_VERTICAL_MINIMUM: usize = 31;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    ByShot,
    Trajectory,
    Orbit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnRange {
    pub start: u16,
    pub end: u16,
}

impl Default for TurnRange {
    fn default() -> Self {
        Self::STANDARD
    }
}

impl fmt::Display for TurnRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start == self.end {
            write!(f, "{}", self.start)
        } else {
            write!(f, "{}–{}", self.start, self.end)
        }
    }
}

impl TurnRange {
    pub const STANDARD: Self = Self {
        start: FIRST_TURN,
        end: LATE_TURNS[1],
    };
    pub const FIRST_1000: Self = Self {
        start: FIRST_TURN,
        end: LAST_TURN,
    };

    pub fn is_standard(self) -> bool {
        self == Self::STANDARD
    }

    fn parse(text: &str) -> Option<Self> {
        let (start, end) = if let Some((start, end)) = text.split_once(['-', '–']) {
            (start.trim().parse().ok()?, end.trim().parse().ok()?)
        } else {
            let mut words = text.split_whitespace();
            let start = words.next()?.parse().ok()?;
            let end = match words.next() {
                Some(word) => word.parse().ok()?,
                None => start,
            };
            if words.next().is_some() {
                return None;
            }
            (start, end)
        };
        (FIRST_TURN <= start && start <= end && end <= LAST_TURN).then_some(Self { start, end })
    }

    fn wire(self) -> Value {
        json!({"start": self.start, "end": self.end})
    }

    pub fn count(self) -> u16 {
        self.end - self.start + 1
    }

    pub fn center(self) -> f64 {
        (f64::from(self.start) + f64::from(self.end)) / 2.
    }

    /// Use the estimator's fixed grid consistently across all retained shots.
    pub fn fits(self) -> impl DoubleEndedIterator<Item = Self> {
        let first = FIRST_TURN + (self.start - FIRST_TURN).div_ceil(FIT_STEP) * FIT_STEP;
        (first..=self.end.saturating_sub(FIT_TURNS - 1))
            .step_by(usize::from(FIT_STEP))
            .map(|start| Self {
                start,
                end: start + FIT_TURNS - 1,
            })
    }

    pub fn endpoints(self) -> (Option<Self>, Option<Self>) {
        let mut fits = self.fits();
        (fits.next(), fits.next_back())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Close,
    View(View),
    ToggleDelta,
    ToggleFullSpill,
    EditLimit,
    EditRange,
    EditVerticalMinimum,
    Range(TurnRange),
    Step(isize),
    PreviousFlagged(TuneFlag),
    ArchivedFits,
    ArchiveMode(FitMode),
    ArchiveRefit,
    ArchiveRestore,
    Select(usize),
    Pause,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuneFlag {
    Vertical,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    #[default]
    BeamVerified,
    PositionOnly,
}

impl FitMode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::BeamVerified => "Beam verified",
            Self::PositionOnly => "Position only",
        }
    }

    fn other(self) -> Self {
        match self {
            Self::BeamVerified => Self::PositionOnly,
            Self::PositionOnly => Self::BeamVerified,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Planes<T> {
    #[serde(rename = "H")]
    pub h: T,
    #[serde(rename = "V")]
    pub v: T,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Plane {
    pub early: Option<f64>,
    pub late: Option<f64>,
    pub delta: Option<f64>,
    pub trajectory: Vec<(f64, Option<f64>)>,
    #[serde(default)]
    pub original_trajectory_points: usize,
    #[serde(default)]
    pub early_trajectory: Vec<EarlyPoint>,
    pub orbit: Vec<Option<f64>>,
    #[serde(default)]
    pub orbit_counts: Option<Vec<u16>>,
    #[serde(default)]
    pub(super) position_quality_reasons: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct EarlyPoint {
    turn_start_1: u16,
    turn_stop_1: u16,
    q: Option<f64>,
    beam_evidence: Option<String>,
    #[serde(default)]
    reasons: Vec<String>,
}

impl EarlyPoint {
    fn accepted_q(&self) -> Option<f64> {
        self.q
            .filter(|q| self.reasons.is_empty() && (0.0..=1.0).contains(q))
    }

    fn missing_archive_beam(&self, evidence: Option<&str>, archived: bool) -> bool {
        let evidence = self.beam_evidence.as_deref().or(evidence);
        self.reasons.iter().any(|reason| {
            reason == "archive_beam_gate_does_not_cover_window"
                || (archived && reason == "archive_intensity_coverage_unavailable")
                || ((archived || evidence == Some("archive_paired_intensity"))
                    && matches!(
                        reason.as_str(),
                        "missing_paired_intensity" | "invalid_intensity"
                    ))
        })
    }
}

#[derive(Default)]
pub struct FitSummary {
    pub scheduled: usize,
    pub accepted: usize,
    pub archive_gaps: usize,
    pub quality_rejects: usize,
    pub unknown: usize,
    /// Signed change from the first scheduled fit and the later fit's turn center.
    pub peak: Option<(f64, f64)>,
    pub last_center: Option<f64>,
    pub trailing_windows: usize,
    pub trailing_unknown: usize,
    /// Most frequent recorded reason in the trailing windows, counted once per window.
    pub trailing_reason: Option<(String, usize)>,
    pub tied_reasons: bool,
    pub archive_reasons: Vec<(String, usize)>,
}

impl Plane {
    fn fit(&self, window: TurnRange) -> Option<&EarlyPoint> {
        let index = self
            .early_trajectory
            .binary_search_by_key(&window.start, |fit| fit.turn_start_1)
            .ok()?;
        let point = &self.early_trajectory[index];
        (point.turn_stop_1 == window.end).then_some(point)
    }

    pub fn fitted_q(&self, window: TurnRange) -> Option<f64> {
        self.fit(window).and_then(EarlyPoint::accepted_q)
    }

    pub fn fit_summary(&self, range: TurnRange, evidence: Option<&str>) -> FitSummary {
        self.summarize_fits(range, evidence, false)
    }

    pub(super) fn archived_fit_summary(&self) -> FitSummary {
        self.summarize_fits(TurnRange::FIRST_1000, None, true)
    }

    fn summarize_fits(
        &self,
        range: TurnRange,
        evidence: Option<&str>,
        archived: bool,
    ) -> FitSummary {
        let mut summary = FitSummary::default();
        let mut baseline = None;
        let mut reasons = BTreeMap::new();
        let mut archive_reasons = BTreeMap::new();
        for (i, window) in range.fits().enumerate() {
            summary.scheduled += 1;
            let point = self.fit(window);
            if let Some(q) = point.and_then(EarlyPoint::accepted_q) {
                summary.accepted += 1;
                summary.last_center = Some(window.center());
                summary.trailing_windows = 0;
                summary.trailing_unknown = 0;
                reasons.clear();
                if i == 0 {
                    baseline = Some(q);
                } else if let Some(first_q) = baseline {
                    let delta = q - first_q;
                    if summary
                        .peak
                        .map_or(true, |(old, _)| delta.abs() > old.abs())
                    {
                        summary.peak = Some((delta, window.center()));
                    }
                }
                continue;
            }
            summary.trailing_windows += 1;
            if point.is_some_and(|fit| fit.missing_archive_beam(evidence, archived)) {
                summary.archive_gaps += 1;
            } else if point.is_some_and(|fit| !fit.reasons.is_empty()) {
                summary.quality_rejects += 1;
            } else {
                // Older or partial histories can omit the window or its rejection reason.
                summary.unknown += 1;
                summary.trailing_unknown += 1;
            }
            if let Some(fit) = point {
                for (i, reason) in fit.reasons.iter().enumerate() {
                    if !fit.reasons[..i].contains(reason) {
                        *reasons.entry(reason.as_str()).or_insert(0) += 1;
                        if archived {
                            *archive_reasons.entry(reason.clone()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        if let Some(&count) = reasons.values().max() {
            // Equal counts use the first reason in name order and identify the tie.
            let mut tied = reasons.into_iter().filter(|(_, n)| *n == count);
            summary.trailing_reason = tied.next().map(|(name, n)| (name.to_owned(), n));
            summary.tied_reasons = tied.next().is_some();
        }
        summary.archive_reasons = archive_reasons.into_iter().collect();
        summary.archive_reasons.sort_by(|a, b| b.1.cmp(&a.1));
        summary
    }

    fn validate_fit_windows(&self) -> Result<(), String> {
        let mut previous_start = 0;
        for point in &self.early_trajectory {
            let start = point.turn_start_1;
            if start <= previous_start
                || start < FIRST_TURN
                || (start - FIRST_TURN) % FIT_STEP != 0
                || point.turn_stop_1 > LAST_TURN
                || point.turn_stop_1.checked_sub(start) != Some(FIT_TURNS - 1)
            {
                return Err("Invalid early tune fit window".into());
            }
            previous_start = start;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Shot {
    pub id: String,
    pub source_time_ms: u64,
    pub orbit_evidence: String,
    pub fixed_tune_evidence: Option<String>,
    pub fixed_tune_algorithm: Option<String>,
    pub early_tune_evidence: Option<String>,
    pub early_tune_algorithm: Option<String>,
    #[serde(rename = "H")]
    pub h: Plane,
    #[serde(rename = "V")]
    pub v: Plane,
}

impl Shot {
    pub fn tune_flag(&self, vertical_minimum: usize) -> Option<TuneFlag> {
        let range = TurnRange::FIRST_1000;
        let vertical_fits = range
            .fits()
            .filter(|&window| self.v.fitted_q(window).is_some())
            .count();
        if vertical_fits < vertical_minimum {
            return None;
        }
        let both_complete = vertical_fits == FULL_TUNE_FIT_COUNT
            && range.fits().all(|window| self.h.fitted_q(window).is_some());
        Some(if both_complete {
            TuneFlag::Both
        } else {
            TuneFlag::Vertical
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Snapshot {
    pub revision: String,
    pub bpms: Planes<Vec<String>>,
    pub shots: Vec<Shot>,
    // The local processor echoes the requested slice and depth. The live RPC
    // associates its reply with the request using the pending settings epoch.
    query: Option<ReplayQuery>,
}

impl Snapshot {
    fn decode(raw: &str, limit: usize, range: TurnRange) -> Result<Self, String> {
        let mut snapshot: Self =
            serde_json::from_str(raw).map_err(|e| format!("Invalid history: {e}"))?;
        if snapshot.shots.len() > limit || snapshot.revision.is_empty() {
            return Err("Invalid history count or revision".into());
        }
        let mut ids = HashSet::new();
        let mut previous_time = 0;
        for shot in &snapshot.shots {
            if shot.id.is_empty()
                || !ids.insert(&shot.id)
                || shot.source_time_ms == 0
                || shot.source_time_ms < previous_time
            {
                return Err("Invalid injection identity or order".into());
            }
            previous_time = shot.source_time_ms;
            for (plane, bpms) in [(&shot.h, &snapshot.bpms.h), (&shot.v, &snapshot.bpms.v)] {
                if plane.orbit.len() != bpms.len() {
                    return Err("Orbit values do not match the BPM inventory".into());
                }
                if plane.orbit_counts.as_ref().is_some_and(|counts| {
                    counts.len() != bpms.len()
                        || counts.iter().zip(&plane.orbit).any(|(&count, position)| {
                            count > range.count() || (count != 0) != position.is_some()
                        })
                }) {
                    return Err("Invalid beam support for the selected orbit range".into());
                }
                plane.validate_fit_windows()?;
            }
        }
        orbit::project(&mut snapshot)?;
        Ok(snapshot)
    }

    /// Preserve the paused cohort and its tune readings across an orbit slice change.
    /// Both snapshots already use named physical slots, even across wire inventory changes.
    fn with_orbits(&self, source: Option<&Snapshot>) -> (Self, usize) {
        let rows: HashMap<_, _> = source
            .into_iter()
            .flat_map(|s| &s.shots)
            .map(|row| ((row.id.as_str(), row.source_time_ms), row))
            .collect();
        let mut held = self.clone();
        let mut missing = 0;
        for row in &mut held.shots {
            let found = rows.get(&(row.id.as_str(), row.source_time_ms)).copied();
            if found.is_none() && source.is_some() {
                missing += 1;
            }
            row.orbit_evidence = match found {
                Some(shot) => shot.orbit_evidence.clone(),
                None if source.is_none() => "loading slice".into(),
                None => "orbit slice expired".into(),
            };
            for (out, incoming) in [
                (&mut row.h, found.map(|s| &s.h)),
                (&mut row.v, found.map(|s| &s.v)),
            ] {
                if let Some(data) = incoming {
                    out.orbit.clone_from(&data.orbit);
                    out.orbit_counts.clone_from(&data.orbit_counts);
                } else {
                    out.orbit.fill(None);
                    out.orbit_counts = None;
                }
            }
        }
        (held, missing)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Limit,
    Range,
    VerticalMinimum,
    RefitThreshold,
}

pub struct Edit {
    field: Field,
    pub text: String,
    pub invalid: bool,
}
impl Edit {
    pub fn label(&self) -> &'static str {
        match self.field {
            Field::Limit => "Injections (1–200)",
            Field::Range => "Turns (2–1000), start end or one turn",
            Field::VerticalMinimum => "Minimum accepted V fits (1–37)",
            Field::RefitThreshold => "Private beam threshold (counts)",
        }
    }
    pub fn insert(&mut self, text: &str) {
        let extra = match self.field {
            Field::Range => " -–",
            Field::RefitThreshold => ".+-eE",
            _ => "",
        };
        let max = match self.field {
            Field::Range => 13,
            Field::RefitThreshold => 32,
            _ => 3,
        };
        if self.text.chars().count() + text.chars().count() <= max
            && text
                .chars()
                .all(|c| c.is_ascii_digit() || extra.contains(c))
        {
            self.text.push_str(text);
            self.invalid = false;
        }
    }
}

struct Pending {
    reply: Receiver<Result<PvData, PvaError>>,
    deadline: f64,
    settings_epoch: u64,
}

pub struct Recent {
    pub open: bool,
    pub(super) local_replay: bool,
    pub view: View,
    pub delta: bool,
    pub full_spill: bool,
    pub range: TurnRange,
    pub limit: usize,
    vertical_minimum: usize,
    pub message: Option<String>,
    pub edit: Option<Edit>,
    pub(super) archived: Option<archive::ArchivedFits>,
    latest: Option<Arc<Snapshot>>,
    held: Option<Arc<Snapshot>>,
    pause_origin: Option<(TurnRange, Arc<Snapshot>, usize)>,
    awaiting_held_slice: bool,
    pub held_orbit_missing: usize,
    latest_query_limit: usize,
    selection: Option<String>,
    pending: Option<Pending>,
    settings_epoch: u64,
    next_poll: f64,
}

impl Default for Recent {
    fn default() -> Self {
        Self {
            open: false,
            local_replay: false,
            view: View::ByShot,
            delta: true,
            full_spill: false,
            range: TurnRange::default(),
            limit: 20,
            vertical_minimum: DEFAULT_VERTICAL_MINIMUM,
            message: None,
            edit: None,
            archived: None,
            latest: None,
            held: None,
            pause_origin: None,
            awaiting_held_slice: false,
            held_orbit_missing: 0,
            latest_query_limit: 0,
            selection: None,
            pending: None,
            settings_epoch: 0,
            next_poll: 0.0,
        }
    }
}

impl Recent {
    pub fn enter(&mut self) {
        self.open = true;
        self.archived = None;
        self.release_hold();
        self.selection = None;
        self.message = Some("Loading recent beam injections…".into());
        self.next_poll = 0.0;
    }

    fn release_hold(&mut self) {
        if self.awaiting_held_slice {
            self.settings_epoch = self.settings_epoch.wrapping_add(1);
        }
        self.held = None;
        self.pause_origin = None;
        self.awaiting_held_slice = false;
        self.held_orbit_missing = 0;
    }

    pub fn paused(&self) -> bool {
        self.held.is_some()
    }

    pub fn visible(&self) -> Option<&Snapshot> {
        self.held.as_deref().or(self.latest.as_deref())
    }

    pub fn selected_index(&self) -> Option<usize> {
        let shots = &self.visible()?.shots;
        self.selection
            .as_ref()
            .and_then(|id| shots.iter().position(|shot| shot.id == *id))
            .or_else(|| shots.len().checked_sub(1))
    }

    pub fn show_tune_flags(&self) -> bool {
        self.view == View::Trajectory && !self.full_spill && self.range == TurnRange::FIRST_1000
    }

    pub fn vertical_minimum(&self) -> usize {
        self.vertical_minimum
    }

    pub fn set_vertical_minimum(&mut self, minimum: usize) -> bool {
        if !(1..=FULL_TUNE_FIT_COUNT).contains(&minimum) {
            return false;
        }
        if self.vertical_minimum != minimum {
            self.vertical_minimum = minimum;
            if let Some(archive) = self
                .archived
                .as_mut()
                .filter(|a| a.filter == TuneFlag::Vertical)
            {
                archive.advance(TuneFlag::Vertical, minimum);
            }
        }
        true
    }

    fn previous_flagged_tune(&self, group: TuneFlag) -> Option<usize> {
        if !self.show_tune_flags() {
            return None;
        }
        let shots = &self.visible()?.shots;
        let selected = self.selected_index()?;
        (0..selected)
            .rev()
            .chain((selected..shots.len()).rev())
            .find(|&i| {
                shots[i]
                    .tune_flag(self.vertical_minimum)
                    .is_some_and(|fit| fit == TuneFlag::Both || group == TuneFlag::Vertical)
            })
    }

    fn settings_changed(&mut self) {
        self.settings_epoch = self.settings_epoch.wrapping_add(1);
        self.latest = None;
        self.latest_query_limit = 0;
        self.next_poll = 0.0;
        self.message = Some("Loading recent beam injections…".into());
    }

    fn set_range(&mut self, range: TurnRange) {
        if range == self.range {
            return;
        }
        self.range = range;
        let prior = self.latest.take();
        self.settings_changed();
        // Early tune windows are already present for the full grid. Change
        // the tune plots immediately while the chosen orbit range is fetched.
        self.latest = prior.map(|p| Arc::new(p.with_orbits(None).0));
        self.message = Some("Loading positions for the selected turns…".into());
        if let Some(held) = &self.held {
            let cached = self
                .pause_origin
                .as_ref()
                .filter(|(stored, _, _)| *stored == range);
            self.awaiting_held_slice = cached.is_none();
            self.held_orbit_missing = cached.map_or(0, |(_, _, missing)| *missing);
            self.held = Some(cached.map_or_else(
                || Arc::new(held.with_orbits(None).0),
                |(_, original, _)| original.clone(),
            ));
        }
    }

    fn edit(&mut self, field: Field) {
        self.edit = Some(Edit {
            field,
            text: String::new(),
            invalid: false,
        });
    }

    pub fn control(&mut self, ctl: Control) {
        if let Some(archived) = &mut self.archived {
            match ctl {
                Control::Live => {
                    self.archived = None;
                    self.edit = None;
                    self.next_poll = 0.0;
                }
                Control::PreviousFlagged(filter) => archived.advance(filter, self.vertical_minimum),
                Control::ArchiveMode(mode) => archived.set_mode(mode, self.vertical_minimum),
                Control::EditVerticalMinimum => self.edit(Field::VerticalMinimum),
                Control::ArchiveRefit if archived.can_refit() => self.edit(Field::RefitThreshold),
                Control::ArchiveRestore => archived.restore(),
                // Close still closes the enclosing Recent view when it is done explicitly.
                Control::Close => self.archived = None,
                _ => {}
            }
            if ctl != Control::Close {
                return;
            }
        }
        if self.paused() && ctl == Control::EditLimit {
            let follow = if self.local_replay { "Latest" } else { "Live" };
            self.message = Some(format!("Return to {follow} to change the history depth"));
            return;
        }
        match ctl {
            Control::Close => {
                self.open = false;
                self.pending = None;
                self.release_hold();
                self.edit = None;
            }
            Control::View(view) => self.view = view,
            Control::ToggleDelta => self.delta = !self.delta,
            Control::ToggleFullSpill => self.full_spill = !self.full_spill,
            Control::EditLimit | Control::EditRange | Control::EditVerticalMinimum => {
                let field = match ctl {
                    Control::EditLimit => Field::Limit,
                    Control::EditRange => Field::Range,
                    Control::EditVerticalMinimum if self.show_tune_flags() => {
                        Field::VerticalMinimum
                    }
                    _ => return,
                };
                self.edit(field);
            }
            Control::Range(range) => {
                if self.view == View::Trajectory {
                    self.full_spill = false;
                }
                self.set_range(range);
            }
            Control::Step(delta) => {
                if let Some(i) = self.selected_index() {
                    let last = self.visible().unwrap().shots.len() - 1;
                    self.control(Control::Select(i.saturating_add_signed(delta).min(last)));
                }
            }
            Control::PreviousFlagged(group) => {
                if let Some(i) = self.previous_flagged_tune(group) {
                    self.control(Control::Select(i));
                }
            }
            Control::ArchivedFits if self.show_tune_flags() && !self.local_replay => {
                self.pending = None;
                self.archived = Some(archive::ArchivedFits::new(self.vertical_minimum));
            }
            Control::ArchivedFits
            | Control::ArchiveMode(_)
            | Control::ArchiveRefit
            | Control::ArchiveRestore => {}
            Control::Select(i) => {
                self.selection = self
                    .visible()
                    .and_then(|s| s.shots.get(i))
                    .map(|s| s.id.clone());
            }
            Control::Pause => {
                if self.paused() {
                    self.control(Control::Live);
                } else if let Some(snapshot) = &self.latest {
                    self.held = Some(snapshot.clone());
                    if self.latest_query_limit != 0 {
                        self.pause_origin = Some((self.range, snapshot.clone(), 0));
                    } else {
                        // The tune rows are visible while their new orbit is
                        // loading. Freeze those rows and fetch their slice.
                        self.awaiting_held_slice = true;
                        self.settings_epoch = self.settings_epoch.wrapping_add(1);
                        self.next_poll = 0.0;
                    }
                }
            }
            Control::Live => {
                self.release_hold();
                self.selection = None;
                self.next_poll = 0.0;
                if self.local_replay {
                    self.settings_epoch = self.settings_epoch.wrapping_add(1);
                }
            }
        }
    }

    pub fn key(&mut self, key: &KeyEvent) {
        if self.archived.is_some() && key.code == KeyCode::End {
            self.control(Control::Live);
            return;
        }
        if let Some(edit) = &mut self.edit {
            match key.code {
                KeyCode::Esc => self.edit = None,
                KeyCode::Backspace => {
                    edit.text.pop();
                    edit.invalid = false;
                }
                KeyCode::Char(c) => edit.insert(&c.to_string()),
                KeyCode::Enter => {
                    let mut edit = self.edit.take().unwrap();
                    match edit.field {
                        Field::Limit => {
                            if let Ok(n @ 1..=200) = edit.text.parse::<usize>() {
                                if self.limit != n {
                                    self.limit = n;
                                    self.settings_changed();
                                }
                                return;
                            }
                        }
                        Field::Range => {
                            if let Some(range) = TurnRange::parse(&edit.text) {
                                self.control(Control::Range(range));
                                return;
                            }
                        }
                        Field::VerticalMinimum => {
                            if let Ok(minimum) = edit.text.parse() {
                                if self.set_vertical_minimum(minimum) {
                                    return;
                                }
                            }
                        }
                        Field::RefitThreshold => {
                            if let Ok(threshold) = edit.text.parse::<f64>() {
                                if threshold.is_finite() && threshold >= 0.0 {
                                    if let Some(archived) = &mut self.archived {
                                        archived.refit(threshold);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                    edit.invalid = true;
                    self.edit = Some(edit);
                }
                _ => {}
            }
            return;
        }
        let archived = self.archived.is_some();
        let ctl = match key.code {
            KeyCode::Esc | KeyCode::Char('j') if archived => Control::Live,
            KeyCode::Esc | KeyCode::Char('j') => Control::Close,
            KeyCode::Char('1') => Control::View(View::ByShot),
            KeyCode::Char('2') => Control::View(View::Trajectory),
            KeyCode::Char('3') => Control::View(View::Orbit),
            KeyCode::Tab => Control::View(match self.view {
                View::ByShot => View::Trajectory,
                View::Trajectory => View::Orbit,
                View::Orbit => View::ByShot,
            }),
            KeyCode::Char('d') if self.view == View::ByShot => Control::ToggleDelta,
            KeyCode::Char('f') if self.view == View::Trajectory => Control::ToggleFullSpill,
            KeyCode::Char('n') => Control::EditLimit,
            KeyCode::Char('s') => Control::Range(TurnRange::STANDARD),
            KeyCode::Char('k') => Control::Range(TurnRange::FIRST_1000),
            KeyCode::Char('g') => Control::PreviousFlagged(TuneFlag::Both),
            KeyCode::Char('v') => Control::PreviousFlagged(TuneFlag::Vertical),
            KeyCode::Char('V') => Control::EditVerticalMinimum,
            KeyCode::Char('a') => Control::ArchivedFits,
            KeyCode::Char('i') if archived => {
                Control::ArchiveMode(self.archived.as_ref().unwrap().mode.other())
            }
            KeyCode::Char('r') if archived => Control::ArchiveRefit,
            KeyCode::Char('o') if archived => Control::ArchiveRestore,
            KeyCode::Char('r' | 't') => Control::EditRange,
            KeyCode::Left | KeyCode::PageUp => Control::Step(-1),
            KeyCode::Right | KeyCode::PageDown => Control::Step(1),
            KeyCode::Char('p') => Control::Pause,
            KeyCode::End => Control::Live,
            _ => return,
        };
        self.control(ctl);
    }

    fn query_limit(&self) -> usize {
        // A held shot may have moved outside the rolling N since the pause.
        if self.awaiting_held_slice {
            200
        } else {
            self.limit
        }
    }

    fn request(&self) -> Value {
        let mut request = json!({"kind":"recent_injections","limit":self.query_limit(),"orbit":self.range.wire()});
        if let Some(latest) = self
            .latest
            .as_ref()
            .filter(|_| self.latest_query_limit == self.query_limit())
        {
            request["known_revision"] = json!(latest.revision);
        }
        request
    }

    fn receive_page(&mut self, raw: &str) -> Result<(), String> {
        let depth = self.query_limit();
        let mut snapshot = Snapshot::decode(raw, depth, self.range)?;
        if self.local_replay && snapshot.query != Some(ReplayQuery::from_recent(self)) {
            return Err("Local history page does not match the requested depth and turns".into());
        }
        if self.awaiting_held_slice {
            let (held, missing) = self
                .held
                .as_ref()
                .expect("a pending slice holds its cohort")
                .with_orbits(Some(&snapshot));
            let held = Arc::new(held);
            if self.pause_origin.is_none() {
                self.pause_origin = Some((self.range, held.clone(), missing));
            }
            self.held = Some(held);
            self.held_orbit_missing = missing;
            self.awaiting_held_slice = false;
            let excess = snapshot.shots.len().saturating_sub(self.limit);
            snapshot.shots.drain(..excess);
        }
        self.latest_query_limit = depth;
        if !self.paused()
            && self
                .selection
                .as_ref()
                .is_some_and(|id| !snapshot.shots.iter().any(|s| s.id == *id))
        {
            self.selection = None;
        }
        self.latest = Some(Arc::new(snapshot));
        self.message = None;
        Ok(())
    }

    pub(super) fn receive(&mut self, value: &PvData) -> Result<bool, String> {
        let (meta, raw) = rpc::reply(value)?;
        let changed = self.message.is_some();
        match meta.status.as_str() {
            "ok" => return self.receive_page(raw).map(|()| true),
            "unchanged"
                if self.latest_query_limit == self.query_limit() && self.latest.is_some() => {}
            _ => return Err(format!("{} {}", meta.status, meta.message)),
        }
        self.message = None;
        Ok(changed)
    }

    /// One bounded read at a time. Ignore delayed replies for an earlier depth or slice.
    pub fn tick(&mut self, registry: &Handle, now: f64) -> bool {
        if !self.open {
            return false;
        }
        if let Some(archived) = &mut self.archived {
            return archived.tick(registry, now);
        }
        let mut changed = false;
        if let Some(p) = self.pending.take() {
            let result = match p.reply.try_recv() {
                Ok(Ok(value)) if p.settings_epoch == self.settings_epoch => self.receive(&value),
                Ok(Ok(_)) => Ok(false),
                Ok(Err(e)) => Err(e.to_string()),
                Err(TryRecvError::Disconnected) => Err("connection closed".into()),
                Err(TryRecvError::Empty) if now >= p.deadline => Err("request timed out".into()),
                Err(TryRecvError::Empty) => {
                    self.pending = Some(p);
                    return false;
                }
            };
            if p.settings_epoch == self.settings_epoch {
                match result {
                    Err(reason) => {
                        let message = format!("History offline · retrying · {reason}");
                        changed = self.message.as_ref() != Some(&message);
                        self.message = Some(message);
                        self.next_poll = now + 2.0;
                    }
                    Ok(updated) => {
                        changed = updated;
                        self.next_poll = now + 1.0;
                    }
                }
            }
        }
        if now >= self.next_poll {
            if let Some(reply) = registry.try_rpc(
                rpc::LIST.into(),
                rpc::args(self.request()),
                Duration::from_secs(4),
            ) {
                self.pending = Some(Pending {
                    reply,
                    deadline: now + 5.0,
                    settings_epoch: self.settings_epoch,
                });
            } else {
                self.message = Some("History queue busy · retrying".into());
                self.next_poll = now + 1.0;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests;
