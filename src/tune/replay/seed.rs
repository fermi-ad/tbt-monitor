//! Reconcile the public injection window with immutable, beam-qualified archives.
//! Private replays never pass through this writer.
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    ArchiveRecord, Catalog, DEADLINE, MAX_RECEIPT_BYTES, PositionManifest, Receipt, ReplayOptions,
    ReplayQueue, archive_time, read_json, retrieve_archive,
};
use crate::archive::gate::{
    BeamEvidence, EarlyIntensityEvidence, SourceIntensitySupport, qualify_periodic_history,
    qualify_state_history,
};
use crate::archive::runtime::{ArchivePolicy, waveform_mode_interval};
use crate::archive::storage::{early_intensity_evidence, verify_archive_prefixes};
use crate::tune::history::{self, GetError};
use crate::tune::recent::{self, BeamShot, MAX_ORBIT_TURN};
use crate::tune::recent_feed::{OrbitCalibration, bpm_layout};
use crate::tune::redis_state::{KEY_PREFIX, RedisState};
use crate::tune::runtime::{SourceConfig, atomic_json};
use crate::tune::{
    InjectionModes, SourceProvenance, SpillInput, TraceInput, TuneResult, injection,
};

use crate::tune::recent::CAPACITY;

#[derive(Args, Clone)]
pub struct SeedOptions {
    #[arg(long, default_value = "/state")]
    state_dir: PathBuf,
    /// Original persistent TUNE result history (read-only). Defaults to --state-dir.
    #[arg(long)]
    saved_state_dir: Option<PathBuf>,
    #[arg(long, default_value = "/app/config/tune_sources.json")]
    sources: PathBuf,
    #[arg(long, default_value = "/app/config/testmode.json")]
    orbit_calibration: PathBuf,
    /// In local mode, provide verified original archives with adjacent .receipt.json files.
    #[arg(long, conflicts_with = "archive_state_dir")]
    archive_file: Vec<PathBuf>,
    #[arg(long, requires_all = ["archive_ssh_host", "archive_identity_file", "archive_known_hosts"])]
    archive_state_dir: Option<PathBuf>,
    #[arg(long, requires = "archive_state_dir")]
    archive_ssh_host: Option<String>,
    #[arg(long, requires = "archive_state_dir")]
    archive_identity_file: Option<PathBuf>,
    #[arg(long, requires = "archive_state_dir")]
    archive_known_hosts: Option<PathBuf>,
    #[arg(long, default_value = "/tmp")]
    work_dir: PathBuf,
    /// For legacy archives, recover exact original raw-intensity partners still retained by Redis.
    #[arg(long)]
    recover_exact_intensity: bool,
    /// Retained archive horizon. 200 is the client maximum.
    #[arg(long, default_value_t = 200, value_parser=clap::value_parser!(u16).range(1..=200))]
    limit: u16,
    /// Zero runs once. A positive interval reconciles current archive receipts and saved generations.
    #[arg(long, default_value_t = 0)]
    poll_seconds: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Checkpoint {
    // One entry per verified, processed archive in the current bounded horizon.
    // Unlike a single timestamp this also records late offloads and failed reads independently.
    archives: BTreeMap<String, String>,
    #[serde(default)]
    profile: String,
}

struct Item {
    record: ArchiveRecord,
    receipt: Receipt,
    path: Option<PathBuf>,
}

fn remote_items(options: &ReplayOptions, limit: usize) -> Result<Vec<Item>> {
    let catalog = Catalog::open_readonly(&options.catalog_dir)?;
    let mut through = i64::MAX as u64;
    let mut items = Vec::new();
    while items.len() < limit {
        let size = (limit - items.len()).min(50);
        let page = catalog.list_verified(0, through, size)?;
        let Some(oldest) = page.last() else { break };
        let next = oldest.target_ms.checked_sub(1);
        let count = page.len();
        for record in page {
            let (record, text) = catalog
                .verified_archive(&record.event_id)?
                .context("listed archive lost its verified receipt")?;
            ensure!(text.len() <= MAX_RECEIPT_BYTES, "archive receipt too large");
            let receipt: Receipt = serde_json::from_str(&text)?;
            receipt.validate(&record)?;
            ensure!(
                archive_time(&record.event_id)? == record.target_ms,
                "bad archive identity"
            );
            items.push(Item {
                record,
                receipt,
                path: None,
            });
        }
        if count < size {
            break;
        }
        let Some(next) = next else { break };
        through = next;
    }
    Ok(items)
}

fn local_items(paths: &[PathBuf], limit: usize) -> Result<Vec<Item>> {
    ensure!(
        paths.len() <= CAPACITY,
        "at most 200 local archives per pass"
    );
    let mut items = Vec::new();
    for path in paths {
        let receipt_path = path.with_extension("zst.receipt.json");
        let file = File::open(&receipt_path)
            .with_context(|| format!("open {}", receipt_path.display()))?;
        let receipt: Receipt = read_json(file, MAX_RECEIPT_BYTES, "archive receipt")?;
        let target_ms = archive_time(&receipt.event_id)?;
        ensure!(
            target_ms == receipt.target_ms
                && path.file_name().and_then(|s| s.to_str())
                    == Some(&format!("{}.tar.zst", receipt.event_id)),
            "archive filename or time disagrees with receipt"
        );
        let record = ArchiveRecord {
            event_id: receipt.event_id.clone(),
            target_ms,
            relative_path: receipt.relative_path.clone(),
            bytes: receipt.bytes,
            sha256: receipt.sha256.clone(),
            capture_status: receipt.capture_status.clone(),
            transfer_state: "verified".into(),
            remote_path: Some(receipt.remote_path.clone()),
        };
        receipt.validate(&record)?;
        items.push(Item {
            record,
            receipt,
            path: Some(path.clone()),
        });
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.record.target_ms));
    ensure!(
        items
            .windows(2)
            .all(|p| p[0].record.target_ms != p[1].record.target_ms),
        "duplicate local archive time"
    );
    items.truncate(limit);
    Ok(items)
}

/// Reverify the original collector's mode histories. A missing legacy proof
/// cannot establish an injection for this display.
fn checked_modes(manifest: &PositionManifest) -> Result<InjectionModes> {
    ensure!(
        manifest.mode_evidence["qualified"] == true,
        "archive mode is unqualified"
    );
    let modes: InjectionModes = serde_json::from_value(manifest.mode_evidence.clone())?;
    let (start, end) = (modes.interval_start_ms, modes.interval_end_ms);
    let mut low = u64::MAX;
    let mut high = 0;
    let mut count = 0;
    for row in &manifest.streams {
        let time: u64 = row
            .stream_id
            .split_once('-')
            .context("invalid stream id")?
            .0
            .parse()?;
        low = low.min(time);
        high = high.max(time);
        count = count.max(row.sample_count);
    }
    let policy = ArchivePolicy::default();
    let required = waveform_mode_interval(low, high, count, &policy);
    ensure!(
        start <= required.0
            && end >= required.1
            && modes.global.qualified
            && qualify_state_history(&modes.global.samples, start, end).qualified,
        "missing global zero-mode evidence"
    );
    for row in &manifest.streams {
        let board = modes
            .digitizers
            .get(&row.digitizer)
            .context("missing board mode")?;
        ensure!(
            board.qualified
                && qualify_periodic_history(&board.samples, start, end, policy.mode_max_gap_ms)
                    .qualified,
            "unqualified acquisition mode on {}",
            row.digitizer
        );
    }
    Ok(modes)
}

enum ArchiveIntensity {
    Gate,
    Paired(EarlyIntensityEvidence),
    Partial(EarlyIntensityEvidence),
}

impl ArchiveIntensity {
    fn recovered(recovery: super::exact_pairs::Recovery) -> (Self, bool) {
        // Persist independently verified sources even if another board needs
        // a retry. A later scan may run after those Redis entries expire.
        let method = match (recovery.evidence, recovery.complete) {
            (Some(pairs), true) => Self::Paired(pairs),
            (Some(pairs), false) => Self::Partial(pairs),
            (None, _) => Self::Gate,
        };
        (method, recovery.retry)
    }

    fn source(&self, id: &str, entry: &str) -> Option<&SourceIntensitySupport> {
        match self {
            Self::Paired(p) | Self::Partial(p) => p.recorded_source(id, entry),
            Self::Gate => None,
        }
    }
}

struct SeededShot {
    shot: BeamShot,
    early: injection::EarlyTuneTrajectory,
    retry_exact_reads: bool,
}

impl SeededShot {
    fn publish(&self, state: &Path, redis: Option<&RedisState>) -> Result<()> {
        match redis {
            Some(redis) => recent::upsert_shot_redis(redis, &self.shot, &self.early)?,
            None => recent::upsert_shot_with_early(state, &self.shot, &self.early)?,
        }
        // Only a completed scan may advance the durable archive checkpoint.
        ensure!(
            !self.retry_exact_reads,
            "exact intensity retrieval had a transient failure"
        );
        Ok(())
    }
}

fn build_shot(
    path: &Path,
    item: &Item,
    inventory: &SourceConfig,
    calibration: &OrbitCalibration,
    recover_exact_intensity: bool,
) -> Result<SeededShot> {
    let (mut proof, mut prefixes) = verify_archive_prefixes(path, MAX_ORBIT_TURN)?;
    ensure!(
        proof["bytes"] == item.receipt.bytes
            && proof["sha256"] == item.receipt.sha256
            && proof["manifest_sha256"] == item.receipt.manifest_sha256
            && proof["target_ms"] == item.record.target_ms
            && proof["capture_status"] == item.record.capture_status,
        "archive bytes disagree with verified receipt"
    );
    let manifest_value = proof["manifest"].take();
    let manifest = PositionManifest::deserialize(&manifest_value)?;
    let paired = early_intensity_evidence(&manifest_value)?;
    let mode_evidence = if paired.is_some() {
        // The verifier rechecked the full waveform with its recorded mode policy.
        InjectionModes::deserialize(&manifest.mode_evidence)?
    } else {
        checked_modes(&manifest)?
    };
    let mut evidence = manifest.beam_evidence;
    if let Some(obj) = evidence.as_object_mut() {
        obj.entry("reason")
            .or_insert_with(|| Value::String(String::new()));
    }
    let beam: BeamEvidence = serde_json::from_value(evidence)?;
    ensure!(
        beam.passed && beam.gate_version == "raw-intensity-fixed-pairs-v1",
        "unsupported archive beam gate"
    );
    let lo = beam.window_start.context("missing beam window start")?;
    let hi = beam.window_end.context("missing beam window end")?;
    let (intensity, retry) = match paired {
        Some(pairs) => (ArchiveIntensity::Paired(pairs), false),
        None if recover_exact_intensity => {
            let recovery = super::exact_pairs::recover(&manifest_value, inventory);
            eprintln!("recent archive {}: {recovery}", item.record.event_id);
            ArchiveIntensity::recovered(recovery)
        }
        None => (ArchiveIntensity::Gate, false),
    };
    let by_id: HashMap<_, _> = inventory
        .sources
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();
    let bpms = bpm_layout(&inventory.sources);
    let mut input = SpillInput {
        schema_version: 1,
        acquisition_id: item.record.event_id.clone(),
        source_time_ms: item.record.target_ms,
        captured_at_ms: item.record.target_ms,
        synthetic: false,
        injection_modes: Some(mode_evidence),
        warnings: vec![],
        traces: vec![],
    };
    let mut position_by_id = HashMap::new();
    let mut provenance = Vec::new();
    for row in manifest.streams {
        let source = by_id
            .get(row.source_id.as_str())
            .context("archive has BPM outside configured inventory")?;
        ensure!(
            row.plane == source.plane
                && row.digitizer == source.digitizer
                && row.stream_key == source.position_key
                && row.source_endpoint.as_deref() == Some(&source.url()),
            "archive source identity disagrees with inventory for {}",
            row.source_id
        );
        let name = row
            .payload_file
            .to_str()
            .context("non-UTF-8 archive path")?;
        let bytes = prefixes.remove(name).context("missing verified prefix")?;
        let raw: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let support = intensity.source(&row.source_id, &row.stream_id);
        let orbit_turns = match intensity {
            ArchiveIntensity::Paired(_) => support.map_or(0, |s| s.turn_count()),
            _ => hi,
        };
        let mm = raw
            .iter()
            .copied()
            .take(orbit_turns)
            .enumerate()
            .skip(1)
            .map(|(turn, sample)| {
                let supported = if matches!(intensity, ArchiveIntensity::Paired(_)) {
                    support.is_some_and(|s| s.turn_supported(turn) == Some(true))
                } else {
                    turn >= lo
                };
                if supported {
                    calibration
                        .position_mm(&row.source_id, &row.digitizer, sample)
                        .unwrap_or(f32::NAN)
                } else {
                    f32::NAN
                }
            })
            .collect();
        position_by_id.insert(row.source_id.clone(), mm);
        let trace = TraceInput {
            id: row.source_id,
            plane: row.plane,
            digitizer: row.digitizer,
            ring_order: source.ring_order,
            source_key: row.stream_key,
            source_stream_id: row.stream_id,
            intensity_stream_id: support.map(|s| s.intensity_stream_id().to_owned()),
            beam_threshold: support.map_or(source.beam_threshold, |s| s.threshold()),
            samples: raw,
            intensity: None,
        };
        let mut identity = SourceProvenance::from(&trace);
        identity.sample_count = row.sample_count; // The original length is part of same-shot evidence.
        provenance.push(identity);
        input.traces.push(trace);
    }
    let positions = bpms
        .iter()
        .map(|(plane, ids)| {
            (
                plane.clone(),
                ids.iter()
                    .map(|id| position_by_id.remove(id).unwrap_or_default())
                    .collect(),
            )
        })
        .collect();
    let (fixed, trajectory) = match &intensity {
        ArchiveIntensity::Paired(pairs) => (
            injection::measure_archive_paired(&input, pairs),
            injection::early_trajectory_archive_paired(&input, pairs),
        ),
        ArchiveIntensity::Partial(subset) => (
            injection::measure_archive(&input, &beam),
            injection::extend_archive_trajectory(&input, &beam, subset),
        ),
        ArchiveIntensity::Gate => (
            injection::measure_archive(&input, &beam),
            injection::early_trajectory_archive(&input, &beam),
        ),
    };
    let shot = BeamShot {
        id: input.acquisition_id,
        source_time_ms: input.source_time_ms,
        sources: provenance,
        orbit_evidence: fixed.beam_evidence.clone(),
        calibration_sha256: (!calibration.sha256.is_empty()).then(|| calibration.sha256.clone()),
        bpms,
        positions,
        injection: Some(fixed),
    };
    Ok(SeededShot {
        shot,
        early: trajectory,
        retry_exact_reads: retry,
    })
}

fn restore_trajectories(
    state: &Path,
    redis: Option<&RedisState>,
    saved: &Path,
    seen: &mut HashMap<String, u64>,
) -> Result<()> {
    let mut cursor = None;
    let mut current = HashMap::new();
    loop {
        let page = history::list(saved, cursor.as_ref(), history::MAX_LIST_LIMIT, None)?;
        for entry in page.captures {
            if seen.get(&entry.id) != Some(&entry.generation) {
                let capture = match history::get(saved, &entry.id, entry.generation) {
                    Ok(value) => value,
                    Err(GetError::Expired) => continue, // The next metadata snapshot will pick up the replacement.
                    Err(err) => return Err(err.into()),
                };
                let result: TuneResult = serde_json::from_str(&capture.json)?;
                if !result.synthetic {
                    match redis {
                        Some(redis) => recent::update_trajectory_redis(redis, &result)?,
                        None => recent::update_trajectory(state, &result)?,
                    }
                }
            }
            current.insert(entry.id, entry.generation);
        }
        let Some(next) = page.next_cursor else { break };
        cursor = Some(next);
    }
    *seen = current;
    Ok(())
}

impl SeedOptions {
    fn remote(&self) -> Result<Option<ReplayOptions>> {
        let Some(catalog_dir) = self.archive_state_dir.clone() else {
            return Ok(None);
        };
        let options = ReplayOptions {
            catalog_dir,
            state_dir: self.state_dir.clone(),
            work_dir: self.work_dir.clone(),
            ssh_host: self
                .archive_ssh_host
                .clone()
                .context("missing archive SSH host")?,
            identity_file: self
                .archive_identity_file
                .clone()
                .context("missing SSH identity")?,
            known_hosts: self
                .archive_known_hosts
                .clone()
                .context("missing SSH host keys")?,
        };
        ReplayQueue::new(options.clone())?; // Share the operational SSH argument validation.
        Ok(Some(options))
    }
}

pub fn run(options: SeedOptions) -> Result<()> {
    let redis = RedisState::from_env()?;
    let inventory = SourceConfig::load(&options.sources)?;
    let calibration = OrbitCalibration::load(&options.orbit_calibration).unwrap_or_else(|error| {
        eprintln!("recent archive orbit calibration unavailable: {error:#}");
        OrbitCalibration::default()
    });
    let remote = options.remote()?;
    let mut seen = HashMap::new();
    let seed_dir = options.state_dir.join("recent-injections");
    let name = if options.recover_exact_intensity {
        "archive-exact-intensity-seed"
    } else {
        "archive-seed"
    };
    let checkpoint = seed_dir.join(format!("{name}.json"));
    let checkpoint_key = format!("recent:{name}");
    let mut verified = if let Some(redis) = &redis {
        redis
            .get_json::<Checkpoint>(&checkpoint_key)?
            .unwrap_or_default()
    } else if checkpoint.exists() && options.state_dir.join(recent::DATABASE_FILE).is_file() {
        read_json(
            File::open(&checkpoint)?,
            128 * 1024,
            "recent archive checkpoint",
        )?
    } else {
        Checkpoint::default()
    };
    ensure!(
        options.poll_seconds == 0 || options.poll_seconds >= 5,
        "poll interval must be at least five seconds"
    );
    let optics_file = std::env::var_os("TBT_INJECTION_OPTICS_FILE").map_or_else(
        || PathBuf::from("/etc/tbt/injection-optics.csv"),
        PathBuf::from,
    );
    let mut optics = Vec::new();
    if let Ok(file) = File::open(optics_file) {
        file.take(65_537).read_to_end(&mut optics)?;
    }
    let profile = format!(
        "{}:{}:archive-paired-v1:orbit-through-{MAX_ORBIT_TURN}:{}:{}:{:x}:{:x}",
        injection::ALGORITHM,
        injection::EARLY_TUNE_ALGORITHM,
        calibration.sha256,
        injection::OPTICS_TABLE_SHA256,
        Sha256::digest(&optics),
        Sha256::digest(serde_json::to_vec(&inventory)?)
    );
    if verified.profile != profile {
        verified.archives.clear();
        verified.profile = profile;
    }
    let mut retry_after = HashMap::<String, Instant>::new();
    loop {
        let archive_pass = (|| -> Result<()> {
            let items = match &remote {
                Some(remote) => remote_items(remote, usize::from(options.limit))?,
                None => local_items(&options.archive_file, usize::from(options.limit))?,
            };
            let wanted: HashMap<_, _> = items
                .iter()
                .map(|item| (item.record.event_id.clone(), item.record.sha256.clone()))
                .collect();
            verified.archives.retain(|id, _| wanted.contains_key(id));
            retry_after.retain(|id, _| wanted.contains_key(id));
            let mut failures = 0;
            let mut added = 0;
            for item in items {
                if let Some(hash) = verified.archives.get(&item.record.event_id) {
                    ensure!(
                        hash == &item.record.sha256,
                        "immutable receipt changed for {}",
                        item.record.event_id
                    );
                    continue;
                }
                if retry_after
                    .get(&item.record.event_id)
                    .is_some_and(|due| Instant::now() < *due)
                {
                    continue;
                }
                let seed = (|| -> Result<()> {
                    let work = tempfile::Builder::new()
                        .prefix("recent-")
                        .tempdir_in(&options.work_dir)?;
                    let archive = match &item.path {
                        Some(local) => local.clone(),
                        None => {
                            let path = work.path().join("capture.tar.zst");
                            retrieve_archive(
                                remote.as_ref().context("archive SSH unavailable")?,
                                &item.receipt,
                                &path,
                                Instant::now() + DEADLINE,
                            )?;
                            path
                        }
                    };
                    build_shot(
                        &archive,
                        &item,
                        &inventory,
                        &calibration,
                        options.recover_exact_intensity,
                    )?
                    .publish(&options.state_dir, redis.as_ref())
                })();
                match seed {
                    Ok(()) => {
                        verified
                            .archives
                            .insert(item.record.event_id, item.record.sha256);
                        added += 1;
                        // A successful row is durable before its cursor. Repeating it after a crash is idempotent.
                        if let Some(redis) = &redis {
                            redis::cmd("SET")
                                .arg(format!("{KEY_PREFIX}{checkpoint_key}"))
                                .arg(serde_json::to_vec(&verified)?)
                                .exec(&mut redis.connect()?)?;
                        } else {
                            atomic_json(&checkpoint, &verified)?;
                        }
                    }
                    Err(e) => {
                        eprintln!("recent archive {}: {e:#}", item.record.event_id);
                        failures += 1;
                        // A failed reader or mount must not trigger hundreds of consecutive network transfers.
                        retry_after.insert(
                            item.record.event_id,
                            Instant::now() + Duration::from_secs(300),
                        );
                        if failures >= 3 && remote.is_some() {
                            break;
                        }
                    }
                }
            }
            if added > 0 {
                eprintln!("recent injections: accepted {added} archive receipts");
            }
            if failures > 0 {
                bail!("{failures} archive reads failed; unresolved receipts will be retried")
            }
            Ok(())
        })();
        // A remote archive outage must not prevent exact saved generations from attaching.
        let saved_pass = match &options.saved_state_dir {
            Some(saved) => {
                restore_trajectories(&options.state_dir, redis.as_ref(), saved, &mut seen)
            }
            None if redis.is_some() => Ok(()), // Redis commits attach their own trajectories.
            None => restore_trajectories(&options.state_dir, None, &options.state_dir, &mut seen),
        };
        if options.poll_seconds == 0 {
            return archive_pass.and(saved_pass);
        }
        if let Err(error) = saved_pass {
            eprintln!("recent saved result reconciliation: {error:#}");
        }
        if let Err(error) = archive_pass {
            eprintln!("recent injection reconciliation: {error:#}");
        }
        std::thread::sleep(Duration::from_secs(options.poll_seconds.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tune::recent::{OrbitSlice, Read};
    use serde_json::json;
    use std::fs;

    fn fixture(root: &Path, invalid_mode: bool) -> (SeedOptions, PathBuf) {
        archive(root, invalid_mode, false)
    }

    fn archive(root: &Path, invalid_mode: bool, paired: bool) -> (SeedOptions, PathBuf) {
        let (mut manifest, payloads) = super::super::tests::archive_fixture(1024, !paired);
        let target = manifest["target_ms"].as_u64().unwrap();
        let mut sources = Vec::new();
        let mut boards = BTreeMap::<String, Vec<Value>>::new();
        for row in manifest["stream_inventory"].as_array_mut().unwrap() {
            row["source_endpoint"] = json!(format!(
                "redis://{}:6379/0",
                row["bpm_ip"].as_str().unwrap()
            ));
            let id = row["source_id"].as_str().unwrap();
            let board = row["digitizer"].as_str().unwrap().to_owned();
            let source = json!({"id":id,"plane":row["plane"],"digitizer":board,"host":row["bpm_ip"],
                "ring_order":row["ring_order"],"position_key":row["stream_key"],
                "intensity_key":format!("{{BPM}}:{id}:INTENSITY_RAW_R"),"beam_threshold":200.0});
            boards.entry(board).or_default().push(
                json!({"name":id,"position_scaling":{"method":"linear","coeffs":[0.0,70.9,1.0]}}),
            );
            sources.push(source);
        }
        let boards = boards
            .into_iter()
            .map(|(name, bpms)| (name, json!({"bpms":bpms})))
            .collect::<BTreeMap<_, _>>();
        fs::write(
            root.join("sources.json"),
            serde_json::to_vec(&sources).unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("calibration.json"),
            serde_json::to_vec(&json!({"nodes":boards})).unwrap(),
        )
        .unwrap();
        let mut qualified = BTreeMap::new();
        for row in manifest["streams"].as_array_mut().unwrap() {
            row["source_endpoint"] = json!(format!(
                "redis://{}:6379/0",
                row["bpm_ip"].as_str().unwrap()
            ));
            let name = row["digitizer"].as_str().unwrap().to_owned();
            let samples = [target - 1100, target, target + 1100]
                .map(|ms| json!({"id":format!("{ms}-1"),"ms":ms,"value":0}));
            qualified.insert(
                name,
                json!({"qualified":true,"reason":"zero","samples":samples}),
            );
        }
        manifest["mode_evidence"] = json!({"qualified":true,"interval_start_ms":target-1100,"interval_end_ms":target+1100,
            "global":{"qualified":true, "reason":"zero","samples":[{"id":format!("{}-1",target-1200),"ms":target-1200,"value":u32::from(invalid_mode)}]},
            "digitizers":qualified});
        manifest["beam_evidence"]["window_start"] = json!(0);
        manifest["beam_evidence"]["window_end"] = json!(512);
        if paired {
            use crate::archive::gate::{EARLY_INTENSITY_VERSION, SourceIntensitySupport};
            let mut masks = BTreeMap::new();
            let mut partners = Vec::new();
            for row in manifest["streams"].as_array().unwrap() {
                let id = row["source_id"].as_str().unwrap();
                let entry = row["stream_id"].as_str().unwrap();
                let mut intensity = vec![201_f32; 1024];
                if id == "HP201" {
                    intensity.fill(200.0);
                    intensity[799] = 201.0;
                }
                masks.insert(
                    id,
                    SourceIntensitySupport::from_raw(entry, entry, 200., &intensity).unwrap(),
                );
                let raw: Vec<_> = intensity.into_iter().flat_map(f32::to_le_bytes).collect();
                partners.push(json!({"source_id":id, "stream_key":format!("{{BPM}}:{id}:INTENSITY_RAW_R"),
                    "source_endpoint":row["source_endpoint"],"digitizer":row["digitizer"],
                    "position_stream_id":entry,"stream_id":entry, "paired_by_exact_id":true,
                    "qualified_for_gate":true, "qualified_prefix_samples":1024,"sample_count":1024,
                    "payload_bytes":raw.len(),"beam_threshold":200.0,"checksum_sha256":format!("{:x}",Sha256::digest(&raw))}));
            }
            manifest["early_intensity_evidence"] =
                json!({"version":EARLY_INTENSITY_VERSION,"sources":masks});
            manifest["source_provenance"] = json!(partners);
            let mode = &mut manifest["mode_evidence"];
            mode["digitizer_stream_key"] = json!(crate::archive::runtime::MODE_KEY);
            mode["global_source"] =
                json!({"endpoint":"redis://global:6379/0","stream_key":"global-mode"});
            mode["mode_guard_ms"] = json!(1000);
            mode["mode_max_gap_ms"] = json!(2500);
            mode["turn_period_us"] = json!(1.69);
        }
        let mut catalog = Catalog::open(&root.join("catalog")).unwrap();
        let record = catalog
            .store_event(
                &root.join("spool"),
                target,
                &manifest,
                &payloads,
                &BTreeMap::new(),
            )
            .unwrap();
        let path = root.join("spool").join(&record.relative_path);
        let checksum = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&manifest).unwrap())
        );
        let receipt = json!({"receipt_version":1,"verified":true,"event_id":record.event_id,"target_ms":target,
            "relative_path":record.relative_path,"remote_path":path,"sha256":record.sha256,
            "manifest_sha256":checksum,"capture_status":record.capture_status,"bytes":record.bytes});
        fs::write(
            path.with_extension("zst.receipt.json"),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        let options = SeedOptions {
            state_dir: root.join("state"),
            saved_state_dir: None,
            sources: root.join("sources.json"),
            orbit_calibration: root.join("calibration.json"),
            archive_file: vec![path.clone()],
            archive_state_dir: None,
            archive_ssh_host: None,
            archive_identity_file: None,
            archive_known_hosts: None,
            work_dir: root.into(),
            recover_exact_intensity: false,
            limit: 200,
            poll_seconds: 0,
        };
        (options, path)
    }

    #[test]
    fn receipt_verified_archive_keeps_injection_with_gaps_and_resumes_without_payload_reads() {
        let tmp = tempfile::tempdir().unwrap();
        let (options, archive) = fixture(tmp.path(), false);
        let state = options.state_dir.clone();
        let second = options.clone();
        run(options).unwrap();
        let Read::Page(page) = recent::read(&state, 20, OrbitSlice::Turn(2), None).unwrap() else {
            panic!()
        };
        assert_eq!(page.shots.len(), 1);
        let shot = &page.shots[0];
        assert_eq!(shot.orbit_evidence, "archive_gate");
        let expected = (std::f64::consts::TAU * 0.65).sin() as f32 * 70.9;
        assert!((shot.planes["H"].orbit[0].unwrap() - expected).abs() < 1e-4);
        assert_eq!(shot.planes["H"].orbit.len(), 60);
        assert_eq!(shot.planes["H"].orbit[2], None); // HP105 is absent in the partial archive.
        assert_eq!(shot.planes["H"].tune.delta, None);
        assert_eq!(shot.early_tune_evidence, Some("archive_gate"));
        let tune = &shot.planes["H"].early_trajectory;
        assert_eq!(tune.first().unwrap().turn_start_1, 2);
        assert!(tune.iter().filter(|w| w.turn_stop_1 > 512).all(|w| {
            w.q.is_none()
                && w.reasons
                    .iter()
                    .any(|r| r == "archive_beam_gate_does_not_cover_window")
        }));
        let Read::Page(range) = recent::read(
            &state,
            20,
            OrbitSlice::Range {
                start: 2,
                end: 1000,
            },
            None,
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(range.shots[0].planes["H"].orbit_counts[0], 511);
        assert_eq!(range.shots[0].planes["H"].orbit_counts[2], 0);
        let Read::Page(outside) = recent::read(
            &state,
            20,
            OrbitSlice::Range {
                start: 513,
                end: 1000,
            },
            None,
        )
        .unwrap() else {
            panic!()
        };
        assert!(
            outside.shots[0].planes["H"]
                .orbit
                .iter()
                .all(Option::is_none)
        );
        fs::remove_file(&archive).unwrap();
        run(second).unwrap();
        assert!(matches!(
            recent::read(&state, 20, OrbitSlice::Turn(2), Some(&page.revision)).unwrap(),
            Read::Unchanged(_)
        ));
    }

    #[test]
    fn bad_recorded_mode_and_changed_source_and_receipt_cannot_seed() {
        let tmp = tempfile::tempdir().unwrap();
        let (options, _) = fixture(tmp.path(), true);
        assert!(run(options).is_err());
        let Read::Page(page) =
            recent::read(&tmp.path().join("state"), 20, OrbitSlice::Early, None).unwrap()
        else {
            panic!()
        };
        assert!(page.shots.is_empty());

        let tmp = tempfile::tempdir().unwrap();
        let (options, archive) = fixture(tmp.path(), false);
        let mut items = local_items(&options.archive_file, 20).unwrap();
        let mut item = items.pop().unwrap();
        let mut inventory = SourceConfig::load(&options.sources).unwrap();
        let calibration = OrbitCalibration::load(&options.orbit_calibration).unwrap();
        inventory.sources[0].host = "other-board".into();
        assert!(
            build_shot(&archive, &item, &inventory, &calibration, false)
                .err()
                .unwrap()
                .to_string()
                .contains("source identity")
        );
        item.receipt.manifest_sha256 = "0".repeat(64);
        assert!(
            build_shot(&archive, &item, &inventory, &calibration, false)
                .err()
                .unwrap()
                .to_string()
                .contains("verified receipt")
        );
    }

    #[test]
    fn verified_paired_archive_masks_each_orbit_sample_and_identifies_both_tune_products() {
        use crate::tune::AcceptedSpec;
        use crate::tune::replay::{WorkerJob, analyze_archive};
        let tmp = tempfile::tempdir().unwrap();
        let (options, file) = archive(tmp.path(), false, true);
        let state = options.state_dir.clone();
        let item = local_items(&options.archive_file, 1)
            .unwrap()
            .pop()
            .unwrap();
        run(options).unwrap();
        let read =
            |start, end| match recent::read(&state, 1, OrbitSlice::Range { start, end }, None)
                .unwrap()
            {
                Read::Page(page) => page,
                _ => panic!("expected orbit data"),
            };
        let range = read(799, 801);
        let shot = &range.shots[0];
        assert_eq!(shot.orbit_evidence, injection::ARCHIVE_PAIRED_INTENSITY);
        assert_eq!(
            shot.fixed_tune_evidence,
            Some(injection::ARCHIVE_PAIRED_INTENSITY)
        );
        assert_eq!(
            shot.early_tune_evidence,
            Some(injection::ARCHIVE_PAIRED_INTENSITY)
        );
        let index = range.bpms["H"].iter().position(|id| id == "HP201").unwrap();
        let hp101 = range.bpms["H"].iter().position(|id| id == "HP101").unwrap();
        assert_eq!(shot.planes["H"].orbit_counts[hp101], 3);
        assert_eq!(shot.planes["H"].orbit_counts[index], 1);
        let raw = (std::f64::consts::TAU * 0.65 * 799. + 1.).sin() as f32;
        assert_eq!(shot.planes["H"].orbit[index], Some(raw * 70.9));
        for (start, end) in [(2, 512), (801, 1000)] {
            let gap = read(start, end);
            assert_eq!(gap.shots[0].planes["H"].orbit_counts[index], 0);
            assert_eq!(gap.shots[0].planes["H"].orbit[index], None);
        }
        let job = WorkerJob {
            archive: item.record,
            manifest_sha256: item.receipt.manifest_sha256,
            settings: AcceptedSpec {
                revision: 1,
                spec: Default::default(),
            },
            generation: 1,
            recorded_sources: None,
        };
        let private = analyze_archive(&file, &tmp.path().join("private"), job).unwrap();
        assert_eq!(
            private.tune.injection.unwrap().beam_evidence,
            injection::ARCHIVE_PAIRED_INTENSITY
        );
        assert!(
            private
                .tune
                .planes
                .values()
                .flat_map(|p| &p.windows)
                .all(|w| w.beam_fraction.is_none())
        );
    }

    #[test]
    fn transient_recovery_preserves_verified_peers_and_publishes_before_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let (options, path) = fixture(tmp.path(), false);
        let item = local_items(&options.archive_file, 1)
            .unwrap()
            .pop()
            .unwrap();
        let inventory = SourceConfig::load(&options.sources).unwrap();
        let calibration = OrbitCalibration::load(&options.orbit_calibration).unwrap();
        let mut seeded = build_shot(&path, &item, &inventory, &calibration, false).unwrap();
        let entry = format!("{}-1", item.record.target_ms);
        let mask = SourceIntensitySupport::from_raw(&entry, &entry, 200., &[201.; 1000]).unwrap();
        let mut recovery = super::super::exact_pairs::Recovery::default();
        recovery.evidence = EarlyIntensityEvidence::from_sources([("HP101".into(), mask)].into());
        recovery.retry = true;
        let (method, retry) = ArchiveIntensity::recovered(recovery);
        assert!(matches!(method, ArchiveIntensity::Partial(_)));
        assert_eq!(
            method
                .source("HP101", &entry)
                .unwrap()
                .window_supported(865, 128),
            Some(true)
        );
        assert!(method.source("VP103", &entry).is_none());
        seeded.retry_exact_reads = retry;
        assert!(seeded.publish(&options.state_dir, None).is_err());
        assert!(recent::contains_shot(&options.state_dir, &item.record.event_id).unwrap());
    }
}
