//! Recover the original raw intensity partners of a verified position archive.
//! The seed reader verifies the receipt, payloads, beam gate and acquisition-time
//! mode histories first. The configured inventory supplies every network address
//! and Redis key. An archive row alone can never direct a read.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::archive::gate::{EARLY_INTENSITY_TURNS, EarlyIntensityEvidence, SourceIntensitySupport};
use crate::archive::runtime::{ArchivePolicy, MODE_KEY, digest_json};
use crate::tune::redis_io::{self, StreamEntry};
use crate::tune::runtime::{Source, SourceConfig, redis_url};

mod reader;

#[derive(Default)]
pub(super) struct Recovery {
    pub(super) evidence: Option<EarlyIntensityEvidence>,
    pub(super) complete: bool,
    pub(super) retry: bool,
    pub(super) pairs: usize,
    pub(super) captured: usize,
    pub(super) gaps: BTreeMap<&'static str, usize>,
}

impl fmt::Display for Recovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "recovered {}/{} archived intensity pairs",
            self.pairs, self.captured
        )?;
        for (reason, count) in &self.gaps {
            write!(f, ", {reason}={count}")?;
        }
        Ok(())
    }
}

/// One exact XRANGE per eligible source, one reply at a time. Keep at most one
/// connection per configured endpoint and stop contacting an unavailable board
/// for the remainder of this archive. An empty exact range is a completed read.
pub(super) fn recover(manifest: &Value, config: &SourceConfig) -> Recovery {
    let mut boards = reader::Boards::new();
    recover_with(manifest, config, |source, id| boards.exact(source, id))
}

type Checked<T> = Result<T, &'static str>;

#[derive(Debug, PartialEq)]
enum ReadError {
    Temporary(&'static str),
    InvalidEntry(&'static str),
}
type ReadResult<T> = Result<T, ReadError>;

fn recover_with(
    manifest: &Value,
    config: &SourceConfig,
    mut read: impl FnMut(&Source, &str) -> ReadResult<Option<StreamEntry>>,
) -> Recovery {
    let positions = manifest["streams"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut outcome = Recovery {
        captured: positions.len(),
        ..Recovery::default()
    };
    // Historical source_provenance records predate per-BPM thresholds. The
    // collector hashed the entire normalized SourceConfig, including defaults,
    // board endpoints, both keys, the global mode source and every threshold.
    let digest = digest_json(config).ok();
    let mode = &manifest["mode_evidence"];
    let prerequisite = if !(1..=120).contains(&positions.len()) {
        Some("invalid_capture_inventory")
    } else if digest.is_none()
        || manifest["configuration"]["sources_sha256"].as_str() != digest.as_deref()
    {
        Some("source_configuration_mismatch")
    } else if mode["qualified"] != true
        || mode["digitizer_stream_key"] != MODE_KEY
        || !config.test_mode.as_ref().is_some_and(|source| {
            mode["global_source"]["endpoint"] == redis_url(&source.host, source.port, source.db)
                && mode["global_source"]["stream_key"] == source.key
                && mode["global"]["qualified"] == true
        })
    {
        Some("original_mode_source_unverified")
    } else {
        None
    };
    if let Some(reason) = prerequisite {
        outcome.gaps.insert(reason, positions.len());
        return outcome;
    }

    let sources: BTreeMap<_, _> = config.sources.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut partners = BTreeMap::new();
    for partner in manifest["source_provenance"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(id) = partner["source_id"].as_str() {
            partners
                .entry(id)
                .and_modify(|prior| *prior = None)
                .or_insert(Some(partner));
        }
    }
    let mut masks = BTreeMap::new();
    for position in positions {
        let checked = (|| {
            let id = position["source_id"].as_str().ok_or("missing_source_id")?;
            let source = sources.get(id).copied().ok_or("unknown_source")?;
            let partner = partners
                .get(id)
                .ok_or("missing_source_provenance")?
                .ok_or("ambiguous_source_provenance")?;
            let candidate = Candidate::verify(manifest, source, position, partner)?;
            let entry = read(source, candidate.stream_id)
                .map_err(|failure| match failure {
                    ReadError::Temporary(reason) => {
                        outcome.retry = true;
                        reason
                    }
                    ReadError::InvalidEntry(reason) => reason,
                })?
                .ok_or("exact_id_absent")?;
            Ok((id, candidate.support(entry, source.beam_threshold)?))
        })();
        match checked {
            Ok((id, support)) => {
                // The archive verifier has already rejected duplicate captured BPMs.
                masks.insert(id.to_owned(), support);
            }
            Err(reason) => *outcome.gaps.entry(reason).or_default() += 1,
        }
    }
    outcome.pairs = masks.len();
    outcome.evidence = EarlyIntensityEvidence::from_sources(masks);
    outcome.complete = outcome.evidence.is_some() && outcome.pairs == outcome.captured;
    outcome
}

struct Candidate<'a> {
    stream_id: &'a str,
    checksum: &'a str,
    bytes: usize,
    gate_prefix: usize,
}

impl<'a> Candidate<'a> {
    fn verify(
        manifest: &Value,
        source: &Source,
        position: &'a Value,
        partner: &'a Value,
    ) -> Checked<Self> {
        if position["plane"] != source.plane
            || position["digitizer"] != source.digitizer
            || position["stream_key"] != source.position_key
            || position["source_endpoint"] != source.url()
            || partner["digitizer"] != source.digitizer
            || partner["stream_key"] != source.intensity_key
            || partner
                .get("source_endpoint")
                .is_some_and(|url| *url != source.url())
        {
            return Err("source_identity_mismatch");
        }
        if manifest["mode_evidence"]["digitizers"][&source.digitizer]["qualified"] != true {
            return Err("unqualified_board_mode");
        }
        if !source.beam_threshold.is_finite()
            || source.beam_threshold < 0.
            || manifest["beam_evidence"]["thresholds"]
                .get(&source.id)
                .is_some_and(|threshold| threshold.as_f64() != Some(source.beam_threshold))
        {
            return Err("original_threshold_mismatch");
        }
        let stream_id = position["stream_id"].as_str().ok_or("invalid_stream_id")?;
        if !redis_io::stream_id(stream_id).is_ok_and(|(ms, seq)| stream_id == format!("{ms}-{seq}"))
            || partner["position_stream_id"] != stream_id
            || partner["stream_id"] != stream_id
            || partner["paired_by_exact_id"] != true
            || partner["qualified_for_gate"] != true
        {
            return Err("unverified_exact_pair");
        }
        let samples = position["sample_count"]
            .as_u64()
            .ok_or("invalid_original_length")?;
        let gate_prefix = partner["qualified_prefix_samples"]
            .as_u64()
            .ok_or("invalid_original_length")?;
        let limits = ArchivePolicy::default();
        if !(512..=limits.max_samples_per_trace as u64).contains(&samples)
            || !(512..=samples.min(limits.gate.max_turns as u64)).contains(&gate_prefix)
            || partner["sample_count"].as_u64() != Some(samples)
            || position["payload_bytes"].as_u64() != Some(samples * 4)
            || partner["payload_bytes"] != position["payload_bytes"]
        {
            return Err("invalid_original_length");
        }
        let checksum = partner["checksum_sha256"]
            .as_str()
            .filter(|sha| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("missing_intensity_sha256")?;
        Ok(Self {
            stream_id,
            checksum,
            bytes: samples as usize * 4,
            gate_prefix: gate_prefix as usize,
        })
    }

    fn support(
        &self,
        (returned_id, fields): StreamEntry,
        threshold: f64,
    ) -> Checked<SourceIntensitySupport> {
        if returned_id != self.stream_id {
            return Err("redis_id_mismatch");
        }
        if fields.len() > 16 {
            return Err("invalid_redis_payload");
        }
        let raw = redis_io::payload(&fields).map_err(|_| "invalid_redis_payload")?;
        if raw.len() != self.bytes {
            return Err("length_mismatch");
        }
        if !self
            .checksum
            .eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(raw)))
        {
            return Err("sha256_mismatch");
        }
        let values = || {
            raw.chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        };
        if !values().take(self.gate_prefix).all(f32::is_finite) {
            return Err("inconsistent_original_prefix");
        }
        // Hash the entire original entry even if the display needs just a prefix.
        let early = values().take(EARLY_INTENSITY_TURNS).collect::<Vec<_>>();
        SourceIntensitySupport::from_raw(self.stream_id, &returned_id, threshold, &early)
            .ok_or("invalid_intensity_support")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "1700000000000-412";

    fn fixture() -> (SourceConfig, Value, Vec<u8>) {
        let mut values = vec![201_f32; 1_024];
        values[600] = 200.;
        values[800] = f32::NAN;
        let raw: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut sources = Vec::new();
        let mut streams = Vec::new();
        let mut partners = Vec::new();
        for (i, id) in ["HP101", "VP102", "HP103", "VP104"].iter().enumerate() {
            let plane = &id[..1];
            let position_key = format!("{{BPM}}:{id}:POSITION_RAW_R");
            let intensity_key = format!("{{BPM}}:{id}:INTENSITY_RAW_R");
            let source = json!({"id":id,"plane":plane,"ring_order":i,"digitizer":"digit10",
                "host":"board10","port":6380,"db":2,"position_key":position_key,
                "intensity_key":intensity_key,"beam_threshold":200.});
            sources.push(source);
            streams.push(json!({"source_id":id,"plane":plane,"digitizer":"digit10",
                "stream_key":position_key,"source_endpoint":"redis://board10:6380/2",
                "stream_id":ID,"payload_bytes":raw.len(),"sample_count":values.len()}));
            partners.push(json!({"source_id":id,"digitizer":"digit10","stream_key":intensity_key,
                "position_stream_id":ID,"stream_id":ID,"paired_by_exact_id":true,
                "payload_bytes":raw.len(),"sample_count":values.len(),"qualified_prefix_samples":512,
                "qualified_for_gate":true,"checksum_sha256":format!("{:x}", Sha256::digest(&raw))}));
        }
        let config: SourceConfig = serde_json::from_value(json!({"sources":sources,
            "test_mode":{"host":"global","key":"RUN_MODE"}}))
        .unwrap();
        let manifest = json!({"configuration":{"sources_sha256":digest_json(&config).unwrap()},
            "mode_evidence":{"qualified":true,"digitizer_stream_key":MODE_KEY,
                "global_source":{"endpoint":"redis://global:6379/0","stream_key":"RUN_MODE"},
                "global":{"qualified":true},"digitizers":{"digit10":{"qualified":true}}},
            "beam_evidence":{"thresholds":{"HP101":200.}},
            "streams":streams,"source_provenance":partners});
        (config, manifest, raw)
    }

    fn entry(raw: &[u8]) -> Option<StreamEntry> {
        Some((ID.into(), vec![(b"_".to_vec(), raw.to_owned())]))
    }

    #[test]
    fn complete_recovery_recomputes_later_turns_from_digest_verified_originals() {
        let (config, manifest, raw) = fixture();
        let mut calls = 0;
        let recovery = recover_with(&manifest, &config, |source, id| {
            assert_eq!(source.url(), "redis://board10:6380/2");
            assert_eq!(
                source.intensity_key,
                format!("{{BPM}}:{}:INTENSITY_RAW_R", source.id)
            );
            assert_eq!(id, ID);
            calls += 1;
            Ok(entry(&raw))
        });
        assert_eq!(calls, 4);
        assert!(recovery.complete);
        assert!(!recovery.retry);
        assert!(recovery.gaps.is_empty());
        let evidence = recovery.evidence.unwrap();
        let proof = evidence.source("HP101", ID, 200.).unwrap();
        assert_eq!(proof.turn_count(), 1000);
        assert_eq!(proof.turn_supported(600), Some(false)); // exactly at threshold
        assert_eq!(proof.turn_supported(800), None);
        assert_eq!(proof.window_supported(865, 128), Some(true));
        assert!(evidence.source("HP101", ID, 199.).is_none());
    }

    #[test]
    fn partial_recovery_reports_absent_ids_length_and_full_payload_sha_mismatches() {
        let (config, manifest, raw) = fixture();
        let mut changed_tail = raw.clone();
        *changed_tail.last_mut().unwrap() ^= 1; // Outside the 1,000 retained turns.
        let recovery = recover_with(&manifest, &config, |source, _| {
            Ok(match source.id.as_str() {
                "HP101" => entry(&raw),
                "VP102" => None,
                "HP103" => entry(&changed_tail),
                _ => entry(&raw[..raw.len() - 4]),
            })
        });
        assert_eq!(recovery.pairs, 1);
        assert_eq!(recovery.captured, 4);
        assert_eq!(
            recovery.gaps,
            BTreeMap::from([
                ("exact_id_absent", 1),
                ("length_mismatch", 1),
                ("sha256_mismatch", 1)
            ])
        );
        assert!(!recovery.complete);
        assert!(!recovery.retry);
        let proof = recovery.evidence.unwrap();
        assert!(proof.source("HP101", ID, 200.).is_some());
        assert!(proof.source("HP103", ID, 200.).is_none());
    }

    #[test]
    fn original_thresholds_and_mode_source_must_match_before_any_read() {
        let (mut config, mut manifest, _) = fixture();
        config.sources[3].beam_threshold = 199.;
        let never = |_: &Source, _: &str| panic!("unexpected Redis access");
        let recovery = recover_with(&manifest, &config, never);
        assert_eq!(recovery.gaps["source_configuration_mismatch"], 4);
        assert!(recovery.evidence.is_none());
        config.sources[3].beam_threshold = 200.;
        manifest["mode_evidence"]["global_source"]["endpoint"] = json!("redis://other:6379/0");
        assert_eq!(
            recover_with(&manifest, &config, never).gaps["original_mode_source_unverified"],
            4
        );
        manifest["mode_evidence"]["global_source"]["endpoint"] = json!("redis://global:6379/0");
        manifest["mode_evidence"]["digitizers"]["digit10"]["qualified"] = json!(false);
        assert_eq!(
            recover_with(&manifest, &config, never).gaps["unqualified_board_mode"],
            4
        );
    }

    #[test]
    fn archive_cannot_choose_endpoints_keys_ids_or_an_ambiguous_pair() {
        let (config, mut manifest, _) = fixture();
        manifest["streams"][0]["source_endpoint"] = json!("redis://elsewhere:6379/0");
        manifest["source_provenance"][1]["stream_key"] = json!("some:other:key");
        manifest["source_provenance"][2]["stream_id"] = json!("1700000000000-413");
        let dup = manifest["source_provenance"][3].clone();
        manifest["source_provenance"]
            .as_array_mut()
            .unwrap()
            .push(dup);
        let recovery = recover_with(&manifest, &config, |_, _| panic!("unexpected Redis access"));
        assert_eq!(
            recovery.gaps,
            BTreeMap::from([
                ("source_identity_mismatch", 2),
                ("unverified_exact_pair", 1),
                ("ambiguous_source_provenance", 1)
            ])
        );
        assert!(recovery.evidence.is_none());
        assert!(!recovery.retry);
    }

    #[test]
    fn transport_failures_remain_retryable_and_missing_or_wrong_ids_never_supply_support() {
        let (config, mut manifest, raw) = fixture();
        manifest["source_provenance"].as_array_mut().unwrap().pop();
        let recovery = recover_with(&manifest, &config, |source, _| match source.id.as_str() {
            "HP101" => Err(ReadError::Temporary("redis_unavailable")),
            "VP102" => Ok(Some((
                "1700000000000-411".into(),
                vec![(b"_".to_vec(), raw.clone())],
            ))),
            _ => Ok(None),
        });
        assert!(recovery.retry);
        assert!(!recovery.complete);
        assert!(recovery.evidence.is_none());
        assert_eq!(
            recovery.gaps,
            BTreeMap::from([
                ("redis_unavailable", 1),
                ("redis_id_mismatch", 1),
                ("exact_id_absent", 1),
                ("missing_source_provenance", 1)
            ])
        );
    }

    #[test]
    fn healthy_sources_return_their_verified_masks_during_a_partial_outage() {
        let (config, manifest, raw) = fixture();
        let recovery = recover_with(&manifest, &config, |source, _| match source.id.as_str() {
            "VP102" => Err(ReadError::Temporary("redis_read_failed")),
            "VP104" => Err(ReadError::InvalidEntry("wrong_stream_type")),
            _ => Ok(entry(&raw)),
        });
        assert!(recovery.retry);
        assert!(!recovery.complete);
        assert_eq!(recovery.pairs, 2);
        assert_eq!(
            recovery.gaps,
            BTreeMap::from([("redis_read_failed", 1), ("wrong_stream_type", 1)])
        );
        let evidence = recovery.evidence.unwrap();
        for id in ["HP101", "HP103"] {
            assert_eq!(
                evidence
                    .source(id, ID, 200.)
                    .unwrap()
                    .window_supported(865, 128),
                Some(true)
            );
        }
        assert!(evidence.source("VP102", ID, 200.).is_none());
    }
}
