//! A subscription with a pvRequest (`subscribe_with`): a deeper monitor
//! queue keeps a burst of updates to one PV whole (loopback, no network).
use epics_client::data::{rows_of, to_sets, PvData, Scalar, ScalarType};
use epics_client::pva::PvaClient;
use epics_client::types::{PvKey, PvStatus, PvValue};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

fn nt(v: i64) -> PvData {
    PvData::Struct {
        id: "epics:nt/NTScalar:1.0".into(),
        fields: vec![(
            "value".into(),
            PvData::Scalar(ScalarType::I64, Scalar::Int(v)),
        )],
    }
}

/// Post 10 bursts of 20 back to back to `T:B` and count what arrives.
fn burst(request: Option<&str>) -> Vec<f64> {
    let server = pvxs_sys::Server::start_isolated().expect("server");
    let h = server.handle();
    h.open_rows("T:B", rows_of(&nt(0))).expect("open");
    let addr: SocketAddr = format!("127.0.0.1:{}", server.tcp_port()).parse().unwrap();
    let mut client = PvaClient::connect_to(addr).expect("client");
    let key = PvKey::new("T:B");
    let (rx, _keep) = match request {
        Some(r) => client.subscribe_with(&key, r),
        None => client.subscribe(&key),
    }
    .expect("subscribe");
    let first = rx.recv_timeout(Duration::from_secs(5)).expect("initial");
    assert_eq!(first.status, PvStatus::Connected);
    let mut i = 0;
    for _ in 0..10 {
        for _ in 0..20 {
            i += 1;
            let v = PvData::Scalar(ScalarType::I64, Scalar::Int(i));
            h.post_sets("T:B", to_sets("value", &v)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut got = Vec::new();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && got.len() < 200 {
        if let Ok(u) = rx.recv_timeout(Duration::from_millis(200)) {
            if let Some(PvValue::Double(v)) = u.value {
                got.push(v);
            }
        }
    }
    got
}

#[test]
fn a_deeper_queue_keeps_a_burst_whole() {
    let got = burst(Some("record[queueSize=1000]"));
    let want: Vec<f64> = (1..=200).map(f64::from).collect();
    assert_eq!(got, want, "every update of the bursts, in order");
}

#[test]
fn the_default_queue_merges_a_burst() {
    // pvxs's default of 4: why a fast PV asks for more.
    assert!(burst(None).len() < 200);
}
