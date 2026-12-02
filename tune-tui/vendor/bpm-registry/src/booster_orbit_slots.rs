//! Crate-slot -> BPM identity mapping for `SMOOTH_ORBIT_<NN>`/
//! `CLOSED_ORBIT_<NN>` position records (Task 3).
//!
//! ## `BPM_NUMBERS_<NN>` is NOT a per-slot id array
//!
//! The round-6 spec assumed `BPM:BPM_NUMBERS_<NN>` was a uint16 array of
//! per-slot BPM ids to decode and map to registry names. It is not:
//! `Crate::writeBPMNumbers` (booster-bpms `Crate.cpp:966-1004`) publishes a
//! FIXED 4-element metadata vector — `[num_digitizers, num_positions,
//! num_intensities, num_extra]` — not one entry per position slot. The real
//! slot -> BPM mapping is a STATIC property of each crate's wiring, fixed at
//! config time, not something transmitted per-packet at all.
//!
//! ## Deriving the real mapping
//!
//! `OrbitProcessor::collectBPMData` (`OrbitProcessor.cpp:277-281`) writes
//! each BPM's averaged position to `orbit.setPosition(bpm.crate_index, ...)`
//! — `crate_index` comes straight from each digitizer's
//! `config/ddcp-redis/digit<N>.json`'s `node.devices[].crate_index` field,
//! grouped by `crate_name` (`"L06"`/`"L12"`/.../`"L24"`, matching
//! `booster::CRATES`' `"06"`/.../`"24"` minus the `L`). `CRATE_SLOTS` below
//! is that exact static table, cross-checked against every shipped
//! `config/ddcp-redis/digit*.json` (2026-08-10; `digit240` excluded as the
//! GRAFE-less spare `booster.rs` already excludes).
//!
//! ## H and V have SEPARATE slots (booster-slot-remap)
//!
//! Earlier versions of this table modeled a slot as carrying BOTH an `h`
//! and a `v` BPM name, because the booster-bpms front end used to assign
//! every H/V pair the SAME `crate_index` — a bug: `BaseOrbit::position` has
//! room for 24 per-LOCATION slots, one per plane-reading each, not one per
//! location shared by both planes, so the later plane's `setPosition` call
//! silently overwrote the earlier one's. That front-end bug is FIXED (see
//! booster-bpms `docs/legacy-compat.md`'s "Authoritative raw-slot
//! ordering" and its "H/V shared position slot" changelog entry): H and V
//! now get separate `crate_index` values, per the legacy MECCA apps' own
//! `rawtypea`/`programlocationa` tables, which alternate `1,2,1,2,...`
//! (`boosterorbit.cpp:10750-10799`). Concretely, within a crate, slots run
//! in sector order (the crate's own sector first, ascending), and within
//! each sector: `HP<nn>L, VP<nn>L, HP<nn>S, VP<nn>S`. `CRATE_SLOTS` below
//! is one BPM name per slot, matching this 1:1.
//!
//! ## Extra inputs are NOT position slots
//!
//! Crates 06 and 24 additionally host upstream "U" BPMs (digit31/digit32),
//! wired at `crate_index` 24..29 — past the 24-slot `pos[]` array, in the
//! wire record's separate `extrainput[6]` field (`rawtypea`'s tail past
//! index 23; `programintensitylocation()`'s `map_data` marks every extra
//! input `-1`, i.e. it never contributes an intensity either). They are
//! deliberately NOT in `CRATE_SLOTS` — see `CRATE_EXTRA_INPUTS` instead.
//! Crates 12/15/18/21 have no extra inputs at all (three digitizers each,
//! filling only `pos[0..12)`; the remaining 12 slots are genuinely unwired,
//! `None`).
//!
//! "Not a position slot" does NOT mean "not decoded": `extrainput[6]` is a
//! real, populated part of the wire record and
//! `booster_orbit_packet::OrbitRecord::extra_inputs` decodes it under the
//! same word-swap/sentinel rules as `pos[]`. Use [`record_slot_of`] to
//! resolve a BPM to whichever of the two arrays holds it — a
//! `CRATE_SLOTS`-only lookup silently drops these six BPMs, which is exactly
//! why they never appeared in the orbit views.

use crate::booster_orbit_packet::RecordSlot;

/// `(crate_nn, [slot 0..24 -> Some(bpm_name) | None])` for each of the 6
/// crates (`booster::CRATES` order), mapping directly onto
/// `OrbitRecord::positions` (`booster_orbit_packet`). A `None` slot is
/// genuinely unwired — crate12/15/18/21 only populate slots 0..12 of their
/// 24 (three digitizers x four BPMs each); crate06/24 run the full 0..24
/// (six digitizers x four BPMs each) — see module doc for provenance. Extra
/// inputs (the upstream "U" BPMs on crate06/24) are NOT here — see
/// `CRATE_EXTRA_INPUTS`.
pub const CRATE_SLOTS: [(&str, [Option<&'static str>; 24]); 6] = [
    (
        "06",
        [
            Some("HP06L"),
            Some("VP06L"),
            Some("HP06S"),
            Some("VP06S"),
            Some("HP07L"),
            Some("VP07L"),
            Some("HP07S"),
            Some("VP07S"),
            Some("HP08L"),
            Some("VP08L"),
            Some("HP08S"),
            Some("VP08S"),
            Some("HP09L"),
            Some("VP09L"),
            Some("HP09S"),
            Some("VP09S"),
            Some("HP10L"),
            Some("VP10L"),
            Some("HP10S"),
            Some("VP10S"),
            Some("HP11L"),
            Some("VP11L"),
            Some("HP11S"),
            Some("VP11S"),
        ],
    ),
    (
        "12",
        [
            Some("HP12L"),
            Some("VP12L"),
            Some("HP12S"),
            Some("VP12S"),
            Some("HP13L"),
            Some("VP13L"),
            Some("HP13S"),
            Some("VP13S"),
            Some("HP14L"),
            Some("VP14L"),
            Some("HP14S"),
            Some("VP14S"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ],
    ),
    (
        "15",
        [
            Some("HP15L"),
            Some("VP15L"),
            Some("HP15S"),
            Some("VP15S"),
            Some("HP16L"),
            Some("VP16L"),
            Some("HP16S"),
            Some("VP16S"),
            Some("HP17L"),
            Some("VP17L"),
            Some("HP17S"),
            Some("VP17S"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ],
    ),
    (
        "18",
        [
            Some("HP18L"),
            Some("VP18L"),
            Some("HP18S"),
            Some("VP18S"),
            Some("HP19L"),
            Some("VP19L"),
            Some("HP19S"),
            Some("VP19S"),
            Some("HP20L"),
            Some("VP20L"),
            Some("HP20S"),
            Some("VP20S"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ],
    ),
    (
        "21",
        [
            Some("HP21L"),
            Some("VP21L"),
            Some("HP21S"),
            Some("VP21S"),
            Some("HP22L"),
            Some("VP22L"),
            Some("HP22S"),
            Some("VP22S"),
            Some("HP23L"),
            Some("VP23L"),
            Some("HP23S"),
            Some("VP23S"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ],
    ),
    (
        "24",
        [
            Some("HP24L"),
            Some("VP24L"),
            Some("HP24S"),
            Some("VP24S"),
            Some("HP01L"),
            Some("VP01L"),
            Some("HP01S"),
            Some("VP01S"),
            Some("HP02L"),
            Some("VP02L"),
            Some("HP02S"),
            Some("VP02S"),
            Some("HP03L"),
            Some("VP03L"),
            Some("HP03S"),
            Some("VP03S"),
            Some("HP04L"),
            Some("VP04L"),
            Some("HP04S"),
            Some("VP04S"),
            Some("HP05L"),
            Some("VP05L"),
            Some("HP05S"),
            Some("VP05S"),
        ],
    ),
];

/// `(crate_nn, [extra-input slot 0..6 -> Some(bpm_name) | None])` — the
/// wire record's `extrainput[6]` field, entirely SEPARATE from `pos[24]`
/// (see module doc). Only crate06 (`HPU6L`/`VPU6L`/`HPU7L`/`VPU7L`, from
/// `config/ddcp-redis/digit31.json`) and crate24 (`HPU3L`/`VPU3L`, from
/// `digit32.json`) have any; crate12/15/18/21 are all-`None`.
pub const CRATE_EXTRA_INPUTS: [(&str, [Option<&'static str>; 6]); 6] = [
    (
        "06",
        [
            Some("HPU6L"),
            Some("VPU6L"),
            Some("HPU7L"),
            Some("VPU7L"),
            None,
            None,
        ],
    ),
    ("12", [None, None, None, None, None, None]),
    ("15", [None, None, None, None, None, None]),
    ("18", [None, None, None, None, None, None]),
    ("21", [None, None, None, None, None, None]),
    ("24", [Some("HPU3L"), Some("VPU3L"), None, None, None, None]),
];

/// The position-slot table for one crate (`"06"`.."24"`), `None` if
/// `crate_nn` isn't one of the 6.
pub fn slots_for_crate(crate_nn: &str) -> Option<&'static [Option<&'static str>; 24]> {
    CRATE_SLOTS
        .iter()
        .find(|(c, _)| *c == crate_nn)
        .map(|(_, s)| s)
}

/// The extra-input table for one crate (`"06"`.."24"`), `None` if
/// `crate_nn` isn't one of the 6.
pub fn extra_inputs_for_crate(crate_nn: &str) -> Option<&'static [Option<&'static str>; 6]> {
    CRATE_EXTRA_INPUTS
        .iter()
        .find(|(c, _)| *c == crate_nn)
        .map(|(_, s)| s)
}

/// Where `bpm`'s reading lives in its crate's orbit record: `(index into
/// `CRATE_SLOTS`/`booster::CRATES` order, slot)`. Searches `CRATE_SLOTS`
/// first, then `CRATE_EXTRA_INPUTS` — the two tables are disjoint and
/// together cover the whole 102-BPM roster exactly once (see the test
/// below), so the order only decides which lookup runs first, never which
/// answer comes back. `None` for a name in neither, which the real roster
/// never produces.
///
/// This is what makes the six upstream "U" BPMs (`HPU6L`/`VPU6L`/`HPU7L`/
/// `VPU7L` on crate06, `HPU3L`/`VPU3L` on crate24) resolvable at all: they
/// have no `pos[]` slot, so a `CRATE_SLOTS`-only lookup returned `None` for
/// them and every orbit view dropped them. Pair with
/// [`crate::booster_orbit_packet::OrbitRecord::value_at`], which reads
/// whichever of the record's two arrays the returned `RecordSlot` names.
pub fn record_slot_of(bpm: &str) -> Option<(usize, RecordSlot)> {
    CRATE_SLOTS
        .iter()
        .enumerate()
        .find_map(|(ci, (_, slots))| {
            slots
                .iter()
                .position(|s| *s == Some(bpm))
                .map(|i| (ci, RecordSlot::Position(i)))
        })
        .or_else(|| {
            CRATE_EXTRA_INPUTS
                .iter()
                .enumerate()
                .find_map(|(ci, (_, slots))| {
                    slots
                        .iter()
                        .position(|s| *s == Some(bpm))
                        .map(|i| (ci, RecordSlot::ExtraInput(i)))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_crates_pinned() {
        assert_eq!(CRATE_SLOTS.len(), 6);
        assert_eq!(
            CRATE_SLOTS.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            ["06", "12", "15", "18", "21", "24"]
        );
        assert_eq!(CRATE_EXTRA_INPUTS.len(), 6);
        assert_eq!(
            CRATE_EXTRA_INPUTS
                .iter()
                .map(|(c, _)| *c)
                .collect::<Vec<_>>(),
            ["06", "12", "15", "18", "21", "24"]
        );
    }

    /// Pin against the real `config/ddcp-redis/digit21.json` (2026-08-10,
    /// post booster-slot-remap): `HP21L`=0, `VP21L`=1, `HP21S`=2, `VP21S`=3,
    /// `HP22L`=4, `VP22L`=5, `HP22S`=6, `VP22S`=7, `HP23L`=8, `VP23L`=9,
    /// `HP23S`=10, `VP23S`=11 — H and V each get their OWN slot now, per
    /// `docs/legacy-compat.md`'s "Authoritative raw-slot ordering" concrete
    /// crate-21 worked example. Slots 12..24 stay unwired for this
    /// 3-digitizer crate.
    #[test]
    fn crate21_slot_table_matches_the_real_ddcp_redis_config() {
        let slots = slots_for_crate("21").unwrap();
        assert_eq!(
            slots,
            &[
                Some("HP21L"),
                Some("VP21L"),
                Some("HP21S"),
                Some("VP21S"),
                Some("HP22L"),
                Some("VP22L"),
                Some("HP22S"),
                Some("VP22S"),
                Some("HP23L"),
                Some("VP23L"),
                Some("HP23S"),
                Some("VP23S"),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ]
        );
    }

    /// The extra-input BPMs on crate06/24 no longer live inside `pos[]` at
    /// all (the old table wedged them into slots 12/13, stealing space from
    /// crate06's real sector-09/10/11 BPMs) — both crates fill their FULL
    /// 24 `pos[]` slots with real ring BPMs (six sectors x four each), and
    /// the "U" BPMs only ever show up in `CRATE_EXTRA_INPUTS`.
    #[test]
    fn extra_input_bpms_are_absent_from_the_position_slot_table() {
        let c06 = slots_for_crate("06").unwrap();
        assert!(
            c06.iter().all(Option::is_some),
            "crate06 fills all 24 pos[] slots with real ring BPMs"
        );
        assert!(!c06
            .iter()
            .flatten()
            .any(|n| n.starts_with("HPU") || n.starts_with("VPU")));

        let c24 = slots_for_crate("24").unwrap();
        // crate24 fills all 24 position slots with real ring BPMs — none of
        // them are the U3 spares.
        assert!(c24.iter().all(Option::is_some));
        assert!(!c24
            .iter()
            .flatten()
            .any(|n| n.starts_with("HPU") || n.starts_with("VPU")));
    }

    /// Pin the extra-input placement itself: crate06's four spares
    /// (`digit31.json`) at extra-input slots 0..4, crate24's two
    /// (`digit32.json`) at 0..2 — matching `docs/legacy-compat.md`'s table
    /// (`crate_index` 24..29, re-based to the extra-input array's own
    /// 0-based indexing).
    #[test]
    fn extra_input_slots_are_pinned_for_crate06_and_crate24() {
        let c06 = extra_inputs_for_crate("06").unwrap();
        assert_eq!(
            c06,
            &[
                Some("HPU6L"),
                Some("VPU6L"),
                Some("HPU7L"),
                Some("VPU7L"),
                None,
                None
            ]
        );

        let c24 = extra_inputs_for_crate("24").unwrap();
        assert_eq!(c24, &[Some("HPU3L"), Some("VPU3L"), None, None, None, None]);
    }

    /// Crates 12/15/18/21 have no extra inputs at all (module doc) — every
    /// slot of their `CRATE_EXTRA_INPUTS` row is `None`.
    #[test]
    fn crates_without_extra_digitizers_have_an_all_none_extra_input_row() {
        for nn in ["12", "15", "18", "21"] {
            let row = extra_inputs_for_crate(nn).unwrap();
            assert!(
                row.iter().all(Option::is_none),
                "crate {nn} must have no extra inputs"
            );
        }
    }

    #[test]
    fn unknown_crate_is_none() {
        assert_eq!(slots_for_crate("99"), None);
        assert_eq!(extra_inputs_for_crate("99"), None);
        assert_eq!(record_slot_of("NOT_A_BPM"), None);
    }

    /// `record_slot_of` resolves a ring BPM into `pos[]` and an upstream "U"
    /// BPM into `extrainput[]` — the whole point: before this existed the U
    /// BPMs resolved to nothing and never reached a plot.
    #[test]
    fn record_slot_of_resolves_positions_and_extra_inputs() {
        assert_eq!(record_slot_of("HP21L"), Some((4, RecordSlot::Position(0))));
        assert_eq!(record_slot_of("VP21L"), Some((4, RecordSlot::Position(1))));

        // crate06 is CRATES index 0, crate24 index 5 (CRATE_SLOTS order).
        assert_eq!(
            record_slot_of("HPU6L"),
            Some((0, RecordSlot::ExtraInput(0)))
        );
        assert_eq!(
            record_slot_of("VPU6L"),
            Some((0, RecordSlot::ExtraInput(1)))
        );
        assert_eq!(
            record_slot_of("HPU7L"),
            Some((0, RecordSlot::ExtraInput(2)))
        );
        assert_eq!(
            record_slot_of("VPU7L"),
            Some((0, RecordSlot::ExtraInput(3)))
        );
        assert_eq!(
            record_slot_of("HPU3L"),
            Some((5, RecordSlot::ExtraInput(0)))
        );
        assert_eq!(
            record_slot_of("VPU3L"),
            Some((5, RecordSlot::ExtraInput(1)))
        );
    }

    /// Every BPM on the 102-name roster resolves to exactly one record slot,
    /// and no two BPMs share a `(crate, slot)` pair — a stronger statement
    /// than the coverage test below, since it also pins that the two tables
    /// don't collide once merged into one address space.
    #[test]
    fn record_slot_of_covers_the_whole_roster_with_no_collisions() {
        use crate::booster::DIGIT_BPMS;
        let mut seen: Vec<(usize, RecordSlot)> = Vec::new();
        for bpm in DIGIT_BPMS.iter().flat_map(|(_, bpms)| bpms.iter()) {
            let slot = record_slot_of(bpm).unwrap_or_else(|| panic!("{bpm} has no record slot"));
            assert!(
                !seen.contains(&slot),
                "{bpm} collides with another BPM at {slot:?}"
            );
            seen.push(slot);
        }
        assert_eq!(seen.len(), 102);
    }

    /// Every named BPM in `CRATE_SLOTS` is a distinct `HP`/`VP` name and
    /// nothing repeats across crates — a location's H and V now name TWO
    /// DIFFERENT slots (the whole point of the remap), so there is no
    /// meaningful "H equals V" case to guard against anymore; this instead
    /// guards that no BPM name is accidentally duplicated across slots.
    #[test]
    fn every_named_slot_is_a_valid_hp_or_vp_bpm_and_unique() {
        let mut seen = Vec::new();
        for (_, slots) in CRATE_SLOTS.iter() {
            for name in slots.iter().flatten() {
                assert!(
                    name.starts_with("HP") || name.starts_with("VP"),
                    "{name} has an unexpected prefix"
                );
                assert!(!seen.contains(name), "{name} appears in more than one slot");
                seen.push(*name);
            }
        }
    }

    /// `CRATE_SLOTS`' total named-BPM count plus `CRATE_EXTRA_INPUTS`' must
    /// match `booster::DIGIT_BPMS`' 102-BPM roster exactly — every BPM
    /// appears in exactly one of the two tables, and none are duplicated or
    /// dropped.
    #[test]
    fn slot_and_extra_input_tables_cover_the_full_102_bpm_roster_exactly_once() {
        use crate::booster::DIGIT_BPMS;
        let mut from_tables: Vec<&str> = CRATE_SLOTS
            .iter()
            .flat_map(|(_, slots)| slots.iter().flatten().copied())
            .chain(
                CRATE_EXTRA_INPUTS
                    .iter()
                    .flat_map(|(_, slots)| slots.iter().flatten().copied()),
            )
            .collect();
        from_tables.sort_unstable();
        let mut from_roster: Vec<&str> = DIGIT_BPMS
            .iter()
            .flat_map(|(_, bpms)| bpms.iter().copied())
            .collect();
        from_roster.sort_unstable();
        assert_eq!(from_tables, from_roster);
    }
}
