//! Orbit history and closed-orbit statistics for the 3D donut view.
//!
//! Pure: no EPICS, no drawing. Values are in mm, indexed like the page's
//! `h`/`v` BPM lists; non-finite or |x| >= 999.0 means no data.

use std::collections::VecDeque;

/// One orbit: both planes, mm.
#[derive(Debug, Clone, PartialEq)]
pub struct Orbit3 {
    pub stamp: f64,
    pub label: String,
    pub h: Vec<f64>,
    pub v: Vec<f64>,
}

impl Orbit3 {
    fn plane(&self, vertical: bool) -> &[f64] {
        if vertical {
            &self.v
        } else {
            &self.h
        }
    }
}

/// Finite and not a no-data sentinel.
pub fn valid(x: f64) -> bool {
    x.is_finite() && x.abs() < 999.0
}

/// The newest orbits, capped.
#[derive(Debug, Clone)]
pub struct OrbitStack {
    cap: usize,
    items: VecDeque<Orbit3>,
}

impl OrbitStack {
    pub fn new(cap: usize) -> Self {
        OrbitStack {
            cap,
            items: VecDeque::new(),
        }
    }

    /// False (and ignored) when `o.stamp` equals the newest's.
    pub fn push(&mut self, o: Orbit3) -> bool {
        if self.items.back().is_some_and(|l| l.stamp == o.stamp) {
            return false;
        }
        self.items.push_back(o);
        while self.items.len() > self.cap {
            self.items.pop_front();
        }
        true
    }

    /// Puts `o` in the newest's place (pushes it when the stack is empty):
    /// the same orbit, more of it arrived.
    pub fn replace_newest(&mut self, o: Orbit3) {
        self.items.pop_back();
        self.items.push_back(o);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The newest `n`, oldest first.
    pub fn last(&self, n: usize) -> Vec<&Orbit3> {
        let skip = self.items.len().saturating_sub(n);
        self.items.iter().skip(skip).collect()
    }
}

/// What the deviations are measured from.
#[derive(Debug, Clone, PartialEq)]
pub enum RefKind {
    Closed(String),
    Mean(usize),
    Loaded(String),
    None,
}

/// Per-BPM mean over the orbits' valid values; NaN where none is valid.
pub fn mean_ref(orbits: &[&Orbit3], vertical: bool) -> Vec<f64> {
    let n = orbits
        .iter()
        .map(|o| o.plane(vertical).len())
        .max()
        .unwrap_or(0);
    (0..n)
        .map(|i| {
            let (mut s, mut c) = (0.0, 0usize);
            for o in orbits {
                if let Some(&x) = o.plane(vertical).get(i) {
                    if valid(x) {
                        s += x;
                        c += 1;
                    }
                }
            }
            if c == 0 {
                f64::NAN
            } else {
                s / c as f64
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaneStats {
    pub per_bpm_rms: Vec<f64>,
    pub per_bpm_max: Vec<f64>,
    pub rms: f64,
    pub max: f64,
    /// Up to 5 (index, max deviation), descending.
    pub worst: Vec<(usize, f64)>,
    /// BPMs with no valid deviation in any orbit.
    pub gaps: usize,
    pub within: bool,
}

/// Deviation statistics of `orbits` from `reference`; None with no orbit,
/// an empty reference, or no valid deviation at all (so an all-gap plane is
/// never reported as within tolerance). A BPM whose reference has no data is
/// a gap even where the orbits have data.
pub fn plane_stats(
    orbits: &[&Orbit3],
    reference: &[f64],
    vertical: bool,
    tol: f64,
) -> Option<PlaneStats> {
    if orbits.is_empty() || reference.is_empty() {
        return None;
    }
    let n = reference.len();
    let mut per_rms = vec![f64::NAN; n];
    let mut per_max = vec![f64::NAN; n];
    let (mut total, mut count, mut max, mut gaps) = (0.0, 0usize, 0.0f64, 0usize);
    for i in 0..n {
        let (mut s, mut c, mut m) = (0.0, 0usize, 0.0f64);
        if valid(reference[i]) {
            for o in orbits {
                if let Some(&x) = o.plane(vertical).get(i) {
                    if valid(x) {
                        let d = x - reference[i];
                        s += d * d;
                        c += 1;
                        m = m.max(d.abs());
                    }
                }
            }
        }
        if c == 0 {
            gaps += 1;
            continue;
        }
        per_rms[i] = (s / c as f64).sqrt();
        per_max[i] = m;
        total += s;
        count += c;
        max = max.max(m);
    }
    let mut worst: Vec<(usize, f64)> = per_max
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is_finite())
        .map(|(i, &m)| (i, m))
        .collect();
    worst.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    worst.truncate(5);
    if count == 0 {
        return None;
    }
    let rms = (total / count as f64).sqrt();
    Some(PlaneStats {
        per_bpm_rms: per_rms,
        per_bpm_max: per_max,
        rms,
        max,
        worst,
        gaps,
        within: max <= tol,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orb(stamp: f64, h: &[f64]) -> Orbit3 {
        Orbit3 {
            stamp,
            label: String::new(),
            h: h.to_vec(),
            v: vec![],
        }
    }

    #[test]
    fn stack_caps_and_dedupes() {
        let mut s = OrbitStack::new(3);
        let r: Vec<bool> = [1.0, 2.0, 2.0, 3.0, 4.0]
            .iter()
            .map(|&t| s.push(orb(t, &[0.0])))
            .collect();
        assert_eq!(r, [true, true, false, true, true]);
        assert_eq!(s.len(), 3);
        let st: Vec<f64> = s.last(10).iter().map(|o| o.stamp).collect();
        assert_eq!(st, [2.0, 3.0, 4.0]);
        assert_eq!(s.last(2).len(), 2);
        s.clear();
        assert!(s.is_empty());
    }

    #[test]
    fn replace_newest_keeps_the_count() {
        let mut s = OrbitStack::new(3);
        s.replace_newest(orb(1.0, &[0.0]));
        assert_eq!(s.len(), 1, "an empty stack takes it");
        s.push(orb(2.0, &[0.0]));
        s.replace_newest(orb(2.5, &[1.0]));
        let st: Vec<f64> = s.last(10).iter().map(|o| o.stamp).collect();
        assert_eq!(st, [1.0, 2.5]);
        assert_eq!(s.last(1)[0].h, [1.0]);
    }

    #[test]
    fn sentinels_are_gaps() {
        let o = orb(1.0, &[0.1, -999.99, f64::NAN, 0.3]);
        let st = plane_stats(&[&o], &[0.0; 4], false, 1.0).unwrap();
        assert_eq!(st.gaps, 2);
        assert!((st.max - 0.3).abs() < 1e-12);
        assert!(st.per_bpm_max[1].is_nan());
    }

    #[test]
    fn stats_against_reference() {
        let (a, b) = (orb(1.0, &[1.0, 0.0]), orb(2.0, &[-1.0, 0.0]));
        let st = plane_stats(&[&a, &b], &[0.0, 0.0], false, 0.5).unwrap();
        assert_eq!(st.per_bpm_rms, [1.0, 0.0]);
        assert!((st.rms - 0.5f64.sqrt()).abs() < 1e-12);
        assert_eq!(st.max, 1.0);
        assert_eq!(st.worst[0], (0, 1.0));
        assert!(!st.within);
        assert!(
            plane_stats(&[&a, &b], &[0.0, 0.0], false, 1.0)
                .unwrap()
                .within
        );
    }

    #[test]
    fn reference_fallbacks() {
        let (a, b) = (orb(1.0, &[1.0, f64::NAN]), orb(2.0, &[3.0, f64::NAN]));
        let m = mean_ref(&[&a, &b], false);
        assert_eq!(m[0], 2.0);
        assert!(m[1].is_nan());
        assert!(plane_stats(&[], &[0.0], false, 1.0).is_none());
    }

    #[test]
    fn all_gaps_is_no_verdict() {
        let a = Orbit3 {
            stamp: 1.0,
            label: "a".into(),
            h: vec![f64::NAN, -999.99],
            v: vec![],
        };
        assert!(plane_stats(&[&a], &[0.0, 0.0], false, 0.5).is_none());
        let b = Orbit3 {
            stamp: 2.0,
            label: "b".into(),
            h: vec![0.2, 0.2],
            v: vec![],
        };
        let st = plane_stats(&[&b], &[f64::NAN, 0.0], false, 0.5).unwrap();
        assert_eq!(st.gaps, 1, "a BPM with no reference is a gap");
    }
}
