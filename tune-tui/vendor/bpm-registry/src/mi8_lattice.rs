//! MI-8 beamline ordering for the trajectory plots.
//!
//! ASSUMPTION (flagged in the design spec): upstream VB1U/VB1D first, then
//! the 8xx-series ascending, then the MI-ring 02LX/02SX/03LX. Correcting
//! the physical order is an edit to these literal lists only.

use crate::model::Plane;

pub const H_ORDER: [&str; 37] = [
    "HPVB1U", "HPVB1D", "HP802A", "HP802B", "HP802C", "HP803", "HP804", "HP806", "HP807D", "HP808",
    "HP810", "HP812", "HP814", "HP816", "HP818", "HP820", "HP822", "HP824", "HP826", "HP828",
    "HP830", "HP832", "HP834", "HP836", "HP837", "HP838", "HP839", "HP840", "HP842", "HP844",
    "HP846", "HP848", "HP850", "HP852", "HP02LX", "HP02SX", "HP03LX",
];

pub const V_ORDER: [&str; 39] = [
    "VPVB1U", "VPVB1D", "VP801", "VP802A", "VP802B", "VP802C", "VP803A", "VP803B", "VP804",
    "VP805", "VP807", "VP807D", "VP809", "VP811", "VP813", "VP815", "VP817", "VP819", "VP821",
    "VP823", "VP825", "VP827", "VP829", "VP831", "VP833", "VP835", "VP836", "VP837", "VP838",
    "VP839", "VP841", "VP843", "VP845", "VP847", "VP849", "VP851", "VP02LX", "VP02SX", "VP03LX",
];

pub fn plane_order(plane: Plane) -> &'static [&'static str] {
    match plane {
        Plane::Horizontal => &H_ORDER,
        Plane::Vertical => &V_ORDER,
    }
}

/// All 76 BPMs in beamline order for the intensity plot: merge H and V by
/// their per-plane order, H first at each merge step (stable interleave).
pub fn full_order() -> Vec<&'static str> {
    // Simple positional merge: walk both lists by index proportionally.
    let mut out = Vec::with_capacity(76);
    let (mut hi, mut vi) = (0usize, 0usize);
    while hi < H_ORDER.len() || vi < V_ORDER.len() {
        // Advance whichever plane is fractionally behind.
        let h_frac = hi as f64 / H_ORDER.len() as f64;
        let v_frac = vi as f64 / V_ORDER.len() as f64;
        if hi < H_ORDER.len() && (vi >= V_ORDER.len() || h_frac <= v_frac) {
            out.push(H_ORDER[hi]);
            hi += 1;
        } else {
            out.push(V_ORDER[vi]);
            vi += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mi8::mi8_system;
    use crate::model::Plane;
    use std::collections::HashSet;

    #[test]
    fn orders_cover_master_list_exactly() {
        let sys = mi8_system();
        let h: HashSet<&str> = sys
            .all_bpms()
            .filter(|b| b.plane == Plane::Horizontal)
            .map(|b| b.name.as_str())
            .collect();
        let v: HashSet<&str> = sys
            .all_bpms()
            .filter(|b| b.plane == Plane::Vertical)
            .map(|b| b.name.as_str())
            .collect();
        assert_eq!(H_ORDER.len(), 37);
        assert_eq!(V_ORDER.len(), 39);
        assert_eq!(h, H_ORDER.iter().copied().collect());
        assert_eq!(v, V_ORDER.iter().copied().collect());
        assert_eq!(full_order().len(), 76);
        let all: HashSet<&str> = full_order().into_iter().collect();
        assert_eq!(all.len(), 76);
    }

    #[test]
    fn upstream_first_ring_last() {
        assert_eq!(H_ORDER[0], "HPVB1U");
        assert_eq!(H_ORDER[1], "HPVB1D");
        assert_eq!(H_ORDER[36], "HP03LX");
        assert_eq!(V_ORDER[0], "VPVB1U");
        assert_eq!(V_ORDER[38], "VP03LX");
    }

    #[test]
    fn plane_order_dispatch() {
        assert_eq!(plane_order(Plane::Horizontal), &H_ORDER[..]);
        assert_eq!(plane_order(Plane::Vertical), &V_ORDER[..]);
    }
}
