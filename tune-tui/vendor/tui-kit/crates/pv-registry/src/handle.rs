use crate::inbox::{run, Command};
use crossbeam_channel::{bounded, Receiver, Sender};
use epics_client::data::{PvData, PvType};
use epics_client::discovery::DiscoveryEvent;
use epics_client::pva::{OrbitArrays, PvaClient, PvaError, QueryReply, RpcArg};
use epics_client::types::*;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

static NEXT_SUB_ID: AtomicU64 = AtomicU64::new(1);

pub struct Handle {
    inner: Arc<HandleInner>,
}

struct HandleInner {
    tx: Sender<Command>,
    _join: JoinHandle<()>,
}

/// A live subscription to a PV. Dropping this sends `Command::Unsubscribe` to
/// the registry, which removes the matching fanout entry and (when no
/// subscribers remain) drops the upstream `Entry` so the per-PV PVA monitor
/// thread can exit. `Subscription` derefs to its inner `Receiver<PvUpdate>` so
/// existing call sites that use `try_recv` / `recv_timeout` keep working
/// unchanged.
pub struct Subscription {
    rx: Receiver<PvUpdate>,
    key: PvKey,
    sub_id: u64,
    tx: Sender<Command>,
    dropped: Arc<AtomicU64>,
    /// A full subscription (`Handle::subscribe_full`).
    full: bool,
}

impl Subscription {
    pub fn key(&self) -> &PvKey {
        &self.key
    }

    /// Updates lost because this subscription's queue was full (the reader
    /// fell behind). The subscription itself carries on.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl std::ops::Deref for Subscription {
    type Target = Receiver<PvUpdate>;
    fn deref(&self) -> &Receiver<PvUpdate> {
        &self.rx
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let (key, sub_id) = (self.key.clone(), self.sub_id);
        let _ = self.tx.try_send(if self.full {
            Command::UnsubscribeFull { key, sub_id }
        } else {
            Command::Unsubscribe { key, sub_id }
        });
    }
}

impl Handle {
    pub fn subscribe(&self, key: PvKey) -> Subscription {
        let sub_id = NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = bounded::<PvUpdate>(256);
        let dropped = Arc::new(AtomicU64::new(0));
        let _ = self.inner.tx.send(Command::Subscribe {
            key: key.clone(),
            sub_id,
            reply_tx: tx,
            dropped: dropped.clone(),
        });
        Subscription {
            rx,
            key,
            sub_id,
            tx: self.inner.tx.clone(),
            dropped,
            full: false,
        }
    }

    /// As [`Handle::subscribe`], on a monitor of its own whose updates also
    /// carry the whole value in `PvUpdate::data`.
    pub fn subscribe_full(&self, key: PvKey) -> Subscription {
        let sub_id = NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = bounded::<PvUpdate>(256);
        let dropped = Arc::new(AtomicU64::new(0));
        let _ = self.inner.tx.send(Command::SubscribeFull {
            key: key.clone(),
            sub_id,
            reply_tx: tx,
            dropped: dropped.clone(),
        });
        Subscription {
            rx,
            key,
            sub_id,
            tx: self.inner.tx.clone(),
            dropped,
            full: true,
        }
    }

    /// A PV's type (or a field path's), answered once on the receiver.
    pub fn info(&self, key: PvKey) -> Receiver<Result<PvType, PvaError>> {
        let (tx, rx) = bounded(1);
        let _ = self.inner.tx.send(Command::Info { key, reply_tx: tx });
        rx
    }

    /// [`Handle::info`] that never waits: `None` when the queue is full.
    pub fn try_info(&self, key: PvKey) -> Option<Receiver<Result<PvType, PvaError>>> {
        let (tx, rx) = bounded(1);
        self.inner
            .tx
            .try_send(Command::Info { key, reply_tx: tx })
            .ok()?;
        Some(rx)
    }

    /// Write the given fields (paths under the key's field path) off the
    /// actor, after any earlier put to the same key; the answer arrives
    /// once. A server that did not
    /// answer in time is `PutError::Timeout`, not a refusal.
    pub fn put_fields(
        &self,
        key: PvKey,
        fields: Vec<(String, PvData)>,
        request: Option<String>,
    ) -> Receiver<Result<(), PutError>> {
        let (tx, rx) = bounded(1);
        let _ = self.inner.tx.send(Command::PutFields {
            key,
            fields,
            request,
            ack_tx: tx,
        });
        rx
    }

    /// [`Handle::put_fields`] that never waits: `None` when the queue is full.
    pub fn try_put_fields(
        &self,
        key: PvKey,
        fields: Vec<(String, PvData)>,
        request: Option<String>,
    ) -> Option<Receiver<Result<(), PutError>>> {
        let (tx, rx) = bounded(1);
        self.inner
            .tx
            .try_send(Command::PutFields {
                key,
                fields,
                request,
                ack_tx: tx,
            })
            .ok()?;
        Some(rx)
    }

    /// Call an RPC service with named one-value arguments, on a thread of
    /// its own; the reply arrives once.
    pub fn rpc(
        &self,
        channel: String,
        args: Vec<(String, PvData)>,
        timeout: Duration,
    ) -> Receiver<Result<PvData, PvaError>> {
        let (tx, rx) = bounded(1);
        let _ = self.inner.tx.send(Command::Rpc {
            channel,
            args,
            timeout,
            reply_tx: tx,
        });
        rx
    }

    /// [`Handle::rpc`] that never waits: `None` when the queue is full.
    pub fn try_rpc(
        &self,
        channel: String,
        args: Vec<(String, PvData)>,
        timeout: Duration,
    ) -> Option<Receiver<Result<PvData, PvaError>>> {
        let (tx, rx) = bounded(1);
        self.inner
            .tx
            .try_send(Command::Rpc {
                channel,
                args,
                timeout,
                reply_tx: tx,
            })
            .ok()?;
        Some(rx)
    }

    pub fn put(&self, key: PvKey, value: PvValue) -> Receiver<Result<(), PutError>> {
        let (tx, rx) = bounded::<Result<(), PutError>>(1);
        let _ = self.inner.tx.send(Command::Put {
            key,
            value,
            ack_tx: tx,
        });
        rx
    }

    /// [`Handle::put`] that never waits: `None`, and nothing queued, when
    /// the registry's command queue is full (its thread busy in slow puts),
    /// so a caller on the UI thread is never blocked.
    pub fn try_put(&self, key: PvKey, value: PvValue) -> Option<Receiver<Result<(), PutError>>> {
        let (tx, rx) = bounded::<Result<(), PutError>>(1);
        self.inner
            .tx
            .try_send(Command::Put {
                key,
                value,
                ack_tx: tx,
            })
            .ok()?;
        Some(rx)
    }

    /// Fire a one-shot orbit RPC on a worker thread (its own PVA context, so it
    /// never blocks the registry actor). The result arrives once on the returned
    /// channel. Stateless per request — multiple callers don't interfere.
    pub fn rpc_orbit(
        &self,
        endpoint: String,
        args: Vec<RpcArg>,
    ) -> Receiver<Result<OrbitArrays, String>> {
        let (tx, rx) = bounded::<Result<OrbitArrays, String>>(1);
        let _ = std::thread::Builder::new()
            .name("pva-rpc".into())
            .spawn(move || {
                let res = PvaClient::new()
                    .map_err(|e| e.to_string())
                    .and_then(|mut c| {
                        c.rpc_orbit(&endpoint, &args, Duration::from_secs(15))
                            .map_err(|e| e.to_string())
                    });
                let _ = tx.send(res);
            });
        rx
    }

    /// Fire a one-shot generic query RPC (`SLICE`/`DECIMATE`/`ON_EVENT`/…) on a
    /// worker thread. The result arrives once on the returned channel. Stateless
    /// per request.
    pub fn rpc_query(
        &self,
        endpoint: String,
        args: Vec<RpcArg>,
    ) -> Receiver<Result<QueryReply, String>> {
        let (tx, rx) = bounded::<Result<QueryReply, String>>(1);
        let _ = std::thread::Builder::new()
            .name("pva-rpc-query".into())
            .spawn(move || {
                let res = PvaClient::new()
                    .map_err(|e| e.to_string())
                    .and_then(|mut c| {
                        c.rpc_query(&endpoint, &args, Duration::from_secs(15))
                            .map_err(|e| e.to_string())
                    });
                let _ = tx.send(res);
            });
        rx
    }

    pub fn discover(&self) -> Receiver<DiscoveryEvent> {
        let (tx, rx) = bounded::<DiscoveryEvent>(1024);
        let _ = self.inner.tx.send(Command::Discover { reply_tx: tx });
        rx
    }

    /// Synchronously ask the registry for the set of currently-monitored PV
    /// keys. Used by tests + diagnostics. Times out after 1s so a wedged
    /// registry thread can't hang the caller.
    pub fn active_keys(&self) -> Vec<PvKey> {
        let (tx, rx) = bounded::<Vec<PvKey>>(1);
        let _ = self.inner.tx.send(Command::ActiveKeys { reply_tx: tx });
        rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default()
    }

    pub fn clone_for_pane(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

pub struct Registry;

impl Registry {
    pub fn spawn() -> Handle {
        let (tx, rx) = bounded::<Command>(1024);
        let join = std::thread::Builder::new()
            .name("pv-registry".into())
            .spawn(move || run(rx))
            .expect("spawn registry thread");
        Handle {
            inner: Arc::new(HandleInner { tx, _join: join }),
        }
    }

    /// A registry whose every client finds PVs through one server or
    /// gateway at `addr` (the test IOC, say), not the EPICS environment.
    pub fn spawn_for(addr: SocketAddr) -> Handle {
        let (tx, rx) = bounded::<Command>(1024);
        let join = std::thread::Builder::new()
            .name("pv-registry".into())
            .spawn(move || crate::inbox::run_for(rx, addr))
            .expect("spawn registry thread");
        Handle {
            inner: Arc::new(HandleInner { tx, _join: join }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handle over a queue of `cap` commands that nothing takes: the
    /// registry thread is stuck (in a slow put, say).
    fn stuck(cap: usize) -> (Handle, Receiver<Command>) {
        let (tx, rx) = bounded::<Command>(cap);
        let join = std::thread::spawn(|| {});
        let h = Handle {
            inner: Arc::new(HandleInner { tx, _join: join }),
        };
        (h, rx)
    }

    #[test]
    fn try_put_never_waits_for_a_full_queue() {
        let (h, rx) = stuck(1);
        let first = h.try_put(PvKey::new("SPARK:X"), PvValue::Double(1.0));
        assert!(first.is_some(), "room for one");
        let t0 = std::time::Instant::now();
        let second = h.try_put(PvKey::new("SPARK:X"), PvValue::Double(2.0));
        assert!(second.is_none(), "queue full: nothing queued");
        assert!(t0.elapsed() < Duration::from_millis(100));
        // only the first put is in the queue
        match rx.try_recv() {
            Ok(Command::Put { key, value, .. }) => {
                assert_eq!(key, PvKey::new("SPARK:X"));
                assert_eq!(value, PvValue::Double(1.0));
            }
            _ => panic!("expected the first put"),
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn try_rpc_is_none_when_the_queue_is_full() {
        let (h, _rx) = stuck(1);
        assert!(h.try_info(PvKey::new("SPARK:X")).is_some(), "room for one");
        let t0 = std::time::Instant::now();
        assert!(h
            .try_rpc("SPARK:RPC".into(), vec![], Duration::from_secs(1))
            .is_none());
        assert!(h
            .try_put_fields(PvKey::new("SPARK:X"), vec![], None)
            .is_none());
        assert!(t0.elapsed() < Duration::from_millis(100));
    }
}
