//! Puts of any field, over loopback (no network).
use epics_client::data::{rows_of, to_sets, PvData, Scalar, ScalarArray, ScalarType};
use epics_client::pva::{PvaClient, PvaError};
use epics_client::types::{PvKey, PvValue};
use std::net::SocketAddr;
use std::time::Duration;

const T: Duration = Duration::from_secs(3);

fn serve(values: &[(&str, PvData)]) -> (pvxs_sys::Server, PvaClient) {
    let server = pvxs_sys::Server::start_isolated().expect("server");
    for (name, v) in values {
        server.handle().open_rows(name, rows_of(v)).expect("open");
    }
    let addr: SocketAddr = format!("127.0.0.1:{}", server.tcp_port()).parse().unwrap();
    (server, PvaClient::connect_to(addr).expect("client"))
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

fn nt(value: PvData) -> PvData {
    st(
        "epics:nt/NTScalar:1.0",
        vec![
            ("value", value),
            (
                "display",
                st(
                    "",
                    vec![("limitHigh", sc(ScalarType::F64, Scalar::Float(10.0)))],
                ),
            ),
        ],
    )
}

fn put(c: &mut PvaClient, pv: &str, path: &str, v: PvData) -> Result<(), PvaError> {
    c.put_fields(&PvKey::new(pv), &[(path.to_string(), v)], None, T)
}

fn read(c: &mut PvaClient, key: &str) -> PvData {
    c.get_data(&PvKey::new(key), None, T).expect("get")
}

#[test]
fn int64_and_uint64_put_exactly() {
    let (_s, mut c) = serve(&[
        ("T:I64", nt(sc(ScalarType::I64, Scalar::Int(0)))),
        ("T:U64", nt(sc(ScalarType::U64, Scalar::UInt(0)))),
    ]);
    put(
        &mut c,
        "T:I64",
        "value",
        sc(ScalarType::I64, Scalar::Int(i64::MIN)),
    )
    .unwrap();
    put(
        &mut c,
        "T:U64",
        "value",
        sc(ScalarType::U64, Scalar::UInt(u64::MAX)),
    )
    .unwrap();
    assert_eq!(
        read(&mut c, "T:I64/value"),
        sc(ScalarType::I64, Scalar::Int(i64::MIN))
    );
    assert_eq!(
        read(&mut c, "T:U64/value"),
        sc(ScalarType::U64, Scalar::UInt(u64::MAX))
    );
}

#[test]
fn a_nested_field_is_set_alone() {
    let (_s, mut c) = serve(&[("T:F", nt(sc(ScalarType::F64, Scalar::Float(3.0))))]);
    put(
        &mut c,
        "T:F",
        "display.limitHigh",
        sc(ScalarType::F64, Scalar::Float(7.5)),
    )
    .unwrap();
    assert_eq!(
        read(&mut c, "T:F/value"),
        sc(ScalarType::F64, Scalar::Float(3.0))
    );
    assert_eq!(
        read(&mut c, "T:F/display.limitHigh"),
        sc(ScalarType::F64, Scalar::Float(7.5))
    );
    // a path under the key's own field path
    c.put_fields(
        &PvKey::new("T:F/display"),
        &[("limitHigh".into(), sc(ScalarType::F64, Scalar::Float(9.0)))],
        None,
        T,
    )
    .unwrap();
    assert_eq!(
        read(&mut c, "T:F/display.limitHigh"),
        sc(ScalarType::F64, Scalar::Float(9.0))
    );
}

#[test]
fn an_array_replaces_the_array() {
    let five = PvData::Array(ScalarType::F64, ScalarArray::Float(vec![0.0; 5]));
    let (_s, mut c) = serve(&[("T:A", nt(five))]);
    let three = PvData::Array(ScalarType::F64, ScalarArray::Float(vec![1.0, 2.0, 3.0]));
    put(&mut c, "T:A", "value", three.clone()).unwrap();
    assert_eq!(read(&mut c, "T:A/value"), three);
}

#[test]
fn an_enum_index_is_set() {
    let e = PvData::from(PvValue::Enum {
        index: 0,
        choices: vec!["a".into(), "b".into(), "c".into()],
    });
    let (_s, mut c) = serve(&[("T:E", st("epics:nt/NTEnum:1.0", vec![("value", e)]))]);
    put(
        &mut c,
        "T:E",
        "value.index",
        sc(ScalarType::I32, Scalar::Int(2)),
    )
    .unwrap();
    assert_eq!(read(&mut c, "T:E/value.index").as_f64(), Some(2.0));
}

#[test]
fn an_unknown_field_is_refused_by_name() {
    let (_s, mut c) = serve(&[("T:F", nt(sc(ScalarType::F64, Scalar::Float(3.0))))]);
    match put(&mut c, "T:F", "nope", sc(ScalarType::I32, Scalar::Int(1))) {
        Err(PvaError::Put(msg)) => assert!(msg.contains("nope"), "{msg}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn text_into_a_number_is_refused() {
    let (_s, mut c) = serve(&[("T:I64", nt(sc(ScalarType::I64, Scalar::Int(4))))]);
    match put(
        &mut c,
        "T:I64",
        "value",
        sc(ScalarType::Str, Scalar::Text("abc".into())),
    ) {
        Err(PvaError::Put(msg)) => assert!(msg.contains("value"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        read(&mut c, "T:I64/value"),
        sc(ScalarType::I64, Scalar::Int(4))
    );
}

#[test]
fn a_request_string_is_passed() {
    let (_s, mut c) = serve(&[("T:F", nt(sc(ScalarType::F64, Scalar::Float(3.0))))]);
    c.put_fields(
        &PvKey::new("T:F"),
        &[("value".into(), sc(ScalarType::F64, Scalar::Float(4.0)))],
        Some("record[block=true]"),
        T,
    )
    .unwrap();
    assert_eq!(
        read(&mut c, "T:F/value"),
        sc(ScalarType::F64, Scalar::Float(4.0))
    );
}

#[test]
fn a_server_post_changes_fields() {
    let (s, mut c) = serve(&[("T:F", nt(sc(ScalarType::F64, Scalar::Float(3.0))))]);
    s.handle()
        .post_sets(
            "T:F",
            to_sets("value", &sc(ScalarType::F64, Scalar::Float(6.0))),
        )
        .unwrap();
    assert_eq!(
        read(&mut c, "T:F/value"),
        sc(ScalarType::F64, Scalar::Float(6.0))
    );
    assert_eq!(
        read(&mut c, "T:F/display.limitHigh"),
        sc(ScalarType::F64, Scalar::Float(10.0))
    );
    assert!(s
        .handle()
        .post_sets(
            "T:F",
            to_sets("nope", &sc(ScalarType::F64, Scalar::Float(1.0)))
        )
        .is_err());
}

fn put_err(c: &mut PvaClient, pv: &str, path: &str, v: PvData) -> String {
    match put(c, pv, path, v) {
        Err(PvaError::Put(msg)) => msg,
        other => panic!("{pv} {path}: expected a refusal, got {other:?}"),
    }
}

#[test]
fn an_integer_that_does_not_fit_is_refused() {
    let (_s, mut c) = serve(&[
        ("T:I8", nt(sc(ScalarType::I8, Scalar::Int(1)))),
        ("T:U64", nt(sc(ScalarType::U64, Scalar::UInt(1)))),
        ("T:I64", nt(sc(ScalarType::I64, Scalar::Int(1)))),
        ("T:I32", nt(sc(ScalarType::I32, Scalar::Int(1)))),
    ]);
    let m = put_err(
        &mut c,
        "T:I8",
        "value",
        sc(ScalarType::I64, Scalar::Int(300)),
    );
    assert!(m.contains("value") && m.contains("int8"), "{m}");
    put_err(
        &mut c,
        "T:U64",
        "value",
        sc(ScalarType::I64, Scalar::Int(-1)),
    );
    put_err(
        &mut c,
        "T:I64",
        "value",
        sc(ScalarType::U64, Scalar::UInt(u64::MAX)),
    );
    put_err(
        &mut c,
        "T:I32",
        "value",
        sc(ScalarType::F64, Scalar::Float(3.7)),
    );
    put_err(
        &mut c,
        "T:I32",
        "value",
        sc(ScalarType::F64, Scalar::Float(f64::NAN)),
    );
    for (pv, ty, v) in [
        ("T:I8", ScalarType::I8, Scalar::Int(1)),
        ("T:U64", ScalarType::U64, Scalar::UInt(1)),
        ("T:I64", ScalarType::I64, Scalar::Int(1)),
        ("T:I32", ScalarType::I32, Scalar::Int(1)),
    ] {
        assert_eq!(
            read(&mut c, &format!("{pv}/value")),
            sc(ty, v),
            "{pv} unchanged"
        );
    }
}

#[test]
fn a_whole_float_into_an_integer_is_taken() {
    let (_s, mut c) = serve(&[("T:I32", nt(sc(ScalarType::I32, Scalar::Int(1))))]);
    put(
        &mut c,
        "T:I32",
        "value",
        sc(ScalarType::F64, Scalar::Float(4.0)),
    )
    .unwrap();
    assert_eq!(
        read(&mut c, "T:I32/value"),
        sc(ScalarType::I32, Scalar::Int(4))
    );
}

#[test]
fn array_elements_are_range_checked() {
    let a = PvData::Array(ScalarType::I16, ScalarArray::Int(vec![0, 0]));
    let (_s, mut c) = serve(&[("T:A", nt(a.clone()))]);
    let m = put_err(
        &mut c,
        "T:A",
        "value",
        PvData::Array(ScalarType::I64, ScalarArray::Int(vec![1, 40000])),
    );
    assert!(m.contains("[1]"), "{m}");
    assert_eq!(read(&mut c, "T:A/value"), a);
}

#[test]
fn a_union_member_is_put() {
    let u = |x: f64| PvData::Union {
        id: String::new(),
        selected: Some(("x".into(), Box::new(sc(ScalarType::F64, Scalar::Float(x))))),
    };
    let (_s, mut c) = serve(&[("T:U", st("", vec![("value", u(1.0))]))]);
    put(&mut c, "T:U", "value", u(2.5)).unwrap();
    assert_eq!(read(&mut c, "T:U/value"), u(2.5));
}

#[test]
fn a_value_that_cannot_be_written_is_refused() {
    let item = st("", vec![("a", sc(ScalarType::I32, Scalar::Int(1)))]);
    let sa = PvData::StructArray {
        id: String::new(),
        items: vec![item],
    };
    let (_s, mut c) = serve(&[("T:SA", st("", vec![("value", sa.clone())]))]);
    let m = put_err(&mut c, "T:SA", "value", sa);
    assert!(m.contains("cannot be written"), "{m}");
    let any = PvData::Any(Some(Box::new(sc(ScalarType::F64, Scalar::Float(1.0)))));
    let m = put_err(&mut c, "T:SA", "value", any);
    assert!(m.contains("cannot be written"), "{m}");
}
