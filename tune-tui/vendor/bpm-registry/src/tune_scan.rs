//! The tune search shared by the Booster and Delivery Ring pages: the TBT
//! spectrum of successive windows, and the peak that counts as the tune line,
//! both inside a [`Band`] each page sets.
//!
//! A closed orbit that moves through a window puts its strongest line at
//! Q ~ 0.001 (live Booster HP21L, 2026-11-13). A band can therefore take a
//! least-squares line out of each window ([`detrend`]), and a peak is a tune
//! line only inside `band.q` and only when it stands `band.clear` times above
//! the band's median.

use crate::analysis::Peak;
use crate::spectrum::{turn_spectrum, Gaps, SpectrumError, TurnSpectrum};
use std::ops::Range;

/// Where a page looks for its tune line and what it calls one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    /// Fractional tune range searched, `[low, high]`.
    pub q: [f64; 2],
    /// A peak this many times the band's median magnitude is a tune line.
    pub clear: f64,
    /// Take a least-squares line out of each window before the transform.
    pub detrend: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuneRow {
    /// Middle turn of the window.
    pub center_turn: usize,
    /// Spectrum magnitudes, bins `0..=window/2`; all NaN when the window had
    /// too few beam turns.
    pub mags: Vec<f64>,
    /// The tune line ([`tune_line`]); `None` when there is no clear one (or
    /// no spectrum).
    pub q: Option<f64>,
}

/// `x` minus its least-squares line through the finite samples; gaps stay
/// NaN. Fewer than two finite samples: unchanged.
pub fn detrend(x: &[f64]) -> Vec<f64> {
    let (mut n, mut st, mut sx, mut stt, mut stx) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (k, v) in x.iter().enumerate().filter(|(_, v)| v.is_finite()) {
        let t = k as f64;
        n += 1.0;
        st += t;
        sx += v;
        stt += t * t;
        stx += t * v;
    }
    let den = n * stt - st * st;
    if n < 2.0 || den == 0.0 {
        return x.to_vec();
    }
    let slope = (n * stx - st * sx) / den;
    let icpt = (sx - slope * st) / n;
    x.iter()
        .enumerate()
        .map(|(k, v)| v - (icpt + slope * k as f64))
        .collect()
}

/// `x[turns]`, detrended when `band.detrend`, then [`turn_spectrum`].
/// `first_turn` counts from the start of `x`.
pub fn spectrum(
    x: &[f64],
    turns: Range<usize>,
    gaps: Gaps,
    band: &Band,
) -> Result<TurnSpectrum, SpectrumError> {
    let end = turns.end.min(x.len());
    let lo = turns.start.min(end);
    let d = if band.detrend {
        detrend(&x[lo..end])
    } else {
        x[lo..end].to_vec()
    };
    let mut s = turn_spectrum(&d, 0..d.len(), gaps)?;
    s.first_turn += lo;
    Ok(s)
}

/// The tune line of a spectrum's `(tune, amplitude)` points: the strongest
/// interior local maximum of `band.q` (strictly above both neighbours, and
/// not the band's first or last bin, where a drift's tail or leakage peaks),
/// when it is at least `band.clear` times the band's median. `None` = no
/// clear tune line.
pub fn tune_line(points: &[(f64, f64)], band: &Band) -> Option<Peak> {
    let inside: Vec<usize> = (1..points.len().saturating_sub(1))
        .filter(|&i| points[i].0 >= band.q[0] && points[i].0 <= band.q[1])
        .collect();
    let mut mags: Vec<f64> = inside
        .iter()
        .map(|&i| points[i].1)
        .filter(|m| m.is_finite())
        .collect();
    if mags.len() < 3 {
        return None;
    }
    mags.sort_by(f64::total_cmp);
    let median = mags[mags.len() / 2];
    let inner = &inside[1..inside.len() - 1];
    let best = inner
        .iter()
        .copied()
        .filter(|&i| points[i].1 > points[i - 1].1 && points[i].1 > points[i + 1].1)
        .max_by(|&a, &b| points[a].1.total_cmp(&points[b].1))?;
    let (tune, magnitude) = points[best];
    (magnitude >= band.clear * median && magnitude > 0.0).then_some(Peak { tune, magnitude })
}

/// Windows of `window` turns, advancing `step`, that fit in `n` turns.
pub fn window_count(n: usize, window: usize, step: usize) -> usize {
    if window == 0 || step == 0 || n < window {
        0
    } else {
        (n - window) / step + 1
    }
}

/// One spectrum per `window` turns, advancing `step` ([`window_count`]
/// rows), each through [`spectrum`] with `band`. Gaps use the longest run
/// inside each window. Err when no window holds enough beam turns, or when
/// `x` is shorter than one window.
pub fn waterfall(
    x: &[f64],
    window: usize,
    step: usize,
    band: &Band,
) -> Result<Vec<TuneRow>, String> {
    const ERR: &str = "not enough beam turns";
    if window == 0 || step == 0 {
        return Err(ERR.into());
    }
    if x.len() < window {
        return Err(format!(
            "array shorter than the window ({} < {window})",
            x.len()
        ));
    }
    let bins = window / 2 + 1;
    let mut any = false;
    let rows = (0..window_count(x.len(), window, step))
        .map(|k| {
            let start = k * step;
            let center_turn = start + window / 2;
            let mut mags = vec![f64::NAN; bins];
            let Ok(s) = spectrum(x, start..start + window, Gaps::LongestRun, band) else {
                return TuneRow {
                    center_turn,
                    mags,
                    q: None,
                };
            };
            any = true;
            // A shorter run gives fewer bins; its points still map to tune,
            // so resample onto the window's bin grid by nearest tune.
            for (i, m) in mags.iter_mut().enumerate() {
                let q = i as f64 / window as f64;
                let j = ((q * s.used as f64).round() as usize).min(s.points.len() - 1);
                *m = s.points[j].1;
            }
            let q = tune_line(&s.points, band).map(|p| p.tune);
            TuneRow {
                center_turn,
                mags,
                q,
            }
        })
        .collect();
    if any {
        Ok(rows)
    } else {
        Err(ERR.into())
    }
}

/// `mags` (bins `0..=window/2`) with every bin outside the band,
/// `[ceil(q0 · window), floor(q1 · window)]`, set to 0: what a waterfall's
/// colours scale to (below the band is orbit drift).
pub fn in_band(mags: &[f64], window: usize, band: &Band) -> Vec<f64> {
    let lo = (band.q[0] * window as f64).ceil() as usize;
    let hi = (band.q[1] * window as f64).floor() as usize;
    mags.iter()
        .enumerate()
        .map(|(i, m)| if i < lo || i > hi { 0.0 } else { *m })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spectrum points `(q, amplitude)` at `q = k / n` over 0..=0.5.
    fn points(n: usize, amp: impl Fn(usize) -> f64) -> Vec<(f64, f64)> {
        (0..=n / 2).map(|k| (k as f64 / n as f64, amp(k))).collect()
    }

    fn band(q: [f64; 2]) -> Band {
        Band {
            q,
            clear: 5.0,
            detrend: true,
        }
    }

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
    fn band_limits_the_line() {
        let n = 1024;
        let (low, mid) = ((0.03 * n as f64) as usize, (0.30 * n as f64) as usize);
        let s = points(n, |k| {
            if k == low {
                100.0
            } else if k == mid {
                20.0
            } else {
                1.0
            }
        });
        let p = tune_line(&s, &band([0.05, 0.5])).expect("the clear line at 0.30");
        assert!((p.tune - 0.30).abs() < 2.0 / n as f64, "{}", p.tune);
        assert_eq!(tune_line(&s, &band([0.35, 0.5])), None);
    }

    #[test]
    fn window_count_matches_rows() {
        let rows = waterfall(&chirp(30_000), 1024, 512, &band([0.05, 0.5])).unwrap();
        assert_eq!(rows.len(), window_count(30_000, 1024, 512));
        assert_eq!(rows.len(), 57);
        assert_eq!(window_count(500, 1024, 512), 0);
        assert_eq!(window_count(1024, 1024, 512), 1);
    }

    #[test]
    fn short_array_says_so() {
        let e = waterfall(&chirp(500), 1024, 512, &band([0.05, 0.5])).unwrap_err();
        assert!(e.starts_with("array shorter than the window"), "{e}");
        assert_eq!(e, "array shorter than the window (500 < 1024)");
    }

    #[test]
    fn in_band_zeroes_outside() {
        let w = 1024;
        let m = in_band(&vec![1.0; w / 2 + 1], w, &band([0.05, 0.30]));
        let (lo, hi) = (
            (0.05 * w as f64).ceil() as usize,
            (0.30 * w as f64) as usize,
        );
        assert_eq!((lo, hi), (52, 307));
        for (i, v) in m.iter().enumerate() {
            let want = if (lo..=hi).contains(&i) { 1.0 } else { 0.0 };
            assert_eq!(*v, want, "bin {i}");
        }
        // The Booster band keeps every bin from its lower edge to Q 0.5.
        let m = in_band(&vec![1.0; w / 2 + 1], w, &band([0.05, 0.5]));
        assert_eq!(m.iter().filter(|v| **v == 0.0).count(), lo);
    }

    #[test]
    fn spectrum_detrends_only_when_the_band_says_so() {
        let x: Vec<f64> = (0..512)
            .map(|k| 5.0 * k as f64 / 512.0 + (std::f64::consts::TAU * 0.3 * k as f64).cos())
            .collect();
        let on = spectrum(&x, 0..512, Gaps::LongestRun, &band([0.05, 0.5])).unwrap();
        let off = Band {
            detrend: false,
            ..band([0.05, 0.5])
        };
        let off = spectrum(&x, 0..512, Gaps::LongestRun, &off).unwrap();
        assert!(on.points[1].1 < off.points[1].1 / 10.0);
        let mut g = vec![f64::NAN; 300];
        g[100..250].copy_from_slice(&x[..150]);
        let s = spectrum(&g, 50..300, Gaps::LongestRun, &band([0.05, 0.5])).unwrap();
        assert_eq!((s.first_turn, s.used), (100, 150));
    }
}
