//! Booster status decoding: controller bits and health indicators. Pure — no EPICS types.

use crate::mi8_status::BitField;
use crate::status::Health;

/// Decode adapter controller bits with heartbeat context.
///
/// The Booster adapter reports four error bits (0x1 REDIS, 0x2 DATA, 0x4 PARSE,
/// 0x8 BPM). When a bit is set but the heartbeat is still fresh (adapter is
/// still running), it indicates a latched error condition that never self-clears
/// — this is a warning (the adapter is running but has seen an error). When the
/// heartbeat is stale, set bits indicate a real error (the adapter crashed).
pub fn controller_bits(v: u32, heartbeat_fresh: bool) -> Vec<BitField> {
    vec![
        bit_field("REDIS", v & 0x1 != 0, heartbeat_fresh),
        bit_field("DATA", v & 0x2 != 0, heartbeat_fresh),
        bit_field("PARSE", v & 0x4 != 0, heartbeat_fresh),
        bit_field("BPM", v & 0x8 != 0, heartbeat_fresh),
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

/// Health of the Booster adapter heartbeat.
///
/// - < 15 seconds ago: Ok
/// - >= 15 seconds ago: Error
/// - None (unknown/missing): Unknown
pub fn heartbeat_health(last_change_secs_ago: Option<f64>) -> Health {
    match last_change_secs_ago {
        None => Health::Unknown,
        Some(secs) => {
            if secs < 15.0 {
                Health::Ok
            } else {
                Health::Error
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latched_bits_warn_when_heartbeat_alive() {
        let bits = controller_bits(0x1, true);
        assert_eq!(bits[0].health, Health::Warn); // REDIS_ERR latched, hb alive
        let bits = controller_bits(0x1, false);
        assert_eq!(bits[0].health, Health::Error); // hb dead too -> real error
        assert!(controller_bits(0x0, true)
            .iter()
            .all(|b| b.health == Health::Ok));
    }

    #[test]
    fn heartbeat_thresholds() {
        assert_eq!(heartbeat_health(Some(4.0)), Health::Ok);
        assert_eq!(heartbeat_health(Some(20.0)), Health::Error);
        assert_eq!(heartbeat_health(None), Health::Unknown);
    }

    #[test]
    fn controller_bits_all_clear() {
        let bits = controller_bits(0x0, true);
        assert_eq!(bits.len(), 4);
        assert!(bits.iter().all(|b| b.health == Health::Ok));
    }

    #[test]
    fn controller_bits_multiple_set() {
        let bits = controller_bits(0x1 | 0x4, true); // REDIS + PARSE
        assert_eq!(bits[0].health, Health::Warn); // REDIS
        assert_eq!(bits[1].health, Health::Ok); // DATA
        assert_eq!(bits[2].health, Health::Warn); // PARSE
        assert_eq!(bits[3].health, Health::Ok); // BPM
    }

    #[test]
    fn latched_detail_message() {
        let bits = controller_bits(0x1, true);
        assert_eq!(bits[0].detail, "latched (bits never self-clear)");

        let bits = controller_bits(0x1, false);
        assert_eq!(bits[0].detail, "");

        let bits = controller_bits(0x0, true);
        assert_eq!(bits[0].detail, "");
    }
}
