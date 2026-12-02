//! Bounded, immutable snapshots of completed TUNE measurements.
//!
//! Readers never create files or acquire the writer lock. Payloads are installed
//! before the atomic index, and retention removes old payloads afterwards. A
//! crash may therefore leave an orphan, but never advertises a partial file.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::{Context, Result, anyhow, ensure};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::TuneResult;

pub mod redis_saved;

pub const MAX_RESULT_BYTES: usize = 30 * 1024 * 1024;
pub const MAX_LIST_LIMIT: usize = 50;
const MAX_ID_BYTES: usize = 512;
const MAX_INDEX_BYTES: usize = 256 * 1024;
const MAX_RECOVERY_FILES: usize = 4096;
const MAX_RECOVERY_BYTES: u64 = 2 * (192 + 64 + 30) * 1024 * 1024;
const HISTORY_DIR: &str = "tune-history";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CaptureMeta {
    pub id: String,
    pub source_time_ms: u64,
    pub generation: u64,
    pub configuration_revision: u64,
    pub accepted_h: bool,
    pub accepted_v: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Cursor {
    pub source_time_ms: u64,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Page {
    pub captures: Vec<CaptureMeta>,
    pub next_cursor: Option<Cursor>,
}

#[derive(Clone, Debug)]
pub struct SavedResult {
    pub metadata: CaptureMeta,
    /// The validated original UTF-8 JSON, without reserialization.
    pub json: String,
}

#[derive(Debug)]
pub enum GetError {
    /// The acquisition or the exact requested generation is no longer retained.
    Expired,
    Invalid(String),
    Unavailable(String),
}

impl fmt::Display for GetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Expired => f.write_str("saved capture expired; refresh the capture list"),
            Self::Invalid(reason) | Self::Unavailable(reason) => f.write_str(reason),
        }
    }
}
impl std::error::Error for GetError {}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Entry {
    #[serde(flatten)]
    metadata: CaptureMeta,
    synthetic: bool,
    bytes: u64,
    sha256: String,
    file: String,
}

impl Entry {
    fn accepted(&self) -> bool {
        !self.synthetic && (self.metadata.accepted_h || self.metadata.accepted_v)
    }
}

#[derive(Deserialize, Serialize)]
struct Index {
    version: u32,
    entries: Vec<Entry>,
    sha256: String,
}

#[derive(Clone, Copy)]
struct Policy {
    accepted_count: usize,
    accepted_bytes: u64,
    other_count: usize,
    other_bytes: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            accepted_count: 96,
            accepted_bytes: 192 * 1024 * 1024,
            other_count: 32,
            other_bytes: 64 * 1024 * 1024,
        }
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn payload_name(metadata: &CaptureMeta, sha256: &str) -> String {
    format!(
        "{}-{:020}-{sha256}.json",
        digest(metadata.id.as_bytes()),
        metadata.generation
    )
}

/// Generated names only: an acquisition ID is never interpreted as a path.
fn name_parts(name: &str) -> Option<(&str, u64, &str)> {
    let text = name.strip_suffix(".json")?;
    let mut parts = text.split('-');
    let (id, generation, payload) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !valid_hash(id) || !valid_hash(payload) || generation.len() != 20 {
        return None;
    }
    Some((id, generation.parse().ok()?, payload))
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= MAX_ID_BYTES,
        "invalid acquisition ID length"
    );
    ensure!(!id.contains('\0'), "invalid acquisition ID");
    Ok(())
}

fn metadata_from_json(json: &str) -> Result<(CaptureMeta, bool)> {
    ensure!(
        !json.is_empty() && json.len() <= MAX_RESULT_BYTES,
        "saved result exceeds 30 MiB"
    );
    let result: TuneResult =
        serde_json::from_str(json).context("invalid saved TUNE result JSON")?;
    ensure!(
        result.schema_version == 1,
        "unsupported saved result schema"
    );
    validate_id(&result.acquisition_id)?;
    ensure!(
        result.generation > 0 && result.source_time_ms > 0,
        "result has no acquisition identity"
    );
    ensure!(
        result.result_kind != "failure",
        "failure snapshots are not completed measurements"
    );
    ensure!(
        !result.sources.is_empty(),
        "result has no source provenance"
    );
    if let Some(injection) = &result.injection {
        ensure!(
            injection.acquisition_id == result.acquisition_id
                && injection.source_time_ms == result.source_time_ms,
            "injection measurement differs from the saved acquisition"
        );
    }
    let mut sources = HashSet::new();
    for source in &result.sources {
        ensure!(
            !source.id.is_empty() && sources.insert(&source.id),
            "invalid source identities"
        );
        ensure!(
            !source.source_key.is_empty()
                && !source.source_stream_id.is_empty()
                && source.sample_count > 0,
            "result has incomplete source provenance"
        );
    }
    for (name, plane) in &result.planes {
        ensure!(
            matches!(name.as_str(), "H" | "V"),
            "unknown saved result plane"
        );
        ensure!(
            plane.spectrum_tune.iter().all(|q| q.is_finite())
                && plane.spectrum_tune.windows(2).all(|q| q[0] < q[1]),
            "invalid spectrum coordinates"
        );
        ensure!(
            plane
                .windows
                .windows(2)
                .all(|w| w[0].center_turn < w[1].center_turn),
            "invalid window order"
        );
        for window in &plane.windows {
            ensure!(
                window.start_turn < window.end_turn_exclusive
                    && window.center_turn >= window.start_turn
                    && window.center_turn < window.end_turn_exclusive,
                "invalid saved window bounds"
            );
            ensure!(
                window.spectrum_power.is_empty()
                    || window.spectrum_power.len() == plane.spectrum_tune.len(),
                "invalid saved spectrum length"
            );
        }
    }
    let accepted = |name: &str| {
        result
            .effective_spec
            .planes
            .get(name)
            .is_some_and(|spec| spec.enabled)
            && result.planes.get(name).is_some_and(|plane| {
                matches!(plane.state.as_str(), "valid" | "ok")
                    && plane.q.is_some_and(f64::is_finite)
            })
    };
    Ok((
        CaptureMeta {
            id: result.acquisition_id.clone(),
            source_time_ms: result.source_time_ms,
            generation: result.generation,
            configuration_revision: result.configuration_revision,
            accepted_h: accepted("H"),
            accepted_v: accepted("V"),
        },
        result.synthetic,
    ))
}

fn result_entry(json: &str) -> Result<Entry> {
    let (metadata, synthetic) = metadata_from_json(json)?;
    let sha256 = digest(json.as_bytes());
    Ok(Entry {
        file: payload_name(&metadata, &sha256),
        metadata,
        synthetic,
        bytes: json.len() as u64,
        sha256,
    })
}

fn read_bounded(path: &Path, maximum: usize) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.file_type().is_file(),
        "history path is not a regular file"
    );
    ensure!(
        metadata.len() <= maximum as u64,
        "history file exceeds size limit"
    );
    let file = File::open(path)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= maximum, "history file exceeds size limit");
    Ok(bytes)
}

fn read_index(root: &Path) -> Result<Index> {
    let path = root.join("index.json");
    let bytes = match read_bounded(&path, MAX_INDEX_BYTES) {
        Ok(bytes) => bytes,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(Index {
                version: 1,
                entries: Vec::new(),
                sha256: digest(b"[]"),
            });
        }
        Err(error) => return Err(error),
    };
    let index: Index = serde_json::from_slice(&bytes).context("invalid history index")?;
    ensure!(index.version == 1, "unsupported history index version");
    ensure!(
        index.entries.len() <= 128,
        "history index exceeds count limit"
    );
    ensure!(
        digest(&serde_json::to_vec(&index.entries)?) == index.sha256,
        "history index checksum mismatch"
    );
    let mut ids = HashSet::new();
    let mut counts = [0usize; 2];
    let mut sizes = [0u64; 2];
    for entry in &index.entries {
        validate_id(&entry.metadata.id)?;
        ensure!(
            entry.bytes > 0
                && entry.bytes <= MAX_RESULT_BYTES as u64
                && entry.metadata.source_time_ms > 0
                && entry.metadata.generation > 0,
            "invalid history index entry"
        );
        ensure!(
            valid_hash(&entry.sha256) && entry.file == payload_name(&entry.metadata, &entry.sha256),
            "invalid history payload name"
        );
        ensure!(
            ids.insert(&entry.metadata.id),
            "duplicate history acquisition"
        );
        let bucket = usize::from(!entry.accepted());
        counts[bucket] += 1;
        sizes[bucket] += entry.bytes;
    }
    let policy = Policy::default();
    ensure!(
        counts[0] <= policy.accepted_count
            && sizes[0] <= policy.accepted_bytes
            && counts[1] <= policy.other_count
            && sizes[1] <= policy.other_bytes,
        "history index exceeds retention limits"
    );
    Ok(index)
}

/// Newest acquisitions first. A later reanalysis does not make old beam fresh.
fn newest(a: &CaptureMeta, b: &CaptureMeta) -> std::cmp::Ordering {
    (b.source_time_ms, &b.id).cmp(&(a.source_time_ms, &a.id))
}

fn retain_entries<T>(mut entries: Vec<T>, policy: Policy, base: impl Fn(&T) -> &Entry) -> Vec<T> {
    entries.sort_by(|a, b| newest(&base(a).metadata, &base(b).metadata));
    let mut counts = [0usize; 2];
    let mut bytes = [0u64; 2];
    let mut full = [false; 2];
    entries.retain(|entry| {
        let entry = base(entry);
        let (bucket, count_limit, byte_limit) = if entry.accepted() {
            (0, policy.accepted_count, policy.accepted_bytes)
        } else {
            (1, policy.other_count, policy.other_bytes)
        };
        if full[bucket]
            || counts[bucket] >= count_limit
            || entry.bytes > byte_limit.saturating_sub(bytes[bucket])
        {
            full[bucket] = true;
            return false;
        }
        counts[bucket] += 1;
        bytes[bucket] += entry.bytes;
        true
    });
    entries
}

/// Read metadata only, with an exclusive cursor and optional exclusive time bound.
pub fn list(
    state_dir: &Path,
    cursor: Option<&Cursor>,
    limit: usize,
    before_ms: Option<u64>,
) -> Result<Page> {
    capture_page(
        || {
            Ok(read_index(&state_dir.join(HISTORY_DIR))?
                .entries
                .into_iter()
                .map(|entry| entry.metadata)
                .collect())
        },
        cursor,
        limit,
        before_ms,
    )
}

fn capture_page(
    load: impl FnOnce() -> Result<Vec<CaptureMeta>>,
    cursor: Option<&Cursor>,
    limit: usize,
    before_ms: Option<u64>,
) -> Result<Page> {
    ensure!(
        (1..=MAX_LIST_LIMIT).contains(&limit),
        "history list limit must be 1..50"
    );
    if let Some(cursor) = cursor {
        validate_id(&cursor.id)?;
    }
    let mut entries = load()?;
    entries.sort_by(newest);
    let mut matches = entries.into_iter().filter(|meta| {
        before_ms.is_none_or(|before| meta.source_time_ms < before)
            && cursor.is_none_or(|after| {
                (meta.source_time_ms, meta.id.as_str()) < (after.source_time_ms, after.id.as_str())
            })
    });
    let captures: Vec<_> = matches.by_ref().take(limit).collect();
    let next_cursor = matches.next().and_then(|_| {
        captures.last().map(|meta| Cursor {
            source_time_ms: meta.source_time_ms,
            id: meta.id.clone(),
        })
    });
    Ok(Page {
        captures,
        next_cursor,
    })
}

/// Fetch exactly the listed generation, never silently substitute a new analysis.
pub fn get(
    state_dir: &Path,
    id: &str,
    generation: u64,
) -> std::result::Result<SavedResult, GetError> {
    validate_id(id).map_err(|e| GetError::Invalid(e.to_string()))?;
    if generation == 0 {
        return Err(GetError::Invalid("generation must be positive".into()));
    }
    let root = state_dir.join(HISTORY_DIR);
    let index = read_index(&root)
        .map_err(|e| GetError::Unavailable(format!("history index unavailable: {e:#}")))?;
    let entry = index
        .entries
        .into_iter()
        .find(|entry| entry.metadata.id == id && entry.metadata.generation == generation)
        .ok_or(GetError::Expired)?;
    let bytes =
        read_bounded(&root.join("payloads").join(&entry.file), MAX_RESULT_BYTES).map_err(|e| {
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                GetError::Expired
            } else {
                GetError::Unavailable(format!("saved result unavailable: {e:#}"))
            }
        })?;
    verify_result(&entry, bytes)
}

fn verify_result(entry: &Entry, bytes: Vec<u8>) -> std::result::Result<SavedResult, GetError> {
    if bytes.len() as u64 != entry.bytes || digest(&bytes) != entry.sha256 {
        return Err(GetError::Unavailable(
            "saved result checksum mismatch".into(),
        ));
    }
    let json = String::from_utf8(bytes)
        .map_err(|_| GetError::Unavailable("saved result is not UTF-8".into()))?;
    let (metadata, synthetic) = metadata_from_json(&json)
        .map_err(|e| GetError::Unavailable(format!("saved result invalid: {e:#}")))?;
    if metadata != entry.metadata || synthetic != entry.synthetic {
        return Err(GetError::Unavailable(
            "saved result metadata mismatch".into(),
        ));
    }
    Ok(SavedResult { metadata, json })
}

fn atomic_write(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("history path has no parent"))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let temporary = parent.join(format!(".write-{}-{nonce}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        public_permissions(&temporary, false)?;
        file.sync_all()?;
        if replace {
            fs::rename(&temporary, path)?;
        } else {
            match fs::hard_link(&temporary, path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    ensure!(
                        read_bounded(path, MAX_RESULT_BYTES)? == bytes,
                        "conflicting immutable history payload"
                    );
                }
                Err(e) => return Err(e.into()),
            }
            fs::remove_file(&temporary)?;
        }
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Only this controls-visible history is shared with the read-only query uid.
/// In particular, never change the parent state directory or raw-input files.
fn public_permissions(path: &Path, directory: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = if directory { 0o755 } else { 0o644 };
        fs::set_permissions(path, fs::Permissions::from_mode(permissions))?;
    }
    #[cfg(not(unix))]
    let _ = (path, directory);
    Ok(())
}

fn history_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_dir(),
        "unsafe history directory"
    );
    public_permissions(path, true)
}

struct Store {
    root: PathBuf,
    entries: Vec<Entry>,
    policy: Policy,
    _lock: File,
}

impl Store {
    fn open(state_dir: &Path, policy: Policy) -> Result<Self> {
        let root = state_dir.join(HISTORY_DIR);
        history_directory(&root)?;
        history_directory(&root.join("payloads"))?;
        let lock_path = root.join("writer.lock");
        if let Ok(metadata) = fs::symlink_metadata(&lock_path) {
            ensure!(metadata.file_type().is_file(), "unsafe history writer lock");
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock_exclusive()
            .context("another history writer owns this state directory")?;
        let mut store = Self {
            root,
            entries: Vec::new(),
            policy,
            _lock: lock,
        };
        store.recover()?;
        Ok(store)
    }

    fn retain(&self, entries: Vec<Entry>) -> Vec<Entry> {
        retain_entries(entries, self.policy, |entry| entry)
    }

    fn commit_index(&mut self, entries: Vec<Entry>) -> Result<()> {
        for entry in &entries {
            // Also repair modes of intact payloads recovered from an older build.
            public_permissions(&self.root.join("payloads").join(&entry.file), false)?;
        }
        let sha256 = digest(&serde_json::to_vec(&entries)?);
        let bytes = serde_json::to_vec(&Index {
            version: 1,
            entries: entries.clone(),
            sha256,
        })?;
        ensure!(
            bytes.len() <= MAX_INDEX_BYTES,
            "history index exceeds byte limit"
        );
        atomic_write(&self.root.join("index.json"), &bytes, true)?;
        self.entries = entries;
        self.cleanup()
    }

    fn payload_files(&self) -> Result<Vec<fs::DirEntry>> {
        let entries = fs::read_dir(self.root.join("payloads"))?
            .take(MAX_RECOVERY_FILES + 1)
            .collect::<io::Result<Vec<_>>>()?;
        ensure!(
            entries.len() <= MAX_RECOVERY_FILES,
            "history directory exceeds recovery file limit"
        );
        Ok(entries)
    }

    fn cleanup(&self) -> Result<()> {
        let wanted: HashSet<_> = self
            .entries
            .iter()
            .map(|entry| entry.file.as_str())
            .collect();
        for file in self.payload_files()? {
            let name = file.file_name();
            let name = name.to_string_lossy();
            if (name_parts(&name).is_some() && !wanted.contains(name.as_ref()))
                || (name.starts_with(".write-") && name.ends_with(".tmp"))
            {
                // remove_file removes a symlink itself, never its target.
                if !file.file_type()?.is_dir() {
                    fs::remove_file(file.path())?;
                }
            }
        }
        File::open(self.root.join("payloads"))?.sync_all()?;
        for file in fs::read_dir(&self.root)?.take(MAX_RECOVERY_FILES + 1) {
            let file = file?;
            let name = file.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".write-") && name.ends_with(".tmp") && !file.file_type()?.is_dir()
            {
                fs::remove_file(file.path())?;
            }
        }
        Ok(())
    }

    fn recover(&mut self) -> Result<()> {
        // A known newer generation must not fall back to an older orphan if
        // the newer payload is corrupt or missing.
        let mut floors = HashMap::<String, u64>::new();
        if let Ok(index) = read_index(&self.root) {
            for entry in index.entries {
                floors.insert(
                    digest(entry.metadata.id.as_bytes()),
                    entry.metadata.generation,
                );
            }
        }
        let files = self.payload_files()?;
        for file in &files {
            let name = file.file_name();
            if let Some((id, generation, _)) = name.to_str().and_then(name_parts) {
                floors
                    .entry(id.into())
                    .and_modify(|g| *g = (*g).max(generation))
                    .or_insert(generation);
            }
        }
        let mut total_bytes = 0u64;
        let mut candidates = BTreeMap::<String, Entry>::new();
        let mut conflicts = HashSet::new();
        let mut invalid = 0usize;
        for file in files {
            let name = file.file_name();
            let Some((id_hash, generation, sha256)) = name.to_str().and_then(name_parts) else {
                continue;
            };
            if floors.get(id_hash) != Some(&generation) {
                continue;
            }
            let metadata = fs::symlink_metadata(file.path())?;
            if !metadata.file_type().is_file() || metadata.len() > MAX_RESULT_BYTES as u64 {
                invalid += 1;
                continue;
            }
            total_bytes = total_bytes.saturating_add(metadata.len());
            ensure!(
                total_bytes <= MAX_RECOVERY_BYTES,
                "history recovery exceeds byte limit"
            );
            let candidate = (|| -> Result<Entry> {
                let bytes = read_bounded(&file.path(), MAX_RESULT_BYTES)?;
                ensure!(digest(&bytes) == sha256, "payload checksum mismatch");
                let json = std::str::from_utf8(&bytes)?;
                let (metadata, synthetic) = metadata_from_json(json)?;
                ensure!(
                    digest(metadata.id.as_bytes()) == id_hash && metadata.generation == generation,
                    "payload identity mismatch"
                );
                Ok(Entry {
                    metadata,
                    synthetic,
                    bytes: bytes.len() as u64,
                    sha256: sha256.into(),
                    file: name.to_string_lossy().into_owned(),
                })
            })();
            match candidate {
                Ok(entry) => {
                    if candidates
                        .insert(entry.metadata.id.clone(), entry.clone())
                        .is_some_and(|prior| prior != entry)
                    {
                        conflicts.insert(entry.metadata.id);
                    }
                }
                Err(_) => invalid += 1,
            }
        }
        if invalid > 0 || !conflicts.is_empty() {
            eprintln!(
                "TUNE history recovery ignored {invalid} invalid payloads and {} conflicting identities",
                conflicts.len()
            );
        }
        let entries = candidates
            .into_values()
            .filter(|entry| !conflicts.contains(&entry.metadata.id))
            .collect();
        let entries = self.retain(entries);
        self.commit_index(entries)
    }

    fn insert(&mut self, json: String) -> Result<()> {
        let entry = result_entry(&json)?;
        let metadata = &entry.metadata;
        if let Some(prior) = self
            .entries
            .iter()
            .find(|entry| entry.metadata.id == metadata.id)
        {
            if prior.metadata.generation > metadata.generation {
                return Ok(());
            }
            ensure!(
                prior.metadata.source_time_ms == metadata.source_time_ms,
                "acquisition ID source time changed"
            );
            if prior.metadata.generation == metadata.generation {
                // latest-result.json adds a newline after writing exactly the
                // compact JSON stored by the live history writer.
                let matches_retained_file = json
                    .strip_suffix('\n')
                    .is_some_and(|body| digest(body.as_bytes()) == prior.sha256);
                ensure!(
                    prior.sha256 == entry.sha256 || matches_retained_file,
                    "conflicting result for the same acquisition generation"
                );
                return Ok(());
            }
        }
        let mut entries: Vec<_> = self
            .entries
            .iter()
            .filter(|prior| prior.metadata.id != entry.metadata.id)
            .cloned()
            .collect();
        entries.push(entry.clone());
        let entries = self.retain(entries);
        // A late completion older than the retention window need not touch disk.
        if entries.iter().any(|retained| retained.file == entry.file) {
            atomic_write(
                &self.root.join("payloads").join(&entry.file),
                json.as_bytes(),
                false,
            )?;
        }
        self.commit_index(entries)
    }
}

struct LimitedBytes(Vec<u8>);
impl Write for LimitedBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RESULT_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("saved result exceeds 30 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(result: &TuneResult) -> Result<String> {
    let mut bytes = LimitedBytes(Vec::new());
    serde_json::to_writer(&mut bytes, result)?;
    Ok(String::from_utf8(bytes.0)?)
}

/// A single bounded writer. Queue saturation is explicit; the acquisition and
/// heartbeat loop never waits for serialization, filesystem work or retention.
pub struct Writer {
    sender: mpsc::SyncSender<Arc<TuneResult>>,
}

impl Writer {
    pub fn start(state_dir: &Path) -> Result<Self> {
        let mut store = Store::open(state_dir, Policy::default())?;
        let seed = match read_bounded(&state_dir.join("latest-result.json"), MAX_RESULT_BYTES) {
            Ok(bytes) => Some(String::from_utf8(bytes).context("retained result is not UTF-8")),
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                None
            }
            Err(error) => Some(Err(error)),
        };
        let (sender, receiver) = mpsc::sync_channel::<Arc<TuneResult>>(2);
        let state_dir = state_dir.to_owned();
        thread::Builder::new()
            .name("tune-history".into())
            .spawn(move || {
                let mut needs_recovery = false;
                if let Some(seed) = seed {
                    if let Err(error) = seed.and_then(|json| store.insert(json)) {
                        eprintln!("TUNE history seed unavailable: {error:#}");
                        needs_recovery = true;
                    }
                }
                for result in receiver {
                    // A generation updates one beam-confirmed shot. This writer
                    // already runs off the acquisition and controls threads.
                    if let Err(error) = super::recent::update_trajectory(&state_dir, &result) {
                        eprintln!("Recent injection trajectory unavailable: {error:#}");
                    }
                    // Do not accumulate more orphan files after an index/cleanup
                    // failure. Reconcile first, or leave history explicitly degraded.
                    if needs_recovery {
                        if let Err(error) = store.recover() {
                            eprintln!("TUNE history recovery failed: {error:#}");
                            continue;
                        }
                        needs_recovery = false;
                    }
                    if let Err(error) = encode(&result).and_then(|json| store.insert(json)) {
                        eprintln!("TUNE completed result was not retained: {error:#}");
                        needs_recovery = true;
                    }
                }
            })
            .context("start TUNE history writer")?;
        Ok(Self { sender })
    }

    pub fn enqueue(&self, result: TuneResult) -> Result<()> {
        self.enqueue_shared(Arc::new(result))
    }

    pub fn enqueue_shared(&self, result: Arc<TuneResult>) -> Result<()> {
        self.sender.try_send(result).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => {
                anyhow!("TUNE history queue is full; completed result was not retained")
            }
            mpsc::TrySendError::Disconnected(_) => {
                anyhow!("TUNE history writer stopped; completed result was not retained")
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tune::{MeasurementSpec, PlaneResult, SourceProvenance, WindowResult};

    fn result(id: &str, time: u64, generation: u64, accepted: bool) -> TuneResult {
        TuneResult {
            schema_version: 1,
            algorithm: "ensemble-v1".into(),
            software_version: "test".into(),
            generation,
            acquisition_id: id.into(),
            source_time_ms: time,
            processed_at_ms: time + 10_000,
            configuration_revision: generation,
            result_kind: "live".into(),
            synthetic: false,
            processing_ms: 20,
            superseded_acquisitions: 0,
            effective_spec: MeasurementSpec::default(),
            injection: None,
            sources: vec![SourceProvenance {
                id: "HP101".into(),
                source_key: "HP101:P".into(),
                source_stream_id: format!("{time}-1"),
                intensity_stream_id: Some(format!("{time}-1")),
                sample_count: 100,
                intensity_sample_count: Some(100),
            }],
            planes: BTreeMap::from([(
                "H".into(),
                PlaneResult {
                    state: if accepted { "valid" } else { "suppressed" }.into(),
                    q: accepted.then_some(0.25),
                    candidate_q: Some(0.25),
                    spectrum_tune: vec![0.2, 0.3],
                    windows: vec![WindowResult {
                        start_turn: 10,
                        end_turn_exclusive: 30,
                        center_turn: 20,
                        state: "suppressed".into(),
                        candidate_q: Some(0.25),
                        spectrum_power: vec![Some(0.1), None],
                        ..WindowResult::default()
                    }],
                    ..PlaneResult::default()
                },
            )]),
            warnings: vec![],
        }
    }

    fn insert(store: &mut Store, result: TuneResult) {
        store.insert(encode(&result).unwrap()).unwrap();
    }

    fn ids(dir: &Path) -> Vec<String> {
        list(dir, None, 50, None)
            .unwrap()
            .captures
            .into_iter()
            .map(|meta| meta.id)
            .collect()
    }

    fn orphan(dir: &Path, result: &TuneResult) -> PathBuf {
        let json = encode(result).unwrap();
        let (metadata, _) = metadata_from_json(&json).unwrap();
        let path = dir
            .join(HISTORY_DIR)
            .join("payloads")
            .join(payload_name(&metadata, &digest(json.as_bytes())));
        atomic_write(&path, json.as_bytes(), false).unwrap();
        path
    }

    #[test]
    fn missing_history_is_empty_and_readers_never_create_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            list(dir.path(), None, 50, None)
                .unwrap()
                .captures
                .is_empty()
        );
        assert!(matches!(get(dir.path(), "beam", 1), Err(GetError::Expired)));
        assert!(!dir.path().join(HISTORY_DIR).exists());
        assert!(list(dir.path(), None, 0, None).is_err());
        assert!(list(dir.path(), None, 51, None).is_err());
        assert!(matches!(get(dir.path(), "", 1), Err(GetError::Invalid(_))));
        assert!(matches!(
            get(dir.path(), "beam", 0),
            Err(GetError::Invalid(_))
        ));
    }

    #[test]
    fn list_uses_acquisition_time_and_exclusive_stable_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        for (id, time, generation) in [("a", 30, 1), ("b", 30, 2), ("c", 20, 3), ("d", 10, 4)] {
            insert(&mut store, result(id, time, generation, true));
        }
        // Reanalysis changes neither acquisition age nor list position.
        insert(&mut store, result("d", 10, 100, true));
        let page = list(dir.path(), None, 2, None).unwrap();
        assert_eq!(
            page.captures
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        let next = list(dir.path(), page.next_cursor.as_ref(), 2, None).unwrap();
        assert_eq!(
            next.captures
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["c", "d"]
        );
        assert!(next.next_cursor.is_none());
        assert_eq!(next.captures[1].generation, 100);
        let before = list(dir.path(), None, 50, Some(30)).unwrap();
        assert_eq!(before.captures.len(), 2);
        assert_eq!(before.captures[0].id, "c");
    }

    #[test]
    fn raw_seed_and_encoding_are_byte_identical_and_pinned_reads_are_owned() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        let original = result("beam", 100, 1, true);
        assert_eq!(
            encode(&original).unwrap().as_bytes(),
            serde_json::to_vec(&original).unwrap()
        );
        let raw = format!(" \n{}\n", serde_json::to_string_pretty(&original).unwrap());
        store.insert(raw.clone()).unwrap();
        let pinned = get(dir.path(), "beam", 1).unwrap();
        assert_eq!(pinned.json, raw);
        assert!(pinned.metadata.accepted_h && !pinned.metadata.accepted_v);
        insert(&mut store, result("beam", 100, 2, false));
        assert!(matches!(get(dir.path(), "beam", 1), Err(GetError::Expired)));
        let latest = get(dir.path(), "beam", 2).unwrap();
        assert_eq!(latest.metadata.configuration_revision, 2);
        assert!(!latest.metadata.accepted_h);
        assert_eq!(pinned.json, raw); // No server-side selection or pin is shared.
        insert(&mut store, original); // An older completion cannot overwrite it.
        assert_eq!(get(dir.path(), "beam", 2).unwrap().json, latest.json);
        store.insert(format!("{}\n", latest.json)).unwrap();
        assert_eq!(get(dir.path(), "beam", 2).unwrap().json, latest.json);
        let mut conflict = result("beam", 100, 2, true);
        assert!(store.insert(encode(&conflict).unwrap()).is_err());
        conflict.generation = 3;
        conflict.source_time_ms = 101;
        assert!(store.insert(encode(&conflict).unwrap()).is_err());
    }

    #[test]
    fn independent_count_quotas_keep_suppressed_and_synthetic_in_other_bucket() {
        let dir = tempfile::tempdir().unwrap();
        let policy = Policy {
            accepted_count: 2,
            other_count: 2,
            ..Policy::default()
        };
        let mut store = Store::open(dir.path(), policy).unwrap();
        for (id, time, accepted, synthetic) in [
            ("a1", 100, true, false),
            ("o1", 150, false, false),
            ("a2", 200, true, false),
            ("o2", 250, true, true),
            ("a3", 300, true, false),
            ("o3", 350, false, false),
        ] {
            let mut measurement = result(id, time, time, accepted);
            measurement.synthetic = synthetic;
            insert(&mut store, measurement);
        }
        assert_eq!(ids(dir.path()), ["o3", "a3", "o2", "a2"]);
        assert!(get(dir.path(), "o2", 250).unwrap().metadata.accepted_h);
        assert_eq!(store.payload_files().unwrap().len(), 4);
        // A very late completion, even with a much larger generation, is old beam.
        insert(&mut store, result("old", 1, 10_000, true));
        assert_eq!(ids(dir.path()), ["o3", "a3", "o2", "a2"]);
        // Moving an old acquisition to the full other bucket removes its old
        // accepted generation, rather than retaining two configurations.
        insert(&mut store, result("a2", 200, 20_000, false));
        assert_eq!(ids(dir.path()), ["o3", "a3", "o2"]);
        assert!(matches!(get(dir.path(), "a2", 200), Err(GetError::Expired)));
    }

    #[test]
    fn independent_byte_quotas_keep_newest_prefix_without_filling_old_holes() {
        let dir = tempfile::tempdir().unwrap();
        let mut middle = result("m", 200, 2, true);
        middle.warnings.push("large".repeat(200));
        let newest = result("n", 300, 3, true);
        let smallest = result("o", 100, 1, true);
        let size = encode(&newest).unwrap().len() as u64;
        let policy = Policy {
            accepted_count: 10,
            accepted_bytes: size * 2,
            other_count: 10,
            other_bytes: 0,
        };
        let mut store = Store::open(dir.path(), policy).unwrap();
        insert(&mut store, smallest);
        insert(&mut store, middle);
        insert(&mut store, newest);
        assert_eq!(ids(dir.path()), ["n"]);
        insert(&mut store, result("suppressed", 400, 4, false));
        assert_eq!(ids(dir.path()), ["n"]);
        assert_eq!(store.payload_files().unwrap().len(), 1);
    }

    #[test]
    fn failure_empty_provenance_and_invalid_shapes_are_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        let mut measurement = result("beam", 100, 1, false);
        measurement.result_kind = "failure".into();
        assert!(store.insert(encode(&measurement).unwrap()).is_err());
        measurement.result_kind = "reprocess".into();
        measurement.sources.clear();
        assert!(store.insert(encode(&measurement).unwrap()).is_err());
        measurement = result("beam", 100, 1, false);
        measurement.planes.get_mut("H").unwrap().windows[0]
            .spectrum_power
            .pop();
        assert!(store.insert(encode(&measurement).unwrap()).is_err());
        measurement = result("beam", 100, 1, true);
        measurement.effective_spec.planes.h.enabled = false;
        insert(&mut store, measurement);
        assert!(!get(dir.path(), "beam", 1).unwrap().metadata.accepted_h);
    }

    #[test]
    fn restart_recovers_orphan_and_corrupt_index_and_removes_only_owned_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        insert(&mut store, result("beam", 100, 1, true));
        drop(store);
        let root = dir.path().join(HISTORY_DIR);
        orphan(dir.path(), &result("beam", 100, 2, true));
        fs::write(root.join("index.json"), b"corrupt index").unwrap();
        fs::write(root.join("payloads/.write-test.tmp"), b"partial").unwrap();
        fs::write(root.join(".write-test.tmp"), b"partial").unwrap();
        fs::write(root.join("payloads/unrelated.txt"), b"leave alone").unwrap();
        assert!(matches!(
            get(dir.path(), "beam", 1),
            Err(GetError::Unavailable(_))
        ));
        let store = Store::open(dir.path(), Policy::default()).unwrap();
        assert_eq!(
            get(dir.path(), "beam", 2)
                .unwrap()
                .metadata
                .configuration_revision,
            2
        );
        assert!(matches!(get(dir.path(), "beam", 1), Err(GetError::Expired)));
        assert!(!root.join(".write-test.tmp").exists());
        assert!(!root.join("payloads/.write-test.tmp").exists());
        assert!(root.join("payloads/unrelated.txt").exists());
        assert_eq!(store.payload_files().unwrap().len(), 2);
    }

    #[test]
    fn missing_or_corrupt_latest_payload_never_resurrects_older_generation() {
        for corrupt in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::open(dir.path(), Policy::default()).unwrap();
            insert(&mut store, result("beam", 100, 2, true));
            let path = store.root.join("payloads").join(&store.entries[0].file);
            drop(store);
            orphan(dir.path(), &result("beam", 100, 1, true));
            if corrupt {
                fs::write(&path, b"corrupt").unwrap();
                assert!(matches!(
                    get(dir.path(), "beam", 2),
                    Err(GetError::Unavailable(_))
                ));
            } else {
                fs::remove_file(&path).unwrap();
                assert!(matches!(get(dir.path(), "beam", 2), Err(GetError::Expired)));
            }
            let store = Store::open(dir.path(), Policy::default()).unwrap();
            assert!(ids(dir.path()).is_empty());
            assert!(store.payload_files().unwrap().is_empty());
        }
    }

    #[test]
    fn conflicting_same_generation_orphans_are_not_chosen_arbitrarily() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        insert(&mut store, result("beam", 100, 1, true));
        drop(store);
        orphan(dir.path(), &result("beam", 100, 1, false));
        let store = Store::open(dir.path(), Policy::default()).unwrap();
        assert!(ids(dir.path()).is_empty());
        assert!(store.payload_files().unwrap().is_empty());
    }

    #[test]
    fn interrupted_index_commit_is_recovered_before_next_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        insert(&mut store, result("first", 100, 1, true));
        let path = store.root.join("index.json");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap(); // Force failure after payload installation.
        assert!(
            store
                .insert(encode(&result("second", 200, 2, true)).unwrap())
                .is_err()
        );
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.payload_files().unwrap().len(), 2);
        assert!(list(dir.path(), None, 50, None).is_err());
        fs::remove_dir(path).unwrap();
        store.recover().unwrap();
        assert_eq!(ids(dir.path()), ["second", "first"]);
    }

    #[test]
    fn serialization_is_bounded_and_ids_never_become_paths() {
        let mut bytes = LimitedBytes(vec![0; MAX_RESULT_BYTES - 1]);
        assert!(bytes.write_all(&[1, 2]).is_err());
        assert_eq!(bytes.0.len(), MAX_RESULT_BYTES - 1);
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        insert(&mut store, result("../../outside", 100, 1, true));
        assert_eq!(
            get(dir.path(), "../../outside", 1).unwrap().metadata.id,
            "../../outside"
        );
        assert_eq!(store.payload_files().unwrap().len(), 1);
        let mut too_long = result(&"x".repeat(MAX_ID_BYTES + 1), 100, 2, true);
        assert!(store.insert(encode(&too_long).unwrap()).is_err());
        too_long.acquisition_id = "oversized".into();
        too_long.warnings = vec!["x".repeat(MAX_RESULT_BYTES)];
        assert!(encode(&too_long).is_err());
    }

    #[test]
    fn queue_saturation_and_stopped_writer_are_explicit() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let writer = Writer { sender };
        writer.enqueue(result("first", 100, 1, true)).unwrap();
        assert!(
            writer
                .enqueue(result("second", 200, 2, true))
                .unwrap_err()
                .to_string()
                .contains("full")
        );
        drop(receiver);
        assert!(
            writer
                .enqueue(result("third", 300, 3, true))
                .unwrap_err()
                .to_string()
                .contains("stopped")
        );
    }

    #[test]
    fn asynchronous_writer_seeds_original_text_before_later_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let original = format!(
            "{}\n",
            serde_json::to_string_pretty(&result("seed", 100, 1, true)).unwrap()
        );
        let result_path = dir.path().join("latest-result.json");
        fs::write(&result_path, &original).unwrap();
        let writer = Writer::start(dir.path()).unwrap();
        fs::write(result_path, "overwritten after start").unwrap();
        writer.enqueue(result("new", 200, 2, false)).unwrap();
        assert!(Writer::start(dir.path()).is_err());
        drop(writer);
        let mut complete = false;
        for _ in 0..200 {
            if get(dir.path(), "new", 2).is_ok() {
                let lock = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(dir.path().join(HISTORY_DIR).join("writer.lock"))
                    .unwrap();
                if lock.try_lock_exclusive().is_ok() {
                    complete = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(complete, "writer did not drain its bounded queue");
        assert_eq!(get(dir.path(), "seed", 1).unwrap().json, original);
        assert!(!get(dir.path(), "new", 2).unwrap().metadata.accepted_h);
    }

    #[cfg(unix)]
    #[test]
    fn history_modes_allow_sidecar_reads_without_relaxing_raw_input() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let raw = dir.path().join("latest-input.json");
        fs::write(&raw, b"private raw input").unwrap();
        fs::set_permissions(&raw, fs::Permissions::from_mode(0o600)).unwrap();
        let mut store = Store::open(dir.path(), Policy::default()).unwrap();
        insert(&mut store, result("beam", 100, 1, true));
        for path in [&store.root, &store.root.join("payloads")] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
        for path in [
            store.root.join("index.json"),
            store.root.join("payloads").join(&store.entries[0].file),
        ] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }
        assert_eq!(
            fs::metadata(raw).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}
