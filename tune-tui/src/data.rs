use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
};

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FIT_STEP: u16 = 24;
const FIT_WIDTH: u16 = 128;
pub const MAX_SHOTS: usize = 200;
pub const SLOTS: usize = 60;

// Physical order from injection, including the HP201 position in the optics table.
const BPM_NAMES: [[&str; SLOTS]; 2] = [
    [
        "HP301", "HP201", "HP203", "HP205", "HP207", "HP209", "HP211", "HP213", "HP215", "HP217",
        "HP219", "HP119", "HP117", "HP115", "HP113", "HP111", "HP109", "HP107", "HP105", "HP103",
        "HP101", "HP601", "HP603", "HP605", "HP607", "HP609", "HP611", "HP613", "HP615", "HP617",
        "HP619", "HP519", "HP517", "HP515", "HP513", "HP511", "HP509", "HP507", "HP505", "HP503",
        "HP501", "HP401", "HP403", "HP405", "HP407", "HP409", "HP411", "HP413", "HP415", "HP417",
        "HP419", "HP319", "HP317", "HP315", "HP313", "HP311", "HP309", "HP307", "HP305", "HP303",
    ],
    [
        "VP302", "VP202", "VP204", "VP206", "VP208", "VP210", "VP212", "VP214", "VP216", "VP218",
        "VP219", "VP119", "VP118", "VP116", "VP114", "VP112", "VP110", "VP108", "VP106", "VP104",
        "VP102", "VP602", "VP604", "VP606", "VP608", "VP610", "VP612", "VP614", "VP616", "VP618",
        "VP619", "VP519", "VP518", "VP516", "VP514", "VP512", "VP510", "VP508", "VP506", "VP504",
        "VP502", "VP402", "VP404", "VP406", "VP408", "VP410", "VP412", "VP414", "VP416", "VP418",
        "VP419", "VP319", "VP318", "VP316", "VP314", "VP312", "VP310", "VP308", "VP306", "VP304",
    ],
];

pub fn bpm_names(plane: usize) -> &'static [&'static str; SLOTS] {
    &BPM_NAMES[plane]
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TurnRange {
    pub start: u16,
    pub end: u16,
}

impl Default for TurnRange {
    fn default() -> Self {
        Self::STANDARD
    }
}

impl TurnRange {
    pub const STANDARD: Self = Self { start: 2, end: 465 };
    pub const FIRST_1000: Self = Self {
        start: 2,
        end: 1000,
    };

    pub fn validate(self) -> Result<Self> {
        ensure!(
            2 <= self.start && self.start <= self.end && self.end <= 1000,
            "Use turns 2–1,000 in ascending order"
        );
        Ok(self)
    }

    pub fn parse(input: &str) -> Result<Self> {
        let (start, end) = if let Some((start, end)) = input.split_once(['-', '–']) {
            (start.trim().parse()?, end.trim().parse()?)
        } else {
            let mut words = input.split_whitespace();
            let start = words.next().unwrap_or_default().parse()?;
            let end = words.next().map(str::parse).transpose()?.unwrap_or(start);
            ensure!(
                words.next().is_none(),
                "Enter one turn or a start and end turn"
            );
            (start, end)
        };
        Self { start, end }.validate()
    }

    pub fn count(self) -> u16 {
        self.end - self.start + 1
    }

    pub fn center(self) -> f64 {
        (f64::from(self.start) + f64::from(self.end)) / 2.0
    }

    pub fn fits(self) -> impl DoubleEndedIterator<Item = Self> {
        let first = 2 + (self.start - 2).div_ceil(FIT_STEP) * FIT_STEP;
        (first..=self.end.saturating_sub(FIT_WIDTH - 1))
            .step_by(FIT_STEP.into())
            .map(|start| Self {
                start,
                end: start + FIT_WIDTH - 1,
            })
    }
}

impl fmt::Display for TurnRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}–{}", self.start, self.end)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Planes<T> {
    #[serde(rename = "H")]
    pub h: T,
    #[serde(rename = "V")]
    pub v: T,
}

impl<T> Planes<T> {
    pub fn get(&self, plane: usize) -> &T {
        if plane == 0 { &self.h } else { &self.v }
    }

    fn get_mut(&mut self, plane: usize) -> &mut T {
        if plane == 0 { &mut self.h } else { &mut self.v }
    }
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
    fn accepted(&self) -> Option<f64> {
        self.q
            .filter(|q| self.reasons.is_empty() && (0.0..=1.0).contains(q))
    }

    fn coverage_gap(&self, evidence: Option<&str>) -> bool {
        let evidence = self.beam_evidence.as_deref().or(evidence);
        self.reasons.iter().any(|reason| {
            reason == "archive_beam_gate_does_not_cover_window"
                || (evidence == Some("archive_paired_intensity")
                    && matches!(
                        reason.as_str(),
                        "missing_paired_intensity" | "invalid_intensity"
                    ))
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Plane {
    pub early: Option<f64>,
    pub late: Option<f64>,
    pub delta: Option<f64>,
    #[serde(default)]
    pub trajectory: Vec<(f64, Option<f64>)>,
    #[serde(default)]
    pub early_trajectory: Vec<EarlyPoint>,
    #[serde(default)]
    pub orbit: Vec<Option<f64>>,
    #[serde(default)]
    pub orbit_counts: Option<Vec<u16>>,
}

pub type Samples = Vec<(f64, Option<f64>)>;
pub type Segment = Vec<(f64, f64)>;

/// Keep separate connected components, including isolated accepted windows.
pub fn segments(samples: &[(f64, Option<f64>)]) -> Vec<Segment> {
    samples
        .split(|(_, q)| q.is_none_or(|q| !q.is_finite()))
        .filter(|component| !component.is_empty())
        .map(|component| {
            component
                .iter()
                .filter_map(|&(x, q)| Some((x, q?)))
                .collect()
        })
        .collect()
}

#[derive(Default)]
pub struct FitSummary {
    pub scheduled: usize,
    pub accepted: usize,
    pub coverage_gaps: usize,
    pub quality_rejects: usize,
    pub unknown: usize,
    pub peak: Option<(f64, f64)>,
    pub last_center: Option<f64>,
    pub trailing_reason: Option<(String, usize)>,
}

impl Plane {
    fn fit(&self, window: TurnRange) -> Option<&EarlyPoint> {
        let index = self
            .early_trajectory
            .binary_search_by_key(&window.start, |p| p.turn_start_1)
            .ok()?;
        let point = &self.early_trajectory[index];
        (point.turn_stop_1 == window.end).then_some(point)
    }

    pub fn early_curve(&self, range: TurnRange) -> Samples {
        range
            .fits()
            .map(|w| (w.center(), self.fit(w).and_then(EarlyPoint::accepted)))
            .collect()
    }

    pub fn endpoints(&self, range: TurnRange) -> (Option<f64>, Option<f64>, Option<f64>) {
        if range == TurnRange::STANDARD {
            return (self.early, self.late, self.delta);
        }
        let mut windows = range.fits();
        let early = windows
            .next()
            .and_then(|w| self.fit(w))
            .and_then(EarlyPoint::accepted);
        let late = windows
            .next_back()
            .and_then(|w| self.fit(w))
            .and_then(EarlyPoint::accepted);
        (early, late, early.zip(late).map(|(a, b)| b - a))
    }

    pub fn fit_summary(&self, range: TurnRange, evidence: Option<&str>) -> FitSummary {
        let mut summary = FitSummary::default();
        let mut baseline = None;
        let mut reasons = BTreeMap::new();
        for (i, window) in range.fits().enumerate() {
            summary.scheduled += 1;
            let point = self.fit(window);
            if let Some(q) = point.and_then(EarlyPoint::accepted) {
                summary.accepted += 1;
                summary.last_center = Some(window.center());
                reasons.clear();
                if i == 0 {
                    baseline = Some(q);
                } else if let Some(first_q) = baseline {
                    let delta = q - first_q;
                    if summary.peak.is_none_or(|(old, _)| delta.abs() > old.abs()) {
                        summary.peak = Some((delta, window.center()));
                    }
                }
            } else {
                if point.is_some_and(|p| p.coverage_gap(evidence)) {
                    summary.coverage_gaps += 1;
                } else if point.is_some_and(|p| !p.reasons.is_empty()) {
                    summary.quality_rejects += 1;
                } else {
                    summary.unknown += 1;
                }
                if let Some(fit) = point {
                    for (j, reason) in fit.reasons.iter().enumerate() {
                        if !fit.reasons[..j].contains(reason) {
                            *reasons.entry(reason.as_str()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        if let Some(n) = reasons.values().max().copied() {
            summary.trailing_reason = reasons
                .into_iter()
                .find(|(_, count)| *count == n)
                .map(|(reason, n)| (reason.to_owned(), n));
        }
        summary
    }

    fn validate(&self, names: &[String], range: TurnRange) -> Result<()> {
        ensure!(
            self.orbit.len() == names.len(),
            "Orbit count does not match its BPM names"
        );
        if let Some(counts) = &self.orbit_counts {
            ensure!(
                counts.len() == names.len(),
                "Orbit turn counts do not match its BPM names"
            );
            ensure!(
                counts
                    .iter()
                    .zip(&self.orbit)
                    .all(|(&n, value)| { n <= range.count() && (n > 0) == value.is_some() }),
                "Invalid orbit turn counts"
            );
        }
        let mut previous = 0;
        for fit in &self.early_trajectory {
            let start = fit.turn_start_1;
            ensure!(
                start > previous
                    && start >= 2
                    && (start - 2) % FIT_STEP == 0
                    && fit.turn_stop_1 <= 1000
                    && fit.turn_stop_1.checked_sub(start) == Some(FIT_WIDTH - 1),
                "Invalid injection fit window"
            );
            previous = start;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Shot {
    pub id: String,
    pub source_time_ms: u64,
    pub orbit_evidence: String,
    pub early_tune_evidence: Option<String>,
    #[serde(flatten)]
    pub planes: Planes<Plane>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Page {
    pub revision: String,
    bpms: Planes<Vec<String>>,
    pub shots: Vec<Shot>,
}

impl Page {
    pub fn project(mut self, range: TurnRange, limit: usize) -> Result<Self> {
        ensure!(
            !self.revision.is_empty() && self.shots.len() <= limit,
            "Invalid injection history size or revision"
        );
        let h = named_slots(&self.bpms.h, 0)?;
        let v = named_slots(&self.bpms.v, 1)?;
        let mut ids = HashSet::new();
        let mut previous_time = 0;
        for shot in &mut self.shots {
            ensure!(
                !shot.id.is_empty()
                    && ids.insert(shot.id.clone())
                    && shot.source_time_ms > 0
                    && shot.source_time_ms >= previous_time,
                "Invalid injection identity or order"
            );
            previous_time = shot.source_time_ms;
            let paired = matches!(
                shot.orbit_evidence.as_str(),
                "live_paired_intensity" | "archive_paired_intensity"
            );
            for (index, map) in [&h, &v].into_iter().enumerate() {
                let plane = shot.planes.get_mut(index);
                plane.validate(self.bpms.get(index), range)?;
                let mut slots = *map;
                if index == 0 && !paired {
                    slots[1] = None;
                }
                plane.orbit = reorder(&plane.orbit, &slots);
                plane.orbit_counts = plane.orbit_counts.as_ref().map(|counts| {
                    slots
                        .iter()
                        .map(|slot| slot.map_or(0, |i| counts[i]))
                        .collect()
                });
            }
        }
        Ok(self)
    }

    /// Pausing holds shot identities. Ranging obtains orbit means for the held
    /// IDs that remain in the server's rolling history.
    pub fn update_held_orbits(&mut self, source: &Self) -> usize {
        let mut expired = 0;
        for shot in &mut self.shots {
            let found = source
                .shots
                .iter()
                .find(|other| shot.id == other.id && shot.source_time_ms == other.source_time_ms);
            if let Some(fresh) = found {
                shot.orbit_evidence.clone_from(&fresh.orbit_evidence);
            } else {
                shot.orbit_evidence = "orbit slice expired".to_owned();
                expired += 1;
            }
            for plane in 0..2 {
                let out = shot.planes.get_mut(plane);
                if let Some(incoming) = found.map(|other| other.planes.get(plane)) {
                    out.orbit.clone_from(&incoming.orbit);
                    out.orbit_counts.clone_from(&incoming.orbit_counts);
                } else {
                    out.orbit.fill(None);
                    out.orbit_counts = None;
                }
            }
        }
        expired
    }
}

pub fn named_slots(names: &[String], plane: usize) -> Result<[Option<usize>; SLOTS]> {
    let mut slots = HashMap::with_capacity(names.len());
    for (index, name) in names.iter().enumerate() {
        let name = name.strip_prefix("D:").unwrap_or(name);
        if slots.insert(name, index).is_some() {
            bail!("Duplicate BPM {name} in orbit inventory");
        }
    }
    Ok(bpm_names(plane).map(|name| slots.get(name).copied()))
}

pub fn reorder(values: &[Option<f64>], slots: &[Option<usize>; SLOTS]) -> Vec<Option<f64>> {
    slots
        .iter()
        .map(|slot| slot.and_then(|i| values.get(i).copied().flatten()))
        .collect()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CapturedShot {
    pub id: String,
    pub source_time_ms: u64,
    pub generation: u64,
    pub configuration_revision: u64,
    #[serde(default)]
    pub accepted_h: bool,
    #[serde(default)]
    pub accepted_v: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SavedPage {
    pub entries: Vec<CapturedShot>,
    pub next: Option<Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Capture {
    pub acquisition_id: String,
    pub generation: u64,
    pub configuration_revision: u64,
    pub source_time_ms: u64,
    #[serde(default)]
    pub effective_spec: Value,
    pub planes: Planes<CapturePlane>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CapturePlane {
    pub q: Option<f64>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub windows: Vec<CaptureWindow>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CaptureWindow {
    pub center_turn: usize,
    pub q: Option<f64>,
}

impl CapturePlane {
    pub fn curve(&self) -> Samples {
        self.windows
            .iter()
            .map(|w| (w.center_turn as f64, w.q))
            .collect()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CurrentOrbit {
    pub h: Vec<Option<f64>>,
    pub v: Vec<Option<f64>>,
}

impl CurrentOrbit {
    pub fn from_wire(names: &[String], positions: &[Option<f64>]) -> Result<Self> {
        ensure!(
            positions.is_empty() || positions.len() == names.len(),
            "Current position count does not match the BPM inventory"
        );
        Ok(Self {
            h: reorder(positions, &named_slots(names, 0)?),
            v: reorder(positions, &named_slots(names, 1)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plot_slots_keep_missing_readings_under_their_own_names() {
        let names = ["VP206", "HP203", "D:HP301", "VP302", "VP204"].map(String::from);
        let orbit =
            CurrentOrbit::from_wire(&names, &[Some(1.0), Some(2.0), Some(3.0), Some(4.0), None])
                .unwrap();
        assert_eq!(&orbit.h[..3], &[Some(3.0), None, Some(2.0)]);
        assert_eq!(&orbit.v[..4], &[Some(4.0), None, None, Some(1.0)]);
        assert_eq!(bpm_names(0)[1], "HP201");
        assert_eq!(bpm_names(1)[2], "VP204");
    }

    #[test]
    fn fitted_segments_keep_signed_peak_and_gap_causes() {
        let plane: Plane = serde_json::from_value(serde_json::json!({"early_trajectory":[
            {"turn_start_1":2,"turn_stop_1":129,"q":0.71},
            {"turn_start_1":26,"turn_stop_1":153,"q":null,"reasons":["weak_peak"]},
            {"turn_start_1":50,"turn_stop_1":177,"q":null,"reasons":["archive_beam_gate_does_not_cover_window"]},
            {"turn_start_1":74,"turn_stop_1":201,"q":0.705},
            {"turn_start_1":98,"turn_stop_1":225,"q":0.712}
        ]})).unwrap();
        let range = TurnRange::parse("2 225").unwrap();
        let stats = plane.fit_summary(range, Some("archive_gate"));
        assert_eq!(
            (
                stats.scheduled,
                stats.accepted,
                stats.coverage_gaps,
                stats.quality_rejects
            ),
            (5, 3, 1, 1)
        );
        let (peak, at) = stats.peak.unwrap();
        assert!((peak + 0.005).abs() < 1e-12);
        assert_eq!(at, 137.5);
        let lines = segments(&plane.early_curve(range));
        assert_eq!(lines.iter().map(Vec::len).collect::<Vec<_>>(), vec![1, 2]);
    }

    #[test]
    fn validated_ranges_keep_the_fixed_grid() {
        assert!(TurnRange::parse("1–1000").is_err());
        assert!(TurnRange::parse("-2").is_err());
        assert!(TurnRange::parse("2 1001").is_err());
        assert_eq!(TurnRange::parse("89").unwrap().fits().count(), 0);
        assert_eq!(TurnRange::FIRST_1000.fits().count(), 37);
        assert_eq!(
            TurnRange::FIRST_1000.fits().next_back().unwrap().center(),
            929.5
        );
    }
}
