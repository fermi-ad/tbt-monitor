//! Booster ring ordering for the trajectory/orbit plots.
//!
//! Period is parsed straight from the BPM name: strip the leading `HP`/`VP`,
//! then either two digits (period 01-24) or a `U3`/`U6`/`U7` special that
//! sorts into period 3/6/7, placed after that period's regular S/L pair.
//! Within a period, Short (`S`) sorts before Long (`L`).

use crate::booster::{plane_of, DIGIT_BPMS};
use crate::model::Plane;

/// Parse a BPM name into `(period, is_special, is_short)`.
fn parse(bpm: &str) -> Option<(u8, bool, bool)> {
    let rest = bpm.strip_prefix("HP").or_else(|| bpm.strip_prefix("VP"))?;
    if let Some(u) = rest.strip_prefix('U') {
        let digits: String = u.chars().take_while(|c| c.is_ascii_digit()).collect();
        let period: u8 = digits.parse().ok()?;
        return Some((period, true, false));
    }
    if rest.len() < 2 {
        return None;
    }
    let (digits, suffix) = rest.split_at(2);
    let period: u8 = digits.parse().ok()?;
    let is_short = suffix.starts_with('S');
    Some((period, false, is_short))
}

/// Period number (01-24) a BPM belongs to, including the `U3/U6/U7` specials.
pub fn period_of(bpm: &str) -> Option<u8> {
    parse(bpm).map(|(period, ..)| period)
}

/// A BPM's place around the ring, the same for its H and V: `(period,
/// special, long)`, so sorting by it is `ring_order`. Short before Long,
/// a `U3/U6/U7` special after its period's pair. `None` for a name that
/// is not a Booster BPM.
pub fn ring_place(bpm: &str) -> Option<(u8, u8, u8)> {
    parse(bpm).map(|(period, special, is_short)| {
        (period, u8::from(special), if is_short { 0 } else { 1 })
    })
}

fn sort_key(bpm: &str) -> (u8, u8, u8) {
    ring_place(bpm).unwrap_or((u8::MAX, u8::MAX, u8::MAX))
}

/// All BPM names of one plane, in beamline order: period 1..24 ascending,
/// Short before Long within a period, `U3/U6/U7` specials after their
/// period's regular pair.
pub fn ring_order(plane: Plane) -> Vec<&'static str> {
    let mut bpms: Vec<&'static str> = DIGIT_BPMS
        .iter()
        .flat_map(|(_, bpms)| bpms.iter().copied())
        .filter(|b| plane_of(b) == plane)
        .collect();
    bpms.sort_by_key(|b| sort_key(b));
    bpms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_starts_at_period_one() {
        let h = ring_order(Plane::Horizontal);
        assert_eq!(h[0], "HP01S");
        assert_eq!(h[1], "HP01L");
    }

    #[test]
    fn short_before_long_within_period() {
        let h = ring_order(Plane::Horizontal);
        let s = h.iter().position(|b| *b == "HP21S").unwrap();
        let l = h.iter().position(|b| *b == "HP21L").unwrap();
        assert!(s < l);
    }

    #[test]
    fn specials_land_inside_their_period() {
        let h = ring_order(Plane::Horizontal);
        let p3l = h.iter().position(|b| *b == "HP03L").unwrap();
        let u3 = h.iter().position(|b| *b == "HPU3L").unwrap();
        let p4s = h.iter().position(|b| *b == "HP04S").unwrap();
        assert!(p3l < u3);
        assert!(u3 < p4s);
    }

    #[test]
    fn total_h_plus_v_is_102() {
        let total = ring_order(Plane::Horizontal).len() + ring_order(Plane::Vertical).len();
        assert_eq!(total, 102);
    }

    #[test]
    fn ring_place_is_ring_order_and_shared_by_both_planes() {
        for plane in [Plane::Horizontal, Plane::Vertical] {
            let o = ring_order(plane);
            let places: Vec<_> = o.iter().map(|b| ring_place(b).unwrap()).collect();
            assert!(
                places.windows(2).all(|w| w[0] < w[1]),
                "{plane:?}: strictly ascending"
            );
        }
        assert_eq!(ring_place("HPU6L"), ring_place("VPU6L"));
        assert!(ring_place("HP06L") < ring_place("HPU6L"));
        assert!(ring_place("HPU6L") < ring_place("HP07S"));
        assert_eq!(ring_place("XX01L"), None);
    }

    #[test]
    fn period_of_special() {
        assert_eq!(period_of("HPU6L"), Some(6));
    }
}
