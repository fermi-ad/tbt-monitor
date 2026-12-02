//! The Delivery Ring 3D view opened while paused (its closed orbit read
//! once, when it arrives, then held) and its auto scale refitting on an
//! orbit switch (a set scale stays).

use super::ops::test_util::{draw, live_page};
use super::state::View;
use super::tests_donut::{any, donut_page, press};
use super::DringDashboard;
use bpm_registry::dring::orbit::OrbitType;
use bpm_registry::dring::{orbit_pv, BPM_COUNT};
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

const CLOSED: &str = "DR:BPM:ORBIT:CLOSED_LAST:POSITION";

fn closed(d: &mut DringDashboard, r: &Handle, mm: f64) {
    let now = d.state.now;
    let v = PvValue::DoubleArray(vec![mm; BPM_COUNT]);
    d.state
        .feed
        .ingest(CLOSED, PvStatus::Connected, Some(v), now);
    d.state.tick_at(r, now);
}

#[test]
fn opened_while_paused_the_closed_orbit_is_read_once_then_held() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    press(&mut d, &r, KeyCode::Char('p'));
    assert!(d.state.ops.live.is_paused());
    press(&mut d, &r, KeyCode::Char('D'));
    assert_eq!(d.state.view, View::Donut);
    assert!(d.state.feed.subscribed(CLOSED), "watched on the view");
    closed(&mut d, &r, 0.01);
    let c = d
        .state
        .donut
        .closed
        .clone()
        .expect("read once while paused");
    assert_eq!(c.name, "CLOSED_LAST");
    let rows = draw(&mut d, 80, 24);
    assert!(
        rows[3].contains("against closed orbit CLOSED_LAST"),
        "{}",
        rows[3]
    );
    assert!(!any(&rows, "not available"), "{}", rows.join("\n"));
    // A later closed orbit, still paused: the one read is held.
    closed(&mut d, &r, 0.5);
    let dbg = |x: Option<&super::donut::ClosedRef>| format!("{x:?}");
    assert_eq!(
        dbg(d.state.donut.closed.as_ref()),
        dbg(Some(&c)),
        "held while paused"
    );
    // Live again: it follows.
    press(&mut d, &r, KeyCode::Char('p'));
    closed(&mut d, &r, 0.7);
    assert_ne!(dbg(d.state.donut.closed.as_ref()), dbg(Some(&c)));
}

/// Orbit `k` of the orbit shown, every BPM at `mm` times `k`, settled.
fn feed_mm(d: &mut DringDashboard, r: &Handle, k: usize, mm: f64) {
    let s = &mut d.state;
    let (name, now) = (s.orbit.name(), s.now);
    let p: Vec<f64> = (0..BPM_COUNT)
        .map(|i| mm * k as f64 + 1e-3 * i as f64)
        .collect();
    let mut set = |leaf: &str, v| {
        s.feed
            .ingest(&orbit_pv(&name, leaf), PvStatus::Connected, Some(v), now)
    };
    set("POSITION", PvValue::DoubleArray(p));
    set("EVENT_TIME", PvValue::Double(1.8e18 + k as f64 * 1e9));
    d.state.tick_at(r, now);
    d.state.tick_at(r, now);
}

fn span(d: &DringDashboard) -> f64 {
    let r = d.state.donut.st.scale.range().expect("a range");
    r[1] - r[0]
}

#[test]
fn an_orbit_switch_refits_the_auto_scale_and_keeps_a_set_one() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 0);
    for k in 1..=3 {
        feed_mm(&mut d, &r, k, 3.0);
    }
    draw(&mut d, 120, 30);
    let big = span(&d);
    d.state.set_type(OrbitType::Closed, &r);
    for k in 1..=3 {
        feed_mm(&mut d, &r, k, 0.1);
    }
    draw(&mut d, 120, 30);
    assert!(span(&d) < big / 4.0, "refit: {} vs {big}", span(&d));
    // A set scale stays through a switch.
    d.state.donut.st.scale.set(0.0, 9.0).unwrap();
    d.state.set_type(OrbitType::Flash, &r);
    draw(&mut d, 120, 30);
    assert_eq!(d.state.donut.st.scale.range(), Some([0.0, 9.0]));
}
