//! Any value served, read whole and typed, over loopback (no network).
use epics_client::data::{rows_of, PvData, Scalar, ScalarArray, ScalarType};
use epics_client::pva::{PvaClient, PvaError};
use epics_client::types::PvKey;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const T: Duration = Duration::from_secs(3);

fn serve(values: &[(&str, PvData)]) -> (pvxs_sys::Server, PvaClient) {
    let server = pvxs_sys::Server::start_isolated().expect("server");
    for (name, v) in values {
        server.handle().open_rows(name, rows_of(v)).expect("open");
    }
    let addr: SocketAddr = format!("127.0.0.1:{}", server.tcp_port()).parse().unwrap();
    let client = PvaClient::connect_to(addr).expect("client");
    (server, client)
}

fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

fn st(id: &str, fields: Vec<(&str, PvData)>) -> PvData {
    PvData::Struct {
        id: id.into(),
        fields: fields.into_iter().map(|(n, v)| (n.into(), v)).collect(),
    }
}

/// Every kind a PV can hold (a top-level struct, as every PV is).
fn everything() -> PvData {
    st(
        "test:all:1.0",
        vec![
            ("value", sc(ScalarType::I64, Scalar::Int(i64::MIN))),
            ("u", sc(ScalarType::U64, Scalar::UInt(u64::MAX))),
            ("u8", sc(ScalarType::U8, Scalar::UInt(255))),
            ("i16", sc(ScalarType::I16, Scalar::Int(-300))),
            ("f", sc(ScalarType::F32, Scalar::Float(0.5))),
            ("d", sc(ScalarType::F64, Scalar::Float(f64::INFINITY))),
            ("t", sc(ScalarType::Str, Scalar::Text("π µ".into()))),
            ("b", sc(ScalarType::Bool, Scalar::Bool(true))),
            (
                "ab",
                PvData::Array(ScalarType::Bool, ScalarArray::Bool(vec![true, false])),
            ),
            (
                "ai",
                PvData::Array(ScalarType::I32, ScalarArray::Int(vec![1, -2, 3])),
            ),
            (
                "au",
                PvData::Array(ScalarType::U64, ScalarArray::UInt(vec![u64::MAX, 0])),
            ),
            (
                "af",
                PvData::Array(ScalarType::F64, ScalarArray::Float(vec![])),
            ),
            (
                "as",
                PvData::Array(
                    ScalarType::Str,
                    ScalarArray::Text(vec!["a".into(), "".into()]),
                ),
            ),
            (
                "display",
                st(
                    "",
                    vec![
                        ("limitHigh", sc(ScalarType::F64, Scalar::Float(10.0))),
                        ("units", sc(ScalarType::Str, Scalar::Text("mm".into()))),
                    ],
                ),
            ),
            (
                "un",
                PvData::Union {
                    id: "".into(),
                    selected: Some((
                        "x".into(),
                        Box::new(sc(ScalarType::F64, Scalar::Float(1.5))),
                    )),
                },
            ),
            (
                "anyset",
                PvData::Any(Some(Box::new(sc(ScalarType::I32, Scalar::Int(7))))),
            ),
            (
                "pts",
                PvData::StructArray {
                    id: "pt".into(),
                    items: vec![
                        st("pt", vec![("x", sc(ScalarType::F64, Scalar::Float(1.0)))]),
                        st("pt", vec![("x", sc(ScalarType::F64, Scalar::Float(2.0)))]),
                    ],
                },
            ),
        ],
    )
}

#[test]
fn every_kind_reads_back_as_served() {
    let v = everything();
    let (_s, mut c) = serve(&[("T:ALL", v.clone())]);
    let got = c.get_data(&PvKey::new("T:ALL"), None, T).expect("get");
    assert_eq!(got, v);
}

#[test]
fn info_gives_the_type_without_data() {
    let v = everything();
    let (_s, mut c) = serve(&[("T:ALL", v.clone())]);
    let t = c.info(&PvKey::new("T:ALL"), T).expect("info");
    assert_eq!(t, v.type_of());
}

#[test]
fn a_field_path_reads_the_leaf() {
    let (_s, mut c) = serve(&[("T:ALL", everything())]);
    let got = c
        .get_data(&PvKey::new("T:ALL/display.limitHigh"), None, T)
        .expect("get");
    assert_eq!(got, sc(ScalarType::F64, Scalar::Float(10.0)));
    let sub = c
        .get_data(&PvKey::new("T:ALL/display"), None, T)
        .expect("get");
    assert_eq!(
        sub.at("units"),
        Some(&sc(ScalarType::Str, Scalar::Text("mm".into())))
    );
}

#[test]
fn a_big_array_is_one_row() {
    let big = st(
        "epics:nt/NTScalarArray:1.0",
        vec![(
            "value",
            PvData::Array(
                ScalarType::F64,
                ScalarArray::Float((0..1_000_000).map(f64::from).collect()),
            ),
        )],
    );
    let (_s, mut c) = serve(&[("T:BIG", big)]);
    let key = PvKey::new("T:BIG");
    c.get_data(&key, None, T).expect("warm up");
    let t0 = Instant::now();
    for _ in 0..10 {
        let v = c.get_data(&key, None, T).expect("get");
        match v.at("value") {
            Some(PvData::Array(_, a)) => assert_eq!(a.len(), 1_000_000),
            other => panic!("{other:?}"),
        }
    }
    assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
}

#[test]
fn empty_union_and_any_read_as_none() {
    let v = st(
        "",
        vec![
            (
                "un",
                PvData::Union {
                    id: "".into(),
                    selected: None,
                },
            ),
            ("any", PvData::Any(None)),
        ],
    );
    let (_s, mut c) = serve(&[("T:NONE", v)]);
    let got = c.get_data(&PvKey::new("T:NONE"), None, T).expect("get");
    assert_eq!(got.at("un").unwrap().summary(), "(none)");
    assert_eq!(got.at("any").unwrap().summary(), "(none)");
}

#[test]
fn a_request_selects_fields() {
    let (_s, mut c) = serve(&[("T:ALL", everything())]);
    let got = c
        .get_data(&PvKey::new("T:ALL"), Some("field(value)"), T)
        .expect("get");
    match got {
        PvData::Struct { fields, .. } => {
            let names: Vec<_> = fields.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, vec!["value"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unknown_pv_times_out() {
    let (_s, mut c) = serve(&[]);
    let e = c
        .get_data(&PvKey::new("T:NOPE"), None, Duration::from_millis(300))
        .unwrap_err();
    assert!(matches!(e, PvaError::Timeout(_)), "{e}");
}

#[test]
fn a_record_only_request_keeps_every_field() {
    let v = st(
        "epics:nt/NTScalar:1.0",
        vec![
            ("value", sc(ScalarType::F64, Scalar::Float(3.0))),
            (
                "display",
                st(
                    "",
                    vec![("units", sc(ScalarType::Str, Scalar::Text("mm".into())))],
                ),
            ),
        ],
    );
    let (_s, mut c) = serve(&[("T:F", v.clone())]);
    let got = c
        .get_data(
            &PvKey::new("T:F"),
            Some("record[queueSize=1]"),
            Duration::from_secs(3),
        )
        .unwrap();
    assert_eq!(got, v);
}
