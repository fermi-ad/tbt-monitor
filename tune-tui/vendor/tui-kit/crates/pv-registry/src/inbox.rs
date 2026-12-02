use crossbeam_channel::{select, tick, Receiver, Sender, TryRecvError};
use epics_client::data::{PvData, PvType};
use epics_client::discovery::{discover_pva, DiscoveryEvent};
use epics_client::pva::{PvaClient, PvaError};
use epics_client::types::*;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::warn;

/// Where the actor's monitors and puts go. The real one is PVA
/// ([`Pva`]); the trait is the seam that lets a test stand in a server
/// that never answers a put, without a network connection.
pub(crate) trait Backend: Send + Sync + 'static {
    /// Start a monitor: its updates, and the sender whose drop stops it.
    fn subscribe(&self, key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String>;
    /// One put, blocking until the server answers or the timeout passes.
    fn put(&self, key: &PvKey, value: PvValue) -> Result<(), PutError>;
    /// A monitor whose updates carry the whole value (`PvUpdate::data`).
    fn subscribe_full(&self, _key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String> {
        Err("full subscriptions are not served here".into())
    }
    /// A PV's type, blocking.
    fn info(&self, _key: &PvKey) -> Result<PvType, PvaError> {
        Err(PvaError::Get("info is not served here".into()))
    }
    /// One put of any fields, blocking like [`Backend::put`].
    fn put_fields(
        &self,
        _key: &PvKey,
        _fields: Vec<(String, PvData)>,
        _request: Option<String>,
    ) -> Result<(), PutError> {
        Err(PutError::LibraryError(
            "field puts are not served here".into(),
        ))
    }
    /// One RPC call, blocking up to `timeout`.
    fn rpc(
        &self,
        _channel: &str,
        _args: Vec<(String, PvData)>,
        _timeout: Duration,
    ) -> Result<PvData, PvaError> {
        Err(PvaError::Rpc("RPC is not served here".into()))
    }
}

/// The PVA backend: a client per monitor and per one-shot call, through
/// the EPICS environment or one server (`Registry::spawn_for`).
pub(crate) struct Pva {
    pub(crate) server: Option<SocketAddr>,
}

impl Pva {
    fn client(&self) -> Result<PvaClient, PvaError> {
        match self.server {
            Some(a) => PvaClient::connect_to(a),
            None => PvaClient::new(),
        }
    }
}

impl Backend for Pva {
    fn subscribe(&self, key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String> {
        let mut client = self
            .client()
            .map_err(|e| format!("PvaClient::new failed: {e}"))?;
        client
            .subscribe(key)
            .map_err(|e| format!("PvaClient::subscribe failed: {e}"))
    }

    fn put(&self, key: &PvKey, value: PvValue) -> Result<(), PutError> {
        match self.client() {
            Ok(mut c) => c.put_blocking(key, value, PUT_TIMEOUT).map_err(put_failed),
            Err(e) => Err(PutError::LibraryError(e.to_string())),
        }
    }

    fn subscribe_full(&self, key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String> {
        let mut client = self
            .client()
            .map_err(|e| format!("PvaClient::new failed: {e}"))?;
        client
            .subscribe_full(key, None)
            .map_err(|e| format!("PvaClient::subscribe_full failed: {e}"))
    }

    fn info(&self, key: &PvKey) -> Result<PvType, PvaError> {
        self.client()?.info(key, INFO_TIMEOUT)
    }

    fn put_fields(
        &self,
        key: &PvKey,
        fields: Vec<(String, PvData)>,
        request: Option<String>,
    ) -> Result<(), PutError> {
        match self.client() {
            Ok(mut c) => c
                .put_fields(key, &fields, request.as_deref(), PUT_TIMEOUT)
                .map_err(put_failed),
            Err(e) => Err(PutError::LibraryError(e.to_string())),
        }
    }

    fn rpc(
        &self,
        channel: &str,
        args: Vec<(String, PvData)>,
        timeout: Duration,
    ) -> Result<PvData, PvaError> {
        self.client()?.rpc(channel, &args, timeout)
    }
}

const INFO_TIMEOUT: Duration = Duration::from_secs(5);

/// A put's failure for the caller: a server that did not answer in time is
/// kept apart from a refusal, since that put may still have gone through.
fn put_failed(e: PvaError) -> PutError {
    match e {
        PvaError::Timeout(d) => PutError::Timeout(d),
        e => PutError::LibraryError(e.to_string()),
    }
}

/// About the most a subscriber's queue holds of array updates (#48): an
/// update is dropped and counted once the queue, at this update's size,
/// would pass it. One PV's updates are about one size.
pub const QUEUE_BYTES: usize = 16 << 20;

/// The bytes a whole value holds, about.
fn data_bytes(d: &PvData) -> usize {
    use epics_client::data::ScalarArray;
    match d {
        PvData::Array(_, a) => match a {
            ScalarArray::Text(v) => v.iter().map(|s| s.len() + 24).sum(),
            ScalarArray::Bool(v) => v.len(),
            other => other.len() * 8,
        },
        PvData::Scalar(..) | PvData::Null => 16,
        PvData::Struct { fields, .. } => fields.iter().map(|(n, v)| n.len() + data_bytes(v)).sum(),
        PvData::Union { selected, .. } => selected.as_ref().map_or(0, |(_, v)| data_bytes(v)),
        PvData::Any(v) => v.as_ref().map_or(0, |v| data_bytes(v)),
        PvData::StructArray { items, .. } | PvData::UnionArray(items) | PvData::AnyArray(items) => {
            items.iter().map(data_bytes).sum()
        }
    }
}

/// The bytes an update's value holds, about.
fn bytes_of(u: &PvUpdate) -> usize {
    128 + u.data.as_ref().map_or(0, data_bytes)
        + match &u.value {
            Some(PvValue::DoubleArray(v)) => v.len() * 8,
            Some(PvValue::LongArray(v)) => v.len() * 4,
            Some(PvValue::StringArray(v)) => v.iter().map(|s| s.len() + 24).sum(),
            Some(PvValue::String(s)) => s.len(),
            _ => 0,
        }
}

pub enum Command {
    Subscribe {
        key: PvKey,
        sub_id: u64,
        reply_tx: Sender<PvUpdate>,
        /// Updates thrown away because the subscriber's queue was full.
        dropped: Arc<AtomicU64>,
    },
    Unsubscribe {
        key: PvKey,
        sub_id: u64,
    },
    Put {
        key: PvKey,
        value: PvValue,
        ack_tx: Sender<Result<(), PutError>>,
    },
    Discover {
        reply_tx: Sender<DiscoveryEvent>,
    },
    /// As `Subscribe`, on a separate monitor whose updates carry the whole
    /// value (`PvUpdate::data`).
    SubscribeFull {
        key: PvKey,
        sub_id: u64,
        reply_tx: Sender<PvUpdate>,
        dropped: Arc<AtomicU64>,
    },
    UnsubscribeFull {
        key: PvKey,
        sub_id: u64,
    },
    /// A PV's type, answered once on its own thread.
    Info {
        key: PvKey,
        reply_tx: Sender<Result<PvType, PvaError>>,
    },
    /// A put of any fields, on its PV's put lane as `Put`.
    PutFields {
        key: PvKey,
        fields: Vec<(String, PvData)>,
        request: Option<String>,
        ack_tx: Sender<Result<(), PutError>>,
    },
    /// An RPC call, on its own thread.
    Rpc {
        channel: String,
        args: Vec<(String, PvData)>,
        timeout: Duration,
        reply_tx: Sender<Result<PvData, PvaError>>,
    },
    /// Test/diagnostic: send back the list of keys with at least one live subscriber.
    ActiveKeys {
        reply_tx: Sender<Vec<PvKey>>,
    },
}

/// A subscriber: its id, queue and count of updates it missed.
type Fan = (u64, Sender<PvUpdate>, Arc<AtomicU64>);

struct Entry {
    fanout: Vec<Fan>,
    last_update: Option<PvUpdate>,
    upstream: Receiver<PvUpdate>,
    /// Held only to signal shutdown to the per-PV worker thread when this
    /// Entry is dropped. The worker sees its peer disconnect on its next
    /// shutdown poll and exits within ~250 ms — even for an idle PV.
    _shutdown: Sender<()>,
}

const PUT_TIMEOUT: Duration = Duration::from_secs(5);

/// Run the registry actor. Returns when the command channel closes.
pub fn run(rx: Receiver<Command>) {
    run_with(rx, Arc::new(Pva { server: None }))
}

/// [`run`] with every client through one server at `addr`.
pub fn run_for(rx: Receiver<Command>, addr: SocketAddr) {
    run_with(rx, Arc::new(Pva { server: Some(addr) }))
}

/// [`run`] over any [`Backend`].
pub(crate) fn run_with(rx: Receiver<Command>, backend: Arc<dyn Backend>) {
    let mut entries: HashMap<(PvKey, bool), Entry> = HashMap::new();
    let mut lanes: HashMap<PvKey, Lane> = HashMap::new();
    let pump = tick(Duration::from_millis(50));

    loop {
        select! {
            recv(rx) -> msg => match msg {
                Ok(cmd) => {
                    // Pump first so a newly-arriving Subscribe sees the freshest
                    // last_update available before we register its fanout sender.
                    pump_entries(&mut entries);
                    handle_command(&mut entries, &mut lanes, &backend, cmd);
                }
                Err(_) => break,
            },
            recv(pump) -> _ => {
                pump_entries(&mut entries);
                drop_idle(&mut lanes);
            }
        }
    }
}

fn handle_command(
    entries: &mut HashMap<(PvKey, bool), Entry>,
    lanes: &mut HashMap<PvKey, Lane>,
    backend: &Arc<dyn Backend>,
    cmd: Command,
) {
    match cmd {
        Command::Subscribe {
            key,
            sub_id,
            reply_tx,
            dropped,
        } => subscribe(entries, backend, key, false, sub_id, reply_tx, dropped),
        Command::SubscribeFull {
            key,
            sub_id,
            reply_tx,
            dropped,
        } => subscribe(entries, backend, key, true, sub_id, reply_tx, dropped),
        Command::Unsubscribe { key, sub_id } => unsubscribe(entries, (key, false), sub_id),
        Command::UnsubscribeFull { key, sub_id } => unsubscribe(entries, (key, true), sub_id),
        Command::Info { key, reply_tx } => {
            let backend = Arc::clone(backend);
            one_shot("pva-info", move || {
                let _ = reply_tx.send(backend.info(&key));
            });
        }
        Command::PutFields {
            key,
            fields,
            request,
            ack_tx,
        } => {
            let backend = Arc::clone(backend);
            let k = key.clone();
            in_lane(
                lanes,
                key,
                PUT_TIMEOUT,
                Box::new(move |late| {
                    let r = if late {
                        Err(PutError::Timeout(PUT_TIMEOUT))
                    } else {
                        backend.put_fields(&k, fields, request)
                    };
                    let _ = ack_tx.send(r);
                }),
            );
        }
        Command::Rpc {
            channel,
            args,
            timeout,
            reply_tx,
        } => {
            let backend = Arc::clone(backend);
            one_shot("pva-rpc", move || {
                let _ = reply_tx.send(backend.rpc(&channel, args, timeout));
            });
        }
        Command::Put { key, value, ack_tx } => {
            // Off the actor, on the PV's lane: the actor keeps pumping
            // monitors while an IOC takes up to PUT_TIMEOUT to answer, and
            // puts to one PV land in the order they were sent. The answer
            // goes to the caller's receiver as before.
            let backend = Arc::clone(backend);
            let k = key.clone();
            in_lane(
                lanes,
                key,
                PUT_TIMEOUT,
                Box::new(move |late| {
                    let r = if late {
                        Err(PutError::Timeout(PUT_TIMEOUT))
                    } else {
                        backend.put(&k, value)
                    };
                    let _ = ack_tx.send(r);
                }),
            );
        }
        Command::Discover { reply_tx } => {
            std::thread::spawn(move || match discover_pva(Duration::from_secs(3)) {
                Ok(rx) => {
                    for ev in rx {
                        if reply_tx.send(ev).is_err() {
                            break;
                        }
                    }
                }
                Err(e) => warn!("pvxlist discovery failed: {e}"),
            });
        }
        Command::ActiveKeys { reply_tx } => {
            let mut keys: Vec<PvKey> = entries.keys().map(|(k, _)| k.clone()).collect();
            keys.sort_by(|a, b| a.name().cmp(b.name()));
            keys.dedup();
            let _ = reply_tx.try_send(keys);
        }
    }
}

/// Attach a subscriber to the key's monitor (plain or full), starting it
/// when it is the first.
#[allow(clippy::too_many_arguments)]
fn subscribe(
    entries: &mut HashMap<(PvKey, bool), Entry>,
    backend: &Arc<dyn Backend>,
    key: PvKey,
    full: bool,
    sub_id: u64,
    reply_tx: Sender<PvUpdate>,
    dropped: Arc<AtomicU64>,
) {
    if let Some(entry) = entries.get_mut(&(key.clone(), full)) {
        if let Some(last) = entry.last_update.clone() {
            let _ = reply_tx.try_send(last);
        }
        entry.fanout.push((sub_id, reply_tx, dropped));
        return;
    }
    let made = if full {
        backend.subscribe_full(&key)
    } else {
        backend.subscribe(&key)
    };
    match made {
        Ok((upstream, shutdown)) => {
            entries.insert(
                (key, full),
                Entry {
                    fanout: vec![(sub_id, reply_tx, dropped)],
                    last_update: None,
                    upstream,
                    _shutdown: shutdown,
                },
            );
        }
        Err(e) => {
            warn!(pv = %key, "{e}");
            let _ = reply_tx.try_send(synth(&key, PvStatus::NeverConnected));
        }
    }
}

fn unsubscribe(entries: &mut HashMap<(PvKey, bool), Entry>, key: (PvKey, bool), sub_id: u64) {
    if let Some(entry) = entries.get_mut(&key) {
        entry.fanout.retain(|(id, _, _)| *id != sub_id);
        if entry.fanout.is_empty() {
            entries.remove(&key);
        }
    }
}

/// One put on its PV's lane. Called with `true` when it waited in the
/// lane longer than the put timeout: it must then send nothing and answer
/// a timeout.
type Job = Box<dyn FnOnce(bool) + Send>;

/// A job and when it joined the lane.
struct Queued {
    at: std::time::Instant,
    job: Job,
}

/// A PV's puts, one at a time in the order they were asked for, on a
/// worker of their own: two quick writes (a knob's 124 then 125) land as
/// sent, never the later first, and a PV whose IOC is slow to answer
/// holds up no other PV's puts, nor the monitors. A put that waited behind
/// a slow one longer than the put timeout is not sent: it answers a
/// timeout, as it would have unqueued, instead of landing late.
pub(crate) struct Lane {
    tx: Sender<Queued>,
    /// Puts sent and not yet finished; only the actor adds, only the
    /// worker takes away, so at zero nothing waits in the lane.
    pub(crate) queued: Arc<AtomicUsize>,
}

impl Lane {
    fn start(stale_after: Duration) -> Option<Lane> {
        let (tx, rx) = crossbeam_channel::unbounded::<Queued>();
        let queued = Arc::new(AtomicUsize::new(0));
        let q = Arc::clone(&queued);
        let spawned = std::thread::Builder::new()
            .name("pva-put".into())
            .spawn(move || {
                for Queued { at, job } in rx {
                    let late = at.elapsed() > stale_after;
                    // A put that panics drops its answer (the caller sees
                    // the put gone) and the lane goes on.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(late)));
                    q.fetch_sub(1, Ordering::SeqCst);
                }
            });
        match spawned {
            Ok(_) => Some(Lane { tx, queued }),
            Err(e) => {
                warn!("pva-put thread failed to start: {e}");
                None
            }
        }
    }
}

/// Queue `job` on `key`'s lane, starting one if it has none (or its
/// worker is gone). A job that waits there longer than `stale_after` runs
/// as late. If no worker starts, the job is dropped and its caller's
/// receiver reports the put gone.
pub(crate) fn in_lane(
    lanes: &mut HashMap<PvKey, Lane>,
    key: PvKey,
    stale_after: Duration,
    job: Job,
) {
    let mut q = Queued {
        at: std::time::Instant::now(),
        job,
    };
    for _ in 0..2 {
        if !lanes.contains_key(&key) {
            match Lane::start(stale_after) {
                Some(l) => {
                    lanes.insert(key.clone(), l);
                }
                None => return,
            }
        }
        let lane = &lanes[&key];
        lane.queued.fetch_add(1, Ordering::SeqCst);
        match lane.tx.send(q) {
            Ok(()) => return,
            Err(crossbeam_channel::SendError(back)) => {
                // its worker is gone: a new lane takes it
                lane.queued.fetch_sub(1, Ordering::SeqCst);
                lanes.remove(&key);
                q = back;
            }
        }
    }
}

/// End the workers of lanes with nothing in them (their sender dropped,
/// the worker's loop ends).
pub(crate) fn drop_idle(lanes: &mut HashMap<PvKey, Lane>) {
    lanes.retain(|_, l| l.queued.load(Ordering::SeqCst) > 0);
}

/// Run `f` on a thread of its own (a one-shot call that may wait on a slow
/// server), so the actor keeps pumping monitors.
fn one_shot(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        warn!("{name} thread failed to start: {e}");
    }
}

fn pump_entries(entries: &mut HashMap<(PvKey, bool), Entry>) {
    let keys: Vec<(PvKey, bool)> = entries.keys().cloned().collect();
    for k in keys {
        loop {
            let entry = entries.get_mut(&k).unwrap();
            match entry.upstream.try_recv() {
                Ok(upd) => {
                    let size = bytes_of(&upd);
                    // A full queue (the subscriber fell behind, by count or
                    // by bytes) loses this update and counts it; only a
                    // subscriber that went away is removed.
                    entry.fanout.retain(|(_, s, dropped)| {
                        if (s.len() + 1) * size > QUEUE_BYTES {
                            dropped.fetch_add(1, Ordering::Relaxed);
                            return true;
                        }
                        match s.try_send(upd.clone()) {
                            Ok(()) => true,
                            Err(crossbeam_channel::TrySendError::Full(_)) => {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                true
                            }
                            Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
                        }
                    });
                    // Kept for a later subscriber: the update itself, no
                    // copy beyond each subscriber's (#47).
                    entry.last_update = Some(upd);
                }
                Err(TryRecvError::Empty) => break,
                // The per-PV monitor thread is gone (its buffer filled, or
                // the pvxs context or monitor could not be made). Drop the
                // entry and with it every fanout sender, so each subscriber
                // sees its stream end and resubscribes, and no later
                // Subscribe attaches to a monitor that will never speak.
                Err(TryRecvError::Disconnected) => {
                    entries.remove(&k);
                    break;
                }
            }
        }
        let Some(entry) = entries.get(&k) else {
            continue;
        };
        if entry.fanout.is_empty() {
            entries.remove(&k);
        }
    }
}

fn synth(key: &PvKey, status: PvStatus) -> PvUpdate {
    PvUpdate {
        key: key.clone(),
        status,
        ts: None,
        sevr: Severity::Invalid,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::bounded;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    #[test]
    fn big_arrays_fill_a_queue_by_their_bytes_not_their_count() {
        // Issue #48: 256 arrays of 50,000 samples were 100 MB a trace.
        let key = PvKey::new("TEST:WF");
        let (up_tx, up_rx) = bounded::<PvUpdate>(1024);
        let (stop_tx, _stop_rx) = bounded::<()>(1);
        let (sub_tx, sub_rx) = bounded::<PvUpdate>(256);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut entries = HashMap::new();
        entries.insert(
            (key.clone(), false),
            Entry {
                fanout: vec![(1, sub_tx, dropped.clone())],
                last_update: None,
                upstream: up_rx,
                _shutdown: stop_tx,
            },
        );
        let wf = PvUpdate {
            key: key.clone(),
            value: Some(PvValue::DoubleArray(vec![0.0; 50_000])),
            ..Default::default()
        };
        for _ in 0..200 {
            up_tx.send(wf.clone()).unwrap();
        }
        pump_entries(&mut entries);
        let held = sub_rx.len();
        assert!(held * 50_000 * 8 <= QUEUE_BYTES, "{held} arrays held");
        assert!(held >= 8, "still a few: {held}");
        assert_eq!(dropped.load(Ordering::Relaxed), 200 - held as u64);
        // Scalars still get the whole queue.
        while sub_rx.try_recv().is_ok() {}
        for _ in 0..200 {
            up_tx.send(synth(&key, PvStatus::Disconnected)).unwrap();
        }
        pump_entries(&mut entries);
        assert_eq!(sub_rx.len(), 200);
    }

    #[test]
    fn an_update_is_kept_as_the_last_without_another_copy() {
        // Issue #47: each update was copied once to keep and once a
        // subscriber; the one kept is now the update itself.
        let key = PvKey::new("TEST:WF");
        let (up_tx, up_rx) = bounded::<PvUpdate>(4);
        let (stop_tx, _stop_rx) = bounded::<()>(1);
        let (sub_tx, sub_rx) = bounded::<PvUpdate>(4);
        let mut entries = HashMap::new();
        entries.insert(
            (key.clone(), false),
            Entry {
                fanout: vec![(1, sub_tx, Arc::new(AtomicU64::new(0)))],
                last_update: None,
                upstream: up_rx,
                _shutdown: stop_tx,
            },
        );
        let vals = vec![2.0; 1000];
        let at = vals.as_ptr();
        up_tx
            .send(PvUpdate {
                key: key.clone(),
                value: Some(PvValue::DoubleArray(vals)),
                ..Default::default()
            })
            .unwrap();
        pump_entries(&mut entries);
        match &entries[&(key.clone(), false)].last_update {
            Some(PvUpdate {
                value: Some(PvValue::DoubleArray(v)),
                ..
            }) => assert_eq!(v.as_ptr(), at),
            other => panic!("{other:?}"),
        }
        assert_eq!(sub_rx.len(), 1);
    }

    #[test]
    fn a_full_queue_counts_drops_and_keeps_the_subscription() {
        let key = PvKey::new("TEST:PV");
        let (up_tx, up_rx) = bounded::<PvUpdate>(64);
        let (stop_tx, _stop_rx) = bounded::<()>(1);
        let (sub_tx, sub_rx) = bounded::<PvUpdate>(2);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut entries = HashMap::new();
        entries.insert(
            (key.clone(), false),
            Entry {
                fanout: vec![(1, sub_tx, dropped.clone())],
                last_update: None,
                upstream: up_rx,
                _shutdown: stop_tx,
            },
        );
        for _ in 0..10 {
            up_tx.send(synth(&key, PvStatus::Disconnected)).unwrap();
        }
        pump_entries(&mut entries);
        assert_eq!(
            entries[&(key.clone(), false)].fanout.len(),
            1,
            "still subscribed"
        );
        assert_eq!(dropped.load(Ordering::Relaxed), 8);
        // Reading makes room: the next update arrives.
        while sub_rx.try_recv().is_ok() {}
        up_tx.send(synth(&key, PvStatus::Disconnected)).unwrap();
        pump_entries(&mut entries);
        assert!(sub_rx.try_recv().is_ok());
        // A subscriber that went away is removed.
        drop(sub_rx);
        up_tx.send(synth(&key, PvStatus::Disconnected)).unwrap();
        pump_entries(&mut entries);
        assert!(!entries.contains_key(&(key.clone(), false)));
    }
}

#[cfg(test)]
mod put_tests {
    use super::*;
    use crossbeam_channel::bounded;
    use std::sync::Mutex;
    use std::time::Instant;

    /// A server whose monitors the test feeds and whose puts never answer
    /// until `release` is dropped. No network.
    struct Silent {
        upstream: Mutex<Option<Receiver<PvUpdate>>>,
        release: Receiver<()>,
    }

    impl Backend for Silent {
        fn subscribe(&self, _key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String> {
            let rx = self
                .upstream
                .lock()
                .unwrap()
                .take()
                .ok_or("one monitor only")?;
            let (shutdown, _) = bounded::<()>(1);
            Ok((rx, shutdown))
        }

        fn put(&self, _key: &PvKey, _value: PvValue) -> Result<(), PutError> {
            // blocks until the test drops its sender
            let _ = self.release.recv();
            Err(PutError::Timeout(PUT_TIMEOUT))
        }

        fn put_fields(
            &self,
            _key: &PvKey,
            _fields: Vec<(String, PvData)>,
            _request: Option<String>,
        ) -> Result<(), PutError> {
            let _ = self.release.recv();
            Err(PutError::Timeout(PUT_TIMEOUT))
        }
    }

    fn update(key: &PvKey, v: f64) -> PvUpdate {
        PvUpdate {
            key: key.clone(),
            status: PvStatus::Connected,
            value: Some(PvValue::Double(v)),
            ..Default::default()
        }
    }

    #[test]
    fn a_put_that_never_answers_does_not_stop_monitor_updates() {
        let (feed, upstream) = bounded::<PvUpdate>(16);
        let (release_tx, release) = bounded::<()>(0);
        let backend = Arc::new(Silent {
            upstream: Mutex::new(Some(upstream)),
            release,
        });
        let (tx, rx) = bounded::<Command>(16);
        let actor = std::thread::spawn(move || run_with(rx, backend));

        let mon = PvKey::new("SPARK:MON");
        let (sub_tx, sub_rx) = bounded::<PvUpdate>(16);
        tx.send(Command::Subscribe {
            key: mon.clone(),
            sub_id: 1,
            reply_tx: sub_tx,
            dropped: Arc::new(AtomicU64::new(0)),
        })
        .unwrap();
        feed.send(update(&mon, 1.0)).unwrap();
        let first = sub_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.value, Some(PvValue::Double(1.0)));

        let (ack_tx, ack_rx) = bounded(1);
        tx.send(Command::Put {
            key: PvKey::new("SPARK:DEAD"),
            value: PvValue::Double(2.0),
            ack_tx,
        })
        .unwrap();
        // let the actor take the put
        std::thread::sleep(Duration::from_millis(100));

        feed.send(update(&mon, 3.0)).unwrap();
        let t0 = Instant::now();
        let next = sub_rx.recv_timeout(Duration::from_secs(1));
        assert!(
            matches!(&next, Ok(u) if u.value == Some(PvValue::Double(3.0))),
            "monitor update held behind the put: {next:?}"
        );
        assert!(t0.elapsed() < Duration::from_millis(500));
        assert!(ack_rx.try_recv().is_err(), "the put has not answered");

        // the put still answers through its own receiver once the server does
        drop(release_tx);
        let ack = ack_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(ack, Err(PutError::Timeout(_))));

        drop(tx);
        actor.join().unwrap();
    }

    /// A server whose every monitor the test feeds; `subs` counts the
    /// subscriptions made and `feeds` hands out each monitor's sender.
    struct Counting {
        subs: std::sync::atomic::AtomicUsize,
        feeds: Mutex<Vec<Sender<PvUpdate>>>,
    }

    impl Backend for Counting {
        fn subscribe(&self, _key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String> {
            self.subs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (feed, rx) = bounded::<PvUpdate>(16);
            self.feeds.lock().unwrap().push(feed);
            let (shutdown, _) = bounded::<()>(1);
            Ok((rx, shutdown))
        }

        fn put(&self, _key: &PvKey, _value: PvValue) -> Result<(), PutError> {
            Err(PutError::LibraryError("no puts".into()))
        }
    }

    fn counting() -> Arc<Counting> {
        Arc::new(Counting {
            subs: Default::default(),
            feeds: Mutex::new(Vec::new()),
        })
    }

    fn subs(b: &Counting) -> usize {
        b.subs.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn active(tx: &Sender<Command>) -> Vec<PvKey> {
        let (r_tx, r_rx) = bounded(1);
        tx.send(Command::ActiveKeys { reply_tx: r_tx }).unwrap();
        r_rx.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn subscribe(tx: &Sender<Command>, key: &PvKey, id: u64) -> Receiver<PvUpdate> {
        let (s_tx, s_rx) = bounded::<PvUpdate>(16);
        tx.send(Command::Subscribe {
            key: key.clone(),
            sub_id: id,
            reply_tx: s_tx,
            dropped: Arc::new(AtomicU64::new(0)),
        })
        .unwrap();
        s_rx
    }

    /// Wait until `rx` reports its sender gone (after any buffered updates).
    fn ended(rx: &Receiver<PvUpdate>) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(2) {
            if matches!(
                rx.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            ) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn disconnected_monitor_drops_entry_and_resubscribes() {
        let backend = counting();
        let (tx, rx) = bounded::<Command>(16);
        let b = backend.clone();
        let actor = std::thread::spawn(move || run_with(rx, b));

        let key = PvKey::new("SPARK:DEAD");
        let sub = subscribe(&tx, &key, 1);
        let feed = loop {
            if let Some(f) = backend.feeds.lock().unwrap().pop() {
                break f;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        feed.send(update(&key, 1.0)).unwrap();
        let first = sub.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(first.value, Some(PvValue::Double(1.0)));

        // the monitor thread dies: its sender is gone
        drop(feed);
        assert!(ended(&sub), "the subscriber is told the stream ended");
        assert!(active(&tx).is_empty(), "the dead entry is dropped");

        // the hub's closed() path subscribes again: a new monitor
        let again = subscribe(&tx, &key, 2);
        assert!(active(&tx).contains(&key));
        assert_eq!(subs(&backend), 2);
        let feed2 = backend.feeds.lock().unwrap().pop().unwrap();
        feed2.send(update(&key, 2.0)).unwrap();
        let got = again.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.value, Some(PvValue::Double(2.0)));

        drop(tx);
        actor.join().unwrap();
    }

    #[test]
    fn a_new_subscriber_does_not_attach_to_a_dead_entry() {
        let backend = counting();
        let (tx, rx) = bounded::<Command>(16);
        let b = backend.clone();
        let actor = std::thread::spawn(move || run_with(rx, b));

        let key = PvKey::new("SPARK:DEAD");
        let first = subscribe(&tx, &key, 1);
        assert_eq!(active(&tx).len(), 1);
        // the monitor dies while a first subscriber still holds the entry
        backend.feeds.lock().unwrap().clear();
        // a second subscriber arrives before any pump tick
        let second = subscribe(&tx, &key, 2);
        assert_eq!(active(&tx).len(), 1); // the actor has taken the Subscribe
        assert_eq!(subs(&backend), 2, "a fresh monitor, not the dead entry");
        assert!(ended(&first));
        let feed = backend.feeds.lock().unwrap().pop().unwrap();
        feed.send(update(&key, 5.0)).unwrap();
        let got = second.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.value, Some(PvValue::Double(5.0)));

        drop(tx);
        actor.join().unwrap();
    }

    #[test]
    fn a_field_put_timeout_is_not_a_refusal() {
        let (_up_tx, up_rx) = bounded::<PvUpdate>(4);
        let (release_tx, release_rx) = bounded::<()>(0);
        let backend = Arc::new(Silent {
            upstream: Mutex::new(Some(up_rx)),
            release: release_rx,
        });
        let (tx, rx) = bounded::<Command>(16);
        let actor = std::thread::spawn(move || run_with(rx, backend));
        let (ack_tx, ack_rx) = bounded(1);
        tx.send(Command::PutFields {
            key: PvKey::new("SPARK:X"),
            fields: vec![],
            request: None,
            ack_tx,
        })
        .unwrap();
        // held: no answer yet, and the actor is free
        assert!(ack_rx.recv_timeout(Duration::from_millis(200)).is_err());
        drop(release_tx);
        assert!(matches!(
            ack_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Err(PutError::Timeout(_))
        ));
        drop(tx);
        actor.join().unwrap();
    }

    #[test]
    fn a_put_the_server_never_answered_is_a_timeout() {
        let d = Duration::from_secs(5);
        assert!(matches!(put_failed(PvaError::Timeout(d)), PutError::Timeout(t) if t == d));
        let e = put_failed(PvaError::Put("Error in put for 'X': no".into()));
        assert!(
            matches!(&e, PutError::LibraryError(m) if m == "PVA put: Error in put for 'X': no"),
            "{e}"
        );
    }

    /// A server whose puts take as long as the value says (in ms, a
    /// negative value never answers until `release` is dropped) and record
    /// the order they land in. No network.
    struct Slow {
        landed: Mutex<Vec<(String, f64)>>,
        release: Receiver<()>,
    }

    impl Slow {
        fn record(&self, key: &PvKey, v: f64) -> Result<(), PutError> {
            if v < 0.0 {
                let _ = self.release.recv();
            } else {
                std::thread::sleep(Duration::from_millis(v as u64));
            }
            self.landed
                .lock()
                .unwrap()
                .push((key.name().to_string(), v));
            Ok(())
        }
    }

    impl Backend for Slow {
        fn subscribe(&self, _key: &PvKey) -> Result<(Receiver<PvUpdate>, Sender<()>), String> {
            Err("no monitors".into())
        }

        fn put(&self, key: &PvKey, value: PvValue) -> Result<(), PutError> {
            match value {
                PvValue::Double(v) => self.record(key, v),
                _ => Err(PutError::LibraryError("doubles only".into())),
            }
        }

        fn put_fields(
            &self,
            key: &PvKey,
            fields: Vec<(String, PvData)>,
            _request: Option<String>,
        ) -> Result<(), PutError> {
            match fields.first().map(|f| &f.1) {
                Some(PvData::Scalar(_, epics_client::data::Scalar::Float(v))) => {
                    self.record(key, *v)
                }
                _ => Err(PutError::LibraryError("one float only".into())),
            }
        }
    }

    fn slow() -> (Arc<Slow>, Sender<()>) {
        let (release_tx, release) = bounded::<()>(0);
        (
            Arc::new(Slow {
                landed: Mutex::new(Vec::new()),
                release,
            }),
            release_tx,
        )
    }

    fn put(tx: &Sender<Command>, name: &str, v: f64) -> Receiver<Result<(), PutError>> {
        let (ack_tx, ack_rx) = bounded(1);
        tx.send(Command::Put {
            key: PvKey::new(name),
            value: PvValue::Double(v),
            ack_tx,
        })
        .unwrap();
        ack_rx
    }

    fn put_field(tx: &Sender<Command>, name: &str, v: f64) -> Receiver<Result<(), PutError>> {
        let (ack_tx, ack_rx) = bounded(1);
        let f = PvData::Scalar(
            epics_client::data::ScalarType::F64,
            epics_client::data::Scalar::Float(v),
        );
        tx.send(Command::PutFields {
            key: PvKey::new(name),
            fields: vec![("value".into(), f)],
            request: None,
            ack_tx,
        })
        .unwrap();
        ack_rx
    }

    #[test]
    fn puts_to_one_pv_land_in_the_order_they_were_sent() {
        // A knob's two quick clicks: 200 then 6 must not land as 6 then 200.
        let (backend, _release) = slow();
        let (tx, rx) = bounded::<Command>(16);
        let b = backend.clone();
        let actor = std::thread::spawn(move || run_with(rx, b));
        let acks = [
            put(&tx, "KNOB:A", 200.0),
            put(&tx, "KNOB:A", 6.0),
            put_field(&tx, "KNOB:A", 1.0),
        ];
        for a in acks {
            a.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
        }
        let landed: Vec<f64> = backend.landed.lock().unwrap().iter().map(|l| l.1).collect();
        assert_eq!(landed, [200.0, 6.0, 1.0]);
        drop(tx);
        actor.join().unwrap();
    }

    #[test]
    fn a_put_that_never_answers_holds_up_no_other_pv() {
        let (backend, release) = slow();
        let (tx, rx) = bounded::<Command>(16);
        let b = backend.clone();
        let actor = std::thread::spawn(move || run_with(rx, b));
        let dead = put(&tx, "DEAD:A", -1.0);
        let live = put(&tx, "LIVE:B", 0.0);
        live.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        assert!(dead.try_recv().is_err(), "the dead put has not answered");
        // Once that IOC answers, its PV takes puts again, in order.
        let next = put(&tx, "DEAD:A", 0.0);
        drop(release);
        dead.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        next.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let landed = backend.landed.lock().unwrap().clone();
        assert_eq!(
            landed,
            [
                ("LIVE:B".to_string(), 0.0),
                ("DEAD:A".to_string(), -1.0),
                ("DEAD:A".to_string(), 0.0)
            ]
        );
        drop(tx);
        actor.join().unwrap();
    }

    #[test]
    fn a_put_left_waiting_behind_a_slow_one_is_not_sent_late() {
        // A knob burst against an IOC that stops answering: once the
        // first has taken longer than the wait, the ones behind it answer
        // a timeout and send nothing, rather than land seconds later.
        let mut lanes: HashMap<PvKey, Lane> = HashMap::new();
        let wait = Duration::from_millis(100);
        let sent = Arc::new(Mutex::new(Vec::new()));
        let (late_tx, late_rx) = bounded::<bool>(4);
        for (i, sleep) in [(1, 300u64), (2, 0)] {
            let sent = Arc::clone(&sent);
            let late_tx = late_tx.clone();
            in_lane(
                &mut lanes,
                PvKey::new("SLOW:A"),
                wait,
                Box::new(move |late| {
                    if !late {
                        std::thread::sleep(Duration::from_millis(sleep));
                        sent.lock().unwrap().push(i);
                    }
                    let _ = late_tx.send(late);
                }),
            );
        }
        let got: Vec<bool> = (0..2)
            .map(|_| late_rx.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect();
        assert_eq!(got, [false, true]);
        assert_eq!(*sent.lock().unwrap(), [1]);
    }

    #[test]
    fn a_put_that_panics_leaves_its_lane_working() {
        let mut lanes: HashMap<PvKey, Lane> = HashMap::new();
        let (done_tx, done_rx) = bounded::<()>(1);
        let wait = Duration::from_secs(5);
        in_lane(
            &mut lanes,
            PvKey::new("P:A"),
            wait,
            Box::new(|_| panic!("a put panicked")),
        );
        in_lane(
            &mut lanes,
            PvKey::new("P:A"),
            wait,
            Box::new(move |_| {
                let _ = done_tx.send(());
            }),
        );
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let t0 = Instant::now();
        while lanes.values().any(|l| l.queued.load(Ordering::SeqCst) > 0)
            && t0.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop_idle(&mut lanes);
        assert!(lanes.is_empty(), "the panicked put still counted");
    }

    #[test]
    fn an_idle_pvs_put_worker_ends() {
        let mut lanes: HashMap<PvKey, Lane> = HashMap::new();
        let (done_tx, done_rx) = bounded::<()>(1);
        in_lane(
            &mut lanes,
            PvKey::new("IDLE:A"),
            Duration::from_secs(5),
            Box::new(move |_| {
                let _ = done_tx.send(());
            }),
        );
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let t0 = Instant::now();
        while lanes.values().any(|l| l.queued.load(Ordering::SeqCst) > 0)
            && t0.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop_idle(&mut lanes);
        assert!(lanes.is_empty());
    }
}
