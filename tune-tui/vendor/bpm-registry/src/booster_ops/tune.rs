//! The Booster's tune: the TBT spectrum of successive windows, and the peak
//! that counts as the tune line, through the shared search
//! (`crate::tune_scan`) with the Booster's [`BOOSTER`] band.
//!
//! The closed orbit moves several mm through the ramp, so a plain spectrum's
//! strongest line is that drift at Q ~ 0.001 (live HP21L, 2026-11-13). The
//! Booster path therefore takes a least-squares line out of each window
//! ([`detrend`]) and looks for the tune only inside [`Q_BAND`], and only calls
//! a peak a tune line when it stands [`CLEAR`] times above the band's median.
//! The Delivery Ring's FFT pane spectrum (`crate::spectrum`) is unchanged.

use crate::analysis::Peak;
#[cfg(test)]
use crate::spectrum::turn_spectrum;
use crate::spectrum::{Gaps, SpectrumError, TurnSpectrum};
use crate::tune_scan::{self, Band};
use std::ops::Range;

pub use crate::tune_scan::{detrend, TuneRow};

/// Where the Booster tune line is looked for (fractional tune).
pub const Q_BAND: [f64; 2] = [0.05, 0.5];
/// A peak this many times the band's median magnitude is a tune line. White
/// noise alone reaches about 3.3 times over the ~1,900 band bins of a
/// 4096-turn spectrum (the test below), so 3 would call noise a line.
pub const CLEAR: f64 = 5.0;
/// The Booster's band: [`Q_BAND`], [`CLEAR`], each window detrended.
pub const BOOSTER: Band = Band {
    q: Q_BAND,
    clear: CLEAR,
    detrend: true,
};

/// The spectrum the Booster page shows: `x[turns]` detrended, then
/// `turn_spectrum`. `first_turn` counts from the start of `x`.
pub fn booster_spectrum(
    x: &[f64],
    turns: Range<usize>,
    gaps: Gaps,
) -> Result<TurnSpectrum, SpectrumError> {
    tune_scan::spectrum(x, turns, gaps, &BOOSTER)
}

/// [`tune_scan::tune_line`] in [`BOOSTER`]'s band. `None` = no clear tune
/// line.
pub fn tune_line(points: &[(f64, f64)]) -> Option<Peak> {
    tune_scan::tune_line(points, &BOOSTER)
}

/// [`tune_scan::waterfall`] with [`BOOSTER`]. An array shorter than the
/// window says "not enough beam turns", as the Booster page always has.
pub fn tune_waterfall(x: &[f64], window: usize, step: usize) -> Result<Vec<TuneRow>, String> {
    if x.len() < window {
        return Err("not enough beam turns".into());
    }
    tune_scan::waterfall(x, window, step, &BOOSTER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::SpectrumError;

    fn chirp(n: usize) -> Vec<f64> {
        let mut phi = 0.0;
        (0..n)
            .map(|k| {
                phi += 0.20 + 0.10 * k as f64 / (n - 1) as f64;
                (std::f64::consts::TAU * phi).cos()
            })
            .collect()
    }

    #[test]
    fn waterfall_tracks_moving_tune() {
        let rows = tune_waterfall(&chirp(20_000), 1024, 512).unwrap();
        assert_eq!(rows[0].mags.len(), 513);
        let (a, b) = (rows[0].q.unwrap(), rows.last().unwrap().q.unwrap());
        assert!((a - 0.20).abs() < 0.01, "{a}");
        assert!((b - 0.30).abs() < 0.01, "{b}");
        assert_eq!(rows[0].center_turn, 512);
    }

    #[test]
    fn waterfall_no_beam_is_empty() {
        let x = vec![f64::NAN; 5000];
        assert_eq!(
            tune_waterfall(&x, 1024, 512),
            Err("not enough beam turns".to_string())
        );
    }

    #[test]
    fn spectrum_short_run_is_error() {
        let x = [1.0, 2.0, 3.0, f64::NAN, 4.0];
        assert!(matches!(
            turn_spectrum(&x, 0..x.len(), Gaps::LongestRun),
            Err(SpectrumError::TooFew { .. })
        ));
        assert!(tune_waterfall(&x, 1024, 512).is_err());
    }

    /// A deterministic noise in -1..1.
    fn noise(n: usize, seed: u64) -> Vec<f64> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (x >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
            })
            .collect()
    }

    /// Orbit motion through the ramp: several mm, slow, not a straight line.
    fn drift(n: usize) -> Vec<f64> {
        (0..n)
            .map(|k| {
                let t = k as f64 / n as f64;
                8.0 * (std::f64::consts::PI * t).sin() - 3.0 * t + 1.5
            })
            .collect()
    }

    #[test]
    fn detrend_removes_a_line_and_keeps_gaps() {
        let x: Vec<f64> = (0..100)
            .map(|k| {
                if k % 10 == 3 {
                    f64::NAN
                } else {
                    2.0 + 0.5 * k as f64
                }
            })
            .collect();
        let d = detrend(&x);
        assert!(d[3].is_nan() && d[13].is_nan());
        assert!(d.iter().filter(|v| v.is_finite()).all(|v| v.abs() < 1e-9));
        assert!(detrend(&[f64::NAN; 4]).iter().all(|v| v.is_nan()));
    }

    #[test]
    fn drifting_chirp_still_tracks_tune() {
        let x: Vec<f64> = chirp(20_000)
            .iter()
            .zip(drift(20_000))
            .map(|(a, b)| a + b)
            .collect();
        let rows = tune_waterfall(&x, 1024, 512).unwrap();
        assert_eq!(rows.len(), 38);
        for (i, r) in rows.iter().enumerate() {
            let want = 0.20 + 0.10 * r.center_turn as f64 / 19_999.0;
            let q = r.q.unwrap_or_else(|| panic!("row {i} has no clear line"));
            assert!((q - want).abs() < 0.01, "row {i}: {q} vs {want}");
        }
    }

    #[test]
    fn tune_line_searches_the_band_and_needs_a_clear_peak() {
        let n = 4096;
        let line: Vec<f64> = (0..n)
            .map(|k| 0.5 * (std::f64::consts::TAU * 0.31 * k as f64).cos())
            .collect();
        let with_drift: Vec<f64> = line
            .iter()
            .zip(drift(n))
            .zip(noise(n, 7))
            .map(|((a, b), c)| a + b + 0.05 * c)
            .collect();
        let s = booster_spectrum(&with_drift, 0..n, Gaps::LongestRun).unwrap();
        let p = tune_line(&s.points).expect("a clear line at 0.31");
        assert!((p.tune - 0.31).abs() < 0.002, "{}", p.tune);
        assert!(p.tune >= Q_BAND[0] && p.tune <= Q_BAND[1]);
        // Drift alone, or noise alone: no clear tune line, not a spurious Q.
        let s = booster_spectrum(&noise(n, 3), 0..n, Gaps::LongestRun).unwrap();
        assert_eq!(tune_line(&s.points), None);
        let d: Vec<f64> = drift(n)
            .iter()
            .zip(noise(n, 5))
            .map(|(a, b)| a + 0.01 * b)
            .collect();
        let s = booster_spectrum(&d, 0..n, Gaps::LongestRun).unwrap();
        assert_eq!(tune_line(&s.points), None);
        assert_eq!(Q_BAND, [0.05, 0.5]);
    }

    /// Spectrum points `(q, amplitude)` at `q = k / n` over 0..=0.5.
    fn points(n: usize, amp: impl Fn(usize, f64) -> f64) -> Vec<(f64, f64)> {
        (0..=n / 2)
            .map(|k| {
                let q = k as f64 / n as f64;
                (q, amp(k, q))
            })
            .collect()
    }

    /// The first bin in the band (`k0`, at Q 0.05) and the bin under it.
    fn edge(n: usize) -> usize {
        (0..=n / 2)
            .find(|&k| k as f64 / n as f64 >= Q_BAND[0])
            .unwrap()
    }

    /// Live HP21L (2026-11-13) read "Q 0.0500": a drift's tail is largest at the
    /// band's lower edge. A decaying drift with a leakage null just under the
    /// edge makes that first bin a local maximum against its neighbour outside
    /// the band; it is still no tune line.
    #[test]
    fn a_drift_peaking_at_the_band_edge_is_no_tune_line() {
        let n = 4096;
        let k0 = edge(n);
        let drift = points(n, |k, q| if k + 1 == k0 { 1e-4 } else { 1.0 / (q + 1e-3) });
        // Under the old rule the edge bin was the strongest local maximum.
        assert!(drift[k0].1 > drift[k0 - 1].1 && drift[k0].1 > drift[k0 + 1].1);
        assert_eq!(tune_line(&drift), None);
        // The same at the top edge (a rising tail, largest at Q 0.5).
        let top = points(n, |_, q| 1.0 + 100.0 * q.powi(8));
        assert_eq!(tune_line(&top), None);
    }

    /// A line must stand strictly above both neighbours, inside the band.
    #[test]
    fn a_tune_line_is_an_interior_strict_local_maximum() {
        let n = 4096;
        let k = (0.31 * n as f64).round() as usize;
        let line = points(n, |j, _| if j == k { 10.0 } else { 1.0 });
        let p = tune_line(&line).expect("an interior peak");
        assert!((p.tune - 0.31).abs() < 1e-3, "{}", p.tune);
        // A flat top two bins wide is not a strict maximum.
        let flat = points(n, |j, _| if j == k || j == k + 1 { 10.0 } else { 1.0 });
        assert_eq!(tune_line(&flat), None);
        // The first bin in the band, however tall, is not a line.
        let k0 = edge(n);
        let at_edge = points(n, |j, _| if j == k0 { 10.0 } else { 1.0 });
        assert_eq!(tune_line(&at_edge), None);
    }

    #[test]
    fn booster_spectrum_reports_turns_of_the_array() {
        let mut x = vec![f64::NAN; 300];
        for (k, v) in x.iter_mut().enumerate().skip(100).take(150) {
            *v = (std::f64::consts::TAU * 0.2 * k as f64).cos();
        }
        let s = booster_spectrum(&x, 50..300, Gaps::LongestRun).unwrap();
        assert_eq!((s.first_turn, s.used), (100, 150));
    }

    #[test]
    fn spectrum_reexport_keeps_dring_tests_green() {
        use crate::dring::spectrum as d;
        let x: Vec<f64> = (0..256)
            .map(|i| (std::f64::consts::TAU * 0.25 * i as f64).cos())
            .collect();
        let a = d::turn_spectrum(&x, 0..256, d::Gaps::LongestRun).unwrap();
        let b = turn_spectrum(&x, 0..256, Gaps::LongestRun).unwrap();
        assert_eq!(a, b);
    }
}
