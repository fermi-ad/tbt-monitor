//! Saved generations in the private TUNE Redis store. A capture becomes visible
//! only when its immutable result and waveform chunks are all present.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Cursor, Entry, GetError, HISTORY_DIR, MAX_RESULT_BYTES, Page, Policy, SavedResult,
    capture_page, digest, encode, payload_name, result_entry, retain_entries, valid_hash,
    validate_id, verify_result,
};
use crate::archive::runtime::ArchivePolicy;
use crate::tune::injection_output::MeasuredInput;
use crate::tune::recent_feed::OrbitCalibration;
use crate::tune::redis_state::{KEY_PREFIX, RedisState};
use crate::tune::runtime::Source;
use crate::tune::{InjectionModes, SpillInput, TraceInput, TuneResult};

const INDEX: &str = "saved:index";
const VERSION: u32 = 1;
const MAX_INDEX_BYTES: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONFIG_BYTES: usize = 1024 * 1024;
const MAX_TRACE_SAMPLES: usize = 1_000_000;
const MAX_RAW_BYTES: usize = 128_000_000 * 4;
const CHUNK_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHUNKS: usize = MAX_RAW_BYTES.div_ceil(CHUNK_BYTES);
const MAX_WAVEFORM_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const STAGING_SECONDS: usize = 900;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WaveformStatus {
    pub status: &'static str,
    pub position_channels: usize,
    pub paired_channels: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_channels: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibration_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optics_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug)]
pub struct RetainedWaveforms {
    pub input: SpillInput,
    pub status: WaveformStatus,
    pub calibration: Option<OrbitCalibration>,
    pub optics: Option<Vec<u8>>,
    pub sources: Vec<Source>,
    pub policy: Option<ArchivePolicy>,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WaveformRef {
    sha256: String,
    manifest_bytes: usize,
    chunks: usize,
    stored_bytes: u64,
    position_channels: usize,
    paired_channels: usize,
    expected_channels: Option<usize>,
    calibration_sha256: Option<String>,
    optics_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    result: Entry,
    waveforms: Option<WaveformRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waveform_error: Option<String>,
}

impl Record {
    fn status(&self) -> WaveformStatus {
        let Some(waveforms) = &self.waveforms else {
            return WaveformStatus {
                status: "recorded_only",
                position_channels: 0,
                paired_channels: 0,
                expected_channels: None,
                calibration_sha256: None,
                optics_sha256: None,
                reason: self.waveform_error.clone(),
            };
        };
        let paired = waveforms.paired_channels == waveforms.position_channels
            && waveforms
                .expected_channels
                .is_none_or(|count| count == waveforms.position_channels);
        WaveformStatus {
            status: if paired { "paired" } else { "partial" },
            position_channels: waveforms.position_channels,
            paired_channels: waveforms.paired_channels,
            expected_channels: waveforms.expected_channels,
            calibration_sha256: waveforms.calibration_sha256.clone(),
            optics_sha256: waveforms.optics_sha256.clone(),
            reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Index {
    version: u32,
    entries: Vec<Record>,
    latest: Option<Record>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            version: VERSION,
            entries: Vec::new(),
            latest: None,
        }
    }
}

impl Index {
    fn records(&self) -> impl Iterator<Item = &Record> {
        self.entries.iter().chain(self.latest.iter())
    }

    fn retained(&self, id: &str, generation: u64) -> Option<Record> {
        self.entries
            .iter()
            .find(|entry| {
                entry.result.metadata.id == id && entry.result.metadata.generation == generation
            })
            .cloned()
    }

    fn keys(&self) -> HashSet<String> {
        let mut keys = HashSet::new();
        for record in self.records() {
            keys.insert(result_key(&record.result));
            if let Some(raw) = &record.waveforms {
                if keys.insert(manifest_key(&raw.sha256)) {
                    keys.extend((0..raw.chunks).map(|n| chunk_key(&raw.sha256, n)));
                }
            }
        }
        keys
    }

    fn stored_waveform_bytes(&self) -> u64 {
        let mut seen = HashSet::new();
        self.records()
            .filter_map(|record| record.waveforms.as_ref())
            .filter(|raw| seen.insert(&raw.sha256))
            .map(|raw| raw.stored_bytes)
            .sum()
    }

    fn insert(&self, candidate: &Record, update_latest: bool) -> Result<Self> {
        let mut next = self.clone();
        let meta = &candidate.result.metadata;
        if let Some(index) = next
            .entries
            .iter()
            .position(|entry| entry.result.metadata.id == meta.id)
        {
            let prior = &next.entries[index];
            if meta.generation < prior.result.metadata.generation {
                return Ok(next);
            }
            next.entries[index] = merge(prior, candidate)?;
        } else {
            next.entries.push(candidate.clone());
        }
        next.entries = retain_entries(next.entries, Policy::default(), |record| &record.result);
        if update_latest {
            next.latest = match &next.latest {
                Some(previous) if previous.result.metadata.generation > meta.generation => {
                    next.latest
                }
                Some(previous) if previous.result.metadata.generation == meta.generation => {
                    Some(merge(previous, candidate)?)
                }
                _ => Some(candidate.clone()),
            };
        }
        Ok(next)
    }
}

fn merge(prior: &Record, candidate: &Record) -> Result<Record> {
    ensure!(
        prior.result.metadata.id == candidate.result.metadata.id
            && prior.result.metadata.source_time_ms == candidate.result.metadata.source_time_ms,
        "acquisition identity changed"
    );
    if prior.result.metadata.generation != candidate.result.metadata.generation {
        return Ok(candidate.clone());
    }
    ensure!(
        prior.result == candidate.result,
        "conflicting result for the same acquisition generation"
    );
    match (&prior.waveforms, &candidate.waveforms) {
        (Some(old), Some(new)) => {
            ensure!(
                old == new,
                "conflicting waveforms for the same acquisition generation"
            );
            Ok(prior.clone())
        }
        (None, Some(_)) => Ok(candidate.clone()),
        _ => Ok(prior.clone()),
    }
}

fn key(suffix: &str) -> String {
    format!("{KEY_PREFIX}{suffix}")
}

fn result_key(result: &Entry) -> String {
    key(&format!("saved:result:{}", result.file))
}

fn manifest_key(sha: &str) -> String {
    key(&format!("saved:waveform:{sha}:manifest"))
}

fn chunk_key(sha: &str, number: usize) -> String {
    key(&format!("saved:waveform:{sha}:{number}"))
}

fn read_index(connection: &mut redis::Connection) -> Result<Index> {
    let bytes: Option<Vec<u8>> = redis::cmd("GET").arg(key(INDEX)).query(connection)?;
    let Some(bytes) = bytes else {
        return Ok(Index::default());
    };
    ensure!(
        bytes.len() <= MAX_INDEX_BYTES,
        "saved Redis index exceeds byte limit"
    );
    let index: Index = serde_json::from_slice(&bytes).context("invalid saved Redis index")?;
    ensure!(index.version == VERSION, "unsupported saved Redis index");
    ensure!(
        index.entries.len() <= 128,
        "saved Redis index exceeds count limit"
    );
    let mut ids = HashSet::new();
    for entry in &index.entries {
        ensure!(
            ids.insert(&entry.result.metadata.id),
            "duplicate saved acquisition"
        );
    }
    for record in index.records() {
        let result = &record.result;
        validate_id(&result.metadata.id)?;
        ensure!(
            valid_hash(&result.sha256)
                && result.file == payload_name(&result.metadata, &result.sha256)
                && (1..=MAX_RESULT_BYTES as u64).contains(&result.bytes)
                && result.metadata.generation > 0
                && result.metadata.source_time_ms > 0,
            "invalid saved result reference"
        );
        if let Some(raw) = &record.waveforms {
            ensure!(
                valid_hash(&raw.sha256)
                    && (1..=MAX_MANIFEST_BYTES).contains(&raw.manifest_bytes)
                    && (1..=MAX_CHUNKS).contains(&raw.chunks)
                    && (raw.manifest_bytes as u64..=MAX_WAVEFORM_BYTES).contains(&raw.stored_bytes),
                "invalid saved waveform reference"
            );
            ensure!(
                (1..=512).contains(&raw.position_channels)
                    && raw.paired_channels <= raw.position_channels
                    && raw
                        .expected_channels
                        .is_none_or(|count| (1..=512).contains(&count))
                    && raw.calibration_sha256.as_deref().is_none_or(valid_hash)
                    && raw.optics_sha256.as_deref().is_none_or(valid_hash),
                "invalid saved waveform provenance"
            );
        }
    }
    ensure!(
        retain_entries(index.entries.iter().collect(), Policy::default(), |r| &r
            .result)
        .len()
            == index.entries.len()
            && index.stored_waveform_bytes() <= MAX_WAVEFORM_BYTES,
        "saved Redis index exceeds retention limits"
    );
    Ok(index)
}

pub fn list(
    state: &RedisState,
    cursor: Option<&Cursor>,
    limit: usize,
    before_ms: Option<u64>,
) -> Result<Page> {
    capture_page(
        || {
            Ok(read_index(&mut state.connect()?)?
                .entries
                .into_iter()
                .map(|record| record.result.metadata)
                .collect())
        },
        cursor,
        limit,
        before_ms,
    )
}

fn unavailable(error: impl std::fmt::Display) -> GetError {
    GetError::Unavailable(error.to_string())
}

fn get_record(
    connection: &mut redis::Connection,
    id: &str,
    generation: u64,
) -> Result<Record, GetError> {
    validate_id(id).map_err(|error| GetError::Invalid(error.to_string()))?;
    if generation == 0 {
        return Err(GetError::Invalid("generation must be positive".into()));
    }
    read_index(connection)
        .map_err(unavailable)?
        .retained(id, generation)
        .ok_or(GetError::Expired)
}

fn read_result(
    connection: &mut redis::Connection,
    record: &Record,
) -> Result<SavedResult, GetError> {
    let bytes: Option<Vec<u8>> = redis::cmd("GET")
        .arg(result_key(&record.result))
        .query(connection)
        .map_err(unavailable)?;
    let Some(bytes) = bytes else {
        get_record(
            connection,
            &record.result.metadata.id,
            record.result.metadata.generation,
        )?;
        return Err(unavailable("saved result payload missing"));
    };
    verify_result(&record.result, bytes)
}

pub fn get(state: &RedisState, id: &str, generation: u64) -> Result<SavedResult, GetError> {
    let mut connection = state.connect().map_err(unavailable)?;
    let record = get_record(&mut connection, id, generation)?;
    read_result(&mut connection, &record)
}

pub fn waveform_status(
    state: &RedisState,
    id: &str,
    generation: u64,
) -> Result<WaveformStatus, GetError> {
    let mut connection = state.connect().map_err(unavailable)?;
    Ok(get_record(&mut connection, id, generation)?.status())
}

pub fn waveforms(
    state: &RedisState,
    id: &str,
    generation: u64,
) -> Result<Option<SpillInput>, GetError> {
    Ok(load_waveforms(state, id, generation)?.map(|saved| saved.input))
}

pub fn load_waveforms(
    state: &RedisState,
    id: &str,
    generation: u64,
) -> Result<Option<RetainedWaveforms>, GetError> {
    let mut connection = state.connect().map_err(unavailable)?;
    let record = get_record(&mut connection, id, generation)?;
    match read_waveforms(&mut connection, &record) {
        Ok(value) => Ok(value),
        Err(error) => {
            get_record(&mut connection, id, generation)?;
            Err(unavailable(format!(
                "saved waveforms unavailable: {error:#}"
            )))
        }
    }
}

pub fn latest(state: &RedisState) -> Result<Option<(SpillInput, TuneResult)>> {
    // A new completion can rotate this reference between commands. Check for
    // that race once before reporting an actual storage error.
    let mut connection = state.connect()?;
    for _ in 0..2 {
        let index = read_index(&mut connection)?;
        let Some(record) = index.latest else {
            return Ok(None);
        };
        let loaded = (|| -> Result<Option<(SpillInput, TuneResult)>> {
            let Some(raw) = read_waveforms(&mut connection, &record)? else {
                return Ok(None);
            };
            let result = read_result(&mut connection, &record)?;
            let result: TuneResult = serde_json::from_str(&result.json)?;
            verify_identity(&raw.input, &result)?;
            Ok(Some((raw.input, result)))
        })();
        if loaded.is_ok() || read_index(&mut connection)?.latest.as_ref() == Some(&record) {
            return loaded;
        }
    }
    Err(anyhow!(
        "latest saved acquisition changed during both read attempts"
    ))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Snapshot {
    sha256: String,
    bytes: Vec<u8>,
}

impl Snapshot {
    fn read(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_CONFIG_BYTES,
            "invalid configuration snapshot length"
        );
        Ok(Self {
            sha256: digest(&bytes),
            bytes,
        })
    }

    fn verify(&self) -> Result<()> {
        ensure!(
            !self.bytes.is_empty()
                && self.bytes.len() <= MAX_CONFIG_BYTES
                && digest(&self.bytes) == self.sha256,
            "configuration snapshot checksum mismatch"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CaptureContext {
    sources: Vec<Source>,
    policy: Option<ArchivePolicy>,
    calibration: Option<Snapshot>,
    optics: Option<Snapshot>,
}

impl CaptureContext {
    fn load(sources: &[Source]) -> Self {
        let configured = |var, default: &str| {
            std::env::var_os(var).map_or_else(|| PathBuf::from(default), PathBuf::from)
        };
        let calibration = Snapshot::read(&configured(
            "TBT_ORBIT_CALIBRATION_FILE",
            "/app/config/testmode.json",
        ))
        .and_then(|saved| OrbitCalibration::from_bytes(&saved.bytes).map(|_| saved));
        let policy = ArchivePolicy::load(&configured(
            "TBT_RECENT_ARCHIVE_POLICY",
            "/app/config/archive-policy.json",
        ));
        // The physics result identifies the known table it actually evaluated.
        // A file that does not match that identity cannot prove the optics.
        let optics = Snapshot::read(&configured(
            "TBT_INJECTION_OPTICS_FILE",
            "/etc/tbt/injection-optics.csv",
        ))
        .ok();
        if let Err(error) = &calibration {
            eprintln!("TUNE saved calibration snapshot unavailable: {error:#}");
        }
        if let Err(error) = &policy {
            eprintln!("TUNE saved beam policy snapshot unavailable: {error:#}");
        }
        Self {
            sources: sources.to_vec(),
            policy: policy.ok(),
            calibration: calibration.ok(),
            optics,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Segment {
    samples: usize,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Trace {
    id: String,
    plane: String,
    digitizer: String,
    ring_order: f64,
    source_key: String,
    source_stream_id: String,
    intensity_stream_id: Option<String>,
    beam_threshold: f64,
    position: Segment,
    intensity: Option<Segment>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ChunkInfo {
    bytes: usize,
    compressed_bytes: usize,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    input_version: u32,
    acquisition_id: String,
    source_time_ms: u64,
    captured_at_ms: u64,
    synthetic: bool,
    injection_modes: Option<InjectionModes>,
    warnings: Vec<String>,
    traces: Vec<Trace>,
    chunks: Vec<ChunkInfo>,
    optics_sha256: Option<String>,
    context: CaptureContext,
}

#[derive(Default)]
struct Encoder {
    pending: Vec<u8>,
    chunks: Vec<Vec<u8>>,
    infos: Vec<ChunkInfo>,
    total: usize,
}

impl Encoder {
    fn append(&mut self, samples: &[f32]) -> Result<Segment> {
        ensure!(
            samples.len() <= MAX_TRACE_SAMPLES,
            "saved trace exceeds sample limit"
        );
        self.total += samples.len() * 4;
        ensure!(
            self.total <= MAX_RAW_BYTES,
            "saved shot exceeds sample budget"
        );
        let bytes: Vec<_> = samples
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            let count = remaining.len().min(CHUNK_BYTES - self.pending.len());
            let (chunk, rest) = remaining.split_at(count);
            self.pending.extend_from_slice(chunk);
            remaining = rest;
            if self.pending.len() == CHUNK_BYTES {
                self.flush()?;
            }
        }
        Ok(Segment {
            samples: samples.len(),
            sha256: digest(&bytes),
        })
    }

    fn flush(&mut self) -> Result<()> {
        if !self.pending.is_empty() {
            let compressed = zstd::bulk::compress(&self.pending, 1)?;
            self.infos.push(ChunkInfo {
                bytes: self.pending.len(),
                compressed_bytes: compressed.len(),
                sha256: digest(&self.pending),
            });
            self.chunks.push(compressed);
            self.pending.clear();
        }
        Ok(())
    }
}

struct Prepared {
    reference: WaveformRef,
    manifest: Vec<u8>,
    chunks: Vec<Vec<u8>>,
}

fn verify_identity(input: &SpillInput, result: &TuneResult) -> Result<()> {
    ensure!(
        input.schema_version == VERSION
            && input.acquisition_id == result.acquisition_id
            && input.source_time_ms == result.source_time_ms
            && input.synthetic == result.synthetic
            && input.traces.len() == result.sources.len()
            && (1..=512).contains(&input.traces.len()),
        "waveforms belong to a different acquisition"
    );
    let mut ids = HashSet::new();
    for (trace, source) in input.traces.iter().zip(&result.sources) {
        ensure!(
            ids.insert(&trace.id)
                && trace.id == source.id
                && trace.source_key == source.source_key
                && trace.source_stream_id == source.source_stream_id
                && trace.intensity_stream_id == source.intensity_stream_id
                && !trace.samples.is_empty()
                && trace.samples.len() == source.sample_count
                && trace.intensity.as_ref().map(Vec::len) == source.intensity_sample_count
                && trace.intensity.as_ref().is_none_or(
                    |_| trace.intensity_stream_id.as_deref() == Some(&trace.source_stream_id)
                )
                && matches!(trace.plane.as_str(), "H" | "V")
                && trace.ring_order.is_finite()
                && trace.beam_threshold.is_finite(),
            "waveforms do not match recorded provenance for {}",
            source.id
        );
    }
    Ok(())
}

fn prepare(
    input: &SpillInput,
    modes: Option<&InjectionModes>,
    result: &TuneResult,
    context: &CaptureContext,
) -> Result<Prepared> {
    verify_identity(input, result)?;
    let mut encoder = Encoder::default();
    let mut traces = Vec::with_capacity(input.traces.len());
    let mut paired_channels = 0;
    for trace in &input.traces {
        let position = encoder.append(&trace.samples)?;
        let intensity = trace
            .intensity
            .as_deref()
            .map(|values| encoder.append(values))
            .transpose()?;
        paired_channels += usize::from(
            intensity
                .as_ref()
                .is_some_and(|stored| stored.samples == position.samples),
        );
        traces.push(Trace {
            id: trace.id.clone(),
            plane: trace.plane.clone(),
            digitizer: trace.digitizer.clone(),
            ring_order: trace.ring_order,
            source_key: trace.source_key.clone(),
            source_stream_id: trace.source_stream_id.clone(),
            intensity_stream_id: trace.intensity_stream_id.clone(),
            beam_threshold: trace.beam_threshold,
            position,
            intensity,
        });
    }
    encoder.flush()?;
    let optics_sha256 = result
        .injection
        .as_ref()
        .and_then(|injection| injection.optics_table_sha256.clone());
    let mut context = context.clone();
    context.optics = context
        .optics
        .filter(|snapshot| optics_sha256.as_deref() == Some(&snapshot.sha256));
    let calibration_sha256 = context
        .calibration
        .as_ref()
        .map(|snapshot| snapshot.sha256.clone());
    let expected_channels = (!context.sources.is_empty()).then_some(context.sources.len());
    let manifest = serde_json::to_vec(&Manifest {
        version: VERSION,
        input_version: input.schema_version,
        acquisition_id: input.acquisition_id.clone(),
        source_time_ms: input.source_time_ms,
        captured_at_ms: input.captured_at_ms,
        synthetic: input.synthetic,
        injection_modes: modes.cloned(),
        warnings: input.warnings.clone(),
        traces,
        chunks: encoder.infos,
        optics_sha256: optics_sha256.clone(),
        context,
    })?;
    ensure!(
        manifest.len() <= MAX_MANIFEST_BYTES,
        "saved waveform manifest exceeds byte limit"
    );
    let reference = WaveformRef {
        sha256: digest(&manifest),
        manifest_bytes: manifest.len(),
        chunks: encoder.chunks.len(),
        stored_bytes: (manifest.len() + encoder.chunks.iter().map(Vec::len).sum::<usize>()) as u64,
        position_channels: input.traces.len(),
        paired_channels,
        expected_channels,
        calibration_sha256,
        optics_sha256,
    };
    Ok(Prepared {
        reference,
        manifest,
        chunks: encoder.chunks,
    })
}

struct Decoder<'a> {
    connection: &'a mut redis::Connection,
    sha: &'a str,
    infos: &'a [ChunkInfo],
    next: usize,
    current: Vec<u8>,
    at: usize,
}

impl Decoder<'_> {
    fn read_segment(&mut self, segment: &Segment) -> Result<Vec<f32>> {
        let mut samples = Vec::with_capacity(segment.samples);
        let mut hash = Sha256::new();
        while samples.len() < segment.samples {
            if self.at == self.current.len() {
                self.read_chunk()?;
            }
            let count = ((segment.samples - samples.len()) * 4).min(self.current.len() - self.at);
            let bytes = &self.current[self.at..self.at + count];
            hash.update(bytes);
            samples.extend(
                bytes
                    .chunks_exact(4)
                    .map(|sample| f32::from_le_bytes(sample.try_into().unwrap())),
            );
            self.at += count;
        }
        ensure!(
            format!("{:x}", hash.finalize()) == segment.sha256,
            "saved waveform segment checksum mismatch"
        );
        Ok(samples)
    }

    fn read_chunk(&mut self) -> Result<()> {
        let info = self
            .infos
            .get(self.next)
            .context("saved waveform is truncated")?;
        let stored: Option<Vec<u8>> = redis::cmd("GET")
            .arg(chunk_key(self.sha, self.next))
            .query(self.connection)?;
        let stored = stored.context("saved waveform chunk missing")?;
        ensure!(
            stored.len() == info.compressed_bytes,
            "saved waveform chunk length mismatch"
        );
        self.current = zstd::bulk::decompress(&stored, info.bytes)?;
        ensure!(
            self.current.len() == info.bytes && digest(&self.current) == info.sha256,
            "saved waveform chunk checksum mismatch"
        );
        self.at = 0;
        self.next += 1;
        Ok(())
    }
}

fn read_waveforms(
    connection: &mut redis::Connection,
    record: &Record,
) -> Result<Option<RetainedWaveforms>> {
    let Some(reference) = &record.waveforms else {
        return Ok(None);
    };
    let sha = &reference.sha256;
    let bytes: Option<Vec<u8>> = redis::cmd("GET").arg(manifest_key(sha)).query(connection)?;
    let bytes = bytes.context("saved waveform manifest missing")?;
    ensure!(
        bytes.len() == reference.manifest_bytes && digest(&bytes) == *sha,
        "saved waveform manifest checksum mismatch"
    );
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let meta = &record.result.metadata;
    ensure!(
        manifest.version == VERSION
            && manifest.input_version == VERSION
            && manifest.acquisition_id == meta.id
            && manifest.source_time_ms == meta.source_time_ms
            && manifest.synthetic == record.result.synthetic
            && manifest.traces.len() == reference.position_channels
            && (1..=512).contains(&manifest.traces.len())
            && manifest.chunks.len() == reference.chunks,
        "saved waveform manifest does not match capture"
    );
    let pairs = manifest
        .traces
        .iter()
        .filter(|trace| {
            trace
                .intensity
                .as_ref()
                .is_some_and(|segment| segment.samples == trace.position.samples)
        })
        .count();
    let expected_channels =
        (!manifest.context.sources.is_empty()).then_some(manifest.context.sources.len());
    let calibration_sha256 = manifest
        .context
        .calibration
        .as_ref()
        .map(|cal| cal.sha256.as_str());
    ensure!(
        pairs == reference.paired_channels
            && expected_channels == reference.expected_channels
            && calibration_sha256 == reference.calibration_sha256.as_deref(),
        "saved waveform manifest provenance mismatch"
    );
    let mut total_samples = 0;
    for trace in &manifest.traces {
        for segment in std::iter::once(&trace.position).chain(&trace.intensity) {
            ensure!(
                segment.samples <= MAX_TRACE_SAMPLES && valid_hash(&segment.sha256),
                "invalid saved waveform segment"
            );
            total_samples += segment.samples;
        }
    }
    let mut total_bytes = 0;
    let mut compressed_bytes = reference.manifest_bytes;
    for info in &manifest.chunks {
        ensure!(
            info.bytes > 0
                && info.bytes <= CHUNK_BYTES
                && info.bytes % 4 == 0
                && info.compressed_bytes <= zstd::zstd_safe::compress_bound(info.bytes)
                && valid_hash(&info.sha256),
            "invalid saved waveform chunk"
        );
        total_bytes += info.bytes;
        compressed_bytes += info.compressed_bytes;
    }
    ensure!(
        total_bytes == total_samples * 4
            && total_bytes <= MAX_RAW_BYTES
            && compressed_bytes as u64 == reference.stored_bytes,
        "saved waveform size does not match manifest"
    );
    let mut decoder = Decoder {
        connection,
        sha,
        infos: &manifest.chunks,
        next: 0,
        current: Vec::new(),
        at: 0,
    };
    let mut traces = Vec::with_capacity(manifest.traces.len());
    for trace in manifest.traces {
        traces.push(TraceInput {
            id: trace.id,
            plane: trace.plane,
            digitizer: trace.digitizer,
            ring_order: trace.ring_order,
            source_key: trace.source_key,
            source_stream_id: trace.source_stream_id,
            intensity_stream_id: trace.intensity_stream_id,
            beam_threshold: trace.beam_threshold,
            samples: decoder.read_segment(&trace.position)?,
            intensity: trace
                .intensity
                .as_ref()
                .map(|segment| decoder.read_segment(segment))
                .transpose()?,
        });
    }
    let context = manifest.context;
    let calibration = context
        .calibration
        .map(|cal| {
            cal.verify()?;
            ensure!(
                reference.calibration_sha256.as_deref() == Some(&cal.sha256),
                "saved calibration identity mismatch"
            );
            OrbitCalibration::from_bytes(&cal.bytes)
        })
        .transpose()?;
    ensure!(
        manifest.optics_sha256 == reference.optics_sha256,
        "saved optics identity mismatch"
    );
    let optics = context
        .optics
        .map(|optics| {
            optics.verify()?;
            ensure!(
                reference.optics_sha256.as_deref() == Some(&optics.sha256),
                "saved optics snapshot mismatch"
            );
            Ok(optics.bytes)
        })
        .transpose()?;
    if let Some(policy) = &context.policy {
        policy.validate()?;
    }
    Ok(Some(RetainedWaveforms {
        input: SpillInput {
            schema_version: manifest.input_version,
            acquisition_id: manifest.acquisition_id,
            source_time_ms: manifest.source_time_ms,
            captured_at_ms: manifest.captured_at_ms,
            synthetic: manifest.synthetic,
            injection_modes: manifest.injection_modes,
            traces,
            warnings: manifest.warnings,
        },
        status: record.status(),
        calibration,
        optics,
        sources: context.sources,
        policy: context.policy,
        sha256: sha.clone(),
    }))
}

fn stage(connection: &mut redis::Connection, key: &str, value: &[u8]) -> Result<()> {
    let written: Option<String> = redis::cmd("SET")
        .arg(key)
        .arg(value)
        .arg("NX")
        .arg("EX")
        .arg(STAGING_SECONDS)
        .query(connection)?;
    if written.is_none() {
        let length: usize = redis::cmd("STRLEN").arg(key).query(connection)?;
        ensure!(
            length == value.len(),
            "immutable saved Redis payload conflicts with existing data"
        );
    }
    Ok(())
}

fn save(
    state: &RedisState,
    json: &str,
    raw: Option<&Prepared>,
    waveform_error: Option<String>,
    update_latest: bool,
) -> Result<()> {
    let source = Record {
        result: result_entry(json)?,
        waveforms: raw.map(|item| item.reference.clone()),
        waveform_error,
    };
    let index_key = key(INDEX);
    for _ in 0..8 {
        let mut connection = state.connect()?;
        redis::cmd("WATCH").arg(&index_key).exec(&mut connection)?;
        let prior = read_index(&mut connection)?;
        let mut next = prior.insert(&source, update_latest)?;
        let over_budget = next.stored_waveform_bytes() > MAX_WAVEFORM_BYTES;
        if over_budget {
            let mut recorded_only = source.clone();
            recorded_only.waveforms = None;
            recorded_only.waveform_error = Some("saved waveform storage budget exhausted".into());
            next = prior.insert(&recorded_only, update_latest)?;
        }
        if next == prior {
            return Ok(());
        }
        let prior_keys = prior.keys();
        let next_keys = next.keys();
        let new_keys: HashSet<_> = next_keys.difference(&prior_keys).collect();
        let result = result_key(&source.result);
        if new_keys.contains(&result) {
            stage(&mut connection, &result, json.as_bytes())?;
        }
        if let Some(raw) = raw {
            let sha = &raw.reference.sha256;
            let manifest = manifest_key(sha);
            if new_keys.contains(&manifest) {
                stage(&mut connection, &manifest, &raw.manifest)?;
            }
            for (number, bytes) in raw.chunks.iter().enumerate() {
                let chunk = chunk_key(sha, number);
                if new_keys.contains(&chunk) {
                    stage(&mut connection, &chunk, bytes)?;
                }
            }
        }
        let additions: Vec<_> = new_keys.into_iter().map(String::as_str).collect();
        if !additions.is_empty() {
            redis::cmd("WATCH").arg(&additions).exec(&mut connection)?;
            let present: usize = redis::cmd("EXISTS")
                .arg(&additions)
                .query(&mut connection)?;
            if present != additions.len() {
                continue;
            }
        }
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() <= MAX_INDEX_BYTES,
            "saved Redis index exceeds byte limit"
        );
        let mut transaction = redis::pipe();
        transaction
            .atomic()
            .cmd("SET")
            .arg(&index_key)
            .arg(bytes)
            .ignore();
        for key in additions {
            transaction.cmd("PERSIST").arg(key).ignore();
        }
        let removed: Vec<_> = prior_keys
            .difference(&next_keys)
            .map(String::as_str)
            .collect();
        if !removed.is_empty() {
            transaction.cmd("UNLINK").arg(removed).ignore();
        }
        let committed: Option<()> = transaction.query(&mut connection)?;
        if committed.is_some() {
            if over_budget {
                eprintln!(
                    "TUNE capture {} saved without waveforms: storage budget exhausted",
                    source.result.metadata.id
                );
            }
            return Ok(());
        }
    }
    Err(anyhow!("saved TUNE index kept changing"))
}

/// Import only validated original results. The position archive does not retain
/// numeric intensity. Catalog membership alone cannot prove a replay input.
pub fn import_legacy(state: &RedisState, state_dir: &Path) -> Result<usize> {
    let entries = super::read_index(&state_dir.join(HISTORY_DIR))?.entries;
    for entry in &entries {
        let meta = &entry.metadata;
        let original = super::get(state_dir, &meta.id, meta.generation)?;
        save(state, &original.json, None, None, false).with_context(|| {
            format!("import capture {} generation {}", meta.id, meta.generation)
        })?;
    }
    Ok(entries.len())
}

struct Completed {
    input: Option<Arc<MeasuredInput>>,
    result: Arc<TuneResult>,
}

pub struct Writer {
    sender: mpsc::SyncSender<Completed>,
}

impl Writer {
    pub fn start(state: RedisState) -> Result<Self> {
        Self::start_with_sources(state, &[])
    }

    pub fn start_with_sources(state: RedisState, sources: &[Source]) -> Result<Self> {
        let context = CaptureContext::load(sources);
        let (sender, receiver) = mpsc::sync_channel::<Completed>(2);
        thread::Builder::new()
            .name("tune-history-redis".into())
            .spawn(move || {
                for completed in receiver {
                    let result = completed.result;
                    if let Err(error) =
                        crate::tune::recent::update_trajectory_redis(&state, &result)
                    {
                        eprintln!("Recent injection trajectory unavailable: {error:#}");
                    }
                    let json = match encode(&result) {
                        Ok(value) => value,
                        Err(error) => {
                            eprintln!(
                                "TUNE capture {} generation {} was not retained: {error:#}",
                                result.acquisition_id, result.generation
                            );
                            continue;
                        }
                    };
                    let mut waveform_error = completed
                        .input
                        .is_none()
                        .then(|| "recorded result has no exact waveform input".into());
                    let raw = completed.input.as_ref().and_then(|input| {
                        match prepare(input.spill(), input.modes(), &result, &context) {
                            Ok(saved) => Some(saved),
                            Err(error) => {
                                eprintln!(
                                    "TUNE capture {} waveforms could not be saved: {error:#}",
                                    result.acquisition_id
                                );
                                waveform_error = Some("waveform preparation failed".into());
                                None
                            }
                        }
                    });
                    for attempt in 0..3 {
                        match save(&state, &json, raw.as_ref(), waveform_error.clone(), true) {
                            Ok(()) => break,
                            Err(_) if attempt < 2 => thread::sleep(Duration::from_millis(250)),
                            Err(error) => eprintln!(
                                "TUNE capture {} generation {} was not retained: {error:#}",
                                result.acquisition_id, result.generation
                            ),
                        }
                    }
                }
            })?;
        Ok(Self { sender })
    }

    pub(in crate::tune) fn enqueue_shared(
        &self,
        input: Arc<MeasuredInput>,
        result: Arc<TuneResult>,
    ) -> Result<()> {
        self.enqueue(Completed {
            input: Some(input),
            result,
        })
    }

    pub(in crate::tune) fn enqueue_recorded(&self, result: Arc<TuneResult>) -> Result<()> {
        self.enqueue(Completed {
            input: None,
            result,
        })
    }

    fn enqueue(&self, completed: Completed) -> Result<()> {
        self.sender
            .try_send(completed)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => {
                    anyhow!("TUNE saved-capture queue is full; generation was not retained")
                }
                mpsc::TrySendError::Disconnected(_) => {
                    anyhow!("TUNE saved-capture worker stopped; generation was not retained")
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tune::{MeasurementSpec, PlaneResult, SourceProvenance};
    use std::collections::BTreeMap;

    fn result(input: &SpillInput, generation: u64, accepted: bool) -> TuneResult {
        TuneResult {
            schema_version: 1,
            algorithm: "test".into(),
            software_version: "test".into(),
            generation,
            acquisition_id: input.acquisition_id.clone(),
            source_time_ms: input.source_time_ms,
            processed_at_ms: input.source_time_ms + 1,
            configuration_revision: 1,
            result_kind: "live".into(),
            synthetic: input.synthetic,
            processing_ms: 0,
            superseded_acquisitions: 0,
            effective_spec: MeasurementSpec::default(),
            injection: None,
            sources: input.traces.iter().map(SourceProvenance::from).collect(),
            planes: BTreeMap::from([(
                "H".into(),
                PlaneResult {
                    state: if accepted { "valid" } else { "suppressed" }.into(),
                    q: accepted.then_some(0.65),
                    ..PlaneResult::default()
                },
            )]),
            warnings: Vec::new(),
        }
    }

    fn input(shot: u64, channels: usize, turns: usize) -> SpillInput {
        let source_time_ms = 1_800_000_000_000 + shot * 16_000;
        let stream_id = format!("{source_time_ms}-0");
        let mut rng = (shot as u32).wrapping_mul(0x9e37_79b9).wrapping_add(101);
        let mut waveform = || {
            (0..turns)
                .map(|_| {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    // High-entropy float32 values measure worst-case storage.
                    let bits = if rng & 0x7f80_0000 == 0x7f80_0000 {
                        rng ^ 0x0080_0000
                    } else {
                        rng
                    };
                    f32::from_bits(bits)
                })
                .collect::<Vec<_>>()
        };
        let traces = (0..channels)
            .map(|channel| {
                let plane = if channel % 2 == 0 { 'H' } else { 'V' };
                let id = format!("{plane}P{}", 100 + channel / 2);
                let intensity = waveform().iter().map(|value| value.abs()).collect();
                TraceInput {
                    id: id.clone(),
                    plane: plane.to_string(),
                    digitizer: format!("digit{}", 10 + channel / 4),
                    ring_order: channel as f64,
                    source_key: format!("{{BPM}}:{id}:POSITION_RAW_R"),
                    source_stream_id: stream_id.clone(),
                    intensity_stream_id: Some(stream_id.clone()),
                    beam_threshold: 200.0,
                    samples: waveform(),
                    intensity: Some(intensity),
                }
            })
            .collect();
        SpillInput {
            schema_version: 1,
            acquisition_id: format!("redis-fixture-{shot}"),
            source_time_ms,
            captured_at_ms: source_time_ms + 1,
            synthetic: false,
            traces,
            injection_modes: None,
            warnings: vec![],
        }
    }

    fn exact(expected: &SpillInput, restored: &SpillInput) {
        assert_eq!(expected.acquisition_id, restored.acquisition_id);
        assert_eq!(expected.source_time_ms, restored.source_time_ms);
        assert_eq!(expected.traces.len(), restored.traces.len());
        let compare = |a: &[f32], b: &[f32]| {
            assert_eq!(a.len(), b.len());
            assert!(a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()));
        };
        for (left, right) in expected.traces.iter().zip(&restored.traces) {
            assert_eq!(left.id, right.id);
            assert_eq!(left.source_stream_id, right.source_stream_id);
            assert_eq!(left.intensity_stream_id, right.intensity_stream_id);
            compare(&left.samples, &right.samples);
            match (&left.intensity, &right.intensity) {
                (Some(left), Some(right)) => compare(left, right),
                (None, None) => {}
                _ => panic!("missing intensity changed during replay"),
            }
        }
    }

    #[test]
    fn waveform_encoding_hashes_original_float32_bits() -> Result<()> {
        let mut input = input(1, 2, 4);
        input.traces[0].samples = vec![-0.0, f32::from_bits(0x7fc0_0001), f32::INFINITY, 0.3];
        let mut recorded = result(&input, 1, true);
        let first = prepare(&input, None, &recorded, &CaptureContext::default())?;
        let manifest: Manifest = serde_json::from_slice(&first.manifest)?;
        let bytes = zstd::bulk::decompress(&first.chunks[0], CHUNK_BYTES)?;
        assert_eq!(&bytes[..4], &(-0.0_f32).to_le_bytes());
        assert_eq!(&bytes[4..8], &0x7fc0_0001_u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &f32::INFINITY.to_le_bytes());
        assert_eq!(digest(&bytes[..16]), manifest.traces[0].position.sha256);
        recorded.generation = 2;
        recorded.configuration_revision = 2;
        recorded.effective_spec.quality.beam_threshold_override = Some(319.0);
        let refit = prepare(&input, None, &recorded, &CaptureContext::default())?;
        assert_eq!(first.reference, refit.reference);
        input.traces[0].intensity_stream_id = Some("wrong-pair".into());
        assert!(prepare(&input, None, &recorded, &CaptureContext::default()).is_err());
        Ok(())
    }

    #[test]
    fn current_completion_does_not_count_against_saved_retention() -> Result<()> {
        let mut index = Index::default();
        for generation in 1..=134 {
            // This completion was processed late, after the original shot
            // already fell outside retained history by acquisition time.
            let shot = if generation == 134 { 0 } else { generation };
            let input = input(shot, 1, 8);
            let result = result(&input, generation, generation <= 100 || shot == 0);
            let record = Record {
                result: result_entry(&encode(&result)?)?,
                waveforms: None,
                waveform_error: None,
            };
            index = index.insert(&record, true)?;
        }
        assert_eq!(index.entries.len(), 128);
        assert_eq!(
            index.entries.iter().filter(|r| r.result.accepted()).count(),
            96
        );
        assert!(index.retained("redis-fixture-4", 4).is_none());
        assert!(index.retained("redis-fixture-5", 5).is_some());
        assert!(index.retained("redis-fixture-101", 101).is_none());
        assert!(index.retained("redis-fixture-102", 102).is_some());
        assert!(index.retained("redis-fixture-0", 134).is_none());
        assert_eq!(index.latest.unwrap().result.metadata.generation, 134);
        Ok(())
    }

    fn isolated_state() -> Result<RedisState> {
        let state = RedisState::from_env()?
            .context("set TBT_TUNE_STATE_REDIS_URL to the isolated fixture server")?;
        Ok(state)
    }

    fn empty_state() -> Result<RedisState> {
        let state = isolated_state()?;
        ensure!(
            read_index(&mut state.connect()?)? == Index::default(),
            "fixture requires an empty saved Redis namespace"
        );
        Ok(state)
    }

    #[test]
    #[ignore = "requires a fresh, isolated loopback Redis instance"]
    fn saved_redis_roundtrip() -> Result<()> {
        let state = empty_state()?;
        let legacy = tempfile::tempdir()?;
        let mut store = super::super::Store::open(legacy.path(), Policy::default())?;
        let old_input = input(0, 2, 8);
        let old = encode(&result(&old_input, 1, false))? + "\n";
        store.insert(old.clone())?;
        assert_eq!(import_legacy(&state, legacy.path())?, 1);
        assert_eq!(get(&state, &old_input.acquisition_id, 1)?.json, old);
        assert_eq!(
            waveform_status(&state, &old_input.acquisition_id, 1)?.status,
            "recorded_only"
        );
        assert!(latest(&state)?.is_none());

        let mut input = input(1, 4, 250_000);
        input.traces[0].samples[..3].copy_from_slice(&[
            -0.0,
            f32::from_bits(0x7fc0_0011),
            f32::INFINITY,
        ]);
        input.traces[1].intensity = None;
        let mut recorded = result(&input, 2, true);
        let prepared = prepare(&input, None, &recorded, &CaptureContext::default())?;
        let first_json = encode(&recorded)?;
        assert!(prepared.chunks.len() > 1);
        save(&state, &first_json, Some(&prepared), None, true)?;
        assert_eq!(get(&state, &input.acquisition_id, 2)?.json, first_json);
        let stored = load_waveforms(&state, &input.acquisition_id, 2)?.unwrap();
        assert_eq!(
            (stored.status.status, stored.status.paired_channels),
            ("partial", 3)
        );
        exact(&input, &stored.input);

        recorded.generation = 3;
        recorded.effective_spec.quality.beam_threshold_override = Some(319.0);
        save(&state, &encode(&recorded)?, Some(&prepared), None, true)?;
        assert!(matches!(
            get(&state, &input.acquisition_id, 2),
            Err(GetError::Expired)
        ));
        let newest = latest(&state)?.unwrap();
        assert_eq!(newest.1.generation, 3);
        exact(&input, &newest.0);
        let mut connection = state.connect()?;
        assert_eq!(
            read_index(&mut connection)?.stored_waveform_bytes(),
            prepared.reference.stored_bytes
        );
        let ttl: i64 = redis::cmd("TTL")
            .arg(manifest_key(&stored.sha256))
            .query(&mut connection)?;
        assert_eq!(ttl, -1, "committed raw manifest must not expire");
        let original: usize = redis::cmd("EXISTS")
            .arg(result_key(&result_entry(&first_json)?))
            .query(&mut connection)?;
        assert_eq!(original, 0, "retired result payload must be removed");
        redis::cmd("SET")
            .arg(chunk_key(&stored.sha256, 0))
            .arg(b"corrupt".as_slice())
            .exec(&mut connection)?;
        assert!(matches!(
            load_waveforms(&state, &input.acquisition_id, 3),
            Err(GetError::Unavailable(_))
        ));
        assert!(get(&state, &input.acquisition_id, 3).is_ok());
        Ok(())
    }

    fn fixture_count() -> Result<usize> {
        let shots = std::env::var("TBT_TUNE_FIXTURE_SHOTS")
            .unwrap_or_else(|_| "24".into())
            .parse::<usize>()?;
        ensure!((1..=128).contains(&shots), "fixture count must be 1..128");
        Ok(shots)
    }

    fn verify_filled(state: &RedisState, shots: usize) -> Result<Index> {
        let index = read_index(&mut state.connect()?)?;
        assert_eq!(index.entries.len(), shots);
        assert_eq!(
            index.entries.iter().filter(|e| e.result.accepted()).count(),
            shots.min(96)
        );
        for shot in [1, shots as u64] {
            let expected = input(shot, 120, 30_000);
            let stored = load_waveforms(state, &expected.acquisition_id, shot)?
                .context("fixture missing raw waveforms")?;
            assert_eq!(stored.status.status, "paired");
            assert_eq!(stored.status.paired_channels, 120);
            exact(&expected, &stored.input);
        }
        Ok(index)
    }

    #[test]
    #[ignore = "capacity fixture requires a fresh isolated loopback Redis instance"]
    fn filled_saved_redis_store() -> Result<()> {
        let state = empty_state()?;
        let shots = fixture_count()?;
        let started = std::time::Instant::now();
        for shot in 1..=shots as u64 {
            let input = input(shot, 120, 30_000);
            let recorded = result(&input, shot, shot <= 96);
            let context = CaptureContext::default();
            let raw = prepare(&input, None, &recorded, &context)?;
            save(&state, &encode(&recorded)?, Some(&raw), None, true)?;
        }
        let elapsed_seconds = started.elapsed().as_secs_f64();
        let index = verify_filled(&state, shots)?;
        println!(
            "TUNE_REDIS_LOAD_JSON {}",
            serde_json::json!({
                "shots": shots,
                "uncompressed_bytes": shots * 120 * 30_000 * 4 * 2,
                "stored_waveform_bytes": index.stored_waveform_bytes(),
                "elapsed_seconds": elapsed_seconds,
            })
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the isolated Redis data written by filled_saved_redis_store"]
    fn verify_filled_saved_redis_store() -> Result<()> {
        let state = isolated_state()?;
        let shots = fixture_count()?;
        let index = verify_filled(&state, shots)?;
        println!(
            "TUNE_REDIS_VERIFY_JSON {}",
            serde_json::json!({
                "shots": shots,
                "stored_waveform_bytes": index.stored_waveform_bytes(),
            })
        );
        Ok(())
    }
}
