// SPDX-License-Identifier: GPL-3.0-or-later
//! Geometry of the orbit donut: BPMs around a unit ring, the orbit as a
//! loop offset from it, and the unrolled strip layout. Pure; no drawing.

use std::f32::consts::TAU;

/// Ring radius.
const R: f32 = 1.0;

/// Which strip of the unrolled view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strip {
    Upper,
    Lower,
}

/// Azimuth of BPM `i` of `n`, in ring order.
pub fn azimuth(i: usize, n: usize) -> f32 {
    TAU * i as f32 / n as f32
}

/// A point at `az`, `radial` off the ring and `height` above its plane.
pub fn ring_point(az: f32, radial: f32, height: f32) -> [f32; 3] {
    [(R + radial) * az.cos(), height, (R + radial) * az.sin()]
}

// Same rule as bpm-registry's `orbit3d::valid` (tui-gfx must not depend on it).
fn valid(x: f64) -> bool {
    x.is_finite() && x.abs() < 999.0
}

/// One polyline per run of consecutive valid points. The loop closes
/// (last to first) only if both ends are valid; then a run touching both
/// ends is joined across the seam. `scale` maps mm to ring units. A point
/// counts only when both its radial and height values are valid. A segment
/// of one point is an isolated BPM between gaps: draw it as a dot.
pub fn loop_segments(az: &[f32], radial: &[f64], height: &[f64], scale: f32) -> Vec<Vec<[f32; 3]>> {
    let n = az.len().min(radial.len()).min(height.len());
    let ok: Vec<bool> = (0..n)
        .map(|i| valid(radial[i]) && valid(height[i]))
        .collect();
    let pt = |i: usize| ring_point(az[i], radial[i] as f32 * scale, height[i] as f32 * scale);
    if n == 0 || !ok.iter().any(|&b| b) {
        return vec![];
    }
    if ok.iter().all(|&b| b) {
        let mut s: Vec<[f32; 3]> = (0..n).map(pt).collect();
        s.push(s[0]);
        return vec![s];
    }
    // Start just after a gap so runs are contiguous in iteration order.
    let start = (0..n).find(|&i| !ok[i]).unwrap() + 1;
    let mut segs: Vec<Vec<[f32; 3]>> = vec![];
    let mut cur: Vec<[f32; 3]> = vec![];
    for k in 0..n {
        let i = (start + k) % n;
        if ok[i] {
            cur.push(pt(i));
        } else if !cur.is_empty() {
            segs.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        segs.push(cur);
    }
    segs
}

/// A point of the unrolled view: x across [0, 1] by azimuth, y at the
/// strip's centre plus `value`.
pub fn flat_point(az: f32, value: f32, strip: Strip) -> (f32, f32) {
    let c = match strip {
        Strip::Upper => 0.75,
        Strip::Lower => 0.25,
    };
    (az / TAU, c + value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Camera, Proj, View3};

    #[test]
    fn azimuths_are_even() {
        assert!((azimuth(30, 120) - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }

    #[test]
    fn loops_break_at_gaps() {
        let az: Vec<f32> = (0..4).map(|i| azimuth(i, 4)).collect();
        let segs = loop_segments(&az, &[0.1, f64::NAN, 0.1, 0.1], &[0.0; 4], 1.0);
        assert_eq!(segs.len(), 1);
        let want: Vec<[f32; 3]> = [2, 3, 0]
            .iter()
            .map(|&i| ring_point(az[i], 0.1, 0.0))
            .collect();
        assert_eq!(segs[0], want);
    }

    #[test]
    fn full_loop_closes() {
        let az: Vec<f32> = (0..4).map(|i| azimuth(i, 4)).collect();
        let segs = loop_segments(&az, &[0.1; 4], &[0.0; 4], 1.0);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].len(), 5);
        assert_eq!(segs[0][0], segs[0][4]);
    }

    #[test]
    fn top_view_is_round() {
        let mut cam = Camera::default();
        cam.preset(View3::Top);
        let pr = Proj::new(&cam, 100.0, 100.0);
        let d: Vec<f32> = (0..8)
            .map(|i| {
                let p = ring_point(azimuth(i, 8), 0.0, 0.0);
                let (x, y, _) = pr.p(p[0], p[1], p[2]);
                ((x - 50.0).powi(2) + (y - 50.0).powi(2)).sqrt()
            })
            .collect();
        let m = d.iter().sum::<f32>() / 8.0;
        assert!(d.iter().all(|x| (x - m).abs() <= 0.02 * m), "{d:?}");
    }

    #[test]
    fn flat_strips() {
        let (x, y) = flat_point(std::f32::consts::PI, 0.1, Strip::Lower);
        assert!((x - 0.5).abs() < 1e-6 && (y - 0.35).abs() < 1e-6);
    }

    #[test]
    fn isolated_and_edge_gaps() {
        let az: Vec<f32> = (0..4).map(|i| azimuth(i, 4)).collect();
        let z = [0.0; 4];
        let nan = f64::NAN;
        assert!(loop_segments(&az, &[nan; 4], &z, 1.0).is_empty());
        let one = loop_segments(&az, &[nan, 0.1, nan, nan], &z, 1.0);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].len(), 1, "an isolated BPM is a one-point segment");
        let edge = loop_segments(&az, &[nan, 0.1, 0.1, 0.1], &z, 1.0);
        assert_eq!(edge.len(), 1);
        assert_eq!(
            edge[0].len(),
            3,
            "first point missing: no join across the seam"
        );
    }
}
