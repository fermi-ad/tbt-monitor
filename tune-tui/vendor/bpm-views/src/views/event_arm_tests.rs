//! The shared arm's own rules: what it keeps, what it says.

use super::*;
use bpm_registry::event_arm::{Group, BOOSTER_RULE};
use std::time::Duration;

/// 2026-11-30 23:14:07.537 UTC.
const T: i64 = 1_796_080_447_537_000_000;
const CYCLE: i64 = 66_666_667;

fn armed() -> Arm {
    let mut a = Arm::new(0x1d, BOOSTER_RULE);
    let g = Group {
        name: "card".into(),
        arrays: vec!["A".into()],
        header_pv: None,
    };
    a.restart(vec![g], Vec::new());
    a.set_mode(Mode::Live);
    a
}

fn at(ns: i64) -> Option<SystemTime> {
    Some(UNIX_EPOCH + Duration::from_nanos(ns as u64))
}

fn event(a: &mut Arm, t: i64, now: f64) {
    let w = vec![(t / 1_000_000_000) as i32, (t % 1_000_000_000) as i32];
    a.observe(&clock_pv(0x1d), &PvValue::LongArray(w), None, now);
}

fn array(a: &mut Arm, t: i64, now: f64) {
    a.observe("A", &PvValue::DoubleArray(vec![1.0; 8]), at(t), now);
}

#[test]
fn held_stays_bounded_without_clock() {
    let mut a = armed();
    for k in 0..300 {
        let now = k as f64 / 15.0;
        array(&mut a, T + k * CYCLE, now);
        assert!(!a.tick(now, false, false, 0));
    }
    let (_, shots) = a.kept();
    assert!(shots <= 10, "{shots} group-shots kept with the clock down");
}

#[test]
fn waiting_names_the_last_event_seen() {
    let mut a = armed();
    let now = T as f64 / 1e9;
    event(&mut a, T, now);
    a.tick(now, false, true, 0);
    // The clock stays connected but no $1D comes: say when the last was.
    for k in 1..=40 {
        let now = now + k as f64;
        array(&mut a, T + k * 1_000_000_000, now);
        a.tick(now, false, true, 0);
    }
    assert_eq!(
        a.text("cards"),
        "waiting for $1D \u{b7} last $1D 23:14:07.537 UTC"
    );
}

#[test]
fn shown_label_kept_through_a_transient() {
    let mut a = armed();
    event(&mut a, T - 350_000, 0.0);
    array(&mut a, T, 0.0);
    assert!(a.tick(0.0, false, true, 0));
    // The next $1D's shot never completes in time: said after the label.
    event(&mut a, T + CYCLE - 350_000, 0.1);
    a.tick(0.1, false, true, 3);
    assert_eq!(
        a.text("cards"),
        "$1D 23:14:07.536 UTC \u{b7} 1/1 cards \u{b7} missed updates"
    );
    a.tick(0.2, false, false, 3);
    assert_eq!(
        a.text("cards"),
        "$1D 23:14:07.536 UTC \u{b7} 1/1 cards \u{b7} no clock"
    );
    a.tick(0.3, false, true, 3);
    assert_eq!(a.text("cards"), "$1D 23:14:07.536 UTC \u{b7} 1/1 cards");
}

#[test]
fn drops_before_arming_are_not_missed_updates() {
    let mut a = Arm::new(0x1d, BOOSTER_RULE);
    a.set_mode(Mode::Live);
    a.tick(0.0, false, true, 40);
    assert_eq!(a.status, Status::Waiting);
    a.tick(0.1, false, true, 41);
    assert_eq!(a.status, Status::MissedUpdates);
    // Re-armed: counted from here again.
    a.set_mode(Mode::Single);
    a.tick(0.2, false, true, 41);
    assert_eq!(a.status, Status::Waiting);
}

fn clock(a: &mut Arm, code: u8, t: i64, now: f64) {
    let w = vec![(t / 1_000_000_000) as i32, (t % 1_000_000_000) as i32];
    a.observe(&clock_pv(code), &PvValue::LongArray(w), None, now);
}

#[test]
fn a_stale_clock_value_is_history_not_a_shot() {
    use bpm_registry::event_arm::{DR_DEFAULT_EVENT, DR_RULE};
    let mut a = Arm::new(DR_DEFAULT_EVENT, DR_RULE);
    let g = Group {
        name: "node".into(),
        arrays: vec!["A".into()],
        header_pv: None,
    };
    a.restart(vec![g], Vec::new());
    a.set_mode(Mode::Single);
    // Arming subscribes the clock again: the gateway sends the last $9A and
    // $F6, minutes old, with no frames to follow (seen live 2026-12-01).
    let now = T as f64 / 1e9 + 240.0;
    clock(&mut a, 0x9a, T, now);
    clock(&mut a, 0xf6, T + 8_000_000, now);
    for k in 0..=40 {
        a.tick(now + k as f64 * 0.1, false, true, 0);
    }
    assert_eq!(
        a.text("nodes"),
        "waiting for $9A \u{b7} last $9A 23:14:07.537 UTC"
    );
}
