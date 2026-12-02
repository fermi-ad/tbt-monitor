use epics_client::discovery::{discover_servers, ServerInfo};
use std::time::Duration;
use test_support::IocHarness;

#[test]
#[ignore]
fn discover_servers_returns_grouped_pvs_for_the_test_ioc() {
    let h = IocHarness::spawn_pva().unwrap();
    std::env::set_var(
        "EPICS_PVA_NAME_SERVERS",
        format!("127.0.0.1:{}", h.pva_port()),
    );
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");

    let servers: Vec<ServerInfo> =
        discover_servers(Duration::from_secs(3)).expect("discover_servers");

    // Find our test IOC by port. Other IOCs on the dev network may also appear.
    let me = servers
        .iter()
        .find(|s| s.port == h.pva_port())
        .unwrap_or_else(|| {
            panic!(
                "expected to find test IOC at port {}, got: {:?}",
                h.pva_port(),
                servers.iter().map(|s| (s.addr, s.port)).collect::<Vec<_>>()
            )
        });
    assert!(
        !me.pv_names.is_empty(),
        "expected ≥1 PV on our test IOC, got: {:?}",
        me.pv_names
    );
    // The fixture publishes at least TST:PVA:AI — verify one of the names is in that family.
    assert!(
        me.pv_names.iter().any(|k| k.name().starts_with("TST:PVA:")),
        "expected a TST:PVA:* PV in {:?}",
        me.pv_names
    );
}
