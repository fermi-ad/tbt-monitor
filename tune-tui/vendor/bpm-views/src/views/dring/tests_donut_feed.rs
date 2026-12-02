//! How orbits reach the 3D view's stacks: POSITION and EVENT_TIME settling
//! on separate ticks in either order make one orbit each, with its own
//! positions and stamp; an event orbit waits for its event time; another
//! event has its own closed orbit and its own stack. And the references
//! the title names: a captured one under Δ, none yet under one orbit.

use super::ops::test_util::{draw, draw_buf, find_from, live_page, rows_of};
use super::tests_donut::{donut_page, feed3, press};
use crate::theme;
use crate::widgets::donut;
use bpm_registry::dring::{orbit_pv, BPM_COUNT};
use bpm_registry::orbit3d::{mean_ref, plane_stats};
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

fn ingest(d: &mut super::DringDashboard, leaf: &str, v: PvValue) {
    let s = &mut d.state;
    let pv = orbit_pv(&s.orbit.name(), leaf);
    let now = s.now;
    s.feed.ingest(&pv, PvStatus::Connected, Some(v), now);
}

fn tick(d: &mut super::DringDashboard, r: &Handle) {
    let now = d.state.now;
    d.state.tick_at(r, now);
}

fn positions(k: usize) -> Vec<f64> {
    (0..BPM_COUNT)
        .map(|i| 0.1 * k as f64 + 0.001 * i as f64)
        .collect()
}

#[test]
fn split_arrivals_make_one_orbit_each_in_either_order() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    press(&mut d, &r, KeyCode::Char('D'));
    tick(&mut d, &r);
    let base = d.state.donut_avail();
    assert_eq!(base, 1, "live_page's orbit, once settled");
    for (k, pos_first) in [(1, true), (2, false), (3, true), (4, false), (5, false)] {
        let pos = PvValue::DoubleArray(positions(k));
        let ev = PvValue::Double(1.8e18 + k as f64 * 1e9);
        let (a, b) = if pos_first {
            (("POSITION", pos), ("EVENT_TIME", ev))
        } else {
            (("EVENT_TIME", ev), ("POSITION", pos))
        };
        ingest(&mut d, a.0, a.1);
        tick(&mut d, &r);
        tick(&mut d, &r);
        ingest(&mut d, b.0, b.1);
        tick(&mut d, &r);
        tick(&mut d, &r);
        let at = format!("orbit {k}, positions first {pos_first}");
        assert_eq!(d.state.donut_avail(), base + k, "{at}");
        let input = d.state.donut_input();
        let newest = input.orbits.last().unwrap();
        assert_eq!(newest.h[0], 0.1 * k as f64, "its own positions, {at}");
        let want = 1.8e9 + k as f64;
        assert!(
            (newest.stamp - want).abs() < 1e-3,
            "its own stamp, {at}: {}",
            newest.stamp
        );
    }
    // An event orbit with no event time yet is not pushed.
    ingest(&mut d, "EVENT_TIME", PvValue::Double(0.0));
    ingest(&mut d, "POSITION", PvValue::DoubleArray(positions(9)));
    tick(&mut d, &r);
    tick(&mut d, &r);
    assert_eq!(d.state.donut_avail(), base + 5, "waits for EVENT_TIME");
}

#[test]
fn another_event_has_its_own_closed_orbit_and_stack() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 3);
    let closed = |e: &str| orbit_pv(&format!("CLOSED_{e}"), "POSITION");
    assert!(d.state.feed.subscribed(&closed("LAST")));
    d.state.set_event("9A", &r);
    assert_eq!(d.state.orbit.name(), "FLASH_9A");
    assert!(d.state.feed.subscribed(&closed("9A")));
    assert!(!d.state.feed.subscribed(&closed("LAST")));
    assert_eq!(d.state.donut_avail(), 0, "FLASH_9A starts empty");
    for k in 1..=2 {
        feed3(&mut d, &r, k);
    }
    assert_eq!(d.state.donut_avail(), 2);
    d.state.set_event("LAST", &r);
    assert_eq!(d.state.donut_avail(), 3, "FLASH_LAST keeps its own");
    d.state.set_event("9A", &r);
    assert_eq!(d.state.donut_avail(), 2, "and FLASH_9A its own");
}

#[test]
fn delta_measures_from_the_captured_reference() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 0);
    press(&mut d, &r, KeyCode::Char('R'));
    let reference = d.state.orbit.reference().expect("captured").clone();
    for k in 1..=3 {
        feed3(&mut d, &r, k);
    }
    press(&mut d, &r, KeyCode::Char('d'));
    assert!(d.state.orbit.delta_mode);
    let rows = draw(&mut d, 120, 30);
    let label = format!(
        "FLASH_LAST {} UTC",
        bpm_registry::dring::status::fmt_clock_utc(reference.captured_at)
    );
    let title = format!("against reference {label} (\u{394})");
    assert!(rows[3].contains(&title), "{}", rows[3]);
    let all = rows.join("\n");
    assert!(all.contains(&format!("ref: loaded {label}")), "{all}");
    let input = d.state.donut_input();
    let st = &d.state.donut.st;
    let shown = st.shown(&input.orbits);
    assert_eq!(shown.len(), 3);
    for vertical in [false, true] {
        let indices = if vertical {
            input.v_ring_index
        } else {
            input.h_ring_index
        };
        let plane: Vec<_> = indices.iter().map(|&i| reference.position[i]).collect();
        let want = plane_stats(&shown, &plane, vertical, st.tol);
        assert_eq!(
            donut::stats(st, &input, vertical),
            want,
            "from the 3-D ring indices"
        );
        let mean = plane_stats(&shown, &mean_ref(&shown, vertical), vertical, st.tol);
        assert_ne!(want, mean, "not the mean");
    }
}

#[test]
fn one_orbit_under_a_mean_is_no_reference_yet() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 1);
    let buf = draw_buf(&mut d, 80, 24);
    let rows = rows_of(&buf);
    assert!(
        rows[3].contains("FLASH_LAST \u{b7} no reference yet (a mean needs 2 orbits)"),
        "{}",
        rows[3]
    );
    let (x, y) = find_from(&rows, 3, "no reference yet");
    assert_eq!(buf[(x - 1, y)].fg, theme::DIM, "dim, not an alarm");
    feed3(&mut d, &r, 2);
    let rows = draw(&mut d, 80, 24);
    assert!(rows[3].contains("against their mean"), "{}", rows[3]);
}
