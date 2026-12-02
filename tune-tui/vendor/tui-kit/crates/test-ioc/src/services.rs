//! The test IOC's RPC services (names after the prefix).
use crate::catalogue::{sc, st, table};
use epics_client::data::{from_rows, rows_of, PvData, Scalar, ScalarType};
use pvxs_sys::{FieldRow, RpcFn};
use std::time::Duration;

/// The request's `query.<name>`.
fn arg<'a>(req: &'a PvData, name: &str) -> Option<&'a PvData> {
    req.at(&format!("query.{name}"))
}

fn request(rows: Vec<FieldRow>) -> Result<PvData, String> {
    from_rows(&rows).map_err(|e| e.to_string())
}

fn number<'a>(req: &'a PvData, name: &str) -> Result<&'a Scalar, String> {
    match arg(req, name) {
        Some(PvData::Scalar(_, s @ (Scalar::Int(_) | Scalar::UInt(_) | Scalar::Float(_)))) => Ok(s),
        Some(_) => Err(format!("argument '{name}' must be a number")),
        None => Err(format!("missing argument '{name}'")),
    }
}

fn reply(value: PvData) -> Vec<FieldRow> {
    rows_of(&st("epics:nt/NTScalar:1.0", vec![("value", value)]))
}

/// `a + b`: int64 for two integers, double if either is a float.
fn add(rows: Vec<FieldRow>) -> Result<Vec<FieldRow>, String> {
    let req = request(rows)?;
    let (a, b) = (number(&req, "a")?, number(&req, "b")?);
    let as_i = |s: &Scalar| match s {
        Scalar::Int(x) => Some(*x),
        Scalar::UInt(x) => i64::try_from(*x).ok(),
        _ => None,
    };
    let as_f = |s: &Scalar| match s {
        Scalar::Int(x) => *x as f64,
        Scalar::UInt(x) => *x as f64,
        Scalar::Float(x) => *x,
        _ => f64::NAN,
    };
    Ok(match (as_i(a), as_i(b)) {
        (Some(x), Some(y)) => reply(sc(
            ScalarType::I64,
            Scalar::Int(x.checked_add(y).ok_or("a + b overflows int64")?),
        )),
        _ => reply(sc(ScalarType::F64, Scalar::Float(as_f(a) + as_f(b)))),
    })
}

fn rows_arg(req: &PvData, name: &str, default: f64) -> Result<f64, String> {
    match arg(req, name) {
        None => Ok(default),
        Some(_) => match number(req, name)? {
            Scalar::Int(x) => Ok(*x as f64),
            Scalar::UInt(x) => Ok(*x as f64),
            Scalar::Float(x) => Ok(*x),
            _ => unreachable!(),
        },
    }
}

/// The two upstream servers the fake gateway directory lists, with the
/// names (after the prefix) it gives for each.
const UPSTREAMS: [(&str, &str, &[&str]); 2] = [
    ("127.0.0.1:5075", "fake-a.test", &["F64", "I64", "RAMP"]),
    ("127.0.0.2:5075", "fake-b.test", &["STR", "ENUM"]),
];

fn text_arg(req: &PvData, name: &str) -> Option<String> {
    match arg(req, name) {
        Some(PvData::Scalar(_, Scalar::Text(s))) => Some(s.clone()),
        _ => None,
    }
}

fn string_array(v: Vec<String>) -> Vec<FieldRow> {
    rows_of(&st(
        "epics:nt/NTScalarArray:1.0",
        vec![(
            "value",
            PvData::Array(ScalarType::Str, epics_client::data::ScalarArray::Text(v)),
        )],
    ))
}

/// A gateway's name directory (`GW:channels`), as bidaqt's answers:
/// `op=servers` the table's rows (header first), `op=channels server=…`
/// that server's names.
fn directory(prefix: String) -> RpcFn {
    Box::new(move |rows| {
        let req = request(rows)?;
        match text_arg(&req, "op").as_deref() {
            Some("servers") => {
                let mut table = vec![
                    "server                 host                pvs    listed                error"
                        .to_string(),
                ];
                for (addr, host, names) in UPSTREAMS {
                    table.push(format!(
                        "{addr:<22} {host:<19} {:<6} 2026-11-21T00:00:00Z",
                        names.len()
                    ));
                }
                Ok(string_array(table))
            }
            Some("channels") => {
                let server = text_arg(&req, "server").ok_or("missing argument 'server'")?;
                let names = UPSTREAMS
                    .iter()
                    .find(|(a, _, _)| *a == server)
                    .map(|(_, _, n)| n.iter().map(|n| format!("{prefix}{n}")).collect())
                    .unwrap_or_default();
                Ok(string_array(names))
            }
            other => Err(format!("unknown op {other:?}: servers or channels")),
        }
    })
}

/// Every service: (name after the prefix, handler).
pub(crate) fn services(prefix: &str) -> Vec<(&'static str, RpcFn)> {
    vec![
        ("GW:channels", directory(prefix.to_string())),
        ("RPC:echo", Box::new(Ok)),
        ("RPC:add", Box::new(add)),
        (
            "RPC:table",
            Box::new(|rows| {
                let n = rows_arg(&request(rows)?, "rows", 4.0)?;
                if !(0.0..=100_000.0).contains(&n) {
                    return Err("rows must be 0 to 100000".into());
                }
                Ok(rows_of(&table(n as usize)))
            }),
        ),
        ("RPC:fail", Box::new(|_| Err("asked to fail".to_string()))),
        (
            "RPC:slow",
            Box::new(|rows| {
                let d = rows_arg(&request(rows.clone())?, "delay", 2.0)?;
                if !d.is_finite() {
                    return Err(format!("delay must be a number of seconds, not {d}"));
                }
                std::thread::sleep(Duration::from_secs_f64(d.clamp(0.0, 60.0)));
                Ok(rows)
            }),
        ),
    ]
}
