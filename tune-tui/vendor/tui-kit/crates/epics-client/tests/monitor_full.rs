//! Whole-value subscriptions over loopback (no network).
use crossbeam_channel::Receiver;
use epics_client::data::{rows_of, PvData, Scalar, ScalarType};
use epics_client::pva::PvaClient;
use epics_client::types::{PvKey, PvStatus, PvUpdate, PvValue};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const T: Duration = Duration::from_secs(3);

fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

fn nt(v: i64) -> PvData {
    PvData::Struct {
        id: "epics:nt/NTScalar:1.0".into(),
        fields: vec![
            ("value".into(), sc(ScalarType::I64, Scalar::Int(v))),
            (
                "display".into(),
                PvData::Struct {
                    id: "".into(),
                    fields: vec![(
                        "units".into(),
                        sc(ScalarType::Str, Scalar::Text("mm".into())),
                    )],
                },
            ),
        ],
    }
}

fn start(port: u16, v: &PvData) -> pvxs_sys::Server {
    let server = pvxs_sys::Server::start_isolated_on(port).expect("server");
    server.handle().open_rows("T:I", rows_of(v)).expect("open");
    server
}

fn client(server: &pvxs_sys::Server) -> PvaClient {
    let addr: SocketAddr = format!("127.0.0.1:{}", server.tcp_port()).parse().unwrap();
    PvaClient::connect_to(addr).expect("client")
}

/// The next update that satisfies `ok`, waiting up to 5 s.
fn next(rx: &Receiver<PvUpdate>, ok: impl Fn(&PvUpdate) -> bool) -> PvUpdate {
    next_within(rx, Duration::from_secs(5), ok)
}

fn next_within(
    rx: &Receiver<PvUpdate>,
    wait: Duration,
    ok: impl Fn(&PvUpdate) -> bool,
) -> PvUpdate {
    let end = Instant::now() + wait;
    while Instant::now() < end {
        if let Ok(u) = rx.recv_timeout(Duration::from_millis(100)) {
            if ok(&u) {
                return u;
            }
        }
    }
    panic!("no such update");
}

#[test]
fn full_updates_carry_the_tree() {
    let s = start(0, &nt(1));
    let mut c = client(&s);
    let key = PvKey::new("T:I");
    let (rx, _stop) = c.subscribe_full(&key, None).expect("subscribe");
    let u = next(&rx, |u| u.status == PvStatus::Connected);
    assert_eq!(u.data, Some(nt(1)));
    assert!(u.value.is_some());
    c.put_fields(
        &key,
        &[("value".into(), sc(ScalarType::I64, Scalar::Int(i64::MAX)))],
        None,
        T,
    )
    .unwrap();
    let u = next(&rx, |u| u.data == Some(nt(i64::MAX)));
    assert_eq!(u.status, PvStatus::Connected);
    // the plain decode is as before
    assert!(matches!(
        u.value,
        Some(PvValue::Double(_)) | Some(PvValue::Long(_))
    ));
    // a field path gives that sub-tree
    let (rx2, _stop2) = c.subscribe_full(&PvKey::new("T:I/display"), None).unwrap();
    let u = next(&rx2, |u| u.status == PvStatus::Connected);
    assert_eq!(
        u.data
            .as_ref()
            .and_then(|d| d.at("units"))
            .map(|d| d.summary()),
        Some("mm".into())
    );
}

#[test]
fn plain_subscribe_has_no_tree() {
    let s = start(0, &nt(1));
    let mut c = client(&s);
    let (rx, _stop) = c.subscribe(&PvKey::new("T:I")).expect("subscribe");
    let u = next(&rx, |u| u.status == PvStatus::Connected);
    assert_eq!(u.data, None);
}

#[test]
fn a_request_selects_fields() {
    let s = start(0, &nt(1));
    let mut c = client(&s);
    let (rx, _stop) = c
        .subscribe_full(&PvKey::new("T:I"), Some("field(value)"))
        .expect("subscribe");
    let u = next(&rx, |u| u.status == PvStatus::Connected);
    match u.data {
        Some(PvData::Struct { fields, .. }) => {
            let names: Vec<_> = fields.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, vec!["value"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn full_subscription_survives_the_server_going() {
    let s = start(0, &nt(1));
    let port = s.tcp_port();
    let mut c = client(&s);
    let (rx, _stop) = c
        .subscribe_full(&PvKey::new("T:I"), None)
        .expect("subscribe");
    next(&rx, |u| u.status == PvStatus::Connected && u.data.is_some());
    drop(s);
    let u = next(&rx, |u| u.status == PvStatus::Disconnected);
    assert_eq!(u.data, None);
    let _s2 = start(port, &nt(2));
    // PVXS retries a lost name server after about 10 s
    next_within(&rx, Duration::from_secs(30), |u| {
        u.status == PvStatus::Connected && u.data == Some(nt(2))
    });
}
