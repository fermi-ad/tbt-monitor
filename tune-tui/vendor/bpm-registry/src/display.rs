//! Pure display helpers: compact BPM labels and the digitizer→BPM (MTCA→BPM)
//! reference map shown in the orbit view. No EPICS dependency — unit-tested
//! offline.

use crate::lattice::UNITS;
use crate::model::Plane;
use crate::System;

/// Shorten a BPM name to a compact `<SECTION>-<NUM>` axis label.
///
/// Handles every form the name can arrive in — the canonical lattice prefix
/// (`SCL-MEBT-BPM-0010_H`), the new colon PV leaf / RPC subkey
/// (`MEBT:BPM:0010:H_POS`), and the RPC reply name that prepends the digitizer
/// (`MTCA1-1:MEBT:BPM:0010:H_POS`). Drops the digitizer, the `_<signal>` suffix,
/// the family (`SCL`/`BTL`) and kind (`BPM`/`XBPM`/`YBPM`) tokens, and the bare
/// plane token (`H`/`V`). Falls back to the base when nothing else remains
/// (e.g. the `BPM_H1` test-node names → `BPM`).
pub fn short_bpm_label(name: &str) -> String {
    // Drop a leading `<digitizer>:` (reply names start with `MTCA…:`).
    let sub = match name.split_once(':') {
        Some((head, rest)) if head.starts_with("MTCA") => rest,
        _ => name,
    };
    // Unify `:`/`-` separators, then cut the `_<signal>` suffix.
    let unified = sub.replace(':', "-");
    let base = unified.split('_').next().unwrap_or(&unified);
    let tokens: Vec<&str> = base
        .split('-')
        .filter(|t| !matches!(*t, "SCL" | "BTL" | "BPM" | "XBPM" | "YBPM" | "H" | "V"))
        .collect();
    if tokens.is_empty() {
        base.to_string()
    } else {
        tokens.join("-")
    }
}

/// Build the MTCA→BPM reference map: one entry per digitizer, in beam order,
/// with that digitizer's BPMs as deduplicated short labels (the `_H`/`_V`
/// plane units of one physical BPM collapse to a single label).
pub fn mtca_bpm_map(system: &System) -> Vec<(String, Vec<String>)> {
    system
        .digitizers
        .iter()
        .map(|d| {
            let mut bpms: Vec<String> = Vec::new();
            for b in &d.bpms {
                let s = short_bpm_label(&b.name);
                if !bpms.contains(&s) {
                    bpms.push(s);
                }
            }
            (d.name.clone(), bpms)
        })
        .collect()
}

/// The compact BPM labels for one `machine=` section and plane, in lattice
/// (beam) order — the expected ORBIT_RPC reply order. Used to label the orbit
/// axes even before/without data.
pub fn section_bpm_labels(machine: &str, plane: Plane) -> Vec<String> {
    UNITS
        .iter()
        .filter(|u| u.section == machine && u.plane == plane)
        .map(|u| short_bpm_label(u.prefix))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lattice::pip2_system;

    #[test]
    fn short_label_strips_digitizer_family_kind_and_signal() {
        // Canonical lattice form.
        assert_eq!(short_bpm_label("SCL-MEBT-BPM-0010_H"), "MEBT-0010");
        assert_eq!(short_bpm_label("BTL-ARC2-XBPM-0101"), "ARC2-0101");
        assert_eq!(short_bpm_label("BTL-BAL-YBPM-0101"), "BAL-0101");
    }

    #[test]
    fn short_label_handles_new_colon_namespace() {
        // New SL: PV leaf / RPC subkey + digitizer-prefixed reply names.
        assert_eq!(short_bpm_label("MEBT:BPM:0010:H_POS"), "MEBT-0010");
        assert_eq!(short_bpm_label("MTCA1-1:MEBT:BPM:0010:H_POS"), "MEBT-0010");
        assert_eq!(
            short_bpm_label("MTCA2-1:PROTO:SSR1:BPM:0101:V_POS"),
            "PROTO-SSR1-0101"
        );
        assert_eq!(
            short_bpm_label("MTCA5-2:BTL:ARC2:XBPM:0101_POS"),
            "ARC2-0101"
        );
    }

    #[test]
    fn short_label_keeps_extra_section_token() {
        // PROTO BPMs carry an extra SSR1 token; keep it for disambiguation.
        assert_eq!(
            short_bpm_label("SCL-PROTO-SSR1-BPM-0101_H_POS"),
            "PROTO-SSR1-0101"
        );
    }

    #[test]
    fn short_label_falls_back_for_test_nodes() {
        assert_eq!(short_bpm_label("MTCAT1-1:BPM_H1"), "BPM");
    }

    #[test]
    fn section_labels_match_units_for_plane() {
        let h = section_bpm_labels("SCL-MEBT", Plane::Horizontal);
        assert_eq!(h.first().map(String::as_str), Some("MEBT-0010"));
        assert!(h.iter().all(|l| l.starts_with("MEBT-")));
        // SCL-MEBT has 11 dual-plane BPMs → 11 H labels and 11 V labels.
        let v = section_bpm_labels("SCL-MEBT", Plane::Vertical);
        assert_eq!(h.len(), v.len());
        assert!(!h.is_empty());
    }

    #[test]
    fn mtca_map_dedups_planes_and_keeps_order() {
        let sys = pip2_system();
        let map = mtca_bpm_map(&sys);
        assert_eq!(map[0].0, "MTCA1-1");
        // MTCA1-1 hosts SCL-MEBT-BPM-0010 (_H/_V) and -0020 (_H/_V) → two labels.
        assert_eq!(map[0].1, vec!["MEBT-0010", "MEBT-0020"]);
        // One entry per digitizer (52 = 50 production + 2 test).
        assert_eq!(map.len(), sys.digitizers.len());
    }
}
