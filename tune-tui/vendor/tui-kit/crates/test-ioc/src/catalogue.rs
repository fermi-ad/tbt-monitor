//! Every PV the test IOC serves, as values (names after the prefix).
use epics_client::data::{PvData, Scalar, ScalarArray, ScalarType};
use epics_client::types::{Column, PvValue, Table};

pub(crate) fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

pub(crate) fn st(id: &str, fields: Vec<(&str, PvData)>) -> PvData {
    PvData::Struct {
        id: id.into(),
        fields: fields.into_iter().map(|(n, v)| (n.into(), v)).collect(),
    }
}

fn f64v(x: f64) -> PvData {
    sc(ScalarType::F64, Scalar::Float(x))
}
fn i32v(x: i32) -> PvData {
    sc(ScalarType::I32, Scalar::Int(i64::from(x)))
}
fn text(s: &str) -> PvData {
    sc(ScalarType::Str, Scalar::Text(s.into()))
}

/// Alarm limits of an NTScalar's `valueAlarm` (low alarm, low warning,
/// high warning, high alarm).
#[derive(Clone, Copy)]
pub(crate) struct Limits(pub f64, pub f64, pub f64, pub f64);

const WIDE: Limits = Limits(f64::NAN, f64::NAN, f64::NAN, f64::NAN);

/// An NTScalar (or NTScalarArray) around `value`, with alarm, timeStamp,
/// display, control and valueAlarm.
pub(crate) fn ntscalar(value: PvData, units: &str, low: f64, high: f64, limits: Limits) -> PvData {
    let array = matches!(value, PvData::Array(..));
    st(
        if array {
            "epics:nt/NTScalarArray:1.0"
        } else {
            "epics:nt/NTScalar:1.0"
        },
        vec![
            ("value", value),
            ("alarm", alarm(0, 0, "")),
            ("timeStamp", time_stamp()),
            (
                "display",
                st(
                    "",
                    vec![
                        ("limitLow", f64v(low)),
                        ("limitHigh", f64v(high)),
                        ("description", text("tui-kit test IOC")),
                        ("units", text(units)),
                        ("precision", i32v(3)),
                    ],
                ),
            ),
            (
                "control",
                st(
                    "",
                    vec![
                        ("limitLow", f64v(low)),
                        ("limitHigh", f64v(high)),
                        ("minStep", f64v(0.0)),
                    ],
                ),
            ),
            (
                "valueAlarm",
                st(
                    "",
                    vec![
                        (
                            "active",
                            sc(ScalarType::Bool, Scalar::Bool(!limits.0.is_nan())),
                        ),
                        ("lowAlarmLimit", f64v(limits.0)),
                        ("lowWarningLimit", f64v(limits.1)),
                        ("highWarningLimit", f64v(limits.2)),
                        ("highAlarmLimit", f64v(limits.3)),
                        ("lowAlarmSeverity", i32v(2)),
                        ("lowWarningSeverity", i32v(1)),
                        ("highWarningSeverity", i32v(1)),
                        ("highAlarmSeverity", i32v(2)),
                        ("hysteresis", f64v(0.0)),
                    ],
                ),
            ),
        ],
    )
}

pub(crate) fn alarm(severity: i32, status: i32, message: &str) -> PvData {
    st(
        "alarm_t",
        vec![
            ("severity", i32v(severity)),
            ("status", i32v(status)),
            ("message", text(message)),
        ],
    )
}

pub(crate) fn time_stamp() -> PvData {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    st(
        "time_t",
        vec![
            (
                "secondsPastEpoch",
                sc(ScalarType::I64, Scalar::Int(now.as_secs() as i64)),
            ),
            ("nanoseconds", i32v(now.subsec_nanos() as i32)),
            ("userTag", i32v(0)),
        ],
    )
}

/// An NTTable `name` / `count` / `value` of `n` rows.
pub(crate) fn table(n: usize) -> PvData {
    PvData::from(PvValue::Table(Table {
        labels: vec!["Name".into(), "Count".into(), "Value".into()],
        names: vec!["name".into(), "count".into(), "value".into()],
        columns: vec![
            Column::Text((0..n).map(|i| format!("row{i}")).collect()),
            Column::Int((0..n as i64).collect()),
            Column::Float((0..n).map(|i| i as f64 * 0.5).collect()),
        ],
    }))
}

/// The scalar types, by the name they are served under.
const SCALARS: [(&str, ScalarType); 12] = [
    ("BOOL", ScalarType::Bool),
    ("I8", ScalarType::I8),
    ("I16", ScalarType::I16),
    ("I32", ScalarType::I32),
    ("I64", ScalarType::I64),
    ("U8", ScalarType::U8),
    ("U16", ScalarType::U16),
    ("U32", ScalarType::U32),
    ("U64", ScalarType::U64),
    ("F32", ScalarType::F32),
    ("F64", ScalarType::F64),
    ("STR", ScalarType::Str),
];

fn scalar_of(ty: ScalarType, k: i64) -> Scalar {
    match ty {
        ScalarType::Bool => Scalar::Bool(k % 2 == 1),
        t if t.is_signed() => Scalar::Int(-k),
        t if t.is_unsigned() => Scalar::UInt(k as u64),
        t if t.is_float() => Scalar::Float(k as f64 + 0.25),
        _ => Scalar::Text(format!("text {k}")),
    }
}

fn array_of(ty: ScalarType, n: usize) -> ScalarArray {
    let v: Vec<Scalar> = (1..=n as i64).map(|k| scalar_of(ty, k)).collect();
    match ty {
        ScalarType::Bool => ScalarArray::Bool(
            v.into_iter()
                .map(|s| matches!(s, Scalar::Bool(true)))
                .collect(),
        ),
        t if t.is_signed() => ScalarArray::Int((1..=n as i64).map(|k| -k).collect()),
        t if t.is_unsigned() => ScalarArray::UInt((1..=n as u64).collect()),
        t if t.is_float() => ScalarArray::Float((1..=n).map(|k| k as f64 + 0.25).collect()),
        _ => ScalarArray::Text((1..=n).map(|k| format!("text {k}")).collect()),
    }
}

/// Names (after the prefix) and values of every PV but the services.
pub(crate) fn catalogue() -> Vec<(String, PvData)> {
    let mut out: Vec<(String, PvData)> = Vec::new();
    let mut add = |n: &str, v: PvData| out.push((n.to_string(), v));
    for (name, ty) in SCALARS {
        add(
            name,
            ntscalar(sc(ty, scalar_of(ty, 5)), "", -100.0, 100.0, WIDE),
        );
        add(
            &format!("A:{name}"),
            ntscalar(PvData::Array(ty, array_of(ty, 8)), "", -100.0, 100.0, WIDE),
        );
    }
    add(
        "BIG:F64",
        ntscalar(
            PvData::Array(
                ScalarType::F64,
                ScalarArray::Float((0..1_000_000).map(|i| (i as f64 * 1e-3).sin()).collect()),
            ),
            "",
            -1.0,
            1.0,
            WIDE,
        ),
    );
    add(
        "ENUM",
        st(
            "epics:nt/NTEnum:1.0",
            vec![
                (
                    "value",
                    PvData::from(PvValue::Enum {
                        index: 1,
                        choices: vec!["Off".into(), "On".into(), "Fault".into()],
                    }),
                ),
                ("alarm", alarm(0, 0, "")),
                ("timeStamp", time_stamp()),
            ],
        ),
    );
    add(
        "RAMP",
        ntscalar(f64v(0.0), "%", 0.0, 100.0, Limits(20.0, 40.0, 60.0, 80.0)),
    );
    add(
        "COUNTER",
        ntscalar(sc(ScalarType::I64, Scalar::Int(0)), "", 0.0, 1e9, WIDE),
    );
    let edge = |v: PvData| ntscalar(v, "", -100.0, 100.0, WIDE);
    add(
        "EDGE:I64MIN",
        edge(sc(ScalarType::I64, Scalar::Int(i64::MIN))),
    );
    add(
        "EDGE:I64MAX",
        edge(sc(ScalarType::I64, Scalar::Int(i64::MAX))),
    );
    add(
        "EDGE:U64MAX",
        edge(sc(ScalarType::U64, Scalar::UInt(u64::MAX))),
    );
    add("EDGE:NAN", edge(f64v(f64::NAN)));
    add("EDGE:INF", edge(f64v(f64::INFINITY)));
    add(
        "EDGE:EMPTY",
        edge(PvData::Array(ScalarType::F64, ScalarArray::Float(vec![]))),
    );
    add("EDGE:STR:EMPTY", edge(text("")));
    add("EDGE:STR:LONG", edge(text(&"0123456789".repeat(30))));
    add("EDGE:STR:UNICODE", edge(text("π ≈ 3.14159 · Δτ → ∞ · µm")));
    add("TABLE", table(4));
    add(
        "STRUCT",
        st(
            "",
            vec![
                ("a", ntscalar(f64v(1.5), "mm", -10.0, 10.0, WIDE)),
                ("b", ntscalar(i32v(2), "", -10.0, 10.0, WIDE)),
                ("c", st("", vec![("d", text("deep"))])),
            ],
        ),
    );
    add(
        "UNION",
        st(
            "",
            vec![(
                "value",
                PvData::Union {
                    id: String::new(),
                    selected: Some(("x".into(), Box::new(f64v(1.5)))),
                },
            )],
        ),
    );
    add(
        "UNION:NONE",
        st(
            "",
            vec![(
                "value",
                PvData::Union {
                    id: String::new(),
                    selected: None,
                },
            )],
        ),
    );
    add(
        "ANY",
        st("", vec![("value", PvData::Any(Some(Box::new(i32v(7)))))]),
    );
    add(
        "STRUCTS",
        st(
            "",
            vec![(
                "value",
                PvData::StructArray {
                    id: "point_t".into(),
                    items: (0..3)
                        .map(|i| {
                            st(
                                "point_t",
                                vec![("x", f64v(i as f64)), ("y", f64v(i as f64 * 2.0))],
                            )
                        })
                        .collect(),
                },
            )],
        ),
    );
    out
}
