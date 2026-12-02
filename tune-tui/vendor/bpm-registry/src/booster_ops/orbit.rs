//! Assemble a `BoosterOrbit` from per-crate orbit PV words.

use super::{BoosterOrbit, OrbitSource, Plane};
use crate::booster::{BPM_CONFIG, CRATES};
use crate::booster_orbit_packet::{enumerate_records, format_bcd_time, OrbitRecord, RecordSlot};
use crate::booster_orbit_slots::record_slot_of;

/// Real (non-zero-header) records of one crate's table, in the order `record`
/// indexes them: Flash = the single newest record; FlashHistory = slot order,
/// which is newest-first; Smooth = breakpoint order; Closed = ascending turn
/// (slot order; the zero-header template slots at the end are skipped).
fn records(src: OrbitSource, words: &[u32]) -> Vec<OrbitRecord> {
    // Flash: newest only, i.e. the first 41-word record
    let words = if src == OrbitSource::Flash {
        &words[..words.len().min(41)]
    } else {
        words
    };
    enumerate_records(words)
        .into_iter()
        .map(|(_, r)| r)
        .filter(|r| (r.date_bcd, r.time_bcd, r.turn, r.n_turns, r.cycle_type) != (0, 0, 0, 0, 0))
        .collect()
}

fn crate_words<'a>(crates: &[(&str, &'a [u32])], nn: &str) -> Option<&'a [u32]> {
    crates.iter().find(|(c, _)| *c == nn).map(|(_, w)| *w)
}

/// Seconds since an epoch of a record's BCD date/time (the controls clock's
/// local time, as stamped; only differences between records are used).
/// Layout (producer `bcdDateGet`/`bcdTimeGet`, pinned by booster-bpms
/// `test_booster_tbt.cpp`: `0x26080500` = 26-08-05, `0x12345600` = 12:34:56):
/// one decimal digit per nibble, bits 28..8. `None` if any nibble is not a
/// decimal digit or a field is out of range.
fn epoch_secs(r: &OrbitRecord) -> Option<f64> {
    let d = |w: u32, sh: u32| {
        let n = (w >> sh) & 0xF;
        (n <= 9).then_some(n as i64)
    };
    let two = |w: u32, sh: u32| Some(d(w, sh)? * 10 + d(w, sh - 4)?);
    let (yy, mm, dd) = (
        two(r.date_bcd, 28)?,
        two(r.date_bcd, 20)?,
        two(r.date_bcd, 12)?,
    );
    let (h, mi, se) = (
        two(r.time_bcd, 28)?,
        two(r.time_bcd, 20)?,
        two(r.time_bcd, 12)?,
    );
    if !(1..=12).contains(&mm) || !(1..=31).contains(&dd) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    let (y, m) = if mm <= 2 {
        (2000 + yy - 1, mm + 9)
    } else {
        (2000 + yy, mm - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + dd - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86400 + h * 3600 + mi * 60 + se) as f64)
}

fn stamp_of(r: &OrbitRecord) -> String {
    format!("{} turn {}", format_bcd_time(r.time_bcd), r.turn)
}

/// Assemble the machine orbit. `record` indexes each crate's real records
/// (see `records`); Flash ignores it. Missing data is NaN. `per_crate_age` is
/// seconds behind the newest crate record (`None` = crate has no record), and
/// `stamp` is that newest record's `HH:MM:SS turn N`. Intensity (parallel to
/// `h.names`) follows the producer rule (booster-bpms `LegacySlotMap.hpp`,
/// 4 slots per sector, 6 intensities): `intensities[s / 4]` for a position
/// slot `s % 4 == 0` (each sector's `HP<nn>L`), `s / 4 < 6`. Inside a real
/// record that value is real, including a literal 0.0. NaN means a missing or
/// zero-header record, or a BPM with no intensity slot. The record has no V
/// intensity, so `intensity_v` is all NaN here (see `flash_int::apply`).
pub fn assemble(src: OrbitSource, crates: &[(&str, &[u32])], record: usize) -> BoosterOrbit {
    let rec = if src == OrbitSource::Flash { 0 } else { record };
    let per: Vec<Option<OrbitRecord>> = CRATES
        .iter()
        .map(|nn| crate_words(crates, nn).and_then(|w| records(src, w).into_iter().nth(rec)))
        .collect();
    let newest = per
        .iter()
        .flatten()
        .filter_map(epoch_secs)
        .fold(f64::NEG_INFINITY, f64::max);
    let newest_rec = per.iter().flatten().find(|r| epoch_secs(r) == Some(newest));

    let mut o = BoosterOrbit {
        h: Plane {
            names: vec![],
            pos: vec![],
        },
        v: Plane {
            names: vec![],
            pos: vec![],
        },
        intensity_h: vec![],
        intensity_v: vec![],
        stamp: newest_rec.map(stamp_of),
        per_crate_age: CRATES
            .iter()
            .zip(&per)
            .map(|(nn, r)| (*nn, r.as_ref().and_then(epoch_secs).map(|t| newest - t)))
            .collect(),
    };
    for (name, _) in BPM_CONFIG.iter() {
        let plane = match name.as_bytes()[0] {
            b'H' => &mut o.h,
            b'V' => &mut o.v,
            _ => continue,
        };
        let (mut p, mut inten) = (f64::NAN, f64::NAN);
        if let Some((ci, slot)) = record_slot_of(name) {
            if let Some(r) = &per[ci] {
                p = r.value_at(slot).unwrap_or(f64::NAN);
                if let RecordSlot::Position(s) = slot {
                    if s % 4 == 0 && s / 4 < 6 {
                        inten = r.intensities[s / 4];
                    }
                }
            }
        }
        plane.names.push(name);
        plane.pos.push(p);
        if name.as_bytes()[0] == b'H' {
            o.intensity_h.push(inten);
        } else {
            o.intensity_v.push(f64::NAN);
        }
    }
    o
}

/// Number of real (non-zero-header) records; the longest over the crates.
pub fn history_len(src: OrbitSource, crates: &[(&str, &[u32])]) -> usize {
    crates
        .iter()
        .map(|(_, w)| records(src, w).len())
        .max()
        .unwrap_or(0)
}

/// Label for `record`: `turn N` for Closed/Smooth, `HH:MM:SS` otherwise
/// (Flash, FlashHistory). Empty when no crate has that record.
pub fn record_label(src: OrbitSource, crates: &[(&str, &[u32])], record: usize) -> String {
    let rec = if src == OrbitSource::Flash { 0 } else { record };
    crates
        .iter()
        .find_map(|(_, w)| records(src, w).into_iter().nth(rec))
        .map(|r| match src {
            OrbitSource::Closed | OrbitSource::Smooth => format!("turn {}", r.turn),
            _ => format_bcd_time(r.time_bcd),
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::booster_ops::fixture_words;
    use crate::booster_orbit_packet::{decode_record, format_bcd_time, WORDS_PER_RECORD};

    fn idx(p: &Plane, n: &str) -> usize {
        p.names.iter().position(|x| *x == n).unwrap()
    }

    #[test]
    fn every_orbit_fixture_decodes_with_decode_record() {
        for (name, real) in [
            ("FLASH_ORBIT_21", 1),
            ("FLASH_ORBIT_H_21", 100),
            ("SMOOTH_ORBIT_21", 12),
            ("CLOSED_ORBIT_21", 72),
        ] {
            let w = fixture_words(name);
            let mut n = 0;
            for c in w.chunks(WORDS_PER_RECORD) {
                let r = decode_record(c).unwrap();
                if r.turn != 0 {
                    n += 1;
                    let p = r.positions[0].expect("HP21L slot has a value");
                    assert!(p.abs() < 50.0, "{name}: {p}");
                }
            }
            assert_eq!(n, real, "{name}");
        }
    }

    #[test]
    fn assemble_flash_fixture_places_hp21l() {
        let w = fixture_words("FLASH_ORBIT_21");
        let o = assemble(OrbitSource::Flash, &[("21", &w)], 0);
        let i = idx(&o.h, "HP21L");
        assert!(o.h.pos[i].is_finite());
        let rec = decode_record(&w).unwrap();
        assert_eq!(o.h.pos[i], rec.positions[0].unwrap());
        let j = idx(&o.v, "VP21L");
        assert_eq!(o.v.pos[j], rec.positions[1].unwrap());
        assert_eq!(o.h.names.len(), o.h.pos.len());
        assert_eq!(o.intensity_h.len(), o.h.names.len());
        assert_eq!(o.intensity_v.len(), o.v.names.len());
        assert!(
            o.intensity_v.iter().all(|x| x.is_nan()),
            "the record has no V intensity"
        );
        assert!(o.stamp.is_some());
    }

    #[test]
    fn intensity_only_on_long_horizontals() {
        let w = fixture_words("FLASH_ORBIT_21");
        let rec = decode_record(&w).unwrap();
        let o = assemble(OrbitSource::Flash, &[("21", &w)], 0);
        assert_eq!(o.intensity_h[idx(&o.h, "HP21L")], rec.intensities[0]);
        assert!(o.intensity_h[idx(&o.h, "HP21L")].is_finite());
        assert_eq!(o.intensity_h[idx(&o.h, "HP22L")], rec.intensities[1]);
        assert_eq!(o.intensity_h[idx(&o.h, "HP23L")], rec.intensities[2]);
        for n in ["HP21S", "HP22S", "HP23S"] {
            assert!(o.intensity_h[idx(&o.h, n)].is_nan(), "{n}");
        }
        assert_eq!(o.intensity_h.iter().filter(|x| x.is_finite()).count(), 3);
    }

    #[test]
    fn long_crate_intensity_slots_0_4_8_12_16_20() {
        let mut w = vec![0u32; WORDS_PER_RECORD];
        w[0] = 0x26111300;
        w[1] = 0x09121900;
        w[2] = 7;
        for k in 0..6 {
            w[29 + k] = (10.0f32 * (k as f32 + 1.0)).to_bits().rotate_left(16);
        }
        let o = assemble(OrbitSource::Flash, &[("06", &w)], 0);
        // crate 06 slots 0,4,8,12,16,20 = HP06L, HP07L, HP08L, HP09L, HP10L, HP11L
        for (k, n) in ["HP06L", "HP07L", "HP08L", "HP09L", "HP10L", "HP11L"]
            .iter()
            .enumerate()
        {
            assert_eq!(o.intensity_h[idx(&o.h, n)], 10.0 * (k as f64 + 1.0), "{n}");
        }
        assert_eq!(o.intensity_h.iter().filter(|x| x.is_finite()).count(), 6);
        // zero inside a real record is a real value
        w[29] = 0;
        let o = assemble(OrbitSource::Flash, &[("06", &w)], 0);
        assert_eq!(o.intensity_h[idx(&o.h, "HP06L")], 0.0);
    }

    #[test]
    fn bcd_stamp_and_age_pinned() {
        let w = fixture_words("FLASH_ORBIT_21");
        let rec = decode_record(&w).unwrap();
        assert_eq!(format_bcd_time(rec.time_bcd), "09:12:19");
        let a = epoch_secs(&rec).unwrap();
        let mut r2 = rec.clone();
        r2.time_bcd = 0x09122100; // 2 s later
        assert_eq!(epoch_secs(&r2).unwrap() - a, 2.0);
        r2.date_bcd = 0x26111400; // next day
        assert_eq!(epoch_secs(&r2).unwrap() - a, 86402.0);
        // producer pin: 0x26080500 / 0x12345600 (booster-bpms test_booster_tbt.cpp)
        r2.date_bcd = 0x26080500;
        r2.time_bcd = 0x12345600;
        assert!(epoch_secs(&r2).is_some());
        r2.time_bcd = 0x12A45600; // not a decimal digit
        assert_eq!(epoch_secs(&r2), None);
        r2.time_bcd = 0x25000000; // hour 25
        assert_eq!(epoch_secs(&r2), None);
        // a record whose time does not parse has no age, but its data stays
        let mut bad = w.clone();
        bad[1] = 0xFFFF_FF00;
        let o = assemble(OrbitSource::Flash, &[("21", &bad)], 0);
        assert_eq!(
            o.per_crate_age.iter().find(|(n, _)| *n == "21").unwrap().1,
            None
        );
        assert!(o.h.pos[idx(&o.h, "HP21L")].is_finite());
    }

    #[test]
    fn missing_crate_is_nan_not_zero() {
        let w = fixture_words("FLASH_ORBIT_21");
        let zeros = vec![0u32; WORDS_PER_RECORD];
        let o = assemble(OrbitSource::Flash, &[("21", &w), ("06", &zeros)], 0);
        assert!(o.h.pos[idx(&o.h, "HP06L")].is_nan());
        assert!(o.v.pos[idx(&o.v, "VP12L")].is_nan());
        assert!(o.intensity_h[idx(&o.h, "HP06L")].is_nan());
        let age = |c: &str| o.per_crate_age.iter().find(|(n, _)| *n == c).unwrap().1;
        assert_eq!(age("21"), Some(0.0));
        assert_eq!(age("06"), None);
        // an unwired slot of crate 21 is also NaN
        assert!(o.h.pos.iter().filter(|p| p.is_nan()).count() > 0);
        assert!(o.h.pos.iter().all(|p| *p != 0.0));
    }

    #[test]
    fn history_steps_back() {
        let w = fixture_words("FLASH_ORBIT_H_21");
        let c: &[(&str, &[u32])] = &[("21", &w)];
        assert_eq!(history_len(OrbitSource::FlashHistory, c), 100);
        let a = assemble(OrbitSource::FlashHistory, c, 0);
        let b = assemble(OrbitSource::FlashHistory, c, 1);
        assert_ne!(a.stamp, b.stamp);
        assert_eq!(record_label(OrbitSource::FlashHistory, c, 0).len(), 8);
    }

    #[test]
    fn closed_is_ascending_and_skips_template() {
        let w = fixture_words("CLOSED_ORBIT_21");
        let c: &[(&str, &[u32])] = &[("21", &w)];
        assert_eq!(history_len(OrbitSource::Closed, c), 72);
        assert_eq!(record_label(OrbitSource::Closed, c, 0), "turn 150");
        assert_eq!(record_label(OrbitSource::Closed, c, 71), "turn 2706");
        assert_eq!(record_label(OrbitSource::Closed, c, 72), "");
        let o = assemble(OrbitSource::Closed, c, 72);
        assert!(o.h.pos.iter().all(|p| p.is_nan()));
        assert!(o.stamp.is_none());
    }

    #[test]
    fn smooth_steps_breakpoints() {
        let w = fixture_words("SMOOTH_ORBIT_21");
        let c: &[(&str, &[u32])] = &[("21", &w)];
        assert_eq!(history_len(OrbitSource::Smooth, c), 12);
        assert_eq!(record_label(OrbitSource::Smooth, c, 0), "turn 180");
    }

    #[test]
    fn flash_ignores_record_and_has_one() {
        let w = fixture_words("FLASH_ORBIT_21");
        let c: &[(&str, &[u32])] = &[("21", &w)];
        assert_eq!(history_len(OrbitSource::Flash, c), 1);
        // NaN != NaN, so compare the Debug rendering
        assert_eq!(
            format!("{:?}", assemble(OrbitSource::Flash, c, 5)),
            format!("{:?}", assemble(OrbitSource::Flash, c, 0))
        );
    }
}
