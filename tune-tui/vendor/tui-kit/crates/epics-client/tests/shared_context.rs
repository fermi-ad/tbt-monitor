//! Many subscriptions share one PVA context (over loopback, no network).
//!
//! A context and a thread per PV cost hundreds of threads and file
//! descriptors on a screen of ~240 PVs (bpm-hub-tui's MI-8 crashed past
//! them), so subscriptions to one server share a context and its thread.
use crossbeam_channel::{Receiver, Sender};
use epics_client::pva::PvaClient;
use epics_client::types::{PvKey, PvUpdate, PvValue};
use pvxs_sys::NTScalarMetadataBuilder;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const N: usize = 60;

fn server() -> pvxs_sys::Server {
    let s = pvxs_sys::Server::start_isolated_on(0).expect("server");
    for i in 0..N {
        s.handle()
            .create_pv_double(&format!("SC:{i}"), i as f64, NTScalarMetadataBuilder::new())
            .expect("pv");
    }
    s
}

fn addr(s: &pvxs_sys::Server) -> SocketAddr {
    format!("127.0.0.1:{}", s.tcp_port()).parse().unwrap()
}

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .map(|d| d.count())
        .unwrap_or(0)
}

/// The first value of `rx` that satisfies `ok`, waiting up to `wait`.
fn value_within(rx: &Receiver<PvUpdate>, wait: Duration, ok: impl Fn(f64) -> bool) -> Option<f64> {
    let end = Instant::now() + wait;
    while Instant::now() < end {
        if let Ok(u) = rx.recv_timeout(Duration::from_millis(50)) {
            if let Some(PvValue::Double(v)) = u.value {
                if ok(v) {
                    return Some(v);
                }
            }
        }
    }
    None
}

#[test]
fn sixty_subscriptions_do_not_cost_sixty_threads() {
    let s = server();
    let mut c = PvaClient::connect_to(addr(&s)).expect("client");
    let before = threads();
    let subs: Vec<(Receiver<PvUpdate>, Sender<()>)> = (0..N)
        .map(|i| {
            c.subscribe(&PvKey::new(format!("SC:{i}")))
                .expect("subscribe")
        })
        .collect();
    for (i, (rx, _)) in subs.iter().enumerate() {
        let want = i as f64;
        assert_eq!(
            value_within(rx, Duration::from_secs(5), |v| v == want),
            Some(want),
            "SC:{i}"
        );
    }
    let grew = threads().saturating_sub(before);
    assert!(grew < 20, "{N} subscriptions started {grew} threads");
}

#[test]
fn a_subscriber_that_stops_reading_holds_up_no_other() {
    let s = server();
    let h = s.handle();
    let mut c = PvaClient::connect_to(addr(&s)).expect("client");
    let (stalled, _keep_a) = c.subscribe(&PvKey::new("SC:0")).expect("a");
    let (live, _keep_b) = c.subscribe(&PvKey::new("SC:1")).expect("b");
    assert!(value_within(&live, Duration::from_secs(5), |v| v == 1.0).is_some());
    // SC:0's queue fills (nobody reads it) ...
    for k in 0..400 {
        h.post_double("SC:0", 1000.0 + k as f64).expect("post");
        if k % 50 == 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // ... and SC:1 still gets its new value at once.
    h.post_double("SC:1", 42.0).expect("post");
    assert_eq!(
        value_within(&live, Duration::from_secs(1), |v| v == 42.0),
        Some(42.0)
    );
    // The stalled subscriber, once it reads, ends on the latest value.
    let mut last = None;
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && last != Some(1399.0) {
        if let Ok(u) = stalled.recv_timeout(Duration::from_millis(100)) {
            if let Some(PvValue::Double(v)) = u.value {
                last = Some(v);
            }
        }
    }
    assert_eq!(last, Some(1399.0));
}

#[test]
fn dropping_the_keep_alive_ends_only_that_subscription() {
    let s = server();
    let h = s.handle();
    let mut c = PvaClient::connect_to(addr(&s)).expect("client");
    let (gone, keep_gone) = c.subscribe(&PvKey::new("SC:2")).expect("a");
    let (kept, _keep) = c.subscribe(&PvKey::new("SC:3")).expect("b");
    assert!(value_within(&gone, Duration::from_secs(5), |v| v == 2.0).is_some());
    assert!(value_within(&kept, Duration::from_secs(5), |v| v == 3.0).is_some());
    drop(keep_gone);
    // The ended subscription's channel closes; the other keeps updating.
    let end = Instant::now() + Duration::from_secs(2);
    let mut closed = false;
    while Instant::now() < end {
        match gone.recv_timeout(Duration::from_millis(50)) {
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                closed = true;
                break;
            }
            _ => continue,
        }
    }
    assert!(closed, "the dropped subscription's channel stays open");
    h.post_double("SC:3", 7.0).expect("post");
    assert_eq!(
        value_within(&kept, Duration::from_secs(2), |v| v == 7.0),
        Some(7.0)
    );
}
