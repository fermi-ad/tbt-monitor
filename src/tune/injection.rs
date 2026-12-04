//! Early injection tune fits using 128-turn windows on the stored BPM arrays.
//! The physical turn origin may differ from the stored origin. A result describes the
//! window endpoints and never attributes the arrival of the data to their center turn.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use rustfft::{Fft, FftPlanner, num_complex::Complex64};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::archived::{FIT_COUNT, PositionPlane};
use super::redis_io::stream_id;
use super::types::{InjectionModes, SpillInput, TraceInput};
use crate::archive::gate::{
    BeamEvidence, EarlyIntensityEvidence, qualify_periodic_history, qualify_state_history,
};
use crate::archive::runtime::{ArchivePolicy, unknown_mode, waveform_mode_interval};

pub const LEGACY_ALGORITHM: &str = "injection-tune-delta-v1";
pub const ALGORITHM: &str = "injection-tune-delta-v2";
pub const LEGACY_EARLY_TUNE_ALGORITHM: &str = "injection-tune-trajectory-v1";
pub const EARLY_TUNE_ALGORITHM: &str = "injection-tune-trajectory-v2";
pub const EARLY_TUNE_FIRST_TURN: usize = 2;
pub const EARLY_TUNE_MAX_TURN: usize = 1000;
pub const EARLY_TUNE_WINDOW_TURNS: usize = 128;
// This step keeps both windows of the fixed ΔQ measurement on the grid.
pub const EARLY_TUNE_STEP_TURNS: usize = 24;

const LENGTH: usize = EARLY_TUNE_WINDOW_TURNS;
const FFT_LENGTH: usize = 4 * LENGTH;
const EARLY_START: usize = EARLY_TUNE_FIRST_TURN - 1;
const LATE_START: usize = 337; // zero-based: stored turns 338–465
pub(super) const REQUIRED_TURNS: usize = LATE_START + LENGTH;
const MIN_CHANNELS: usize = 20;
const MIN_DIGITIZERS: usize = 4;
const MIN_BEAM_FRACTION: f64 = 0.95;
const MIN_LATTICE_OVERLAP: f64 = 0.60;
const PLANES: [(&str, (f64, f64)); 2] = [("H", (0.60, 0.70)), ("V", (0.67, 0.75))];
const ARCHIVE_COVERAGE_GAP: &str = "archive_beam_gate_does_not_cover_window";
pub(super) const ARCHIVE_PAIRED_INTENSITY: &str = "archive_paired_intensity";
pub(super) const EXTENDED_ARCHIVE_GATE: &str = "archive_gate_and_paired_intensity";

// FunctionsAtBPMs_newOptics_BPH301.dat from the November 21 reference monitor,
// SHA-256 of original below. The CSV retains only BPM names and their plane's
// beta (cm) and phase advance (turns) at source precision.
pub const OPTICS_SOURCE_SHA256: &str =
    "69901881a17932d1681c527851afdce808737805909e9e6f9b6452e86ed86621";
pub const OPTICS_TABLE_SHA256: &str =
    "b784302ff2017c5c2916b80972d6254858e3535b0b3666b60a593e9144389c93";
type Optics = BTreeMap<String, Complex64>;
const DEFAULT_OPTICS_FILE: &str = "/etc/tbt/injection-optics.csv";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InjectionResult {
    pub schema_version: u32,
    pub algorithm: String,
    pub acquisition_id: String,
    pub source_time_ms: u64,
    pub beam_evidence: String,
    #[serde(default)]
    pub mode_evidence: Option<InjectionModes>,
    pub optics_table_sha256: Option<String>,
    pub planes: BTreeMap<String, InjectionPlane>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InjectionPlane {
    pub delta_q: Option<f64>,
    pub state: String,
    pub reasons: Vec<String>,
    pub early: InjectionWindow,
    pub late: InjectionWindow,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InjectionSource {
    pub id: String,
    pub digitizer: String,
    pub source_key: String,
    pub source_stream_id: String,
    pub intensity_stream_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InjectionWindow {
    pub turn_start_1: usize,
    pub turn_stop_1: usize,
    pub q: Option<f64>,
    pub candidate_q: Option<f64>,
    pub spatial_overlap: Option<f64>,
    pub mirror_overlap: Option<f64>,
    pub prominence_db: Option<f64>,
    pub support_fraction: Option<f64>,
    pub split_abs_dq: Option<f64>,
    pub n_channels: usize,
    pub n_digitizers: usize,
    #[serde(default)]
    pub n_unqualified_mode: usize,
    pub n_usable_positions: usize,
    pub n_missing_optics_or_digitizer: usize,
    pub n_short_position: usize,
    pub n_nonfinite_position: usize,
    pub n_flat_position: usize,
    pub n_missing_intensity: usize,
    pub n_invalid_intensity: usize,
    pub n_weak_beam: usize,
    pub contributing_bpms: Vec<String>,
    #[serde(default)]
    pub contributing_sources: Vec<InjectionSource>,
    pub numerical_passed: bool,
    pub reasons: Vec<String>,
}

/// One fit on the early-turn grid. A rejected or unmeasurable window has no tune.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EarlyTunePoint {
    pub turn_start_1: usize,
    pub turn_stop_1: usize,
    pub q: Option<f64>,
    /// Present on individually qualified windows added to a legacy gate trajectory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beam_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_channels: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

pub type EarlyTuneTrajectory = BTreeMap<String, Vec<EarlyTunePoint>>;

impl InjectionWindow {
    fn new(start: usize) -> Self {
        Self {
            turn_start_1: start + 1,
            turn_stop_1: start + LENGTH,
            q: None,
            candidate_q: None,
            spatial_overlap: None,
            mirror_overlap: None,
            prominence_db: None,
            support_fraction: None,
            split_abs_dq: None,
            n_channels: 0,
            n_digitizers: 0,
            n_unqualified_mode: 0,
            n_usable_positions: 0,
            n_missing_optics_or_digitizer: 0,
            n_short_position: 0,
            n_nonfinite_position: 0,
            n_flat_position: 0,
            n_missing_intensity: 0,
            n_invalid_intensity: 0,
            n_weak_beam: 0,
            contributing_bpms: Vec::new(),
            contributing_sources: Vec::new(),
            numerical_passed: false,
            reasons: vec![],
        }
    }
}

#[derive(Clone, Copy)]
enum Evidence<'a> {
    Live(Option<&'a InjectionModes>),
    ArchivePaired(Option<&'a InjectionModes>, &'a EarlyIntensityEvidence),
    Archive(&'a BeamEvidence),
}

impl Evidence<'_> {
    fn covers(self, start: usize) -> bool {
        match self {
            Self::Live(_) | Self::ArchivePaired(..) => true, // checked individually in each window
            Self::Archive(proof) => {
                proof.passed
                    && proof.gate_version == "raw-intensity-fixed-pairs-v1"
                    && proof.window_start.is_some_and(|lo| lo <= start)
                    && proof.window_end.is_some_and(|hi| hi >= start + LENGTH)
                    && proof.joint_supported_turns > 0
            }
        }
    }
}

/// Retained raw waveforms use their recorded acquisition-time mode history.
pub fn measure(input: &SpillInput) -> InjectionResult {
    measure_with(
        input,
        Evidence::Live(input.injection_modes.as_ref()),
        site_optics(),
    )
}

/// The live reader supplies mode history for this acquisition independently of
/// the full-spill tune worker. Position and intensity must also share a stream
/// ID and the BPM must show beam on at least 95% of the turns in each window.
pub fn measure_qualified(input: &SpillInput, modes: &InjectionModes) -> InjectionResult {
    measure_with(input, Evidence::Live(Some(modes)), site_optics())
}

/// Position-only replay. The caller supplies the original beam proof and the
/// acquisition-time synthetic flag from the verified archive. The archive gate
/// qualifies a common interval with witness BPMs; it does not give per-BPM,
/// per-window intensity fractions.
pub fn measure_archive(input: &SpillInput, evidence: &BeamEvidence) -> InjectionResult {
    measure_with(input, Evidence::Archive(evidence), site_optics())
}

/// Original full-waveform mode histories have already been rechecked for this
/// archive, under the recorded acquisition policy, before retaining a prefix.
pub(super) fn measure_archive_paired(
    input: &SpillInput,
    pairs: &EarlyIntensityEvidence,
) -> InjectionResult {
    measure_with(
        input,
        Evidence::ArchivePaired(input.injection_modes.as_ref(), pairs),
        site_optics(),
    )
}

/// Sliding fits for the rolling display. The caller has checked the recorded
/// mode evidence for this waveform against the active archive policy.
pub fn early_trajectory_live(
    input: &SpillInput,
    checked_modes: &InjectionModes,
) -> EarlyTuneTrajectory {
    early_trajectory_with(input, Evidence::Live(Some(checked_modes)), site_optics())
}

/// Sliding position-only fits backed by the beam gate of a verified archive.
pub fn early_trajectory_archive(
    input: &SpillInput,
    evidence: &BeamEvidence,
) -> EarlyTuneTrajectory {
    early_trajectory_with(input, Evidence::Archive(evidence), site_optics())
}

/// Score the archived position windows after the caller verifies acquisition modes.
/// Keep the original beam gate as separate coverage evidence for the same fits.
pub(super) fn position_only_archive(
    input: &SpillInput,
    gate: &BeamEvidence,
) -> anyhow::Result<[PositionPlane; 2]> {
    let optics = site_optics().map_err(|reason| anyhow::anyhow!(reason))?;
    Ok(position_only_with(input, gate, optics))
}

fn position_only_with(
    input: &SpillInput,
    gate: &BeamEvidence,
    optics: &Optics,
) -> [PositionPlane; 2] {
    PLANES.map(|(plane, band)| {
        let fit = window_fitter(
            input,
            Evidence::Archive(gate),
            Ok(optics),
            plane,
            band,
            true,
        );
        let mut q = Vec::with_capacity(FIT_COUNT);
        let mut accepted_inside_gate = 0;
        let mut quality_reasons = BTreeMap::new();
        for window in (EARLY_START..=EARLY_TUNE_MAX_TURN - LENGTH)
            .step_by(EARLY_TUNE_STEP_TURNS)
            .map(fit)
        {
            let mut passed = window.numerical_passed;
            for reason in window.reasons {
                if reason != ARCHIVE_COVERAGE_GAP {
                    passed = false;
                    *quality_reasons.entry(reason).or_default() += 1;
                }
            }
            accepted_inside_gate += usize::from(window.q.is_some());
            q.push(window.candidate_q.filter(|_| passed));
        }
        PositionPlane {
            accepted: q.iter().flatten().count(),
            scheduled: q.len(),
            accepted_inside_gate,
            q,
            quality_reasons,
        }
    })
}

pub(super) fn early_trajectory_archive_paired(
    input: &SpillInput,
    pairs: &EarlyIntensityEvidence,
) -> EarlyTuneTrajectory {
    early_trajectory_with(
        input,
        Evidence::ArchivePaired(input.injection_modes.as_ref(), pairs),
        site_optics(),
    )
}

/// A checksum-verified numeric archive prefix supplies the original exact-ID
/// intensity samples and threshold, just as the raw live inputs do.
pub(super) fn early_trajectory_archive_numeric(input: &SpillInput) -> EarlyTuneTrajectory {
    early_trajectory_with(
        input,
        Evidence::Live(input.injection_modes.as_ref()),
        site_optics(),
    )
}

pub(super) fn has_refittable_numeric_prefix(input: &SpillInput) -> bool {
    let Some(modes) = input
        .injection_modes
        .as_ref()
        .filter(|mode| mode.global.qualified)
    else {
        return false;
    };
    PLANES.iter().any(|(plane, _)| {
        let mut boards = BTreeSet::new();
        let mut count = 0;
        for trace in input.traces.iter().filter(|trace| {
            trace.plane == *plane
                && trace.samples.len() >= EARLY_START + LENGTH
                && trace
                    .intensity
                    .as_ref()
                    .is_some_and(|samples| samples.len() >= EARLY_START + LENGTH)
                && trace.intensity_stream_id.as_deref() == Some(trace.source_stream_id.as_str())
                && modes
                    .digitizers
                    .get(&trace.digitizer)
                    .is_some_and(|mode| mode.qualified)
        }) {
            boards.insert(&trace.digitizer);
            count += 1;
        }
        count >= MIN_CHANNELS && boards.len() >= MIN_DIGITIZERS
    })
}

pub(super) fn check_archive_optics() -> Result<(), &'static str> {
    site_optics().map(|_| ())
}

/// A partially recovered archive can extend one plane without changing any
/// original in-gate fit. Insufficient recovered membership leaves the original
/// coverage gap. Sufficient membership can also establish a fit-quality failure.
pub(super) fn extend_archive_trajectory(
    input: &SpillInput,
    gate: &BeamEvidence,
    pairs: &EarlyIntensityEvidence,
) -> EarlyTuneTrajectory {
    extended_trajectory_with(
        input,
        gate,
        Evidence::ArchivePaired(input.injection_modes.as_ref(), pairs),
        site_optics(),
    )
}

fn extended_trajectory_with(
    input: &SpillInput,
    gate: &BeamEvidence,
    pairs: Evidence<'_>,
    optics: Result<&Optics, &str>,
) -> EarlyTuneTrajectory {
    let mut trajectory = early_trajectory_with(input, Evidence::Archive(gate), optics);
    for (plane, band) in PLANES {
        let fit = window_fitter(input, pairs, optics, plane, band, false);
        for point in trajectory
            .get_mut(plane)
            .expect("both fit planes are present")
        {
            if !point
                .reasons
                .iter()
                .any(|reason| reason == ARCHIVE_COVERAGE_GAP)
            {
                continue;
            }
            let measured = fit(point.turn_start_1 - 1);
            if measured.n_channels >= MIN_CHANNELS && measured.n_digitizers >= MIN_DIGITIZERS {
                point.q = measured.q;
                point.reasons = measured.reasons;
                point.beam_evidence = Some(ARCHIVE_PAIRED_INTENSITY.into());
                point.n_channels = Some(measured.n_channels);
            }
        }
    }
    trajectory
}

/// Preserve acquisition or transport failures even if some samples were present.
/// Recheck positive claims against the retained samples and waveform interval so
/// standalone raw inputs go through the same gates as the live reader.
pub(super) fn checked_modes(
    input: &SpillInput,
    recorded: &InjectionModes,
    policy: &ArchivePolicy,
) -> InjectionModes {
    let mut modes = recorded.clone();
    let start = modes.interval_start_ms;
    let end = modes.interval_end_ms;
    if modes.global.qualified {
        modes.global = qualify_state_history(&modes.global.samples, start, end);
    }
    if modes.global.qualified {
        let mut low = input.source_time_ms;
        let mut high = input.source_time_ms;
        let mut max_samples = 0;
        for trace in &input.traces {
            let Ok((ms, _)) = stream_id(&trace.source_stream_id) else {
                modes.global = unknown_mode("invalid_position_stream_id");
                break;
            };
            low = low.min(ms);
            high = high.max(ms);
            max_samples = max_samples.max(trace.samples.len());
        }
        let required = waveform_mode_interval(low, high, max_samples, policy);
        if start > required.0 || end < required.1 {
            modes.global = unknown_mode("mode_interval_does_not_cover_acquisition");
        }
    }
    for status in modes.digitizers.values_mut().filter(|s| s.qualified) {
        *status = qualify_periodic_history(&status.samples, start, end, policy.mode_max_gap_ms);
    }
    for trace in &input.traces {
        modes
            .digitizers
            .entry(trace.digitizer.clone())
            .or_insert_with(|| unknown_mode("missing_digitizer_mode_history"));
    }
    modes
}

fn measure_with(
    input: &SpillInput,
    evidence: Evidence<'_>,
    optics: Result<&Optics, &str>,
) -> InjectionResult {
    let mode_evidence = match evidence {
        Evidence::Live(Some(modes)) => Some(checked_modes(input, modes, &ArchivePolicy::default())),
        Evidence::Live(None) => None,
        Evidence::ArchivePaired(modes, _) => modes.cloned(),
        Evidence::Archive(_) => input.injection_modes.clone(),
    };
    let fit_evidence = match evidence {
        Evidence::Live(_) => Evidence::Live(mode_evidence.as_ref()),
        Evidence::ArchivePaired(_, pairs) => Evidence::ArchivePaired(mode_evidence.as_ref(), pairs),
        Evidence::Archive(_) => evidence,
    };
    let mut planes = BTreeMap::new();
    for (plane, band) in PLANES {
        let [early, late] = [EARLY_START, LATE_START].map(window_fitter(
            input,
            fit_evidence,
            optics,
            plane,
            band,
            true,
        ));
        let mut reasons = Vec::new();
        for (label, w) in [("early", &early), ("late", &late)] {
            reasons.extend(w.reasons.iter().map(|r| format!("{label}_{r}")));
        }
        let delta_q = early.q.zip(late.q).map(|(early, late)| late - early);
        let state = if delta_q.is_some() {
            "valid"
        } else if early.n_usable_positions < MIN_CHANNELS || late.n_usable_positions < MIN_CHANNELS
        {
            "unavailable"
        } else {
            "suppressed"
        };
        planes.insert(
            plane.into(),
            InjectionPlane {
                delta_q,
                state: state.into(),
                reasons,
                early,
                late,
            },
        );
    }
    InjectionResult {
        schema_version: 1,
        algorithm: ALGORITHM.into(),
        acquisition_id: input.acquisition_id.clone(),
        source_time_ms: input.source_time_ms,
        beam_evidence: match evidence {
            Evidence::Live(_) => "paired_live_intensity",
            Evidence::ArchivePaired(..) => ARCHIVE_PAIRED_INTENSITY,
            Evidence::Archive(_) => "archive_gate",
        }
        .into(),
        mode_evidence,
        optics_table_sha256: optics.ok().map(|_| OPTICS_TABLE_SHA256.into()),
        planes,
    }
}

fn early_trajectory_with(
    input: &SpillInput,
    evidence: Evidence<'_>,
    optics: Result<&Optics, &str>,
) -> EarlyTuneTrajectory {
    PLANES
        .into_iter()
        .map(|(plane, band)| {
            let fit = window_fitter(input, evidence, optics, plane, band, false);
            let points = (EARLY_START..=EARLY_TUNE_MAX_TURN - LENGTH)
                .step_by(EARLY_TUNE_STEP_TURNS)
                .map(fit)
                .map(|window| EarlyTunePoint {
                    turn_start_1: window.turn_start_1,
                    turn_stop_1: window.turn_stop_1,
                    q: window.q,
                    beam_evidence: None,
                    n_channels: None,
                    reasons: window.reasons,
                })
                .collect();
            (plane.into(), points)
        })
        .collect()
}

fn window_fitter<'a>(
    input: &'a SpillInput,
    evidence: Evidence<'a>,
    optics: Result<&'a Optics, &'a str>,
    plane: &'static str,
    band: (f64, f64),
    keep_unsupported_candidates: bool,
) -> impl Fn(usize) -> InjectionWindow + 'a {
    let mut seen = BTreeSet::new();
    let mut excluded = 0;
    let traces: Vec<_> = input
        .traces
        .iter()
        .filter(|trace| trace.plane == plane)
        .filter(|trace| {
            let eligible = match evidence {
                Evidence::Live(modes) | Evidence::ArchivePaired(modes, _) => {
                    !input.synthetic
                        && modes.is_some_and(|m| {
                            m.global.qualified
                                && m.digitizers
                                    .get(&trace.digitizer)
                                    .is_some_and(|board| board.qualified)
                        })
                }
                Evidence::Archive(_) => true,
            };
            if !eligible {
                excluded += 1;
            }
            eligible
        })
        .collect();
    let duplicate = traces.iter().any(|t| !seen.insert(&t.id));

    move |start| {
        let covered = evidence.covers(start);
        // The fixed ΔQ readout keeps candidate diagnostics outside the archive
        // gate. The rolling display only needs an explicit gap there.
        if !covered && !keep_unsupported_candidates {
            let mut window = InjectionWindow::new(start);
            window.reasons.push(ARCHIVE_COVERAGE_GAP.into());
            return window;
        }
        let mut window = match optics {
            Ok(lattice) => evaluate(&traces, plane, band, start, evidence, lattice),
            Err(reason) => {
                let mut window = InjectionWindow::new(start);
                window.reasons.push(reason.into());
                window
            }
        };
        window.n_unqualified_mode = excluded;
        if let Evidence::Live(modes) | Evidence::ArchivePaired(modes, _) = evidence {
            match modes {
                None => window.reasons.push("missing_mode_evidence".into()),
                Some(modes) if !modes.global.qualified => {
                    window.reasons.push("unqualified_global_mode".into())
                }
                Some(_)
                    if !input.synthetic
                        && excluded > 0
                        && (window.n_channels < MIN_CHANNELS
                            || window.n_digitizers < MIN_DIGITIZERS) =>
                {
                    window.reasons.push("unqualified_digitizer_mode".into())
                }
                Some(_) => {}
            }
        }
        if input.synthetic {
            window.reasons.push("synthetic_or_unqualified_mode".into());
        }
        if duplicate {
            window.reasons.push("duplicate_bpm".into());
        }
        if !covered {
            window.reasons.push(ARCHIVE_COVERAGE_GAP.into());
        }
        if window.reasons.is_empty() {
            window.q = window.candidate_q;
        }
        window
    }
}

fn site_optics() -> Result<&'static Optics, &'static str> {
    static OPTICS: OnceLock<Result<Optics, &'static str>> = OnceLock::new();
    OPTICS
        .get_or_init(|| {
            let path = std::env::var_os("TBT_INJECTION_OPTICS_FILE")
                .map_or_else(|| PathBuf::from(DEFAULT_OPTICS_FILE), PathBuf::from);
            load_optics(&path, OPTICS_TABLE_SHA256)
        })
        .as_ref()
        .map_err(|&reason| reason)
}

fn load_optics(path: &Path, required_sha256: &str) -> Result<Optics, &'static str> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(65_537).read_to_end(&mut bytes))
        .map_err(|_| "optics_unavailable")?;
    if bytes.len() > 65_536 || format!("{:x}", Sha256::digest(&bytes)) != required_sha256 {
        return Err("optics_checksum_mismatch");
    }
    let mut lines = std::str::from_utf8(&bytes)
        .map_err(|_| "invalid_optics_table")?
        .lines();
    if lines.next() != Some("bpm,beta_cm,phase_turns") {
        return Err("invalid_optics_table");
    }
    let mut table = Optics::new();
    for line in lines {
        let mut fields = line.split(',');
        let id = fields.next().ok_or("invalid_optics_table")?;
        let beta_cm: f64 = fields
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or("invalid_optics_table")?;
        let phase_turns: f64 = fields
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or("invalid_optics_table")?;
        if id.is_empty()
            || fields.next().is_some()
            || !beta_cm.is_finite()
            || beta_cm <= 0.
            || !phase_turns.is_finite()
        {
            return Err("invalid_optics_table");
        }
        let model = Complex64::from_polar(
            (beta_cm / 100.0).sqrt(),
            std::f64::consts::TAU * phase_turns,
        );
        if table.insert(id.into(), model).is_some() {
            return Err("invalid_optics_table");
        }
    }
    Ok(table)
}

fn paired_beam(trace: &TraceInput, start: usize, w: &mut InjectionWindow) -> bool {
    if trace.intensity_stream_id.as_deref() != Some(trace.source_stream_id.as_str())
        || trace.source_stream_id.is_empty()
    {
        w.n_missing_intensity += 1;
        return false;
    }
    let Some(values) = trace
        .intensity
        .as_ref()
        .and_then(|v| v.get(start..start + LENGTH))
    else {
        w.n_missing_intensity += 1;
        return false;
    };
    if !trace.beam_threshold.is_finite()
        || trace.beam_threshold < 0.
        || values.iter().any(|v| !v.is_finite())
    {
        w.n_invalid_intensity += 1;
        return false;
    }
    let count = values
        .iter()
        .filter(|v| f64::from(**v) > trace.beam_threshold)
        .count();
    if (count as f64) < MIN_BEAM_FRACTION * LENGTH as f64 {
        w.n_weak_beam += 1;
        return false;
    }
    true
}

struct Member<'a> {
    trace: &'a TraceInput,
    positions: &'a [f32],
    model: Complex64,
    spectrum: Vec<f64>,
}

fn evaluate(
    traces: &[&TraceInput],
    plane: &str,
    band: (f64, f64),
    start: usize,
    evidence: Evidence<'_>,
    optics: &Optics,
) -> InjectionWindow {
    let mut w = InjectionWindow::new(start);
    let mut members = Vec::new();
    let grid: Vec<_> = (0..=FFT_LENGTH / 2)
        .filter(|&k| {
            let q = 1.0 - k as f64 / FFT_LENGTH as f64;
            (band.0..=band.1).contains(&q)
        })
        .collect();
    for &trace in traces {
        let Some(&model) = optics.get(trace.id.as_str()) else {
            w.n_missing_optics_or_digitizer += 1;
            continue;
        };
        if !trace.id.starts_with(plane) || trace.digitizer.is_empty() {
            w.n_missing_optics_or_digitizer += 1;
            continue;
        }
        let Some(positions) = trace.samples.get(start..start + LENGTH) else {
            w.n_short_position += 1;
            continue;
        };
        if positions.iter().any(|x| !x.is_finite()) {
            w.n_nonfinite_position += 1;
            continue;
        }
        if positions.iter().all(|&x| x == positions[0]) {
            w.n_flat_position += 1;
            continue;
        }
        w.n_usable_positions += 1;
        match evidence {
            Evidence::Live(_) if !paired_beam(trace, start, &mut w) => continue,
            Evidence::ArchivePaired(_, pairs) => {
                let source = pairs.source(&trace.id, &trace.source_stream_id, trace.beam_threshold);
                match source.and_then(|s| s.window_supported(start, LENGTH)) {
                    Some(true) => {}
                    Some(false) => {
                        w.n_weak_beam += 1;
                        continue;
                    }
                    None => {
                        if source.is_some_and(|s| start + LENGTH <= s.turn_count()) {
                            w.n_invalid_intensity += 1;
                        } else {
                            w.n_missing_intensity += 1;
                        }
                        continue;
                    }
                }
            }
            _ => {}
        }
        members.push(Member {
            trace,
            positions,
            model,
            spectrum: normalized_spectrum(positions, &grid),
        });
    }
    members.sort_unstable_by_key(|m| &m.trace.id);
    w.contributing_bpms = members.iter().map(|m| m.trace.id.clone()).collect();
    w.contributing_sources = members
        .iter()
        .map(|m| InjectionSource {
            id: m.trace.id.clone(),
            digitizer: m.trace.digitizer.clone(),
            source_key: m.trace.source_key.clone(),
            source_stream_id: m.trace.source_stream_id.clone(),
            intensity_stream_id: match evidence {
                Evidence::ArchivePaired(_, pairs) => pairs
                    .source(
                        &m.trace.id,
                        &m.trace.source_stream_id,
                        m.trace.beam_threshold,
                    )
                    .map(|s| s.intensity_stream_id().to_owned()),
                Evidence::Archive(_) => None,
                Evidence::Live(_) => m.trace.intensity_stream_id.clone(),
            },
        })
        .collect();
    w.n_channels = members.len();
    let groups: BTreeSet<_> = members.iter().map(|m| &m.trace.digitizer).collect();
    w.n_digitizers = groups.len();
    if w.n_channels < MIN_CHANNELS {
        w.reasons.push("insufficient_channels".into());
    }
    if w.n_digitizers < MIN_DIGITIZERS {
        w.reasons.push("insufficient_digitizers".into());
    }
    if w.n_channels < MIN_CHANNELS || w.n_digitizers < MIN_DIGITIZERS {
        if w.n_missing_intensity > 0 {
            w.reasons.push("missing_paired_intensity".into());
        }
        if w.n_invalid_intensity > 0 {
            w.reasons.push("invalid_intensity".into());
        }
        if w.n_weak_beam > 0 {
            w.reasons.push("weak_beam".into());
        }
    }
    if members.is_empty() {
        return w;
    }
    let curve = ensemble_curve(&members, grid.len(), |_| true);
    let (q, k) = peak(&grid, &curve);
    w.candidate_q = Some(q);
    let prominence = 10.
        * (curve[k].max(f64::MIN_POSITIVE).log10() - median(curve).max(f64::MIN_POSITIVE).log10());
    w.prominence_db = Some(prominence);
    let tolerance = 1. / LENGTH as f64;
    let supported = members
        .iter()
        .filter(|m| {
            let bpm_q = 1. - grid[argmax(&m.spectrum)] as f64 / FFT_LENGTH as f64;
            (bpm_q - q).abs() <= tolerance
        })
        .count();
    let fraction = supported as f64 / members.len() as f64;
    w.support_fraction = Some(fraction);
    if groups.len() >= 2 {
        let left: BTreeSet<_> = groups.iter().step_by(2).copied().collect();
        let a = ensemble_curve(&members, grid.len(), |m| left.contains(&m.trace.digitizer));
        let b = ensemble_curve(&members, grid.len(), |m| !left.contains(&m.trace.digitizer));
        w.split_abs_dq = Some((peak(&grid, &a).0 - peak(&grid, &b).0).abs());
    }
    if (q - band.0).min(band.1 - q) <= 0.5 / LENGTH as f64 {
        w.reasons.push("band_edge".into());
    }
    if prominence < 3.0 {
        w.reasons.push("weak_peak".into());
    }
    if fraction < 0.35 {
        w.reasons.push("low_bpm_support".into());
    }
    if w.split_abs_dq.is_none_or(|v| v > tolerance) {
        w.reasons.push("split_disagreement".into());
    }
    if let Some((spatial, mirror)) = spatial_overlap(&members, q) {
        w.spatial_overlap = Some(spatial);
        w.mirror_overlap = Some(mirror);
        if spatial < MIN_LATTICE_OVERLAP {
            w.reasons.push("low_spatial_overlap".into());
        }
        if spatial - mirror < 0.10 {
            w.reasons.push("ambiguous_spatial_phase".into());
        }
    } else {
        w.reasons.push("spatial_fit_unavailable".into());
    }
    w.numerical_passed = w.reasons.is_empty();
    w
}

fn median(mut values: Vec<f64>) -> f64 {
    let mid = values.len() / 2;
    let even = values.len().is_multiple_of(2);
    let (lower, v, _) = values.select_nth_unstable_by(mid, f64::total_cmp);
    if even {
        (*v + lower.iter().copied().fold(f64::NEG_INFINITY, f64::max)) / 2.
    } else {
        *v
    }
}

fn normalized_spectrum(samples: &[f32], grid: &[usize]) -> Vec<f64> {
    static FFT: OnceLock<Arc<dyn Fft<f64>>> = OnceLock::new();
    static HANN: OnceLock<[f64; LENGTH]> = OnceLock::new();
    let hann = HANN.get_or_init(|| {
        std::array::from_fn(|i| {
            0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (LENGTH - 1) as f64).cos()
        })
    });
    let mean = samples.iter().map(|&v| f64::from(v)).sum::<f64>() / LENGTH as f64;
    let mut buffer = [Complex64::default(); FFT_LENGTH];
    for ((value, window), out) in samples.iter().zip(hann).zip(&mut buffer) {
        out.re = (f64::from(*value) - mean) * window;
    }
    FFT.get_or_init(|| FftPlanner::new().plan_fft_forward(FFT_LENGTH))
        .process(&mut buffer);
    let power: Vec<_> = grid.iter().map(|&k| buffer[k].norm_sqr()).collect();
    let floor = median(power.clone()).max(f64::MIN_POSITIVE);
    power.into_iter().map(|p| p / floor).collect()
}

fn ensemble_curve(
    members: &[Member<'_>],
    bins: usize,
    include: impl Fn(&Member<'_>) -> bool,
) -> Vec<f64> {
    let selected: Vec<_> = members.iter().filter(|m| include(m)).collect();
    (0..bins)
        .map(|k| median(selected.iter().map(|m| m.spectrum[k]).collect()))
        .collect()
}

fn argmax(values: &[f64]) -> usize {
    let mut best = 0;
    for i in 1..values.len() {
        if values[i] > values[best] {
            best = i;
        }
    }
    best
}

fn peak(grid: &[usize], values: &[f64]) -> (f64, usize) {
    let k = argmax(values);
    let mut bin = grid[k] as f64;
    if k > 0 && k + 1 < grid.len() {
        let y0 = values[k - 1].max(f64::MIN_POSITIVE).ln();
        let y1 = values[k].max(f64::MIN_POSITIVE).ln();
        let y2 = values[k + 1].max(f64::MIN_POSITIVE).ln();
        let curvature = y0 - 2. * y1 + y2;
        if curvature < 0. {
            bin += (0.5 * (y0 - y2) / curvature).clamp(-0.5, 0.5);
        }
    }
    (1. - bin / FFT_LENGTH as f64, k)
}

fn spatial_overlap(members: &[Member<'_>], q: f64) -> Option<(f64, f64)> {
    // Center both quadratures before the two-coefficient fit. This is the
    // constant+cos+sin least-squares solution with the DC coefficient eliminated.
    let mut phase: [Complex64; LENGTH] =
        std::array::from_fn(|i| Complex64::from_polar(1., std::f64::consts::TAU * q * i as f64));
    let mean = phase.iter().sum::<Complex64>() / LENGTH as f64;
    for p in &mut phase {
        *p -= mean;
    }
    let cc = phase.iter().map(|p| p.re * p.re).sum::<f64>();
    let ss = phase.iter().map(|p| p.im * p.im).sum::<f64>();
    let cs = phase.iter().map(|p| p.re * p.im).sum::<f64>();
    let det = cc * ss - cs * cs;
    if det <= f64::EPSILON {
        return None;
    }
    let mut direct = Complex64::default();
    let mut mirror = Complex64::default();
    let mut znorm = 0.;
    let mut mnorm = 0.;
    for m in members {
        let mean = m.positions.iter().map(|&x| f64::from(x)).sum::<f64>() / LENGTH as f64;
        let xy = m
            .positions
            .iter()
            .zip(&phase)
            .map(|(&x, &p)| (f64::from(x) - mean) * p)
            .sum::<Complex64>();
        let z = Complex64::new(ss * xy.re - cs * xy.im, cs * xy.re - cc * xy.im) / det;
        direct += m.model.conj() * z;
        mirror += m.model * z;
        znorm += z.norm_sqr();
        mnorm += m.model.norm_sqr();
    }
    let norm = (znorm * mnorm).sqrt();
    (norm.is_finite() && norm > 0.).then(|| {
        (
            (direct.norm() / norm).min(1.),
            (mirror.norm() / norm).min(1.),
        )
    })
}

#[cfg(test)]
mod tests;
