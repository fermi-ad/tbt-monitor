use crate::types::*;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

#[path = "pva_data.rs"]
mod pva_data;

pub struct PvaClient {
    ctx: pvxs_sys::Context,
    /// The one name server this client asks (`connect_to`), or `None` for
    /// the EPICS environment; subscriptions make their contexts the same way.
    server: Option<String>,
}

impl PvaClient {
    pub fn new() -> Result<Self, PvaError> {
        Ok(Self {
            ctx: pvxs_sys::Context::from_env().map_err(|e| PvaError::Init(format!("{e:?}")))?,
            server: None,
        })
    }

    pub fn get_blocking(&mut self, key: &PvKey, timeout: Duration) -> Result<PvValue, PvaError> {
        let (channel, prefix) = key.channel_and_prefix();
        let v = self
            .ctx
            .get(channel, timeout.as_secs_f64())
            .map_err(|e| PvaError::Get(format!("{e:?}")))?;
        decode_value_at(&v, &prefix).map_err(PvaError::Get)
    }

    /// Read an areaDetector image (NTNDArray) once, its pixels as raw
    /// bytes (`ndarray`). A PV that is no image is [`PvaError::Get`].
    pub fn get_ndarray(
        &mut self,
        name: &str,
        timeout: Duration,
    ) -> Result<crate::ndarray::NdArray, PvaError> {
        let v = self
            .ctx
            .get(name, timeout.as_secs_f64())
            .map_err(|e| PvaError::Get(format!("{name}: {e}")))?;
        crate::ndarray::from_value(&v).map_err(|e| PvaError::Get(format!("{name}: {e}")))
    }

    pub fn put_blocking(
        &mut self,
        key: &PvKey,
        value: PvValue,
        timeout: Duration,
    ) -> Result<(), PvaError> {
        let t = timeout.as_secs_f64();
        let n = key.name();
        if crate::read_only::on() {
            return Err(PvaError::Put(crate::read_only::refusal(n)));
        }
        if n.contains('/') {
            return Err(PvaError::Put(format!(
                "{n}: writes to a structure field are not supported"
            )));
        }
        let res = match value {
            PvValue::Double(v) => self.ctx.put_double(n, v, t),
            PvValue::Long(v) => self.ctx.put_int32(n, v, t),
            PvValue::String(s) => self.ctx.put_string(n, &s, t),
            PvValue::Enum { index, .. } => self.ctx.put_enum(n, index, t),
            PvValue::DoubleArray(a) => self.ctx.put_double_array(n, a, t),
            PvValue::LongArray(a) => self.ctx.put_int32_array(n, a, t),
            PvValue::StringArray(a) => self.ctx.put_string_array(n, a, t),
            PvValue::Table(_) => {
                return Err(PvaError::Put(format!(
                    "{n}: table writes are not supported"
                )))
            }
        };
        res.map_err(|e| put_error(&e.to_string(), timeout))
    }

    /// Execute a PVA RPC against `endpoint` with named `args`, decoding the
    /// returned structure's `h` / `v` / `inten` double-array fields. Stateless
    /// per call (no shared setpoints) — safe for concurrent users.
    pub fn rpc_orbit(
        &mut self,
        endpoint: &str,
        args: &[RpcArg],
        timeout: Duration,
    ) -> Result<OrbitArrays, PvaError> {
        let mut rpc = self
            .ctx
            .rpc(endpoint)
            .map_err(|e| PvaError::Rpc(format!("{e:?}")))?;
        for a in args {
            let r = match a {
                RpcArg::Str(n, v) => rpc.arg_string(n, v).map(|_| ()),
                RpcArg::Int(n, v) => rpc.arg_int32(n, *v).map(|_| ()),
                RpcArg::Double(n, v) => rpc.arg_double(n, *v).map(|_| ()),
            };
            r.map_err(|e| PvaError::Rpc(format!("{e:?}")))?;
        }
        let result = rpc
            .execute(timeout.as_secs_f64())
            .map_err(|e| PvaError::Rpc(format!("{e:?}")))?;
        if !result.is_valid() {
            return Err(PvaError::Rpc("invalid RPC result".into()));
        }
        Ok(OrbitArrays {
            h: result.get_field_double_array("h_orbit").unwrap_or_default(),
            v: result.get_field_double_array("v_orbit").unwrap_or_default(),
            inten: result
                .get_field_double_array("h_intensity")
                .or_else(|_| result.get_field_double_array("v_intensity"))
                .unwrap_or_default(),
            h_names: result.get_field_string_array("h_names").unwrap_or_default(),
            v_names: result.get_field_string_array("v_names").unwrap_or_default(),
            time_ns: result.get_field_double("time_ns").unwrap_or(0.0),
        })
    }

    /// Execute a generic query RPC (`SLICE`/`DECIMATE`/`ON_EVENT`/`ON_EVENT_TIME`/
    /// `AVERAGE`), decoding the `QueryReply` struct. Stateless per call.
    pub fn rpc_query(
        &mut self,
        endpoint: &str,
        args: &[RpcArg],
        timeout: Duration,
    ) -> Result<QueryReply, PvaError> {
        let mut rpc = self
            .ctx
            .rpc(endpoint)
            .map_err(|e| PvaError::Rpc(format!("{e:?}")))?;
        for a in args {
            let r = match a {
                RpcArg::Str(n, v) => rpc.arg_string(n, v).map(|_| ()),
                RpcArg::Int(n, v) => rpc.arg_int32(n, *v).map(|_| ()),
                RpcArg::Double(n, v) => rpc.arg_double(n, *v).map(|_| ()),
            };
            r.map_err(|e| PvaError::Rpc(format!("{e:?}")))?;
        }
        let result = rpc
            .execute(timeout.as_secs_f64())
            .map_err(|e| PvaError::Rpc(format!("{e:?}")))?;
        if !result.is_valid() {
            return Err(PvaError::Rpc("invalid RPC result".into()));
        }
        Ok(QueryReply {
            values: result.get_field_double_array("values").unwrap_or_default(),
            event_time_ns: result.get_field_double("event_time_ns").unwrap_or(0.0),
            units: result.get_field_string("units").unwrap_or_default(),
            message: result
                .get_field_string("status.message")
                .unwrap_or_default(),
        })
    }

    /// Subscribe to a PV. Returns the value channel plus a `Sender<()>` that
    /// the caller MUST keep alive for the lifetime of the subscription; when
    /// it is dropped, the monitor is stopped within one poll (≤ 20 ms), even
    /// for a PV that never posts. All subscriptions to one name server (or
    /// one PVA environment) share one context on one thread (see
    /// `hub_subscribe`).
    pub fn subscribe(&mut self, key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), PvaError> {
        self.spawn_subscription(key, SubOptions::default())
    }

    /// As [`PvaClient::subscribe`], and each update also carries the whole
    /// value in [`PvUpdate::data`] (the field path's sub-tree for
    /// `PV/FIELD`). `request` is a pvRequest: `field(a,b.c)` keeps only those
    /// fields in `data`, `record[...]` options go to the server.
    pub fn subscribe_full(
        &mut self,
        key: &PvKey,
        request: Option<&str>,
    ) -> Result<(Receiver<PvUpdate>, Sender<()>), PvaError> {
        self.spawn_subscription(
            key,
            SubOptions {
                full: true,
                request: request.map(str::to_string),
                ..SubOptions::default()
            },
        )
    }

    /// As [`PvaClient::subscribe`], with a pvRequest for the monitor, the
    /// updates decoded the same way (no `data`). For a PV that posts in
    /// bursts, `record[queueSize=N]` keeps N updates where pvxs keeps 4
    /// and merges the rest into the last (clock-scope-tui's stream ids).
    pub fn subscribe_with(
        &mut self,
        key: &PvKey,
        request: &str,
    ) -> Result<(Receiver<PvUpdate>, Sender<()>), PvaError> {
        self.spawn_subscription(
            key,
            SubOptions {
                request: Some(request.to_string()),
                ..SubOptions::default()
            },
        )
    }

    fn spawn_subscription(
        &mut self,
        key: &PvKey,
        mut opts: SubOptions,
    ) -> Result<(Receiver<PvUpdate>, Sender<()>), PvaError> {
        opts.server = self.server.clone();
        hub_subscribe(key.clone(), opts)
    }
}

/// How a subscription thread connects and what its updates carry.
#[derive(Debug, Clone, Default)]
struct SubOptions {
    /// One name server (`PvaClient::connect_to`), else the environment.
    server: Option<String>,
    /// Fill `PvUpdate::data` with the whole value.
    full: bool,
    /// A pvRequest for the monitor and the `data` field selection.
    request: Option<String>,
}

/// Subscriptions to one name server (or the environment's) share one
/// `pvxs_sys::Context` on one thread. A context and a thread per PV cost
/// hundreds of threads and descriptors on a screen of ~240 PVs (bpm-hub-tui's
/// MI-8 crashed past them). `pvxs_sys::Monitor` is `!Send`, so the hub thread
/// makes and polls every monitor itself; subscribers see only channels.
enum HubCmd {
    Subscribe {
        key: PvKey,
        opts: SubOptions,
        tx: Sender<PvUpdate>,
        shutdown: Receiver<()>,
    },
}

/// A hub per explicit name server, or per PVA environment (`EPICS_PVA_*` as
/// it was at the subscription): a client that finds servers through the
/// environment follows a change of it, as the context per PV did.
type HubKey = (Option<String>, Vec<(String, String)>);

type Hubs = Mutex<HashMap<HubKey, Sender<HubCmd>>>;

fn pva_env() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with("EPICS_PVA"))
        .collect();
    v.sort();
    v
}

fn hubs() -> &'static Hubs {
    static HUBS: OnceLock<Hubs> = OnceLock::new();
    HUBS.get_or_init(Default::default)
}

fn hub_subscribe(
    key: PvKey,
    opts: SubOptions,
) -> Result<(Receiver<PvUpdate>, Sender<()>), PvaError> {
    let (tx, rx) = bounded::<PvUpdate>(256);
    let (shutdown_tx, shutdown) = bounded::<()>(1);
    let server = opts.server.clone();
    let hub_key: HubKey = match &server {
        Some(_) => (server.clone(), Vec::new()),
        None => (None, pva_env()),
    };
    let mut cmd = HubCmd::Subscribe {
        key,
        opts,
        tx,
        shutdown,
    };
    let mut hubs = hubs().lock().unwrap_or_else(|e| e.into_inner());
    // A hub thread that has gone is replaced once.
    for _ in 0..2 {
        let hub = match hubs.get(&hub_key) {
            Some(h) => h.clone(),
            None => {
                let (htx, hrx) = unbounded::<HubCmd>();
                let s = server.clone();
                thread::Builder::new()
                    .name("pva-hub".into())
                    .spawn(move || run_hub(s, hrx))
                    .map_err(|e| PvaError::Init(e.to_string()))?;
                hubs.insert(hub_key.clone(), htx.clone());
                htx
            }
        };
        match hub.send(cmd) {
            Ok(()) => return Ok((rx, shutdown_tx)),
            Err(e) => {
                cmd = e.0;
                hubs.remove(&hub_key);
            }
        }
    }
    Err(PvaError::Init("no subscription thread".into()))
}

fn run_hub(server: Option<String>, rx: Receiver<HubCmd>) {
    // Made at the first subscription; one that fails is tried again at the
    // next.
    let mut ctx: Option<pvxs_sys::Context> = None;
    let mut subs: Vec<Sub> = Vec::new();
    loop {
        // Nothing to poll: wait for a subscription.
        let first = if subs.is_empty() {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            }
        } else {
            None
        };
        for cmd in first.into_iter().chain(rx.try_iter()) {
            let HubCmd::Subscribe {
                key,
                opts,
                tx,
                shutdown,
            } = cmd;
            if ctx.is_none() {
                ctx = match &server {
                    Some(s) => pvxs_sys::Context::for_server(s),
                    None => pvxs_sys::Context::from_env(),
                }
                .ok();
            }
            match ctx.as_mut() {
                Some(c) => subs.extend(Sub::open(c, key, opts, tx, shutdown)),
                None => {
                    let _ = tx.try_send(synth(&key, PvStatus::NeverConnected));
                }
            }
        }
        // pvxs-sys's update reads never block, so each subscription is
        // polled on its own clock: at once after it moved data, every 1 ms
        // while it is posting, every 20 ms once quiet; the hub sleeps until
        // the earliest.
        let now = Instant::now();
        subs.retain_mut(|s| {
            if now < s.next_poll {
                return true;
            }
            // A panic decoding one PV ends that subscription, not the hub
            // and every other PV on the server.
            let step = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.step()))
                .unwrap_or(Step::Done);
            let moved = match step {
                Step::Moved => true,
                Step::Idle => false,
                Step::Done => return false,
            };
            s.next_poll = next_poll(Instant::now(), moved, s.last_update.elapsed());
            true
        });
        let wait = hub_sleep(Instant::now(), subs.iter().map(|s| s.next_poll));
        if !wait.is_zero() {
            thread::sleep(wait);
        }
    }
}

/// One subscription on the hub thread.
struct Sub {
    key: PvKey,
    opts: SubOptions,
    tx: Sender<PvUpdate>,
    shutdown: Receiver<()>,
    mon: pvxs_sys::Monitor,
    prefix: String,
    names: FieldNames,
    data_path: String,
    connected: bool,
    last_update: Instant,
    /// When the hub polls this monitor next.
    next_poll: Instant,
    /// When the metadata was last read; none: at the next update.
    meta_at: Option<Instant>,
}

enum Step {
    Moved,
    Idle,
    Done,
}

impl Sub {
    /// The monitor started, or None with the reason sent to the subscriber.
    fn open(
        ctx: &mut pvxs_sys::Context,
        key: PvKey,
        opts: SubOptions,
        tx: Sender<PvUpdate>,
        shutdown: Receiver<()>,
    ) -> Option<Sub> {
        let (channel, prefix) = key.channel_and_prefix();
        let mut mon = match ctx.monitor(channel) {
            Ok(m) => m,
            Err(_) => {
                let _ = tx.try_send(synth(&key, PvStatus::NeverConnected));
                return None;
            }
        };
        if let Some(r) = &opts.request {
            mon.set_request(r);
        }
        if mon.start().is_err() {
            let _ = tx.try_send(synth(&key, PvStatus::Disconnected));
            return None;
        }
        let data_path = prefix.trim_end_matches('.').to_string();
        let names = FieldNames::new(&prefix);
        Some(Sub {
            prefix: prefix.to_string(),
            names,
            data_path,
            key,
            opts,
            tx,
            shutdown,
            mon,
            connected: false,
            // Long ago: a PV starts on the slow poll.
            last_update: Instant::now() - ACTIVE_FOR,
            next_poll: Instant::now(),
            meta_at: None,
        })
    }

    /// Move what the monitor has to the subscriber, as far as its queue has
    /// room. A full queue leaves the updates in pvxs's own (which keeps 4 and
    /// merges the rest into the last), so a subscriber that is slow to read
    /// holds up no other and still gets the latest value.
    fn step(&mut self) -> Step {
        use crossbeam_channel::{TryRecvError, TrySendError};
        if matches!(self.shutdown.try_recv(), Err(TryRecvError::Disconnected)) {
            let _ = self.mon.stop();
            return Step::Done;
        }
        let mut moved = false;
        while !self.tx.is_full() {
            match self.mon.try_get_update() {
                Ok(Some(v)) => {
                    let u = self.decode(&v);
                    match self.tx.try_send(u) {
                        Ok(()) | Err(TrySendError::Full(_)) => {}
                        Err(TrySendError::Disconnected(_)) => {
                            let _ = self.mon.stop();
                            return Step::Done;
                        }
                    }
                    moved = true;
                    self.last_update = Instant::now();
                }
                _ => {
                    // No update (or a connect/disconnect event): say
                    // Disconnected once when a connection is lost.
                    if !self.mon.is_connected() && self.connected {
                        match self.tx.try_send(synth(&self.key, PvStatus::Disconnected)) {
                            Ok(()) => self.connected = false,
                            Err(TrySendError::Full(_)) => {}
                            Err(TrySendError::Disconnected(_)) => {
                                let _ = self.mon.stop();
                                return Step::Done;
                            }
                        }
                    }
                    break;
                }
            }
        }
        if moved {
            Step::Moved
        } else {
            Step::Idle
        }
    }

    fn decode(&mut self, v: &pvxs_sys::Value) -> PvUpdate {
        if !v.is_valid() {
            return synth(&self.key, PvStatus::TypeUnsupported);
        }
        if !self.connected {
            self.meta_at = None;
        }
        self.connected = true;
        let now = Instant::now();
        let meta = meta_due(self.meta_at, now);
        if meta {
            self.meta_at = Some(now);
        }
        let mut u = decode_update(&self.key, v, &self.prefix, &self.names, meta);
        if self.opts.full {
            u.data = crate::data::from_rows(&v.rows()).ok().and_then(|d| {
                let d = match &self.opts.request {
                    Some(r) => crate::data::select_fields(&d, r),
                    None => d,
                };
                d.at(&self.data_path).cloned()
            });
        }
        u
    }
}

/// How long a per-PV monitor thread sleeps between empty polls. See the note in
/// `run_pva_subscription` about pvxs-sys ignoring `get_update`'s timeout.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// The same while the PV is posting (an update in the last [`ACTIVE_FOR`]).
const POLL_ACTIVE: Duration = Duration::from_millis(1);
const ACTIVE_FOR: Duration = Duration::from_millis(500);

/// When a subscription is polled next: at once after it moved data, else
/// after its [`poll_interval`].
fn next_poll(now: Instant, moved: bool, since_update: Duration) -> Instant {
    if moved {
        now
    } else {
        now + poll_interval(since_update)
    }
}

/// How long the hub sleeps: until the earliest next poll, at most
/// [`POLL_INTERVAL`], and at least [`POLL_ACTIVE`] unless a poll is due
/// now. Many subscriptions on staggered clocks are due microseconds apart;
/// waking for each was a walk over all of them every few microseconds
/// (1798 quiet monitors: ~4000 wakes a second, a quarter of a core). The
/// ones due meanwhile are polled together at the next wake, at most one
/// active poll late.
fn hub_sleep(now: Instant, next: impl Iterator<Item = Instant>) -> Duration {
    let earliest = next
        .map(|t| t.saturating_duration_since(now))
        .min()
        .unwrap_or(POLL_INTERVAL);
    if earliest.is_zero() {
        return earliest;
    }
    earliest.max(POLL_ACTIVE).min(POLL_INTERVAL)
}

/// The sleep after an empty poll, `since` the last update.
fn poll_interval(since: Duration) -> Duration {
    if since < ACTIVE_FOR {
        POLL_ACTIVE
    } else {
        POLL_INTERVAL
    }
}

fn synth(key: &PvKey, status: PvStatus) -> PvUpdate {
    PvUpdate {
        key: key.clone(),
        status,
        ts: Some(std::time::SystemTime::now()),
        sevr: Severity::Invalid,
        ..Default::default()
    }
}

/// Extract just the value (no metadata) of the structure member at `p`: `""`
/// for the whole PV, `"FIELD."` for a field path. Every lookup is prefixed:
/// `{p}value`, `{p}value.index`, ...
pub(crate) fn decode_value_at(v: &pvxs_sys::Value, p: &str) -> Result<PvValue, String> {
    if !v.is_valid() {
        return Err("invalid value".into());
    }
    // NTEnum: index + choices.
    if let (Ok(idx), Ok(choices)) = (
        v.get_field_enum(&format!("{p}value.index")),
        v.get_field_string_array(&format!("{p}value.choices")),
    ) {
        return Ok(PvValue::Enum {
            index: idx,
            choices,
        });
    }
    // NTTable: labels + a `value` structure of column arrays.
    if let Some(t) = decode_table(v, p) {
        return Ok(PvValue::Table(t));
    }
    let f = format!("{p}value");
    // By wire type first: pvxs converts an integer or a numeric string to a
    // double when asked for one, so an int32 PV read as Double and a
    // stringout holding "12" as 12.0 (#30).
    match v.get_field_type_name(&f).map(|t| wire_of(&t)) {
        Ok(Wire::Int32) => {
            if let Ok(i) = v.get_field_int32(&f) {
                return Ok(PvValue::Long(i));
            }
        }
        Ok(Wire::Text) => {
            if let Ok(s) = v.get_field_string(&f) {
                return Ok(PvValue::String(s));
            }
        }
        _ => {}
    }
    if let Ok(d) = v.get_field_double(&f) {
        return Ok(PvValue::Double(d));
    }
    if let Ok(i) = v.get_field_int32(&f) {
        return Ok(PvValue::Long(i));
    }
    if let Ok(s) = v.get_field_string(&f) {
        return Ok(PvValue::String(s));
    }
    if let Ok(a) = v.get_field_double_array(&f) {
        return Ok(PvValue::DoubleArray(a));
    }
    if let Ok(a) = v.get_field_int32_array(&f) {
        return Ok(PvValue::LongArray(a));
    }
    if let Ok(a) = v.get_field_string_array(&f) {
        return Ok(PvValue::StringArray(a));
    }
    Err("unsupported PVA value shape".into())
}

/// How a scalar `value` is decoded, by its PVA type name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wire {
    /// An integer that fits `PvValue::Long` (i32).
    Int32,
    /// A string.
    Text,
    /// Anything else, in the old order (double first): floats, wider
    /// integers (a double, exact to 2^53), bool, arrays, structures.
    Other,
}

/// The decoder for a field of PVA type `t` (`field.type().name()`).
pub(crate) fn wire_of(t: &str) -> Wire {
    match t {
        "int8_t" | "uint8_t" | "int16_t" | "uint16_t" | "int32_t" => Wire::Int32,
        "string" => Wire::Text,
        _ => Wire::Other,
    }
}

/// Decode an NTTable at `p`, or `None` when it is not one. Columns are decoded
/// by wire type: integers exactly as i64, floats as f64, strings as text.
fn decode_table(v: &pvxs_sys::Value, p: &str) -> Option<Table> {
    let labels = v.get_field_string_array(&format!("{p}labels")).ok()?;
    let names = v.get_field_member_names(&format!("{p}value")).ok()?;
    if names.is_empty() {
        return None;
    }
    let mut columns = Vec::with_capacity(names.len());
    for name in &names {
        let f = format!("{p}value.{name}");
        let ty = v.get_field_type_name(&f).unwrap_or_default();
        let col = if ty.starts_with("string") {
            Column::Text(v.get_field_string_array(&f).ok()?)
        } else if ty.starts_with("float") || ty.starts_with("double") {
            Column::Float(v.get_field_double_array(&f).ok()?)
        } else {
            match v.get_field_int64_array(&f) {
                Ok(a) => Column::Int(a),
                Err(_) => Column::Float(v.get_field_double_array(&f).ok()?),
            }
        };
        columns.push(col);
    }
    Some(Table {
        labels,
        names,
        columns,
    })
}

/// Build a complete PvUpdate from a wire-level Value, including any metadata
/// present in alarm/display/control sub-structures.
/// Prefixed by `p` like `decode_value_at`.
/// The field names a monitor reads, with its prefix, made once (#47).
pub(crate) struct FieldNames {
    pub severity: String,
    pub status: String,
    pub message: String,
    pub units: String,
    pub description: String,
    pub precision: String,
    pub disp_low: String,
    pub disp_high: String,
    pub ctrl_low: String,
    pub ctrl_high: String,
    pub ts_secs: String,
    pub ts_nanos: String,
    pub user_tag: String,
    pub form_index: String,
    pub form: String,
    pub form_choices: String,
    pub min_step: String,
    pub low_alarm: String,
    pub low_warning: String,
    pub high_warning: String,
    pub high_alarm: String,
    pub low_alarm_sevr: String,
    pub low_warning_sevr: String,
    pub high_warning_sevr: String,
    pub high_alarm_sevr: String,
    pub hysteresis: String,
}

impl FieldNames {
    pub(crate) fn new(p: &str) -> FieldNames {
        let n = |f: &str| format!("{p}{f}");
        FieldNames {
            severity: n("alarm.severity"),
            status: n("alarm.status"),
            message: n("alarm.message"),
            units: n("display.units"),
            description: n("display.description"),
            precision: n("display.precision"),
            disp_low: n("display.limitLow"),
            disp_high: n("display.limitHigh"),
            ctrl_low: n("control.limitLow"),
            ctrl_high: n("control.limitHigh"),
            ts_secs: n("timeStamp.secondsPastEpoch"),
            ts_nanos: n("timeStamp.nanoseconds"),
            user_tag: n("timeStamp.userTag"),
            form_index: n("display.form.index"),
            form: n("display.form"),
            form_choices: n("display.form.choices"),
            min_step: n("control.minStep"),
            low_alarm: n("valueAlarm.lowAlarmLimit"),
            low_warning: n("valueAlarm.lowWarningLimit"),
            high_warning: n("valueAlarm.highWarningLimit"),
            high_alarm: n("valueAlarm.highAlarmLimit"),
            low_alarm_sevr: n("valueAlarm.lowAlarmSeverity"),
            low_warning_sevr: n("valueAlarm.lowWarningSeverity"),
            high_warning_sevr: n("valueAlarm.highWarningSeverity"),
            high_alarm_sevr: n("valueAlarm.highAlarmSeverity"),
            hysteresis: n("valueAlarm.hysteresis"),
        }
    }
}

/// The display, control and alarm-limit fields are read at most this
/// often after the first update of a connection (#47).
pub(crate) const META_EVERY: Duration = Duration::from_secs(5);

/// Whether an update read at `now` takes the metadata too.
pub(crate) fn meta_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= META_EVERY)
}

/// An update's value, time and alarm, and with `meta` its display,
/// control and alarm-limit fields (else those are `None`), the field names
/// made once for the monitor (#47).
pub(crate) fn decode_update(
    key: &PvKey,
    v: &pvxs_sys::Value,
    p: &str,
    f: &FieldNames,
    meta: bool,
) -> PvUpdate {
    use std::time::{Duration as D, UNIX_EPOCH};
    let value = decode_value_at(v, p).ok();
    let sevr = v
        .get_field_int32(&f.severity)
        .map(Severity::from_i32)
        .unwrap_or(Severity::NoAlarm);
    let alarm_status = v.get_field_int32(&f.status).ok();
    let alarm_message = v
        .get_field_string(&f.message)
        .ok()
        .filter(|s| !s.is_empty());
    // Timestamp: secondsPastEpoch is int64, but pvxs-sys only exposes int32 and double.
    // Use double — f64 represents int64 exactly up to 2^53, so this is safe through ~year 285M.
    let ts_secs = v.get_field_double(&f.ts_secs).ok();
    let ts_nanos = v.get_field_int32(&f.ts_nanos).ok();
    let ts = match (ts_secs, ts_nanos) {
        (Some(s), Some(n)) if s > 0.0 => Some(UNIX_EPOCH + D::new(s as u64, n.max(0) as u32)),
        _ => Some(std::time::SystemTime::now()),
    };
    let timestamp_user_tag = v.get_field_int32(&f.user_tag).ok();
    let mut u = PvUpdate {
        key: key.clone(),
        status: PvStatus::Connected,
        value,
        ts,
        sevr,
        alarm_status,
        alarm_message,
        timestamp_user_tag,
        ..Default::default()
    };
    if !meta {
        return u;
    }
    let s = |n: &str| v.get_field_string(n).ok().filter(|s| !s.is_empty());
    let d = |n: &str| v.get_field_double(n).ok();
    let i = |n: &str| v.get_field_int32(n).ok();
    u.units = s(&f.units);
    u.description = s(&f.description);
    u.precision = i(&f.precision);
    u.display_low = d(&f.disp_low);
    u.display_high = d(&f.disp_high);
    u.control_low = d(&f.ctrl_low);
    u.control_high = d(&f.ctrl_high);
    u.display_form_index =
        i(&f.form_index).or_else(|| v.get_field_enum(&f.form).ok().map(|x| x as i32));
    u.display_form_choices = v.get_field_string_array(&f.form_choices).ok();
    u.control_min_step = d(&f.min_step);
    u.value_alarm_low_alarm_limit = d(&f.low_alarm);
    u.value_alarm_low_warning_limit = d(&f.low_warning);
    u.value_alarm_high_warning_limit = d(&f.high_warning);
    u.value_alarm_high_alarm_limit = d(&f.high_alarm);
    u.value_alarm_low_alarm_severity = i(&f.low_alarm_sevr);
    u.value_alarm_low_warning_severity = i(&f.low_warning_sevr);
    u.value_alarm_high_warning_severity = i(&f.high_warning_sevr);
    u.value_alarm_high_alarm_severity = i(&f.high_alarm_sevr);
    u.value_alarm_hysteresis = d(&f.hysteresis);
    u
}

#[derive(Debug, Error)]
pub enum PvaError {
    #[error("PVA init: {0}")]
    Init(String),
    #[error("PVA get: {0}")]
    Get(String),
    #[error("PVA put: {0}")]
    Put(String),
    #[error("PVA rpc: {0}")]
    Rpc(String),
    #[error("PVA timeout after {0:?}")]
    Timeout(Duration),
}

/// A named RPC argument (the request side of a PVA RPC call). Note: pvxs-sys 0.1
/// exposes no int64 arg builder, so int64 ns windows are sent as `Double` and
/// coerced server-side (exact for window lengths < 2^53 ns ≈ 104 days).
#[derive(Debug, Clone)]
pub enum RpcArg {
    Str(String, String),
    Int(String, i32),
    Double(String, f64),
}

/// Decoded `OrbitReply` from `SL:ORBIT_RPC` (one value per BPM in the
/// section, with per-point lattice labels). `h`/`v`/`inten` are the position and
/// intensity arrays; `*_names` are the reply's per-point BPM labels.
#[derive(Debug, Clone, Default)]
pub struct OrbitArrays {
    pub h: Vec<f64>,
    pub v: Vec<f64>,
    pub inten: Vec<f64>,
    pub h_names: Vec<String>,
    pub v_names: Vec<String>,
    /// Reply `time_ns` read best-effort as f64 (int64 field, see RpcArg note); 0 if absent.
    pub time_ns: f64,
}

/// Decoded `QueryReply` from the array-returning RPCs (`SLICE`/`DECIMATE`/
/// `ON_EVENT`/`ON_EVENT_TIME`/`AVERAGE`). `times_ns` (int64[]) is unreadable via
/// pvxs-sys 0.1 and intentionally omitted — callers tag frames with the request
/// window they issued.
#[derive(Debug, Clone, Default)]
pub struct QueryReply {
    pub values: Vec<f64>,
    /// Resolved event time (`event_time_ns`), read best-effort as f64; 0 if absent.
    pub event_time_ns: f64,
    pub units: String,
    pub message: String,
}

#[cfg(test)]
mod poll_tests {
    use super::*;

    #[test]
    fn field_names_are_made_once_with_the_prefix() {
        // Issue #47: each update formatted every field name again.
        let f = FieldNames::new("value.");
        assert_eq!(f.severity, "value.alarm.severity");
        assert_eq!(f.units, "value.display.units");
        assert_eq!(f.hysteresis, "value.valueAlarm.hysteresis");
        assert_eq!(FieldNames::new("").ts_secs, "timeStamp.secondsPastEpoch");
    }

    #[test]
    fn metadata_is_read_at_connect_and_then_now_and_again() {
        let t = Instant::now();
        assert!(meta_due(None, t), "the first update");
        assert!(!meta_due(Some(t), t + Duration::from_secs(1)));
        assert!(meta_due(Some(t), t + META_EVERY));
    }

    #[test]
    fn a_posting_pv_is_polled_every_millisecond_and_a_quiet_one_slowly() {
        assert_eq!(poll_interval(Duration::from_millis(3)), POLL_ACTIVE);
        assert_eq!(poll_interval(Duration::from_secs(2)), POLL_INTERVAL);
    }

    #[test]
    fn each_subscription_keeps_its_own_poll_time() {
        // One posting PV must not make the hub poll every quiet one each
        // millisecond (~240 monitors on a Booster page).
        let t = Instant::now();
        assert_eq!(
            next_poll(t, true, Duration::from_secs(9)),
            t,
            "moved: at once"
        );
        assert_eq!(
            next_poll(t, false, Duration::from_millis(3)),
            t + POLL_ACTIVE
        );
        assert_eq!(
            next_poll(t, false, Duration::from_secs(2)),
            t + POLL_INTERVAL
        );
        // The hub sleeps until the earliest of them, never past POLL_INTERVAL.
        let ms = Duration::from_millis;
        assert_eq!(hub_sleep(t, [t + ms(20), t + ms(1)].into_iter()), ms(1));
        assert_eq!(hub_sleep(t, std::iter::empty()), POLL_INTERVAL);
        assert_eq!(hub_sleep(t + ms(5), [t].into_iter()), Duration::ZERO);
    }

    #[test]
    fn many_quiet_subscriptions_wake_the_hub_once_a_poll_not_once_each() {
        // clock-scope-tui: 1798 monitors on staggered 20 ms clocks are due
        // ~11 µs apart. Sleeping only until the earliest woke the hub ~4000
        // times a second, each wake a walk over every subscription (the
        // hub took a quarter of a core with nothing to read). It sleeps at
        // least POLL_ACTIVE unless a poll is due now; the subscriptions due
        // meanwhile are polled together at the next wake.
        let t = Instant::now();
        let us = Duration::from_micros;
        let staggered = (1..1798u32).map(|i| t + us(11) * i);
        assert_eq!(hub_sleep(t, staggered), POLL_ACTIVE);
        assert_eq!(
            hub_sleep(t, [t + us(11), t].into_iter()),
            Duration::ZERO,
            "a poll due now (one that just moved data) goes at once"
        );
        assert_eq!(
            hub_sleep(t, [t + Duration::from_millis(7)].into_iter()),
            Duration::from_millis(7)
        );
    }
}

/// A failed put, from the wrapper's text (`PVXS error: Error in put for
/// '<pv>': <what>`): pvxs's `Timeout` is the server not answering in time,
/// when the put may still have gone through; anything else is a refusal.
fn put_error(text: &str, timeout: Duration) -> PvaError {
    let text = text.strip_prefix("PVXS error: ").unwrap_or(text);
    if text.ends_with("': Timeout") {
        PvaError::Timeout(timeout)
    } else {
        PvaError::Put(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_and_string_values_decode_by_wire_type() {
        // #30 item 6: pvxs converts an integer or a numeric string to a
        // double when asked, so the decoder asks by the wire type first.
        for t in ["int8_t", "uint8_t", "int16_t", "uint16_t", "int32_t"] {
            assert_eq!(wire_of(t), Wire::Int32, "{t}");
        }
        // wider integers do not fit Long(i32): a double, exact to 2^53
        for t in ["uint32_t", "int64_t", "uint64_t"] {
            assert_eq!(wire_of(t), Wire::Other, "{t}");
        }
        assert_eq!(wire_of("string"), Wire::Text);
        for t in [
            "double",
            "float",
            "bool",
            "int32_t[]",
            "string[]",
            "struct",
            "",
        ] {
            assert_eq!(wire_of(t), Wire::Other, "{t}");
        }
    }

    #[test]
    fn a_put_timeout_is_told_apart_from_a_refusal() {
        let d = Duration::from_secs(5);
        let e = put_error("PVXS error: Error in put for 'X:Y': Timeout", d);
        assert!(matches!(e, PvaError::Timeout(t) if t == d), "{e}");
        let e = put_error("PVXS error: Error in put for 'X:Y': Put not permitted", d);
        assert_eq!(
            e.to_string(),
            "PVA put: Error in put for 'X:Y': Put not permitted"
        );
        // a PV named Timeout that refuses is not a timeout
        let e = put_error("PVXS error: Error in put for 'Timeout': no", d);
        assert!(matches!(e, PvaError::Put(_)), "{e}");
    }
}
