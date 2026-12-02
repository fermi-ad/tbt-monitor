//! Tests of [`crate::data`].
use super::*;

fn s(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

fn st(id: &str, fields: Vec<(&str, PvData)>) -> PvData {
    PvData::Struct {
        id: id.to_string(),
        fields: fields
            .into_iter()
            .map(|(n, v)| (n.to_string(), v))
            .collect(),
    }
}

/// A value holding every variant.
pub(crate) fn everything() -> PvData {
    st(
        "epics:nt/NTScalar:1.0",
        vec![
            ("value", s(ScalarType::I64, Scalar::Int(i64::MIN))),
            ("u", s(ScalarType::U64, Scalar::UInt(u64::MAX))),
            ("f", s(ScalarType::F32, Scalar::Float(0.5))),
            ("d", s(ScalarType::F64, Scalar::Float(f64::INFINITY))),
            ("t", s(ScalarType::Str, Scalar::Text("µ".into()))),
            ("b", s(ScalarType::Bool, Scalar::Bool(true))),
            ("i8", s(ScalarType::I8, Scalar::Int(-8))),
            ("u16", s(ScalarType::U16, Scalar::UInt(16))),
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
                PvData::Array(ScalarType::U64, ScalarArray::UInt(vec![u64::MAX])),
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
                        ("limitHigh", s(ScalarType::F64, Scalar::Float(10.0))),
                        ("units", s(ScalarType::Str, Scalar::Text("mm".into()))),
                    ],
                ),
            ),
            (
                "un",
                PvData::Union {
                    id: "".into(),
                    selected: Some(("x".into(), Box::new(s(ScalarType::F64, Scalar::Float(1.5))))),
                },
            ),
            (
                "none",
                PvData::Union {
                    id: "".into(),
                    selected: None,
                },
            ),
            ("any", PvData::Any(None)),
            (
                "anyset",
                PvData::Any(Some(Box::new(s(ScalarType::I32, Scalar::Int(7))))),
            ),
            (
                "pts",
                PvData::StructArray {
                    id: "pt".into(),
                    items: vec![
                        st("pt", vec![("x", s(ScalarType::F64, Scalar::Float(1.0)))]),
                        st("pt", vec![("x", s(ScalarType::F64, Scalar::Float(2.0)))]),
                    ],
                },
            ),
        ],
    )
}

#[test]
fn rows_round_trip_every_kind() {
    let v = everything();
    let rows = rows_of(&v);
    assert_eq!(from_rows(&rows).unwrap(), v);
}

#[test]
fn type_of_matches_type_from_rows() {
    let v = everything();
    assert_eq!(type_from_rows(&rows_of(&v)).unwrap(), v.type_of());
    let t = v.type_of();
    assert_eq!(t.id, "epics:nt/NTScalar:1.0");
    assert_eq!(t.kind, TypeKind::Struct);
    assert_eq!(t.members[0].name, "value");
    assert_eq!(t.members[0].kind, TypeKind::Scalar(ScalarType::I64));
}

#[test]
fn at_walks_dotted_paths() {
    let v = everything();
    assert_eq!(
        v.at("value"),
        Some(&s(ScalarType::I64, Scalar::Int(i64::MIN)))
    );
    assert_eq!(
        v.at("display.limitHigh"),
        Some(&s(ScalarType::F64, Scalar::Float(10.0)))
    );
    assert_eq!(v.at("missing"), None);
    assert_eq!(v.at("display.missing"), None);
    assert_eq!(v.at(""), Some(&v));
    // a union's selected member is reached by its name
    assert_eq!(v.at("un.x"), Some(&s(ScalarType::F64, Scalar::Float(1.5))));
}

#[test]
fn summary_is_one_line() {
    assert_eq!(
        s(ScalarType::I64, Scalar::Int(i64::MAX)).summary(),
        "9223372036854775807"
    );
    assert_eq!(
        s(ScalarType::U64, Scalar::UInt(u64::MAX)).summary(),
        "18446744073709551615"
    );
    let five = PvData::Array(
        ScalarType::F64,
        ScalarArray::Float(vec![1.0, 2.0, 3.0, 4.0, 5.0]),
    );
    assert_eq!(five.summary(), "[5] 1, 2, 3, 4, 5");
    let ten = PvData::Array(ScalarType::I32, ScalarArray::Int((1..=10).collect()));
    assert_eq!(ten.summary(), "[10] 1, 2, 3, 4, 5, 6, 7, 8, …");
    let three = st(
        "",
        vec![
            ("a", s(ScalarType::I32, Scalar::Int(1))),
            ("b", s(ScalarType::I32, Scalar::Int(2))),
            ("c", s(ScalarType::I32, Scalar::Int(3))),
        ],
    );
    assert_eq!(three.summary(), "{3 fields}");
    assert_eq!(
        PvData::Union {
            id: "".into(),
            selected: None
        }
        .summary(),
        "(none)"
    );
    assert_eq!(PvData::Any(None).summary(), "(none)");
    assert_eq!(
        s(ScalarType::Str, Scalar::Text("hi".into())).summary(),
        "hi"
    );
    assert_eq!(s(ScalarType::Bool, Scalar::Bool(true)).summary(), "true");
}

#[test]
fn lines_indent_by_depth() {
    let v = st(
        "",
        vec![
            ("a", s(ScalarType::I32, Scalar::Int(1))),
            (
                "b",
                st(
                    "",
                    vec![("c", s(ScalarType::Str, Scalar::Text("x".into())))],
                ),
            ),
        ],
    );
    assert_eq!(v.lines(), vec!["a: 1", "b:", "  c: x"]);
}

#[test]
fn to_sets_lists_leaves() {
    let v = st(
        "",
        vec![
            ("value", s(ScalarType::I32, Scalar::Int(1))),
            (
                "display",
                st(
                    "",
                    vec![("limitHigh", s(ScalarType::F64, Scalar::Float(5.0)))],
                ),
            ),
        ],
    );
    let sets = to_sets("", &v);
    let paths: Vec<&str> = sets.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["value", "display.limitHigh"]);
    assert_eq!(sets[0].kind, 2);
    assert_eq!(sets[0].i, 1);
    assert_eq!(sets[1].kind, 4);
    assert_eq!(sets[1].f, 5.0);
    // a prefix is put in front; a bare scalar is the prefix itself
    let one = to_sets("value", &s(ScalarType::U64, Scalar::UInt(u64::MAX)));
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].path, "value");
    assert_eq!(one[0].kind, 3);
    assert_eq!(one[0].u, u64::MAX);
}

#[test]
fn bad_depth_is_an_error() {
    let mut rows = rows_of(&st("", vec![("a", s(ScalarType::I32, Scalar::Int(1)))]));
    rows[1].depth = 2;
    assert_eq!(from_rows(&rows), Err(DataError::BadDepth(1)));
    assert_eq!(from_rows(&[]), Err(DataError::Empty));
    let mut bad = rows_of(&s(ScalarType::I32, Scalar::Int(1)));
    bad[0].kind = 99;
    assert_eq!(from_rows(&bad), Err(DataError::BadKind(99)));
}

#[test]
fn a_pv_value_converts() {
    assert_eq!(
        PvData::from(crate::types::PvValue::Long(3)),
        s(ScalarType::I32, Scalar::Int(3))
    );
    assert_eq!(
        PvData::from(crate::types::PvValue::Double(2.5)).as_f64(),
        Some(2.5)
    );
}

#[test]
fn select_fields_keeps_what_a_request_names() {
    let v = everything();
    let only = |d: &PvData| match d {
        PvData::Struct { fields, .. } => fields.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        _ => vec![],
    };
    assert_eq!(only(&select_fields(&v, "field(value)")), vec!["value"]);
    let two = select_fields(&v, "field(value,display.units)");
    assert_eq!(only(&two), vec!["value", "display"]);
    assert_eq!(only(two.at("display").unwrap()), vec!["units"]);
    // a request without field(...) or an empty list keeps everything
    assert_eq!(select_fields(&v, "record[queueSize=4]"), v);
    assert_eq!(select_fields(&v, "field()"), v);
    // the struct's ID stays
    match select_fields(&v, "field(u)") {
        PvData::Struct { id, .. } => assert_eq!(id, "epics:nt/NTScalar:1.0"),
        other => panic!("{other:?}"),
    }
}
