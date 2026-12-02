//! Flat enumeration of every selectable waveform signal in a system, for the
//! multi-select waveform browser. Each signal is one plottable PV with a label.

use crate::booster::BoosterPv;
use crate::iota::IotaPv;
use crate::mi8::{Mi8Pv, BPM_FIELDS, PASSTHROUGHS};
use crate::model::{Plane, System, SystemId};
use crate::pip2::Pip2Pv;

/// One selectable, plottable signal: a label, the group (BPM/digitizer) it
/// belongs to, a short description, the full PV, and an optional plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    pub label: String,
    pub group: String,
    pub kind: String,
    pub pv: String,
    pub plane: Option<Plane>,
}

impl Signal {
    fn new(label: String, group: &str, kind: String, pv: String, plane: Option<Plane>) -> Self {
        Signal {
            label,
            group: group.to_string(),
            kind,
            pv,
            plane,
        }
    }
}

/// IOTA per-channel grid: FIR I/Q, TBT magnitude/phase, orbit-cadence magnitude.
const IOTA_CHANNELS: [char; 4] = ['A', 'B', 'C', 'D'];
const IOTA_KINDS: [(char, &str); 5] = [
    ('I', "I"),
    ('Q', "Q"),
    ('M', "Mag"),
    ('P', "Phase"),
    ('O', "OrbMag"),
];

/// Enumerate every selectable signal of a system, in roster order.
pub fn system_signals(sys: &System) -> Vec<Signal> {
    system_signals_variant(sys, false)
}

/// `cal` selects the CAL: variant of each signal (MI-8 only; others ignore it).
pub fn system_signals_variant(sys: &System, cal: bool) -> Vec<Signal> {
    match sys.id {
        SystemId::Iota => iota_signals(sys),
        SystemId::Mi8 => mi8_signals(sys, cal),
        SystemId::Pip2 => pip2_signals(sys),
        // No CAL variant for Booster; `cal` is ignored like Iota/Pip2.
        SystemId::Booster => booster_signals(sys),
        // Nor for Linac — the 2013 modules have no calibration acquisition
        // path, so `cal` is ignored here too.
        SystemId::Linac => linac_signals(sys),
        // Delivery Ring has its own dashboard and never uses the generic list.
        SystemId::Dring => Vec::new(),
    }
}

/// Per-BPM signals: the two scalars plus the four waveform families that
/// replace LINBPM's `L:BPMWFn` multiplexer.
fn linac_signals(sys: &System) -> Vec<Signal> {
    use crate::linac::{crate_of, LinacPv, WAVEFORM_FIELDS};
    let mut out = Vec::new();
    for d in &sys.digitizers {
        for b in &d.bpms {
            let g = b.name.as_str();
            let Some(cr) = crate_of(g) else { continue };
            out.push(Signal::new(
                format!("{g} Position"),
                g,
                "Linac position (mm)".into(),
                LinacPv::bpm(cr, g, "POSITION"),
                Some(b.plane),
            ));
            out.push(Signal::new(
                format!("{g} Raw"),
                g,
                "Linac raw diff/sum counts".into(),
                LinacPv::bpm(cr, g, "RAW"),
                Some(b.plane),
            ));
            for (fpv, fl, unit) in WAVEFORM_FIELDS {
                out.push(Signal::new(
                    format!("{g} {fl}"),
                    g,
                    format!("Linac {fl} ({unit})"),
                    LinacPv::bpm(cr, g, fpv),
                    Some(b.plane),
                ));
            }
        }
    }
    out
}

fn iota_signals(sys: &System) -> Vec<Signal> {
    use crate::iota::TEST_BPMS;
    let mut out = Vec::new();
    let ring: Vec<&str> = sys.all_bpms().map(|b| b.name.as_str()).collect();
    // Ring BPMs in orbit order, then the digit240 test cart (served PVs,
    // absent from the orbit arrays).
    for g in ring.into_iter().chain(TEST_BPMS) {
        out.push(Signal::new(
            format!("{g} H-pos"),
            g,
            "IOTA TBT H position".into(),
            IotaPv::bpm_hp(g),
            Some(Plane::Horizontal),
        ));
        out.push(Signal::new(
            format!("{g} V-pos"),
            g,
            "IOTA TBT V position".into(),
            IotaPv::bpm_vp(g),
            Some(Plane::Vertical),
        ));
        out.push(Signal::new(
            format!("{g} Intensity"),
            g,
            "IOTA TBT intensity".into(),
            IotaPv::bpm_i(g),
            None,
        ));
        out.push(Signal::new(
            format!("{g} H-orb"),
            g,
            "IOTA orbit H position".into(),
            IotaPv::bpm_ho(g),
            Some(Plane::Horizontal),
        ));
        out.push(Signal::new(
            format!("{g} V-orb"),
            g,
            "IOTA orbit V position".into(),
            IotaPv::bpm_vo(g),
            Some(Plane::Vertical),
        ));
        out.push(Signal::new(
            format!("{g} I-orb"),
            g,
            "IOTA orbit intensity".into(),
            IotaPv::bpm_io(g),
            None,
        ));
        for ch in IOTA_CHANNELS {
            for (kc, kl) in IOTA_KINDS {
                out.push(Signal::new(
                    format!("{g} {ch}-{kl}"),
                    g,
                    format!("IOTA ch {ch} {kl}"),
                    IotaPv::bpm_channel(g, ch, kc),
                    None,
                ));
            }
        }
    }
    out
}

fn mi8_signals(sys: &System, cal: bool) -> Vec<Signal> {
    let tag = if cal { " CAL" } else { "" };
    let mut out = Vec::new();
    for d in &sys.digitizers {
        for b in &d.bpms {
            for (fpv, fl) in BPM_FIELDS {
                out.push(Signal::new(
                    format!("{} {} {}{}", d.name, b.name, fl, tag),
                    &b.name,
                    format!("MI-8 {} per-bunch", fl),
                    Mi8Pv::bpm_waveform(&d.name, cal, &b.name, fpv),
                    Some(b.plane),
                ));
            }
        }
        for sig in PASSTHROUGHS {
            out.push(Signal::new(
                format!("{} {}{}", d.name, sig, tag),
                &d.name,
                "MI-8 passthrough samples".into(),
                Mi8Pv::passthrough_data(&d.name, cal, sig),
                None,
            ));
        }
    }
    out
}

/// Per-BPM scalar leaves the pvxs-ioc mirrors from the GRAFE roster
/// (`config/grafe/digit*.grafeProcess.xml` in booster-bpms).
const BOOSTER_BPM_FIELDS: [(&str, &str); 4] = [
    ("POSITION", "Position"),
    ("INTENSITY", "Intensity"),
    ("MAGNITUDE_A", "Mag A"),
    ("MAGNITUDE_B", "Mag B"),
];

/// Generic per-BPM signal listing: scalar fields plus the turn-by-turn
/// waveform, in roster order. Booster has no CAL variant.
fn booster_signals(sys: &System) -> Vec<Signal> {
    let mut out = Vec::new();
    for d in &sys.digitizers {
        for b in &d.bpms {
            let g = b.name.as_str();
            for (fpv, fl) in BOOSTER_BPM_FIELDS {
                out.push(Signal::new(
                    format!("{g} {fl}"),
                    g,
                    format!("Booster {fl}"),
                    BoosterPv::bpm(g, fpv),
                    Some(b.plane),
                ));
            }
            out.push(Signal::new(
                format!("{g} TBT"),
                g,
                "Booster turn-by-turn".into(),
                BoosterPv::tbt(g),
                Some(b.plane),
            ));
        }
    }
    out
}

fn pip2_signals(sys: &System) -> Vec<Signal> {
    let mut out = Vec::new();
    for d in &sys.digitizers {
        for b in &d.bpms {
            // `b.name` is the lattice unit prefix, e.g. `SCL-MEBT-BPM-0010_H`.
            let g = b.name.as_str();
            out.push(Signal::new(
                format!("{g} POS"),
                g,
                "LIINAC position".into(),
                Pip2Pv::position(&d.pv_prefix, &b.name),
                Some(b.plane),
            ));
            out.push(Signal::new(
                format!("{g} INT"),
                g,
                "LIINAC intensity".into(),
                Pip2Pv::intensity(&d.pv_prefix, &b.name),
                None,
            ));
            for iq in ['I', 'Q'] {
                for ab in ['A', 'B'] {
                    out.push(Signal::new(
                        format!("{g} {iq}_{ab}"),
                        g,
                        format!("LIINAC {iq}/{ab}"),
                        Pip2Pv::iq(&d.pv_prefix, &b.name, iq, ab),
                        None,
                    ));
                }
            }
            for ab in ['A', 'B'] {
                out.push(Signal::new(
                    format!("{g} MAG_{ab}"),
                    g,
                    format!("LIINAC magnitude {ab}"),
                    Pip2Pv::magnitude(&d.pv_prefix, &b.name, ab),
                    None,
                ));
                out.push(Signal::new(
                    format!("{g} PHASE_{ab}"),
                    g,
                    format!("LIINAC phase {ab}"),
                    Pip2Pv::phase(&d.pv_prefix, &b.name, ab),
                    None,
                ));
            }
        }
        for chn in 0..8u8 {
            out.push(Signal::new(
                format!("{} RAW_CH{chn}", d.name),
                &d.name,
                "LIINAC raw ADC".into(),
                Pip2Pv::raw_adc(&d.pv_prefix, chn),
                None,
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{iota::iota_system, pip2::pip2_system};

    #[test]
    fn iota_signals_cover_pos_intensity_and_iqmp() {
        let s = system_signals(&iota_system());
        // (22 ring + 2 test) BPMs × (HP + VP + I + HO + VO + IO
        //   + 4 channels × 5 kinds) = 24 × 26 = 624.
        assert_eq!(s.len(), 24 * 26);
        assert_eq!(s[0].label, "IBA1CX H-pos");
        assert_eq!(s[0].pv, "N:PIBA1CXHP");
        // Orbit-cadence trio follows the TBT trio.
        assert_eq!(s[3].label, "IBA1CX H-orb");
        assert_eq!(s[3].pv, "N:PIBA1CXHO");
        // First per-channel signal of BPM 0 is A-I, then A-Q.
        assert_eq!(s[6].label, "IBA1CX A-I");
        assert_eq!(s[6].pv, "N:PIBA1CXAI");
        assert_eq!(s[7].pv, "N:PIBA1CXAQ");
        // Channel grid includes the orbit-cadence magnitude.
        assert!(s.iter().any(|x| x.pv == "N:PIBA1CXAO"));
        // The digit240 test cart rides at the end.
        assert!(s.iter().any(|x| x.pv == "N:PTEST1XHP"));
        assert_eq!(s.last().unwrap().pv, "N:PTEST2XDO");
    }

    #[test]
    fn mi8_signals_cover_bpm_fields_and_passthroughs() {
        let sys = crate::mi8::mi8_system();
        let beam = system_signals_variant(&sys, false);
        // 76 BPMs x 6 fields + 20 cards x 7 passthroughs = 456 + 140 = 596
        assert_eq!(beam.len(), 596);
        assert!(beam
            .iter()
            .any(|s| s.pv == "MI:MI8:BPM:BGW:1:1:HPVB1U:POSITION"));
        assert!(beam
            .iter()
            .any(|s| s.pv == "MI:MI8:BPM:BGW:1:1:ADC_RAW:DATA"));
        let cal = system_signals_variant(&sys, true);
        assert_eq!(cal.len(), 596);
        assert!(cal
            .iter()
            .any(|s| s.pv == "MI:MI8:BPM:BGW:1:1:CAL:HPVB1U:POSITION"));
        assert!(cal
            .iter()
            .any(|s| s.pv == "MI:MI8:BPM:BGW:1:1:CAL:ADC_RAW:DATA"));
    }

    #[test]
    fn booster_signals_cover_scalar_fields_and_tbt() {
        let sys = crate::booster::booster_system();
        let s = system_signals(&sys);
        // 102 BPMs x (4 scalar fields + 1 TBT) = 510.
        assert_eq!(s.len(), 102 * 5);
        assert!(s.iter().any(|x| x.pv == "BOOSTER:BPM:HP21L:POSITION"));
        assert!(s.iter().any(|x| x.pv == "BOOSTER:BPM:HP21L:INTENSITY"));
        assert!(s.iter().any(|x| x.pv == "BOOSTER:BPM:HPST21L:TURN_BY_TURN"));
    }

    #[test]
    fn pip2_signals_cover_families_and_raw_adc() {
        let s = system_signals(&pip2_system());
        // 191 production units + (2 test nodes × 4) = 199 units × 10 families
        // + 52 digitizers × 8 raw ADC.
        assert_eq!(s.len(), 199 * 10 + 52 * 8);
        // Labels stay the canonical lattice names; the PV is the SL: leaf form.
        assert_eq!(s[0].label, "SCL-MEBT-BPM-0010_H POS");
        assert_eq!(s[0].pv, "SL:MTCA1-1:MEBT:BPM:0010:H_POS");
        assert_eq!(s[2].pv, "SL:MTCA1-1:MEBT:BPM:0010:H_I_A");
        // A single-plane BTL signal exists with the colon-leaf form.
        assert!(s
            .iter()
            .any(|x| x.pv == "SL:MTCA5-2:BTL:ARC2:XBPM:0101_POS"));
    }
}
