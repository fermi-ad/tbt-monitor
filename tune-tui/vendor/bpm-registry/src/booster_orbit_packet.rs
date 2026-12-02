//! Booster crate orbit packet decoding (SMOOTH_ORBIT/CLOSED_ORBIT/FLASH_ORBIT
//! wire records). Pure — no EPICS types. Mirrors `booster_tbt.rs`'s style.
//!
//! Wire ground truth (booster-bpms `OrbitProcessor.cpp:325-352`+
//! `BaseOrbit.hpp:75-130`, captured 2026-08-06): one record is 41 LE u32
//! words: `[date_bcd, time_bcd, turn, n_turns, cycle_type,
//! position[0..24) word-swapped f32, intensity[0..6) word-swapped f32,
//! extraInputs[0..6) word-swapped f32]`. The header words (date/time/
//! turn/n_turns/cycle_type) are plain `uint32_t` struct fields, written
//! directly with no bit-swap — ONLY the position/intensity/extra-input float
//! arrays go through the wire's rotate_left(16) word-swap
//! (`OrbitProcessor::stuffFloat` delegates to the SAME `stuffFloatWordSwap`
//! helper TBT uses; see `booster_tbt::decode_word`'s doc comment for that
//! encoding). Position sentinels (`NO_BEAM`/`NO_BEAM_DATA`) collapse to
//! `None`, same as TBT and `FLASH_ORBIT_POS`; intensity has no sentinel
//! convention of its own — a never-written intensity slot is stuffed as
//! `0.0f` word-swapped (`OrbitProcessor.cpp:213-215`'s "no-data intensity"
//! comment), which decodes to a plain `0.0`, not a gap.
//!
//! ## `extraInputs[6]` — the six upstream "U" BPMs
//!
//! `extraInputs[]` is NOT unused padding and is decoded here (it used to be
//! read past and dropped, which is why `HPU6L`/`VPU6L`/`HPU7L`/`VPU7L`
//! (crate06) and `HPU3L`/`VPU3L` (crate24) never appeared in any orbit
//! view). It is a POSITION array in every respect except that it sits past
//! `pos[24]`: `legacy::applyPosition` (booster-bpms `src/LegacySlotMap.hpp`)
//! routes a BPM whose 30-slot `crate_index` is >= 24 into
//! `setExtraInput(crate_index - 24, ...)` using the very same word-swapped
//! value it would have written into `pos[]`, and `collectBPMData`
//! (`OrbitProcessor.cpp:225-241`) pre-fills each POPULATED extra-input slot
//! with the same `NO_BEAM_DATA` sentinel it pre-fills positions with. So the
//! word-swap AND the sentinel-to-`None` rule are identical to `positions` —
//! hence `decode_word`, not `decode_intensity_word`. An extra-input slot no
//! crate populates keeps `BaseOrbit::reset`'s literal zeros (deliberately NOT
//! a sentinel — see that comment), which decodes to `Some(0.0)`; nothing maps
//! a BPM onto those slots (`booster_orbit_slots::CRATE_EXTRA_INPUTS` is
//! all-`None` for crates 12/15/18/21), so no view ever plots one.
//! Extra inputs never contribute an intensity (`intensitySlotFor` returns -1
//! for every non-position slot; the legacy `map_data` marks them all `-1`).
//!
//! `date_bcd`/`time_bcd` use the same BCD nibble layout as the TBT packet's
//! header (`OrbitProcessor::bcdDateGet`/`bcdTimeGet`): each decimal digit of
//! `YY-MM-DD`/`HH:MM:SS` sits in its own nibble, high byte first, low byte
//! always zero.
//!
//! `SMOOTH_ORBIT_<NN>_R` is a 100-slot table of these 41-word records
//! (`OrbitArchive::SLOTS = 100`, `OrbitProcessor.cpp:150-193`): breakpoint
//! `i`'s record lands at slot `i` (FORWARD fill order, not the archive's
//! usual newest-first push), zero-padded past however many breakpoints are
//! configured (12 in the shipped `system_config.json`) — so the LATEST
//! reading is the highest-index non-all-zero slot, which `latest_filled_slot`
//! finds. `CLOSED_ORBIT_<NN>_R` is ALSO a 100-slot table with the SAME 41-
//! word record shape, but it is ASCENDING BY TURN, not newest-first
//! (captured live 2026-11-13, `docs/booster-pv-formats.md`): slot `k` is turn
//! `150 + 36k`, 72 real records, then 28 zero-header template records
//! (turn 0, positions -999.99). Slot 0 is the first orbit of the cycle, not
//! the latest. The older claim here that `OrbitArchive::push` (`push_front`)
//! makes CLOSED newest-first does not match the served PV. Callers must not
//! run `latest_filled_slot` against a CLOSED table, and must skip zero-header
//! slots (`booster_ops::orbit` does).
//!
//! `FLASH_ORBIT_H_<NN>` (Round 7 Task 1, captured 2026-08-06) is ALSO a
//! 100-slot table of these 41-word records, filled newest-first (slot 0
//! newest, re-confirmed 2026-11-13; unlike CLOSED_ORBIT): `OrbitProcessor::processFlashOrbit` pushes each flash event's
//! `FlashOrbit::SIZE` (8) records into an `OrbitArchive` (newest-front
//! `deque`, capped at 100, zero-padded past however many have landed) and
//! streams it via `streamArchive` — the SAME class/mechanism as CLOSED,
//! NOT the earlier round-7 spec text's `streamOrbitBuffer`, which turned
//! out on inspection to be dead code (explicitly instantiated at
//! `OrbitProcessor.cpp:464-467` but never called from any `process*Orbit`
//! method). `enumerate_records` (below) decodes every non-zero slot of
//! this table, not just the latest — FlashAt viewing filters/steps over
//! the whole visible history by each record's own `turn`/`cycle_type`.

use crate::booster_tbt::decode_word;

/// Words in one orbit record (5 header + 24 position + 6 intensity + 6
/// extraInputs — all three arrays decoded).
pub const WORDS_PER_RECORD: usize = 41;

/// Slots in a SMOOTH_ORBIT/CLOSED_ORBIT 100-record table.
pub const TABLE_SLOTS: usize = 100;

/// Where one BPM's reading lives inside a record — the frame's `pos[24]`
/// array or its separate `extrainput[6]` array. Both hold word-swapped
/// positions under the same sentinel rules (module doc); which array a BPM
/// lands in is a static property of the crate's wiring
/// (`booster_orbit_slots::record_slot_of`). Callers resolve a value with
/// [`OrbitRecord::value_at`] rather than indexing an array directly, so a
/// caller cannot silently read an extra input out of `positions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordSlot {
    /// Index into `positions` (0..24).
    Position(usize),
    /// Index into `extra_inputs` (0..6).
    ExtraInput(usize),
}

/// One decoded orbit record.
#[derive(Debug, Clone, PartialEq)]
pub struct OrbitRecord {
    pub date_bcd: u32,
    pub time_bcd: u32,
    pub turn: u32,
    pub n_turns: u32,
    pub cycle_type: u32,
    /// 24 position slots, in crate-local slot order (see
    /// `booster_orbit_slots::CRATE_SLOTS` for slot -> BPM identity).
    /// Sentinel (`NO_BEAM`/`NO_BEAM_DATA`) -> `None`.
    pub positions: [Option<f64>; 24],
    /// 6 intensity slots — never a gap; an unwritten slot decodes to `0.0`
    /// (see module doc).
    pub intensities: [f64; 6],
    /// 6 extra-input slots — the upstream "U" BPMs on crate06/24 (see
    /// `booster_orbit_slots::CRATE_EXTRA_INPUTS` for slot -> BPM identity).
    /// Positions in everything but name: same word-swap, same
    /// sentinel-to-`None` collapse as `positions` (module doc).
    pub extra_inputs: [Option<f64>; 6],
}

impl OrbitRecord {
    /// This record's value at `slot`, whichever array it names. `None` for a
    /// gap (sentinel/never-written) — and also for an out-of-range index,
    /// which the static slot tables never produce.
    pub fn value_at(&self, slot: RecordSlot) -> Option<f64> {
        match slot {
            RecordSlot::Position(i) => *self.positions.get(i)?,
            RecordSlot::ExtraInput(i) => *self.extra_inputs.get(i)?,
        }
    }
}

/// Errors from orbit record decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbitPacketError {
    /// Fewer than `WORDS_PER_RECORD` (41) words supplied.
    TooShort(usize),
}

/// Word-swap-decode ONE word as a plain float — no sentinel collapsing (see
/// module doc: intensity has no sentinel convention, an absent reading is a
/// literal `0.0`, not a gap).
fn decode_intensity_word(word: u32) -> f64 {
    f32::from_bits(word.rotate_left(16)) as f64
}

/// Decode one 41-word orbit record from `words[0..41]`. Extra trailing words
/// (e.g. a caller passing a whole 100-slot table slice) are ignored — decode
/// only ever looks at the first 41.
pub fn decode_record(words: &[u32]) -> Result<OrbitRecord, OrbitPacketError> {
    if words.len() < WORDS_PER_RECORD {
        return Err(OrbitPacketError::TooShort(words.len()));
    }

    let date_bcd = words[0];
    let time_bcd = words[1];
    let turn = words[2];
    let n_turns = words[3];
    let cycle_type = words[4];

    let mut positions = [None; 24];
    for (i, p) in positions.iter_mut().enumerate() {
        *p = decode_word(words[5 + i]);
    }

    let mut intensities = [0.0; 6];
    for (i, v) in intensities.iter_mut().enumerate() {
        *v = decode_intensity_word(words[29 + i]);
    }

    // extraInputs[6] — same decoder as positions, not intensities (module
    // doc: the front end writes them through the same `applyPosition` path
    // and pre-fills them with the same NO_BEAM_DATA sentinel).
    let mut extra_inputs = [None; 6];
    for (i, e) in extra_inputs.iter_mut().enumerate() {
        *e = decode_word(words[35 + i]);
    }

    Ok(OrbitRecord {
        date_bcd,
        time_bcd,
        turn,
        n_turns,
        cycle_type,
        positions,
        intensities,
        extra_inputs,
    })
}

/// Is the 41-word chunk at `words[..41]` an all-zero (never-written) record?
/// `words` must be at least 41 long — callers only ever call this on a slice
/// already known to be a whole slot (see `latest_filled_slot`). Public, so a
/// reader can detect an empty CLOSED_ORBIT slot 0 (CLOSED's fill order is
/// newest-first, so it can't use `latest_filled_slot` — see module doc).
pub fn is_all_zero_record(words: &[u32]) -> bool {
    words[..WORDS_PER_RECORD].iter().all(|&w| w == 0)
}

/// `HH:MM:SS` from a BCD time word (`OrbitProcessor::bcdTimeGet`'s layout:
/// each decimal digit of `HH:MM:SS` in its own nibble, high byte first —
/// `(hh_tens<<28)|(hh_ones<<24)|(mm_tens<<20)|(mm_ones<<16)|(ss_tens<<12)|
/// (ss_ones<<8)`, low byte always zero). Same header word `decode_record`
/// leaves as a raw `time_bcd` u32 — this is the display-side decode of it.
pub fn format_bcd_time(bcd: u32) -> String {
    let digit = |shift: u32| (bcd >> shift) & 0xF;
    let hh = digit(28) * 10 + digit(24);
    let mm = digit(20) * 10 + digit(16);
    let ss = digit(12) * 10 + digit(8);
    format!("{hh:02}:{mm:02}:{ss:02}")
}

/// `FLASH_ORBIT_H_<NN>` ONLY (Round 7 Task 1 — see `bpm_registry::booster::
/// BoosterPv::flash_orbit_history`'s doc for the full ground-truth
/// correction: this PV is an `OrbitArchive`-backed 100-slot table, same
/// mechanism/layout as `CLOSED_ORBIT_<NN>`, NOT the spec text's
/// `streamOrbitBuffer`, which is dead code). Decode every non-all-zero
/// 41-word chunk in `words` — NOT just the latest (`latest_filled_slot`)
/// or slot 0 (CLOSED's convention) — since FlashAt viewing wants the WHOLE
/// visible history to filter/step over by each record's own `(turn,
/// cycle_type)`, not just the newest reading. A trailing partial chunk
/// (`words.len()` not a whole multiple of `WORDS_PER_RECORD`) is simply
/// not decoded — integer division drops it, mirroring `latest_filled_
/// slot`'s same `words.len() / WORDS_PER_RECORD` convention. Returned in
/// ASCENDING slot order (the order the words arrived in) — callers that
/// care about temporal order must sort by the decoded `turn`/`cycle_type`
/// themselves (slot order does NOT encode recency here, unlike CLOSED's
/// slot-0-is-newest rule).
pub fn enumerate_records(words: &[u32]) -> Vec<(usize, OrbitRecord)> {
    let n_slots = words.len() / WORDS_PER_RECORD;
    (0..n_slots)
        .filter_map(|i| {
            let start = i * WORDS_PER_RECORD;
            let chunk = &words[start..start + WORDS_PER_RECORD];
            if is_all_zero_record(chunk) {
                None
            } else {
                decode_record(chunk).ok().map(|rec| (i, rec))
            }
        })
        .collect()
}

/// SMOOTH_ORBIT ONLY (see module doc — CLOSED_ORBIT's fill order is
/// newest-first, not this function's forward-fill assumption): given a
/// flat `TABLE_SLOTS * WORDS_PER_RECORD`-word table (or shorter — a partial
/// table is treated as however many whole slots it holds), return the
/// highest-index slot whose record isn't all-zero, i.e. the most recently
/// completed breakpoint. `None` if every slot is all-zero (nothing filled
/// yet) or the table is too short to hold even one whole slot.
pub fn latest_filled_slot(words: &[u32]) -> Option<usize> {
    let n_slots = words.len() / WORDS_PER_RECORD;
    (0..n_slots).rev().find(|&i| {
        let start = i * WORDS_PER_RECORD;
        !is_all_zero_record(&words[start..start + WORDS_PER_RECORD])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::booster_tbt::{NO_BEAM, NO_BEAM_DATA};

    /// Build one 41-word record from the wire spec: swap each position/
    /// intensity float the same way the real IOC does (`f32::to_bits`
    /// then `rotate_left(16)`, `decode_word`'s documented inverse).
    fn record_words(
        date_bcd: u32,
        time_bcd: u32,
        turn: u32,
        n_turns: u32,
        cycle_type: u32,
        positions: [f32; 24],
        intensities: [f32; 6],
    ) -> Vec<u32> {
        record_words_with_extras(
            date_bcd,
            time_bcd,
            turn,
            n_turns,
            cycle_type,
            positions,
            intensities,
            [0.0; 6],
        )
    }

    /// `record_words` with the `extrainput[6]` tail spelled out — stuffed
    /// exactly like the positions are (`applyPosition` routes both through
    /// the same word-swap; see module doc).
    #[allow(clippy::too_many_arguments)]
    fn record_words_with_extras(
        date_bcd: u32,
        time_bcd: u32,
        turn: u32,
        n_turns: u32,
        cycle_type: u32,
        positions: [f32; 24],
        intensities: [f32; 6],
        extra_inputs: [f32; 6],
    ) -> Vec<u32> {
        let mut w = vec![date_bcd, time_bcd, turn, n_turns, cycle_type];
        w.extend(positions.iter().map(|p| p.to_bits().rotate_left(16)));
        w.extend(intensities.iter().map(|i| i.to_bits().rotate_left(16)));
        w.extend(extra_inputs.iter().map(|e| e.to_bits().rotate_left(16)));
        w
    }

    #[test]
    fn decodes_header_and_positions_and_intensities() {
        let mut positions = [1.5f32; 24];
        positions[3] = NO_BEAM;
        positions[7] = NO_BEAM_DATA;
        let intensities = [0.0, 1.0, 2.5, 0.0, 0.0, 3.25];
        let words = record_words(0x26080600, 0x14300000, 42, 8, 0x10, positions, intensities);

        let rec = decode_record(&words).unwrap();
        assert_eq!(rec.date_bcd, 0x26080600);
        assert_eq!(rec.time_bcd, 0x14300000);
        assert_eq!((rec.turn, rec.n_turns, rec.cycle_type), (42, 8, 0x10));
        assert_eq!(rec.positions[0], Some(1.5));
        assert_eq!(
            rec.positions[3], None,
            "NO_BEAM sentinel must collapse to None"
        );
        assert_eq!(
            rec.positions[7], None,
            "NO_BEAM_DATA sentinel must collapse to None"
        );
        assert_eq!(rec.positions[23], Some(1.5));
        assert_eq!(rec.intensities, [0.0, 1.0, 2.5, 0.0, 0.0, 3.25]);
    }

    #[test]
    fn intensity_sentinel_value_is_not_collapsed() {
        // Unlike positions, an intensity word that happens to numerically
        // equal NO_BEAM must NOT become a gap — intensity has no sentinel
        // convention (see module doc).
        let positions = [1.0f32; 24];
        let intensities = [NO_BEAM, 0.0, 0.0, 0.0, 0.0, 0.0];
        let words = record_words(0, 0, 0, 0, 0, positions, intensities);
        let rec = decode_record(&words).unwrap();
        assert_eq!(rec.intensities[0], NO_BEAM as f64);
    }

    /// `extrainput[6]` is decoded with the POSITION decoder: the same
    /// `rotate_left(16)` word-swap AND the same sentinel collapse (the front
    /// end pre-fills every populated extra-input slot with `NO_BEAM_DATA`,
    /// exactly as it does positions — module doc). This is the decode that
    /// makes crate06's `HPU6L`/`VPU6L`/`HPU7L`/`VPU7L` and crate24's
    /// `HPU3L`/`VPU3L` visible at all.
    #[test]
    fn decodes_extra_inputs_with_the_position_rules() {
        let extras = [1.25f32, -3.5, NO_BEAM, NO_BEAM_DATA, 0.0, 7.75];
        let words = record_words_with_extras(0, 0, 0, 0, 0, [0.0; 24], [0.0; 6], extras);

        let rec = decode_record(&words).unwrap();
        assert_eq!(rec.extra_inputs[0], Some(1.25));
        assert_eq!(rec.extra_inputs[1], Some(-3.5));
        assert_eq!(rec.extra_inputs[2], None, "NO_BEAM must collapse to a gap");
        assert_eq!(
            rec.extra_inputs[3], None,
            "NO_BEAM_DATA must collapse to a gap"
        );
        assert_eq!(
            rec.extra_inputs[4],
            Some(0.0),
            "an unpopulated slot is a literal 0.0"
        );
        assert_eq!(rec.extra_inputs[5], Some(7.75));
    }

    /// The extra-input words live at 35..41, AFTER the 6 intensity words —
    /// pin the offset so a future edit can't slide the two arrays into each
    /// other (they use different decoders).
    #[test]
    fn extra_inputs_read_the_last_six_words_not_the_intensity_words() {
        let words = record_words_with_extras(
            0,
            0,
            0,
            0,
            0,
            [0.0; 24],
            [11.0, 12.0, 13.0, 14.0, 15.0, 16.0],
            [21.0, 22.0, 23.0, 24.0, 25.0, 26.0],
        );
        assert_eq!(words.len(), WORDS_PER_RECORD);

        let rec = decode_record(&words).unwrap();
        assert_eq!(rec.intensities, [11.0, 12.0, 13.0, 14.0, 15.0, 16.0]);
        assert_eq!(
            rec.extra_inputs,
            [
                Some(21.0),
                Some(22.0),
                Some(23.0),
                Some(24.0),
                Some(25.0),
                Some(26.0)
            ]
        );
    }

    /// `value_at` is the only sanctioned way to read a slot, so an
    /// extra-input BPM can never be resolved against `positions` by mistake.
    #[test]
    fn value_at_resolves_both_arrays_and_guards_out_of_range() {
        let mut positions = [0.0f32; 24];
        positions[5] = 4.5;
        let words = record_words_with_extras(
            0,
            0,
            0,
            0,
            0,
            positions,
            [0.0; 6],
            [9.5, 0.0, 0.0, 0.0, 0.0, 0.0],
        );
        let rec = decode_record(&words).unwrap();

        assert_eq!(rec.value_at(RecordSlot::Position(5)), Some(4.5));
        assert_eq!(rec.value_at(RecordSlot::ExtraInput(0)), Some(9.5));
        // Same index, different array — must NOT alias.
        assert_eq!(rec.value_at(RecordSlot::Position(0)), Some(0.0));
        assert_eq!(rec.value_at(RecordSlot::Position(24)), None);
        assert_eq!(rec.value_at(RecordSlot::ExtraInput(6)), None);
    }

    #[test]
    fn too_short_errors() {
        assert_eq!(
            decode_record(&[0u32; 40]),
            Err(OrbitPacketError::TooShort(40))
        );
    }

    #[test]
    fn extra_trailing_words_are_ignored() {
        let mut words = record_words(1, 2, 3, 4, 5, [0.0; 24], [0.0; 6]);
        words.extend([0xDEADBEEF; 41]); // a second slot's worth, ignored
        let rec = decode_record(&words).unwrap();
        assert_eq!((rec.date_bcd, rec.time_bcd), (1, 2));
    }

    fn zero_slot() -> Vec<u32> {
        vec![0u32; WORDS_PER_RECORD]
    }

    fn filled_slot(turn: u32) -> Vec<u32> {
        record_words(0x26080600, 0x12000000, turn, 8, 0x10, [0.0; 24], [0.0; 6])
    }

    #[test]
    fn latest_filled_slot_picks_the_highest_nonzero_index() {
        let mut table = Vec::new();
        for t in [180, 452, 912] {
            table.extend(filled_slot(t));
        }
        for _ in 3..TABLE_SLOTS {
            table.extend(zero_slot());
        }
        assert_eq!(latest_filled_slot(&table), Some(2));
    }

    #[test]
    fn latest_filled_slot_none_when_every_slot_is_zero() {
        let table: Vec<u32> = (0..TABLE_SLOTS).flat_map(|_| zero_slot()).collect();
        assert_eq!(latest_filled_slot(&table), None);
    }

    #[test]
    fn latest_filled_slot_none_on_a_short_table() {
        assert_eq!(latest_filled_slot(&[0u32; 10]), None);
    }

    /// `bcdTimeGet(14:30:05)` builds `(1<<28)|(4<<24)|(3<<20)|(0<<16)|
    /// (0<<12)|(5<<8) = 0x1430_0500` (each digit's raw nibble value, not its
    /// ASCII byte — `bcdTimeGet` subtracts `0x30` from the `strftime` ASCII
    /// digit before shifting it in).
    #[test]
    fn format_bcd_time_decodes_the_documented_layout() {
        assert_eq!(format_bcd_time(0x1430_0500), "14:30:05");
        assert_eq!(format_bcd_time(0x0000_0000), "00:00:00");
        assert_eq!(format_bcd_time(0x2359_5900), "23:59:59");
    }

    // --- Round 7 Task 1: enumerate_records (FLASH_ORBIT_H golden tests) ---

    /// Golden: a multi-record buffer with zero slots interleaved — only the
    /// non-zero slots are returned, each paired with its own slot index, in
    /// ascending slot order (the flat buffer's own order — see doc comment,
    /// FLASH_ORBIT_H's slot order does NOT encode recency, unlike CLOSED).
    #[test]
    fn enumerate_records_skips_zero_slots_and_keeps_slot_indices() {
        let mut table = Vec::new();
        table.extend(zero_slot()); // slot 0: zero
        table.extend(filled_slot(180)); // slot 1: turn=180
        table.extend(zero_slot()); // slot 2: zero
        table.extend(filled_slot(452)); // slot 3: turn=452
        table.extend(zero_slot()); // slot 4: zero

        let recs = enumerate_records(&table);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].0, 1);
        assert_eq!(recs[0].1.turn, 180);
        assert_eq!(recs[1].0, 3);
        assert_eq!(recs[1].1.turn, 452);
    }

    /// Golden: every slot all-zero (nothing pushed yet) -> empty result, not
    /// a panic or a spurious "record" of all-zero fields.
    #[test]
    fn enumerate_records_all_zero_is_empty() {
        let table: Vec<u32> = (0..TABLE_SLOTS).flat_map(|_| zero_slot()).collect();
        assert!(enumerate_records(&table).is_empty());
    }

    /// Golden: a partial trailing chunk (fewer than 41 words left over) is
    /// simply not decoded — integer division drops it, same convention
    /// `latest_filled_slot` uses; must not panic on the short remainder.
    #[test]
    fn enumerate_records_ignores_a_partial_trailing_chunk() {
        let mut table = filled_slot(912); // one whole slot, 41 words
        table.extend([0xDEADBEEFu32; 17]); // partial second slot, < 41 words

        let recs = enumerate_records(&table);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0], (0, decode_record(&filled_slot(912)).unwrap()));
    }

    /// Golden: the full 100-slot FLASH_ORBIT_H shape — a real flash event
    /// pushes 8 records; `enumerate_records` returns all 8 regardless of
    /// where in the 100-slot table they landed, alongside the zero-padded
    /// remainder correctly skipped.
    #[test]
    fn enumerate_records_handles_a_full_100_slot_table_with_one_events_8_records() {
        let mut table = Vec::new();
        // One flash event's 8 records (turn = firstTurn + idx*skipTurns,
        // e.g. firstTurn=10, skipTurns=5), landing in slots 0..8.
        for idx in 0..8u32 {
            table.extend(filled_slot(10 + idx * 5));
        }
        for _ in 8..TABLE_SLOTS {
            table.extend(zero_slot());
        }

        let recs = enumerate_records(&table);
        assert_eq!(recs.len(), 8);
        let turns: Vec<u32> = recs.iter().map(|(_, r)| r.turn).collect();
        assert_eq!(turns, vec![10, 15, 20, 25, 30, 35, 40, 45]);
    }

    #[test]
    fn latest_filled_slot_handles_a_full_100_slot_table() {
        let mut table = Vec::new();
        for i in 0..TABLE_SLOTS {
            if i < 12 {
                table.extend(filled_slot(180 + i as u32));
            } else {
                table.extend(zero_slot());
            }
        }
        assert_eq!(latest_filled_slot(&table), Some(11));
    }
}
