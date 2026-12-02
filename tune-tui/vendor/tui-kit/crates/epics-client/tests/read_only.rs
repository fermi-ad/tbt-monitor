//! A read-only process writes nothing (over loopback, no network): tui-web
//! runs the write-capable hubs in the browser, where nobody signs in.
//!
//! Its own test binary: the switch is for the whole process.
use epics_client::data::{PvData, Scalar, ScalarType};
use epics_client::pva::{PvaClient, PvaError};
use epics_client::types::{PvKey, PvValue};
use pvxs_sys::NTScalarMetadataBuilder;
use std::net::SocketAddr;
use std::time::Duration;

const T: Duration = Duration::from_secs(3);

fn serve() -> (pvxs_sys::Server, PvaClient) {
    let s = pvxs_sys::Server::start_isolated_on(0).expect("server");
    s.handle()
        .create_pv_double("RO:A", 1.5, NTScalarMetadataBuilder::new())
        .expect("pv");
    let addr: SocketAddr = format!("127.0.0.1:{}", s.tcp_port()).parse().unwrap();
    (s, PvaClient::connect_to(addr).expect("client"))
}

fn refused(r: Result<(), PvaError>) {
    match r {
        Err(PvaError::Put(m)) => assert!(m.contains("read only"), "{m}"),
        other => panic!("not refused as read only: {other:?}"),
    }
}

#[test]
fn a_read_only_process_writes_nothing() {
    epics_client::read_only::set(true);
    assert!(epics_client::read_only::on());
    let (_s, mut c) = serve();
    let key = PvKey::new("RO:A");
    refused(c.put_blocking(&key, PvValue::Double(9.0), T));
    refused(c.put_fields(
        &key,
        &[(
            "value".into(),
            PvData::Scalar(ScalarType::F64, Scalar::Float(9.0)),
        )],
        None,
        T,
    ));
    // the server still holds what it started with, and reads still work
    assert_eq!(c.get_blocking(&key, T).expect("get"), PvValue::Double(1.5));
}
