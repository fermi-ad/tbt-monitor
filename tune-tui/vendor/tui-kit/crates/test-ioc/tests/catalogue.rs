//! The test IOC's catalogue and services, read over loopback.
use epics_client::data::{PvData, Scalar, ScalarArray, ScalarType};
use epics_client::pva::{PvaClient, PvaError};
use epics_client::types::PvKey;
use std::time::{Duration, Instant};
use test_ioc::TestIoc;

const T: Duration = Duration::from_secs(3);

fn up() -> (TestIoc, PvaClient) {
    let ioc = TestIoc::start("T:").expect("ioc");
    let c = PvaClient::connect_to(ioc.addr()).expect("client");
    (ioc, c)
}

fn read(c: &mut PvaClient, key: &str) -> PvData {
    c.get_data(&PvKey::new(key), None, T)
        .unwrap_or_else(|e| panic!("{key}: {e}"))
}

fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

#[test]
fn every_name_reads() {
    let (ioc, mut c) = up();
    let names = ioc.names();
    assert!(names.len() > 40, "{}", names.len());
    for n in names.iter().filter(|n| !n.starts_with("T:RPC:")) {
        let t0 = Instant::now();
        c.get_data(&PvKey::new(n.as_str()), None, T)
            .unwrap_or_else(|e| panic!("{n}: {e}"));
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "{n}: {:?}",
            t0.elapsed()
        );
    }
}

#[test]
fn scalar_types_are_exact() {
    let (_ioc, mut c) = up();
    for (name, ty) in [
        ("T:I64/value", ScalarType::I64),
        ("T:U16/value", ScalarType::U16),
        ("T:F32/value", ScalarType::F32),
        ("T:BOOL/value", ScalarType::Bool),
        ("T:STR/value", ScalarType::Str),
    ] {
        match read(&mut c, name) {
            PvData::Scalar(t, _) => assert_eq!(t, ty, "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
    match read(&mut c, "T:A:I16/value") {
        PvData::Array(ScalarType::I16, a) => assert_eq!(a.len(), 8),
        other => panic!("{other:?}"),
    }
}

#[test]
fn edges_hold_their_values() {
    let (_ioc, mut c) = up();
    assert_eq!(
        read(&mut c, "T:EDGE:U64MAX/value"),
        sc(ScalarType::U64, Scalar::UInt(u64::MAX))
    );
    assert_eq!(
        read(&mut c, "T:EDGE:I64MIN/value"),
        sc(ScalarType::I64, Scalar::Int(i64::MIN))
    );
    assert_eq!(
        read(&mut c, "T:EDGE:STR:UNICODE/value"),
        sc(
            ScalarType::Str,
            Scalar::Text("π ≈ 3.14159 · Δτ → ∞ · µm".into())
        )
    );
    assert_eq!(
        read(&mut c, "T:EDGE:EMPTY/value"),
        PvData::Array(ScalarType::F64, ScalarArray::Float(vec![]))
    );
    match read(&mut c, "T:EDGE:NAN/value") {
        PvData::Scalar(_, Scalar::Float(x)) => assert!(x.is_nan()),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        read(&mut c, "T:EDGE:STR:LONG/value")
            .summary()
            .chars()
            .count(),
        300
    );
    match read(&mut c, "T:BIG:F64/value") {
        PvData::Array(_, a) => assert_eq!(a.len(), 1_000_000),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_ramp_moves() {
    let (_ioc, mut c) = up();
    let a = read(&mut c, "T:RAMP/value");
    std::thread::sleep(Duration::from_millis(300));
    let b = read(&mut c, "T:RAMP/value");
    assert_ne!(a, b);
}

#[test]
fn shapes_are_served() {
    let (_ioc, mut c) = up();
    assert_eq!(read(&mut c, "T:UNION:NONE/value").summary(), "(none)");
    assert_eq!(
        read(&mut c, "T:UNION/value"),
        PvData::Union {
            id: String::new(),
            selected: Some((
                "x".into(),
                Box::new(sc(ScalarType::F64, Scalar::Float(1.5)))
            ))
        }
    );
    assert_eq!(read(&mut c, "T:ANY/value").as_f64(), Some(7.0));
    match read(&mut c, "T:STRUCTS/value") {
        PvData::StructArray { items, .. } => assert_eq!(items.len(), 3),
        other => panic!("{other:?}"),
    }
    match read(&mut c, "T:TABLE/value") {
        PvData::Struct { fields, .. } => {
            let names: Vec<_> = fields.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, vec!["name", "count", "value"]);
            assert_eq!(fields[0].1.summary().split(", ").count(), 4);
        }
        other => panic!("{other:?}"),
    }
    let d = read(&mut c, "T:ENUM/value");
    assert_eq!(
        d.at("choices").map(|c| c.summary()),
        Some("[3] Off, On, Fault".into())
    );
}

fn arg(n: &str, v: PvData) -> (String, PvData) {
    (n.to_string(), v)
}

#[test]
fn services_answer() {
    let (_ioc, mut c) = up();
    let i = |x| sc(ScalarType::I64, Scalar::Int(x));
    let sum = c
        .rpc("T:RPC:add", &[arg("a", i(2)), arg("b", i(3))], T)
        .unwrap();
    assert_eq!(sum.at("value"), Some(&i(5)));
    let sum = c
        .rpc(
            "T:RPC:add",
            &[
                arg("a", i(2)),
                arg("b", sc(ScalarType::F64, Scalar::Float(0.5))),
            ],
            T,
        )
        .unwrap();
    assert_eq!(
        sum.at("value"),
        Some(&sc(ScalarType::F64, Scalar::Float(2.5)))
    );
    let table = c.rpc("T:RPC:table", &[arg("rows", i(3))], T).unwrap();
    match table.at("value") {
        Some(PvData::Struct { fields, .. }) => {
            for (_, col) in fields {
                assert_eq!(col.summary().split(", ").count(), 3, "{col:?}");
            }
        }
        other => panic!("{other:?}"),
    }
    let echo = c.rpc("T:RPC:echo", &[arg("x", i(9))], T).unwrap();
    assert_eq!(echo.at("query.x"), Some(&i(9)));
    match c.rpc("T:RPC:fail", &[], T) {
        Err(PvaError::Rpc(m)) => assert!(m.contains("asked to fail"), "{m}"),
        other => panic!("{other:?}"),
    }
    let e = c
        .rpc(
            "T:RPC:slow",
            &[arg("delay", i(2))],
            Duration::from_millis(300),
        )
        .unwrap_err();
    assert!(matches!(e, PvaError::Timeout(_)), "{e}");
}

#[test]
fn a_put_reads_back() {
    let (_ioc, mut c) = up();
    c.put_fields(
        &PvKey::new("T:STRUCT"),
        &[("c.d".into(), sc(ScalarType::Str, Scalar::Text("hi".into())))],
        None,
        T,
    )
    .unwrap();
    assert_eq!(
        read(&mut c, "T:STRUCT/c.d"),
        sc(ScalarType::Str, Scalar::Text("hi".into()))
    );
}

#[test]
fn servers_and_channels_from_the_test_ioc() {
    use epics_client::gateway;
    let (ioc, mut c) = up();
    let dir = "T:GW:channels";
    assert!(ioc.names().iter().any(|n| n == dir));
    let ups = gateway::servers(&mut c, dir).unwrap();
    assert_eq!(ups.len(), 2);
    assert_eq!(ups[0].host.as_deref(), Some("fake-a.test"));
    let names = gateway::channels(&mut c, dir, ups[0].addr).unwrap();
    assert!(names.contains(&"T:F64".to_string()), "{names:?}");
    assert!(
        gateway::channels(&mut c, dir, "10.9.9.9:5075".parse().unwrap())
            .unwrap()
            .is_empty()
    );
    // the hosts view over the same directory
    let mut cache = gateway::ChannelCache::default();
    let hosts = gateway::relayed_servers(
        dir,
        None,
        std::time::SystemTime::now(),
        &gateway::native(Some(ioc.addr())),
        &mut cache,
    );
    assert_eq!(hosts.len(), 2);
    assert!(!hosts[1].pv_names.is_empty());
}

#[test]
fn slow_refuses_a_delay_that_is_not_a_number() {
    let (_ioc, mut c) = up();
    let nan = PvData::Scalar(ScalarType::F64, Scalar::Float(f64::NAN));
    match c.rpc(
        "T:RPC:slow",
        &[("delay".into(), nan)],
        Duration::from_secs(3),
    ) {
        Err(PvaError::Rpc(m)) => assert!(m.contains("delay"), "{m}"),
        other => panic!("{other:?}"),
    }
}
