//! IOTA status decoding: the digitizer `IO_STATUS` register (`N:PB<NN>IOST`,
//! Redis `IO_STATUS_R`) and the system-controller `SYSTEM_STATUS` scalar
//! (`N:PBSYSSTAT`). Pure — no EPICS types.
//!
//! Bit map source: `iota-proton-bpm/src/Digitizer.cpp` (`ioStatusThread`
//! `MAP[]` — the same decode the controller publishes to per-digit Redis
//! keys `PLL_LOCK_R` … `GATE_USE_R`).

use crate::mi8_status::BitField;
use crate::status::Health;

/// IO_STATUS is five ACT/USE pairs. `ACT` = the signal is active/locked;
/// `USE` = the firmware is configured to use it. An inactive signal is only
/// a fault when the firmware is actually using it — otherwise it idles as
/// a Warn-free unknown-grade dim state handled by the view.
const IO_PAIRS: [(&str, &str); 5] = [
    ("PLL", "RF PLL lock"),
    ("ARM", "Arm input"),
    ("MON", "Monitor input"),
    ("TRG", "Trigger input"),
    ("GATE", "Gate input"),
];

/// Decode the 10 packed IO_STATUS bits into five fields, one per signal.
/// Bit layout (LSB first): PLL_LOCK, PLL_USE, ARM_ACT, ARM_USE, MON_ACT,
/// MON_USE, TRG_ACT, TRG_USE, GATE_ACT, GATE_USE.
///
/// Health per pair: USE and ACT → Ok; USE and !ACT → Error (a configured
/// signal is missing); !USE → Warn if ACT (signal present but ignored),
/// else Ok (idle). `detail` carries the act/use breakdown.
pub fn io_status_fields(v: u32) -> Vec<BitField> {
    IO_PAIRS
        .iter()
        .enumerate()
        .map(|(i, (label, desc))| {
            let act = v & (1 << (2 * i)) != 0;
            let used = v & (1 << (2 * i + 1)) != 0;
            let health = match (used, act) {
                (true, true) => Health::Ok,
                (true, false) => Health::Error,
                (false, true) => Health::Warn,
                (false, false) => Health::Ok,
            };
            let detail = format!(
                "{desc}: {}, {}",
                if act { "active" } else { "inactive" },
                if used { "in use" } else { "not used" }
            );
            BitField {
                label,
                health,
                detail,
            }
        })
        .collect()
}

/// Per-signal doc strings for the status-grid definitions panel, one per
/// [`io_status_fields`] entry (same order).
pub const IO_FIELD_DOC: [(&str, &str); 5] = [
    (
        "PLL",
        "RF PLL lock (bit0 lock, bit1 use) — no lock while in use means no beam-synchronous clock",
    ),
    ("ARM", "Arm input (bit2 active, bit3 use)"),
    ("MON", "Monitor input (bit4 active, bit5 use)"),
    (
        "TRG",
        "Trigger input (bit6 active, bit7 use) — the DAQ interrupt source",
    ),
    (
        "GATE",
        "Gate input (bit8 active, bit9 use) — timing-board beam gate",
    ),
];

/// System-controller SYSTEM_STATUS bits (`N:PBSYSSTAT`): bit0 = read error
/// on some crate, bit1 = no interrupts arriving anywhere.
pub fn system_status_fields(v: u32) -> Vec<BitField> {
    let flag = |label: &'static str, set: bool, detail: &str| BitField {
        label,
        health: if set { Health::Error } else { Health::Ok },
        detail: if set {
            detail.to_string()
        } else {
            String::new()
        },
    };
    vec![
        flag("READ", v & 0x1 != 0, "crate read error"),
        flag("IRQ", v & 0x2 != 0, "no interrupts arriving"),
    ]
}

/// Health of a digitizer heartbeat. The BPM controller republishes
/// HEARTBEAT_R every cycle; 15 s without a change means the crate's
/// controller (or its DDCP link) is down.
pub fn heartbeat_health(last_change_secs_ago: Option<f64>) -> Health {
    match last_change_secs_ago {
        None => Health::Unknown,
        Some(secs) if secs < 15.0 => Health::Ok,
        Some(_) => Health::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_status_all_used_and_active_is_ok() {
        // All five pairs: ACT|USE set → 0b11_11_11_11_11 = 0x3FF.
        let fields = io_status_fields(0x3FF);
        assert_eq!(fields.len(), 5);
        assert!(fields.iter().all(|f| f.health == Health::Ok));
        assert_eq!(fields[0].label, "PLL");
        assert_eq!(fields[4].label, "GATE");
    }

    #[test]
    fn used_but_inactive_is_error() {
        // PLL_USE (bit1) without PLL_LOCK (bit0).
        let fields = io_status_fields(0b10);
        assert_eq!(fields[0].health, Health::Error);
        // GATE_USE (bit9) without GATE_ACT (bit8).
        let fields = io_status_fields(1 << 9);
        assert_eq!(fields[4].health, Health::Error);
    }

    #[test]
    fn active_but_unused_warns_and_idle_is_ok() {
        // TRG_ACT (bit6) without TRG_USE (bit7): present but ignored.
        let fields = io_status_fields(1 << 6);
        assert_eq!(fields[3].health, Health::Warn);
        assert!(io_status_fields(0).iter().all(|f| f.health == Health::Ok));
    }

    #[test]
    fn io_detail_names_the_states() {
        let fields = io_status_fields(0b01); // PLL locked, not used
        assert_eq!(fields[0].detail, "RF PLL lock: active, not used");
    }

    #[test]
    fn system_status_bits() {
        assert!(system_status_fields(0)
            .iter()
            .all(|f| f.health == Health::Ok));
        let f = system_status_fields(0x3);
        assert_eq!(f[0].health, Health::Error);
        assert_eq!(f[1].health, Health::Error);
        assert_eq!(f[1].detail, "no interrupts arriving");
    }

    #[test]
    fn heartbeat_thresholds() {
        assert_eq!(heartbeat_health(Some(4.0)), Health::Ok);
        assert_eq!(heartbeat_health(Some(20.0)), Health::Error);
        assert_eq!(heartbeat_health(None), Health::Unknown);
    }
}
