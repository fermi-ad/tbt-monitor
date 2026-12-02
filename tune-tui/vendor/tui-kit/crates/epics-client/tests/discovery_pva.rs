use epics_client::discovery::*;
use std::time::Duration;
use test_support::IocHarness;

#[test]
#[ignore]
fn pvxlist_finds_test_pva_pvs() {
    let h = IocHarness::spawn_pva().unwrap();
    std::env::set_var(
        "EPICS_PVA_NAME_SERVERS",
        format!("127.0.0.1:{}", h.pva_port()),
    );
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");

    let rx = discover_pva(Duration::from_secs(3)).expect("spawn pvxlist");
    let evs: Vec<_> = rx.into_iter().collect();
    let names: Vec<_> = evs.iter().filter_map(|e| e.pv_name.clone()).collect();
    assert!(
        names.iter().any(|n| n.starts_with("TST:PVA:")),
        "expected at least one TST:PVA:* PV, got: {names:?}"
    );
}
