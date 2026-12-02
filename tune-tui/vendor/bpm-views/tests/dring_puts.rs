//! The Delivery Ring write path against a real PVA server on loopback, since no
//! write reaches the real IOC without the user's go: each array type the page
//! writes, and the readback that confirms it. Runs with the suite's `--include-ignored`.

use bpm_registry::dring::array_edit::Element;
use bpm_views::views::dring::feed::Feed;
use bpm_views::views::dring::writes::{array_value, Confirm, Plan, Writes};
use pv_registry::{Handle, Registry};
use std::time::{Duration, Instant};
mod common;
use common::IocHarness;

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

/// Sends and pumps until the batch ends; returns whether its readback confirmed it.
fn write_and_wait(
    reg: &Handle,
    feed: &mut Feed,
    pv: &str,
    element: Element,
    v: Vec<f64>,
) -> String {
    feed.apply_plan(reg, &[pv.to_string()]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while feed.sample(pv).map_or(true, |s| s.array().is_none()) && Instant::now() < deadline {
        feed.drain(now());
        std::thread::sleep(Duration::from_millis(20));
    }
    let plan = Plan {
        name: pv.into(),
        pv: pv.into(),
        value: array_value(element, &v),
        confirm: Confirm::Array {
            pv: pv.into(),
            element,
            written: v,
        },
        window: 8.0,
    };
    let mut w = Writes::new();
    assert!(w.begin(reg, "x".into(), "array", vec![plan], feed, now()));
    while w.busy() {
        feed.drain(now());
        w.poll(feed, now());
        std::thread::sleep(Duration::from_millis(20));
    }
    w.latest().unwrap().summary()
}

#[test]
#[ignore]
fn every_array_type_the_page_writes_lands_and_is_confirmed() {
    let h = IocHarness::spawn_pva().unwrap();
    std::env::set_var(
        "EPICS_PVA_NAME_SERVERS",
        format!("127.0.0.1:{}", h.pva_port()),
    );
    std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
    std::env::set_var("EPICS_PVA_ADDR_LIST", "");
    let reg = Registry::spawn();
    let mut feed = Feed::new();

    // GAIN: float32, and a value float32 cannot hold exactly.
    let gains = vec![0.1, 1.5, 2.0, 1.0, 1.0, 1.0, 1.0, 1.0];
    let s = write_and_wait(&reg, &mut feed, "TST:PVA:WAVEF", Element::F32, gains);
    assert!(s.contains("1 ok"), "{s}");

    // DELAY: int32, negative included.
    let delays = vec![-5.0, 0.0, 7.0, 2147483647.0, -2147483648.0, 0.0, 0.0, 0.0];
    let s = write_and_wait(
        &reg,
        &mut feed,
        "TST:PVA:WAVEL",
        Element::I32,
        delays.clone(),
    );
    assert!(s.contains("1 ok"), "{s}");
    assert_eq!(feed.array("TST:PVA:WAVEL").unwrap(), &delays[..]);

    // Closed-orbit windows: uint32, small and above i32::MAX.
    let small = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    let s = write_and_wait(
        &reg,
        &mut feed,
        "TST:PVA:WAVEU",
        Element::U32,
        small.clone(),
    );
    assert!(s.contains("1 ok"), "{s}");
    assert_eq!(feed.array("TST:PVA:WAVEU").unwrap(), &small[..]);
    let big = vec![4294967295.0, 3000000000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let s = write_and_wait(&reg, &mut feed, "TST:PVA:WAVEU", Element::U32, big.clone());
    assert!(s.contains("1 ok"), "{s}");
    assert_eq!(feed.array("TST:PVA:WAVEU").unwrap(), &big[..]);
}
