use super::*;
use std::sync::Arc;

/// 2026-11-30 23:14:07.537 UTC.
const T: Ns = 1_796_080_447_537_000_000;
const MS: Ns = 1_000_000;
/// The old server's stamp: arrival, 42.93 ms after the header's instant.
const LATE: Ns = 42_930_000;

fn header_bytes(t: Ns) -> Vec<u8> {
    let mut b = vec![0u8; 24];
    b[8..12].copy_from_slice(&((t / 1_000_000_000) as u32).to_le_bytes());
    b[12..16].copy_from_slice(&((t % 1_000_000_000) as u32).to_le_bytes());
    b
}

fn v(x: f64) -> Arc<Vec<f64>> {
    Arc::new(vec![x; 4])
}

fn group(name: &str, arrays: &[&str], header: Option<&str>) -> Group {
    Group {
        name: name.into(),
        arrays: arrays.iter().map(|s| s.to_string()).collect(),
        header_pv: header.map(str::to_string),
    }
}

fn card21() -> Group {
    group("digit21", &["HP21L:POS", "VP21L:POS"], Some("HPST21L:TBT"))
}

fn card23() -> Group {
    group("digit23", &["VP23S:POS"], Some("VPST23S:TBT"))
}

/// One card's shot with header instant `h`, stamped `h + late`.
fn feed(m: &mut Matcher, g: &Group, h: Ns, late: Ns, now: f64) {
    let s = h + late;
    for a in &g.arrays {
        m.on_array(a, s, v(h as f64), now);
    }
    m.on_header(g.header_pv.as_deref().unwrap(), s, h, now);
}

fn shots(o: &[Outcome]) -> Vec<&Shot> {
    o.iter()
        .filter_map(|x| match x {
            Outcome::Shot(s) => Some(s),
            Outcome::Incomplete => None,
        })
        .collect()
}

fn incompletes(o: &[Outcome]) -> usize {
    o.iter()
        .filter(|x| matches!(x, Outcome::Incomplete))
        .count()
}

#[test]
fn clock_pv_is_two_upper_hex() {
    assert_eq!(clock_pv(0x1d), "EPICS_REDIS_TCLK:RT:1D");
    assert_eq!(clock_pv(0x0c), "EPICS_REDIS_TCLK:RT:0C");
    for s in ["1D", "$1d", "0x1D", "1d", " 1D "] {
        assert_eq!(parse_code(s), Some(0x1d), "{s:?}");
    }
    assert_eq!(parse_code("c"), Some(0x0c));
    for s in ["", "1DD", "G1", "$", "0x"] {
        assert_eq!(parse_code(s), None, "{s:?}");
    }
}

#[test]
fn clock_and_header_times_decode() {
    assert_eq!(clock_time(&[1_796_080_447, 537_000_000]), Some(T));
    assert_eq!(clock_time(&[1_796_080_447]), None);
    assert_eq!(clock_time(&[1, 1_000_000_000]), None);
    assert_eq!(header_time(&header_bytes(T)), Some(T));
    assert_eq!(header_time(&header_bytes(T)[..15]), None);
    assert_eq!(utc_hms_ms(T), "23:14:07.537");
    assert_eq!(utc_date_time_ms(T), "2026-11-30T23:14:07.537Z");
}

#[test]
fn booster_cycle_matches_reset_event() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T - 350_000);
    feed(&mut m, &card21(), T, LATE, 0.0);
    let o = m.poll(0.0);
    let s = shots(&o);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].event, T - 350_000);
    assert_eq!(s[0].instant, T);
    assert_eq!(s[0].groups, 1);
    assert_eq!(s[0].arrays.len(), 2);
    assert_eq!(s[0].arrays["VP21L:POS"][0], T as f64);
}

#[test]
fn event_late_in_cycle_matches() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T + 60 * MS);
    feed(&mut m, &card21(), T, LATE, 0.0);
    assert_eq!(shots(&m.poll(0.0)).len(), 1);
}

#[test]
fn event_next_cycle_does_not() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T + 64_700_000);
    m.on_event(T - 3 * MS);
    feed(&mut m, &card21(), T, LATE, 0.0);
    let o = m.poll(1.0);
    assert!(shots(&o).is_empty());
    assert_eq!(incompletes(&o), 0);
}

#[test]
fn next_cycles_reset_belongs_to_the_next_cycle() {
    // The next reset lands 66.3 ms after this header (header 0.35 ms after
    // its reset): it must not make this cycle a $1D one.
    let cycle = 66_666_667;
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T + cycle - 350_000);
    feed(&mut m, &card21(), T, LATE, 0.0);
    feed(&mut m, &card21(), T + cycle, LATE, 0.0);
    let o = m.poll(0.0);
    let s = shots(&o);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].instant, T + cycle);
}

#[test]
fn late_event_matches_within_grace() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    feed(&mut m, &card21(), T, LATE, 0.0);
    assert!(m.poll(0.1).is_empty(), "waits for the event");
    m.on_event(T + 20 * MS);
    let o = m.poll(0.2);
    assert_eq!(shots(&o)[0].event, T + 20 * MS);
}

#[test]
fn no_event_drops_silently() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    feed(&mut m, &card21(), T, LATE, 0.0);
    assert!(m.poll(0.3).is_empty());
    assert_eq!(m.held().1, 0, "the shot is gone");
}

#[test]
fn cards_must_agree_within_1ms() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21(), card23()]);
    m.on_event(T - 350_000);
    feed(&mut m, &card21(), T, LATE, 0.0);
    feed(&mut m, &card23(), T + 800_000, LATE + 3 * MS, 0.0);
    let o = m.poll(0.0);
    assert_eq!(shots(&o).len(), 1);
    assert_eq!(shots(&o)[0].groups, 2);
    assert_eq!(shots(&o)[0].arrays.len(), 3);

    let mut m = Matcher::new(BOOSTER_RULE, vec![card21(), card23()]);
    m.on_event(T - 350_000);
    feed(&mut m, &card21(), T, LATE, 0.0);
    feed(&mut m, &card23(), T + 1_200_000, LATE, 0.0);
    assert!(m.poll(0.1).is_empty(), "waits for the other card");
    let o = m.poll(0.3);
    assert!(shots(&o).is_empty());
    assert_eq!(incompletes(&o), 1);
}

#[test]
fn missing_array_is_incomplete() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T - 350_000);
    m.on_array("HP21L:POS", T + LATE, v(1.0), 0.0);
    m.on_header("HPST21L:TBT", T + LATE, T, 0.0);
    assert!(m.poll(0.1).is_empty());
    let o = m.poll(0.3);
    assert_eq!(incompletes(&o), 1);
    assert!(shots(&o).is_empty());
}

#[test]
fn new_server_stamps_match_too() {
    // After the server change the stamp IS the header time.
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T - 350_000);
    feed(&mut m, &card21(), T, 0, 0.0);
    assert_eq!(shots(&m.poll(0.0)).len(), 1);
}

#[test]
fn mixed_header_never_completes() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    m.on_event(T - 350_000);
    feed(&mut m, &card21(), T, 10 * MS, 0.0);
    assert!(shots(&m.poll(0.0)).is_empty());
    assert!(shots(&m.poll(0.3)).is_empty());
}

#[test]
fn old_entries_are_pruned() {
    let mut m = Matcher::new(BOOSTER_RULE, vec![card21()]);
    let cycle = 66_666_667;
    for k in 0..45 {
        let h = T + k * cycle;
        let now = k as f64 / 15.0;
        m.on_event(h - 350_000);
        // only one array: never complete, so each ages out
        m.on_array("HP21L:POS", h + LATE, v(1.0), now);
        m.on_header("HPST21L:TBT", h + LATE, h, now);
        m.poll(now);
    }
    let (events, held) = m.held();
    assert!(events <= 31, "events {events}");
    assert!(held <= 6, "group-shots {held}");
}

#[path = "event_arm_burst_tests.rs"]
mod burst;
