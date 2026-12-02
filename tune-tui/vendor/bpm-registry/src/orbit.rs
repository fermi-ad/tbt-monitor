//! Orbit specification per system. Two shapes:
//!   - `LiveArrays` (IOTA): subscribe to whole-machine H/V/Intensity array PVs.
//!   - `SectionRpc` (LIINAC): on-demand `ORBIT_RPC machine=<section>` per the
//!     real BIDAQ-BPM backend; labels come from the RPC reply, event windows are
//!     resolved through `ON_EVENT_RPC`.
//!
//! Pure — no EPICS dependency.

use crate::iota::{iota_system, IotaPv};
use crate::lattice::{SECTIONS, UNITS};
use crate::model::{Plane, System, SystemId};

/// LIINAC `SL:` RPC endpoints (PVA-only NTURI RPCs).
pub const ORBIT_RPC: &str = "SL:ORBIT_RPC";
pub const ON_EVENT_RPC: &str = "SL:ON_EVENT_RPC";

/// One selectable orbit section: the `machine=` selector, a display color, and a
/// representative `{digitizer, subkey}` source used to resolve a TCLK event time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrbitSection {
    pub key: &'static str,
    pub color: (u8, u8, u8),
    pub event_source: Option<(String, String)>,
}

/// Everything the orbit view needs to render and request a system's orbit.
#[derive(Debug, Clone)]
pub enum OrbitSpec {
    /// Whole-machine live arrays (IOTA).
    LiveArrays {
        h_pv: String,
        v_pv: String,
        i_pv: String,
        h_labels: Vec<String>,
        v_labels: Vec<String>,
        i_labels: Vec<String>,
    },
    /// On-demand per-section RPC (LIINAC).
    SectionRpc {
        orbit_endpoint: String,
        on_event_endpoint: String,
        sections: Vec<OrbitSection>,
    },
    /// Per-BPM scalar monitors assembled into an orbit (MI-8).
    ScalarOrbit {
        /// (label, beam_pv, cal_pv) per plot, in beamline order.
        h: Vec<(String, String, String)>,
        v: Vec<(String, String, String)>,
        i: Vec<(String, String, String)>,
    },
}

/// Build the LIINAC orbit sections from the lattice: one per `machine=` selector,
/// each carrying the section's first horizontal source for event resolution.
fn liinac_sections() -> Vec<OrbitSection> {
    SECTIONS
        .iter()
        .map(|s| {
            let event_source = UNITS
                .iter()
                .find(|u| u.section == s.key && u.plane == Plane::Horizontal)
                .map(|u| {
                    (
                        u.digitizer.to_string(),
                        crate::pip2::Pip2Pv::subkey(u.prefix, "POS"),
                    )
                });
            OrbitSection {
                key: s.key,
                color: s.color,
                event_source,
            }
        })
        .collect()
}

pub fn orbit_spec(sys: &System) -> Option<OrbitSpec> {
    match sys.id {
        // Its dashboard reads the orbit-builder's PVs itself.
        SystemId::Dring => None,
        SystemId::Iota => {
            let labels: Vec<String> = iota_system().all_bpms().map(|b| b.name.clone()).collect();
            Some(OrbitSpec::LiveArrays {
                h_pv: IotaPv::orbit_h(),
                v_pv: IotaPv::orbit_v(),
                i_pv: IotaPv::orbit_i(),
                h_labels: labels.clone(),
                v_labels: labels.clone(),
                i_labels: labels,
            })
        }
        SystemId::Pip2 => Some(OrbitSpec::SectionRpc {
            orbit_endpoint: ORBIT_RPC.to_string(),
            on_event_endpoint: ON_EVENT_RPC.to_string(),
            sections: liinac_sections(),
        }),
        SystemId::Mi8 => {
            use crate::mi8::{card_of, Mi8Pv};
            use crate::mi8_lattice::{full_order, H_ORDER, V_ORDER};
            let tuple = |bpm: &'static str, which: &str| {
                let card = card_of(bpm).unwrap();
                (
                    bpm.to_string(),
                    Mi8Pv::bpm_scalar(card, false, bpm, which),
                    Mi8Pv::bpm_scalar(card, true, bpm, which),
                )
            };
            Some(OrbitSpec::ScalarOrbit {
                h: H_ORDER.iter().map(|b| tuple(b, "POSITION_AVG")).collect(),
                v: V_ORDER.iter().map(|b| tuple(b, "POSITION_AVG")).collect(),
                i: full_order()
                    .into_iter()
                    .map(|b| tuple(b, "INTENSITY_AVG"))
                    .collect(),
            })
        }
        SystemId::Booster => {
            /// **HAZARDS:**
            /// - **FLASH_ORBIT_POS**: Arrives as a raw u32 holding plain float32 bits (see `booster_tbt::decode_flash_pos`).
            ///   Any consumer must decode via [`booster_tbt::decode_flash_pos`].
            /// - **INTENSITY**: Here this is an ARRAY PV that [`OrbitView`]'s scalar drain cannot consume.
            ///   MI-8 uses scalar `INTENSITY_AVG` instead.
            ///
            /// **Note:** This arm is currently unreached; Booster dispatches to `Body::Booster`, never `Body::Tabbed`.
            use crate::booster::BoosterPv;
            use crate::booster_lattice::ring_order;
            // Booster has no CAL variant, so beam and cal PVs are the same.
            let tuple = |bpm: &'static str, field: &str| {
                let pv = BoosterPv::bpm(bpm, field);
                (bpm.to_string(), pv.clone(), pv)
            };
            let h = ring_order(Plane::Horizontal);
            let v = ring_order(Plane::Vertical);
            let i: Vec<&'static str> = h.iter().chain(v.iter()).copied().collect();
            Some(OrbitSpec::ScalarOrbit {
                h: h.into_iter().map(|b| tuple(b, "FLASH_ORBIT_POS")).collect(),
                v: v.into_iter().map(|b| tuple(b, "FLASH_ORBIT_POS")).collect(),
                i: i.into_iter().map(|b| tuple(b, "INTENSITY")).collect(),
            })
        }
        SystemId::Linac => {
            // Linac dispatches to `Body::Linac`, so like Booster this arm is
            // not reached by the tabbed orbit view today; it exists so the
            // system is complete and the match stays exhaustive.
            //
            // There is no CAL variant and no separate intensity scalar: the
            // 2013 modules publish POSITION (mm, NaN when a module is not
            // responding) and RAW counts, nothing equivalent to MI-8's
            // INTENSITY_AVG. The intensity series is therefore empty rather
            // than being faked from RAW, which is a position quantity.
            use crate::linac::{crate_of, LinacPv};
            use crate::linac_lattice::beamline_order;
            let tuple = |bpm: &'static str| {
                let pv = LinacPv::bpm(crate_of(bpm).unwrap(), bpm, "POSITION");
                (bpm.to_string(), pv.clone(), pv)
            };
            Some(OrbitSpec::ScalarOrbit {
                h: beamline_order(Plane::Horizontal)
                    .into_iter()
                    .map(tuple)
                    .collect(),
                v: beamline_order(Plane::Vertical)
                    .into_iter()
                    .map(tuple)
                    .collect(),
                i: Vec::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pip2::pip2_system;

    #[test]
    fn iota_spec_is_live_arrays_with_22_labels() {
        match orbit_spec(&iota_system()).unwrap() {
            OrbitSpec::LiveArrays { h_pv, h_labels, .. } => {
                assert_eq!(h_pv, "N:PBORBITH");
                assert_eq!(h_labels.len(), 22);
            }
            _ => panic!("IOTA should be LiveArrays"),
        }
    }

    #[test]
    fn mi8_scalar_orbit_spec() {
        let spec = orbit_spec(&crate::mi8::mi8_system()).unwrap();
        match spec {
            OrbitSpec::ScalarOrbit { h, v, i } => {
                assert_eq!(h.len(), 37);
                assert_eq!(v.len(), 39);
                assert_eq!(i.len(), 76);
                assert_eq!(h[0].0, "HPVB1U");
                assert_eq!(h[0].1, "MI:MI8:BPM:BGW:1:1:HPVB1U:POSITION_AVG");
                assert_eq!(h[0].2, "MI:MI8:BPM:BGW:1:1:CAL:HPVB1U:POSITION_AVG");
            }
            _ => panic!("MI-8 should be ScalarOrbit"),
        }
    }

    #[test]
    fn booster_scalar_orbit_spec() {
        use crate::booster::booster_system;
        let spec = orbit_spec(&booster_system()).unwrap();
        match spec {
            OrbitSpec::ScalarOrbit { h, v, i } => {
                assert_eq!(h.len() + v.len(), 102);
                assert_eq!(i.len(), 102);
                assert_eq!(h[0].0, "HP01S");
                assert_eq!(h[0].1, "BOOSTER:BPM:HP01S:FLASH_ORBIT_POS");
                // Booster has no CAL variant: beam and cal PVs are identical.
                assert_eq!(h[0].1, h[0].2);
                assert_eq!(i[0].1, "BOOSTER:BPM:HP01S:INTENSITY");
            }
            _ => panic!("Booster should be ScalarOrbit"),
        }
    }

    #[test]
    fn liinac_spec_is_section_rpc_with_13_sections() {
        match orbit_spec(&pip2_system()).unwrap() {
            OrbitSpec::SectionRpc {
                orbit_endpoint,
                on_event_endpoint,
                sections,
            } => {
                assert_eq!(orbit_endpoint, "SL:ORBIT_RPC");
                assert_eq!(on_event_endpoint, "SL:ON_EVENT_RPC");
                assert_eq!(sections.len(), 13);
                assert_eq!(sections[0].key, "SCL-MEBT");
                // First H source of SCL-MEBT = MTCA1-1 / MEBT:BPM:0010:H_POS.
                assert_eq!(
                    sections[0].event_source,
                    Some(("MTCA1-1".to_string(), "MEBT:BPM:0010:H_POS".to_string()))
                );
            }
            _ => panic!("LIINAC should be SectionRpc"),
        }
    }
}
