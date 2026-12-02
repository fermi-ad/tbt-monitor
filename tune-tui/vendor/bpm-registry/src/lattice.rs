//! PIP-II / LIINAC lattice: the BPM↔digitizer↔PV assignment, derived from
//! `data/pip2_bpms.tsv` via `scripts/gen_lattice.py` (which ports bidaq-bpm's
//! `generate_configs.py:build_cards`). Pure — no EPICS dependency.
//!
//! `lattice_data::UNITS` is the generated source of truth: one entry per plane
//! unit (2 ADC channels) in beam order across the 50 production digitizers. The
//! two real-hardware test nodes carry generic `BPM_H1/V1/H2/V2` leaves instead.

use crate::model::{Bpm, Digitizer, Plane, System, SystemId};

#[path = "lattice_data.rs"]
mod lattice_data;
pub use lattice_data::{LatticeUnit, SectionDef, SECTIONS, UNITS};

/// Test-node digitizers: real hardware, generic leaves, no simulator controls.
pub const TEST_NODES: [&str; 2] = ["MTCAT1-1", "MTCAT1-2"];

/// Generic plane-unit leaf prefixes carried by each test node.
pub const TEST_UNITS: [(&str, Plane); 4] = [
    ("BPM_H1", Plane::Horizontal),
    ("BPM_V1", Plane::Vertical),
    ("BPM_H2", Plane::Horizontal),
    ("BPM_V2", Plane::Vertical),
];

/// Build the LIINAC `System`: one `Digitizer` per MTCA card (production cards in
/// beam order, then the two test nodes). Each plane unit becomes a `Bpm` whose
/// `name` is the unit's leaf prefix (the real lattice name for production cards).
pub fn pip2_system() -> System {
    let mut digitizers: Vec<Digitizer> = Vec::new();

    // Production cards, preserving first-appearance (beam) order.
    for u in UNITS {
        let bpm = Bpm {
            name: u.prefix.to_string(),
            plane: u.plane,
        };
        match digitizers.last_mut() {
            Some(d) if d.name == u.digitizer => d.bpms.push(bpm),
            _ => digitizers.push(Digitizer {
                name: u.digitizer.to_string(),
                pv_prefix: format!("SL:{}", u.digitizer),
                bpms: vec![bpm],
            }),
        }
    }

    // Real-hardware test nodes with generic leaves.
    for node in TEST_NODES {
        digitizers.push(Digitizer {
            name: node.to_string(),
            pv_prefix: format!("SL:{node}"),
            bpms: TEST_UNITS
                .iter()
                .map(|(n, p)| Bpm {
                    name: (*n).to_string(),
                    plane: *p,
                })
                .collect(),
        });
    }

    System {
        id: SystemId::Pip2,
        digitizers,
    }
}

/// The digitizer hosting a given unit prefix, plus that digitizer's PV prefix.
/// Used to build `{digitizer, subkey}` RPC sources for a section's BPMs.
pub fn unit_by_prefix(prefix: &str) -> Option<&'static LatticeUnit> {
    UNITS.iter().find(|u| u.prefix == prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lattice_has_124_bpms_191_units_50_digitizers() {
        let bpms: std::collections::HashSet<_> = UNITS.iter().map(|u| u.bpm_name).collect();
        assert_eq!(bpms.len(), 124);
        assert_eq!(UNITS.len(), 191); // 67 dual×2 + 57 single×1
        let digis: std::collections::HashSet<_> = UNITS.iter().map(|u| u.digitizer).collect();
        assert_eq!(digis.len(), 50);
    }

    #[test]
    fn thirteen_sections_in_beam_order() {
        assert_eq!(SECTIONS.len(), 13);
        assert_eq!(SECTIONS[0].key, "SCL-MEBT");
        assert_eq!(SECTIONS[7].key, "SCL-SAD");
        assert_eq!(SECTIONS.last().unwrap().key, "BTL-BAL");
    }

    #[test]
    fn first_dual_card_channel_assignment() {
        // MTCA1-1 hosts SCL-MEBT-BPM-0010 (_H ch0,1 / _V ch2,3) and -0020 (ch4-7).
        let u: Vec<_> = UNITS.iter().filter(|u| u.digitizer == "MTCA1-1").collect();
        assert_eq!(u.len(), 4);
        assert_eq!(
            (u[0].prefix, u[0].ch_a, u[0].ch_b),
            ("SCL-MEBT-BPM-0010_H", 0, 1)
        );
        assert_eq!(
            (u[1].prefix, u[1].ch_a, u[1].ch_b),
            ("SCL-MEBT-BPM-0010_V", 2, 3)
        );
        assert_eq!(
            (u[2].prefix, u[2].ch_a, u[2].ch_b),
            ("SCL-MEBT-BPM-0020_H", 4, 5)
        );
        assert_eq!(
            (u[3].prefix, u[3].ch_a, u[3].ch_b),
            ("SCL-MEBT-BPM-0020_V", 6, 7)
        );
    }

    #[test]
    fn single_plane_btl_unit_uses_bare_name() {
        let u = unit_by_prefix("BTL-ARC2-XBPM-0101").unwrap();
        assert_eq!(u.bpm_name, "BTL-ARC2-XBPM-0101");
        assert_eq!(u.plane, Plane::Horizontal);
        assert_eq!(u.section, "BTL-ARC2");
        assert_eq!((u.ch_a, u.ch_b), (0, 1));
    }

    #[test]
    fn system_has_52_digitizers_test_nodes_last() {
        let s = pip2_system();
        assert_eq!(s.digitizers.len(), 52); // 50 production + 2 test
        assert_eq!(s.digitizers[0].name, "MTCA1-1");
        assert_eq!(s.digitizers[0].pv_prefix, "SL:MTCA1-1");
        assert_eq!(s.digitizers[50].name, "MTCAT1-1");
        assert_eq!(s.digitizers.last().unwrap().name, "MTCAT1-2");
        // Test nodes carry the 4 generic units.
        assert_eq!(s.digitizers[50].bpms.len(), 4);
        assert_eq!(s.digitizers[50].bpms[0].name, "BPM_H1");
    }
}
