//! The Delivery Ring's rule: frames paired to `$F6` injections by order,
//! never by lag; an injection is its reset's when the reset fired just
//! before it.

use super::*;

const LAG: Ns = 111_700_000;

fn node(n: &str) -> Group {
    group(n, &[&format!("{n}:POS"), &format!("{n}:INT")], None)
}

/// One acquisition of `n` stamped `s`, arrays filled with `x`.
fn frame(m: &mut Matcher, n: &str, s: Ns, x: f64, now: f64) {
    m.on_array(&format!("{n}:POS"), s, v(x), now);
    m.on_array(&format!("{n}:INT"), s, v(x), now);
}

fn pos(s: &Shot, n: &str) -> f64 {
    s.arrays[&format!("{n}:POS")][0]
}

fn two() -> Matcher {
    Matcher::new(DR_RULE, vec![node("a"), node("b")])
}

#[test]
fn dr_single_injection_at_any_lag() {
    for lag in [LAG, 400 * MS] {
        let mut m = two();
        m.on_event(T);
        m.on_trigger(T + 3 * MS, 0.0);
        frame(&mut m, "a", T + 3 * MS + lag, 1.0, 0.1);
        assert!(m.poll(0.3).is_empty(), "the burst is still open");
        // Node b's stamp 1.2 ms later, its arrays 0.6 s later.
        frame(&mut m, "b", T + 3 * MS + lag + 1_200_000, 1.0, 0.6);
        let o = m.poll(0.6);
        let s = shots(&o);
        assert_eq!(s.len(), 1, "lag {lag}: {o:?}");
        assert_eq!(s[0].event, T);
        assert_eq!(s[0].instant, T + 3 * MS + lag);
        assert_eq!(s[0].groups, 2);
    }
}

#[test]
fn dr_eight_spills_pair_by_order() {
    // Resets 30 ms apart, each with its $F6 3 ms later; every frame lands
    // 112 ms after its own $F6, i.e. after three later injections.
    let mut m = two();
    let reset = |k: i64| T + k * 30 * MS;
    m.on_event(reset(5)); // armed on the sixth reset ($9C of 96 97 98 9A 9B 9C 9D 9E)
    for k in 0..8 {
        m.on_trigger(reset(k) + 3 * MS, 0.0);
    }
    for k in 0..8 {
        for (n, d) in [("a", 0), ("b", 600_000)] {
            frame(&mut m, n, reset(k) + 3 * MS + LAG + d, k as f64, 0.2);
        }
    }
    let o = m.poll(0.6);
    let s = shots(&o);
    assert_eq!(s.len(), 1, "{o:?}");
    assert_eq!(s[0].event, reset(5));
    assert_eq!((pos(s[0], "a"), pos(s[0], "b")), (5.0, 5.0));
}

#[test]
fn dr_a_missing_frame_skips_the_shot() {
    let mut m = two();
    m.on_event(T);
    for k in 0..3 {
        m.on_trigger(T + 3 * MS + k * 50 * MS, 0.0);
        frame(&mut m, "a", T + 3 * MS + k * 50 * MS + LAG, k as f64, 0.1);
        if k != 1 {
            frame(&mut m, "b", T + 3 * MS + k * 50 * MS + LAG, k as f64, 0.1);
        }
    }
    assert!(m.poll(0.6).is_empty(), "waits for b's second frame");
    let o = m.poll(3.0);
    assert!(shots(&o).is_empty(), "never guessed: {o:?}");
    assert_eq!(incompletes(&o), 1);
    assert_eq!(m.held(), (1, 0), "the burst's frames are gone");
}

#[test]
fn dr_burst_of_another_reset_is_silent() {
    let mut m = two();
    m.on_event(T); // the armed reset, 20 ms before the $F6: not its reset
    m.on_trigger(T + 20 * MS, 0.0);
    frame(&mut m, "a", T + 20 * MS + LAG, 1.0, 0.1);
    frame(&mut m, "b", T + 20 * MS + LAG, 1.0, 0.1);
    let o = m.poll(0.6);
    assert!(o.is_empty(), "{o:?}");
    assert_eq!(m.held().1, 0);
}

#[test]
fn dr_next_burst_frames_stay_out() {
    // Two bursts 1.2 s apart, both seen before the first poll.
    let mut m = two();
    let next = T + 1_200 * MS;
    m.on_event(T);
    m.on_event(next);
    m.on_trigger(T + 3 * MS, 0.0);
    m.on_trigger(next + 3 * MS, 1.2);
    for (t, x) in [(T, 1.0), (next, 2.0)] {
        frame(&mut m, "a", t + 3 * MS + LAG, x, 1.3);
        frame(&mut m, "b", t + 3 * MS + LAG, x, 1.3);
    }
    let o = m.poll(1.3);
    let s = shots(&o);
    assert_eq!(s.len(), 1, "the second burst is still open: {o:?}");
    assert_eq!(pos(s[0], "a"), 1.0);
    let s2 = m.poll(2.0);
    assert_eq!(pos(shots(&s2)[0], "b"), 2.0);
}

#[test]
fn dr_soft_trigger_frames_age_out() {
    // Frames with no $F6 (a soft trigger) never match and are not kept.
    let mut m = two();
    for k in 0..100 {
        let now = k as f64 * 0.1;
        frame(&mut m, "a", T + k * 100 * MS, 1.0, now);
        assert!(m.poll(now).is_empty());
    }
    assert!(m.held().1 <= 25, "{:?}", m.held());
}

#[test]
fn dr_rule_watches_the_trigger() {
    assert_eq!(DR_RULE.trigger(), Some(0xF6));
    assert_eq!(BOOSTER_RULE.trigger(), None);
    assert!(DR_RESETS.contains(&DR_DEFAULT_EVENT));
    assert_eq!(DR_RESETS, [0x96, 0x97, 0x98, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E]);
}
