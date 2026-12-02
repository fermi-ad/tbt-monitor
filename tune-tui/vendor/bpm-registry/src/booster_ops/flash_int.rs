//! Per-BPM flash-orbit intensity: `BOOSTER:BPM:<BPM>:FLASH_ORBIT_INT`, and
//! which flash orbit a value belongs to.
//!
//! The legacy record (`FLASH_ORBIT_<NN>`) carries `intensity[6]`, the
//! long-section horizontals only. A new-front-end crate (`NEW_FRONT_END`) also
//! publishes, on every flash orbit, two scalars per BPM cut from the orbit
//! that record carries (booster-bpms `OrbitProcessor::processFlashOrbit`,
//! `src/PerBpmFlash.hpp`): `FLASH_ORBIT_POS` (the record's position slot,
//! plain float bits) and `FLASH_ORBIT_INT` (the intensity over the same turns
//! of the same acquisition, 0 = no data). The intensity goes out at the
//! position's stream entry ID, so the two PVs carry one timestamp; both are
//! written to the crate's Redis after the record, so their entry IDs (the
//! IOC's timestamps) are never older than the record's. Legacy crates serve
//! the PVs too, but nothing meaningful is in them.
//!
//! **Pairing.** The record, the position and the intensity arrive as three
//! separate PV updates, in no guaranteed order, so a per-BPM value is the
//! shown orbit's only when all of these hold:
//! 1. `FLASH_ORBIT_INT` and `FLASH_ORBIT_POS` carry the same timestamp: one
//!    publication (a position from one flash and an intensity from the next
//!    never pair);
//! 2. that timestamp is not older than the record's: the publication came
//!    after the record shown, not before it (a BPM whose position repeats
//!    exactly cannot borrow the previous flash's intensity);
//! 3. the published position equals, bit for bit, the record's position for
//!    that BPM: the publication was cut from the record shown.
//!
//! Then `0` (the producer's no-data intensity) or a no-data position is
//! still no intensity. Anything else, including the instant between the
//! record and its per-BPM values arriving, is no intensity rather than a
//! guess. PV timestamps are only compared with each other, never with this
//! client's clock.

use super::settings::new_front_end;
use super::{BoosterOrbit, OrbitSource};
use crate::booster::{BPM_CONFIG, CRATES};
use crate::booster_orbit_slots::record_slot_of;
use crate::booster_tbt::decode_flash_pos;
use std::time::SystemTime;

/// The crate (`"21"`) whose record holds `bpm`.
pub fn crate_of(bpm: &str) -> Option<&'static str> {
    record_slot_of(bpm).map(|(ci, _)| CRATES[ci])
}

/// The BPMs whose `FLASH_ORBIT_INT` is real: every H and V BPM of a
/// new-front-end crate, in roster order (crate 21: 12 BPMs).
pub fn per_bpm_bpms() -> Vec<&'static str> {
    BPM_CONFIG
        .iter()
        .map(|(n, _)| *n)
        .filter(|n| matches!(n.as_bytes().first(), Some(b'H' | b'V')))
        .filter(|n| crate_of(n).is_some_and(new_front_end))
        .collect()
}

/// One BPM's two per-BPM flash scalars as last received.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerBpm {
    /// `FLASH_ORBIT_POS`: plain float32 bits.
    pub pos_bits: u32,
    pub pos_stamp: Option<SystemTime>,
    /// `FLASH_ORBIT_INT`.
    pub intensity: f64,
    pub int_stamp: Option<SystemTime>,
}

/// The intensity `p` gives the orbit whose record holds `record_pos` for
/// this BPM and was stamped `record_stamp`, by the rules in the module doc.
/// NaN = none.
pub fn paired(record_pos: f64, record_stamp: Option<SystemTime>, p: &PerBpm) -> f64 {
    let one_publication = p.pos_stamp.is_some() && p.pos_stamp == p.int_stamp;
    let after_record = matches!((record_stamp, p.pos_stamp), (Some(r), Some(q)) if q >= r);
    let same_orbit = record_pos.is_finite() && decode_flash_pos(p.pos_bits) == Some(record_pos);
    let data = p.intensity.is_finite() && p.intensity != 0.0;
    if one_publication && after_record && same_orbit && data {
        p.intensity
    } else {
        f64::NAN
    }
}

/// Puts the per-BPM intensities into `o`, one-shot: what the feed holds now,
/// with no memory of the previous orbit. Only for the Flash source, and only
/// for BPMs of new-front-end crates: there each plane's intensity is the
/// BPM's own paired value (`paired`), H and V, long and short. Everything else
/// keeps what `assemble` gave it (legacy crates, and the Flash-history,
/// Smooth and Closed sources, whose records carry `intensity[6]` only: H on
/// long rows, V none). `record_stamp` is a crate's `FLASH_ORBIT_<NN>`
/// timestamp, `per_bpm` a BPM's scalars. The page uses
/// [`super::flash_hold::apply_held`], which also bridges the few
/// milliseconds between a record and its per-BPM values.
pub fn apply(
    o: &mut BoosterOrbit,
    src: OrbitSource,
    record_stamp: impl Fn(&str) -> Option<SystemTime>,
    per_bpm: impl Fn(&str) -> Option<PerBpm>,
) {
    let mut holds = super::flash_hold::Holds::default();
    super::flash_hold::apply_with(o, src, record_stamp, per_bpm, &mut holds, 0.0, 0.0);
}

/// The value `p` gives row `name` at record position `pos`: NaN without one.
pub(crate) fn fresh(
    name: &str,
    pos: f64,
    record_stamp: Option<SystemTime>,
    per_bpm: &impl Fn(&str) -> Option<PerBpm>,
) -> f64 {
    per_bpm(name).map_or(f64::NAN, |p| paired(pos, record_stamp, &p))
}

/// The row's crate when it is on the new front end.
pub(crate) fn new_front_end_crate(name: &str) -> Option<&'static str> {
    crate_of(name).filter(|nn| new_front_end(nn))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::booster_ops::{assemble, fixture_words, Plane};
    use crate::booster_orbit_packet::WORDS_PER_RECORD;
    use std::collections::HashMap;
    use std::time::{Duration, UNIX_EPOCH};

    fn t(ms: u64) -> Option<SystemTime> {
        Some(UNIX_EPOCH + Duration::from_millis(1_763_000_000_000 + ms))
    }

    fn idx(p: &Plane, n: &str) -> usize {
        p.names.iter().position(|x| *x == n).unwrap()
    }

    fn pos_of(o: &BoosterOrbit, bpm: &str) -> f64 {
        let p = if bpm.starts_with('H') { &o.h } else { &o.v };
        p.pos[idx(p, bpm)]
    }

    /// One publication for `bpm` that matches the record: the record's
    /// position, stamped `at`, with intensity `int`.
    fn published(o: &BoosterOrbit, bpm: &str, int: f64, at: Option<SystemTime>) -> PerBpm {
        PerBpm {
            pos_bits: (pos_of(o, bpm) as f32).to_bits(),
            pos_stamp: at,
            intensity: int,
            int_stamp: at,
        }
    }

    fn int_h(o: &BoosterOrbit, n: &str) -> f64 {
        o.intensity_h[idx(&o.h, n)]
    }

    fn int_v(o: &BoosterOrbit, n: &str) -> f64 {
        o.intensity_v[idx(&o.v, n)]
    }

    /// The crate-21 flash fixture with all 12 BPMs published 3 ms after the
    /// record: intensity 100 + slot.
    fn crate21() -> (BoosterOrbit, HashMap<&'static str, PerBpm>) {
        let w = fixture_words("FLASH_ORBIT_21");
        let o = assemble(OrbitSource::Flash, &[("21", &w)], 0);
        let per = per_bpm_bpms()
            .into_iter()
            .enumerate()
            .map(|(k, b)| (b, published(&o, b, 100.0 + k as f64, t(3))))
            .collect();
        (o, per)
    }

    #[test]
    fn crate_21_has_twelve_per_bpm_bpms() {
        assert_eq!(
            per_bpm_bpms(),
            [
                "HP21L", "VP21L", "HP21S", "VP21S", "HP22L", "VP22L", "HP22S", "VP22S", "HP23L",
                "VP23L", "HP23S", "VP23S"
            ]
        );
    }

    #[test]
    fn crate_21_flash_gives_both_planes_on_long_and_short_rows() {
        let (mut o, per) = crate21();
        assert!(int_v(&o, "VP21L").is_nan(), "before: the record has no V");
        apply(
            &mut o,
            OrbitSource::Flash,
            |nn| (nn == "21").then(|| t(0)).flatten(),
            |b| per.get(b).copied(),
        );
        assert_eq!(int_h(&o, "HP21L"), 100.0);
        assert_eq!(int_v(&o, "VP21L"), 101.0);
        assert_eq!(int_h(&o, "HP21S"), 102.0);
        assert_eq!(int_v(&o, "VP21S"), 103.0);
        assert_eq!(int_h(&o, "HP23S"), 110.0);
        assert_eq!(int_v(&o, "VP23S"), 111.0);
        // a legacy crate's rows are untouched: no record here, so none
        assert!(int_h(&o, "HP06L").is_nan());
        assert!(int_v(&o, "VP06L").is_nan());
    }

    #[test]
    fn legacy_crate_keeps_h_on_long_rows_and_no_v() {
        // A crate-06 record with intensities 10..60 in its six slots.
        let mut w = vec![0u32; WORDS_PER_RECORD];
        w[0] = 0x26111300;
        w[1] = 0x09121900;
        w[2] = 7;
        for k in 0..6 {
            w[29 + k] = (10.0f32 * (k as f32 + 1.0)).to_bits().rotate_left(16);
        }
        for s in 0..24 {
            w[5 + s] = (0.5f32 + s as f32).to_bits().rotate_left(16);
        }
        let mut o = assemble(OrbitSource::Flash, &[("06", &w)], 0);
        // Even values that would pair are ignored on a legacy crate.
        let per: HashMap<&str, PerBpm> = ["HP06L", "VP06L", "HP06S", "VP06S"]
            .into_iter()
            .map(|b| (b, published(&o, b, 999.0, t(3))))
            .collect();
        apply(
            &mut o,
            OrbitSource::Flash,
            |_| t(0),
            |b| per.get(b).copied(),
        );
        assert_eq!(int_h(&o, "HP06L"), 10.0);
        assert_eq!(int_h(&o, "HP07L"), 20.0);
        assert!(int_h(&o, "HP06S").is_nan());
        for n in ["VP06L", "VP06S", "VP07L"] {
            assert!(int_v(&o, n).is_nan(), "{n}");
        }
    }

    #[test]
    fn history_smooth_and_closed_keep_the_legacy_rule() {
        let per_all = |o: &BoosterOrbit| -> HashMap<&'static str, PerBpm> {
            per_bpm_bpms()
                .into_iter()
                .map(|b| (b, published(o, b, 5.0, t(3))))
                .collect()
        };
        for (src, fx) in [
            (OrbitSource::FlashHistory, "FLASH_ORBIT_H_21"),
            (OrbitSource::Smooth, "SMOOTH_ORBIT_21"),
            (OrbitSource::Closed, "CLOSED_ORBIT_21"),
        ] {
            let w = fixture_words(fx);
            let mut o = assemble(src, &[("21", &w)], 0);
            let before = o.clone();
            let per = per_all(&o);
            apply(&mut o, src, |_| t(0), |b| per.get(b).copied());
            assert_eq!(format!("{o:?}"), format!("{before:?}"), "{fx}");
            assert!(o.intensity_v.iter().all(|x| x.is_nan()), "{fx}: V none");
            assert!(int_h(&o, "HP21S").is_nan(), "{fx}: short H none");
            assert!(
                int_h(&o, "HP21L").is_finite(),
                "{fx}: long H from the record"
            );
        }
    }

    #[test]
    fn zero_and_no_data_position_are_none() {
        let (mut o, mut per) = crate21();
        per.insert("VP21L", published(&o, "VP21L", 0.0, t(3)));
        // a no-data flash position: the record's slot and the published one
        let mut nd = published(&o, "HP22S", 50.0, t(3));
        nd.pos_bits = (-999.99f32).to_bits();
        per.insert("HP22S", nd);
        per.insert("VP22S", published(&o, "VP22S", f64::NAN, t(3)));
        apply(
            &mut o,
            OrbitSource::Flash,
            |_| t(0),
            |b| per.get(b).copied(),
        );
        assert!(int_v(&o, "VP21L").is_nan(), "0 = no data");
        assert!(int_h(&o, "HP22S").is_nan(), "-999.99 position = no data");
        assert!(int_v(&o, "VP22S").is_nan());
        assert_eq!(int_h(&o, "HP21L"), 100.0, "the others still pair");
    }

    #[test]
    fn a_record_slot_with_no_data_has_no_intensity() {
        let rec = f64::NAN; // -999.99 in the record decodes to NaN
        let p = PerBpm {
            pos_bits: (-999.99f32).to_bits(),
            pos_stamp: t(3),
            intensity: 7.0,
            int_stamp: t(3),
        };
        assert!(paired(rec, t(0), &p).is_nan());
    }

    #[test]
    fn only_the_publication_of_the_record_shown_pairs() {
        let (o, _) = crate21();
        let rec = pos_of(&o, "VP21S");
        let good = published(&o, "VP21S", 42.0, t(3));
        assert_eq!(paired(rec, t(0), &good), 42.0);
        assert_eq!(
            paired(rec, t(3), &good),
            42.0,
            "same millisecond as the record"
        );
        // position and intensity from different publications
        let mut split = good;
        split.int_stamp = t(70);
        assert!(paired(rec, t(0), &split).is_nan());
        // a publication from before the record (the previous flash), even
        // with the same position
        assert!(paired(rec, t(10), &good).is_nan());
        // another orbit's position
        let mut other = good;
        other.pos_bits = ((rec as f32) + 0.001).to_bits();
        assert!(paired(rec, t(0), &other).is_nan());
        // no stamps at all
        let mut bare = good;
        bare.pos_stamp = None;
        bare.int_stamp = None;
        assert!(paired(rec, t(0), &bare).is_nan());
        assert!(paired(rec, None, &good).is_nan(), "no record stamp");
    }

    #[test]
    fn missing_per_bpm_values_are_none_on_crate_21() {
        let (mut o, _) = crate21();
        apply(&mut o, OrbitSource::Flash, |_| t(0), |_| None);
        assert!(int_h(&o, "HP21L").is_nan(), "per-BPM only on crate 21");
        assert!(int_v(&o, "VP21L").is_nan());
    }
}
