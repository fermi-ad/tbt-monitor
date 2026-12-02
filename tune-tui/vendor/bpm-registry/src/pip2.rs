//! LIINAC (PIP-II / LINAC2) EPICS PV-name builders. The system roster itself is
//! built from the lattice (`crate::lattice`); this module owns the per-unit PV
//! naming. Source of truth: bidaq-bpm `docs/EPICS_PV_HANDOFF.md` (SL-namespace
//! rename, 2026-06-29).
//!
//! The lattice keeps the canonical accelerator names (`SCL-MEBT-BPM-0010_H`);
//! the IOC PV leaf is *derived* from it by [`pv_leaf_prefix`]: the redundant
//! `SCL-` linac prefix is dropped (the `SL` root already means the SC linac) and
//! the `-`/`_` separators become `:` — BTL keeps its prefix, test-node leaves
//! pass through. So:
//!   dual (SCL):   `SL:<MTCA>:MEBT:BPM:0010:H_POS`, `…:V_POS`, …
//!   single (BTL): `SL:<MTCA>:BTL:ARC2:XBPM:0101_POS`  (X/Y already in the name)

pub use crate::lattice::pip2_system;

/// Convert a lattice unit prefix to the IOC PV leaf prefix:
///   `SCL-MEBT-BPM-0010_H` → `MEBT:BPM:0010:H`,
///   `BTL-ARC2-XBPM-0101`  → `BTL:ARC2:XBPM:0101`,
///   `BPM_H1` (test node)  → `BPM_H1` (unchanged).
pub fn pv_leaf_prefix(unit_prefix: &str) -> String {
    if let Some(rest) = unit_prefix.strip_prefix("SCL-") {
        rest.replace(['-', '_'], ":")
    } else if unit_prefix.starts_with("BTL-") {
        unit_prefix.replace('-', ":")
    } else {
        unit_prefix.to_string()
    }
}

pub struct Pip2Pv;

impl Pip2Pv {
    /// `<pv_prefix>:<leaf_prefix>_<suffix>` — the generic per-unit waveform leaf.
    pub fn leaf(pv_prefix: &str, unit_prefix: &str, suffix: &str) -> String {
        format!("{pv_prefix}:{}_{suffix}", pv_leaf_prefix(unit_prefix))
    }
    pub fn position(pv_prefix: &str, unit_prefix: &str) -> String {
        Self::leaf(pv_prefix, unit_prefix, "POS")
    }
    pub fn intensity(pv_prefix: &str, unit_prefix: &str) -> String {
        Self::leaf(pv_prefix, unit_prefix, "INT")
    }
    pub fn iq(pv_prefix: &str, unit_prefix: &str, iq: char, ab: char) -> String {
        Self::leaf(pv_prefix, unit_prefix, &format!("{iq}_{ab}"))
    }
    pub fn magnitude(pv_prefix: &str, unit_prefix: &str, ab: char) -> String {
        Self::leaf(pv_prefix, unit_prefix, &format!("MAG_{ab}"))
    }
    pub fn phase(pv_prefix: &str, unit_prefix: &str, ab: char) -> String {
        Self::leaf(pv_prefix, unit_prefix, &format!("PHASE_{ab}"))
    }
    pub fn raw_adc(pv_prefix: &str, ch: u8) -> String {
        format!("{pv_prefix}:RAW_CH{ch}")
    }
    /// The RPC `subkey` for a unit waveform (the leaf without the digitizer
    /// prefix), e.g. `MEBT:BPM:0010:H_POS`.
    pub fn subkey(unit_prefix: &str, suffix: &str) -> String {
        format!("{}_{suffix}", pv_leaf_prefix(unit_prefix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaf_prefix_transform() {
        assert_eq!(pv_leaf_prefix("SCL-MEBT-BPM-0010_H"), "MEBT:BPM:0010:H");
        assert_eq!(
            pv_leaf_prefix("SCL-PROTO-SSR1-BPM-0101_H"),
            "PROTO:SSR1:BPM:0101:H"
        );
        assert_eq!(pv_leaf_prefix("BTL-ARC2-XBPM-0101"), "BTL:ARC2:XBPM:0101");
        assert_eq!(pv_leaf_prefix("BPM_H1"), "BPM_H1"); // test node, unchanged
    }

    #[test]
    fn dual_plane_pv_families() {
        let p = "SL:MTCA1-1";
        assert_eq!(
            Pip2Pv::position(p, "SCL-MEBT-BPM-0010_H"),
            "SL:MTCA1-1:MEBT:BPM:0010:H_POS"
        );
        assert_eq!(
            Pip2Pv::intensity(p, "SCL-MEBT-BPM-0010_V"),
            "SL:MTCA1-1:MEBT:BPM:0010:V_INT"
        );
        assert_eq!(
            Pip2Pv::iq(p, "SCL-MEBT-BPM-0010_H", 'I', 'A'),
            "SL:MTCA1-1:MEBT:BPM:0010:H_I_A"
        );
        assert_eq!(
            Pip2Pv::magnitude(p, "SCL-MEBT-BPM-0010_H", 'B'),
            "SL:MTCA1-1:MEBT:BPM:0010:H_MAG_B"
        );
        assert_eq!(
            Pip2Pv::phase(p, "SCL-MEBT-BPM-0010_V", 'A'),
            "SL:MTCA1-1:MEBT:BPM:0010:V_PHASE_A"
        );
    }

    #[test]
    fn single_plane_btl_pv() {
        assert_eq!(
            Pip2Pv::position("SL:MTCA5-2", "BTL-ARC2-XBPM-0101"),
            "SL:MTCA5-2:BTL:ARC2:XBPM:0101_POS"
        );
    }

    #[test]
    fn raw_adc_and_subkey() {
        assert_eq!(Pip2Pv::raw_adc("SL:MTCA1-1", 7), "SL:MTCA1-1:RAW_CH7");
        assert_eq!(
            Pip2Pv::subkey("SCL-MEBT-BPM-0010_H", "POS"),
            "MEBT:BPM:0010:H_POS"
        );
    }
}
