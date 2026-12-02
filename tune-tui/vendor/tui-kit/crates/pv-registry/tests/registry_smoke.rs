use pv_registry::*;
use std::time::Duration;
use test_support::IocHarness;

fn pva_env(h: &IocHarness) {
    std::env::set_var(
        "EPICS_PVA_NAME_SERVERS",
        format!("127.0.0.1:{}", h.pva_port()),
    );
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");
}

#[test]
#[ignore]
fn subscribe_emits_initial_value() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let reg = Registry::spawn();
    let rx = reg.subscribe(PvKey::new("TST:PVA:AI"));
    let upd = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(upd.status, PvStatus::Connected);
    matches!(upd.value, Some(PvValue::Double(_)));
}

#[test]
#[ignore]
fn fanout_two_subscribers_same_pv() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let reg = Registry::spawn();
    let rx1 = reg.subscribe(PvKey::new("TST:PVA:AO"));
    let _initial = rx1.recv_timeout(Duration::from_secs(3)).unwrap();

    // Second subscriber should receive the cached last_update right away.
    let rx2 = reg.subscribe(PvKey::new("TST:PVA:AO"));
    let upd2 = rx2.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(upd2.status, PvStatus::Connected);

    // Both subscribers should see a fresh update after pvput.
    h.pvput("TST:PVA:AO", "3.0").unwrap();
    let _u1 = rx1.recv_timeout(Duration::from_secs(3)).unwrap();
    let _u2 = rx2.recv_timeout(Duration::from_secs(3)).unwrap();
}

#[test]
#[ignore]
fn put_round_trip_through_registry() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let reg = Registry::spawn();
    let ack = reg.put(PvKey::new("TST:PVA:AO"), PvValue::Double(15.5));
    let result = ack.recv_timeout(Duration::from_secs(5)).unwrap();
    result.unwrap();
    let got = h.pvget("TST:PVA:AO").unwrap();
    assert!(got.contains("15"), "got: {got}");
}

#[test]
#[ignore]
fn disconnect_then_reconnect() {
    // Use a fixed port so we can restart the IOC on the same address.
    let port = pick_test_port();
    let h = IocHarness::spawn_pva_on(port).unwrap();
    std::env::set_var("EPICS_PVA_NAME_SERVERS", format!("127.0.0.1:{port}"));
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");

    let reg = Registry::spawn();
    let rx = reg.subscribe(PvKey::new("TST:PVA:AI"));
    let initial = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(initial.status, PvStatus::Connected);

    drop(h); // kill the IOC

    // Within 10s we should observe a Disconnected status update.
    let mut saw_disconnect = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(u) = rx.recv_timeout(Duration::from_millis(500)) {
            if u.status == PvStatus::Disconnected {
                saw_disconnect = true;
                break;
            }
        }
    }
    assert!(saw_disconnect, "never observed Disconnected");

    // Bring the IOC back on the same port. The registry's per-PV thread
    // should reconnect and emit a fresh Connected update.
    let _h2 = IocHarness::spawn_pva_on(port).unwrap();
    let mut saw_reconnect = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if let Ok(u) = rx.recv_timeout(Duration::from_millis(500)) {
            if u.status == PvStatus::Connected {
                saw_reconnect = true;
                break;
            }
        }
    }
    assert!(saw_reconnect, "never observed Connected after reconnect");
}

/// Pick a port likely to be free, plus a small offset to reduce collision
/// with other tests running in the same process.
fn pick_test_port() -> u16 {
    use std::net::TcpListener;
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

#[test]
#[ignore]
fn dropping_subscription_unsubscribes_idle_pv() {
    let h = IocHarness::spawn_pva().unwrap();
    pva_env(&h);
    let reg = Registry::spawn();

    let key = PvKey::new("TST:PVA:AI");
    let sub = reg.subscribe(key.clone());
    let _initial = sub.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(
        reg.active_keys().contains(&key),
        "registry should know about the subscribed key"
    );

    drop(sub);
    // Give the registry a moment to process the Unsubscribe command.
    std::thread::sleep(Duration::from_millis(200));

    assert!(
        !reg.active_keys().contains(&key),
        "entry should be GC'd after the only Subscription is dropped, even though \
         the PV is idle (no further upstream updates trigger pump-time retain)"
    );
}
