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
use crate::archive::gate::{BeamEvidence, qualify_periodic_history, qualify_state_history};
use crate::archive::runtime::{ArchivePolicy, waveform_mode_interval};
use crate::archive::storage::verify_archive_prefixes;
use crate::tune::history::{self, GetError};
use crate::tune::recent::{self, BeamShot, MAX_ORBIT_TURN};
use crate::tune::recent_feed::{OrbitCalibration, bpm_layout};
use crate::tune::runtime::{Source, SourceConfig, atomic_json};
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

fn build_shot(
    path: &Path,
    item: &Item,
    sources: &[Source],
    calibration: &OrbitCalibration,
) -> Result<(BeamShot, injection::EarlyTuneTrajectory)> {
    let (mut proof, mut prefixes) = verify_archive_prefixes(path, MAX_ORBIT_TURN)?;
    ensure!(
        proof["bytes"] == item.receipt.bytes
            && proof["sha256"] == item.receipt.sha256
            && proof["manifest_sha256"] == item.receipt.manifest_sha256
            && proof["target_ms"] == item.record.target_ms
            && proof["capture_status"] == item.record.capture_status,
        "archive bytes disagree with verified receipt"
    );
    let manifest: PositionManifest = serde_json::from_value(proof["manifest"].take())?;
    let mode_evidence = checked_modes(&manifest)?;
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
    let by_id: HashMap<_, _> = sources.iter().map(|s| (s.id.as_str(), s)).collect();
    let bpms = bpm_layout(sources);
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
        let mm = raw
            .iter()
            .copied()
            .take(hi)
            .enumerate()
            .skip(1)
            .map(|(turn, sample)| {
                if turn >= lo {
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
            intensity_stream_id: None,
            beam_threshold: source.beam_threshold,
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
    let injection = Some(injection::measure_archive(&input, &beam));
    let trajectory = injection::early_trajectory_archive(&input, &beam);
    let shot = BeamShot {
        id: input.acquisition_id,
        source_time_ms: input.source_time_ms,
        sources: provenance,
        orbit_evidence: "archive_gate".into(),
        calibration_sha256: (!calibration.sha256.is_empty()).then(|| calibration.sha256.clone()),
        bpms,
        positions,
        injection,
    };
    Ok((shot, trajectory))
}

fn restore_trajectories(state: &Path, saved: &Path, seen: &mut HashMap<String, u64>) -> Result<()> {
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
                    recent::update_trajectory(state, &result)?;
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
    let inventory = SourceConfig::load(&options.sources)?;
    let calibration = OrbitCalibration::load(&options.orbit_calibration).unwrap_or_else(|error| {
        eprintln!("recent archive orbit calibration unavailable: {error:#}");
        OrbitCalibration::default()
    });
    let remote = options.remote()?;
    let mut seen = HashMap::new();
    let mut verified = Checkpoint::default();
    let seed_dir = options.state_dir.join("recent-injections");
    let checkpoint = seed_dir.join("archive-seed.json");
    if checkpoint.exists() && seed_dir.join("history.sqlite").is_file() {
        verified = read_json(
            File::open(&checkpoint)?,
            128 * 1024,
            "recent archive checkpoint",
        )?;
    }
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
        "{}:{}:orbit-through-{MAX_ORBIT_TURN}:{}:{}:{:x}:{:x}",
        injection::ALGORITHM,
        injection::EARLY_TUNE_ALGORITHM,
        calibration.sha256,
        injection::OPTICS_TABLE_SHA256,
        Sha256::digest(&optics),
        Sha256::digest(serde_json::to_vec(&inventory.sources)?)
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
                    let (shot, early) =
                        build_shot(&archive, &item, &inventory.sources, &calibration)?;
                    recent::upsert_shot_with_early(&options.state_dir, &shot, &early)
                })();
                match seed {
                    Ok(()) => {
                        verified
                            .archives
                            .insert(item.record.event_id, item.record.sha256);
                        added += 1;
                        // A successful row is durable before its cursor. Repeating it after a crash is idempotent.
                        atomic_json(&checkpoint, &verified)?;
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
        let saved = options
            .saved_state_dir
            .as_deref()
            .unwrap_or(&options.state_dir);
        let saved_pass = restore_trajectories(&options.state_dir, saved, &mut seen);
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
        let (mut manifest, payloads) = super::super::tests::archive_fixture(1024, true);
        let target = manifest["target_ms"].as_u64().unwrap();
        let survey = &manifest["stream_inventory"];
        let mut sources = Vec::new();
        let mut boards = BTreeMap::<String, Vec<Value>>::new();
        for row in survey.as_array().unwrap() {
            let id = row["source_id"].as_str().unwrap();
            let board = row["digitizer"].as_str().unwrap().to_owned();
            let source = json!({"id":id,"plane":row["plane"],"digitizer":board,"host":row["bpm_ip"],
                "ring_order":row["ring_order"],"position_key":row["stream_key"],
                "intensity_key":format!("{id}:INTENSITY"),"beam_threshold":200.0});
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
        let mut sources = SourceConfig::load(&options.sources).unwrap().sources;
        let calibration = OrbitCalibration::load(&options.orbit_calibration).unwrap();
        sources[0].host = "other-board".into();
        assert!(
            build_shot(&archive, &item, &sources, &calibration)
                .err()
                .unwrap()
                .to_string()
                .contains("source identity")
        );
        item.receipt.manifest_sha256 = "0".repeat(64);
        assert!(
            build_shot(&archive, &item, &sources, &calibration)
                .err()
                .unwrap()
                .to_string()
                .contains("verified receipt")
        );
    }
}
