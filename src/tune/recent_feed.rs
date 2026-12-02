//! Live beam qualification and calibrated centroid samples for the shot history.
//! The archive gate defines a beam injection independently of either tune fit.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::injection::{self, EarlyTuneTrajectory};
use super::injection_modes::ModeReader;
use super::injection_output::MeasuredInput;
use super::recent::{self, BeamShot, MAX_ORBIT_TURN};
use super::redis_state::RedisState;
use super::runtime::{Source, SourceConfig};
use super::{InjectionModes, SourceProvenance, SpillInput, TraceInput};
use crate::archive::gate::{self, GateTrace};
use crate::archive::runtime::{ArchivePolicy, board_number, channel_matches_board};

const CALIBRATION_PATH: &str = "/app/config/testmode.json";
const POLICY_PATH: &str = "/app/config/archive-policy.json";

/// Named fleet calibration from the same generated digitizer configuration as
/// the adapter. Keep the exact file digest with the historical measurement.
#[derive(Clone, Debug, Default)]
pub struct OrbitCalibration {
    pub sha256: String,
    // BPM -> (owner digitizer, offset in mm, mm per raw unit).
    linear: HashMap<String, (String, f32, f32)>,
}

impl OrbitCalibration {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes =
            fs::read(path).with_context(|| format!("read orbit calibration {}", path.display()))?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Fleet {
            nodes: BTreeMap<String, Node>,
        }
        #[derive(Deserialize)]
        struct Node {
            bpms: Vec<Bpm>,
        }
        #[derive(Deserialize)]
        struct Bpm {
            name: String,
            position_scaling: Scaling,
        }
        #[derive(Deserialize)]
        struct Scaling {
            method: String,
            coeffs: Vec<f32>,
        }
        let config: Fleet = serde_json::from_slice(bytes).context("read fleet BPM calibrations")?;
        let mut linear = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        for (board, node) in config.nodes {
            for bpm in node.bpms {
                ensure!(
                    seen.insert(bpm.name.clone()),
                    "duplicate calibration for {}",
                    bpm.name
                );
                let scale = bpm.position_scaling;
                if scale.method == "linear"
                    && let [offset, numerator, denominator] = scale.coeffs[..]
                    && offset.is_finite()
                    && denominator != 0.0
                    && (numerator / denominator).is_finite()
                {
                    linear.insert(bpm.name, (board.clone(), offset, numerator / denominator));
                }
            }
        }
        Ok(Self {
            sha256: format!("{:x}", Sha256::digest(bytes)),
            linear,
        })
    }

    fn coefficients(&self, bpm: &str, digitizer: &str) -> Option<(f32, f32)> {
        let (owner, offset, slope) = self.linear.get(bpm)?;
        (owner == digitizer).then_some((*offset, *slope))
    }

    pub fn position_mm(&self, bpm: &str, digitizer: &str, raw: f32) -> Option<f32> {
        let (offset, slope) = self.coefficients(bpm, digitizer)?;
        let value = offset + raw * slope;
        value.is_finite().then_some(value)
    }
}

/// Source array order follows ORBIT:BPMS, including the reversed houses. The
/// numeric ring_order field serves the tune estimator's diversity score.
pub fn bpm_layout(sources: &[Source]) -> BTreeMap<String, Vec<String>> {
    ["H", "V"]
        .into_iter()
        .map(|plane| {
            (
                plane.to_owned(),
                sources
                    .iter()
                    .filter(|s| s.plane == plane)
                    .map(|s| s.id.clone())
                    .collect(),
            )
        })
        .collect()
}

struct Inventory {
    sources: Vec<Source>,
    layout: BTreeMap<String, Vec<String>>,
    houses: HashMap<String, String>,
    calibration: Option<OrbitCalibration>,
    policy: ArchivePolicy,
}

impl Inventory {
    fn new(
        sources: Vec<Source>,
        calibration: Option<OrbitCalibration>,
        policy: ArchivePolicy,
    ) -> Self {
        let layout = bpm_layout(&sources);
        let houses = sources
            .iter()
            .filter_map(|s| {
                let board = board_number(&s.digitizer).ok()?;
                let prefix = if s.plane == "H" { "HP" } else { "VP" };
                let n: u32 = s.id.strip_prefix(prefix)?.parse().ok()?;
                (s.id == format!("{prefix}{n}")
                    && channel_matches_board(board, &s.plane, n)
                    && s.position_key == format!("{{BPM}}:{}:POSITION_RAW_R", s.id)
                    && s.intensity_key == format!("{{BPM}}:{}:INTENSITY_RAW_R", s.id))
                .then(|| (s.id.clone(), format!("house{}", board / 10 * 10)))
            })
            .collect();
        Self {
            sources,
            layout,
            houses,
            calibration,
            policy,
        }
    }

    fn capture(
        &self,
        input: &MeasuredInput,
        additional_reader: Option<&ModeReader>,
    ) -> Option<(BeamShot, EarlyTuneTrajectory)> {
        if input.synthetic {
            return None;
        }
        // Wider acquisition-mode intervals may need more samples than the tune
        // estimator acquired. Never consult current hardware for a restored input.
        let additional;
        let proof = match additional_reader.filter(|_| input.live_source()) {
            Some(reader) => {
                additional = reader.read(input);
                &additional
            }
            None => input.modes()?,
        };
        let modes = injection::checked_modes(input, proof, &self.policy);
        let mut shot = self.beam_shot(input, &modes)?;
        shot.injection = input.injection().cloned();
        let early = injection::early_trajectory_live(input, &modes);
        Some((shot, early))
    }

    fn beam_shot(&self, input: &SpillInput, modes: &InjectionModes) -> Option<BeamShot> {
        if input.synthetic || !modes.global.qualified {
            return None;
        }
        let by_name: HashMap<_, _> = input.traces.iter().map(|t| (t.id.as_str(), t)).collect();
        let paired: Vec<_> = self
            .sources
            .iter()
            .filter_map(|s| {
                let trace = *by_name.get(s.id.as_str())?;
                if trace.plane != s.plane
                    || trace.digitizer != s.digitizer
                    || trace.source_key != s.position_key
                    || trace.beam_threshold != s.beam_threshold
                    || trace.source_stream_id.is_empty()
                    || trace.samples.len() > self.policy.max_samples_per_trace
                    || trace
                        .intensity
                        .as_ref()
                        .is_some_and(|v| v.len() > self.policy.max_samples_per_trace)
                    || trace.intensity_stream_id.as_deref() != Some(trace.source_stream_id.as_str())
                    || !modes
                        .digitizers
                        .get(&s.digitizer)
                        .is_some_and(|m| m.qualified)
                {
                    return None;
                }
                Some((
                    trace,
                    GateTrace {
                        id: &s.id,
                        digitizer: &s.digitizer,
                        house: self.houses.get(&s.id)?,
                        plane: &s.plane,
                        threshold: s.beam_threshold,
                        intensity: trace.intensity.as_deref()?,
                    },
                ))
            })
            .collect();
        let policy = &self.policy.gate;
        // Discard impossible witnesses on empty cycles before the joint
        // sliding-window search. Every qualifying pair needs at least this
        // many above-threshold samples from each individual channel.
        let (traces, gate_inputs): (Vec<_>, Vec<_>) = paired.into_iter().unzip();
        let witnesses: Vec<_> = gate_inputs
            .into_iter()
            .filter(|t| {
                t.intensity
                    .iter()
                    .take(policy.max_turns)
                    .filter(|v| v.is_finite() && f64::from(**v) > t.threshold)
                    .nth(policy.required_turns - 1)
                    .is_some()
            })
            .collect();
        if !gate::evaluate(&witnesses, policy).passed {
            return None;
        }
        let eligible: HashMap<_, _> = traces.into_iter().map(|t| (t.id.as_str(), t)).collect();
        let positions = self
            .layout
            .iter()
            .map(|(plane, ids)| {
                let channels = ids
                    .iter()
                    .map(|id| {
                        eligible
                            .get(id.as_str())
                            .and_then(|trace| {
                                self.calibration
                                    .as_ref()?
                                    .coefficients(id, &trace.digitizer)
                                    .map(|(offset, slope)| orbit_samples(trace, offset, slope))
                            })
                            .unwrap_or_default()
                    })
                    .collect();
                (plane.clone(), channels)
            })
            .collect();
        Some(BeamShot {
            id: input.acquisition_id.clone(),
            source_time_ms: input.source_time_ms,
            sources: input.traces.iter().map(SourceProvenance::from).collect(),
            orbit_evidence: "live_paired_intensity".into(),
            calibration_sha256: self.calibration.as_ref().map(|c| c.sha256.clone()),
            bpms: self.layout.clone(),
            positions,
            injection: None,
        })
    }
}

fn orbit_samples(trace: &TraceInput, offset: f32, slope: f32) -> Vec<f32> {
    // Stored turn 1 is payload index 0. Preserve unavailable and
    // non-beam samples as gaps in the selected range.
    let Some(intensity) = &trace.intensity else {
        return Vec::new();
    };
    trace
        .samples
        .iter()
        .zip(intensity)
        .take(MAX_ORBIT_TURN)
        .skip(1)
        .map(|(&raw, &charge)| {
            let position = offset + raw * slope;
            if charge.is_finite()
                && f64::from(charge) > trace.beam_threshold
                && position.is_finite()
            {
                position
            } else {
                f32::NAN
            }
        })
        .collect()
}

pub(super) fn retained_beam_shot(
    input: &SpillInput,
    sources: &[Source],
    calibration: Option<&OrbitCalibration>,
    policy: &ArchivePolicy,
    optics: Option<&[u8]>,
) -> Option<(BeamShot, EarlyTuneTrajectory)> {
    let inventory = Inventory::new(sources.to_vec(), calibration.cloned(), policy.clone());
    let proof = input.injection_modes.as_ref()?;
    let modes = injection::checked_modes(input, proof, policy);
    let shot = inventory.beam_shot(input, &modes)?;
    let early = injection::early_trajectory_retained(input, &modes, optics);
    Some((shot, early))
}

#[derive(Clone)]
pub(super) struct RecentFeed {
    captures: mpsc::SyncSender<Arc<MeasuredInput>>,
}

impl RecentFeed {
    pub(super) fn start(state: PathBuf, config: &SourceConfig) -> Result<Self> {
        let redis = RedisState::from_env()?;
        let policy_path = std::env::var_os("TBT_RECENT_ARCHIVE_POLICY")
            .map_or_else(|| PathBuf::from(POLICY_PATH), PathBuf::from);
        let policy = ArchivePolicy::load(&policy_path)
            .with_context(|| format!("load active archive policy {}", policy_path.display()))?;
        let standard = ArchivePolicy::default();
        let wider_interval = policy.mode_guard_ms > standard.mode_guard_ms
            || policy.turn_period_us > standard.turn_period_us;
        let additional_reader = wider_interval
            .then(|| ModeReader::with_policy(config, policy.clone()))
            .transpose()?;
        let path = std::env::var_os("TBT_ORBIT_CALIBRATION_FILE")
            .map_or_else(|| PathBuf::from(CALIBRATION_PATH), PathBuf::from);
        let calibration = match OrbitCalibration::load(&path) {
            Ok(calibration) => Some(calibration),
            Err(error) => {
                eprintln!("Recent injection orbit calibration unavailable: {error:#}");
                None
            }
        };
        if let Some(cal) = &calibration {
            let missing: Vec<_> = config
                .sources
                .iter()
                .filter(|s| cal.coefficients(&s.id, &s.digitizer).is_none())
                .map(|s| &s.id)
                .collect();
            if !missing.is_empty() {
                eprintln!(
                    "Recent injection orbit has no usable millimetre calibration for {missing:?}"
                );
            }
        }
        let inventory = Inventory::new(config.sources.clone(), calibration, policy);
        let (captures, receiver) = mpsc::sync_channel::<Arc<MeasuredInput>>(1);
        thread::Builder::new()
            .name("recent-injections".into())
            .spawn(move || {
                for input in receiver {
                    if let Some((shot, early)) =
                        inventory.capture(&input, additional_reader.as_ref())
                    {
                        let saved = match &redis {
                            Some(redis) => recent::upsert_shot_redis(redis, &shot, &early),
                            None => recent::upsert_shot_with_early(&state, &shot, &early),
                        };
                        if let Err(error) = saved {
                            eprintln!("Recent injection {} could not be saved: {error:#}", shot.id);
                        }
                    }
                }
            })?;
        Ok(Self { captures })
    }

    pub(super) fn offer(&self, input: &Arc<MeasuredInput>) {
        if let Err(error) = self.captures.try_send(Arc::clone(input)) {
            eprintln!(
                "Recent injection {} could not be queued: {error}",
                input.acquisition_id
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::gate::ModeEvidence;

    fn fixture() -> (Inventory, SpillInput, InjectionModes) {
        let mut sources = Vec::new();
        let mut traces = Vec::new();
        let mut calibration = OrbitCalibration::default();
        let qualified = ModeEvidence {
            qualified: true,
            reason: "test".into(),
            samples: vec![],
        };
        let mut modes = InjectionModes {
            interval_start_ms: 0,
            interval_end_ms: 2_000,
            global: qualified.clone(),
            digitizers: BTreeMap::new(),
        };
        for (board, id) in [
            ("digit10", "HP101"),
            ("digit10", "VP102"),
            ("digit20", "HP219"),
            ("digit20", "VP219"),
            ("digit30", "HP301"),
            ("digit30", "VP302"),
        ] {
            let plane = &id[..1];
            let key = format!("{{BPM}}:{id}:POSITION_RAW_R");
            sources.push(Source {
                id: id.into(),
                plane: plane.into(),
                digitizer: board.into(),
                ring_order: 0.,
                host: "localhost".into(),
                port: 6379,
                db: 0,
                position_key: key.clone(),
                intensity_key: format!("{{BPM}}:{id}:INTENSITY_RAW_R"),
                beam_threshold: 200.,
            });
            traces.push(TraceInput {
                id: id.into(),
                plane: plane.into(),
                digitizer: board.into(),
                ring_order: 0.,
                source_key: key,
                source_stream_id: "1000-0".into(),
                intensity_stream_id: Some("1000-0".into()),
                beam_threshold: 200.,
                samples: vec![1.; 512],
                intensity: Some(vec![201.; 512]),
            });
            modes.digitizers.insert(board.into(), qualified.clone());
            calibration
                .linear
                .insert(id.into(), (board.into(), 0., 70.9));
        }
        let input = SpillInput {
            injection_modes: None,
            schema_version: 1,
            acquisition_id: "one".into(),
            source_time_ms: 1000,
            captured_at_ms: 2000,
            synthetic: false,
            traces,
            warnings: vec![],
        };
        (
            Inventory::new(sources, Some(calibration), ArchivePolicy::default()),
            input,
            modes,
        )
    }

    #[test]
    fn rejected_tune_keeps_beam_and_orbit_uses_exact_turn_mask() {
        let (inv, mut input, modes) = fixture();
        input.traces[0].samples[0] = 900.;
        input.traces[0].samples[1] = -0.25;
        input.traces[0].intensity.as_mut().unwrap()[2] = 200.;
        input.traces[0].samples[3] = f32::NAN;
        input.traces[0].samples[464] = 0.5;
        let shot = inv.beam_shot(&input, &modes).unwrap();
        assert!(shot.injection.is_none());
        assert_eq!(shot.bpms["H"], ["HP101", "HP219", "HP301"]);
        let row = &shot.positions["H"][0];
        assert_eq!(row.len(), 511);
        assert_eq!(row[0], -0.25 * 70.9);
        assert!(row[1].is_nan() && row[2].is_nan());
        assert_eq!(row[463], 0.5 * 70.9);
        // A missing calibration suppresses millimetres but does not erase the shot.
        let missing = Inventory::new(inv.sources, None, inv.policy);
        let shot = missing.beam_shot(&input, &modes).unwrap();
        assert!(shot.positions["H"].iter().all(Vec::is_empty));
        assert!(shot.calibration_sha256.is_none());
    }

    #[test]
    fn zeros_synthetic_wrong_source_and_unqualified_modes_cannot_advance_history() {
        let (inv, mut input, modes) = fixture();
        for channel in &mut input.traces {
            channel.intensity.as_mut().unwrap().fill(0.);
        }
        assert!(inv.beam_shot(&input, &modes).is_none());
        let (inv, mut input, mut modes) = fixture();
        input.synthetic = true;
        assert!(inv.beam_shot(&input, &modes).is_none());
        input.synthetic = false;
        input.traces[0].intensity_stream_id = Some("1000-1".into());
        assert!(inv.beam_shot(&input, &modes).is_none());
        input.traces[0].intensity_stream_id = Some("1000-0".into());
        modes.digitizers.get_mut("digit10").unwrap().qualified = false;
        assert!(inv.beam_shot(&input, &modes).is_none());
        modes.digitizers.get_mut("digit10").unwrap().qualified = true;
        modes.global.qualified = false;
        assert!(inv.beam_shot(&input, &modes).is_none());
    }

    #[test]
    fn calibration_uses_named_digitizer_coefficients_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fleet.json");
        fs::write(
            &path,
            r#"{"nodes":{"digit10":{"bpms":[
          {"name":"HP101","position_scaling":{"method":"linear","coeffs":[1,6,3]}},
          {"name":"VP102","position_scaling":{"method":"unknown","coeffs":[9]}}
        ]}}}"#,
        )
        .unwrap();
        let calibration = OrbitCalibration::load(&path).unwrap();
        assert_eq!(calibration.sha256.len(), 64);
        assert_eq!(calibration.position_mm("HP101", "digit10", 3.), Some(7.));
        assert_eq!(calibration.position_mm("HP101", "digit20", 3.), None);
        assert_eq!(calibration.position_mm("VP102", "digit10", 3.), None);
        assert_eq!(
            calibration.position_mm("HP101", "digit10", f32::INFINITY),
            None
        );
    }

    #[test]
    fn site_gate_can_require_more_houses_and_more_coincident_turns() {
        let (mut inv, mut input, modes) = fixture();
        inv.policy.gate.required_houses = 4;
        assert!(inv.beam_shot(&input, &modes).is_none());
        inv.policy.gate.required_houses = 3;
        input.traces[0].intensity.as_mut().unwrap()[10] = 0.;
        assert!(inv.beam_shot(&input, &modes).is_some());
        inv.policy.gate.required_turns = 512;
        assert!(inv.beam_shot(&input, &modes).is_none());
    }

    #[test]
    fn restored_acquisition_uses_its_recorded_proof_and_active_mode_interval() {
        use crate::archive::gate::{ModeSample, qualify_periodic_history, qualify_state_history};
        let (mut inv, mut input, mut modes) = fixture();
        let (start, end) = crate::archive::runtime::waveform_mode_interval(
            input.source_time_ms,
            input.source_time_ms,
            512,
            &inv.policy,
        );
        let samples = [start, end].map(|ms| ModeSample {
            id: format!("{ms}-0"),
            ms,
            value: Some(0),
        });
        modes.interval_start_ms = start;
        modes.interval_end_ms = end;
        modes.global = qualify_state_history(&samples, start, end);
        for board in modes.digitizers.values_mut() {
            *board = qualify_periodic_history(&samples, start, end, inv.policy.mode_max_gap_ms);
        }
        input.injection_modes = Some(modes);
        let input = MeasuredInput::new(input);
        let (shot, early) = inv.capture(&input, None).unwrap();
        // Even an invalid fit for both planes is still a confirmed beam injection.
        assert!(
            shot.injection
                .unwrap()
                .planes
                .values()
                .all(|p| p.delta_q.is_none())
        );
        assert!(early.values().flatten().all(|w| w.q.is_none()));
        inv.policy.mode_max_gap_ms = 300;
        assert!(inv.capture(&input, None).is_none());
    }
}
