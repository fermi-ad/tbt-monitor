//! Derivation of saved archive references, position fits and isolated raw-prefix refits.

mod batch;
mod sync;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use super::seed::{self, ArchiveIntensity, VerifiedPrefixes};
use super::{PositionManifest, Receipt, archive_time, exact_pairs};
use crate::archive::gate::{BeamEvidence, EarlyIntensityEvidence, GATE_VERSION};
use crate::archive::storage::early_intensity_evidence;
use crate::tune::archived::{POSITION_EVIDENCE, PositionRecord, Record};
use crate::tune::injection;
use crate::tune::runtime::SourceConfig;
use crate::tune::{InjectionModes, SourceProvenance, SpillInput, TraceInput, recent};

pub use batch::{FitBatchOptions, ImportOptions, fit_batch, import};
pub use sync::{SyncOptions, run as sync};

const NUMERIC: &str = "retained_numeric_prefix";
const MASK: &str = "retained_threshold_mask";
const RECOVERED: &str = "recovered_exact_intensity";
const GATE: &str = "archive_gate";
const RECORDED: &str = "recorded";
const UNAVAILABLE: &str = "unavailable";
const PROFILE_VERSION: u32 = 1;

struct Inputs {
    manifest: Value,
    waveform: SpillInput,
    sources: Vec<SourceProvenance>,
    original_thresholds: BTreeMap<String, f64>,
    numeric_turns: BTreeMap<String, usize>,
    mask_turns: BTreeMap<String, usize>,
    raw_intensity_lengths: BTreeMap<String, usize>,
    mask: Option<EarlyIntensityEvidence>,
    mode_failure: Option<String>,
}

#[derive(Deserialize)]
struct NumericMember {
    source_id: String,
    intensity_stream_id: String,
    position_stream_id: String,
    payload_file: String,
    sample_count: usize,
    beam_threshold: f64,
}

impl Inputs {
    fn verified(path: &Path, receipt: &Receipt) -> Result<Self> {
        let prefixes = seed::verified_prefixes(
            path,
            receipt.target_ms,
            &receipt.sha256,
            &receipt.manifest_sha256,
            Some(receipt),
        )?;
        Self::new(prefixes, &receipt.event_id)
    }

    fn new(prefixes: VerifiedPrefixes, id: &str) -> Result<Self> {
        let VerifiedPrefixes {
            manifest,
            mut samples,
        } = prefixes;
        let position = PositionManifest::deserialize(&manifest)?;
        let has_numeric_schema = manifest["schema_version"] == 2;
        let mask = early_intensity_evidence(&manifest)?;
        let mode = if has_numeric_schema || mask.is_some() {
            // The archive verifier rechecks the modes using its recorded policy.
            let modes: InjectionModes = InjectionModes::deserialize(&position.mode_evidence)?;
            Ok(modes)
        } else {
            seed::checked_modes(&position)
        };
        let (injection_modes, mode_failure) = match mode {
            Ok(modes) => (Some(modes), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let mut waveform = SpillInput {
            schema_version: 1,
            acquisition_id: id.into(),
            source_time_ms: position.target_ms,
            captured_at_ms: position.target_ms,
            synthetic: false,
            injection_modes,
            warnings: Vec::new(),
            traces: Vec::new(),
        };
        let inventory: BTreeMap<_, _> = position
            .stream_inventory
            .into_iter()
            .map(|row| ((row.bpm_ip, row.stream_key), row.ring_order))
            .collect();
        let mut numeric_members = BTreeMap::new();
        if has_numeric_schema {
            for row in manifest["intensity_prefixes"]
                .as_array()
                .context("missing verified intensity prefix inventory")?
            {
                if matches!(row["status"].as_str(), Some("retained" | "short")) {
                    let member = NumericMember::deserialize(row)?;
                    ensure!(
                        numeric_members
                            .insert(member.source_id.clone(), member)
                            .is_none(),
                        "duplicate verified numeric intensity source"
                    );
                }
            }
        }
        let mut sources = Vec::new();
        let mut original_thresholds = BTreeMap::new();
        let mut numeric_turns = BTreeMap::new();
        let raw_intensity_lengths = manifest["source_provenance"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some((
                    row["source_id"].as_str()?.to_owned(),
                    usize::try_from(row["sample_count"].as_u64()?).ok()?,
                ))
            })
            .collect::<BTreeMap<_, _>>();
        for row in position.streams {
            let raw = samples
                .remove(row.payload_file.to_str().context("invalid position path")?)
                .context("missing verified position prefix")?;
            let ring_order = inventory
                .get(&(row.bpm_ip, row.stream_key.clone()))
                .and_then(|order| *order)
                .unwrap_or_default();
            let mut trace = TraceInput {
                id: row.source_id,
                plane: row.plane,
                digitizer: row.digitizer,
                ring_order,
                source_key: row.stream_key,
                source_stream_id: row.stream_id,
                intensity_stream_id: None,
                beam_threshold: 0.0,
                samples: decode_samples(&raw),
                intensity: None,
            };
            if let Some(member) = numeric_members.remove(&trace.id) {
                let bytes = samples
                    .remove(&member.payload_file)
                    .context("missing verified numeric intensity member")?;
                ensure!(
                    bytes.len() == member.sample_count * 4
                        && member.position_stream_id == trace.source_stream_id
                        && member.intensity_stream_id == trace.source_stream_id,
                    "verified numeric intensity disagrees with position identity"
                );
                numeric_turns.insert(trace.id.clone(), member.sample_count);
                original_thresholds.insert(trace.id.clone(), member.beam_threshold);
                trace.intensity_stream_id = Some(member.intensity_stream_id);
                trace.beam_threshold = member.beam_threshold;
                trace.intensity = Some(decode_samples(&bytes));
            }
            let mut source = SourceProvenance::from(&trace);
            source.sample_count = row.sample_count;
            if source.intensity_stream_id.is_some() {
                source.intensity_sample_count = raw_intensity_lengths.get(&trace.id).copied();
            }
            sources.push(source);
            waveform.traces.push(trace);
        }
        ensure!(
            numeric_members.is_empty(),
            "numeric member has no verified position"
        );
        Ok(Self {
            manifest,
            waveform,
            sources,
            original_thresholds,
            numeric_turns,
            mask_turns: BTreeMap::new(),
            raw_intensity_lengths,
            mask,
            mode_failure,
        })
    }

    fn refit_available(&self) -> bool {
        injection::has_refittable_numeric_prefix(&self.waveform)
    }

    fn gate(&self) -> Result<Option<BeamEvidence>> {
        let mut gate = self.manifest["beam_evidence"].clone();
        if gate["gate_version"] != GATE_VERSION {
            return Ok(None);
        }
        if let Some(fields) = gate.as_object_mut() {
            fields.entry("reason").or_insert_with(|| json!(""));
        }
        Ok(Some(BeamEvidence::deserialize(gate)?))
    }

    fn position_record(&self, receipt: &Receipt) -> Result<PositionRecord> {
        let gate = self.gate()?;
        let mut record = PositionRecord {
            kind: POSITION_EVIDENCE.into(),
            id: receipt.event_id.clone(),
            source_time_ms: receipt.target_ms,
            archive_sha256: receipt.sha256.clone(),
            manifest_sha256: receipt.manifest_sha256.clone(),
            archive_schema: self.manifest["schema_version"]
                .as_u64()
                .context("archive schema")?,
            algorithm: injection::EARLY_TUNE_ALGORITHM.into(),
            optics_sha256: injection::OPTICS_TABLE_SHA256.into(),
            gate_first_turn: gate
                .as_ref()
                .and_then(|gate| gate.window_start)
                .map(|turn| turn + 1),
            gate_last_turn: gate.as_ref().and_then(|gate| gate.window_end),
            h: None,
            v: None,
            unavailable_reason: None,
        };
        if self.waveform.injection_modes.is_none() {
            record.unavailable_reason = Some("archive_acquisition_mode_unavailable".into());
        } else if let Some(gate) = &gate {
            let [h, v] = injection::position_only_archive(&self.waveform, gate)?;
            record.h = Some(h);
            record.v = Some(v);
        } else {
            record.unavailable_reason = Some("archive_beam_gate_unavailable".into());
        }
        Ok(record)
    }

    fn set_paired_sources(&mut self, intensity: &ArchiveIntensity) {
        for (trace, source) in self.waveform.traces.iter_mut().zip(&mut self.sources) {
            if let Some(proof) = intensity.source(&trace.id, &trace.source_stream_id) {
                trace.beam_threshold = proof.threshold();
                trace.intensity_stream_id = Some(proof.intensity_stream_id().into());
                source.intensity_stream_id = trace.intensity_stream_id.clone();
                source.intensity_sample_count = self.raw_intensity_lengths.get(&trace.id).copied();
                self.mask_turns.insert(trace.id.clone(), proof.turn_count());
                self.original_thresholds
                    .insert(trace.id.clone(), proof.threshold());
            }
        }
    }

    fn profile(&self, evidence: &str) -> Value {
        json!({
            "version": PROFILE_VERSION,
            "kind": "archive_reference",
            "evidence": evidence,
            "archive_schema_version": self.manifest["schema_version"],
            "capture_status": self.manifest["capture_diagnostics"]["status"],
            "source_configuration_sha256": self.manifest["configuration"]["sources_sha256"],
            "archive_beam_gate": self.manifest["beam_evidence"]["gate_version"],
            "mode_failure": self.mode_failure,
            "optics_table_sha256": injection::OPTICS_TABLE_SHA256,
            "first_turn": injection::EARLY_TUNE_FIRST_TURN,
            "window_turns": injection::EARLY_TUNE_WINDOW_TURNS,
            "step_turns": injection::EARLY_TUNE_STEP_TURNS,
            "maximum_turn": injection::EARLY_TUNE_MAX_TURN,
            "numeric_turns_by_source": self.numeric_turns,
            "mask_turns_by_source": self.mask_turns,
            "original_thresholds": self.original_thresholds,
            "sources": self.sources,
        })
    }
}

fn decode_samples(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().expect("four bytes")))
        .collect()
}

fn reference(
    mut inputs: Inputs,
    receipt: &Receipt,
    recent_state: Option<&Path>,
    recover_from: Option<&SourceConfig>,
    profile_key: &str,
) -> Result<Record> {
    let recorded = recent_state
        .map(|state| recent::recorded_early(state, &receipt.event_id, &inputs.sources))
        .transpose()?
        .flatten();
    let mut recorded_profile = None;
    let mut recovery_profile = None;
    let mut unavailable_reason = None;
    let (evidence, mut trajectory) = if let Some(recorded) = recorded {
        recorded_profile = Some(json!({
            "id": recorded.id,
            "source_time_ms": recorded.source_time_ms,
            "matching_position_sources": recorded.matched_sources,
            "sha256": recorded.sha256,
        }));
        (RECORDED, recorded.trajectory)
    } else if inputs.waveform.injection_modes.is_none() {
        unavailable_reason = Some("archive_acquisition_mode_unavailable");
        (UNAVAILABLE, BTreeMap::new())
    } else if inputs.refit_available() {
        (
            NUMERIC,
            injection::early_trajectory_archive_numeric(&inputs.waveform),
        )
    } else {
        let gate = inputs.gate()?;
        let intensity = if let Some(pairs) = inputs.mask.take() {
            ArchiveIntensity::Paired(pairs)
        } else if let Some(config) = recover_from {
            let recovery = exact_pairs::recover(&inputs.manifest, config);
            recovery_profile = Some(json!({
                "verified_pairs": recovery.pairs,
                "captured_sources": recovery.captured,
                "gaps": recovery.gaps,
            }));
            let (intensity, retry) = ArchiveIntensity::recovered(recovery);
            ensure!(
                !retry,
                "temporary failure reading exact retained intensity entries"
            );
            intensity
        } else {
            ArchiveIntensity::Gate
        };
        inputs.set_paired_sources(&intensity);
        match (intensity, gate.as_ref()) {
            (ArchiveIntensity::Paired(pairs), _) => {
                let method = if recovery_profile.is_some() {
                    RECOVERED
                } else {
                    MASK
                };
                (
                    method,
                    injection::early_trajectory_archive_paired(&inputs.waveform, &pairs),
                )
            }
            (ArchiveIntensity::Partial(pairs), Some(gate)) => (
                RECOVERED,
                injection::extend_archive_trajectory(&inputs.waveform, gate, &pairs),
            ),
            (ArchiveIntensity::Partial(pairs), None) => (
                RECOVERED,
                injection::early_trajectory_archive_paired(&inputs.waveform, &pairs),
            ),
            (ArchiveIntensity::Gate, Some(gate)) => (
                GATE,
                injection::early_trajectory_archive(&inputs.waveform, gate),
            ),
            (ArchiveIntensity::Gate, None) => {
                unavailable_reason = Some("archive_beam_evidence_unavailable");
                (UNAVAILABLE, BTreeMap::new())
            }
        }
    };
    if !matches!(evidence, RECORDED | UNAVAILABLE) {
        injection::check_archive_optics().map_err(|reason| anyhow!(reason))?;
    }
    let mut profile = inputs.profile(evidence);
    profile["batch_profile"] = json!(profile_key);
    if let Some(recorded) = recorded_profile {
        profile["recorded"] = recorded;
    }
    if let Some(recovery) = recovery_profile {
        profile["exact_intensity_recovery"] = recovery;
    }
    if let Some(reason) = unavailable_reason {
        profile["unavailable_reason"] = json!(reason);
    }
    Ok(Record {
        id: receipt.event_id.clone(),
        source_time_ms: receipt.target_ms,
        archive_sha256: receipt.sha256.clone(),
        manifest_sha256: receipt.manifest_sha256.clone(),
        early_tune_algorithm: injection::EARLY_TUNE_ALGORITHM.into(),
        early_tune_evidence: evidence.into(),
        refit_available: inputs.refit_available(),
        profile,
        h: trajectory.remove("H").unwrap_or_default(),
        v: trajectory.remove("V").unwrap_or_default(),
    })
}

pub(super) fn refit_archive(path: &Path, record: &Record, threshold: f64) -> Result<Record> {
    ensure!(
        record.refit_available,
        "verified numeric intensity prefix is unavailable"
    );
    ensure!(
        threshold.is_finite() && threshold >= 0.0,
        "invalid intensity threshold"
    );
    ensure!(
        archive_time(&record.id)? == record.source_time_ms,
        "archive identity is invalid"
    );
    let prefixes = seed::verified_prefixes(
        path,
        record.source_time_ms,
        &record.archive_sha256,
        &record.manifest_sha256,
        None,
    )?;
    let mut inputs = Inputs::new(prefixes, &record.id)?;
    ensure!(
        inputs.refit_available(),
        "verified numeric intensity prefix is unavailable"
    );
    injection::check_archive_optics().map_err(|reason| anyhow!(reason))?;
    for trace in &mut inputs.waveform.traces {
        trace.beam_threshold = threshold;
    }
    let mut trajectory = injection::early_trajectory_archive_numeric(&inputs.waveform);
    let mut profile = inputs.profile(NUMERIC);
    profile["kind"] = json!("private_refit");
    profile["intensity_threshold"] = json!(threshold);
    Ok(Record {
        id: record.id.clone(),
        source_time_ms: record.source_time_ms,
        archive_sha256: record.archive_sha256.clone(),
        manifest_sha256: record.manifest_sha256.clone(),
        early_tune_algorithm: injection::EARLY_TUNE_ALGORITHM.into(),
        early_tune_evidence: NUMERIC.into(),
        refit_available: true,
        profile,
        h: trajectory.remove("H").context("missing horizontal refit")?,
        v: trajectory.remove("V").context("missing vertical refit")?,
    })
}
