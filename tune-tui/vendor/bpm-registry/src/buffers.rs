//! Pure rolling buffers + heat color ramp for the analysis views. No EPICS.

use crate::model::Plane;
use std::collections::VecDeque;

#[derive(Debug, Clone, Default)]
pub struct OrbitFrame {
    pub h: Vec<f64>,
    pub v: Vec<f64>,
    pub i: Vec<f64>,
    pub t: f64,
}

#[derive(Debug, Clone)]
pub struct OrbitHistory {
    frames: VecDeque<OrbitFrame>,
    cap: usize,
}

impl OrbitHistory {
    pub fn new(cap: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            cap: cap.max(1),
        }
    }
    pub fn push(&mut self, f: OrbitFrame) {
        self.frames.push_back(f);
        while self.frames.len() > self.cap {
            self.frames.pop_front();
        }
    }
    pub fn set_cap(&mut self, cap: usize) {
        self.cap = cap.max(1);
        while self.frames.len() > self.cap {
            self.frames.pop_front();
        }
    }
    pub fn cap(&self) -> usize {
        self.cap
    }
    pub fn len(&self) -> usize {
        self.frames.len()
    }
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
    pub fn frames(&self) -> &VecDeque<OrbitFrame> {
        &self.frames
    }
    pub fn latest(&self) -> Option<&OrbitFrame> {
        self.frames.back()
    }
    /// Row-major `[BPMs × N]` for `plane`, using only frames whose plane length
    /// matches the latest frame's (so the matrix is rectangular).
    pub fn plane_matrix(&self, plane: Plane) -> Vec<Vec<f64>> {
        fn pick(f: &OrbitFrame, plane: Plane) -> &Vec<f64> {
            match plane {
                Plane::Horizontal => &f.h,
                Plane::Vertical => &f.v,
            }
        }
        let len = match self.latest() {
            Some(f) => pick(f, plane).len(),
            None => return vec![],
        };
        if len == 0 {
            return vec![];
        }
        let cols: Vec<&Vec<f64>> = self
            .frames
            .iter()
            .map(|f| pick(f, plane))
            .filter(|c| c.len() == len)
            .collect();
        // Row-major: row = BPM, col = snapshot.
        (0..len)
            .map(|bpm| cols.iter().map(|c| c[bpm]).collect())
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct WaterfallBuffer {
    rows: VecDeque<Vec<f64>>,
    cap: usize,
}

impl WaterfallBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            rows: VecDeque::new(),
            cap: cap.max(1),
        }
    }
    pub fn push(&mut self, row: Vec<f64>) {
        self.rows.push_back(row);
        while self.rows.len() > self.cap {
            self.rows.pop_front();
        }
    }
    pub fn clear(&mut self) {
        self.rows.clear();
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn rows(&self) -> &VecDeque<Vec<f64>> {
        &self.rows
    }
}

/// Normalized magnitude (clamped to 0..=1) → RGB on a perceptual-ish ramp
/// (blue → cyan → green → yellow → red).
pub fn heat_rgb(norm: f64) -> (u8, u8, u8) {
    let t = norm.clamp(0.0, 1.0);
    let stops = [
        (0.0, (20, 20, 80)),
        (0.25, (0, 160, 200)),
        (0.5, (0, 180, 60)),
        (0.75, (220, 200, 0)),
        (1.0, (220, 40, 20)),
    ];
    for w in stops.windows(2) {
        let (a, (ar, ag, ab)) = w[0];
        let (b, (br, bg, bb)) = w[1];
        if t <= b {
            let f = if b > a { (t - a) / (b - a) } else { 0.0 };
            let lerp = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * f) as u8;
            return (lerp(ar, br), lerp(ag, bg), lerp(ab, bb));
        }
    }
    (220, 40, 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(h: Vec<f64>, t: f64) -> OrbitFrame {
        OrbitFrame {
            v: h.clone(),
            i: h.clone(),
            h,
            t,
        }
    }

    #[test]
    fn history_evicts_oldest_beyond_cap() {
        let mut hist = OrbitHistory::new(16);
        for k in 0..20 {
            hist.push(frame(vec![k as f64], k as f64));
        }
        assert_eq!(hist.len(), 16);
        assert_eq!(hist.latest().unwrap().t, 19.0);
        assert_eq!(hist.frames().front().unwrap().t, 4.0);
    }

    #[test]
    fn set_cap_smaller_trims() {
        let mut hist = OrbitHistory::new(16);
        for k in 0..10 {
            hist.push(frame(vec![k as f64], k as f64));
        }
        hist.set_cap(4);
        assert_eq!(hist.len(), 4);
        assert_eq!(hist.latest().unwrap().t, 9.0);
    }

    #[test]
    fn plane_matrix_is_bpms_by_snapshots() {
        let mut hist = OrbitHistory::new(8);
        hist.push(frame(vec![1.0, 2.0, 3.0], 0.0));
        hist.push(frame(vec![4.0, 5.0, 6.0], 1.0));
        let m = hist.plane_matrix(Plane::Horizontal);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0], vec![1.0, 4.0]);
        assert_eq!(m[2], vec![3.0, 6.0]);
    }

    #[test]
    fn plane_matrix_skips_mismatched_lengths() {
        let mut hist = OrbitHistory::new(8);
        hist.push(frame(vec![1.0, 2.0], 0.0));
        hist.push(frame(vec![3.0, 4.0, 5.0], 1.0));
        let m = hist.plane_matrix(Plane::Horizontal);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0], vec![3.0]);
    }

    #[test]
    fn waterfall_evicts_oldest() {
        let mut wf = WaterfallBuffer::new(3);
        for k in 0..5 {
            wf.push(vec![k as f64]);
        }
        assert_eq!(wf.len(), 3);
        assert_eq!(wf.rows().front().unwrap(), &vec![2.0]);
    }

    #[test]
    fn heat_ramp_endpoints_and_monotone_red() {
        let lo = heat_rgb(0.0);
        let hi = heat_rgb(1.0);
        assert!(lo.2 > lo.0, "low end is bluish");
        assert!(hi.0 > hi.2, "high end is reddish");
        assert_eq!(heat_rgb(-5.0), heat_rgb(0.0));
        assert_eq!(heat_rgb(5.0), heat_rgb(1.0));
    }
}
