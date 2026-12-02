//! MI-8 system definition + EPICS PV-name builders.
//! Source of truth: fermi-ad/mi8-bpm `docs/MI8_BPM_PV_HANDOFF.md` (IOC
//! namespace `MI` + leaf `MI8:BPM:<CARD>:<sub>`). 20 cards, 76 BPMs.
//! Card token = `<BLDG>:<crate>:<slot>` — service building `BGW`/`BTW`/`MI8`
//! (nodes `IBPM8A`/`B`/`C`; houses #3 and #4 share the `MI8` chassis), one
//! mTCA crate per house today, Echotek slot within it.

use crate::model::{Bpm, Digitizer, Plane, System, SystemId};

const NS: &str = "MI:MI8:BPM:";

/// Card order = master-list order (building, then Echotek slot).
pub const CARDS: [&str; 20] = [
    "BGW:1:1", "BGW:1:2", "BGW:1:3", "BGW:1:4", "BTW:1:1", "BTW:1:2", "BTW:1:3", "BTW:1:4",
    "BTW:1:5", "BTW:1:6", "MI8:1:1", "MI8:1:2", "MI8:1:3", "MI8:1:4", "MI8:1:5", "MI8:1:6",
    "MI8:1:7", "MI8:1:8", "MI8:1:9", "MI8:1:10",
];

/// (card, BPM names in channel-pair order). ACNET names minus the B:/I: prefix.
pub const CARD_BPMS: [(&str, &[&str]); 20] = [
    ("BGW:1:1", &["HPVB1U", "HPVB1D", "HP802A", "HP802B"]),
    ("BGW:1:2", &["VPVB1U", "VPVB1D", "VP802A", "VP802B"]),
    ("BGW:1:3", &["HP02LX", "HP02SX", "VP02LX", "VP02SX"]),
    ("BGW:1:4", &["HP03LX", "VP03LX"]),
    ("BTW:1:1", &["HP802C", "HP803", "HP804", "HP806"]),
    ("BTW:1:2", &["HP807D", "HP808", "HP810", "HP812"]),
    ("BTW:1:3", &["HP814", "HP816", "VP801", "VP802C"]),
    ("BTW:1:4", &["VP803A", "VP803B", "VP804", "VP805"]),
    ("BTW:1:5", &["VP807", "VP807D", "VP809", "VP811"]),
    ("BTW:1:6", &["VP813", "VP815"]),
    ("MI8:1:1", &["HP818", "HP820", "HP822", "HP824"]),
    ("MI8:1:2", &["HP826", "HP828", "HP830", "HP832"]),
    ("MI8:1:3", &["HP834", "HP836", "VP817", "VP819"]),
    ("MI8:1:4", &["VP821", "VP823", "VP825", "VP827"]),
    ("MI8:1:5", &["VP829", "VP831", "VP833", "VP835"]),
    ("MI8:1:6", &["HP837", "HP838", "HP839", "HP840"]),
    ("MI8:1:7", &["HP842", "HP844", "HP846", "HP848"]),
    ("MI8:1:8", &["HP850", "HP852", "VP836", "VP837"]),
    ("MI8:1:9", &["VP838", "VP839", "VP841", "VP843"]),
    ("MI8:1:10", &["VP845", "VP847", "VP849", "VP851"]),
];

/// Driver pass-through streams the adapter splits to `<sig>:DATA`.
pub const PASSTHROUGHS: [&str; 7] = [
    "ADC_RAW",
    "ADC_HPF",
    "ADC_FIR",
    "INTERPOLATED_CH01",
    "INTERPOLATED_CH23",
    "INTERPOLATED_CH45",
    "INTERPOLATED_CH67",
];

/// Per-BPM waveform leaves and display labels.
pub const BPM_FIELDS: [(&str, &str); 6] = [
    ("POSITION", "Position"),
    ("RAW_POSITION", "Raw pos"),
    ("INTENSITY", "Intensity"),
    ("INTENSITY_A", "Int A"),
    ("INTENSITY_B", "Int B"),
    ("BUNCH_ID", "Bunch ID"),
];

fn plane_of(name: &str) -> Plane {
    if name.starts_with('V') {
        Plane::Vertical
    } else {
        Plane::Horizontal
    }
}

/// Which card hosts a BPM.
pub fn card_of(bpm: &str) -> Option<&'static str> {
    CARD_BPMS
        .iter()
        .find(|(_, bpms)| bpms.contains(&bpm))
        .map(|(card, _)| *card)
}

/// Node/house label for a card token, e.g. `"IBPM8A · House 1 (BGW)"`.
/// The token's building segment maps back to its node; houses #3/#4 share
/// the `MI8` chassis (node `IBPM8C`).
pub fn origin_of(card: &str) -> String {
    match card.split(':').next().unwrap_or("?") {
        "BGW" => "IBPM8A \u{b7} House 1 (BGW)".to_string(),
        "BTW" => "IBPM8B \u{b7} House 2 (BTW)".to_string(),
        "MI8" => "IBPM8C \u{b7} House 3 (MI-8)".to_string(),
        other => format!("? \u{b7} {other}"),
    }
}

pub fn mi8_system() -> System {
    let digitizers = CARD_BPMS
        .iter()
        .map(|(card, bpms)| Digitizer {
            name: (*card).to_string(),
            pv_prefix: format!("{NS}{card}"),
            bpms: bpms
                .iter()
                .map(|n| Bpm {
                    name: (*n).to_string(),
                    plane: plane_of(n),
                })
                .collect(),
        })
        .collect();
    System {
        id: SystemId::Mi8,
        digitizers,
    }
}

pub struct Mi8Pv;

impl Mi8Pv {
    fn cal(cal: bool) -> &'static str {
        if cal {
            "CAL:"
        } else {
            ""
        }
    }
    pub fn bpm_waveform(card: &str, cal: bool, bpm: &str, field: &str) -> String {
        format!("{NS}{card}:{}{bpm}:{field}", Self::cal(cal))
    }
    pub fn bpm_scalar(card: &str, cal: bool, bpm: &str, which: &str) -> String {
        format!("{NS}{card}:{}{bpm}:{which}", Self::cal(cal))
    }
    pub fn bpm_settable(card: &str, bpm: &str, which: &str) -> String {
        format!("{NS}{card}:{bpm}:{which}")
    }
    pub fn register(card: &str, reg: &str) -> String {
        format!("{NS}{card}:{reg}")
    }
    pub fn telemetry(card: &str, which: &str) -> String {
        format!("{NS}{card}:{which}")
    }
    pub fn processing_done(card: &str, cal: bool) -> String {
        format!("{NS}{card}:{}PROCESSING_DONE", Self::cal(cal))
    }
    pub fn passthrough_data(card: &str, cal: bool, sig: &str) -> String {
        format!("{NS}{card}:{}{sig}:DATA", Self::cal(cal))
    }
    pub fn ioc(field: &str) -> String {
        format!("SYS:mi8-bpm:{field}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twenty_cards_seventy_six_bpms() {
        let sys = mi8_system();
        assert_eq!(sys.digitizers.len(), 20);
        assert_eq!(sys.bpm_count(), 76);
        assert_eq!(sys.digitizers[0].name, "BGW:1:1");
        assert_eq!(sys.digitizers[19].name, "MI8:1:10");
        assert_eq!(sys.digitizers[3].bpms.len(), 2); // BGW:1:4
        assert_eq!(sys.digitizers[9].bpms.len(), 2); // BTW:1:6
        assert_eq!(sys.digitizers[0].pv_prefix, "MI:MI8:BPM:BGW:1:1");
    }

    #[test]
    fn planes_derive_from_name() {
        let sys = mi8_system();
        let hp = sys.all_bpms().find(|b| b.name == "HP818").unwrap();
        let vp = sys.all_bpms().find(|b| b.name == "VP851").unwrap();
        assert_eq!(hp.plane, crate::model::Plane::Horizontal);
        assert_eq!(vp.plane, crate::model::Plane::Vertical);
    }

    #[test]
    fn pv_names_match_deployed_ioc() {
        assert_eq!(
            Mi8Pv::bpm_waveform("BGW:1:1", false, "HPVB1U", "POSITION"),
            "MI:MI8:BPM:BGW:1:1:HPVB1U:POSITION"
        );
        assert_eq!(
            Mi8Pv::bpm_waveform("MI8:1:10", true, "VP851", "POSITION"),
            "MI:MI8:BPM:MI8:1:10:CAL:VP851:POSITION"
        );
        assert_eq!(
            Mi8Pv::bpm_scalar("BGW:1:1", false, "HPVB1U", "POSITION_AVG"),
            "MI:MI8:BPM:BGW:1:1:HPVB1U:POSITION_AVG"
        );
        assert_eq!(
            Mi8Pv::bpm_scalar("BTW:1:3", true, "HP814", "INTENSITY_AVG"),
            "MI:MI8:BPM:BTW:1:3:CAL:HP814:INTENSITY_AVG"
        );
        assert_eq!(
            Mi8Pv::bpm_settable("BGW:1:1", "HPVB1U", "THRESHOLD"),
            "MI:MI8:BPM:BGW:1:1:HPVB1U:THRESHOLD"
        );
        assert_eq!(
            Mi8Pv::register("BTW:1:3", "TRIGGER_DELAY"),
            "MI:MI8:BPM:BTW:1:3:TRIGGER_DELAY"
        );
        assert_eq!(
            Mi8Pv::telemetry("BTW:1:3", "CONTROLLER:STATUS"),
            "MI:MI8:BPM:BTW:1:3:CONTROLLER:STATUS"
        );
        assert_eq!(
            Mi8Pv::processing_done("BGW:1:1", true),
            "MI:MI8:BPM:BGW:1:1:CAL:PROCESSING_DONE"
        );
        assert_eq!(
            Mi8Pv::passthrough_data("BGW:1:1", false, "ADC_RAW"),
            "MI:MI8:BPM:BGW:1:1:ADC_RAW:DATA"
        );
        assert_eq!(
            Mi8Pv::passthrough_data("BGW:1:1", true, "ADC_RAW"),
            "MI:MI8:BPM:BGW:1:1:CAL:ADC_RAW:DATA"
        );
        assert_eq!(Mi8Pv::ioc("backend:health"), "SYS:mi8-bpm:backend:health");
    }

    #[test]
    fn card_lookup_for_bpm() {
        assert_eq!(card_of("HPVB1U"), Some("BGW:1:1"));
        assert_eq!(card_of("VP851"), Some("MI8:1:10"));
        assert_eq!(card_of("NOPE"), None);
    }

    #[test]
    fn origin_maps_node_and_house() {
        assert_eq!(origin_of("BGW:1:1"), "IBPM8A \u{b7} House 1 (BGW)");
        assert_eq!(origin_of("BTW:1:3"), "IBPM8B \u{b7} House 2 (BTW)");
        assert_eq!(origin_of("MI8:1:10"), "IBPM8C \u{b7} House 3 (MI-8)");
    }
}
