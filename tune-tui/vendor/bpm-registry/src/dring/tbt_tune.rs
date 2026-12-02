//! The Delivery Ring's tune numbers: the band its tune line is looked for in,
//! the waterfall's windows, and how a tune reads.
//!
//! One BPM sampled once a turn sees the fractional tune folded into 0..0.5: a
//! line at q cannot be told from 1 − q, so every readout names both
//! ([`q_text`]). The band and clear factor are the Booster's values, kept as
//! their own constants so either page can change alone. The Mu2e
//! resonant-extraction design puts the horizontal tune near the 29/3
//! resonance (ν ≈ 9.65–9.67), which folds to ≈ 0.33–0.35, inside the band;
//! below 0.05 is slow orbit motion and the synchrotron line. The band is to be
//! confirmed on a read-only kicked or extraction acquisition.

use crate::analysis::Peak;
use crate::tune_scan::{self, Band, TuneRow};

/// Where the Delivery Ring tune line is looked for: Q 0.05–0.50, a line at
/// 5× the band median, each window detrended.
pub const BAND: Band = Band {
    q: [0.05, 0.50],
    clear: 5.0,
    detrend: true,
};
/// The waterfall's window lengths, in turns.
pub const WINDOWS: [usize; 5] = [256, 512, 1024, 2048, 4096];
/// The window it opens on: a 30000-turn array gives 57 rows (Q resolution
/// 1/1024).
pub const WINDOW: usize = 1024;

/// Tune against turn of a position array: windows of `window` turns, step
/// half a window, in [`BAND`].
pub fn waterfall(position: &[f64], window: usize) -> Result<Vec<TuneRow>, String> {
    tune_scan::waterfall(position, window, window / 2, &BAND)
}

/// The clear tune line of a spectrum's points in [`BAND`].
pub fn line(points: &[(f64, f64)]) -> Option<Peak> {
    tune_scan::tune_line(points, &BAND)
}

/// A tune with its alias: `Q 0.3342 (or 0.6658)`.
pub fn q_text(q: f64) -> String {
    format!("Q {q:.4} (or {:.4})", 1.0 - q)
}

/// The next window along [`WINDOWS`] (`dir` > 0 longer, < 0 shorter),
/// clamped at both ends. A length not in the list steps to its neighbour.
pub fn step_window(w: usize, dir: i32) -> usize {
    let last = WINDOWS.len() - 1;
    let at = WINDOWS.iter().position(|&x| x >= w).unwrap_or(last);
    let i = match dir.signum() {
        1 if WINDOWS[at] == w => (at + 1).min(last),
        1 => at,
        -1 if WINDOWS[at] >= w => at.saturating_sub(1),
        -1 => at,
        _ => at,
    };
    WINDOWS[i]
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn dr_waterfall_tracks_an_extraction_like_tune() {
        let n = 30_000;
        let mut phi = 0.0;
        let x: Vec<f64> = (0..n)
            .zip(noise(n, 11))
            .map(|(k, e)| {
                phi += 0.350 - 0.016 * k as f64 / (n - 1) as f64;
                0.5 * (std::f64::consts::TAU * phi).cos() + 0.02 * e
            })
            .collect();
        let rows = waterfall(&x, WINDOW).unwrap();
        assert_eq!(rows.len(), 57);
        let q: Vec<f64> = rows.iter().filter_map(|r| r.q).collect();
        let (a, b) = (q[0], *q.last().unwrap());
        assert!((a - 0.350).abs() < 0.005, "{a}");
        assert!((b - 0.334).abs() < 0.005, "{b}");
        assert!(q.iter().all(|q| *q >= BAND.q[0] && *q <= BAND.q[1]));
        let p = line(
            &crate::tune_scan::spectrum(&x, 0..WINDOW, crate::spectrum::Gaps::LongestRun, &BAND)
                .unwrap()
                .points,
        )
        .expect("a clear line in the first window");
        assert!((p.tune - 0.350).abs() < 0.005, "{}", p.tune);
    }

    #[test]
    fn dr_all_no_beam_is_quiet_err() {
        assert_eq!(
            waterfall(&vec![f64::NAN; 30_000], WINDOW),
            Err("not enough beam turns".to_string())
        );
    }

    #[test]
    fn q_text_shows_the_alias() {
        assert_eq!(q_text(0.3125), "Q 0.3125 (or 0.6875)");
    }

    #[test]
    fn step_window_clamps() {
        assert_eq!(step_window(256, -1), 256);
        assert_eq!(step_window(4096, 1), 4096);
        assert_eq!(step_window(1024, 1), 2048);
        assert_eq!(step_window(1024, -1), 512);
        assert!(WINDOWS.contains(&WINDOW));
    }

    #[test]
    fn dr_numbers_are_the_spec_s() {
        assert_eq!(
            BAND,
            crate::tune_scan::Band {
                q: [0.05, 0.50],
                clear: 5.0,
                detrend: true
            }
        );
        assert_eq!(WINDOWS, [256, 512, 1024, 2048, 4096]);
        assert_eq!(WINDOW, 1024);
    }
}
