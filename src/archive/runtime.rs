//! Read-only, resumable acquisition for the position archive.
//!
//! The durable cursor belongs to a raw position stream, never to the tune
//! processor's mailbox. One lookahead entry per channel bounds retained-history
//! replay and keeps a missing leading channel from suppressing other boards.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use fs2::FileExt;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::SOURCE_COUNT;
use super::gate::{
    self, BeamEvidence, EARLY_INTENSITY_TURNS, EARLY_INTENSITY_VERSION, GatePolicy, GateTrace,
    ModeEvidence, ModeSample, SourceIntensitySupport,
};
use super::storage::{Catalog, INTENSITY_PREFIX_DIR, Payload};
type StreamEntry = (String, Vec<(Vec<u8>, Vec<u8>)>);
type StreamEntries = Vec<StreamEntry>;

mod redis_io {
    use anyhow::{Context, Result, anyhow};
    use std::time::{SystemTime, UNIX_EPOCH};

    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64
    }

    pub fn stream_id(id: &str) -> Result<(u64, u64)> {
        let (ms, seq) = id
            .split_once('-')
            .ok_or_else(|| anyhow!("invalid stream ID"))?;
        Ok((
            ms.parse().context("invalid stream milliseconds")?,
            seq.parse().context("invalid stream sequence")?,
        ))
    }
}
use crate::tune::runtime::{Source, SourceConfig};

const READ_TIMEOUT: Duration = Duration::from_millis(400);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
pub(crate) const MODE_KEY: &str = "{BPM}:DSP_TEST_MODE_R";
pub(super) const MODE_HISTORY_LIMIT: usize = 256;
const WATCHDOG_MS: u64 = 60_000;
const SOFTWARE: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArchivePolicy {
    pub retention_enabled: bool,
    pub intensity_prefix_turns: usize,
    pub gate: GatePolicy,
    pub source_tolerance_ms: u64,
    pub initial_settle_ms: u64,
    pub position_deadline_ms: u64,
    pub mode_guard_ms: u64,
    pub mode_max_gap_ms: u64,
    pub turn_period_us: f64,
    pub max_samples_per_trace: usize,
    pub max_memory_bytes: u64,
    pub local_reserve_bytes: u64,
    pub local_reserve_fraction: f64,
    pub reader_threads: usize,
    pub poll_interval_ms: u64,
}

impl Default for ArchivePolicy {
    fn default() -> Self {
        Self {
            retention_enabled: false,
            intensity_prefix_turns: 0,
            gate: GatePolicy::default(),
            source_tolerance_ms: 25,
            initial_settle_ms: 250,
            position_deadline_ms: 2_000,
            mode_guard_ms: 1_000,
            mode_max_gap_ms: 2_500,
            turn_period_us: 1.69,
            max_samples_per_trace: 250_000,
            max_memory_bytes: 512 * 1024 * 1024,
            local_reserve_bytes: 20 * 1024 * 1024 * 1024,
            local_reserve_fraction: 0.1,
            reader_threads: 4,
            poll_interval_ms: 250,
        }
    }
}

impl ArchivePolicy {
    pub fn load(path: &Path) -> Result<Self> {
        let policy: Self = serde_json::from_slice(&fs::read(path)?)
            .with_context(|| format!("invalid archive policy {}", path.display()))?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            matches!(self.intensity_prefix_turns, 0 | EARLY_INTENSITY_TURNS),
            "intensity_prefix_turns must be 0 or 1000"
        );
        ensure!(
            self.source_tolerance_ms == 25,
            "source tolerance must be 25 ms"
        );
        ensure!(
            self.gate.window_turns == 512
                && (487..=512).contains(&self.gate.required_turns)
                && (512..=50_000).contains(&self.gate.max_turns)
                && (3..=6).contains(&self.gate.required_houses),
            "archive beam gate requires a 512-turn window, at least 487 joint turns and three houses, within the first 50000 turns"
        );
        ensure!(
            (512..=250_000).contains(&self.max_samples_per_trace),
            "max_samples_per_trace must be 512..250000"
        );
        ensure!(
            (1..=4).contains(&self.reader_threads),
            "reader_threads must be 1..4"
        );
        ensure!(
            (25..=10_000).contains(&self.poll_interval_ms)
                && self.initial_settle_ms >= 25
                && self.initial_settle_ms <= self.position_deadline_ms
                && self.position_deadline_ms <= 10_000,
            "invalid bounded polling/position settling policy"
        );
        ensure!(
            (1_000..=10_000).contains(&self.mode_guard_ms)
                && (1..=2_500).contains(&self.mode_max_gap_ms)
                && self.turn_period_us.is_finite()
                && (1.0..=2.0).contains(&self.turn_period_us),
            "invalid conservative mode interval policy"
        );
        ensure!(
            self.local_reserve_fraction.is_finite()
                && (0.0..1.0).contains(&self.local_reserve_fraction),
            "local reserve fraction must be finite and in [0,1)"
        );
        // Positions and lookahead together occupy at most one inventory. Gate
        // prefixes, a second position-sized encoding allowance, four simultaneous
        // node replies, compression, allocator and application overhead fit here.
        let trace_bytes = self.max_samples_per_trace as u64 * 4;
        let gate_bytes = self.gate.max_turns as u64 * 4;
        let intensity_bytes = self.intensity_prefix_turns as u64 * 4;
        let working_bound = SOURCE_COUNT as u64 * trace_bytes * 2
            + SOURCE_COUNT as u64 * (gate_bytes + intensity_bytes)
            + self.reader_threads as u64 * 16 * trace_bytes
            + 64 * 1024 * 1024;
        ensure!(
            self.max_memory_bytes >= working_bound && self.max_memory_bytes <= 512 * 1024 * 1024,
            "memory policy cannot cover bounded acquisition/encoding buffers within 512 MiB"
        );
        Ok(())
    }
}

fn now_ms() -> u64 {
    redis_io::now_ms()
}

fn endpoint(source: &Source) -> String {
    redis_endpoint(&source.host, source.port, source.db)
}

fn redis_endpoint(host: &str, port: u16, db: u32) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    format!("redis://{host}:{port}/{db}")
}

fn cursor_key(source: &Source) -> String {
    format!("{}|{}", endpoint(source), source.position_key)
}

pub(crate) fn board_number(digitizer: &str) -> Result<u32> {
    let number: u32 = digitizer
        .strip_prefix("digit")
        .ok_or_else(|| anyhow!("digitizer must be digitNN: {digitizer}"))?
        .parse()
        .context("invalid digitizer number")?;
    ensure!(
        (1..=6).contains(&(number / 10)) && number % 10 <= 4,
        "digitizer outside Delivery Ring topology: {digitizer}"
    );
    ensure!(
        digitizer == format!("digit{number}"),
        "noncanonical digitizer identity"
    );
    Ok(number)
}

fn house(source: &Source) -> String {
    let number = board_number(&source.digitizer).expect("validated digitizer");
    format!("house{}", number / 10 * 10)
}

fn bpm_ip(source: &Source) -> String {
    format!(
        "10.200.22.{}",
        board_number(&source.digitizer).expect("validated digitizer")
    )
}

pub(crate) fn channel_matches_board(number: u32, plane: &str, channel: u32) -> bool {
    let house = number / 10;
    let offset = if house % 2 == 0 {
        4 - number % 10
    } else {
        number % 10
    };
    let base = house * 100 + offset * 4 + 1;
    match plane {
        "H" => channel == base || channel == base + 2,
        // The final vertical channel is VPx19 in the existing ring inventory.
        "V" => channel == base + 1 || channel == (base + 3).min(house * 100 + 19),
        _ => false,
    }
}

fn load_sources(path: &Path) -> Result<SourceConfig> {
    let config = SourceConfig::load(path)?;
    ensure!(
        config.sources.len() == SOURCE_COUNT,
        "archive inventory must contain all 120 Delivery Ring position streams"
    );
    let mut boards = BTreeMap::<String, (String, usize, usize)>::new();
    for source in &config.sources {
        let number = board_number(&source.digitizer)?;
        ensure!(
            source.position_key == format!("{{BPM}}:{}:POSITION_RAW_R", source.id)
                && source.intensity_key == format!("{{BPM}}:{}:INTENSITY_RAW_R", source.id),
            "source {} must use its native raw position/intensity keys",
            source.id
        );
        let prefix = if source.plane == "H" { "HP" } else { "VP" };
        let channel: u32 = source
            .id
            .strip_prefix(prefix)
            .ok_or_else(|| anyhow!("source identity/plane mismatch: {}", source.id))?
            .parse()
            .context("invalid BPM channel number")?;
        ensure!(
            source.id == format!("{prefix}{channel}")
                && channel_matches_board(number, &source.plane, channel),
            "source {} does not belong to {} in the Delivery Ring topology",
            source.id,
            source.digitizer
        );
        ensure!(
            source.beam_threshold >= 0.0,
            "negative beam threshold for {}",
            source.id
        );
        let entry = boards
            .entry(source.digitizer.clone())
            .or_insert_with(|| (endpoint(source), 0, 0));
        ensure!(
            entry.0 == endpoint(source),
            "digitizer has conflicting Redis endpoints"
        );
        if source.plane == "H" {
            entry.1 += 1;
        } else {
            entry.2 += 1;
        }
    }
    ensure!(
        boards.len() == 30 && boards.values().all(|(_, h, v)| *h == 2 && *v == 2),
        "archive inventory requires 30 digitizers, each with two H and two V channels"
    );
    // An absent global source remains explicitly unknown in every decision.
    // This permits diagnosis in shadow mode without ever enabling retention.
    Ok(config)
}

pub(crate) fn digest_json<T: Serialize>(value: &T) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(value)?))
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn fnv1a64(bytes: &[u8]) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn short_error(error: impl std::fmt::Display) -> String {
    error.to_string().chars().take(384).collect()
}

/// Durable heartbeat writes are independent of Redis reads and settling waits.
/// A blocked collector cannot look healthy indefinitely merely because this
/// writer is alive: its own progress watchdog terminates the process.
struct Heartbeat {
    status: Arc<Mutex<Value>>,
    progress: Arc<AtomicU64>,
    monotonic_clock: Instant,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
}

impl Heartbeat {
    fn start(state_dir: &Path, initial: Value) -> Result<Self> {
        let status = Arc::new(Mutex::new(initial));
        let monotonic_clock = Instant::now();
        let progress = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let (worker_status, worker_progress, worker_stop, worker_error) = (
            status.clone(),
            progress.clone(),
            stop.clone(),
            error.clone(),
        );
        let path = state_dir.join("status.json");
        let worker = thread::Builder::new()
            .name("archive-heartbeat".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Relaxed) {
                    let now = now_ms();
                    let last_progress = worker_progress.load(Ordering::Relaxed);
                    let monotonic_now =
                        monotonic_clock.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    let progress_age_ms = monotonic_now.saturating_sub(last_progress);
                    if progress_age_ms > WATCHDOG_MS {
                        eprintln!("archive collector progress watchdog expired");
                        std::process::exit(70);
                    }
                    let mut value = match worker_status.lock() {
                        Ok(value) => value.clone(),
                        Err(_) => {
                            eprintln!("archive status worker mutex failed");
                            std::process::exit(70);
                        }
                    };
                    value["updated_at_ms"] = json!(now);
                    value["heartbeat_ms"] = json!(now);
                    value["progress_ms"] = json!(now.saturating_sub(progress_age_ms));
                    value["progress_age_ms"] = json!(progress_age_ms);
                    if let Err(failure) = atomic_json(&path, &value) {
                        if let Ok(mut current) = worker_error.lock() {
                            *current = Some(short_error(failure));
                        }
                        return;
                    }
                    for _ in 0..10 {
                        if worker_stop.load(Ordering::Relaxed) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })?;
        Ok(Self {
            status,
            progress,
            monotonic_clock,
            stop,
            error,
            worker: Some(worker),
        })
    }

    fn touch(&self) -> Result<()> {
        self.progress.store(
            self.monotonic_clock
                .elapsed()
                .as_millis()
                .min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
        if let Some(error) = self
            .error
            .lock()
            .map_err(|_| anyhow!("status worker failed"))?
            .as_ref()
        {
            bail!("durable heartbeat write failed: {error}");
        }
        Ok(())
    }

    fn update(&self, fields: Value) -> Result<()> {
        self.touch()?;
        let mut status = self
            .status
            .lock()
            .map_err(|_| anyhow!("status worker failed"))?;
        if let Some(fields) = fields.as_object() {
            for (key, value) in fields {
                status[key] = value.clone();
            }
        }
        Ok(())
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn atomic_json(path: &Path, value: &Value) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("status path has no parent"))?;
    let temporary = parent.join(format!(".status.{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    serde_json::to_writer(&mut file, value)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn progress(heartbeat: Option<&Heartbeat>) -> Result<()> {
    if let Some(heartbeat) = heartbeat {
        heartbeat.touch()?;
    }
    Ok(())
}

fn wait_until(deadline_ms: u64, heartbeat: Option<&Heartbeat>) -> Result<()> {
    let bounded =
        Instant::now() + Duration::from_millis(deadline_ms.saturating_sub(now_ms()).min(10_000));
    while now_ms() < deadline_ms {
        ensure!(
            Instant::now() <= bounded,
            "bounded archive settling wait expired after a clock change"
        );
        progress(heartbeat)?;
        thread::sleep(Duration::from_millis(
            deadline_ms.saturating_sub(now_ms()).min(100),
        ));
    }
    progress(heartbeat)
}

pub(crate) struct Remote {
    url: String,
    connection: Option<redis::Connection>,
    retry_after: Instant,
    failures: u32,
    reconnects: u64,
    last_success_ms: Option<u64>,
    error: Option<String>,
}

impl Remote {
    pub(crate) fn new(url: String) -> Self {
        Self {
            url,
            connection: None,
            retry_after: Instant::now(),
            failures: 0,
            reconnects: 0,
            last_success_ms: None,
            error: None,
        }
    }

    fn connection(&mut self) -> Result<&mut redis::Connection> {
        if self.connection.is_none() {
            ensure!(
                Instant::now() >= self.retry_after,
                "source reconnect backoff"
            );
            let result = (|| {
                let client = redis::Client::open(self.url.as_str())?;
                let connection = client.get_connection_with_timeout(CONNECT_TIMEOUT)?;
                connection.set_read_timeout(Some(READ_TIMEOUT))?;
                connection.set_write_timeout(Some(READ_TIMEOUT))?;
                Ok::<_, redis::RedisError>(connection)
            })();
            match result {
                Ok(connection) => {
                    self.connection = Some(connection);
                    self.reconnects = self.reconnects.saturating_add(1);
                }
                Err(error) => {
                    self.failed(&error);
                    return Err(error.into());
                }
            }
        }
        self.connection
            .as_mut()
            .ok_or_else(|| anyhow!("source connection unavailable"))
    }

    fn failed(&mut self, error: impl std::fmt::Display) {
        self.connection = None;
        self.failures = self.failures.saturating_add(1);
        let delay = (2_u64.saturating_pow(self.failures.min(5))).min(30);
        self.retry_after = Instant::now() + Duration::from_secs(delay);
        self.error = Some(short_error(error));
    }

    fn succeeded(&mut self) {
        self.failures = 0;
        self.error = None;
        self.last_success_ms = Some(now_ms());
    }

    fn status(&self) -> Value {
        json!({"endpoint": self.url, "connected": self.connection.is_some(),
            "consecutive_failures": self.failures, "reconnects": self.reconnects,
            "last_success_ms": self.last_success_ms, "last_error": self.error,
            "retry_in_ms": self.retry_after.saturating_duration_since(Instant::now()).as_millis()})
    }
}

struct Node {
    digitizer: String,
    indices: Vec<usize>,
    remote: Remote,
    inspected_connection: u64,
    last_info_ms: u64,
    retention: BTreeMap<String, Value>,
}

fn nodes_for(config: &SourceConfig) -> Vec<Node> {
    let mut nodes = BTreeMap::<String, Node>::new();
    for (index, source) in config.sources.iter().enumerate() {
        nodes
            .entry(source.digitizer.clone())
            .or_insert_with(|| Node {
                digitizer: source.digitizer.clone(),
                indices: Vec::new(),
                remote: Remote::new(endpoint(source)),
                inspected_connection: 0,
                last_info_ms: 0,
                retention: BTreeMap::new(),
            })
            .indices
            .push(index);
    }
    nodes.into_values().collect()
}

#[derive(Default, Serialize)]
struct PositionQuality {
    structurally_valid: bool,
    sample_count: usize,
    nonfinite_samples: usize,
    finite_prefix_samples: usize,
    reason: Option<String>,
}

struct Position {
    index: usize,
    id: String,
    ms: u64,
    field_count: usize,
    bytes: Option<Vec<u8>>,
    quality: PositionQuality,
}

fn take_payload(fields: Vec<(Vec<u8>, Vec<u8>)>) -> Result<Vec<u8>> {
    ensure!(fields.len() <= 16, "stream field count exceeds bound");
    let mut payload = None;
    for (key, bytes) in fields {
        if key == b"_" {
            ensure!(payload.is_none(), "duplicate '_' payload field");
            payload = Some(bytes);
        }
    }
    payload.ok_or_else(|| anyhow!("missing '_' payload field"))
}

fn position(index: usize, entry: StreamEntry, policy: &ArchivePolicy) -> Result<Position> {
    let (id, fields) = entry;
    let ms = redis_io::stream_id(&id)?.0;
    let field_count = fields.len();
    let mut quality = PositionQuality::default();
    let bytes = match take_payload(fields).and_then(|bytes| {
        ensure!(
            !bytes.is_empty() && bytes.len() % 4 == 0,
            "position is not a nonempty little-endian f32 payload"
        );
        ensure!(
            bytes.len() / 4 <= policy.max_samples_per_trace,
            "position exceeds sample bound"
        );
        Ok(bytes)
    }) {
        Ok(bytes) => {
            quality.structurally_valid = true;
            quality.sample_count = bytes.len() / 4;
            quality.finite_prefix_samples = quality.sample_count;
            for (sample, chunk) in bytes.chunks_exact(4).enumerate() {
                if !f32::from_le_bytes(chunk.try_into().expect("four-byte chunk")).is_finite() {
                    quality.nonfinite_samples += 1;
                    quality.finite_prefix_samples = quality.finite_prefix_samples.min(sample);
                }
            }
            Some(bytes)
        }
        Err(error) => {
            quality.reason = Some(short_error(error));
            None
        }
    };
    Ok(Position {
        index,
        id,
        ms,
        field_count,
        bytes,
        quality,
    })
}

fn redis_array(value: &redis::Value) -> Option<&[redis::Value]> {
    if let redis::Value::Array(values) = value {
        Some(values)
    } else {
        None
    }
}

fn redis_string(value: &redis::Value) -> Option<String> {
    match value {
        redis::Value::BulkString(bytes) => String::from_utf8(bytes.clone()).ok(),
        redis::Value::SimpleString(value) => Some(value.clone()),
        _ => None,
    }
}

fn parse_stream_info(value: &redis::Value, cursor: Option<&String>) -> Value {
    let mut length = None;
    let mut entries_added = None;
    let mut first_id = None;
    let mut last_id = None;
    if let Some(fields) = redis_array(value) {
        for pair in fields.chunks_exact(2) {
            match redis_string(&pair[0]).as_deref() {
                Some("length") => {
                    if let redis::Value::Int(value) = pair[1] {
                        length = Some(value);
                    }
                }
                Some("entries-added") => {
                    if let redis::Value::Int(value) = pair[1] {
                        entries_added = Some(value);
                    }
                }
                Some("first-entry") => {
                    first_id = redis_array(&pair[1])
                        .and_then(|v| v.first())
                        .and_then(redis_string);
                }
                Some("last-entry") => {
                    last_id = redis_array(&pair[1])
                        .and_then(|v| v.first())
                        .and_then(redis_string);
                }
                _ => {}
            }
        }
    }
    let potential_gap = cursor
        .zip(first_id.as_ref())
        .is_some_and(|(cursor, first)| {
            match (redis_io::stream_id(cursor), redis_io::stream_id(first)) {
                (Ok(cursor), Ok(first)) => first > cursor,
                _ => false,
            }
        });
    json!({"checked_at_ms": now_ms(), "length": length, "entries_added": entries_added,
        "oldest_retained_id": first_id, "newest_retained_id": last_id,
        "durable_cursor": cursor, "potential_retention_gap": potential_gap,
        "lost_count": Value::Null,
        "note": if potential_gap { Some("oldest_retained_id_is_after_cursor; exposure_is_possible_and_missing_event_count_is_unknown") } else { None }})
}

impl Node {
    fn inspect_retention(&mut self, sources: &[Source], cursors: &BTreeMap<String, String>) {
        if self.inspected_connection == self.remote.reconnects
            && now_ms().saturating_sub(self.last_info_ms) < 60_000
        {
            return;
        }
        for index in &self.indices {
            let source = &sources[*index];
            let reply = self.remote.connection().and_then(|connection| {
                redis::cmd("XINFO")
                    .arg("STREAM")
                    .arg(&source.position_key)
                    .query::<redis::Value>(connection)
                    .map_err(Into::into)
            });
            let value = match reply {
                Ok(reply) => parse_stream_info(&reply, cursors.get(&cursor_key(source))),
                Err(error) => json!({"checked_at_ms": now_ms(), "unavailable": short_error(error)}),
            };
            self.retention.insert(source.position_key.clone(), value);
        }
        self.inspected_connection = self.remote.reconnects;
        self.last_info_ms = now_ms();
    }

    fn positions(
        &mut self,
        wanted: &[bool],
        sources: &[Source],
        cursors: &BTreeMap<String, String>,
        policy: &ArchivePolicy,
        latest: bool,
    ) -> Vec<Position> {
        let indices: Vec<usize> = self
            .indices
            .iter()
            .copied()
            .filter(|i| wanted[*i])
            .collect();
        if indices.is_empty() {
            return Vec::new();
        }
        if self.remote.connection().is_err() {
            return Vec::new();
        }
        self.inspect_retention(sources, cursors);
        let mut pipeline = redis::pipe();
        for index in &indices {
            let source = &sources[*index];
            if latest {
                pipeline
                    .cmd("XREVRANGE")
                    .arg(&source.position_key)
                    .arg("+")
                    .arg("-")
                    .arg("COUNT")
                    .arg(1);
            } else {
                let start = cursors
                    .get(&cursor_key(source))
                    .map_or_else(|| "-".into(), |id| format!("({id}"));
                pipeline
                    .cmd("XRANGE")
                    .arg(&source.position_key)
                    .arg(start)
                    .arg("+")
                    .arg("COUNT")
                    .arg(1);
            }
        }
        let reply = self.remote.connection().and_then(|connection| {
            pipeline
                .query::<Vec<StreamEntries>>(connection)
                .map_err(Into::into)
        });
        match reply {
            Ok(replies) => {
                if replies.len() != indices.len() || replies.iter().any(|entries| entries.len() > 1)
                {
                    self.remote
                        .failed("raw position reply exceeded requested record bound");
                    return Vec::new();
                }
                self.remote.succeeded();
                let mut out = Vec::with_capacity(indices.len());
                for (index, entries) in indices.into_iter().zip(replies) {
                    if let Some(entry) = entries.into_iter().next() {
                        if let Some(cursor) = cursors.get(&cursor_key(&sources[index])) {
                            if redis_io::stream_id(&entry.0).ok()
                                <= redis_io::stream_id(cursor).ok()
                            {
                                continue;
                            }
                        }
                        match position(index, entry, policy) {
                            Ok(entry) => out.push(entry),
                            Err(error) => {
                                self.remote.error = Some(short_error(error));
                            }
                        }
                    }
                }
                out
            }
            Err(error) => {
                self.remote.failed(error);
                Vec::new()
            }
        }
    }

    fn status(&self) -> Value {
        json!({"digitizer": self.digitizer, "transport": self.remote.status(),
            "retention": self.retention})
    }
}

fn discover(
    nodes: &mut [Node],
    sources: &[Source],
    cursors: &BTreeMap<String, String>,
    wanted: &[bool],
    policy: &ArchivePolicy,
    pool: &rayon::ThreadPool,
    latest: bool,
    heartbeat: Option<&Heartbeat>,
) -> Result<Vec<Position>> {
    progress(heartbeat)?;
    let batches: Vec<Vec<Position>> = pool.install(|| {
        nodes
            .par_iter_mut()
            .map(|node| node.positions(wanted, sources, cursors, policy, latest))
            .collect()
    });
    progress(heartbeat)?;
    Ok(batches.into_iter().flatten().collect())
}

fn empty_positions() -> Vec<Option<Position>> {
    (0..SOURCE_COUNT).map(|_| None).collect()
}

fn insert_positions(slots: &mut [Option<Position>], positions: Vec<Position>) -> Result<()> {
    for position in positions {
        let index = position.index;
        ensure!(
            slots[index].is_none(),
            "position lookahead slot overwritten"
        );
        slots[index] = Some(position);
    }
    Ok(())
}

fn take_bucket(
    pending: &mut [Option<Position>],
    event: &mut [Option<Position>],
    target: u64,
    tolerance: u64,
) {
    for (pending, event) in pending.iter_mut().zip(event.iter_mut()) {
        if event.is_none()
            && pending
                .as_ref()
                .is_some_and(|position| position.ms.abs_diff(target) <= tolerance)
        {
            *event = pending.take();
        }
    }
}

fn collect_bucket(
    nodes: &mut [Node],
    sources: &[Source],
    cursors: &BTreeMap<String, String>,
    pending: &mut [Option<Position>],
    target: u64,
    policy: &ArchivePolicy,
    pool: &rayon::ThreadPool,
    latest: bool,
    heartbeat: Option<&Heartbeat>,
) -> Result<Vec<Option<Position>>> {
    let mut event = empty_positions();
    take_bucket(pending, &mut event, target, policy.source_tolerance_ms);
    let deadline = target.saturating_add(policy.position_deadline_ms);
    let historical = deadline <= now_ms();
    if !historical && target <= now_ms().saturating_add(1_000) {
        wait_until(target.saturating_add(policy.initial_settle_ms), heartbeat)?;
    }
    loop {
        let wanted: Vec<bool> = event
            .iter()
            .zip(pending.iter())
            .map(|(e, p)| e.is_none() && p.is_none())
            .collect();
        if wanted.iter().all(|wanted| !wanted) {
            break;
        }
        let fetched = discover(
            nodes, sources, cursors, &wanted, policy, pool, latest, heartbeat,
        )?;
        insert_positions(pending, fetched)?;
        take_bucket(pending, &mut event, target, policy.source_tolerance_ms);
        if historical
            || target > now_ms().saturating_add(1_000)
            || event.iter().all(Option::is_some)
            || now_ms() >= deadline
        {
            break;
        }
        wait_until(
            now_ms()
                .saturating_add(policy.poll_interval_ms)
                .min(deadline),
            heartbeat,
        )?;
    }
    Ok(event)
}

struct Intensity {
    prefix: Option<Vec<f32>>,
    archive_prefix: Option<Vec<u8>>,
    early_support: Option<SourceIntensitySupport>,
    qualified_for_gate: bool,
    provenance: Value,
    reason: Option<String>,
}

fn intensity(
    source: &Source,
    position: &Position,
    entry: Option<StreamEntry>,
    policy: &ArchivePolicy,
) -> Intensity {
    let mut provenance = json!({"source_id": source.id, "digitizer": source.digitizer,
        "source_endpoint": endpoint(source), "beam_threshold": source.beam_threshold,
        "stream_key": source.intensity_key, "position_stream_id": position.id,
        "stream_id": Value::Null, "paired_by_exact_id": false});
    let decoded = (|| {
        let (id, fields) = entry.ok_or_else(|| anyhow!("missing_exact_intensity_partner"))?;
        provenance["stream_id"] = json!(id);
        ensure!(id == position.id, "intensity_stream_id_mismatch");
        provenance["paired_by_exact_id"] = json!(true);
        let bytes = take_payload(fields)?;
        provenance["payload_bytes"] = json!(bytes.len());
        ensure!(
            bytes.len() <= policy.max_samples_per_trace * 4,
            "intensity_exceeds_sample_bound"
        );
        ensure!(
            Some(bytes.len()) == position.bytes.as_ref().map(Vec::len),
            "position_intensity_length_mismatch"
        );
        provenance["checksum_sha256"] = json!(sha256(&bytes));
        provenance["sample_count"] = json!(bytes.len() / 4);
        let samples = bytes.len() / 4;
        let count = samples.min(policy.gate.max_turns);
        provenance["qualified_prefix_samples"] = json!(count);
        let read_count = samples.min(policy.gate.max_turns.max(EARLY_INTENSITY_TURNS));
        let mut prefix = bytes[..read_count * 4]
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().expect("four-byte chunk")))
            .collect::<Vec<_>>();
        ensure!(
            prefix[..count].iter().all(|value| value.is_finite()),
            "nonfinite_intensity_in_qualified_prefix"
        );
        ensure!(
            count >= policy.gate.window_turns,
            "intensity_prefix_shorter_than_gate_window"
        );
        let early_support =
            SourceIntensitySupport::from_raw(&position.id, &id, source.beam_threshold, &prefix)
                .context("invalid_early_intensity_identity_or_threshold")?;
        let archive_count = samples.min(policy.intensity_prefix_turns);
        let archive_prefix = (archive_count > 0
            && prefix[..archive_count]
                .iter()
                .all(|value| value.is_finite()))
        .then(|| bytes[..archive_count * 4].to_vec());
        prefix.truncate(count);
        Ok::<_, anyhow::Error>((prefix, early_support, archive_prefix))
    })();
    match decoded {
        Ok((prefix, early_support, archive_prefix)) => {
            provenance["qualified_for_gate"] = json!(true);
            Intensity {
                prefix: Some(prefix),
                archive_prefix,
                early_support: Some(early_support),
                qualified_for_gate: true,
                provenance,
                reason: None,
            }
        }
        Err(error) => {
            let reason = short_error(error);
            provenance["qualified_for_gate"] = json!(false);
            provenance["reason"] = json!(reason);
            Intensity {
                prefix: None,
                archive_prefix: None,
                early_support: None,
                qualified_for_gate: false,
                provenance,
                reason: Some(reason),
            }
        }
    }
}

impl Node {
    fn intensities(
        &mut self,
        event: &[Option<Position>],
        existing: &[Option<Intensity>],
        sources: &[Source],
        policy: &ArchivePolicy,
    ) -> Vec<(usize, Intensity)> {
        let indices = self
            .indices
            .iter()
            .copied()
            .filter(|index| {
                event[*index].as_ref().is_some_and(|p| p.bytes.is_some())
                    && existing[*index]
                        .as_ref()
                        .is_none_or(|i| !i.qualified_for_gate)
            })
            .collect::<Vec<_>>();
        if indices.is_empty() {
            return Vec::new();
        }
        let mut pipeline = redis::pipe();
        for index in &indices {
            let position = event[*index].as_ref().expect("selected position");
            pipeline
                .cmd("XRANGE")
                .arg(&sources[*index].intensity_key)
                .arg(&position.id)
                .arg(&position.id)
                .arg("COUNT")
                .arg(1);
        }
        let reply = self.remote.connection().and_then(|connection| {
            pipeline
                .query::<Vec<StreamEntries>>(connection)
                .map_err(Into::into)
        });
        match reply {
            Ok(replies)
                if replies.len() == indices.len() && replies.iter().all(|r| r.len() <= 1) =>
            {
                self.remote.succeeded();
                indices
                    .into_iter()
                    .zip(replies)
                    .map(|(index, entries)| {
                        (
                            index,
                            intensity(
                                &sources[index],
                                event[index].as_ref().expect("selected position"),
                                entries.into_iter().next(),
                                policy,
                            ),
                        )
                    })
                    .collect()
            }
            Ok(_) => {
                self.remote.failed("intensity reply exceeded record bound");
                Vec::new()
            }
            Err(error) => {
                self.remote.failed(error);
                Vec::new()
            }
        }
    }
}

fn decode_mode(bytes: &[u8]) -> Option<u32> {
    match bytes.len() {
        1 => Some(u32::from(bytes[0])),
        2 => Some(u32::from(u16::from_le_bytes(bytes.try_into().ok()?))),
        4 => Some(u32::from_le_bytes(bytes.try_into().ok()?)),
        8 => Some(if u64::from_le_bytes(bytes.try_into().ok()?) == 0 {
            0
        } else {
            1
        }),
        _ => None,
    }
}

pub(crate) fn unknown_mode(reason: impl Into<String>) -> ModeEvidence {
    ModeEvidence {
        qualified: false,
        reason: reason.into(),
        samples: Vec::new(),
    }
}

pub(crate) fn mode_history(
    remote: &mut Remote,
    key: &str,
    start: u64,
    end: u64,
    periodic: bool,
    max_gap: u64,
) -> ModeEvidence {
    let mut pipeline = redis::pipe();
    // Reading the retained baseline twice also detects a trim racing retrieval.
    let baseline_end = format!("{start}-18446744073709551615");
    let through = if periodic {
        end.saturating_add(max_gap)
    } else {
        end
    };
    pipeline
        .cmd("XREVRANGE")
        .arg(key)
        .arg(&baseline_end)
        .arg("-")
        .arg("COUNT")
        .arg(1);
    pipeline
        .cmd("XRANGE")
        .arg(key)
        .arg(format!("{start}-0"))
        .arg(format!("{through}-18446744073709551615"))
        .arg("COUNT")
        .arg(MODE_HISTORY_LIMIT + 1);
    pipeline
        .cmd("XREVRANGE")
        .arg(key)
        .arg(&baseline_end)
        .arg("-")
        .arg("COUNT")
        .arg(1);
    let result = remote.connection().and_then(|connection| {
        pipeline
            .query::<Vec<StreamEntries>>(connection)
            .map_err(Into::into)
    });
    let replies = match result {
        Ok(replies) => replies,
        Err(error) => {
            let message = short_error(&error);
            remote.failed(error);
            return unknown_mode(message);
        }
    };
    remote.succeeded();
    qualify_retrieved_mode_history(replies, start, end, periodic, max_gap)
}

fn qualify_retrieved_mode_history(
    mut replies: Vec<StreamEntries>,
    start: u64,
    end: u64,
    periodic: bool,
    max_gap: u64,
) -> ModeEvidence {
    if replies.len() != 3
        || replies[0].len() > 1
        || replies[2].len() > 1
        || replies[1].len() > MODE_HISTORY_LIMIT
    {
        return unknown_mode("mode_history_limit_exceeded_or_incomplete_reply");
    }
    if replies[0].first().map(|r| &r.0) != replies[2].first().map(|r| &r.0) {
        return unknown_mode("mode_baseline_changed_during_retrieval");
    }
    replies.pop();
    let samples = replies
        .into_iter()
        .flatten()
        .map(|(id, fields)| {
            let ms = redis_io::stream_id(&id).map(|id| id.0).unwrap_or(u64::MAX);
            let value = take_payload(fields)
                .ok()
                .and_then(|bytes| decode_mode(&bytes));
            ModeSample { id, ms, value }
        })
        .collect::<Vec<_>>();
    if periodic {
        gate::qualify_periodic_history(&samples, start, end, max_gap)
    } else {
        gate::qualify_state_history(&samples, start, end)
    }
}

fn mode_interval(event: &[Option<Position>], policy: &ArchivePolicy) -> Result<(u64, u64)> {
    let positions = event.iter().flatten().collect::<Vec<_>>();
    let min_ms = positions
        .iter()
        .map(|p| p.ms)
        .min()
        .ok_or_else(|| anyhow!("empty event"))?;
    let max_ms = positions
        .iter()
        .map(|p| p.ms)
        .max()
        .expect("nonempty event");
    let max_samples = positions
        .iter()
        .map(|p| p.quality.sample_count)
        .max()
        .unwrap_or(0);
    Ok(waveform_mode_interval(min_ms, max_ms, max_samples, policy))
}

pub(crate) fn waveform_mode_interval(
    min_ms: u64,
    max_ms: u64,
    max_samples: usize,
    policy: &ArchivePolicy,
) -> (u64, u64) {
    let duration_ms = (max_samples as f64 * policy.turn_period_us / 1000.0).ceil() as u64;
    (
        min_ms
            .saturating_sub(duration_ms)
            .saturating_sub(policy.mode_guard_ms),
        max_ms
            .saturating_add(duration_ms)
            .saturating_add(policy.mode_guard_ms),
    )
}

struct Qualified {
    beam: BeamEvidence,
    global_mode: ModeEvidence,
    node_modes: BTreeMap<String, ModeEvidence>,
    intensities: Vec<Option<Intensity>>,
    interval: (u64, u64),
}

fn qualify_event(
    nodes: &mut [Node],
    global: &mut Option<Remote>,
    config: &SourceConfig,
    event: &[Option<Position>],
    target: u64,
    policy: &ArchivePolicy,
    pool: &rayon::ThreadPool,
    heartbeat: Option<&Heartbeat>,
) -> Result<Qualified> {
    let mut intensities = (0..SOURCE_COUNT).map(|_| None).collect::<Vec<_>>();
    let interval = mode_interval(event, policy)?;
    if target > now_ms().saturating_add(1_000) {
        return Ok(Qualified {
            beam: gate::evaluate(&[], &policy.gate),
            global_mode: unknown_mode("position_timestamp_is_in_the_future"),
            node_modes: BTreeMap::new(),
            intensities,
            interval,
        });
    }
    for attempt in 0..3 {
        progress(heartbeat)?;
        let batches: Vec<Vec<(usize, Intensity)>> = pool.install(|| {
            nodes
                .par_iter_mut()
                .map(|node| node.intensities(event, &intensities, &config.sources, policy))
                .collect()
        });
        for (index, intensity) in batches.into_iter().flatten() {
            intensities[index] = Some(intensity);
        }
        let missing = event.iter().enumerate().any(|(index, p)| {
            p.as_ref().is_some_and(|p| p.bytes.is_some())
                && intensities[index]
                    .as_ref()
                    .is_none_or(|i| !i.qualified_for_gate)
        });
        if !missing
            || attempt == 2
            || now_ms() >= target.saturating_add(policy.position_deadline_ms)
        {
            break;
        }
        wait_until(
            now_ms()
                .saturating_add(policy.poll_interval_ms)
                .min(target.saturating_add(policy.position_deadline_ms)),
            heartbeat,
        )?;
    }
    wait_until(interval.1, heartbeat)?;
    let mut node_modes;
    let mut global_mode;
    loop {
        progress(heartbeat)?;
        let (board_evidence, global_evidence) = pool.install(|| {
            rayon::join(
                || {
                    nodes
                        .par_iter_mut()
                        .filter(|node| node.indices.iter().any(|i| event[*i].is_some()))
                        .map(|node| {
                            (
                                node.digitizer.clone(),
                                mode_history(
                                    &mut node.remote,
                                    MODE_KEY,
                                    interval.0,
                                    interval.1,
                                    true,
                                    policy.mode_max_gap_ms,
                                ),
                            )
                        })
                        .collect::<BTreeMap<_, _>>()
                },
                || match (global.as_mut(), config.test_mode.as_ref()) {
                    (Some(remote), Some(source)) => mode_history(
                        remote,
                        &source.key,
                        interval.0,
                        interval.1,
                        false,
                        policy.mode_max_gap_ms,
                    ),
                    _ => unknown_mode("global_test_mode_source_not_configured"),
                },
            )
        });
        node_modes = board_evidence;
        global_mode = global_evidence;
        progress(heartbeat)?;
        let waiting = node_modes
            .values()
            .any(|mode| mode.reason == "missing_mode_trailing_sample");
        let deadline = interval.1.saturating_add(policy.mode_max_gap_ms);
        if !waiting || now_ms() >= deadline {
            break;
        }
        wait_until(
            now_ms()
                .saturating_add(policy.poll_interval_ms)
                .min(deadline),
            heartbeat,
        )?;
    }
    let houses = config.sources.iter().map(house).collect::<Vec<_>>();
    let traces = config
        .sources
        .iter()
        .enumerate()
        .filter_map(|(index, source)| {
            if !global_mode.qualified
                || !node_modes
                    .get(&source.digitizer)
                    .is_some_and(|m| m.qualified)
            {
                return None;
            }
            let prefix = intensities[index].as_ref()?.prefix.as_ref()?;
            Some(GateTrace {
                id: &source.id,
                digitizer: &source.digitizer,
                house: &houses[index],
                plane: &source.plane,
                threshold: source.beam_threshold,
                intensity: prefix,
            })
        })
        .collect::<Vec<_>>();
    let beam = gate::evaluate(&traces, &policy.gate);
    // Release the decoded gate buffers before compressing the archive.
    drop(traces);
    for intensity in intensities.iter_mut().flatten() {
        intensity.prefix = None;
    }
    Ok(Qualified {
        beam,
        global_mode,
        node_modes,
        intensities,
        interval,
    })
}

fn inventory(config: &SourceConfig) -> Vec<Value> {
    config
        .sources
        .iter()
        .map(|source| {
            json!({"source_id": source.id,
        "device_label": source.digitizer, "digitizer": source.digitizer, "house": house(source),
        "bpm_ip": bpm_ip(source), "stream_key": source.position_key, "plane": source.plane,
        "source_endpoint": endpoint(source), "ring_order": source.ring_order})
        })
        .collect()
}

fn compact_diagnostics(
    config: &SourceConfig,
    event: &[Option<Position>],
    qualified: &Qualified,
) -> Value {
    let mut missing = Vec::new();
    let mut quality = Vec::new();
    let mut captured = 0;
    for (index, source) in config.sources.iter().enumerate() {
        match event[index].as_ref() {
            None => missing.push(json!({"source_id": source.id, "stream_key": source.position_key, "reason": "position_not_in_event_bucket"})),
            Some(position) => {
                let mode_ok = qualified.node_modes.get(&source.digitizer).is_some_and(|mode| mode.qualified);
                let intensity_ok = qualified.intensities[index].as_ref().is_some_and(|i| i.qualified_for_gate);
                if position.bytes.is_some() && mode_ok && intensity_ok && qualified.global_mode.qualified { captured += 1; }
                else { missing.push(json!({"source_id": source.id, "stream_key": source.position_key,
                    "reason": if !qualified.global_mode.qualified { "global_mode_unknown_or_enabled" } else if !mode_ok { "board_mode_unknown_or_enabled" } else if !intensity_ok { "intensity_unavailable_or_malformed" } else { "malformed_position" }})); }
                if !position.quality.structurally_valid || position.quality.nonfinite_samples != 0 {
                    quality.push(json!({"source_id": source.id, "position_quality": position.quality}));
                }
                if let Some(reason) = qualified.intensities[index].as_ref().and_then(|i| i.reason.as_ref()) {
                    quality.push(json!({"source_id": source.id, "reason": reason}));
                } else if qualified.intensities[index].is_none() {
                    quality.push(json!({"source_id": source.id, "reason": "intensity_unavailable"}));
                }
            }
        }
    }
    json!({"status": if captured == SOURCE_COUNT && quality.is_empty() { "Complete" } else { "Partial" },
        "requested_streams": SOURCE_COUNT, "captured_streams": captured,
        "missing_streams": SOURCE_COUNT - captured, "missing": missing, "quality_reasons": quality})
}

fn decision_details(
    config: &SourceConfig,
    event: &[Option<Position>],
    qualified: &Qualified,
    target: u64,
    nodes: &[Node],
    sources_digest: &str,
    policy_digest: &str,
) -> Value {
    let observations = event.iter().flatten().map(|position| {
        let source = &config.sources[position.index];
        json!({"source_id": source.id, "bpm_ip": bpm_ip(source),
            "stream_key": source.position_key, "id": position.id, "ms": position.ms,
            "aligned": true, "field_count": position.field_count,
            "payload_bytes": position.bytes.as_ref().map(Vec::len), "position_quality": position.quality})
    }).collect::<Vec<_>>();
    json!({"target_ms": target, "beam_evidence": qualified.beam,
        "mode_evidence": {"qualified": qualified.global_mode.qualified,
            "scope": "retained_position_subset", "digitizer_stream_key": MODE_KEY,
            "global_source": config.test_mode.as_ref().map(|source| json!({"endpoint": redis_endpoint(&source.host, source.port, source.db), "stream_key": source.key})),
            "all_observed_digitizers_qualified": qualified.node_modes.values().all(|mode| mode.qualified),
            "interval_start_ms": qualified.interval.0, "interval_end_ms": qualified.interval.1,
            "global": qualified.global_mode, "digitizers": qualified.node_modes},
        "latest_observation_count": observations.len(), "latest_observations": observations,
        "capture_diagnostics": compact_diagnostics(config, event, qualified),
        "source_provenance": qualified.intensities.iter().flatten().map(|i| i.provenance.clone()).collect::<Vec<_>>(),
        "source_health": nodes.iter().map(Node::status).collect::<Vec<_>>(),
        "software": {"version": SOFTWARE, "git_revision": option_env!("TBT_GIT_REV").unwrap_or("unknown")},
        "configuration": {"sources_sha256": sources_digest, "policy_sha256": policy_digest}})
}

fn build_manifest(
    config: &SourceConfig,
    event: &mut [Option<Position>],
    qualified: &mut Qualified,
    policy: &ArchivePolicy,
    target: u64,
    mut details: Value,
) -> (Value, Vec<Payload>) {
    let mut streams = Vec::new();
    let mut payloads = Vec::new();
    let mut early_sources = BTreeMap::new();
    let mut intensity_prefixes = BTreeMap::new();
    let retain_intensity = policy.intensity_prefix_turns > 0;
    for (index, source) in config.sources.iter().enumerate() {
        if !qualified.global_mode.qualified
            || !qualified
                .node_modes
                .get(&source.digitizer)
                .is_some_and(|m| m.qualified)
        {
            continue;
        }
        let Some(intensity) = qualified.intensities[index].as_mut() else {
            continue;
        };
        let Some(support) = intensity.early_support.take() else {
            continue;
        };
        let Some(position) = event[index].as_mut() else {
            continue;
        };
        let Some(bytes) = position.bytes.take() else {
            continue;
        };
        let path = format!("payloads/stream_{index:03}_{}.bin", source.id);
        early_sources.insert(&source.id, support);
        streams.push(json!({"source_id": source.id, "device_label": source.digitizer,
            "digitizer": source.digitizer, "house": house(source), "bpm_ip": bpm_ip(source), "stream_key": source.position_key,
            "plane": source.plane, "stream_id": position.id, "stream_ms": position.ms,
            "aligned": true, "field_count": position.field_count, "payload_file": path,
            "payload_bytes": bytes.len(), "sample_count": bytes.len() / 4,
            "checksum_sha256": sha256(&bytes), "checksum_fnv1a64": fnv1a64(&bytes),
            "position_quality": position.quality, "source_endpoint": endpoint(source)}));
        payloads.push(Payload { path, bytes });
        if retain_intensity {
            let mut row = json!({"source_id": source.id, "status": "invalid",
                "reason": "nonfinite_intensity_in_archive_prefix"});
            if let Some(bytes) = intensity.archive_prefix.take() {
                let samples = bytes.len() / 4;
                let path = format!("{INTENSITY_PREFIX_DIR}/stream_{index:03}_{}.bin", source.id);
                row = json!({"source_id": source.id, "status": "retained", "payload_file": path,
                    "position_stream_id": position.id, "intensity_stream_id": intensity.provenance["stream_id"],
                    "stream_key": source.intensity_key, "beam_threshold": source.beam_threshold,
                    "sample_start": 0, "sample_count": samples, "sample_end_exclusive": samples,
                    "payload_bytes": bytes.len(), "checksum_sha256": sha256(&bytes),
                    "source_checksum_sha256": intensity.provenance["checksum_sha256"]});
                if samples < policy.intensity_prefix_turns {
                    row["status"] = json!("short");
                    row["reason"] = json!("fewer_than_requested_samples");
                }
                payloads.push(Payload { path, bytes });
            }
            intensity_prefixes.insert(&source.id, row);
        }
    }
    details["artifact_type"] = json!("tbt-monitor.captured-spill");
    details["schema_version"] = json!(if retain_intensity { 2 } else { 1 });
    if retain_intensity {
        for (index, source) in config.sources.iter().enumerate() {
            intensity_prefixes.entry(&source.id).or_insert_with(|| {
                let intensity = qualified.intensities[index].as_ref();
                let (status, reason) = match event[index].as_ref() {
                    None => ("missing", "position_not_in_event_bucket"),
                    Some(position) if !position.quality.structurally_valid => {
                        ("invalid", "malformed_position")
                    }
                    Some(_) => match intensity.and_then(|i| i.reason.as_deref()) {
                        Some("missing_exact_intensity_partner") => {
                            ("missing", "missing_exact_intensity_partner")
                        }
                        None => ("missing", "position_not_retained"),
                        Some(reason) => ("invalid", reason),
                    },
                };
                json!({"source_id": source.id, "status": status, "reason": reason})
            });
        }
        details["intensity_prefix_turns"] = json!(policy.intensity_prefix_turns);
        details["intensity_prefixes"] = json!(intensity_prefixes.into_values().collect::<Vec<_>>());
    }
    details["target_ms"] = json!(target);
    details["redis_timestamp_ms"] = json!(target);
    details["same_spill_tolerance_ms"] = json!(25);
    details["align_tolerance_ms"] = json!(25);
    details["requested_streams"] = json!(SOURCE_COUNT);
    details["captured_streams"] = json!(streams.len());
    details["stream_inventory"] = json!(inventory(config));
    details["streams"] = json!(streams);
    details["early_intensity_evidence"] =
        json!({"version": EARLY_INTENSITY_VERSION, "sources": early_sources});
    details["mode_evidence"]["mode_guard_ms"] = json!(policy.mode_guard_ms);
    details["mode_evidence"]["mode_max_gap_ms"] = json!(policy.mode_max_gap_ms);
    details["mode_evidence"]["turn_period_us"] = json!(policy.turn_period_us);
    details["synthetic"] = json!(false);
    details["raw_payload_format"] = json!("redis_stream_field_underscore_little_endian_f32_bytes");
    details["payload_checksum_algorithm"] = json!("sha256");
    (details, payloads)
}

fn next_cursors(
    cursors: &BTreeMap<String, String>,
    event: &[Option<Position>],
    sources: &[Source],
) -> BTreeMap<String, String> {
    let mut next = cursors.clone();
    for position in event.iter().flatten() {
        next.insert(cursor_key(&sources[position.index]), position.id.clone());
    }
    next
}

fn memory_bytes(
    pending: &[Option<Position>],
    event: &[Option<Position>],
    qualified: Option<&Qualified>,
) -> u64 {
    let positions = pending
        .iter()
        .chain(event)
        .flatten()
        .filter_map(|p| p.bytes.as_ref())
        .map(|b| b.len() as u64)
        .sum::<u64>();
    let gate = qualified.map_or(0, |q| {
        q.intensities
            .iter()
            .flatten()
            .map(|i| {
                let gate = i.prefix.as_ref().map_or(0, |p| p.capacity() * 4);
                let prefix = i.archive_prefix.as_ref().map_or(0, Vec::capacity);
                let masks = i
                    .early_support
                    .as_ref()
                    .map_or(0, SourceIntensitySupport::mask_bytes);
                (gate + prefix + masks) as u64
            })
            .sum()
    });
    positions + gate
}

fn disk_capacity(spool_dir: &Path, policy: &ArchivePolicy) -> Result<Value> {
    let available = fs2::available_space(spool_dir)?;
    let total = fs2::total_space(spool_dir)?;
    let reserve = policy
        .local_reserve_bytes
        .max((total as f64 * policy.local_reserve_fraction).ceil() as u64);
    // Leave room for a complete uncompressed spill while the temporary archive
    // is being compressed and atomically installed.
    let prefix_bytes = policy.intensity_prefix_turns as u64 * 4;
    let intensity_member_budget = if prefix_bytes > 0 {
        512 + prefix_bytes.next_multiple_of(512)
    } else {
        0
    };
    let next_event_bound = SOURCE_COUNT as u64
        * (policy.max_samples_per_trace as u64 * 4 + intensity_member_budget)
        + 8 * 1024 * 1024;
    Ok(
        json!({"available_bytes": available, "total_bytes": total, "reserve_bytes": reserve,
        "next_event_allowance_bytes": next_event_bound,
        "can_capture": available >= reserve.saturating_add(next_event_bound)}),
    )
}

fn source_error_count(nodes: &[Node], global: &Option<Remote>) -> usize {
    nodes.iter().filter(|n| n.remote.error.is_some()).count()
        + usize::from(global.as_ref().is_some_and(|r| r.error.is_some()))
}

fn reader_pool(policy: &ArchivePolicy) -> Result<rayon::ThreadPool> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(policy.reader_threads)
        .thread_name(|index| format!("archive-reader-{index}"))
        .build()
        .context("create bounded archive reader pool")
}

fn global_remote(config: &SourceConfig) -> Option<Remote> {
    config
        .test_mode
        .as_ref()
        .map(|source| Remote::new(redis_endpoint(&source.host, source.port, source.db)))
}

fn decision_kind(
    global_mode_qualified: bool,
    beam: &BeamEvidence,
    evidence_complete: bool,
    retention_enabled: bool,
) -> &'static str {
    if !global_mode_qualified {
        return "rejected_mode";
    }
    if beam.passed {
        return if retention_enabled {
            "accepted"
        } else {
            "shadow_passed"
        };
    }
    match beam.reason.as_str() {
        "insufficient_joint_beam_support" if evidence_complete => "rejected_no_beam",
        "insufficient_joint_beam_support" | "insufficient_qualified_houses" => {
            "rejected_source_evidence"
        }
        _ => "rejected_gate_uncertain",
    }
}

fn decision_state(kind: &str) -> &'static str {
    match kind {
        "rejected_no_beam" => "idle",
        "rejected_source_evidence" => "source_errors",
        "rejected_gate_uncertain" => "gate_uncertain",
        "rejected_mode" => "rejected",
        _ => "backlog",
    }
}

/// Run the native collector until an operational failure requires a supervisor
/// restart. Beam absence is a normal durable rejection, never a termination.
pub fn serve(
    sources_path: &Path,
    policy_path: &Path,
    state_dir: &Path,
    spool_dir: &Path,
) -> Result<()> {
    let config = load_sources(sources_path)?;
    let policy = ArchivePolicy::load(policy_path)?;
    fs::create_dir_all(state_dir)?;
    fs::create_dir_all(spool_dir)?;
    let collector_lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join("collector.lock"))?;
    collector_lock
        .try_lock_exclusive()
        .context("another archive collector holds this state directory")?;
    let sources_digest = digest_json(&config)?;
    let policy_digest = digest_json(&policy)?;
    let heartbeat = Heartbeat::start(
        state_dir,
        json!({"schema_version": 1, "started_at_ms": now_ms(),
        "pid": std::process::id(), "state": "starting", "retention_enabled": policy.retention_enabled,
        "configuration": {"sources_sha256": sources_digest, "policy_sha256": policy_digest}}),
    )?;
    let mut catalog = Catalog::open(state_dir)?;
    let mut cursors = catalog.load_cursors()?;
    let mut nodes = nodes_for(&config);
    let mut global = global_remote(&config);
    let pool = reader_pool(&policy)?;
    let mut pending = empty_positions();
    let mut counters = BTreeMap::<String, u64>::new();
    let mut last_accepted_ms = None;
    let mut last_decision: Option<Value> = None;
    loop {
        heartbeat.touch()?;
        let disk = disk_capacity(spool_dir, &policy)?;
        if disk["can_capture"] != true {
            heartbeat.update(json!({"state": "storage_paused", "storage": disk,
                "cursors_advanced": false, "catalog": catalog.summary()?, "counters": counters}))?;
            wait_until(now_ms().saturating_add(1_000), Some(&heartbeat))?;
            continue;
        }
        let wanted = pending.iter().map(Option::is_none).collect::<Vec<_>>();
        insert_positions(
            &mut pending,
            discover(
                &mut nodes,
                &config.sources,
                &cursors,
                &wanted,
                &policy,
                &pool,
                false,
                Some(&heartbeat),
            )?,
        )?;
        let oldest = pending.iter().flatten().map(|p| p.ms).min();
        let source_errors = source_error_count(&nodes, &global);
        heartbeat.update(json!({"state": if oldest.is_some() { "backlog" } else if source_errors > 0 { "source_errors" } else { "idle" },
            "storage": disk, "source_errors": source_errors,
            "sources": nodes.iter().map(Node::status).collect::<Vec<_>>(),
            "global_source": global.as_ref().map(Remote::status), "counters": counters,
            "catalog": catalog.summary()?, "last_decision": last_decision,
            "last_accepted_ms": last_accepted_ms,
            "backlog": {"lookahead_streams": pending.iter().flatten().count(), "oldest_target_ms": oldest,
                "age_ms": oldest.map(|target| now_ms().saturating_sub(target))},
            "memory": {"retained_raw_and_gate_bytes": memory_bytes(&pending, &[], None), "budget_bytes": policy.max_memory_bytes}}))?;
        let Some(target) = oldest else {
            wait_until(
                now_ms().saturating_add(policy.poll_interval_ms),
                Some(&heartbeat),
            )?;
            continue;
        };
        heartbeat.update(json!({"state": "capturing", "latest_target_ms": target}))?;
        let mut event = collect_bucket(
            &mut nodes,
            &config.sources,
            &cursors,
            &mut pending,
            target,
            &policy,
            &pool,
            false,
            Some(&heartbeat),
        )?;
        let next = next_cursors(&cursors, &event, &config.sources);
        if catalog.event_seen(target, policy.source_tolerance_ms)? {
            catalog.record_decision(target, "duplicate", &json!({"reason": "late_or_replayed_event_bucket", "target_ms": target,
                "processed_positions": event.iter().flatten().map(|p| json!({"source_id": config.sources[p.index].id, "stream_id": p.id})).collect::<Vec<_>>()}), &next)?;
            cursors = next;
            let count = counters.entry("duplicate".into()).or_default();
            *count = count.saturating_add(1);
            last_decision =
                Some(json!({"target_ms": target, "kind": "duplicate", "at_ms": now_ms()}));
            continue;
        }
        let mut qualified = qualify_event(
            &mut nodes,
            &mut global,
            &config,
            &event,
            target,
            &policy,
            &pool,
            Some(&heartbeat),
        )?;
        let retained_bytes = memory_bytes(&pending, &event, Some(&qualified));
        ensure!(
            retained_bytes <= policy.max_memory_bytes,
            "collector retained-memory budget exceeded"
        );
        let details = decision_details(
            &config,
            &event,
            &qualified,
            target,
            &nodes,
            &sources_digest,
            &policy_digest,
        );
        let evidence_complete = details_count(&config, &event, &qualified) == SOURCE_COUNT;
        let kind = decision_kind(
            qualified.global_mode.qualified,
            &qualified.beam,
            evidence_complete,
            policy.retention_enabled,
        );
        if kind == "accepted" {
            let disk = disk_capacity(spool_dir, &policy)?;
            if disk["can_capture"] != true {
                // No durable decision or cursor advance: retained Redis history
                // is replayed after space returns, without retaining the event.
                heartbeat.update(json!({"state": "storage_paused", "storage": disk}))?;
                drop(event);
                pending = empty_positions();
                wait_until(now_ms().saturating_add(1_000), Some(&heartbeat))?;
                continue;
            }
            let (manifest, payloads) = build_manifest(
                &config,
                &mut event,
                &mut qualified,
                &policy,
                target,
                details,
            );
            catalog.store_event(spool_dir, target, &manifest, &payloads, &next)?;
            last_accepted_ms = Some(target);
        } else {
            catalog.record_decision(target, kind, &details, &next)?;
        }
        // The transaction/archive installation above owns cursor advancement.
        cursors = next;
        let count = counters.entry(kind.into()).or_default();
        *count = count.saturating_add(1);
        last_decision = Some(json!({"target_ms": target, "kind": kind, "at_ms": now_ms(),
            "beam_reason": qualified.beam.reason, "source_evidence_complete": evidence_complete,
            "captured_streams": details_count(&config, &event, &qualified)}));
        heartbeat.update(json!({"state": decision_state(kind),
            "counters": counters, "last_decision": last_decision, "last_accepted_ms": last_accepted_ms,
            "memory": {"retained_raw_and_gate_bytes": retained_bytes, "budget_bytes": policy.max_memory_bytes},
            "catalog": catalog.summary()?}))?;
    }
}

fn details_count(
    config: &SourceConfig,
    event: &[Option<Position>],
    qualified: &Qualified,
) -> usize {
    config
        .sources
        .iter()
        .enumerate()
        .filter(|(index, source)| {
            event[*index]
                .as_ref()
                .is_some_and(|p| p.quality.structurally_valid)
                && qualified.global_mode.qualified
                && qualified.intensities[*index]
                    .as_ref()
                    .is_some_and(|i| i.qualified_for_gate)
                && qualified
                    .node_modes
                    .get(&source.digitizer)
                    .is_some_and(|m| m.qualified)
        })
        .count()
}

/// Qualify the newest native event without creating state, cursor decisions or
/// raw files. This is an explicit read-only live probe.
pub fn probe(sources_path: &Path, policy_path: &Path) -> Result<Value> {
    let config = load_sources(sources_path)?;
    let policy = ArchivePolicy::load(policy_path)?;
    let mut nodes = nodes_for(&config);
    let mut global = global_remote(&config);
    let pool = reader_pool(&policy)?;
    let cursors = BTreeMap::new();
    let fetched = discover(
        &mut nodes,
        &config.sources,
        &cursors,
        &vec![true; SOURCE_COUNT],
        &policy,
        &pool,
        true,
        None,
    )?;
    let mut pending = empty_positions();
    insert_positions(&mut pending, fetched)?;
    let Some(target) = pending.iter().flatten().map(|p| p.ms).max() else {
        return Ok(
            json!({"schema_version": 1, "status": "idle", "reason": "no_retained_position_event",
            "retention_enabled": policy.retention_enabled, "raw_persisted": false,
            "sources": nodes.iter().map(Node::status).collect::<Vec<_>>()}),
        );
    };
    let event = collect_bucket(
        &mut nodes,
        &config.sources,
        &cursors,
        &mut pending,
        target,
        &policy,
        &pool,
        true,
        None,
    )?;
    let qualified = qualify_event(
        &mut nodes,
        &mut global,
        &config,
        &event,
        target,
        &policy,
        &pool,
        None,
    )?;
    let mut result = decision_details(
        &config,
        &event,
        &qualified,
        target,
        &nodes,
        &digest_json(&config)?,
        &digest_json(&policy)?,
    );
    result["schema_version"] = json!(1);
    result["status"] = json!(if qualified.beam.passed {
        "beam_qualified"
    } else {
        "rejected"
    });
    result["retention_enabled"] = json!(policy.retention_enabled);
    result["raw_persisted"] = json!(false);
    result["synthetic"] =
        if qualified.global_mode.qualified && qualified.node_modes.values().all(|m| m.qualified) {
            json!(false)
        } else {
            Value::Null
        };
    Ok(result)
}

fn read_bundle_payload(root: &Path, stream: &Value, policy: &ArchivePolicy) -> Result<Vec<u8>> {
    let relative = stream["payload_file"]
        .as_str()
        .ok_or_else(|| anyhow!("bundle payload_file missing"))?;
    let path = Path::new(relative);
    ensure!(
        !path.as_os_str().is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
        "bundle payload path must be relative without traversal"
    );
    let root = root.canonicalize()?;
    let path = root.join(path).canonicalize()?;
    ensure!(
        path.starts_with(&root),
        "bundle payload resolves outside bundle"
    );
    let metadata = fs::metadata(&path)?;
    ensure!(
        metadata.is_file()
            && metadata.len() > 0
            && metadata.len() <= (policy.max_samples_per_trace * 4) as u64
            && metadata.len() % 4 == 0,
        "bundle payload has invalid size"
    );
    let bytes = fs::read(path)?;
    if let Some(declared) = stream["payload_bytes"].as_u64() {
        ensure!(
            declared == bytes.len() as u64,
            "bundle declared byte count mismatch"
        );
    }
    if let Some(declared) = stream["sample_count"].as_u64() {
        ensure!(
            declared == (bytes.len() / 4) as u64,
            "bundle declared sample count mismatch"
        );
    }
    if let Some(checksum) = stream["checksum_sha256"].as_str() {
        ensure!(checksum == sha256(&bytes), "bundle SHA-256 mismatch");
    }
    if let Some(checksum) = stream["checksum_fnv1a64"].as_str() {
        ensure!(
            checksum == fnv1a64(&bytes),
            "bundle FNV-1a checksum mismatch"
        );
    }
    Ok(bytes)
}

fn bundle_stream<'a>(
    streams: &'a [Value],
    source: &Source,
    intensity: bool,
) -> Result<Option<&'a Value>> {
    let native = if intensity {
        &source.intensity_key
    } else {
        &source.position_key
    };
    let suffix = if intensity {
        "TBT_INTENSITY_RAW"
    } else {
        "TBT_POSITION_RAW"
    };
    let legacy = format!("{{MUON:BPM:{}}}:{}:{suffix}", bpm_ip(source), source.id);
    let matches = streams
        .iter()
        .filter(|stream| {
            stream["stream_key"]
                .as_str()
                .is_some_and(|key| key == native || key == legacy)
        })
        .collect::<Vec<_>>();
    ensure!(
        matches.len() <= 1,
        "duplicate bundle source stream {}",
        source.id
    );
    let Some(stream) = matches.first().copied() else {
        return Ok(None);
    };
    ensure!(
        stream["plane"] == source.plane,
        "bundle source plane mismatch"
    );
    if let Some(ip) = stream["bpm_ip"].as_str() {
        ensure!(ip == bpm_ip(source), "bundle source digitizer/IP mismatch");
    }
    if let Some(digitizer) = stream["digitizer"].as_str() {
        ensure!(
            digitizer == source.digitizer,
            "bundle source digitizer mismatch"
        );
    }
    Ok(Some(stream))
}

/// Historical bundles can establish raw-intensity beam support, but lack the
/// contemporaneous mode histories required to assert synthetic=false or retain
/// a new archive. No control-state qualification is inferred from their date.
pub fn qualify_bundle(
    manifest_path: &Path,
    sources_path: &Path,
    policy_path: &Path,
) -> Result<Value> {
    let config = load_sources(sources_path)?;
    let policy = ArchivePolicy::load(policy_path)?;
    ensure!(
        fs::metadata(manifest_path)?.len() <= 16 * 1024 * 1024,
        "bundle manifest too large"
    );
    let manifest: Value = serde_json::from_slice(&fs::read(manifest_path)?)?;
    ensure!(
        manifest["artifact_type"] == "tbt-monitor.captured-spill"
            && manifest["schema_version"] == 1,
        "unsupported captured-spill manifest"
    );
    let streams = manifest["streams"]
        .as_array()
        .ok_or_else(|| anyhow!("bundle streams missing"))?;
    ensure!(
        streams.len() <= SOURCE_COUNT * 2,
        "bundle inventory exceeds bound"
    );
    let root = manifest_path
        .parent()
        .ok_or_else(|| anyhow!("manifest has no parent"))?;
    let target = manifest["target_ms"]
        .as_u64()
        .or_else(|| manifest["redis_timestamp_ms"].as_u64())
        .ok_or_else(|| anyhow!("bundle target timestamp missing"))?;
    let mut intensities = Vec::with_capacity(SOURCE_COUNT);
    let mut rows = Vec::with_capacity(SOURCE_COUNT);
    for source in &config.sources {
        let result = (|| {
            let position_stream = bundle_stream(streams, source, false)?
                .ok_or_else(|| anyhow!("missing_position"))?;
            let intensity_stream = bundle_stream(streams, source, true)?
                .ok_or_else(|| anyhow!("missing_intensity_partner"))?;
            let position_id = position_stream["stream_id"]
                .as_str()
                .ok_or_else(|| anyhow!("missing_position_stream_id"))?;
            let intensity_id = intensity_stream["stream_id"]
                .as_str()
                .ok_or_else(|| anyhow!("missing_intensity_stream_id"))?;
            ensure!(
                position_id == intensity_id,
                "position_intensity_stream_id_mismatch"
            );
            let ms = redis_io::stream_id(position_id)?.0;
            ensure!(
                ms.abs_diff(target) <= policy.source_tolerance_ms,
                "position_outside_event_bucket"
            );
            for stream in [position_stream, intensity_stream] {
                if let Some(declared) = stream["stream_ms"].as_u64() {
                    ensure!(declared == ms, "bundle_stream_timestamp_mismatch");
                }
            }
            let bytes = read_bundle_payload(root, position_stream, &policy)?;
            let position = position(
                0,
                (position_id.into(), vec![(b"_".to_vec(), bytes)]),
                &policy,
            )?;
            let bytes = read_bundle_payload(root, intensity_stream, &policy)?;
            Ok::<_, anyhow::Error>(intensity(
                source,
                &position,
                Some((intensity_id.into(), vec![(b"_".to_vec(), bytes)])),
                &policy,
            ))
        })();
        match result {
            Ok(intensity) => {
                rows.push(intensity.provenance.clone());
                intensities.push(Some(intensity));
            }
            Err(error) => {
                rows.push(json!({"source_id": source.id, "qualified_for_gate": false, "reason": short_error(error)}));
                intensities.push(None);
            }
        }
    }
    let houses = config.sources.iter().map(house).collect::<Vec<_>>();
    let traces = config
        .sources
        .iter()
        .enumerate()
        .filter_map(|(index, source)| {
            Some(GateTrace {
                id: &source.id,
                digitizer: &source.digitizer,
                house: &houses[index],
                plane: &source.plane,
                threshold: source.beam_threshold,
                intensity: intensities[index].as_ref()?.prefix.as_ref()?,
            })
        })
        .collect::<Vec<_>>();
    let beam = gate::evaluate(&traces, &policy.gate);
    Ok(
        json!({"schema_version": 1, "artifact_type": "tbt-monitor.archive-qualification",
        "qualification_scope": "historical_signal_gate_only", "target_ms": target,
        "passed": beam.passed, "beam_evidence": beam,
        "mode_evidence": {"qualified": false, "reason": "contemporaneous_mode_history_not_available_in_legacy_bundle"},
        "retention_qualified": false, "synthetic": Value::Null, "raw_persisted": false,
        "source_provenance": rows, "software": SOFTWARE,
        "configuration": {"sources_sha256": digest_json(&config)?, "policy_sha256": digest_json(&policy)?}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source {
            id: "HP101".into(),
            plane: "H".into(),
            digitizer: "digit10".into(),
            ring_order: 101.0,
            host: "127.0.0.1".into(),
            port: 6379,
            db: 0,
            position_key: "{BPM}:HP101:POSITION_RAW_R".into(),
            intensity_key: "{BPM}:HP101:INTENSITY_RAW_R".into(),
            beam_threshold: 200.0,
        }
    }

    fn raw(id: &str, values: &[f32]) -> StreamEntry {
        (
            id.into(),
            vec![(
                b"_".to_vec(),
                values
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect(),
            )],
        )
    }

    #[test]
    fn defaults_are_shadow_and_memory_bounded() {
        let policy: ArchivePolicy = serde_json::from_str("{}").unwrap();
        assert!(!policy.retention_enabled);
        assert_eq!(policy.intensity_prefix_turns, 0);
        policy.validate().unwrap();
        let mut enabled = policy.clone();
        enabled.intensity_prefix_turns = 1000;
        enabled.validate().unwrap();
        enabled.intensity_prefix_turns = 1001;
        assert!(enabled.validate().is_err());
        let mut invalid = policy.clone();
        invalid.max_memory_bytes = 128 * 1024 * 1024;
        assert!(invalid.validate().is_err());
        let mut invalid = policy.clone();
        invalid.reader_threads = 30;
        assert!(invalid.validate().is_err());
        let mut invalid = policy;
        invalid.gate.max_turns = 50_001;
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn missing_source_evidence_and_exhausted_search_are_not_reported_as_no_beam() {
        let mut beam = gate::evaluate(&[], &GatePolicy::default());
        assert_eq!(
            decision_kind(true, &beam, false, true),
            "rejected_source_evidence"
        );
        beam.reason = "gate_search_budget_exhausted".into();
        assert_eq!(
            decision_kind(true, &beam, true, true),
            "rejected_gate_uncertain"
        );
        beam.reason = "insufficient_joint_beam_support".into();
        assert_eq!(
            decision_kind(true, &beam, false, true),
            "rejected_source_evidence"
        );
        assert_eq!(decision_kind(true, &beam, true, true), "rejected_no_beam");
        assert_eq!(decision_state("rejected_no_beam"), "idle");
        assert_eq!(decision_kind(false, &beam, true, true), "rejected_mode");
        beam.passed = true;
        assert_eq!(decision_kind(true, &beam, false, false), "shadow_passed");
        assert_eq!(decision_kind(true, &beam, false, true), "accepted");
    }

    #[test]
    fn keeps_nonfinite_position_tail_and_marks_valid_prefix() {
        let policy = ArchivePolicy::default();
        let position = position(0, raw("1000-1", &[1.0, 2.0, f32::NAN, 4.0]), &policy).unwrap();
        assert_eq!(position.bytes.as_ref().unwrap().len(), 16);
        assert!(position.quality.structurally_valid);
        assert_eq!(position.quality.nonfinite_samples, 1);
        assert_eq!(position.quality.finite_prefix_samples, 2);
    }

    #[test]
    fn rejects_malformed_positions_without_losing_their_cursor_identity() {
        let policy = ArchivePolicy::default();
        let position = position(
            0,
            ("1000-3".into(), vec![(b"_".to_vec(), vec![0, 1, 2])]),
            &policy,
        )
        .unwrap();
        assert_eq!(position.id, "1000-3");
        assert!(position.bytes.is_none());
        assert!(!position.quality.structurally_valid);
        let next = next_cursors(&BTreeMap::new(), &[Some(position)], &[source()]);
        assert_eq!(next[&cursor_key(&source())], "1000-3");
    }

    #[test]
    fn intensity_requires_exact_id_full_length_and_finite_qualified_prefix() {
        let policy = ArchivePolicy::default();
        let source = source();
        let mut values = vec![500.0; 50_010];
        let position = position(0, raw("1000-3", &values), &policy).unwrap();
        let wrong = intensity(&source, &position, Some(raw("1000-4", &values)), &policy);
        assert!(wrong.prefix.is_none());
        assert!(wrong.early_support.is_none());
        let short = intensity(
            &source,
            &position,
            Some(raw("1000-3", &values[..50_000])),
            &policy,
        );
        assert!(short.prefix.is_none());
        assert!(short.early_support.is_none());
        values[50_005] = f32::NAN;
        let tail = intensity(&source, &position, Some(raw("1000-3", &values)), &policy);
        assert_eq!(tail.prefix.as_ref().unwrap().len(), 50_000);
        values[10] = f32::INFINITY;
        assert!(
            intensity(&source, &position, Some(raw("1000-3", &values)), &policy)
                .prefix
                .is_none()
        );
    }

    #[test]
    fn short_admission_search_still_records_real_late_intensity_and_holes() {
        let mut policy = ArchivePolicy::default();
        policy.gate.max_turns = 512;
        let source = source();
        let mut values = vec![201.0; 1100];
        values[700] = 200.0;
        values[701] = f32::INFINITY;
        let position = position(0, raw("1000-3", &vec![0.0; values.len()]), &policy).unwrap();
        let pair = intensity(&source, &position, Some(raw("1000-3", &values)), &policy);
        assert!(pair.qualified_for_gate);
        assert_eq!(pair.prefix.unwrap().len(), 512);
        assert_eq!(pair.provenance["qualified_prefix_samples"], 512);
        assert_eq!(pair.provenance["beam_threshold"], 200.0);
        let support = pair.early_support.unwrap();
        assert_eq!(support.turn_supported(700), Some(false));
        assert_eq!(support.turn_supported(701), None);
        assert_eq!(support.window_supported(702, 128), Some(true));
        assert_eq!(support.turn_supported(999), Some(true));
        assert_eq!(support.turn_supported(1000), None);
    }

    #[test]
    fn numeric_prefix_copies_exact_bytes_from_the_existing_partner() {
        let mut policy = ArchivePolicy::default();
        policy.gate.max_turns = 512;
        let source = source();
        let mut values = vec![201.0; 1100];
        values[512] = -0.0;
        values[700] = 200.0;
        values[1000] = f32::INFINITY;
        let expected: Vec<_> = values[..1000]
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let position = position(0, raw("1000-3", &vec![0.0; values.len()]), &policy).unwrap();
        let pair = intensity(&source, &position, Some(raw("1000-3", &values)), &policy);
        assert!(pair.archive_prefix.is_none());

        policy.intensity_prefix_turns = 1000;
        let pair = intensity(&source, &position, Some(raw("1000-3", &values)), &policy);
        assert_eq!(pair.archive_prefix.unwrap(), expected);
        assert_eq!(pair.prefix.unwrap().len(), 512);
        values[999] = f32::INFINITY;
        let pair = intensity(&source, &position, Some(raw("1000-3", &values)), &policy);
        assert!(pair.qualified_for_gate);
        assert!(pair.archive_prefix.is_none());
        assert_eq!(pair.early_support.unwrap().turn_supported(999), None);
    }

    #[test]
    fn event_cursor_never_consumes_future_lookahead() {
        let policy = ArchivePolicy::default();
        let mut pending = vec![
            Some(position(0, raw("1000-0", &[1.0]), &policy).unwrap()),
            Some(position(1, raw("1100-0", &[1.0]), &policy).unwrap()),
        ];
        let mut event = vec![None, None];
        take_bucket(&mut pending, &mut event, 1000, 25);
        assert!(event[0].is_some());
        assert!(event[1].is_none());
        assert!(pending[1].is_some());
        let sources = [
            source(),
            Source {
                id: "VP102".into(),
                position_key: "{BPM}:VP102:POSITION_RAW_R".into(),
                ..source()
            },
        ];
        let cursors = next_cursors(&BTreeMap::new(), &event, &sources);
        assert_eq!(cursors.len(), 1);
    }

    #[test]
    fn conservative_mode_interval_includes_entire_waveform_and_guard() {
        let policy = ArchivePolicy::default();
        let position = position(0, raw("10000-0", &vec![0.0; 250_000]), &policy).unwrap();
        assert_eq!(
            mode_interval(&[Some(position)], &policy).unwrap(),
            (8577, 11423)
        );
    }

    #[test]
    fn mode_decoding_is_binary_and_unknown_is_fail_closed() {
        assert_eq!(decode_mode(&0_u32.to_le_bytes()), Some(0));
        assert_eq!(decode_mode(&1_u16.to_le_bytes()), Some(1));
        assert_eq!(decode_mode(&[0, 0, 0]), None);
        assert_eq!(decode_mode(b"0"), Some(48));
    }

    fn mode_entry(id: &str, mode: u32) -> StreamEntry {
        (
            id.into(),
            vec![(b"_".to_vec(), mode.to_le_bytes().to_vec())],
        )
    }

    #[test]
    fn retrieved_state_history_accepts_an_old_zero_baseline() {
        let baseline = vec![mode_entry("1-0", 0)];
        let evidence = qualify_retrieved_mode_history(
            vec![baseline.clone(), vec![], baseline],
            1_000_000,
            1_001_000,
            false,
            2500,
        );
        assert!(evidence.qualified);
        assert_eq!(evidence.samples[0].id, "1-0");
    }

    #[test]
    fn retrieved_history_keeps_every_transition_in_starting_millisecond() {
        let baseline = vec![mode_entry("1000-3", 0)];
        let transitions = vec![
            mode_entry("1000-1", 0),
            mode_entry("1000-2", 1),
            mode_entry("1000-3", 0),
        ];
        let evidence = qualify_retrieved_mode_history(
            vec![baseline.clone(), transitions, baseline],
            1000,
            2000,
            false,
            2500,
        );
        assert!(!evidence.qualified);
        assert_eq!(evidence.reason, "test_mode_enabled");
    }

    #[test]
    fn retrieved_history_fails_closed_for_truncation_or_racing_trim() {
        let baseline = vec![mode_entry("1000-0", 0)];
        let overflow = (0..=MODE_HISTORY_LIMIT)
            .map(|i| mode_entry(&format!("{}-0", 1001 + i), 0))
            .collect();
        assert!(
            !qualify_retrieved_mode_history(
                vec![baseline.clone(), overflow, baseline.clone()],
                1000,
                2000,
                false,
                2500
            )
            .qualified
        );
        let changed =
            qualify_retrieved_mode_history(vec![baseline, vec![], vec![]], 1000, 2000, false, 2500);
        assert!(!changed.qualified);
        assert_eq!(changed.reason, "mode_baseline_changed_during_retrieval");
    }

    #[test]
    fn periodic_retrieval_requires_a_post_interval_poll() {
        let baseline = vec![mode_entry("1000-0", 0)];
        let evidence = qualify_retrieved_mode_history(
            vec![
                baseline.clone(),
                vec![mode_entry("1500-0", 0)],
                baseline.clone(),
            ],
            1000,
            2000,
            true,
            2500,
        );
        assert!(!evidence.qualified);
        assert_eq!(evidence.reason, "missing_mode_trailing_sample");
        assert!(
            qualify_retrieved_mode_history(
                vec![
                    baseline.clone(),
                    vec![mode_entry("1500-0", 0), mode_entry("2001-0", 0)],
                    baseline
                ],
                1000,
                2000,
                true,
                2500,
            )
            .qualified
        );
    }

    #[test]
    fn potential_trim_gap_does_not_invent_lost_count() {
        let info = redis::Value::Array(vec![
            redis::Value::BulkString(b"length".to_vec()),
            redis::Value::Int(10),
            redis::Value::BulkString(b"entries-added".to_vec()),
            redis::Value::Int(50),
            redis::Value::BulkString(b"first-entry".to_vec()),
            redis::Value::Array(vec![
                redis::Value::BulkString(b"2000-0".to_vec()),
                redis::Value::Array(vec![]),
            ]),
        ]);
        let value = parse_stream_info(&info, Some(&"1000-0".to_string()));
        assert_eq!(value["potential_retention_gap"], true);
        assert!(value["lost_count"].is_null());
        assert_eq!(
            parse_stream_info(&info, None)["potential_retention_gap"],
            false
        );
    }

    #[test]
    fn board_identity_derives_hardware_ip_not_redis_proxy_ip() {
        let source = source();
        assert_eq!(bpm_ip(&source), "10.200.22.10");
        assert_eq!(house(&source), "house10");
        assert!(board_number("digit15").is_err());
        assert!(board_number("digit010").is_err());
        assert!(board_number("digit70").is_err());
        assert!(channel_matches_board(10, "H", 101));
        assert!(!channel_matches_board(10, "H", 117));
        assert!(channel_matches_board(20, "H", 217));
        assert!(!channel_matches_board(20, "H", 201));
        assert!(channel_matches_board(14, "V", 119));
        assert!(!channel_matches_board(14, "V", 120));
    }

    #[test]
    fn legacy_bundle_metadata_cannot_change_topology() {
        let source = source();
        let rows = vec![
            json!({"stream_key": "{MUON:BPM:10.200.22.10}:HP101:TBT_POSITION_RAW", "plane": "H", "bpm_ip": "10.200.22.10"}),
        ];
        assert!(bundle_stream(&rows, &source, false).unwrap().is_some());
        let bad = vec![json!({"stream_key": source.position_key, "plane": "V"})];
        assert!(bundle_stream(&bad, &source, false).is_err());
    }
}
