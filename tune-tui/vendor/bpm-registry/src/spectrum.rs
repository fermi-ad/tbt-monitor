//! The TBT spectrum: amplitude against fractional tune, from the turns that
//! carry a measurement.
//!
//! A no-beam turn is a NaN gap, and an FFT needs evenly spaced samples. The
//! default takes the longest contiguous run of measured turns: zero- or
//! mean-filling a gap multiplies the signal by the beam mask, so an intermittent
//! beam writes its own comb over the tune. [`Gaps::FillMean`] is there for a beam
//! too broken up to leave a usable run, and reports how many turns it invented.
//! The mean is removed and a Hann window applied; magnitudes are scaled so a
//! sine of amplitude A reads A (mm for position).

use crate::analysis::{fft_magnitude, find_peaks, fractional_tune, Peak};
use crate::dring::tbt::series_stats;
use std::ops::Range;

/// Below this many turns there is no spectrum worth drawing.
pub const MIN_TURNS: usize = 16;

/// Peaks reported per trace.
const TOP_PEAKS: usize = 3;

/// A peak under this fraction of the strongest bin is numerical noise.
const FLAT_RMS: f64 = 1e-12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Gaps {
    /// The longest run of measured turns.
    #[default]
    LongestRun,
    /// Every turn in range, gaps set to the mean.
    FillMean,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnSpectrum {
    /// `(fractional tune, amplitude)`, bins `0..=n/2`.
    pub points: Vec<(f64, f64)>,
    pub peaks: Vec<Peak>,
    /// First turn the transform covers.
    pub first_turn: usize,
    /// Turns transformed: the tune resolution is `1 / used`.
    pub used: usize,
    /// Turns set to the mean ([`Gaps::FillMean`] only).
    pub gaps_filled: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpectrumError {
    TooFew { found: usize },
}

/// The longest run of finite samples in `x`, as `(start, len)`.
fn longest_run(x: &[f64]) -> (usize, usize) {
    let (mut best, mut start, mut len) = ((0, 0), 0, 0);
    for (i, v) in x.iter().enumerate() {
        if v.is_finite() {
            if len == 0 {
                start = i;
            }
            len += 1;
            if len > best.1 {
                best = (start, len);
            }
        } else {
            len = 0;
        }
    }
    best
}

/// The spectrum of `values[turns]` (clipped to the array).
pub fn turn_spectrum(
    values: &[f64],
    turns: Range<usize>,
    gaps: Gaps,
) -> Result<TurnSpectrum, SpectrumError> {
    let end = turns.end.min(values.len());
    let lo = turns.start.min(end);
    let slice = &values[lo..end];
    let (first, picked, filled) = match gaps {
        Gaps::LongestRun => {
            let (s, n) = longest_run(slice);
            (lo + s, slice[s..s + n].to_vec(), 0)
        }
        Gaps::FillMean => {
            let measured = slice.iter().filter(|v| v.is_finite()).count();
            if measured < MIN_TURNS {
                return Err(SpectrumError::TooFew { found: measured });
            }
            let mean = series_stats(slice).map_or(0.0, |s| s.mean);
            let x = slice
                .iter()
                .map(|v| if v.is_finite() { *v } else { mean })
                .collect();
            (lo, x, slice.len() - measured)
        }
    };
    let n = picked.len();
    if n < MIN_TURNS {
        return Err(SpectrumError::TooFew { found: n });
    }
    let mean = picked.iter().sum::<f64>() / n as f64;
    let scale = std::f64::consts::TAU / (n - 1) as f64;
    let window = |i: usize| 0.5 - 0.5 * (scale * i as f64).cos();
    let windowed: Vec<f64> = picked
        .iter()
        .enumerate()
        .map(|(i, v)| (v - mean) * window(i))
        .collect();
    let gain: f64 = (0..n).map(window).sum();
    let mags: Vec<f64> = fft_magnitude(&windowed)
        .iter()
        .map(|m| 2.0 * m / gain)
        .collect();
    let points = mags
        .iter()
        .enumerate()
        .map(|(i, m)| (fractional_tune(i, n), *m))
        .collect();
    let flat = windowed.iter().all(|v| v.abs() < FLAT_RMS);
    let peaks = if flat {
        Vec::new()
    } else {
        find_peaks(&mags, n, TOP_PEAKS)
    };
    Ok(TurnSpectrum {
        points,
        peaks,
        first_turn: first,
        used: n,
        gaps_filled: filled,
    })
}
