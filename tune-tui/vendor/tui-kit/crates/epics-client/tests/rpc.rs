//! Generic RPC against handlers served over loopback (no network).
use epics_client::data::{from_rows, rows_of, PvData, Scalar, ScalarType};
use epics_client::pva::{PvaClient, PvaError};
use epics_client::types::{Column, PvValue, Table};
use std::net::SocketAddr;
use std::time::Duration;

const T: Duration = Duration::from_secs(3);

type Handler =
    Box<dyn Fn(Vec<pvxs_sys::FieldRow>) -> Result<Vec<pvxs_sys::FieldRow>, String> + Send + Sync>;

fn serve(name: &str, h: Handler) -> (pvxs_sys::Server, PvaClient) {
    let server = pvxs_sys::Server::start_isolated().expect("server");
    server.handle().add_rpc(name, h).expect("add_rpc");
    let addr: SocketAddr = format!("127.0.0.1:{}", server.tcp_port()).parse().unwrap();
    (server, PvaClient::connect_to(addr).expect("client"))
}

fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

#[test]
fn echo_returns_the_query() {
    let (_s, mut c) = serve("T:RPC:echo", Box::new(Ok));
    let args = vec![
        ("a".to_string(), sc(ScalarType::I64, Scalar::Int(-5))),
        ("b".to_string(), sc(ScalarType::U64, Scalar::UInt(u64::MAX))),
        ("c".to_string(), sc(ScalarType::F64, Scalar::Float(0.5))),
        (
            "d".to_string(),
            sc(ScalarType::Str, Scalar::Text("x".into())),
        ),
        ("e".to_string(), sc(ScalarType::Bool, Scalar::Bool(true))),
    ];
    let reply = c.rpc("T:RPC:echo", &args, T).expect("rpc");
    for (name, v) in &args {
        assert_eq!(reply.at(&format!("query.{name}")), Some(v), "{name}");
    }
}

#[test]
fn a_handler_error_reaches_the_caller() {
    let (_s, mut c) = serve("T:RPC:fail", Box::new(|_| Err("bad op".to_string())));
    match c.rpc("T:RPC:fail", &[], T) {
        Err(PvaError::Rpc(m)) => assert!(m.contains("bad op"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn no_answer_is_a_timeout() {
    let (_s, mut c) = serve(
        "T:RPC:slow",
        Box::new(|rows| {
            std::thread::sleep(Duration::from_secs(2));
            Ok(rows)
        }),
    );
    let e = c
        .rpc("T:RPC:slow", &[], Duration::from_millis(300))
        .unwrap_err();
    assert!(matches!(e, PvaError::Timeout(_)), "{e}");
}

#[test]
fn an_nttable_reply_decodes() {
    let table = PvData::from(PvValue::Table(Table {
        labels: vec!["Name".into(), "N".into()],
        names: vec!["name".into(), "n".into()],
        columns: vec![
            Column::Text(vec!["a".into(), "b".into(), "c".into()]),
            Column::Int(vec![1, 2, 3]),
        ],
    }));
    let rows = rows_of(&table);
    let (_s, mut c) = serve("T:RPC:table", Box::new(move |_| Ok(rows.clone())));
    let reply = c.rpc("T:RPC:table", &[], T).expect("rpc");
    match reply.at("value") {
        Some(PvData::Struct { fields, .. }) => {
            assert_eq!(fields.len(), 2);
            for (_, col) in fields {
                match col {
                    PvData::Array(_, a) => assert_eq!(a.len(), 3),
                    other => panic!("{other:?}"),
                }
            }
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(from_rows(&rows_of(&reply)).unwrap(), reply);
}

#[test]
fn a_panicking_handler_is_an_error_not_an_abort() {
    let (s, mut c) = serve("T:RPC:boom", Box::new(|_| panic!("handler bug")));
    s.handle().add_rpc("T:RPC:ok", Box::new(Ok)).unwrap();
    match c.rpc("T:RPC:boom", &[], T) {
        Err(PvaError::Rpc(m)) => assert!(m.contains("panicked"), "{m}"),
        other => panic!("{other:?}"),
    }
    // the process and the server are still up
    let r = c.rpc("T:RPC:ok", &[], T);
    assert!(r.is_ok(), "{r:?}");
}
