use test_support::IocHarness;

#[test]
#[ignore = "requires softIocPVX (or softIocPVA) on PATH"]
fn harness_spawns_pva_ioc_and_pvget_works() {
    let h = IocHarness::spawn_pva().expect("spawn PVA IOC");
    let val = h.pvget("TST:PVA:AI").expect("pvget AI");
    assert!(val.contains("2"));
}

#[test]
#[ignore = "requires softIocPVX (or softIocPVA) on PATH"]
fn harness_serves_the_tree_link_chain() {
    // epics-tui's PV Tree walks TREE:SUM -> TREE:SCALED -> TREE:RAW.
    let h = IocHarness::spawn_pva().expect("spawn PVA IOC");
    for (pv, link) in [
        ("TREE:SUM.INPA", "TREE:SCALED"),
        ("TREE:SCALED.INPA", "TREE:RAW"),
    ] {
        let got = h.pvget(pv).unwrap_or_else(|e| panic!("pvget {pv}: {e}"));
        assert!(got.contains(link), "{pv}: {got}");
    }
}
