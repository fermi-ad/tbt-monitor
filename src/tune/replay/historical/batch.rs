use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::{GATE, Inputs, PROFILE_VERSION, RECORDED, UNAVAILABLE, reference, seed};
use crate::archive::runtime::digest_json;
use crate::archive::storage::archive_relative_path;
use crate::tune::archived::{self, POSITION_EVIDENCE, PositionRecord, Progress, Record, Writer};
use crate::tune::{injection, runtime::SourceConfig};

const ARCHIVE_TAIL: &str = ".tar.zst";
const RECEIPT_TAIL: &str = ".tar.zst.receipt.json";
const IMPORT_BATCH_ROWS: usize = 100;
const MAX_RECORD_BYTES: usize = archived::MAX_RECORD_BYTES + 1;

#[derive(Args)]
pub struct FitBatchOptions {
    /// Root of the date-organized verified archive tree, or an exact read-only copy.
    #[arg(long)]
    archive_root: PathBuf,
    /// New NDJSON file for the single-writer importer.
    #[arg(long)]
    output: PathBuf,
    /// Derive exploratory position-only fits from verified archives.
    #[arg(long, conflicts_with_all = ["recent_state_dir", "sources", "recover_exact_intensity"])]
    position_only: bool,
    /// Earliest archive timestamp to scan, inclusive.
    #[arg(long, default_value_t = 0)]
    from_ms: u64,
    /// Latest archive timestamp to scan, inclusive.
    #[arg(long, default_value_t = i64::MAX as u64)]
    through_ms: u64,
    /// Partition of the stable two-way hash. Run 0 on Spark and 1 on Iskra.
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=1))]
    shard: u8,
    /// Maximum number of receipts to visit in this pass.
    #[arg(long)]
    limit: Option<usize>,
    /// Recent injections state directory to check for overlapping exact recorded fits.
    #[arg(long)]
    recent_state_dir: Option<PathBuf>,
    /// Read a copy of the existing index to skip already-derived references.
    #[arg(long)]
    skip_index: Option<PathBuf>,
    /// Inventory used to authorize exact read-only Redis lookups of legacy intensity.
    #[arg(long, requires = "recover_exact_intensity")]
    sources: Option<PathBuf>,
    /// Try same-key and exact-ID Redis reads for legacy captures without stored intensity proof.
    #[arg(long, requires = "sources")]
    recover_exact_intensity: bool,
}

#[derive(Args)]
pub struct ImportOptions {
    /// Dedicated SQLite index written only by this importer.
    #[arg(long)]
    index: PathBuf,
    /// Expected verified receipts across both shards, if known.
    #[arg(long)]
    expected: Option<u64>,
    /// Import position-only NDJSON after its matching beam references.
    #[arg(long)]
    position_only: bool,
    /// One or more completed NDJSON batches.
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
}

#[derive(Serialize)]
struct FitProgress {
    shard: u8,
    eligible: usize,
    visited: usize,
    derived: usize,
    skipped: usize,
    unavailable: usize,
    failed: usize,
    last_visited_ms: Option<u64>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum FitRecord {
    Beam(Record),
    Position(PositionRecord),
}

impl FitRecord {
    fn unavailable(&self) -> bool {
        match self {
            Self::Beam(record) => record.early_tune_evidence == UNAVAILABLE,
            Self::Position(record) => record.unavailable_reason.is_some(),
        }
    }
}

fn shard(id: &str) -> u8 {
    Sha256::digest(id)[0] % 2
}

fn date_dirs(parent: &Path, digits: usize) -> Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(parent).with_context(|| format!("read {}", parent.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.len() == digits && name.bytes().all(|b| b.is_ascii_digit()))
            && entry.file_type()?.is_dir()
        {
            result.push(entry.path());
        }
    }
    Ok(result)
}

fn receipt_paths(
    root: &Path,
    from_ms: u64,
    through_ms: u64,
    partition: u8,
) -> Result<Vec<(u64, PathBuf)>> {
    let mut result = Vec::new();
    for year in date_dirs(root, 4)? {
        for month in date_dirs(&year, 2)? {
            for day in date_dirs(&month, 2)? {
                for entry in fs::read_dir(day)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    let Some(id) = name
                        .to_str()
                        .and_then(|name| name.strip_suffix(RECEIPT_TAIL))
                        .filter(|id| id.starts_with("spill_"))
                    else {
                        continue;
                    };
                    let target_ms = super::archive_time(id)?;
                    if !(from_ms..=through_ms).contains(&target_ms) || shard(id) != partition {
                        continue;
                    }
                    let archive_path = entry.path().with_file_name(format!("{id}{ARCHIVE_TAIL}"));
                    ensure!(
                        archive_path == root.join(archive_relative_path(target_ms)?)
                            && entry.file_type()?.is_file(),
                        "invalid Spark receipt location or type at {}",
                        entry.path().display()
                    );
                    result.push((target_ms, archive_path));
                }
            }
        }
    }
    result.sort_unstable_by_key(|(ms, _)| *ms);
    Ok(result)
}

pub(super) fn profile_key(recorded: bool, recover_from: Option<&SourceConfig>) -> Result<String> {
    digest_json(&json!({
        "version": PROFILE_VERSION,
        "algorithm": injection::EARLY_TUNE_ALGORITHM,
        "optics_table_sha256": injection::OPTICS_TABLE_SHA256,
        "use_recorded": recorded,
        "exact_recovery_configuration_sha256": recover_from.map(digest_json).transpose()?,
    }))
}

fn visit(
    path: &Path,
    root: &Path,
    options: &FitBatchOptions,
    recover_from: Option<&SourceConfig>,
    profile_key: &str,
) -> Result<Option<FitRecord>> {
    let item = seed::local_item(path)?;
    let receipt = &item.receipt;
    let metadata =
        fs::symlink_metadata(path).context("verified receipt names a missing archive")?;
    ensure!(
        path.strip_prefix(root)? == Path::new(&item.record.relative_path)
            && Path::new(&receipt.remote_path).is_absolute()
            && Path::new(&receipt.remote_path).ends_with(&receipt.relative_path)
            && metadata.file_type().is_file()
            && metadata.len() == receipt.bytes,
        "archive path or size disagrees with verified receipt"
    );
    if let Some(index) = &options.skip_index {
        let indexed = if options.position_only {
            archived::position_indexed(
                index,
                &receipt.event_id,
                &receipt.sha256,
                &receipt.manifest_sha256,
            )?
        } else if let Some(previous) = archived::get(index, &receipt.event_id, None)? {
            let prior = previous.record;
            ensure!(
                prior.archive_sha256 == receipt.sha256
                    && prior.manifest_sha256 == receipt.manifest_sha256,
                "immutable archive digest disagrees with the existing index"
            );
            prior.profile["batch_profile"] == profile_key
                && prior.early_tune_evidence != UNAVAILABLE
                && (options.recent_state_dir.is_none() || prior.early_tune_evidence == RECORDED)
                && (recover_from.is_none() || prior.early_tune_evidence != GATE)
        } else {
            false
        };
        if indexed {
            return Ok(None);
        }
    }
    let inputs = Inputs::verified(path, receipt)?;
    if options.position_only {
        return Ok(Some(FitRecord::Position(inputs.position_record(receipt)?)));
    }
    reference(
        inputs,
        receipt,
        options.recent_state_dir.as_deref(),
        recover_from,
        profile_key,
    )
    .map(|record| Some(FitRecord::Beam(record)))
}

pub fn fit_batch(options: FitBatchOptions) -> Result<()> {
    ensure!(
        options.from_ms <= options.through_ms,
        "archive timestamp range is reversed"
    );
    ensure!(
        options.limit.is_none_or(|limit| limit > 0),
        "limit must be positive"
    );
    ensure!(!options.output.try_exists()?, "output already exists");
    let inventory = options
        .sources
        .as_deref()
        .map(SourceConfig::load)
        .transpose()?;
    let recover_from = inventory
        .as_ref()
        .filter(|_| options.recover_exact_intensity);
    let profile_key = profile_key(options.recent_state_dir.is_some(), recover_from)?;
    let root = options.archive_root.canonicalize()?;
    let paths = receipt_paths(&root, options.from_ms, options.through_ms, options.shard)?;
    let mut progress = FitProgress {
        shard: options.shard,
        eligible: paths.len(),
        visited: 0,
        derived: 0,
        skipped: 0,
        unavailable: 0,
        failed: 0,
        last_visited_ms: None,
    };
    let output_dir = options
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut batch = tempfile::NamedTempFile::new_in(output_dir)?;
    let mut out = BufWriter::new(batch.as_file_mut());
    for (ms, path) in paths.into_iter().take(options.limit.unwrap_or(usize::MAX)) {
        progress.visited += 1;
        progress.last_visited_ms = Some(ms);
        match visit(&path, &root, &options, recover_from, &profile_key) {
            Ok(Some(record)) => {
                serde_json::to_writer(&mut out, &record)?;
                writeln!(out)?;
                progress.derived += 1;
                if record.unavailable() {
                    progress.unavailable += 1;
                }
            }
            Ok(None) => progress.skipped += 1,
            Err(error) => {
                progress.failed += 1;
                eprintln!("{}: {error:#}", path.display());
            }
        }
        if progress.visited.is_multiple_of(100) {
            eprintln!("{}", serde_json::to_string(&progress)?);
        }
    }
    out.flush()?;
    drop(out);
    batch.as_file().sync_all()?;
    batch.persist_noclobber(&options.output)?;
    File::open(output_dir)?.sync_all()?;
    println!("{}", serde_json::to_string(&progress)?);
    ensure!(
        progress.failed == 0,
        "{} receipts need a retry",
        progress.failed
    );
    Ok(())
}

fn read_batch_line<'a>(input: &mut dyn BufRead, line: &'a mut Vec<u8>) -> Result<Option<&'a [u8]>> {
    line.clear();
    let size = input
        .take((MAX_RECORD_BYTES + 1) as u64)
        .read_until(b'\n', line)?;
    if size == 0 {
        return Ok(None);
    }
    ensure!(
        size <= MAX_RECORD_BYTES,
        "archive reference line exceeds byte limit"
    );
    Ok(Some(line))
}

pub fn import(options: ImportOptions) -> Result<()> {
    let mut writer = Writer::open(&options.index)?;
    let (rows, progress) = if options.position_only {
        import_batches(
            &options.inputs,
            |line| {
                let record: PositionRecord = serde_json::from_slice(line)?;
                ensure!(
                    record.kind == POSITION_EVIDENCE,
                    "batch requires a position-only archive result"
                );
                Ok(record)
            },
            |positions| writer.import_with_positions(vec![], positions, options.expected),
        )?
    } else {
        import_batches(
            &options.inputs,
            |line| {
                let record: Record = serde_json::from_slice(line)?;
                ensure!(
                    record.profile["kind"] == "archive_reference",
                    "batch requires a saved archive reference"
                );
                Ok(record)
            },
            |records| writer.import(records, options.expected),
        )?
    };
    println!(
        "{}",
        json!({
            "input_rows": rows,
            "indexed": progress.indexed,
            "unavailable": progress.unavailable,
            "expected": progress.expected,
        })
    );
    Ok(())
}

fn import_batches<T>(
    inputs: &[PathBuf],
    decode: impl Fn(&[u8]) -> Result<T>,
    mut commit: impl FnMut(Vec<T>) -> Result<Progress>,
) -> Result<(usize, Progress)> {
    let mut buffered = Vec::with_capacity(IMPORT_BATCH_ROWS);
    let mut line = Vec::new();
    let mut rows = 0;
    let mut feed = |input: &mut dyn BufRead| -> Result<()> {
        while let Some(raw) =
            read_batch_line(input, &mut line).with_context(|| format!("input row {}", rows + 1))?
        {
            rows += 1;
            buffered.push(decode(raw).with_context(|| format!("input row {rows}"))?);
            if buffered.len() == IMPORT_BATCH_ROWS {
                commit(std::mem::take(&mut buffered))
                    .with_context(|| format!("import through input row {rows}"))?;
            }
        }
        Ok(())
    };
    for path in inputs {
        if path == OsStr::new("-") {
            feed(&mut std::io::stdin().lock())?;
        } else {
            let mut input = BufReader::new(
                File::open(path).with_context(|| format!("open {}", path.display()))?,
            );
            feed(&mut input).with_context(|| format!("import {}", path.display()))?;
        }
    }
    Ok((rows, commit(buffered)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn stable_shards_are_disjoint_and_cover_the_receipts() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..32 {
            let ms = 1_800_000_000_000 + i;
            let path = tmp.path().join(archive_relative_path(ms).unwrap());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            File::create(path.with_extension("zst.receipt.json")).unwrap();
        }
        let first = receipt_paths(tmp.path(), 1_800_000_000_004, 1_800_000_000_029, 0).unwrap();
        let second = receipt_paths(tmp.path(), 1_800_000_000_004, 1_800_000_000_029, 1).unwrap();
        assert_eq!(shard("spill_1800000000000"), 1);
        assert_eq!(shard("spill_1800000000003"), 0);
        assert!(!first.is_empty() && !second.is_empty());
        let mut timestamps = first
            .into_iter()
            .chain(second)
            .map(|(ms, _)| ms)
            .collect::<Vec<_>>();
        timestamps.sort_unstable();
        assert_eq!(
            timestamps,
            (1_800_000_000_004..=1_800_000_000_029).collect::<Vec<_>>()
        );
    }

    #[test]
    fn importer_bounds_each_line_before_parsing() {
        let mut line = Vec::new();
        let mut oversized = Cursor::new(vec![b'x'; MAX_RECORD_BYTES * 2]);
        assert!(read_batch_line(&mut oversized, &mut line).is_err());
        assert_eq!(oversized.position(), MAX_RECORD_BYTES as u64 + 1);
    }
}
