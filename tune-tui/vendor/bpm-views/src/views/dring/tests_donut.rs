//! The 3D view on the Delivery Ring page: the `3D` chip and `D` open it,
//! orbits stack per orbit name while Live (a pause holds them), the closed
//! orbit is watched only while the view is on, the mean stands in calmly
//! when it is not there. Copy / Export, the boxes and the no-write proof
//! are `tests_donut_ops.rs`.

use super::ops::test_util::{
    click_at, draw, draw_buf, find_from, find_in, key, live_page, rows_of,
};
use super::state::View;
use super::DringDashboard;
use crate::theme;
use bpm_registry::dring::orbit::OrbitType;
use bpm_registry::dring::{orbit_pv, BPM_COUNT};
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

const CLOSED: &str = "DR:BPM:ORBIT:CLOSED_LAST:POSITION";

pub(super) fn press(d: &mut DringDashboard, r: &Handle, c: KeyCode) {
    d.handle_event(&key(c), r);
}

/// FLASH orbit `k`: its own positions and event time, settled (the quiet
/// tick after it pushes it).
pub(super) fn feed3(d: &mut DringDashboard, r: &Handle, k: usize) {
    let s = &mut d.state;
    let name = s.orbit.name();
    let now = s.now;
    let p: Vec<f64> = (0..BPM_COUNT)
        .map(|i| 0.01 * k as f64 + 0.02 * (i % 7) as f64)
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

/// A live page on the 3D view (call it in the pixel tier), with orbits `1..=n` fed.
pub(super) fn donut_page(r: &Handle, n: usize) -> DringDashboard {
    let mut d = live_page(r);
    press(&mut d, r, KeyCode::Char('D'));
    for k in 1..=n {
        feed3(&mut d, r, k);
    }
    d
}

pub(super) fn any(rows: &[String], s: &str) -> bool {
    rows.iter().any(|r| r.contains(s))
}

#[test]
fn the_3d_chip_and_key_open_the_view() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let rows = draw(&mut d, 80, 24);
    let at = find_in(&rows, 0, " 3D ").unwrap_or_else(|| panic!("{}", rows[0]));
    click_at(&mut d, &r, at);
    assert_eq!(d.state.view, View::Donut);
    let rows = draw(&mut d, 80, 24);
    assert!(
        rows[3].starts_with("3D orbits \u{b7} FLASH_LAST"),
        "{}",
        rows[3]
    );
    press(&mut d, &r, KeyCode::Char('D'));
    assert_eq!(d.state.view, View::Overview, "D goes back");
    // `3` is not the 3D key (R9: `D` on both pages); it does what it did
    // before the 3D view: nothing on this page.
    press(&mut d, &r, KeyCode::Char('3'));
    assert_eq!(d.state.view, View::Overview, "3 opens nothing");
    d.state.show_view(View::Tbt, &r);
    press(&mut d, &r, KeyCode::Char('D'));
    assert_eq!(d.state.view, View::Donut);
    press(&mut d, &r, KeyCode::Esc);
    assert_eq!(
        d.state.view,
        View::Tbt,
        "Esc goes back to where it came from"
    );
}

#[test]
fn orbits_stack_while_live() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 5);
    assert_eq!(d.state.donut_avail(), 5);
    let rows = draw(&mut d, 80, 24);
    assert!(any(&rows, "5 / 5"), "{}", rows.join("\n"));
    feed3(&mut d, &r, 5);
    assert_eq!(
        d.state.donut_avail(),
        5,
        "the same orbit again is not a new one"
    );
}

#[test]
fn pause_freezes_the_stack() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 5);
    press(&mut d, &r, KeyCode::Char('p'));
    assert!(d.state.ops.live.is_paused());
    for k in 6..=8 {
        feed3(&mut d, &r, k);
    }
    assert_eq!(d.state.donut_avail(), 5, "paused: nothing pushed");
    press(&mut d, &r, KeyCode::Home);
    let rows = draw(&mut d, 80, 24);
    assert!(
        any(&rows, "1 / 5"),
        "the slider still moves:\n{}",
        rows.join("\n")
    );
    press(&mut d, &r, KeyCode::Char('p'));
    assert!(!d.state.ops.live.is_paused());
    feed3(&mut d, &r, 9);
    assert_eq!(d.state.donut_avail(), 6, "Live: the next orbit pushes");
    let input = d.state.donut_input();
    let newest = input.orbits.last().unwrap().stamp;
    assert!((newest - (1.8e9 + 9.0)).abs() < 1e-3, "{newest}");
}

#[test]
fn source_switch_clears_stack() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 5);
    d.state.set_type(OrbitType::Closed, &r);
    assert_eq!(d.state.view, View::Donut);
    assert_eq!(d.state.donut_avail(), 0);
    let rows = draw(&mut d, 80, 24);
    assert!(any(&rows, "no orbits yet"), "{}", rows.join("\n"));
    assert!(
        any(&rows, "CLOSED_LAST \u{b7} no reference yet"),
        "{}",
        rows[3]
    );
    d.state.set_type(OrbitType::Flash, &r);
    assert_eq!(d.state.donut_avail(), 5, "FLASH keeps its own");
}

#[test]
fn closed_reference_is_subscribed_only_on_the_view() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    assert!(!d.state.feed.subscribed(CLOSED));
    press(&mut d, &r, KeyCode::Char('D'));
    assert!(d.state.feed.subscribed(CLOSED), "on the view, FLASH");
    d.state.set_type(OrbitType::Display, &r);
    assert!(!d.state.feed.subscribed(CLOSED), "DISPLAY has no event");
    d.state.set_type(OrbitType::Flash, &r);
    assert!(d.state.feed.subscribed(CLOSED));
    press(&mut d, &r, KeyCode::Char('D'));
    assert!(!d.state.feed.subscribed(CLOSED), "off the view");
}

#[test]
fn a_served_closed_orbit_is_the_reference() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 3);
    let now = d.state.now;
    let v = PvValue::DoubleArray(vec![0.01; BPM_COUNT]);
    d.state
        .feed
        .ingest(CLOSED, PvStatus::Connected, Some(v), now);
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 80, 24);
    assert!(
        rows[3].contains("against closed orbit CLOSED_LAST"),
        "{}",
        rows[3]
    );
    assert!(any(&rows, "ref: closed CLOSED_LAST"), "{}", rows.join("\n"));
    // Lost: the mean stands in, said plainly.
    d.state
        .feed
        .ingest(CLOSED, PvStatus::Disconnected, None, now);
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 80, 24);
    assert!(any(&rows, "ref: mean of 3"), "{}", rows.join("\n"));
}

#[test]
fn donut_with_no_orbits_is_calm() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 0);
    let buf = draw_buf(&mut d, 80, 24);
    let rows = rows_of(&buf);
    // One past the match's first cell, in cells (not bytes).
    let (x, y) = find_from(&rows, 3, "no orbits yet");
    assert_eq!(buf[(x - 1, y)].fg, theme::DIM, "dim");
    for yy in 3..24u16 {
        for xx in 0..80u16 {
            let c = &buf[(xx, yy)];
            assert!(
                c.fg != theme::ALERT && c.bg != theme::ALERT,
                "{xx},{yy}: {}",
                rows[usize::from(yy)]
            );
        }
    }
}

#[test]
fn mean_reference_when_closed_is_off() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 3);
    let rows = draw(&mut d, 80, 24);
    assert!(any(&rows, "ref: mean of 3"), "{}", rows.join("\n"));
    assert!(
        rows[3].contains("(CLOSED_LAST not available)"),
        "{}",
        rows[3]
    );
}
