//! Pure signal analysis for BPM waveforms — FFT, peak/tune detection, stats.
//! Depends only on `rustfft` (pure Rust); no EPICS.

use nalgebra::DMatrix;
use rustfft::{num_complex::Complex, FftPlanner};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub mean: f64,
    pub rms: f64,
    pub peak_to_peak: f64,
}

/// Time-domain statistics of a real signal.
pub fn signal_stats(samples: &[f64]) -> Stats {
    if samples.is_empty() {
        return Stats {
            mean: 0.0,
            rms: 0.0,
            peak_to_peak: 0.0,
        };
    }
    let n = samples.len() as f64;
    let mean = samples.iter().sum::<f64>() / n;
    let rms = (samples.iter().map(|x| x * x).sum::<f64>() / n).sqrt();
    let lo = samples.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = samples.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    Stats {
        mean,
        rms,
        peak_to_peak: hi - lo,
    }
}

/// Magnitude spectrum of a real signal: returns the magnitudes of bins
/// `0..=N/2` (DC through Nyquist). Empty input → empty output.
pub fn fft_magnitude(samples: &[f64]) -> Vec<f64> {
    let n = samples.len();
    if n == 0 {
        return Vec::new();
    }
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(n);
    let mut buf: Vec<Complex<f64>> = samples.iter().map(|&x| Complex::new(x, 0.0)).collect();
    fft.process(&mut buf);
    let half = n / 2;
    buf[..=half].iter().map(|c| c.norm()).collect()
}

/// Fractional tune (cycles/turn) for FFT bin `bin` of an `n`-sample transform.
/// Valid range is `0.0..=0.5` for bins `0..=n/2`.
pub fn fractional_tune(bin: usize, n: usize) -> f64 {
    if n == 0 {
        return 0.0;
    }
    bin as f64 / n as f64
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peak {
    pub tune: f64,
    pub magnitude: f64,
}

/// Find the strongest spectral peaks. `mags` are bin magnitudes (as from
/// [`fft_magnitude`]), `n` is the original sample count (for the tune axis).
/// DC (bin 0) is excluded. Returns up to `top` local maxima, sorted by
/// magnitude descending, each labeled with its fractional tune.
pub fn find_peaks(mags: &[f64], n: usize, top: usize) -> Vec<Peak> {
    if mags.len() < 3 || top == 0 {
        return Vec::new();
    }
    let mut peaks: Vec<Peak> = Vec::new();
    // Skip bin 0 (DC); scan interior bins for local maxima.
    for i in 1..mags.len() - 1 {
        if mags[i] > mags[i - 1] && mags[i] >= mags[i + 1] {
            peaks.push(Peak {
                tune: fractional_tune(i, n),
                magnitude: mags[i],
            });
        }
    }
    peaks.sort_by(|a, b| {
        b.magnitude
            .partial_cmp(&a.magnitude)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    peaks.truncate(top);
    peaks
}

/// Spatial FFT of one orbit plane (FFT along the BPM-index axis) → magnitude
/// vs spatial harmonic number. Sentinel (`999.0`) / non-finite samples are
/// replaced by the plane mean; the mean is then removed so DC does not swamp
/// the harmonics. `points` x-values are harmonic numbers (bin index).
pub struct SpatialSpectrum {
    pub points: Vec<(f64, f64)>,
    pub peaks: Vec<Peak>,
    pub n: usize,
}

pub fn orbit_spatial_fft(plane: &[f64]) -> SpatialSpectrum {
    const SENTINEL: f64 = 999.0;
    let n = plane.len();
    let good: Vec<f64> = plane
        .iter()
        .copied()
        .filter(|v| (v - SENTINEL).abs() > f64::EPSILON && v.is_finite())
        .collect();
    let mean = if good.is_empty() {
        0.0
    } else {
        good.iter().sum::<f64>() / good.len() as f64
    };
    let cleaned: Vec<f64> = plane
        .iter()
        .map(|&v| {
            if (v - SENTINEL).abs() <= f64::EPSILON || !v.is_finite() {
                0.0
            } else {
                v - mean
            }
        })
        .collect();
    let mags = fft_magnitude(&cleaned);
    let points = mags
        .iter()
        .enumerate()
        .map(|(i, m)| (i as f64, *m))
        .collect();
    let peaks = find_peaks(&mags, n, 5);
    SpatialSpectrum { points, peaks, n }
}

pub struct SvdResult {
    pub singular_values: Vec<f64>,
    pub u: Vec<Vec<f64>>,
    pub v: Vec<Vec<f64>>,
}

/// SVD of an orbit matrix `[BPMs × N snapshots]` (row-major). Each BPM row is
/// mean-subtracted (removes the static closed orbit so modes capture motion).
/// Empty / degenerate input → empty result.
pub fn orbit_svd(matrix: &[Vec<f64>]) -> SvdResult {
    let bpms = matrix.len();
    let n = matrix.first().map(|r| r.len()).unwrap_or(0);
    if bpms == 0 || n == 0 {
        return SvdResult {
            singular_values: vec![],
            u: vec![],
            v: vec![],
        };
    }
    const SENTINEL: f64 = 999.0;
    let mut flat = Vec::with_capacity(bpms * n);
    for row in matrix {
        let clean: Vec<f64> = row
            .iter()
            .map(|&v| {
                if (v - SENTINEL).abs() <= f64::EPSILON || !v.is_finite() {
                    0.0
                } else {
                    v
                }
            })
            .collect();
        let mean = clean.iter().sum::<f64>() / clean.len() as f64;
        for v in clean {
            flat.push(v - mean);
        }
    }
    let m = DMatrix::from_row_slice(bpms, n, &flat);
    let svd = m.svd(true, true);
    let singular_values: Vec<f64> = svd.singular_values.iter().copied().collect();
    let k = singular_values.len();
    // U columns are spatial modes (length bpms); V^T rows are temporal modes.
    let u_mat = svd.u.expect("u computed");
    let vt_mat = svd.v_t.expect("v_t computed");
    let u: Vec<Vec<f64>> = (0..k)
        .map(|c| u_mat.column(c).iter().copied().collect())
        .collect();
    let v: Vec<Vec<f64>> = (0..k)
        .map(|r| vt_mat.row(r).iter().copied().collect())
        .collect();
    SvdResult {
        singular_values,
        u,
        v,
    }
}

/// A fixed-bin histogram over finite samples (NaN/inf dropped).
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    pub lo: f64,
    pub hi: f64,
    pub counts: Vec<u32>,
}

impl Histogram {
    pub fn bin_width(&self) -> f64 {
        (self.hi - self.lo) / self.counts.len().max(1) as f64
    }

    pub fn bin_center(&self, i: usize) -> f64 {
        self.lo + (i as f64 + 0.5) * self.bin_width()
    }

    pub fn max_count(&self) -> u32 {
        self.counts.iter().copied().max().unwrap_or(0)
    }
}

/// Bin `values` into `bins` equal-width bins spanning the finite min..max.
/// Degenerate inputs (no finite samples, or all samples equal) produce a
/// single-bin histogram centered on the value so callers always render
/// something sensible. Used for the MI-8 per-bunch channel-intensity plots.
pub fn histogram(values: &[f64], bins: usize) -> Histogram {
    let bins = bins.max(1);
    let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return Histogram {
            lo: 0.0,
            hi: 1.0,
            counts: vec![0],
        };
    }
    let lo = finite.iter().cloned().fold(f64::INFINITY, f64::min);
    let hi = finite.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if hi <= lo {
        return Histogram {
            lo: lo - 0.5,
            hi: lo + 0.5,
            counts: vec![finite.len() as u32],
        };
    }
    let mut counts = vec![0u32; bins];
    let w = (hi - lo) / bins as f64;
    for v in finite {
        // hi lands exactly on the last bin edge — clamp it in.
        let i = (((v - lo) / w) as usize).min(bins - 1);
        counts[i] += 1;
    }
    Histogram { lo, hi, counts }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn stats_of_known_signal() {
        let s = [1.0, -1.0, 1.0, -1.0];
        let st = signal_stats(&s);
        assert!((st.mean - 0.0).abs() < 1e-12);
        assert!((st.rms - 1.0).abs() < 1e-12);
        assert!((st.peak_to_peak - 2.0).abs() < 1e-12);
    }

    #[test]
    fn stats_empty_is_zero() {
        let st = signal_stats(&[]);
        assert_eq!(
            st,
            Stats {
                mean: 0.0,
                rms: 0.0,
                peak_to_peak: 0.0
            }
        );
    }

    #[test]
    fn fft_magnitude_length_is_half_plus_one() {
        let s: Vec<f64> = (0..64).map(|k| (k as f64).sin()).collect();
        let m = fft_magnitude(&s);
        assert_eq!(m.len(), 64 / 2 + 1);
    }

    #[test]
    fn dominant_peak_is_at_input_tune() {
        // Pure sine at fractional tune q = 0.25 over N = 64 samples.
        let n = 64usize;
        let q = 0.25;
        let s: Vec<f64> = (0..n).map(|k| (2.0 * PI * q * k as f64).sin()).collect();
        let mags = fft_magnitude(&s);
        let peaks = find_peaks(&mags, n, 1);
        assert_eq!(peaks.len(), 1);
        assert!(
            (peaks[0].tune - q).abs() < 1e-9,
            "tune was {}",
            peaks[0].tune
        );
    }

    #[test]
    fn fractional_tune_maps_bins() {
        assert_eq!(fractional_tune(16, 64), 0.25);
        assert_eq!(fractional_tune(0, 64), 0.0);
        assert_eq!(fractional_tune(0, 0), 0.0);
    }

    #[test]
    fn find_peaks_handles_short_input() {
        assert!(find_peaks(&[1.0, 2.0], 2, 3).is_empty());
        assert!(find_peaks(&[1.0, 2.0, 3.0], 4, 0).is_empty());
    }

    #[test]
    fn spatial_fft_peaks_at_input_harmonic() {
        // Spatial sinusoid: 3 full cycles across N = 32 BPMs.
        let n = 32usize;
        let h = 3.0;
        let plane: Vec<f64> = (0..n)
            .map(|k| (2.0 * PI * h * k as f64 / n as f64).sin())
            .collect();
        let s = orbit_spatial_fft(&plane);
        assert_eq!(s.n, n);
        assert_eq!(s.points.len(), n / 2 + 1);
        let top = s.peaks.first().expect("a peak");
        let harmonic = (top.tune * n as f64).round() as usize;
        assert_eq!(harmonic, 3, "harmonic was {harmonic}");
    }

    #[test]
    fn spatial_fft_ignores_sentinels_and_dc() {
        // Flat orbit with a sentinel gap → mean-subtracted, no panic.
        let mut plane = vec![5.0; 16];
        plane[4] = 999.0; // SENTINEL
        let s = orbit_spatial_fft(&plane);
        assert_eq!(s.points.len(), 16 / 2 + 1);
    }

    #[test]
    fn svd_recovers_rank_one_modes() {
        // M[i][j] = a[i] * b[j] with b mean-zero (so per-row mean is already 0).
        let a = [1.0, 2.0, 3.0]; // spatial shape over 3 BPMs
        let b = [1.0, -1.0]; // temporal over 2 snapshots, mean zero
        let matrix: Vec<Vec<f64>> = a
            .iter()
            .map(|&ai| b.iter().map(|&bj| ai * bj).collect())
            .collect();

        let r = orbit_svd(&matrix);
        assert_eq!(r.singular_values.len(), 2);
        let s0 = r.singular_values[0];
        let s1 = r.singular_values[1];
        let expected = (14.0_f64).sqrt() * (2.0_f64).sqrt(); // ||a|| * ||b||
        assert!((s0 - expected).abs() < 1e-9, "s0 = {s0}");
        assert!(s1 < 1e-9, "s1 = {s1}");

        // u[0] is proportional to a (up to sign): ratios match.
        let u0 = &r.u[0];
        let sign = (u0[0] / a[0]).signum();
        for i in 0..3 {
            assert!((sign * u0[i] - a[i] / (14.0_f64).sqrt()).abs() < 1e-9);
        }
    }

    #[test]
    fn svd_empty_matrix_is_empty() {
        let r = orbit_svd(&[]);
        assert!(r.singular_values.is_empty());
        assert!(r.u.is_empty());
        assert!(r.v.is_empty());
    }

    #[test]
    fn histogram_bins_uniform_samples() {
        let h = histogram(&[0.0, 0.25, 0.5, 0.75, 1.0], 4);
        assert_eq!(h.lo, 0.0);
        assert_eq!(h.hi, 1.0);
        // 1.0 sits ON the top edge and is clamped into the last bin.
        assert_eq!(h.counts, vec![1, 1, 1, 2]);
        assert!((h.bin_center(0) - 0.125).abs() < 1e-12);
        assert_eq!(h.max_count(), 2);
    }

    #[test]
    fn histogram_drops_non_finite() {
        let h = histogram(&[f64::NAN, 1.0, f64::INFINITY, 3.0], 2);
        assert_eq!(h.counts.iter().sum::<u32>(), 2);
        assert_eq!(h.lo, 1.0);
        assert_eq!(h.hi, 3.0);
    }

    #[test]
    fn histogram_degenerate_inputs() {
        // No finite samples at all.
        let empty = histogram(&[f64::NAN], 8);
        assert_eq!(empty.counts, vec![0]);
        // All samples identical: single bin centered on the value.
        let flat = histogram(&[42.0, 42.0, 42.0], 8);
        assert_eq!(flat.counts, vec![3]);
        assert!((flat.bin_center(0) - 42.0).abs() < 1e-12);
        // Zero requested bins clamps to one.
        let one = histogram(&[1.0, 2.0], 0);
        assert_eq!(one.counts.len(), 1);
        assert_eq!(one.counts[0], 2);
    }
}
