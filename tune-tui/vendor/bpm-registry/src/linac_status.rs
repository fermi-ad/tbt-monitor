//! Linac status decoding: adapter controller bits, module health, sync-DAQ
//! state. Pure — no EPICS types.

use crate::mi8_status::BitField;
use crate::status::Health;

/// The adapter ticks `CONTROLLER:HEARTBEAT` every 5 s.
pub const HEARTBEAT_FRESH_S: f64 = 15.0;
pub const HEARTBEAT_STALE_S: f64 = 30.0;

/// Decode `CONTROLLER:STATUS` with heartbeat context.
///
/// Five bits: 0x1 REDIS_ERR, 0x2 NO_DATA, 0x4 PARSE_ERR, 0x8 MODULE_ERR,
/// 0x10 WRITE_REJECTED.
///
/// As on Booster, a bit set while the heartbeat is still fresh means the
/// adapter is running but has *seen* the condition, so it renders amber
/// "latched" rather than red; a set bit with a stale heartbeat is a real
/// error. `WRITE_REJECTED` is the strongest case of this — the linac-bpm
/// adapter makes it deliberately sticky, clearing it only on a successful
/// write, so it is never red.
pub fn controller_bits(v: u32, heartbeat_fresh: bool) -> Vec<BitField> {
    vec![
        bit_field("REDIS", v & 0x1 != 0, heartbeat_fresh),
        bit_field("DATA", v & 0x2 != 0, heartbeat_fresh),
        bit_field("PARSE", v & 0x4 != 0, heartbeat_fresh),
        bit_field("MOD", v & 0x8 != 0, heartbeat_fresh),
        write_rejected_field(v & 0x10 != 0),
    ]
}

fn bit_field(label: &'static str, set: bool, heartbeat_fresh: bool) -> BitField {
    let health = if !set {
        Health::Ok
    } else if heartbeat_fresh {
        Health::Warn
    } else {
        Health::Error
    };
    let detail = if set && heartbeat_fresh {
        "latched (bits never self-clear)".to_string()
    } else {
        String::new()
    };
    BitField {
        label,
        health,
        detail,
    }
}

/// `WRITE_REJECTED` is sticky by design, so it is a warning regardless of the
/// heartbeat: the adapter is alive and refusing writes, which is the shipped
/// default, not a fault.
fn write_rejected_field(set: bool) -> BitField {
    BitField {
        label: "WR",
        health: if set { Health::Warn } else { Health::Ok },
        detail: if set {
            "a put was refused or failed — writes are disabled unless the \
             crate config enables them"
                .to_string()
        } else {
            String::new()
        },
    }
}

/// True when the selected crate is refusing writes, i.e. a put would be
/// silently ignored. Drives the controls pane's banner.
pub fn writes_rejected(status: Option<u32>) -> bool {
    status.is_some_and(|v| v & 0x10 != 0)
}

/// Column docs for the crate status table: `(short label, description)`, in
/// the order `row_healths` produces them — heartbeat, then `controller_bits`,
/// then one per module slot.
pub const STATUS_BIT_DOC: [(&str, &str); 6] = [
    ("HB", "Adapter heartbeat (5 s; stale >15 s warn, >30 s red)"),
    ("RDS", "CONTROLLER 0x1 REDIS_ERR - adapter lost Redis"),
    (
        "DAT",
        "CONTROLLER 0x2 NO_DATA - a module did not answer in time",
    ),
    (
        "PRS",
        "CONTROLLER 0x4 PARSE_ERR - malformed reply; check the protocol",
    ),
    (
        "MOD",
        "CONTROLLER 0x8 MODULE_ERR - a module answered all-0xFFFF",
    ),
    (
        "WR",
        "CONTROLLER 0x10 WRITE_REJECTED - a put was refused (sticky)",
    ),
];

/// Per-module `RESPONDING` column doc.
pub const MODULE_DOT_DOC: (&str, &str) = (
    "Mn",
    "MOD<n>:RESPONDING - 1 answering, 0 timeout or all-0xFFFF",
);

pub fn heartbeat_health(age_s: Option<f64>) -> Health {
    match age_s {
        None => Health::Unknown,
        Some(a) if a < HEARTBEAT_FRESH_S => Health::Ok,
        Some(a) if a < HEARTBEAT_STALE_S => Health::Warn,
        Some(_) => Health::Error,
    }
}

/// A module's `RESPONDING` readback as a health dot.
pub fn responding_health(v: Option<f64>) -> Health {
    match v {
        None => Health::Unknown,
        Some(x) if x != 0.0 => Health::Ok,
        Some(_) => Health::Error,
    }
}

/// Decode `SDAQ:ENABLE`, per the sync-DAQ memo's 0x10B register.
pub fn sdaq_enable_label(v: Option<u32>) -> &'static str {
    match v {
        None => "—",
        Some(1) => "enabled",
        Some(2) => "TOD match",
        Some(3) => "trig recvd",
        Some(4) => "latched",
        Some(0) => "off",
        Some(_) => "?",
    }
}

/// Render `FW_VERSION` as the memo's dotted form: 0x0136 -> "1.36".
pub fn firmware_label(v: Option<u32>) -> String {
    match v {
        None => "—".to_string(),
        Some(raw) => format!("{}.{:02x}", (raw >> 8) & 0xff, raw & 0xff),
    }
}

/// The `L:BPM:ORBIT:SDAQ_STATE` histogram: how many of the 65 modules sit in
/// each sync-DAQ enable state. This is the machine-wide view the retired Linac
/// BPM Sync DAQ application gave — the correlator tallies it so a client needs
/// one subscription instead of 65.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SdaqTally {
    pub off: u32,
    pub enabled: u32,
    pub tod_matched: u32,
    pub trig_received: u32,
    pub latched: u32,
    /// Did not answer, or answered a state the memo does not document.
    /// Deliberately NOT folded into `off`: 0 is a real reported state, and
    /// merging them would make a dead crate look deliberately disabled.
    pub unknown: u32,
}

impl SdaqTally {
    pub fn total(&self) -> u32 {
        self.off
            + self.enabled
            + self.tod_matched
            + self.trig_received
            + self.latched
            + self.unknown
    }

    /// Whether every module that answered has latched — the machine captured.
    pub fn all_latched(&self) -> bool {
        self.total() > 0 && self.latched == self.total()
    }

    /// Whether any module is partway through the state machine. The arm is
    /// working but has not finished, so a display should keep watching rather
    /// than report a fault.
    pub fn in_progress(&self) -> bool {
        self.enabled + self.tod_matched + self.trig_received > 0
    }

    /// `(label, count)` in state order, for rendering the progression.
    pub fn stages(&self) -> [(&'static str, u32); 6] {
        [
            ("off", self.off),
            ("enabled", self.enabled),
            ("TOD", self.tod_matched),
            ("trig", self.trig_received),
            ("latched", self.latched),
            ("no answer", self.unknown),
        ]
    }
}

/// Decode the histogram array. A short or absent array yields `None` rather
/// than a zeroed tally, so a dropped PV cannot render as "0 modules armed".
pub fn sdaq_tally(hist: &[f64]) -> Option<SdaqTally> {
    if hist.len() < 6 {
        return None;
    }
    let n = |i: usize| hist[i].max(0.0) as u32;
    Some(SdaqTally {
        off: n(0),
        enabled: n(1),
        tod_matched: n(2),
        trig_received: n(3),
        latched: n(4),
        unknown: n(5),
    })
}

/// Decode `L:BPM:ORBIT:ARM_STATUS`.
pub fn arm_status_label(v: Option<u32>) -> &'static str {
    match v {
        None => "—",
        Some(0) => "ok",
        Some(s) if s & 0x2 != 0 => "refused: no capture to time the arm against",
        Some(s) if s & 0x1 != 0 => "a crate was unreachable",
        Some(_) => "?",
    }
}

/// The correlator publishes two independent answers to "how much of the
/// machine captured this cycle": `AGREED` (from the capture timestamps) and
/// `TRIG_COUNT_AGREED` (from the modules' own trigger counters). They should
/// match. When they do not, neither is trustworthy — something is being
/// missed — and the display must say so rather than quietly showing the
/// friendlier number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    Unknown,
    Consistent(u32),
    /// `(timestamp agreement, trigger-counter agreement)`
    Conflicting(u32, u32),
}

pub fn trigger_agreement(agreed: Option<u32>, trig_agreed: Option<u32>) -> Agreement {
    match (agreed, trig_agreed) {
        (Some(a), Some(t)) if a == t => Agreement::Consistent(a),
        (Some(a), Some(t)) => Agreement::Conflicting(a, t),
        _ => Agreement::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_status_is_all_ok() {
        let bits = controller_bits(0, true);
        assert_eq!(bits.len(), 6 - 1); // five bits; heartbeat is a separate row
        assert!(bits.iter().all(|b| b.health == Health::Ok));
    }

    #[test]
    fn set_bits_latch_amber_while_the_adapter_lives() {
        let bits = controller_bits(0x2, true);
        assert_eq!(bits[1].label, "DATA");
        assert_eq!(bits[1].health, Health::Warn);
        assert!(bits[1].detail.contains("latched"));
    }

    #[test]
    fn set_bits_are_red_once_the_heartbeat_dies() {
        let bits = controller_bits(0x2, false);
        assert_eq!(bits[1].health, Health::Error);
    }

    #[test]
    fn write_rejected_is_never_red_because_it_is_sticky_by_design() {
        // The adapter clears 0x10 only on a successful write, so a stale
        // heartbeat must not escalate it — writes being off is the default.
        for fresh in [true, false] {
            let bits = controller_bits(0x10, fresh);
            assert_eq!(bits[4].label, "WR");
            assert_eq!(bits[4].health, Health::Warn);
            assert!(bits[4].detail.contains("writes are disabled"));
        }
    }

    #[test]
    fn writes_rejected_drives_the_controls_banner() {
        assert!(!writes_rejected(None));
        assert!(!writes_rejected(Some(0)));
        assert!(!writes_rejected(Some(0xF))); // every other bit set, but not 0x10
        assert!(writes_rejected(Some(0x10)));
        assert!(writes_rejected(Some(0x1F)));
    }

    #[test]
    fn heartbeat_ages_through_ok_warn_error() {
        assert_eq!(heartbeat_health(None), Health::Unknown);
        assert_eq!(heartbeat_health(Some(5.0)), Health::Ok);
        assert_eq!(heartbeat_health(Some(20.0)), Health::Warn);
        assert_eq!(heartbeat_health(Some(60.0)), Health::Error);
    }

    #[test]
    fn responding_maps_to_a_dot() {
        assert_eq!(responding_health(None), Health::Unknown);
        assert_eq!(responding_health(Some(1.0)), Health::Ok);
        assert_eq!(responding_health(Some(0.0)), Health::Error);
    }

    #[test]
    fn sdaq_enable_decodes_the_memo_states() {
        assert_eq!(sdaq_enable_label(Some(1)), "enabled");
        assert_eq!(sdaq_enable_label(Some(2)), "TOD match");
        assert_eq!(sdaq_enable_label(Some(3)), "trig recvd");
        assert_eq!(sdaq_enable_label(Some(4)), "latched");
        assert_eq!(sdaq_enable_label(None), "—");
    }

    #[test]
    fn a_short_histogram_is_absent_not_zero() {
        // A dropped PV must not render as "0 modules armed" — that reads as a
        // real, known state.
        assert_eq!(sdaq_tally(&[]), None);
        assert_eq!(sdaq_tally(&[1.0, 2.0, 3.0]), None);
    }

    #[test]
    fn the_tally_keeps_silence_apart_from_off() {
        // 0 is a state a module reports. Silence is not. Folding them would
        // make a dead crate look deliberately disabled.
        let t = sdaq_tally(&[3.0, 0.0, 0.0, 0.0, 60.0, 2.0]).unwrap();
        assert_eq!(t.off, 3);
        assert_eq!(t.unknown, 2);
        assert_eq!(t.latched, 60);
        assert_eq!(t.total(), 65);
        assert!(!t.all_latched());
    }

    #[test]
    fn all_latched_means_the_whole_machine_captured() {
        let t = sdaq_tally(&[0.0, 0.0, 0.0, 0.0, 65.0, 0.0]).unwrap();
        assert!(t.all_latched());
        assert!(!t.in_progress());
        // one module still walking the state machine is progress, not success
        let t = sdaq_tally(&[0.0, 0.0, 1.0, 0.0, 64.0, 0.0]).unwrap();
        assert!(!t.all_latched());
        assert!(t.in_progress());
    }

    #[test]
    fn an_empty_machine_has_not_latched() {
        let t = SdaqTally::default();
        assert!(
            !t.all_latched(),
            "zero modules must not read as 'all latched'"
        );
    }

    #[test]
    fn arm_status_names_the_refusal_reason() {
        assert_eq!(arm_status_label(Some(0)), "ok");
        assert!(arm_status_label(Some(0x2)).contains("no capture"));
        assert!(arm_status_label(Some(0x1)).contains("unreachable"));
        assert_eq!(arm_status_label(None), "—");
    }

    #[test]
    fn the_two_agreement_measures_are_cross_checked() {
        // They answer the same question by different routes; a mismatch means
        // neither can be trusted, so it must be surfaced, not smoothed over.
        assert_eq!(
            trigger_agreement(Some(65), Some(65)),
            Agreement::Consistent(65)
        );
        assert_eq!(
            trigger_agreement(Some(65), Some(61)),
            Agreement::Conflicting(65, 61)
        );
        assert_eq!(trigger_agreement(Some(65), None), Agreement::Unknown);
        assert_eq!(trigger_agreement(None, None), Agreement::Unknown);
    }

    #[test]
    fn firmware_renders_as_the_memo_dotted_version() {
        // 0x0136 is documented as microcontroller version 1.36.
        assert_eq!(firmware_label(Some(0x0136)), "1.36");
        assert_eq!(firmware_label(None), "—");
    }

    #[test]
    fn status_doc_covers_heartbeat_plus_every_controller_bit() {
        assert_eq!(STATUS_BIT_DOC.len(), 1 + controller_bits(0, true).len());
        // short labels head table columns
        assert!(STATUS_BIT_DOC.iter().all(|(s, _)| s.len() <= 4));
    }
}
