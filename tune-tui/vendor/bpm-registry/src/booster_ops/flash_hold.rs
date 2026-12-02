//! Holding the previous orbit's per-BPM intensities while a new flash orbit's
//! arrive.
//!
//! A new-front-end crate's record (`FLASH_ORBIT_<NN>`) comes first and its
//! per-BPM scalars follow a few milliseconds later as 12 separate updates
//! (`flash_int`). Pairing each row as it stands would blank most rows for
//! those milliseconds and fill them in one by one. Instead, from the moment a
//! crate's record changes (a new PV timestamp) until every one of its BPMs'
//! `FLASH_ORBIT_INT` carries a stamp at or after the new record's, the crate's
//! rows keep the values last shown (the previous orbit's). Once all are in,
//! or `HOLD_SECS` after the record arrived (client clock), the rows show what
//! pairs with the new record, `—` where nothing does. A crate whose record is
//! gone holds nothing.

use super::flash_int::{fresh, new_front_end_crate, per_bpm_bpms, PerBpm};
use super::settings::NEW_FRONT_END;
use super::{BoosterOrbit, OrbitSource};
use std::collections::HashMap;
use std::time::SystemTime;

/// How long a crate's previous values stand in for a new record's.
pub const HOLD_SECS: f64 = 1.0;

#[derive(Debug, Default, Clone)]
struct CrateHold {
    /// The record stamp this hold is about.
    record: Option<SystemTime>,
    /// When (client clock) that record was first seen.
    since: f64,
    /// Its per-BPM values are all in, or the hold timed out.
    resolved: bool,
    /// What each row showed when last resolved.
    shown: HashMap<&'static str, f64>,
}

/// Per-crate hold state; the page keeps one and clears it on a source change.
#[derive(Debug, Default, Clone)]
pub struct Holds {
    crates: HashMap<&'static str, CrateHold>,
}

impl Holds {
    pub fn clear(&mut self) {
        self.crates.clear();
    }

    /// When the earliest unresolved hold times out (client clock), if any:
    /// the page re-pairs then, with or without new data.
    pub fn deadline(&self) -> Option<f64> {
        self.crates
            .values()
            .filter(|h| !h.resolved)
            .map(|h| h.since + HOLD_SECS)
            .reduce(f64::min)
    }

    /// Whether crate `nn` is showing a previous orbit's values.
    pub fn holding(&self, nn: &str) -> bool {
        self.crates.get(nn).is_some_and(|h| !h.resolved)
    }
}

/// `flash_int::apply` with the hold: `now` is the client clock.
pub fn apply_held(
    o: &mut BoosterOrbit,
    src: OrbitSource,
    record_stamp: impl Fn(&str) -> Option<SystemTime>,
    per_bpm: impl Fn(&str) -> Option<PerBpm>,
    holds: &mut Holds,
    now: f64,
) {
    apply_with(o, src, record_stamp, per_bpm, holds, now, HOLD_SECS);
}

/// Every BPM of crate `nn` with an intensity stamped at or after `rs`.
fn all_in(nn: &str, rs: Option<SystemTime>, per_bpm: &impl Fn(&str) -> Option<PerBpm>) -> bool {
    let Some(rs) = rs else { return false };
    per_bpm_bpms()
        .into_iter()
        .filter(|b| new_front_end_crate(b) == Some(nn))
        .all(|b| {
            per_bpm(b)
                .and_then(|p| p.int_stamp)
                .is_some_and(|q| q >= rs)
        })
}

pub(crate) fn apply_with(
    o: &mut BoosterOrbit,
    src: OrbitSource,
    record_stamp: impl Fn(&str) -> Option<SystemTime>,
    per_bpm: impl Fn(&str) -> Option<PerBpm>,
    holds: &mut Holds,
    now: f64,
    hold_secs: f64,
) {
    if src != OrbitSource::Flash {
        return;
    }
    for nn in NEW_FRONT_END {
        let rs = record_stamp(nn);
        let h = holds.crates.entry(*nn).or_default();
        if rs != h.record {
            h.record = rs;
            h.since = now;
            h.resolved = false;
        }
        if rs.is_none() || all_in(nn, rs, &per_bpm) || now - h.since >= hold_secs {
            h.resolved = true;
        }
    }
    let BoosterOrbit {
        h,
        v,
        intensity_h,
        intensity_v,
        ..
    } = o;
    for (plane, ints) in [(&*h, intensity_h), (&*v, intensity_v)] {
        for (i, name) in plane.names.iter().enumerate() {
            let Some(nn) = new_front_end_crate(name) else {
                continue;
            };
            let Some(hold) = holds.crates.get_mut(nn) else {
                continue;
            };
            let value = if hold.resolved {
                let pos = plane.pos.get(i).copied().unwrap_or(f64::NAN);
                let x = fresh(name, pos, hold.record, &per_bpm);
                hold.shown.insert(name, x);
                x
            } else {
                hold.shown.get(name).copied().unwrap_or(f64::NAN)
            };
            if let Some(slot) = ints.get_mut(i) {
                *slot = value;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::booster_ops::{assemble, fixture_words, Plane};
    use std::time::{Duration, UNIX_EPOCH};

    fn t(ms: u64) -> Option<SystemTime> {
        Some(UNIX_EPOCH + Duration::from_millis(1_763_000_000_000 + ms))
    }

    fn idx(p: &Plane, n: &str) -> usize {
        p.names.iter().position(|x| *x == n).unwrap()
    }

    fn orbit() -> BoosterOrbit {
        let w = fixture_words("FLASH_ORBIT_21");
        assemble(OrbitSource::Flash, &[("21", &w)], 0)
    }

    fn pos_of(o: &BoosterOrbit, bpm: &str) -> f64 {
        let p = if bpm.starts_with('H') { &o.h } else { &o.v };
        p.pos[idx(p, bpm)]
    }

    /// Publications for the first `n` crate-21 BPMs: intensity `base + k`.
    fn published(n: usize, base: f64, at: Option<SystemTime>) -> HashMap<&'static str, PerBpm> {
        let o = orbit();
        per_bpm_bpms()
            .into_iter()
            .enumerate()
            .take(n)
            .map(|(k, b)| {
                let p = PerBpm {
                    pos_bits: (pos_of(&o, b) as f32).to_bits(),
                    pos_stamp: at,
                    intensity: base + k as f64,
                    int_stamp: at,
                };
                (b, p)
            })
            .collect()
    }

    fn run(
        holds: &mut Holds,
        rec: Option<SystemTime>,
        per: &HashMap<&'static str, PerBpm>,
        now: f64,
    ) -> BoosterOrbit {
        let mut o = orbit();
        apply_held(
            &mut o,
            OrbitSource::Flash,
            |_| rec,
            |b| per.get(b).copied(),
            holds,
            now,
        );
        o
    }

    fn ints(o: &BoosterOrbit, h: &str, v: &str) -> (f64, f64) {
        (o.intensity_h[idx(&o.h, h)], o.intensity_v[idx(&o.v, v)])
    }

    #[test]
    fn a_new_record_keeps_the_previous_values_until_all_twelve_are_in() {
        let mut holds = Holds::default();
        // record N, all in
        let n = published(12, 1000.0, t(3));
        let o = run(&mut holds, t(0), &n, 10.0);
        assert_eq!(ints(&o, "HP21L", "VP21L"), (1000.0, 1001.0));
        assert!(!holds.holding("21") && holds.deadline().is_none());
        // record N+1 at 100 ms: none of its publications yet
        let o = run(&mut holds, t(100), &n, 10.1);
        assert_eq!(
            ints(&o, "HP21L", "VP23S"),
            (1000.0, 1011.0),
            "N's values held"
        );
        assert!(holds.holding("21"));
        assert_eq!(holds.deadline(), Some(10.1 + HOLD_SECS));
        // half of N+1's in: every row still N's, the new ones too
        let mut half = n.clone();
        half.extend(published(6, 2000.0, t(103)));
        let o = run(&mut holds, t(100), &half, 10.11);
        assert_eq!(ints(&o, "HP21L", "VP21L"), (1000.0, 1001.0));
        assert_eq!(ints(&o, "HP23S", "VP23S"), (1010.0, 1011.0));
        // all in: N+1's
        let all = published(12, 2000.0, t(103));
        let o = run(&mut holds, t(100), &all, 10.12);
        assert_eq!(ints(&o, "HP21L", "VP21L"), (2000.0, 2001.0));
        assert_eq!(ints(&o, "HP23S", "VP23S"), (2010.0, 2011.0));
        assert!(!holds.holding("21"));
    }

    #[test]
    fn without_its_values_a_record_times_out_to_dashes() {
        let mut holds = Holds::default();
        let n = published(12, 1000.0, t(3));
        run(&mut holds, t(0), &n, 10.0);
        let o = run(&mut holds, t(100), &n, 10.5);
        assert_eq!(ints(&o, "HP21S", "VP21S").0, 1002.0, "held");
        let o = run(&mut holds, t(100), &n, 10.5 + HOLD_SECS);
        let (h, v) = ints(&o, "HP21S", "VP21S");
        assert!(h.is_nan() && v.is_nan(), "N's values are not N+1's");
        assert!(!holds.holding("21"));
        // the next record holds the dashes, not N's values
        let o = run(&mut holds, t(200), &n, 12.0);
        assert!(ints(&o, "HP21L", "VP21L").0.is_nan());
    }

    #[test]
    fn a_resolved_record_shows_what_the_feed_holds_now() {
        let mut holds = Holds::default();
        let mut n = published(12, 1000.0, t(3));
        run(&mut holds, t(0), &n, 10.0);
        // a lost PV (no value) is a dash at once, not held
        n.remove("VP21L");
        let o = run(&mut holds, t(0), &n, 10.01);
        let (h, v) = ints(&o, "HP21L", "VP21L");
        assert_eq!(h, 1000.0);
        assert!(v.is_nan());
        // a lost record holds nothing either
        let o = run(&mut holds, None, &n, 10.02);
        assert!(ints(&o, "HP21L", "VP21L").0.is_nan());
        assert!(!holds.holding("21"));
    }

    #[test]
    fn only_flash_and_only_new_front_end_rows() {
        let mut holds = Holds::default();
        let n = published(12, 1000.0, t(3));
        let mut o = orbit();
        let before = o.clone();
        apply_held(
            &mut o,
            OrbitSource::Smooth,
            |_| t(0),
            |b| n.get(b).copied(),
            &mut holds,
            1.0,
        );
        assert_eq!(format!("{o:?}"), format!("{before:?}"));
        assert!(holds.deadline().is_none());
    }
}
