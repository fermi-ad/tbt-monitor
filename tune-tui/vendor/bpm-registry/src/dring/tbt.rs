//! Turn-by-turn arrays of one BPM (`POSITION`, `INTENSITY`: one float32 per
//! turn; take lengths from each update).
//!
//! A turn whose raw intensity is not above threshold has no beam. Ours marks it
//! `POSITION` 999.99 and keeps the measured intensity; legacy, which a rollback
//! brings back, `POSITION` n/100 and `INTENSITY` 1000 + n. A no-beam turn has no
//! position to draw, but its intensity is a measurement and is always drawn:
//! only legacy's placeholder is not one. HP303 and VP304 are stored rotated.

use super::{no_beam_intensity, ROTATED};

/// Position magnitudes at or past this are sentinels, not positions.
pub const SENTINEL_FLOOR: f64 = 999.0;

pub fn is_sentinel(v: f64) -> bool {
    v.is_finite() && v.abs() >= SENTINEL_FLOOR
}

/// Index 0 becomes turn 0 (`shown[0] = a[last]`, `shown[t + 1] = a[t]`).
pub fn unrotate(a: &[f64]) -> Vec<f64> {
    let Some((last, rest)) = a.split_last() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(a.len());
    out.push(*last);
    out.extend_from_slice(rest);
    out
}

/// Per turn, whether `bpm` had beam: `None` unless both arrays are here with
/// one length. A non-finite position or intensity is no measurement.
pub fn beam_mask(
    bpm: &str,
    position: Option<&[f64]>,
    intensity: Option<&[f64]>,
) -> Option<Vec<bool>> {
    let (p, i) = (position?, intensity?);
    if p.len() != i.len() {
        return None;
    }
    let none = no_beam_intensity(bpm);
    Some(
        p.iter()
            .zip(i)
            .map(|(&p, &i)| p.is_finite() && !is_sentinel(p) && i.is_finite() && i != none)
            .collect(),
    )
}

/// What the page draws of one BPM's turns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnData {
    /// No-beam turns NaN when `masked`, sentinels NaN either way.
    pub position: Vec<f64>,
    /// Every turn, no-beam ones too; NaN only for legacy's placeholder.
    pub intensity: Vec<f64>,
    /// Turns with beam; `None` when the mask could not be taken.
    pub beam_turns: Option<usize>,
    pub masked: bool,
    pub unrotated: bool,
}

pub fn turn_data(bpm: &str, position: Option<&[f64]>, intensity: Option<&[f64]>) -> TurnData {
    let raw = position.unwrap_or(&[]);
    let mask = if raw.is_empty() {
        None
    } else {
        beam_mask(bpm, position, intensity)
    };
    let mut pos: Vec<f64> = match &mask {
        Some(m) => raw
            .iter()
            .zip(m)
            .map(|(&p, &beam)| if beam { p } else { f64::NAN })
            .collect(),
        None => raw
            .iter()
            .map(|&p| if is_sentinel(p) { f64::NAN } else { p })
            .collect(),
    };
    let placeholder = no_beam_intensity(bpm);
    let mut int: Vec<f64> = intensity
        .unwrap_or(&[])
        .iter()
        .map(|&v| if v == placeholder { f64::NAN } else { v })
        .collect();
    let rot = ROTATED.contains(&bpm);
    if rot {
        pos = unrotate(&pos);
        int = unrotate(&int);
    }
    TurnData {
        position: pos,
        intensity: int,
        beam_turns: mask.as_ref().map(|m| m.iter().filter(|b| **b).count()),
        masked: mask.is_some(),
        unrotated: rot,
    }
}

/// Mean, RMS about zero, min and max of a series' usable values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesStats {
    pub n: usize,
    pub total: usize,
    pub mean: f64,
    pub rms: f64,
    pub min: f64,
    pub max: f64,
}

/// `values` reduced to stats, skipping non-finite entries; `None` when nothing
/// is usable.
pub fn series_stats(values: &[f64]) -> Option<SeriesStats> {
    let (mut n, mut sum, mut sq) = (0usize, 0.0, 0.0);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &v in values {
        if !v.is_finite() {
            continue;
        }
        n += 1;
        sum += v;
        sq += v * v;
        lo = lo.min(v);
        hi = hi.max(v);
    }
    (n > 0).then(|| SeriesStats {
        n,
        total: values.len(),
        mean: sum / n as f64,
        rms: (sq / n as f64).sqrt(),
        min: lo,
        max: hi,
    })
}

/// Statistics of the drawn positions (beam turns only once masked).
pub fn turn_stats(d: &TurnData) -> Option<SeriesStats> {
    series_stats(&d.position)
}

/// Most traces the TBT view holds (the 8-colour wave palette).
pub const MAX_TRACES: usize = 8;

/// The overlaid BPMs in toggle order, each with a colour slot for its life.
#[derive(Debug, Clone, Default)]
pub struct TbtSet {
    traces: Vec<(usize, usize)>,
    /// Why the last toggle was refused.
    pub notice: Option<String>,
}

impl TbtSet {
    /// `(ring index, colour slot)` in toggle order.
    pub fn traces(&self) -> &[(usize, usize)] {
        &self.traces
    }

    pub fn contains(&self, bpm: usize) -> bool {
        self.traces.iter().any(|t| t.0 == bpm)
    }

    /// Adds or removes; refused past [`MAX_TRACES`]. Removing never recolours.
    pub fn toggle(&mut self, bpm: usize) {
        if let Some(i) = self.traces.iter().position(|t| t.0 == bpm) {
            self.traces.remove(i);
            self.notice = None;
            return;
        }
        if self.traces.len() >= MAX_TRACES {
            self.notice = Some(format!(
                "TBT: {MAX_TRACES} traces max \u{2014} untick one first"
            ));
            return;
        }
        let slot = (0..)
            .find(|s| !self.traces.iter().any(|t| t.1 == *s))
            .unwrap_or(0);
        self.traces.push((bpm, slot));
        self.notice = None;
    }

    pub fn clear(&mut self) {
        self.traces.clear();
        self.notice = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_a_trace_never_recolours_the_others() {
        let mut s = TbtSet::default();
        s.toggle(1);
        s.toggle(2);
        s.toggle(3);
        s.toggle(2);
        assert_eq!(s.traces(), &[(1, 0), (3, 2)]);
        s.toggle(4);
        assert_eq!(s.traces(), &[(1, 0), (3, 2), (4, 1)]);
    }

    #[test]
    fn a_ninth_trace_is_refused_with_a_notice() {
        let mut s = TbtSet::default();
        for i in 0..8 {
            s.toggle(i);
        }
        s.toggle(9);
        assert_eq!(s.traces().len(), 8);
        assert!(s.notice.as_deref().unwrap().contains("untick one"));
        s.toggle(0);
        assert!(s.notice.is_none());
    }
}
