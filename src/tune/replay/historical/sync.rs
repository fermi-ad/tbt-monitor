//! Incremental indexing from the collector's read-only verified offload catalog.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use super::{Inputs, batch::profile_key, reference};
use crate::archive::storage::Catalog;
use crate::tune::{
    archived::{self, Writer},
    redis_io::now_ms,
    replay::{
        DEADLINE, MAX_RECEIPT_BYTES, Receipt, ReplayOptions, ReplayQueue, archive_time, read_json,
        retrieve_archive,
    },
    runtime::atomic_json,
};

const DISCOVERY_PAGE: usize = 50;
const MAX_PENDING: usize = 256;
const OVERLAP_MS: u64 = 60_000;
const MAX_CHECKPOINT_BYTES: usize = 256 * 1024;

#[derive(Args)]
pub struct SyncOptions {
    /// The existing or new derived history index, in its dedicated writable directory.
    #[arg(long)]
    index: PathBuf,
    /// Durable scan and retry state, in a separate writable file alongside the index.
    #[arg(long)]
    checkpoint: PathBuf,
    /// Earliest offload verification timestamp to consider, inclusive and fixed at first run.
    #[arg(long)]
    from_transferred_ms: u64,
    #[arg(long)]
    archive_state_dir: PathBuf,
    #[arg(long)]
    archive_ssh_host: String,
    #[arg(long)]
    archive_identity_file: PathBuf,
    #[arg(long)]
    archive_known_hosts: PathBuf,
    /// Read-only Recent-state directory for exact matching recorded fits, if available.
    #[arg(long)]
    recent_state_dir: Option<PathBuf>,
    #[arg(long, default_value = "/tmp")]
    work_dir: PathBuf,
    /// Maximum archive attempts in a pass, including retries.
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u16).range(1..=50))]
    max_archives: u16,
    /// Seconds between passes. Zero runs one bounded pass.
    #[arg(long, default_value_t = 30)]
    poll_seconds: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    transferred_ms: u64,
    source_ms: u64,
    archive_sha256: String,
    attempts: u32,
    retry_after_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    from_transferred_ms: u64,
    watermark_ms: u64,
    after: Option<(u64, u64)>,
    pending: BTreeMap<String, Pending>,
}

impl Checkpoint {
    fn load(options: &SyncOptions) -> Result<Self> {
        let checkpoint = match File::open(&options.checkpoint) {
            Ok(file) => {
                ensure!(
                    options.index.is_file(),
                    "sync checkpoint has no corresponding index"
                );
                read_json::<Self>(file, MAX_CHECKPOINT_BYTES, "archive sync checkpoint")?
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Self {
                from_transferred_ms: options.from_transferred_ms,
                watermark_ms: options.from_transferred_ms,
                after: None,
                pending: BTreeMap::new(),
            },
            Err(error) => return Err(error).context("open archive sync checkpoint"),
        };
        ensure!(
            checkpoint.from_transferred_ms == options.from_transferred_ms,
            "archive sync cutoff differs from the saved checkpoint"
        );
        ensure!(
            checkpoint.pending.len() <= MAX_PENDING,
            "archive sync queue is oversized"
        );
        Ok(checkpoint)
    }
}

#[derive(Default, Serialize)]
struct Pass {
    scanned: usize,
    queued: usize,
    already_indexed: usize,
    indexed: usize,
    failed: usize,
    pending: usize,
    watermark_ms: u64,
}

fn confirmed_receipt(catalog: &Catalog, id: &str, pending: &Pending) -> Result<Receipt> {
    let (record, raw) = catalog
        .verified_archive(id)?
        .context("queued archive no longer has a verified offload receipt")?;
    ensure!(
        record.target_ms == pending.source_ms
            && archive_time(id)? == pending.source_ms
            && record.sha256 == pending.archive_sha256,
        "queued archive identity disagrees with its verified receipt"
    );
    let receipt: Receipt = read_json(
        raw.as_bytes(),
        MAX_RECEIPT_BYTES,
        "verified offload receipt",
    )?;
    receipt.validate(&record)?;
    Ok(receipt)
}

fn check_indexed(index: &Path, id: &str, receipt: &Receipt) -> Result<(bool, bool)> {
    let beam = archived::get(index, id, None)?;
    if let Some(stored) = &beam {
        ensure!(
            stored.record.archive_sha256 == receipt.sha256
                && stored.record.manifest_sha256 == receipt.manifest_sha256,
            "verified offload receipt disagrees with indexed archive digests"
        );
    }
    let position =
        archived::position_indexed(index, id, &receipt.sha256, &receipt.manifest_sha256)?;
    Ok((beam.is_some(), position))
}

fn discover(
    catalog: &Catalog,
    index: &Path,
    checkpoint: &mut Checkpoint,
    report: &mut Pass,
) -> Result<()> {
    let limit = DISCOVERY_PAGE.min(MAX_PENDING - checkpoint.pending.len());
    if limit == 0 {
        return Ok(());
    }
    // Revisit the tail after a completed scan to cover concurrent commits at the
    // same time and small clock corrections. Retry identities are tracked separately.
    let floor = checkpoint
        .watermark_ms
        .saturating_sub(OVERLAP_MS)
        .max(checkpoint.from_transferred_ms);
    let page = catalog.verified_transfers(floor, checkpoint.after, limit)?;
    report.scanned = page.len();
    checkpoint.after = None;
    for (transferred_ms, record) in page {
        checkpoint.watermark_ms = checkpoint.watermark_ms.max(transferred_ms);
        if report.scanned == limit {
            checkpoint.after = Some((transferred_ms, record.target_ms));
        }
        if checkpoint.pending.contains_key(&record.event_id) {
            continue;
        }
        let pending = Pending {
            transferred_ms,
            source_ms: record.target_ms,
            archive_sha256: record.sha256,
            attempts: 0,
            retry_after_ms: 0,
        };
        // An invalid receipt or a conflicting index entry stays queued so the
        // normal retry path reports it without blocking subsequent receipts.
        if confirmed_receipt(catalog, &record.event_id, &pending)
            .and_then(|receipt| check_indexed(index, &record.event_id, &receipt))
            .is_ok_and(|(beam, position)| beam && position)
        {
            report.already_indexed += 1;
        } else {
            checkpoint.pending.insert(record.event_id, pending);
            report.queued += 1;
        }
    }
    Ok(())
}

fn pass(
    options: &SyncOptions,
    catalog: &Catalog,
    checkpoint: &mut Checkpoint,
    now: u64,
    mut visit: impl FnMut(&str, &Pending) -> Result<bool>,
) -> Result<Pass> {
    let mut report = Pass::default();
    discover(catalog, &options.index, checkpoint, &mut report)?;
    atomic_json(&options.checkpoint, checkpoint)?;
    let mut due: Vec<_> = checkpoint
        .pending
        .iter()
        .filter(|(_, job)| job.retry_after_ms <= now)
        .map(|(id, job)| {
            (
                job.retry_after_ms,
                job.transferred_ms,
                job.source_ms,
                id.clone(),
            )
        })
        .collect();
    due.sort_unstable();
    for (_, _, _, id) in due.into_iter().take(usize::from(options.max_archives)) {
        let job = checkpoint.pending.get_mut(&id).expect("queued archive");
        match visit(&id, job) {
            Ok(new) => {
                report.indexed += usize::from(new);
                report.already_indexed += usize::from(!new);
                checkpoint.pending.remove(&id);
            }
            Err(error) => {
                eprintln!("archive tune sync {id}: {error:#}");
                job.attempts = job.attempts.saturating_add(1);
                let delay_ms = (5_000_u64 << job.attempts.min(8)).min(15 * 60_000);
                job.retry_after_ms = now.max(now_ms()).saturating_add(delay_ms);
                report.failed += 1;
            }
        }
        atomic_json(&options.checkpoint, checkpoint)?;
    }
    report.pending = checkpoint.pending.len();
    report.watermark_ms = checkpoint.watermark_ms;
    Ok(report)
}

pub fn run(options: SyncOptions) -> Result<()> {
    ensure!(
        options.index != options.checkpoint,
        "archive sync needs a separate checkpoint file"
    );
    ensure!(
        options.from_transferred_ms <= i64::MAX as u64,
        "archive sync cutoff is out of range"
    );
    ensure!(
        options.poll_seconds == 0 || options.poll_seconds >= 5,
        "poll interval must be at least five seconds"
    );
    let mut lock_path = options.index.as_os_str().to_owned();
    lock_path.push(".sync.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    FileExt::try_lock_exclusive(&lock).context("another archive sync owns the index")?;
    let mut checkpoint = Checkpoint::load(&options)?;
    let replay = ReplayOptions {
        catalog_dir: options.archive_state_dir.clone(),
        state_dir: options.recent_state_dir.clone().unwrap_or_default(),
        work_dir: options.work_dir.clone(),
        ssh_host: options.archive_ssh_host.clone(),
        identity_file: options.archive_identity_file.clone(),
        known_hosts: options.archive_known_hosts.clone(),
    };
    ReplayQueue::new(replay.clone())?;
    let profile = profile_key(options.recent_state_dir.is_some(), None)?;
    let mut writer = Writer::open(&options.index)?;
    loop {
        let result = (|| -> Result<Pass> {
            let catalog = Catalog::open_readonly(&replay.catalog_dir)?;
            let expected = catalog.summary()?["verified_count"].as_u64();
            pass(&options, &catalog, &mut checkpoint, now_ms(), |id, job| {
                let receipt = confirmed_receipt(&catalog, id, job)?;
                let (beam_indexed, position_indexed) = check_indexed(&options.index, id, &receipt)?;
                if beam_indexed && position_indexed {
                    return Ok(false);
                }
                let work = tempfile::Builder::new()
                    .prefix("archive-sync-")
                    .tempdir_in(&replay.work_dir)?;
                let archive_path = work.path().join(format!("{id}.tar.zst"));
                retrieve_archive(&replay, &receipt, &archive_path, Instant::now() + DEADLINE)?;
                let inputs = Inputs::verified(&archive_path, &receipt)?;
                let positions = if position_indexed {
                    Vec::new()
                } else {
                    vec![inputs.position_record(&receipt)?]
                };
                let records = if beam_indexed {
                    Vec::new()
                } else {
                    vec![reference(
                        inputs,
                        &receipt,
                        options.recent_state_dir.as_deref(),
                        None,
                        &profile,
                    )?]
                };
                writer.import_with_positions(records, positions, expected)?;
                Ok(true)
            })
        })();
        match result {
            Ok(report) => {
                println!("{}", serde_json::to_string(&report)?);
                if options.poll_seconds == 0 {
                    ensure!(
                        report.failed == 0,
                        "{} archive receipts need a retry",
                        report.failed
                    );
                    return Ok(());
                }
            }
            Err(error) if options.poll_seconds == 0 => return Err(error),
            Err(error) => eprintln!("archive tune sync: {error:#}"),
        }
        thread::sleep(Duration::from_secs(u64::from(options.poll_seconds)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tune::{
        archived::{POSITION_EVIDENCE, PositionRecord, Record, tests::sample},
        injection::{EARLY_TUNE_ALGORITHM, OPTICS_TABLE_SHA256},
    };
    use rusqlite::{Connection, params};
    use serde_json::json;

    fn catalog_row(db: &Connection, ms: u64, transferred_ms: Option<u64>) -> Result<()> {
        let id = format!("spill_{ms}");
        let path = format!("1970/01/01/{id}.tar.zst");
        let remote = format!("/archive/{path}");
        let sha = "a".repeat(64);
        let raw = json!({
            "receipt_version": 1, "verified": true, "event_id": id,
            "target_ms": ms, "relative_path": path, "remote_path": remote,
            "sha256": sha, "manifest_sha256": "b".repeat(64), "bytes": 53,
            "capture_status": "Complete",
        });
        db.execute(
            "INSERT INTO archives(event_id,target_ms,relative_path,sha256,bytes,capture_status,
               transfer_state,remote_path,receipt_json,created_at_ms,transferred_at_ms)
             VALUES(?1,?2,?3,?4,53,'Complete',?5,?6,?7,?2,?8)",
            params![
                id,
                ms,
                path,
                sha,
                if transferred_ms.is_some() {
                    "verified"
                } else {
                    "pending"
                },
                remote,
                raw.to_string(),
                transferred_ms,
            ],
        )?;
        Ok(())
    }

    fn unavailable_position(beam: &Record) -> PositionRecord {
        PositionRecord {
            kind: POSITION_EVIDENCE.into(),
            id: beam.id.clone(),
            source_time_ms: beam.source_time_ms,
            archive_sha256: beam.archive_sha256.clone(),
            manifest_sha256: beam.manifest_sha256.clone(),
            archive_schema: 1,
            algorithm: EARLY_TUNE_ALGORITHM.into(),
            optics_sha256: OPTICS_TABLE_SHA256.into(),
            gate_first_turn: Some(1),
            gate_last_turn: Some(512),
            h: None,
            v: None,
            unavailable_reason: Some("archive_acquisition_mode_unavailable".into()),
        }
    }

    fn import_pair(writer: &mut Writer, ms: u64, expected: u64) -> Result<()> {
        let beam = sample(ms, 37, 37);
        let position = unavailable_position(&beam);
        writer.import_with_positions(vec![beam], vec![position], Some(expected))?;
        Ok(())
    }

    #[test]
    fn sync_resumes_failed_receipts_and_adopts_imports_by_verified_identity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let options = SyncOptions {
            index: dir.path().join("index.sqlite"),
            checkpoint: dir.path().join("sync.json"),
            from_transferred_ms: 100,
            archive_state_dir: dir.path().to_owned(),
            archive_ssh_host: "fixture".into(),
            archive_identity_file: dir.path().join("identity"),
            archive_known_hosts: dir.path().join("known_hosts"),
            recent_state_dir: None,
            work_dir: dir.path().to_owned(),
            max_archives: 2,
            poll_seconds: 0,
        };
        let _owner = Catalog::open(dir.path())?;
        let fixture = Connection::open(dir.path().join("catalog.sqlite"))?;
        catalog_row(&fixture, 12, Some(99))?; // Before the incremental boundary.
        catalog_row(&fixture, 13, Some(100))?; // Already imported by the backfill.
        catalog_row(&fixture, 14, Some(100))?;
        catalog_row(&fixture, 15, None)?; // Durable receipt has yet to commit.
        catalog_row(&fixture, 16, Some(101))?;
        let catalog = Catalog::open_readonly(dir.path())?;
        let page = catalog.verified_transfers(100, Some((100, 13)), 50)?;
        assert_eq!(
            page.into_iter()
                .map(|(at, row)| (at, row.target_ms))
                .collect::<Vec<_>>(),
            [(100, 14), (101, 16)]
        );
        let mut writer = Writer::open(&options.index)?;
        import_pair(&mut writer, 13, 4)?;
        writer.import(vec![sample(16, 37, 37)], Some(4))?;
        let mut checkpoint = Checkpoint::load(&options)?;
        let first = pass(&options, &catalog, &mut checkpoint, now_ms(), |id, job| {
            let durable = Checkpoint::load(&options)?;
            assert_eq!(durable.pending[id].archive_sha256, job.archive_sha256);
            if id == "spill_14" {
                anyhow::bail!("temporary archive read error");
            }
            assert_eq!(id, "spill_16");
            let receipt = confirmed_receipt(&catalog, id, job)?;
            assert_eq!(check_indexed(&options.index, id, &receipt)?, (true, false));
            writer.import_with_positions(
                vec![],
                vec![unavailable_position(&sample(16, 37, 37))],
                Some(4),
            )?;
            Ok(true)
        })?;
        assert_eq!(
            (first.queued, first.indexed, first.failed, first.pending),
            (2, 1, 1, 1)
        );

        let mut checkpoint = Checkpoint::load(&options)?;
        let due = checkpoint.pending["spill_14"].retry_after_ms;
        // A crash after the index commit can leave the receipt queued. It is adopted on resume.
        import_pair(&mut writer, 14, 4)?;
        // The older acquisition offloads late, with a transfer timestamp in the overlap.
        catalog_row(&fixture, 11, Some(100))?;
        let resumed = pass(&options, &catalog, &mut checkpoint, due, |id, job| {
            let receipt = confirmed_receipt(&catalog, id, job)?;
            if check_indexed(&options.index, id, &receipt)? == (true, true) {
                return Ok(false);
            }
            assert_eq!(id, "spill_11");
            import_pair(&mut writer, 11, 5)?;
            Ok(true)
        })?;
        assert_eq!(
            (
                resumed.queued,
                resumed.indexed,
                resumed.failed,
                resumed.pending
            ),
            (1, 1, 0, 0)
        );
        assert!(Checkpoint::load(&options)?.pending.is_empty());
        Ok(())
    }
}
