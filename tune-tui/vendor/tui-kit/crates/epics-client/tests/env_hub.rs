//! Clients that find servers through the environment follow it: a change of
//! `EPICS_PVA_*` between subscriptions reaches the next subscription (the
//! shared context is per environment, not made once). Its own process: it
//! sets the environment.
use epics_client::pva::PvaClient;
use epics_client::types::{PvKey, PvValue};
use pvxs_sys::NTScalarMetadataBuilder;
use std::time::{Duration, Instant};

fn serve(name: &str, v: f64) -> pvxs_sys::Server {
    let s = pvxs_sys::Server::start_isolated_on(0).expect("server");
    s.handle()
        .create_pv_double(name, v, NTScalarMetadataBuilder::new())
        .expect("pv");
    s
}

fn point_at(s: &pvxs_sys::Server) {
    std::env::set_var(
        "EPICS_PVA_NAME_SERVERS",
        format!("127.0.0.1:{}", s.tcp_port()),
    );
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");
}

fn first_value(name: &str) -> Option<f64> {
    let mut c = PvaClient::new().expect("client");
    let (rx, _keep) = c.subscribe(&PvKey::new(name)).expect("subscribe");
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Ok(u) = rx.recv_timeout(Duration::from_millis(50)) {
            if let Some(PvValue::Double(v)) = u.value {
                return Some(v);
            }
        }
    }
    None
}

#[test]
fn a_changed_environment_reaches_the_next_subscription() {
    let a = serve("ENV:A", 1.0);
    let b = serve("ENV:B", 2.0);
    point_at(&a);
    assert_eq!(first_value("ENV:A"), Some(1.0));
    point_at(&b);
    assert_eq!(first_value("ENV:B"), Some(2.0), "still on the first server");
}
