//! Linac beamline ordering.
//!
//! Derived, not tabulated: `linac::MODULES` is already emitted in beamline
//! order by the generator (the linac-bpm MASTER_LIST runs LEL tanks 2-5 →
//! HEL transition and modules 1-7 → the 400 MeV line), so ordering is a
//! filter over that roster rather than a second list that could drift.
//!
//! Inter-crate order is first-appearance-in-namespace, which already
//! matches the beamline; intra-crate order (which module comes first
//! within one crate) is a separate concern the generator resolves
//! per-crate: ascending BPM station number where the naming exposes one
//! (`BPH<n>`/`BPV<n>`, a bare physical station number — currently only
//! B400BPM1), else ascending module-slot number. See
//! `scripts/gen-linac-registry.py`'s module docstring. Getting this wrong
//! draws that section of the beamline strip backwards without changing
//! anything the section-contiguity test below can see — see
//! `bp_numbered_crates_run_in_ascending_station_order`.

use crate::linac::{ModuleDef, MODULES};
use crate::model::Plane;

/// Beamline sections, upstream to downstream, with their trace colours.
pub const SECTIONS: [(&str, (u8, u8, u8)); 3] = [
    ("LEL", (116, 230, 252)),   // low-energy Linac, tanks 2-5
    ("HEL", (181, 230, 133)),   // high-energy Linac, transition + modules 1-7
    ("400MeV", (255, 184, 20)), // the 400 MeV line to Booster
];

pub fn section_color(section: &str) -> (u8, u8, u8) {
    SECTIONS
        .iter()
        .find(|(k, _)| *k == section)
        .map(|(_, c)| *c)
        .unwrap_or((136, 136, 136))
}

/// Every BPM segment of one plane, in beamline order.
pub fn beamline_order(plane: Plane) -> Vec<&'static str> {
    MODULES
        .iter()
        .filter_map(|m| match plane {
            Plane::Horizontal => m.h(),
            Plane::Vertical => m.v(),
        })
        .collect()
}

/// Every BPM location in beamline order. One entry per module — this is the
/// x-axis of the beamline strip, so a location with only one live plane still
/// occupies its slot rather than shifting everything downstream.
pub fn locations() -> &'static [ModuleDef] {
    &MODULES
}

/// Short axis label for a location: the H segment where there is one, else
/// the V segment.
pub fn location_label(m: &ModuleDef) -> &'static str {
    m.h().or(m.v()).unwrap_or("—")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linac::{linac_system, BPM_CHANNELS};
    use std::collections::HashSet;

    #[test]
    fn beamline_order_covers_the_roster_exactly() {
        // The MI-8 lattice invariant: ordering and roster cannot drift apart.
        let h = beamline_order(Plane::Horizontal);
        let v = beamline_order(Plane::Vertical);
        assert_eq!(h.len() + v.len(), BPM_CHANNELS);

        let ordered: HashSet<&str> = h.iter().chain(v.iter()).copied().collect();
        let roster: HashSet<String> = linac_system().all_bpms().map(|b| b.name.clone()).collect();
        let roster: HashSet<&str> = roster.iter().map(|s| s.as_str()).collect();
        assert_eq!(ordered, roster);
    }

    #[test]
    fn locations_are_one_per_module_and_upstream_first() {
        assert_eq!(locations().len(), 65);
        assert_eq!(locations()[0].crate_name, "LNBP01");
        assert_eq!(locations()[0].section, "LEL");
        assert_eq!(locations().last().unwrap().section, "400MeV");
    }

    #[test]
    fn sections_run_upstream_to_downstream_without_interleaving() {
        // A section must be contiguous or the strip's x-axis is meaningless.
        let mut seen = Vec::new();
        for m in locations() {
            if seen.last().copied() != Some(m.section) {
                assert!(
                    !seen.contains(&m.section),
                    "section {} reappears after another",
                    m.section
                );
                seen.push(m.section);
            }
        }
        assert_eq!(seen, vec!["LEL", "HEL", "400MeV"]);
    }

    #[test]
    fn the_single_plane_location_keeps_its_slot() {
        // B400BPM4:MOD1 has no horizontal, but must still occupy an x slot.
        let idx = locations()
            .iter()
            .position(|m| m.token() == "B400BPM4:MOD1")
            .expect("the vertical-only location is in the beamline");
        assert_eq!(location_label(&locations()[idx]), "VPQ11");
    }

    #[test]
    fn every_section_has_a_distinct_color() {
        assert_ne!(section_color("LEL"), section_color("HEL"));
        assert_ne!(section_color("HEL"), section_color("400MeV"));
        assert_eq!(section_color("nonexistent"), (136, 136, 136));
    }

    #[test]
    fn bp_numbered_crates_run_in_ascending_station_order() {
        // The section-contiguity test above only sees which section a
        // module belongs to, never the order of modules WITHIN a section
        // or crate -- it cannot catch B400BPM1 having been emitted
        // MOD0->BP204, MOD1->BP203, MOD2->BP202, MOD5->BP201 (descending
        // station number, i.e. backwards beam order) while every section
        // still reports contiguous. A module named `BPH<n>`/`BPV<n>` (a
        // bare station number, unlike `BPH2OT`- or `D02BPH`-style names
        // that mix in a direction/transition code) carries its beam
        // position directly in its name, so any crate built entirely from
        // that naming must run ascending or the beamline strip draws that
        // crate's trajectory backwards.
        fn station_number(seg: &str) -> Option<u32> {
            let rest = seg
                .strip_prefix("BPH")
                .or_else(|| seg.strip_prefix("BPV"))?;
            rest.parse().ok()
        }

        let mut checked_any_crate = false;
        for crate_name in crate::linac::CRATES {
            let mods = crate::linac::crate_modules(crate_name);
            let numbers: Option<Vec<u32>> = mods
                .iter()
                .map(|m| m.devices.iter().find_map(|(seg, _)| station_number(seg)))
                .collect();
            let Some(numbers) = numbers else { continue };
            if numbers.is_empty() {
                continue;
            }
            checked_any_crate = true;
            let mut ascending = numbers.clone();
            ascending.sort_unstable();
            assert_eq!(
                numbers, ascending,
                "{crate_name}'s BP-station modules are not in ascending \
                 (beam-direction) order: {numbers:?}"
            );
        }
        assert!(
            checked_any_crate,
            "no crate matched the bare BP<n> naming -- test is vacuous"
        );

        // The concrete regression: B400BPM1 must read 201, 202, 203, 204.
        let b400bpm1 = crate::linac::crate_modules("B400BPM1");
        let numbers: Vec<u32> = b400bpm1
            .iter()
            .filter_map(|m| m.devices.iter().find_map(|(seg, _)| station_number(seg)))
            .collect();
        assert_eq!(numbers, vec![201, 202, 203, 204]);
    }
}
