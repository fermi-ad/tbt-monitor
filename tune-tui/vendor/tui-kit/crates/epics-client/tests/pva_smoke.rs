use epics_client::pva::PvaClient;
use epics_client::types::*;
use std::time::Duration;
use test_support::IocHarness;

fn pva_env(h: &IocHarness) {
    // PVXS clients connecting to a specific TCP port need EPICS_PVA_NAME_SERVERS,
    // not EPICS_PVA_ADDR_LIST. Suppress auto-discovery so we hit only the test IOC.
    std::env::set_var(
        "EPICS_PVA_NAME_SERVERS",
        format!("127.0.0.1:{}", h.pva_port()),
    );
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");
}

#[test]
#[ignore]
fn pva_get_returns_initial_double() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let mut c = PvaClient::new().unwrap();
    let v = c
        .get_blocking(&PvKey::new("TST:PVA:AI"), Duration::from_secs(2))
        .unwrap();
    match v {
        PvValue::Double(d) => assert!((d - 2.0).abs() < 1e-9, "got {d}"),
        other => panic!("expected Double, got {other:?}"),
    }
}

#[test]
#[ignore]
fn pva_get_float_waveform_decodes_as_double_array() {
    // The real LIINAC BPM waveforms are Float32[10000]. A populated FLOAT FTVL
    // waveform must decode through get_field_double_array (pvxs element
    // conversion) — otherwise the live waveform plot receives empty data.
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let mut c = PvaClient::new().unwrap();
    let want = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    c.put_blocking(
        &PvKey::new("TST:PVA:WAVEF"),
        PvValue::DoubleArray(want.clone()),
        Duration::from_secs(2),
    )
    .unwrap();
    let v = c
        .get_blocking(&PvKey::new("TST:PVA:WAVEF"), Duration::from_secs(2))
        .unwrap();
    match v {
        PvValue::DoubleArray(a) => {
            assert_eq!(a.len(), 8, "got {a:?}");
            for (g, w) in a.iter().zip(&want) {
                assert!((g - w).abs() < 1e-3, "got {a:?}");
            }
        }
        other => panic!("expected DoubleArray from FLOAT waveform, got {other:?}"),
    }
}

#[test]
#[ignore]
fn pva_subscribe_emits_updates() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let mut c = PvaClient::new().unwrap();
    let (rx, _shutdown) = c.subscribe(&PvKey::new("TST:PVA:AO")).unwrap();

    // Initial value should arrive within 2s.
    let _initial = rx.recv_timeout(Duration::from_secs(2)).unwrap();

    h.pvput("TST:PVA:AO", "11.0").unwrap();
    let upd = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    match upd.value {
        Some(PvValue::Double(v)) => assert!((v - 11.0).abs() < 1e-9, "got {v}"),
        other => panic!("got {other:?}"),
    }
    assert_eq!(upd.status, PvStatus::Connected);
}

#[test]
#[ignore]
fn pva_put_round_trip_double() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let mut c = PvaClient::new().unwrap();
    c.put_blocking(
        &PvKey::new("TST:PVA:AO"),
        PvValue::Double(14.0),
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(h.pvget("TST:PVA:AO").unwrap().contains("14"));
}
