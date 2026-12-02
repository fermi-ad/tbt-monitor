//! Isolated analysis of verified archives and retained Delivery Ring waveforms.

mod exact_pairs;
pub mod seed;

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::archive::gate::BeamEvidence;
use crate::archive::storage::{ArchiveRecord, Catalog, early_intensity_evidence, export_archive};

use super::{
    AcceptedSpec, EnsembleMode, MeasurementSpec, SourceProvenance, SpillInput, TraceInput,
    TuneResult, analysis, history::redis_saved, injection, recent, redis_io::now_ms,
    redis_state::RedisState,
};

const ANALYSIS_VERSION: &str = "paper-best-n-v1";
const REPLAY_KIND: &str = "position_only_replay";
const RETAINED_REPLAY_KIND: &str = "retained_waveform_replay";
const DEADLINE: Duration = Duration::from_secs(120);
const MAX_RESULTS: usize = 16;
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_RESULT_BYTES: usize = 30 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 514 * 1024 * 1024;
const MAX_RECEIPT_BYTES: usize = 64 * 1024;
const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
// accepted-spec.json also holds up to 128 earlier settings receipts.
const MAX_SETTINGS_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
const MAX_SAMPLES: usize = 1_000_000;
const ARCHIVE_TOLERANCE_MS: u64 = 25;

#[derive(Debug, Clone)]
pub struct ReplayOptions {
    pub catalog_dir: PathBuf,
    pub state_dir: PathBuf,
    pub work_dir: PathBuf,
    pub ssh_host: String,
    pub identity_file: PathBuf,
    pub known_hosts: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveEntry {
    pub id: String,
    pub source_time_ms: u64,
    pub capture_status: String,
}

impl From<ArchiveRecord> for ArchiveEntry {
    fn from(record: ArchiveRecord) -> Self {
        Self {
            id: record.event_id,
            source_time_ms: record.target_ms,
            capture_status: record.capture_status,
        }
    }
}

pub enum ReplaySource<'a> {
    Archive(&'a str),
    Saved(&'a TuneResult),
}

#[derive(Debug, Clone)]
pub enum ReplayStatus {
    Pending(String),
    Ready {
        token: String,
        result_json: Arc<str>,
    },
    Busy,
    Expired,
    Failed(String),
}

pub struct ReplayQueue {
    archive: Option<ReplayOptions>,
    retained: Option<RedisState>,
    work_dir: PathBuf,
    state: Arc<Mutex<QueueState>>,
}

#[derive(Default)]
struct QueueState {
    running: Option<Running>,
    cache: VecDeque<Cached>,
    bytes: usize,
    generation: u64,
}

struct Running {
    key: String,
    token: String,
}

struct Cached {
    key: String,
    token: String,
    result: std::result::Result<Arc<str>, String>,
}

impl Cached {
    fn status(&self) -> ReplayStatus {
        match &self.result {
            Ok(result_json) => ReplayStatus::Ready {
                token: self.token.clone(),
                result_json: Arc::clone(result_json),
            },
            Err(message) => ReplayStatus::Failed(message.clone()),
        }
    }

    fn bytes(&self) -> usize {
        match &self.result {
            Ok(json) => json.len(),
            Err(message) => message.len(),
        }
    }
}

impl QueueState {
    fn finish(&mut self, result: std::result::Result<Arc<str>, String>) {
        let running = self
            .running
            .take()
            .expect("one replay worker owns this slot");
        let entry = Cached {
            key: running.key,
            token: running.token,
            result,
        };
        self.bytes += entry.bytes();
        self.cache.push_back(entry);
        while self.cache.len() > MAX_RESULTS || self.bytes > MAX_CACHE_BYTES {
            self.bytes -= self.cache.pop_front().expect("cache exceeds bound").bytes();
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
struct Receipt {
    receipt_version: u32,
    verified: bool,
    event_id: String,
    target_ms: u64,
    relative_path: String,
    remote_path: String,
    sha256: String,
    manifest_sha256: String,
    bytes: u64,
    capture_status: String,
}

impl Receipt {
    fn validate(&self, record: &ArchiveRecord) -> Result<()> {
        ensure!(
            self.receipt_version == 1
                && self.verified
                && self.event_id == record.event_id
                && self.target_ms == record.target_ms
                && self.relative_path == record.relative_path
                && Some(self.remote_path.as_str()) == record.remote_path.as_deref()
                && self.sha256 == record.sha256
                && self.bytes == record.bytes
                && self.capture_status == record.capture_status,
            "Spark receipt differs from the verified catalog"
        );
        ensure!(
            self.bytes > 0 && self.bytes <= MAX_ARCHIVE_BYTES,
            "archive exceeds replay transfer budget"
        );
        for checksum in [&self.sha256, &self.manifest_sha256] {
            ensure!(
                checksum.len() == 64
                    && checksum
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "invalid Spark receipt checksum"
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct WorkerJob {
    archive: ArchiveRecord,
    manifest_sha256: String,
    settings: AcceptedSpec,
    generation: u64,
    recorded_sources: Option<Vec<SourceProvenance>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct OrbitRange {
    pub(crate) start: u16,
    pub(crate) end: u16,
}

impl OrbitRange {
    pub(crate) fn slice(self) -> Result<recent::OrbitSlice> {
        ensure!(
            usize::from(self.start) >= injection::EARLY_TUNE_FIRST_TURN
                && self.start <= self.end
                && usize::from(self.end) <= recent::MAX_ORBIT_TURN,
            "orbit requires 2 <= start <= end <= {}",
            recent::MAX_ORBIT_TURN
        );
        Ok(recent::OrbitSlice::Range {
            start: self.start,
            end: self.end,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct RetainedWorkerJob {
    capture_id: String,
    capture_generation: u64,
    settings: AcceptedSpec,
    private_spec: bool,
    generation: u64,
    orbit: Option<OrbitRange>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReplayJob {
    Archive(WorkerJob),
    Retained(RetainedWorkerJob),
}

#[derive(Serialize)]
struct ReplayProvenance {
    id: String,
    sha256: String,
    manifest_sha256: String,
    capture_status: String,
    beam_start_turn: usize,
    beam_end_turn: usize,
    usable_turns_by_source: BTreeMap<String, usize>,
}

#[derive(Serialize)]
struct ReplayResult {
    #[serde(flatten)]
    tune: TuneResult,
    archive: ReplayProvenance,
}

#[derive(Serialize)]
struct RetainedProvenance {
    id: String,
    generation: u64,
    configuration_revision: u64,
    threshold_override: Option<f64>,
    private_spec: bool,
    waveform_sha256: String,
    waveforms: redis_saved::WaveformStatus,
}

#[derive(Serialize)]
struct RetainedReplayResult {
    #[serde(flatten)]
    tune: TuneResult,
    retained: RetainedProvenance,
    orbit: Option<recent::Page>,
}

impl ReplayQueue {
    pub fn new(options: ReplayOptions) -> Result<Self> {
        ensure!(
            !options.ssh_host.is_empty()
                && !options.ssh_host.starts_with('-')
                && options.ssh_host.len() <= 255
                && options
                    .ssh_host
                    .bytes()
                    .all(|b| { b.is_ascii_alphanumeric() || b"_.@-".contains(&b) }),
            "invalid Spark SSH destination"
        );
        ensure!(
            options.identity_file.is_absolute()
                && options.known_hosts.is_absolute()
                && !options
                    .known_hosts
                    .to_string_lossy()
                    .chars()
                    .any(|c| c == '%' || c.is_whitespace() || c.is_control()),
            "Spark SSH identity and host-key files must use absolute paths"
        );
        Ok(Self {
            work_dir: options.work_dir.clone(),
            archive: Some(options),
            retained: None,
            state: Arc::new(Mutex::new(QueueState::default())),
        })
    }

    pub(crate) fn retained_only(work_dir: PathBuf, redis: RedisState) -> Self {
        Self {
            archive: None,
            retained: Some(redis),
            work_dir,
            state: Arc::new(Mutex::new(QueueState::default())),
        }
    }

    pub(crate) fn with_retained(mut self, redis: RedisState) -> Self {
        self.retained = Some(redis);
        self
    }

    pub(crate) fn archive_configured(&self) -> bool {
        self.archive.is_some()
    }

    pub fn list_archives(
        &self,
        limit: usize,
        before: Option<(u64, &str)>,
        before_ms: Option<u64>,
    ) -> Result<(Vec<ArchiveEntry>, Option<(u64, String)>)> {
        let options = self
            .archive
            .as_ref()
            .context("Spark archive is not configured")?;
        list_archives(&options.catalog_dir, limit, before, before_ms)
    }

    pub fn archive_candidate(&self, source_time_ms: u64) -> Result<Option<String>> {
        let Some(options) = &self.archive else {
            return Ok(None);
        };
        let records = Catalog::open_readonly(&options.catalog_dir)?.list_verified(
            source_time_ms.saturating_sub(ARCHIVE_TOLERANCE_MS),
            source_time_ms.saturating_add(ARCHIVE_TOLERANCE_MS),
            2,
        )?;
        match records.as_slice() {
            [only] => Ok(Some(only.event_id.clone())),
            // Timestamp matching is a hint. Replay confirms the source stream IDs.
            multiple => Ok(multiple
                .iter()
                .find(|record| record.target_ms == source_time_ms)
                .map(|record| record.event_id.clone())),
        }
    }

    pub fn request(
        &self,
        source: ReplaySource<'_>,
        draft: Option<MeasurementSpec>,
    ) -> Result<ReplayStatus> {
        let options = self
            .archive
            .as_ref()
            .context("Spark archive is not configured")?
            .clone();
        let (id, recorded) = match source {
            ReplaySource::Archive(id) => (id.to_owned(), None),
            ReplaySource::Saved(recorded) => {
                let id = self
                    .archive_candidate(recorded.source_time_ms)?
                    .context("no unambiguous verified Spark archive for the recorded capture")?;
                (id, Some(recorded))
            }
        };
        let target_ms = archive_time(&id)?;
        let (archive, raw_receipt) = Catalog::open_readonly(&options.catalog_dir)?
            .verified_archive(&id)?
            .context("verified archive is unavailable in the catalog")?;
        ensure!(
            archive.target_ms == target_ms && raw_receipt.len() <= MAX_RECEIPT_BYTES,
            "invalid archive catalog metadata"
        );
        let receipt: Receipt = serde_json::from_str(&raw_receipt)?;
        receipt.validate(&archive)?;
        let mut settings = self.settings(recorded)?;
        if let Some(draft) = draft {
            settings.spec = draft;
        }
        settings.spec.validate()?;
        settings.spec.quality.require_intensity = false;

        let mut recorded_sources = recorded.map(|result| result.sources.clone());
        if let Some(sources) = recorded_sources.as_mut() {
            sources.sort_by(|a, b| {
                a.id.cmp(&b.id)
                    .then_with(|| a.source_key.cmp(&b.source_key))
            });
        }
        let key = job_key(&archive, &settings, recorded_sources.as_deref())?;
        self.submit(key, move |generation, deadline| {
            let job = WorkerJob {
                archive,
                manifest_sha256: receipt.manifest_sha256.clone(),
                settings,
                generation,
                recorded_sources,
            };
            process_job(&options, &receipt, &job, deadline)
        })
    }

    pub(crate) fn request_retained(
        &self,
        capture: &TuneResult,
        draft: Option<MeasurementSpec>,
        orbit: Option<OrbitRange>,
    ) -> Result<ReplayStatus> {
        ensure!(
            self.retained.is_some(),
            "Retained waveforms are not configured"
        );
        if let Some(range) = orbit {
            range.slice()?;
        }
        let id = capture.acquisition_id.clone();
        let capture_generation = capture.generation;
        let private_spec = draft.is_some();
        let mut settings = self.settings(Some(capture))?;
        if let Some(draft) = draft {
            settings.spec = draft;
        }
        settings.spec.validate()?;
        let mut hash = Sha256::new();
        serde_json::to_writer(
            &mut hash,
            &(
                RETAINED_REPLAY_KIND,
                &id,
                capture_generation,
                &settings,
                private_spec,
                orbit,
                software_version(),
            ),
        )?;
        let key = format!("{:x}", hash.finalize());
        let work_dir = self.work_dir.clone();
        self.submit(key, move |generation, deadline| {
            let work = replay_work(&work_dir)?;
            let job = RetainedWorkerJob {
                capture_id: id,
                capture_generation,
                settings,
                private_spec,
                generation,
                orbit,
            };
            run_job(work.path(), &job, deadline)
        })
    }

    fn submit(
        &self,
        key: String,
        run: impl FnOnce(u64, Instant) -> Result<Arc<str>> + Send + std::panic::UnwindSafe + 'static,
    ) -> Result<ReplayStatus> {
        let mut state = self.state.lock().expect("replay state lock");
        if let Some(index) = state
            .cache
            .iter()
            .position(|item| item.key == key && item.result.is_ok())
        {
            let hit = state.cache.remove(index).expect("cache hit");
            let status = hit.status();
            state.cache.push_back(hit);
            return Ok(status);
        }
        if let Some(running) = &state.running {
            return Ok(if running.key == key {
                ReplayStatus::Pending(running.token.clone())
            } else {
                ReplayStatus::Busy
            });
        }
        state.generation += 1;
        let generation = state.generation;
        let token = format!("{}-{:x}-{:x}", key, now_ms(), generation);
        state.running = Some(Running {
            key,
            token: token.clone(),
        });
        let state_for_worker = Arc::clone(&self.state);
        let deadline = Instant::now() + DEADLINE;
        let spawned = thread::Builder::new()
            .name("tune-replay".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| run(generation, deadline))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("replay worker panicked")))
                    .map_err(|error| bounded_message(&format!("{error:#}")));
                state_for_worker
                    .lock()
                    .expect("replay state lock")
                    .finish(result);
            });
        if let Err(error) = spawned {
            state.running = None;
            return Err(error).context("start replay supervisor");
        }
        Ok(ReplayStatus::Pending(token))
    }

    pub fn get(&self, token: &str) -> Result<ReplayStatus> {
        ensure!(
            token.len() <= 128 && token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "invalid replay token"
        );
        let mut state = self.state.lock().expect("replay state lock");
        if state.running.as_ref().is_some_and(|job| job.token == token) {
            return Ok(ReplayStatus::Pending(token.to_owned()));
        }
        if let Some(index) = state.cache.iter().position(|item| item.token == token) {
            let hit = state.cache.remove(index).expect("cache hit");
            let status = hit.status();
            state.cache.push_back(hit);
            return Ok(status);
        }
        Ok(ReplayStatus::Expired)
    }

    fn settings(&self, recorded: Option<&TuneResult>) -> Result<AcceptedSpec> {
        if let Some(recorded) = recorded {
            return Ok(AcceptedSpec {
                revision: recorded.configuration_revision,
                spec: recorded.effective_spec.clone(),
            });
        }
        if let Some(redis) = &self.retained {
            return redis.accepted_spec();
        }
        let options = self
            .archive
            .as_ref()
            .context("Spark archive is not configured")?;
        let path = options.state_dir.join("accepted-spec.json");
        match File::open(path) {
            Ok(file) => read_json(file, MAX_SETTINGS_SNAPSHOT_BYTES, "accepted settings"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(AcceptedSpec {
                revision: 0,
                spec: MeasurementSpec::default(),
            }),
            Err(error) => Err(error).context("read accepted settings snapshot"),
        }
    }
}

fn list_archives(
    catalog_dir: &Path,
    limit: usize,
    before: Option<(u64, &str)>,
    before_ms: Option<u64>,
) -> Result<(Vec<ArchiveEntry>, Option<(u64, String)>)> {
    ensure!(
        (1..=50).contains(&limit),
        "archive page limit must be 1..50"
    );
    let cursor_time = before
        .map(|(time, id)| {
            ensure!(
                archive_time(id)? == time,
                "archive cursor disagrees with its timestamp"
            );
            Ok::<_, anyhow::Error>(time)
        })
        .transpose()?;
    let upper = match (cursor_time, before_ms) {
        (Some(cursor), Some(date)) => Some(cursor.min(date)),
        (cursor, date) => cursor.or(date),
    };
    if upper == Some(0) {
        return Ok((Vec::new(), None));
    }
    let through = upper.map_or(i64::MAX as u64, |ms| ms.saturating_sub(1));
    let mut records = Catalog::open_readonly(catalog_dir)?.list_verified(
        0,
        through.min(i64::MAX as u64),
        limit + 1,
    )?;
    let next = if records.len() > limit {
        records.truncate(limit);
        records
            .last()
            .map(|record| (record.target_ms, record.event_id.clone()))
    } else {
        None
    };
    Ok((records.into_iter().map(ArchiveEntry::from).collect(), next))
}

fn archive_time(id: &str) -> Result<u64> {
    let time: u64 = id
        .strip_prefix("spill_")
        .context("invalid archive identity")?
        .parse()?;
    ensure!(
        id == format!("spill_{time}") && time <= i64::MAX as u64,
        "invalid archive identity"
    );
    Ok(time)
}

fn job_key(
    archive: &ArchiveRecord,
    settings: &AcceptedSpec,
    recorded: Option<&[SourceProvenance]>,
) -> Result<String> {
    // Settings revision and source proof are included because the same numerical
    // settings can be selected through different recorded captures.
    let mut hash = Sha256::new();
    serde_json::to_writer(
        &mut hash,
        &(
            &archive.sha256,
            settings,
            ANALYSIS_VERSION,
            injection::ALGORITHM,
            software_version(),
            recorded,
        ),
    )?;
    Ok(format!("{:x}", hash.finalize()))
}

fn software_version() -> String {
    format!(
        "{}+{}",
        env!("CARGO_PKG_VERSION"),
        option_env!("TBT_GIT_REV").unwrap_or("unknown")
    )
}

fn bounded_message(message: &str) -> String {
    message.chars().take(512).collect()
}

fn read_json<T: serde::de::DeserializeOwned>(
    source: impl Read,
    limit: usize,
    label: &str,
) -> Result<T> {
    let mut bytes = Vec::new();
    source.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "{label} exceeds byte limit");
    serde_json::from_slice(&bytes).with_context(|| format!("decode {label}"))
}

fn process_job(
    options: &ReplayOptions,
    receipt: &Receipt,
    job: &WorkerJob,
    deadline: Instant,
) -> Result<Arc<str>> {
    let work = replay_work(&options.work_dir)?;
    let archive_path = work.path().join("capture.tar.zst");
    retrieve_archive(options, receipt, &archive_path, deadline)?;
    run_job(work.path(), job, deadline)
}

fn replay_work(path: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("replay-")
        .tempdir_in(path)
        .context("create private replay scratch directory")
}

fn run_job(work: &Path, job: &impl Serialize, deadline: Instant) -> Result<Arc<str>> {
    let job_path = work.join("job.json");
    let mut job_file = BufWriter::new(File::create(&job_path)?);
    serde_json::to_writer(&mut job_file, job)?;
    job_file.flush()?;
    let errors_path = work.join("errors");
    ensure!(
        Instant::now() < deadline,
        "replay exceeded its 120-second deadline"
    );
    let mut child = Command::new(std::env::current_exe()?)
        .arg("replay-worker")
        .arg("--job")
        .arg(job_path)
        .env("RAYON_NUM_THREADS", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(&errors_path)?)
        .spawn()
        .context("start isolated replay analysis")?;
    let status = wait_child(&mut child, deadline)?;
    if !status.success() {
        let mut bytes = Vec::new();
        File::open(errors_path)?
            .take(2048)
            .read_to_end(&mut bytes)?;
        let error = String::from_utf8_lossy(&bytes);
        bail!("replay analysis failed: {}", bounded_message(error.trim()));
    }
    let mut json = String::new();
    File::open(work.join("result.json"))?
        .take(MAX_RESULT_BYTES as u64 + 1)
        .read_to_string(&mut json)?;
    ensure!(
        !json.is_empty() && json.len() <= MAX_RESULT_BYTES,
        "invalid replay result size"
    );
    ensure!(
        Instant::now() < deadline,
        "replay exceeded its 120-second deadline"
    );
    Ok(json.into())
}

fn wait_child(child: &mut Child, deadline: Instant) -> Result<ExitStatus> {
    let result = loop {
        if Instant::now() >= deadline {
            break Err(anyhow::anyhow!("replay exceeded its 120-second deadline"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => break Err(error.into()),
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn retrieve_archive(
    options: &ReplayOptions,
    receipt: &Receipt,
    destination: &Path,
    deadline: Instant,
) -> Result<()> {
    let host_keys = format!("UserKnownHostsFile={}", options.known_hosts.display());
    let mut ssh = Command::new("/usr/bin/ssh")
        .args([
            "-4",
            "-T",
            "-F",
            "/dev/null",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=5",
            "-o",
            "ServerAliveCountMax=1",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "GSSAPIAuthentication=no",
            "-o",
            "IgnoreUnknown=GSSAPIKeyExchange",
            "-o",
            "GSSAPIKeyExchange=no",
            "-o",
            "PreferredAuthentications=publickey",
            "-o",
            "IdentityAgent=none",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            &host_keys,
            "-i",
        ])
        .arg(&options.identity_file)
        .arg("--")
        .arg(&options.ssh_host)
        .arg("archive-replay-read")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("connect to the Spark archive reader")?;
    let request = serde_json::json!({
        "version": 1,
        "event_id": receipt.event_id,
        "target_ms": receipt.target_ms,
        "sha256": receipt.sha256,
        "bytes": receipt.bytes,
    });
    let send = (|| -> Result<()> {
        let mut input = ssh.stdin.take().expect("piped ssh stdin");
        serde_json::to_writer(&mut input, &request)?;
        input.write_all(b"\n")?;
        Ok(())
    })();
    if let Err(error) = send {
        let _ = ssh.kill();
        let _ = ssh.wait();
        return Err(error).context("send selected archive identity");
    }
    let output = ssh.stdout.take().expect("piped ssh stdout");
    thread::scope(|scope| -> Result<()> {
        let receiver = scope.spawn(|| receive_archive(output, receipt, destination));
        let status = wait_child(&mut ssh, deadline);
        let receive = receiver
            .join()
            .map_err(|_| anyhow::anyhow!("archive reader panicked"))?;
        let status = status?;
        receive?;
        ensure!(status.success(), "Spark archive reader exited {status}");
        Ok(())
    })
}

fn receive_archive(source: impl Read, expected: &Receipt, destination: &Path) -> Result<()> {
    let mut source = BufReader::new(source);
    let mut response = Vec::new();
    (&mut source)
        .take(MAX_RECEIPT_BYTES as u64 + 1)
        .read_until(b'\n', &mut response)?;
    ensure!(
        response.len() <= MAX_RECEIPT_BYTES && response.ends_with(b"\n"),
        "Spark archive reader returned no bounded receipt"
    );
    #[derive(Deserialize)]
    struct Reply {
        ok: bool,
        receipt: Option<Receipt>,
        error: Option<String>,
    }
    let reply: Reply = serde_json::from_slice(&response).context("decode Spark reader response")?;
    if !reply.ok {
        bail!(
            "Spark archive reader rejected the request: {}",
            bounded_message(reply.error.as_deref().unwrap_or("unknown error"))
        );
    }
    ensure!(
        reply.receipt.as_ref() == Some(expected),
        "Spark receipt changed since offload"
    );
    let mut output = BufWriter::new(
        File::options()
            .write(true)
            .create_new(true)
            .open(destination)?,
    );
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut remaining = expected.bytes;
    while remaining > 0 {
        let chunk = remaining.min(buffer.len() as u64) as usize;
        source
            .read_exact(&mut buffer[..chunk])
            .context("truncated Spark archive")?;
        output.write_all(&buffer[..chunk])?;
        digest.update(&buffer[..chunk]);
        remaining -= chunk as u64;
    }
    ensure!(
        source.read(&mut buffer[..1])? == 0,
        "unexpected bytes after Spark archive"
    );
    ensure!(
        format!("{:x}", digest.finalize()) == expected.sha256,
        "Spark archive checksum differs"
    );
    output.flush()?;
    Ok(())
}

/// Run the CPU-bound part in a subprocess so the supervisor can terminate it.
pub fn run_worker(job_path: &Path) -> Result<()> {
    let job: ReplayJob = read_json(File::open(job_path)?, 1024 * 1024, "replay job")?;
    let work = job_path.parent().context("replay job has no directory")?;
    match job {
        ReplayJob::Archive(job) => {
            let output = analyze_archive(&work.join("capture.tar.zst"), work, job)?;
            write_worker_result(work, &output)
        }
        ReplayJob::Retained(job) => {
            let output = analyze_retained_job(job)?;
            write_worker_result(work, &output)
        }
    }
}

fn write_worker_result(work: &Path, result: &impl Serialize) -> Result<()> {
    let destination = File::options()
        .write(true)
        .create_new(true)
        .open(work.join("result.json"))?;
    let mut writer = BufWriter::new(LimitedWriter {
        output: destination,
        remaining: MAX_RESULT_BYTES,
    });
    serde_json::to_writer(&mut writer, result).context("encode bounded replay result")?;
    writer.flush()?;
    Ok(())
}

fn analyze_retained_job(job: RetainedWorkerJob) -> Result<RetainedReplayResult> {
    let redis = RedisState::from_env()?.context("Retained waveforms are not configured")?;
    let saved = redis_saved::get(&redis, &job.capture_id, job.capture_generation)?;
    let capture: TuneResult = serde_json::from_str(&saved.json).context("decode saved capture")?;
    let retained = redis_saved::load_waveforms(&redis, &job.capture_id, job.capture_generation)?
        .context("No retained waveforms for this saved capture")?;
    let tune = analyze_retained(&retained.input, &capture, &job)?;
    let orbit = job
        .orbit
        .map(|range| {
            let orbit = range.slice()?;
            if let Some(page) = project_retained_orbit(&retained, &capture, orbit)? {
                Ok(Some(page))
            } else {
                recent::read_saved_orbit_redis(&redis, &job.capture_id, orbit)
            }
        })
        .transpose()?
        .flatten();
    Ok(RetainedReplayResult {
        retained: RetainedProvenance {
            id: job.capture_id,
            generation: job.capture_generation,
            configuration_revision: job.settings.revision,
            threshold_override: job.settings.spec.quality.beam_threshold_override,
            private_spec: job.private_spec,
            waveform_sha256: retained.sha256,
            waveforms: retained.status,
        },
        tune,
        orbit,
    })
}

pub(crate) fn project_retained_orbit(
    retained: &redis_saved::RetainedWaveforms,
    capture: &TuneResult,
    orbit: recent::OrbitSlice,
) -> Result<Option<recent::Page>> {
    let Some(policy) = &retained.policy else {
        return Ok(None);
    };
    if retained.sources.is_empty() || retained.calibration.is_none() {
        return Ok(None);
    }
    recent::project_retained_orbit(
        &retained.input,
        &retained.sources,
        retained.calibration.as_ref(),
        policy,
        retained.optics.as_deref(),
        capture,
        orbit,
    )
}

fn analyze_retained(
    input: &SpillInput,
    recorded: &TuneResult,
    job: &RetainedWorkerJob,
) -> Result<TuneResult> {
    ensure!(
        input.schema_version == 1
            && input.acquisition_id == recorded.acquisition_id
            && input.source_time_ms == recorded.source_time_ms
            && input.synthetic == recorded.synthetic
            && recorded.acquisition_id == job.capture_id
            && recorded.generation == job.capture_generation
            && recorded.configuration_revision == job.settings.revision,
        "retained waveforms disagree with the selected saved capture"
    );
    ensure!(
        job.private_spec || job.settings.spec == recorded.effective_spec,
        "recorded replay settings disagree with the selected saved capture"
    );
    let sources: Vec<_> = input.traces.iter().map(SourceProvenance::from).collect();
    verify_retained_sources(&recorded.sources, &sources)?;

    let start = Instant::now();
    job.settings.spec.validate()?;
    let planes = analysis::analyze(input, &job.settings.spec);
    Ok(TuneResult {
        schema_version: 1,
        algorithm: ANALYSIS_VERSION.into(),
        software_version: software_version(),
        generation: job.generation,
        acquisition_id: input.acquisition_id.clone(),
        source_time_ms: input.source_time_ms,
        processed_at_ms: now_ms(),
        configuration_revision: job.settings.revision,
        result_kind: RETAINED_REPLAY_KIND.into(),
        synthetic: input.synthetic,
        processing_ms: start.elapsed().as_millis() as u64,
        superseded_acquisitions: recorded.superseded_acquisitions,
        effective_spec: job.settings.spec.clone(),
        // The private spec applies to the full-spill estimator. Preserve the
        // independent injection measurement and its original evidence.
        injection: recorded.injection.clone(),
        sources,
        planes,
        warnings: input.warnings.clone(),
    })
}

fn verify_retained_sources(
    recorded: &[SourceProvenance],
    loaded: &[SourceProvenance],
) -> Result<()> {
    let by_id: BTreeMap<_, _> = recorded.iter().map(|s| (s.id.as_str(), s)).collect();
    ensure!(
        recorded.len() == loaded.len() && recorded.len() == by_id.len(),
        "retained source inventory disagrees with the saved capture"
    );
    let mut matched = std::collections::BTreeSet::new();
    for source in loaded {
        let expected = by_id
            .get(source.id.as_str())
            .with_context(|| format!("unexpected retained source {}", source.id))?;
        ensure!(
            matched.insert(source.id.as_str())
                && expected.source_key == source.source_key
                && expected.source_stream_id == source.source_stream_id
                && expected.sample_count == source.sample_count
                && expected.intensity_stream_id == source.intensity_stream_id
                && expected.intensity_sample_count == source.intensity_sample_count,
            "retained source {} disagrees with the saved capture",
            source.id
        );
    }
    Ok(())
}

struct LimitedWriter<W> {
    output: W,
    remaining: usize,
}

impl<W: Write> Write for LimitedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "replay result exceeds byte budget",
            ));
        }
        let written = self.output.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[derive(Deserialize)]
struct PositionManifest {
    target_ms: u64,
    streams: Vec<PositionStream>,
    stream_inventory: Vec<PositionSource>,
    beam_evidence: serde_json::Value,
    #[serde(default)]
    mode_evidence: serde_json::Value,
    capture_diagnostics: ArchiveDiagnostics,
}

#[derive(Deserialize)]
struct PositionSource {
    stream_key: String,
    bpm_ip: String,
    ring_order: Option<f64>,
}

#[derive(Deserialize)]
struct PositionStream {
    source_id: String,
    #[serde(default)]
    source_endpoint: Option<String>,
    digitizer: String,
    stream_key: String,
    bpm_ip: String,
    stream_id: String,
    plane: String,
    payload_file: PathBuf,
    sample_count: usize,
}

#[derive(Deserialize)]
struct ArchiveBeam {
    window_start: usize,
    window_end: usize,
}

#[derive(Deserialize)]
struct ArchiveDiagnostics {
    status: String,
}

fn analyze_archive(path: &Path, work: &Path, job: WorkerJob) -> Result<ReplayResult> {
    let start = Instant::now();
    let bundle = export_archive(path, work)?;
    let mut manifest_bytes = Vec::new();
    File::open(bundle.join("manifest.json"))?
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut manifest_bytes)?;
    ensure!(
        manifest_bytes.len() <= MAX_MANIFEST_BYTES,
        "archive manifest exceeds byte limit"
    );
    ensure!(
        format!("{:x}", Sha256::digest(&manifest_bytes)) == job.manifest_sha256,
        "archive manifest checksum differs from the verified receipt"
    );
    let manifest_value: serde_json::Value = serde_json::from_slice(&manifest_bytes)?;
    let paired = early_intensity_evidence(&manifest_value)?;
    let manifest = PositionManifest::deserialize(&manifest_value)?;
    ensure!(
        manifest.target_ms == job.archive.target_ms
            && manifest.capture_diagnostics.status == job.archive.capture_status,
        "archive manifest disagrees with the verified catalog"
    );
    let gate_bounds: ArchiveBeam = serde_json::from_value(manifest.beam_evidence.clone())?;
    let mut evidence = manifest.beam_evidence;
    // Early catalog entries omit the redundant free-text reason. All numerical
    // proof fields still have to deserialize and pass archive verification.
    if let Some(fields) = evidence.as_object_mut() {
        fields
            .entry("reason")
            .or_insert_with(|| serde_json::Value::String(String::new()));
    }
    let archive_gate = serde_json::from_value::<BeamEvidence>(evidence).ok();
    let qualified_mode = manifest.mode_evidence["qualified"].as_bool() == Some(true)
        && manifest.streams.iter().all(|row| {
            manifest.mode_evidence["digitizers"][&row.digitizer]["qualified"].as_bool()
                == Some(true)
        });
    if let Some(sources) = &job.recorded_sources {
        verify_recorded_sources(sources, &manifest.streams)?;
    }

    let mut input = SpillInput {
        injection_modes: serde_json::from_value(manifest.mode_evidence.clone()).ok(),
        schema_version: 1,
        acquisition_id: job.archive.event_id.clone(),
        source_time_ms: job.archive.target_ms,
        captured_at_ms: job.archive.target_ms,
        synthetic: false,
        traces: Vec::new(),
        warnings: vec![
            "Full-spill replay uses positions. Full-spill beam fractions are unavailable.".into(),
        ],
    };
    let mut sources = Vec::new();
    let mut usable_turns_by_source = BTreeMap::new();
    let order_by_key: BTreeMap<_, _> = manifest
        .stream_inventory
        .into_iter()
        .filter_map(|source| {
            let order = source.ring_order.filter(|order| order.is_finite())?;
            Some(((source.bpm_ip, source.stream_key), order))
        })
        .collect();
    for row in manifest.streams {
        let samples = read_position(&bundle, &row)?;
        let threshold = paired
            .as_ref()
            .and_then(|p| p.recorded_source(&row.source_id, &row.stream_id))
            .map_or(0.0, |s| s.threshold());
        let usable = samples
            .iter()
            .position(|x| !x.is_finite())
            .unwrap_or(samples.len());
        usable_turns_by_source.insert(row.source_id.clone(), usable);
        sources.push(SourceProvenance {
            id: row.source_id.clone(),
            source_key: row.stream_key.clone(),
            source_stream_id: row.stream_id.clone(),
            intensity_stream_id: None,
            sample_count: row.sample_count,
            intensity_sample_count: None,
        });
        let order = order_by_key
            .get(&(row.bpm_ip, row.stream_key.clone()))
            .copied()
            .or_else(|| row.source_id.get(2..)?.parse::<f64>().ok());
        input.traces.push(TraceInput {
            id: row.source_id,
            plane: row.plane,
            digitizer: row.digitizer,
            ring_order: order.filter(|order| order.is_finite()).unwrap_or_default(),
            source_key: row.stream_key,
            source_stream_id: row.stream_id,
            intensity_stream_id: None,
            beam_threshold: threshold,
            samples,
            intensity: None,
        });
    }
    // Analyze stored turn indices before the full-spill algorithm truncates
    // unequal/nonfinite prefixes. A bad first sample is outside both windows.
    let early_measurement = archive_gate
        .as_ref()
        .filter(|_| qualified_mode)
        .map(|proof| match &paired {
            Some(pairs) => injection::measure_archive_paired(&input, pairs),
            None => injection::measure_archive(&input, proof),
        });
    if early_measurement.is_none() {
        input.warnings.push("injection estimate unavailable: archive beam or acquisition-time mode evidence is missing".into());
    }
    input.traces.retain_mut(|trace| {
        trace.samples.truncate(usable_turns_by_source[&trace.id]);
        if trace.samples.is_empty() {
            input
                .warnings
                .push(format!("{} has no usable position prefix", trace.id));
            return false;
        }
        true
    });
    let mut settings = job.settings;
    // This remains a private analysis parameter, independent of operational quality.
    settings.spec.quality.require_intensity = false;
    settings.spec.validate()?;
    harmonize_position_prefixes(&mut input, &settings.spec);
    let planes = analysis::analyze(&input, &settings.spec);
    Ok(ReplayResult {
        tune: TuneResult {
            schema_version: 1,
            algorithm: ANALYSIS_VERSION.into(),
            software_version: software_version(),
            generation: job.generation,
            acquisition_id: input.acquisition_id,
            source_time_ms: input.source_time_ms,
            processed_at_ms: now_ms(),
            configuration_revision: settings.revision,
            result_kind: REPLAY_KIND.into(),
            synthetic: false,
            processing_ms: start.elapsed().as_millis() as u64,
            superseded_acquisitions: 0,
            effective_spec: settings.spec,
            injection: early_measurement,
            sources,
            planes,
            warnings: input.warnings,
        },
        archive: ReplayProvenance {
            id: job.archive.event_id,
            sha256: job.archive.sha256,
            manifest_sha256: job.manifest_sha256,
            capture_status: job.archive.capture_status,
            beam_start_turn: gate_bounds.window_start,
            beam_end_turn: gate_bounds.window_end,
            usable_turns_by_source,
        },
    })
}

#[cfg(test)]
mod tests;

fn verify_recorded_sources(
    recorded: &[SourceProvenance],
    archived: &[PositionStream],
) -> Result<()> {
    let mut by_id = BTreeMap::new();
    for source in recorded {
        ensure!(
            by_id.insert(source.id.as_str(), source).is_none(),
            "duplicate recorded source ID"
        );
    }
    let mut matched = 0;
    for source in archived {
        let Some(recorded) = by_id.get(source.source_id.as_str()) else {
            continue;
        };
        ensure!(
            recorded.source_key == source.stream_key
                && recorded.source_stream_id == source.stream_id
                && recorded.sample_count == source.sample_count,
            "verified archive disagrees with recorded source {}",
            source.source_id
        );
        matched += 1;
    }
    ensure!(
        matched > 0,
        "verified archive shares no recorded position sources"
    );
    Ok(())
}

fn read_position(bundle: &Path, row: &PositionStream) -> Result<Vec<f32>> {
    ensure!(
        row.sample_count <= MAX_SAMPLES,
        "archive position array exceeds sample limit"
    );
    // The exporter has already rejected links, traversal, and undeclared payloads.
    let mut reader = BufReader::new(File::open(bundle.join(&row.payload_file))?);
    let mut samples = Vec::with_capacity(row.sample_count);
    let mut prefix_ended = false;
    for _ in 0..row.sample_count {
        let mut bytes = [0; 4];
        reader.read_exact(&mut bytes)?;
        let value = f32::from_le_bytes(bytes);
        prefix_ended |= !value.is_finite();
        samples.push(value);
        if prefix_ended && samples.len() >= injection::REQUIRED_TURNS {
            break;
        }
    }
    Ok(samples)
}

fn harmonize_position_prefixes(input: &mut SpillInput, spec: &MeasurementSpec) {
    for plane in ["H", "V"] {
        let plane_spec = spec.planes.get(plane).expect("known replay plane");
        if !plane_spec.enabled {
            continue;
        }
        let mut lengths: Vec<_> = input
            .traces
            .iter()
            .filter(|trace| {
                trace.plane == plane
                    && (plane_spec.mode == EnsembleMode::BestN
                        || plane_spec.members.contains(&trace.id))
            })
            .map(|trace| trace.samples.len())
            .collect();
        let common = match plane_spec.mode {
            EnsembleMode::BestN => {
                lengths.sort_unstable_by(|a, b| b.cmp(a));
                lengths.get(plane_spec.n - 1).copied()
            }
            EnsembleMode::Static => lengths.into_iter().min(),
        };
        let Some(common) = common else {
            continue;
        };
        let common = common.min(spec.analysis_end_turn.unwrap_or(common));
        input.traces.retain_mut(|trace| {
            if trace.plane != plane {
                return true;
            }
            if trace.samples.len() < common {
                input.warnings.push(format!(
                    "{} omitted because its usable position prefix is shorter than {common} turns",
                    trace.id
                ));
                return false;
            }
            trace.samples.truncate(common);
            true
        });
    }
}
