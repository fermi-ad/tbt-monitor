//! The registry's full-EPICS calls against the shipped test IOC.
use epics_client::data::{PvData, Scalar, ScalarType, TypeKind};
use pv_registry::{PvKey, PvStatus, Registry};
use std::time::{Duration, Instant};
use test_ioc::TestIoc;

const T: Duration = Duration::from_secs(5);

fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

#[test]
fn info_answers_on_its_channel() {
    let ioc = TestIoc::start("R:").unwrap();
    let h = Registry::spawn_for(ioc.addr());
    let t = h
        .info(PvKey::new("R:I64"))
        .recv_timeout(T)
        .unwrap()
        .unwrap();
    assert_eq!(
        t.at("value").unwrap().kind,
        TypeKind::Scalar(ScalarType::I64)
    );
}

#[test]
fn put_fields_reads_back() {
    let ioc = TestIoc::start("R:").unwrap();
    let h = Registry::spawn_for(ioc.addr());
    let sub = h.subscribe_full(PvKey::new("R:U64"));
    h.put_fields(
        PvKey::new("R:U64"),
        vec![("value".into(), sc(ScalarType::U64, Scalar::UInt(u64::MAX)))],
        None,
    )
    .recv_timeout(T)
    .unwrap()
    .unwrap();
    let end = Instant::now() + T;
    loop {
        assert!(Instant::now() < end, "no update with the put value");
        if let Ok(u) = sub.recv_timeout(Duration::from_millis(100)) {
            if u.data.as_ref().and_then(|d| d.at("value"))
                == Some(&sc(ScalarType::U64, Scalar::UInt(u64::MAX)))
            {
                break;
            }
        }
    }
}

#[test]
fn rpc_add_answers() {
    let ioc = TestIoc::start("R:").unwrap();
    let h = Registry::spawn_for(ioc.addr());
    let i = |x| sc(ScalarType::I64, Scalar::Int(x));
    let r = h
        .rpc(
            "R:RPC:add".into(),
            vec![("a".into(), i(40)), ("b".into(), i(2))],
            T,
        )
        .recv_timeout(T)
        .unwrap()
        .unwrap();
    assert_eq!(r.at("value"), Some(&i(42)));
}

#[test]
fn a_slow_rpc_does_not_stall_monitors() {
    let ioc = TestIoc::start("R:").unwrap();
    let h = Registry::spawn_for(ioc.addr());
    let sub = h.subscribe(PvKey::new("R:RAMP"));
    // connected first
    let end = Instant::now() + T;
    while sub
        .recv_timeout(Duration::from_millis(100))
        .map(|u| u.status != PvStatus::Connected)
        .unwrap_or(true)
    {
        assert!(Instant::now() < end, "never connected");
    }
    let slow = h.rpc(
        "R:RPC:slow".into(),
        vec![("delay".into(), sc(ScalarType::I64, Scalar::Int(2)))],
        T,
    );
    let t0 = Instant::now();
    let mut n = 0;
    while t0.elapsed() < Duration::from_secs(1) {
        if sub.recv_timeout(Duration::from_millis(50)).is_ok() {
            n += 1;
        }
    }
    assert!(n >= 5, "only {n} updates while the RPC ran");
    assert!(slow.recv_timeout(T).unwrap().is_ok());
}

#[test]
fn full_and_plain_subscriptions_are_separate() {
    let ioc = TestIoc::start("R:").unwrap();
    let h = Registry::spawn_for(ioc.addr());
    let plain = h.subscribe(PvKey::new("R:F64"));
    let full = h.subscribe_full(PvKey::new("R:F64"));
    let first = |s: &pv_registry::Subscription| loop {
        let u = s.recv_timeout(T).expect("an update");
        if u.status == PvStatus::Connected {
            break u;
        }
    };
    assert!(first(&plain).data.is_none());
    assert!(first(&full).data.is_some());
}
