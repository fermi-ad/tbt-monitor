//! The TBT event arm on the Delivery Ring page: one group per picked node
//! (its BPMs' POSITION and INTENSITY share the node's stamp), armed on a
//! reset event; frames pair with `$F6` injections by order within a burst.
//! Updates go to the feed and the arm the way `tick_at` hands them over.

use super::ops::test_util::{draw, key, live_page};
use super::DringDashboard;
use bpm_registry::dring::{bpm_at, bpm_pv, BPM_COUNT};
use bpm_registry::event_arm::{clock_pv, Mode, Status};
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 2026-11-30 23:14:07.537 UTC.
const T: i64 = 1_796_080_447_537_000_000;
/// A node's stamp after its `$F6` (111.6-112.3 ms on 2026-12-01; not fixed).
const LAG: i64 = 111_700_000;
/// `$F6` after its reset.
const F6_AFTER: i64 = 3_000_000;

fn at(ns: i64) -> Option<SystemTime> {
    Some(UNIX_EPOCH + Duration::from_nanos(ns as u64))
}

fn arrive(d: &mut DringDashboard, pv: &str, v: PvValue, stamp: Option<SystemTime>) {
    let s = &mut d.state;
    s.arm.observe(pv, &v, stamp, s.now);
    s.feed
        .ingest_stamped(pv, PvStatus::Connected, Some(v), stamp, s.now);
}

fn event(d: &mut DringDashboard, code: u8, t: i64) {
    let w = vec![(t / 1_000_000_000) as i32, (t % 1_000_000_000) as i32];
    arrive(d, &clock_pv(code), PvValue::LongArray(w), None);
}

/// Reset `code` at `t`, its `$F6` a few ms later.
fn inject(d: &mut DringDashboard, code: u8, t: i64) {
    event(d, code, t);
    event(d, 0xF6, t + F6_AFTER);
}

/// Both nodes' frames of the injection after reset `t`.
fn frames(d: &mut DringDashboard, t: i64, x: f64) {
    acq(d, "HP101", t + F6_AFTER + LAG, x);
    acq(d, "HP105", t + F6_AFTER + LAG + 400_000, x);
}

/// One acquisition of `bpm`'s node at stamp `t`, arrays filled with `x`.
fn acq(d: &mut DringDashboard, bpm: &str, t: i64, x: f64) {
    for leaf in ["POSITION", "INTENSITY"] {
        let v = if leaf == "POSITION" { x } else { 1500.0 };
        arrive(
            d,
            &bpm_pv(bpm, leaf),
            PvValue::DoubleArray(vec![v; 64]),
            at(t),
        );
    }
}

fn index(bpm: &str) -> usize {
    (0..BPM_COUNT).find(|i| bpm_at(*i) == bpm).unwrap()
}

/// TBT open on HP101 (digit10) and HP105 (digit11), armed `m`, planned.
fn armed(r: &Handle, m: Mode) -> DringDashboard {
    let mut d = live_page(r);
    d.state.open_tbt(index("HP101"), r);
    d.state.toggle_tbt(index("HP105"), r);
    d.state.arm.set_mode(m);
    // The page's clock at the events' epoch: a clock value more than 2 s
    // older than now is history, never a shot.
    d.state.now = T as f64 / 1e9;
    let now = d.state.now;
    d.state.tick_at(r, now);
    d
}

fn shown_pos(d: &DringDashboard, bpm: &str) -> Option<f64> {
    d.state
        .turns(index(bpm))
        .and_then(|t| t.position.first().copied())
}

fn tick(d: &mut DringDashboard, r: &Handle) {
    d.state.now += 0.05;
    let now = d.state.now;
    d.state.tick_at(r, now);
}

/// Past the burst's quiet time, so it closes.
fn settle(d: &mut DringDashboard, r: &Handle) {
    d.state.now += 0.6;
    let now = d.state.now;
    d.state.tick_at(r, now);
}

#[test]
fn dr_live_takes_the_reset_acquisition() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Live);
    assert_eq!(
        d.state.arm.code, 0x9A,
        "defaults to the reset that fires today"
    );
    assert!(d.state.feed.subscribed(&clock_pv(0x9A)));
    assert!(d.state.feed.subscribed(&clock_pv(0xF6)));
    // A soft trigger's frames (no $F6): never shown.
    acq(&mut d, "HP101", T - 5_000_000_000, 7.0);
    acq(&mut d, "HP105", T - 5_000_000_000 + 300_000, 7.0);
    settle(&mut d, &r);
    assert_eq!(shown_pos(&d, "HP101"), None);
    inject(&mut d, 0x9A, T);
    frames(&mut d, T, 2.0);
    tick(&mut d, &r);
    assert_eq!(shown_pos(&d, "HP101"), None, "the burst is still open");
    settle(&mut d, &r);
    assert_eq!(shown_pos(&d, "HP101"), Some(2.0));
    assert_eq!(shown_pos(&d, "HP105"), Some(2.0));
    assert_eq!(
        d.state.arm.text("nodes"),
        "$9A 23:14:07.537 UTC \u{b7} 2/2 nodes"
    );
}

#[test]
fn dr_pairs_the_reset_injection_by_order() {
    // $9A then $9B 30 ms later: each frame lands after both injections.
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Live);
    d.state.arm.set_code(0x9B);
    tick(&mut d, &r);
    let t9b = T + 30_000_000;
    inject(&mut d, 0x9A, T);
    inject(&mut d, 0x9B, t9b);
    frames(&mut d, T, 1.0);
    frames(&mut d, t9b, 2.0);
    settle(&mut d, &r);
    assert_eq!(shown_pos(&d, "HP101"), Some(2.0));
    assert_eq!(shown_pos(&d, "HP105"), Some(2.0));
}

#[test]
fn dr_no_trigger_clock_says_no_clock() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Live);
    event(&mut d, 0x9A, T);
    tick(&mut d, &r);
    assert_eq!(d.state.arm.status, Status::NoClock, "RT:F6 never connected");
}

#[test]
fn dr_other_event_warns() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Live);
    assert!(!d.state.arm.text("nodes").contains("reset"));
    d.state.arm.set_code(0x1D);
    tick(&mut d, &r);
    assert!(
        d.state.arm.text("nodes").ends_with("not a DR reset event"),
        "{}",
        d.state.arm.text("nodes")
    );
}

#[test]
fn dr_off_unchanged() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Off);
    assert!(!d.state.feed.subscribed(&clock_pv(0xF6)));
    assert!(!d.state.feed.subscribed(&clock_pv(0x9A)));
    acq(&mut d, "HP101", T, 3.0);
    tick(&mut d, &r);
    assert_eq!(shown_pos(&d, "HP101"), Some(3.0), "newest, as before");
}

#[test]
fn dr_chip_row_fits_80_cols() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Live);
    inject(&mut d, 0x9A, T);
    frames(&mut d, T, 2.0);
    settle(&mut d, &r);
    assert!(matches!(d.state.arm.status, Status::Shown { .. }));
    let rows = draw(&mut d, 80, 24);
    let y = rows
        .iter()
        .position(|r| r.contains(" [9A] "))
        .unwrap_or_else(|| panic!("{}", rows.join("\n")));
    for m in ["Off", "Single", "Live"] {
        assert!(rows[y].contains(m), "{m}: {}", rows[y]);
    }
    assert!(
        rows.iter()
            .any(|r| r.contains("$9A 23:14:07.537 UTC \u{b7} 2/2 nodes")),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn dr_keys_cycle_and_enter_the_event() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Off);
    d.handle_event(&key(KeyCode::Char('a')), &r);
    assert_eq!(d.state.arm.mode, Mode::Single);
    d.handle_event(&key(KeyCode::Char('A')), &r);
    assert!(d.wants_text());
    for c in ['1', 'd'] {
        d.handle_event(&key(KeyCode::Char(c)), &r);
    }
    d.handle_event(&key(KeyCode::Enter), &r);
    assert_eq!(d.state.arm.code, 0x1D);
    assert!(!d.wants_text());
}

#[test]
fn dr_table_and_stem_name_the_event() {
    use super::ops::copy::{export_stem, main_table};
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Live);
    inject(&mut d, 0x9A, T);
    frames(&mut d, T, 2.0);
    settle(&mut d, &r);
    draw(&mut d, 140, 40);
    let t = main_table(&d.state);
    assert_eq!(t.headers[..3], ["event", "event_utc", "turn"]);
    assert!(!t.rows.is_empty());
    for row in &t.rows {
        assert_eq!(row[..2], ["$9A", "2026-11-30T23:14:07.537Z"]);
    }
    assert!(export_stem(&d.state).ends_with("-ev9A"));
}

#[test]
fn dr_event_box_closes_when_the_view_changes() {
    let r = Registry::spawn();
    let mut d = armed(&r, Mode::Off);
    d.handle_event(&key(KeyCode::Char('A')), &r);
    assert!(d.wants_text());
    d.state.show_view(super::state::View::Overview, &r);
    assert!(!d.wants_text(), "no box on the Overview to type into");
}
