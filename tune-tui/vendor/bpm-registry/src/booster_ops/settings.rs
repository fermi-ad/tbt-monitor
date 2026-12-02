//! Booster per-crate settings the operator can stage: names, PVs, parsing and
//! readback text. Pure; the page does the writing.
//!
//! The `:SET` PVs are write target and readback at once (the IOC reads `_RS`
//! and writes `_S` behind them), so [`readback_pv`] is [`set_pv`] for every kind.

use crate::booster::{crate_control, tbt_master_pv, BoosterPv};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    RefEvent,
    FlashNavg,
    OrbitGroup,
    SmoothParams,
    Offsets,
    DaqControl,
    SmoothControl,
    ClosedControl,
    TbtMaster,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    U16(u16),
    U32(u32),
    U32x4([u32; 4]),
    U16x3([u16; 3]),
    F32x30(Vec<f32>),
    Control(u32),
}

#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    pub kind: SettingKind,
    pub label: &'static str,
    pub help: &'static str,
}

/// Reference (digitize-on) events. OFF writes 0, as B40 does.
pub const REF_EVENTS: [(&str, u16); 10] = [
    ("OFF", 0),
    ("10", 0x10),
    ("13", 0x13),
    ("14", 0x14),
    ("15", 0x15),
    ("16", 0x16),
    ("17", 0x17),
    ("19", 0x19),
    ("1C", 0x1C),
    ("1D", 0x1D),
];

/// Crate `*_CONTROL_STATUS` commands (readback bit 0x1 = on).
pub const CONTROL_CMDS: [(&str, u32); 3] = [("ON", 2), ("OFF", 1), ("RESET", 3)];
/// TBT master (`HPST<NN>L`) legacy commands (bit-0 readback).
pub const TBT_MASTER_CMDS: [(&str, u32); 3] = [("ON", 1), ("OFF", 0), ("RESET", 2)];

/// Crates on the new front end (booster-bpms), whose settings this page may
/// write. The others still run the legacy BBPMTS front end and are set from
/// ACNET. Crate 21 was cut over on 2026-11-12; add a crate here when it is.
pub const NEW_FRONT_END: &[&str] = &["21"];

/// Whether crate `crate_nn` runs the new front end ([`NEW_FRONT_END`]).
pub fn new_front_end(crate_nn: &str) -> bool {
    NEW_FRONT_END.contains(&crate_nn)
}

/// Field names of ORBIT_GROUP_PARAMS, in word order (booster-bpms Crate.cpp:421-424).
pub const ORBIT_GROUP_FIELDS: [&str; 4] = [
    "turns per orbit",
    "number of orbits",
    "turns to skip",
    "beginning turn",
];
/// Field names of SMOOTH_ORBIT_PARAMS.
pub const SMOOTH_PARAM_FIELDS: [&str; 3] = ["event", "event index", "reserved"];

const CATALOGUE: [SettingSpec; 9] = [
    SettingSpec {
        kind: SettingKind::RefEvent,
        label: "Reference event",
        help: "Digitize-on event (B:<NN>BPMN). OFF writes 0, as B40 does.",
    },
    SettingSpec {
        kind: SettingKind::FlashNavg,
        label: "Flash orbit averages",
        help: "Number of turns averaged into each flash orbit.",
    },
    SettingSpec {
        kind: SettingKind::OrbitGroup,
        label: "Orbit group",
        help: "turns per orbit, number of orbits, turns to skip, beginning turn.",
    },
    SettingSpec {
        kind: SettingKind::SmoothParams,
        label: "Smooth orbit",
        help: "event, event index, reserved.",
    },
    SettingSpec {
        kind: SettingKind::Offsets,
        label: "BPM offsets",
        help: "30 position offsets in mm, one per BPM.",
    },
    SettingSpec {
        kind: SettingKind::DaqControl,
        label: "DAQ control",
        help: "Crate data acquisition: ON, OFF or RESET.",
    },
    SettingSpec {
        kind: SettingKind::SmoothControl,
        label: "Smooth orbit control",
        help: "Smooth orbit collection: ON, OFF or RESET.",
    },
    SettingSpec {
        kind: SettingKind::ClosedControl,
        label: "Closed orbit control",
        help: "Closed orbit collection: ON, OFF or RESET.",
    },
    SettingSpec {
        kind: SettingKind::TbtMaster,
        label: "TBT master",
        help: "Crate turn-by-turn master (legacy encoding): ON, OFF or RESET.",
    },
];

/// Settings in the order the panel shows them.
pub fn catalogue() -> &'static [SettingSpec] {
    &CATALOGUE
}

fn leaf(kind: SettingKind) -> Option<&'static str> {
    Some(match kind {
        SettingKind::RefEvent => "BPM_NUMBERS",
        SettingKind::FlashNavg => "FLASH_ORBIT_NAVG",
        SettingKind::OrbitGroup => "ORBIT_GROUP_PARAMS",
        SettingKind::SmoothParams => "SMOOTH_ORBIT_PARAMS",
        SettingKind::Offsets => "BPM_OFFSETS",
        _ => return None,
    })
}

pub fn set_pv(kind: SettingKind, crate_nn: &str) -> String {
    if let Some(l) = leaf(kind) {
        return BoosterPv::crate_set(crate_nn, l);
    }
    match kind {
        SettingKind::DaqControl => crate_control(crate_nn, "DAQ_CONTROL_STATUS"),
        SettingKind::SmoothControl => crate_control(crate_nn, "SMOOTH_ORBIT_CONTROL_STATUS"),
        SettingKind::ClosedControl => crate_control(crate_nn, "CLOSED_ORBIT_CONTROL_STATUS"),
        _ => tbt_master_pv(crate_nn),
    }
}

/// Same PV as [`set_pv`]: no separate readback exists for any kind.
pub fn readback_pv(kind: SettingKind, crate_nn: &str) -> String {
    set_pv(kind, crate_nn)
}

fn cmds(kind: SettingKind) -> &'static [(&'static str, u32); 3] {
    if kind == SettingKind::TbtMaster {
        &TBT_MASTER_CMDS
    } else {
        &CONTROL_CMDS
    }
}

fn uints<const N: usize>(text: &str, what: &str) -> Result<[u32; N], String> {
    let v: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect();
    if v.len() != N {
        return Err(format!("{what}: need {N} values, got {}", v.len()));
    }
    let mut out = [0u32; N];
    for (o, s) in out.iter_mut().zip(v) {
        *o = parse_uint(s)?;
    }
    Ok(out)
}

fn parse_uint(s: &str) -> Result<u32, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    };
    r.map_err(|_| format!("not a whole number: {s}"))
}

pub fn parse(kind: SettingKind, text: &str) -> Result<SettingValue, String> {
    let t = text.trim();
    match kind {
        SettingKind::RefEvent => REF_EVENTS
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(t))
            .map(|&(_, v)| SettingValue::U16(v))
            .ok_or_else(|| format!("not a reference event: {t}")),
        SettingKind::FlashNavg => match parse_uint(t)? {
            0 => Err("flash orbit averages: must be at least 1".into()),
            n => Ok(SettingValue::U32(n)),
        },
        SettingKind::OrbitGroup => {
            let a = uints::<4>(t, "orbit group")?;
            for i in 0..2 {
                if a[i] == 0 {
                    return Err(format!(
                        "orbit group: {} must be at least 1",
                        ORBIT_GROUP_FIELDS[i]
                    ));
                }
            }
            Ok(SettingValue::U32x4(a))
        }
        SettingKind::SmoothParams => {
            let a = uints::<3>(t, "smooth orbit")?;
            // booster-bpms isValidTclkEvent: 1..=0xFF.
            if a[0] == 0 || a[0] > 0xFF {
                return Err(format!(
                    "smooth orbit: event must be a TCLK event 01..FF, got {:X}",
                    a[0]
                ));
            }
            let mut o = [0u16; 3];
            for (d, s) in o.iter_mut().zip(a) {
                *d = u16::try_from(s).map_err(|_| format!("too large for 16 bits: {s}"))?;
            }
            Ok(SettingValue::U16x3(o))
        }
        SettingKind::Offsets => {
            let v: Result<Vec<f32>, _> = t
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.parse::<f32>()
                        .ok()
                        .filter(|f| f.is_finite())
                        .ok_or_else(|| format!("not a number: {s}"))
                })
                .collect();
            let v = v?;
            if v.len() != 30 {
                return Err(format!("offsets: need 30 values, got {}", v.len()));
            }
            Ok(SettingValue::F32x30(v))
        }
        _ => cmds(kind)
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(t))
            .map(|&(_, v)| SettingValue::Control(v))
            .ok_or_else(|| format!("not a command (ON, OFF, RESET): {t}")),
    }
}

fn named(names: &[&str], value: &[f64]) -> String {
    names
        .iter()
        .zip(value)
        .map(|(n, v)| format!("{n} {}", *v as i64))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A readback for humans.
pub fn show(kind: SettingKind, value: &[f64]) -> String {
    let first = value.first().copied();
    match kind {
        SettingKind::RefEvent => match first {
            Some(v) => format!("0x{:02X}", v as u32),
            None => "-".into(),
        },
        SettingKind::FlashNavg => first.map_or("-".into(), |v| format!("{}", v as u32)),
        SettingKind::OrbitGroup => named(&ORBIT_GROUP_FIELDS, value),
        SettingKind::SmoothParams => named(&SMOOTH_PARAM_FIELDS, value),
        SettingKind::Offsets => {
            format!(
                "{} offsets, {} nonzero",
                value.len(),
                value.iter().filter(|v| **v != 0.0).count()
            )
        }
        _ => match first {
            Some(v) if (v as u32) & 1 == 1 => "ON".into(),
            Some(_) => "OFF".into(),
            None => "-".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::booster_ops::fixture_words;

    #[test]
    fn only_crate_21_is_on_the_new_front_end() {
        assert_eq!(NEW_FRONT_END, &["21"]);
        assert!(new_front_end("21"));
        for nn in ["06", "12", "15", "18", "24"] {
            assert!(!new_front_end(nn), "{nn}");
        }
    }

    #[test]
    fn ref_event_parse_accepts_listed_only() {
        assert_eq!(
            parse(SettingKind::RefEvent, "1D"),
            Ok(SettingValue::U16(0x1D))
        );
        assert!(parse(SettingKind::RefEvent, "1E").is_err());
        assert_eq!(
            parse(SettingKind::RefEvent, "OFF"),
            Ok(SettingValue::U16(0))
        );
    }

    #[test]
    fn orbit_group_parse_names_fields() {
        assert_eq!(
            parse(SettingKind::OrbitGroup, "6 72 30 150"),
            Ok(SettingValue::U32x4([6, 72, 30, 150]))
        );
        assert!(parse(SettingKind::OrbitGroup, "6 72 30").is_err());
        let live: Vec<f64> = fixture_words("ORBIT_GROUP_PARAMS_21_SET")
            .iter()
            .map(|&w| w as f64)
            .collect();
        assert_eq!(
            show(SettingKind::OrbitGroup, &live),
            "turns per orbit 6, number of orbits 72, turns to skip 30, beginning turn 150"
        );
    }

    #[test]
    fn flash_navg_rejects_zero() {
        assert!(parse(SettingKind::FlashNavg, "0")
            .unwrap_err()
            .contains("flash orbit averages"));
        assert_eq!(parse(SettingKind::FlashNavg, "8"), Ok(SettingValue::U32(8)));
    }

    #[test]
    fn orbit_group_rejects_zero_turns_per_orbit() {
        assert!(parse(SettingKind::OrbitGroup, "0 72 30 150")
            .unwrap_err()
            .contains("turns per orbit"));
    }

    #[test]
    fn orbit_group_rejects_zero_number_of_orbits() {
        assert!(parse(SettingKind::OrbitGroup, "6 0 30 150")
            .unwrap_err()
            .contains("number of orbits"));
        assert!(parse(SettingKind::OrbitGroup, "6 72 0 0").is_ok());
    }

    #[test]
    fn smooth_params_event_must_be_tclk() {
        assert!(parse(SettingKind::SmoothParams, "0 1 0")
            .unwrap_err()
            .contains("event"));
        assert!(parse(SettingKind::SmoothParams, "256 1 0")
            .unwrap_err()
            .contains("event"));
        assert_eq!(
            parse(SettingKind::SmoothParams, "29 1 0"),
            Ok(SettingValue::U16x3([29, 1, 0]))
        );
        assert!(parse(SettingKind::SmoothParams, "0xFF 1 0").is_ok());
    }

    #[test]
    fn offsets_need_30_values() {
        let ok = vec!["0.5"; 30].join(" ");
        assert!(
            matches!(parse(SettingKind::Offsets, &ok), Ok(SettingValue::F32x30(v)) if v.len() == 30)
        );
        assert!(parse(SettingKind::Offsets, &vec!["0"; 29].join(" ")).is_err());
        assert!(parse(SettingKind::Offsets, &vec!["0"; 31].join(" ")).is_err());
    }

    #[test]
    fn control_cmds_differ_for_tbt_master() {
        assert_eq!(CONTROL_CMDS, [("ON", 2), ("OFF", 1), ("RESET", 3)]);
        assert_eq!(TBT_MASTER_CMDS, [("ON", 1), ("OFF", 0), ("RESET", 2)]);
        assert_eq!(
            parse(SettingKind::DaqControl, "ON"),
            Ok(SettingValue::Control(2))
        );
        assert_eq!(
            parse(SettingKind::TbtMaster, "ON"),
            Ok(SettingValue::Control(1))
        );
        assert_eq!(
            parse(SettingKind::TbtMaster, "OFF"),
            Ok(SettingValue::Control(0))
        );
        assert_eq!(show(SettingKind::TbtMaster, &[1.0]), "ON");
        assert_eq!(show(SettingKind::DaqControl, &[1.0]), "ON");
        assert_eq!(show(SettingKind::DaqControl, &[0.0]), "OFF");
        assert_eq!(
            set_pv(SettingKind::TbtMaster, "21"),
            "BOOSTER:BPM:HPST21L:CONTROL_STATUS"
        );
        assert_eq!(
            set_pv(SettingKind::DaqControl, "21"),
            "BOOSTER:BPM:crate21:DAQ_CONTROL_STATUS"
        );
        assert_eq!(
            set_pv(SettingKind::FlashNavg, "21"),
            "BOOSTER:BPM:FLASH_ORBIT_NAVG_21:SET"
        );
        assert_eq!(
            readback_pv(SettingKind::FlashNavg, "21"),
            set_pv(SettingKind::FlashNavg, "21")
        );
        assert_eq!(show(SettingKind::RefEvent, &[29.0]), "0x1D");
        assert!(!catalogue().is_empty());
    }
}
