//! The tune waterfall's picture, shared by the Booster and Delivery Ring
//! pages: one row per window (first window at the top), fractional tune
//! across, each window's spectrum in colour and its tune line as a cyan mark
//! where it has a clear one.
//!
//! Colours come from [`norm_rows`] (the band's bins only, log, one maximum
//! over the rows), computed once per acquisition; [`paint`] runs per frame.

use crate::widgets::waterfall::normalize_rows;
use bpm_registry::tune_scan::{in_band, Band, TuneRow};
use std::collections::VecDeque;
use tui_gfx::colormap::Map;
use tui_gfx::Canvas;

/// A window's clear tune line.
pub const Q_LINE: [u8; 3] = [0, 230, 230];
/// A window with too few beam turns.
pub const NO_BEAM: [u8; 3] = [44, 46, 52];

/// Each row's magnitudes in `band` only, then log-scaled to one maximum over
/// the rows (`widgets::waterfall::normalize_rows`).
pub fn norm_rows(rows: &[TuneRow], band: &Band, window: usize) -> Vec<Vec<f64>> {
    let banded: VecDeque<Vec<f64>> = rows
        .iter()
        .map(|r| in_band(&r.mags, window, band))
        .collect();
    normalize_rows(&banded).0
}

/// Rows top to bottom (first window at the top), the columns mapping
/// fractional tune `q[0]..q[1]` (bins `0..=window/2` are tune 0..0.5).
pub fn paint(norm: &[Vec<f64>], rows: &[TuneRow], q: [f64; 2], w: u32, h: u32) -> Option<Canvas> {
    let mut c = Canvas::new(w, h)?;
    let (pw, ph) = (c.pm.width(), c.pm.height());
    let (n, bins) = (norm.len().min(rows.len()), norm.first().map_or(0, Vec::len));
    if n == 0 || bins == 0 {
        return Some(c);
    }
    let thick = (pw / 300).max(1) as i64;
    let last = f64::from(pw.max(2) - 1);
    // Bin of column px: floor((2·q0·last + 2·(q1 − q0)·px) · (bins − 1) / last),
    // which for 0..0.5 is the integer px · (bins − 1) / last exactly.
    let (base, span) = (2.0 * q[0] * last, 2.0 * (q[1] - q[0]));
    let data = c.pm.data_mut();
    for py in 0..ph {
        let r = (py as usize * n / ph as usize).min(n - 1);
        let q_px = rows[r]
            .q
            .map(|t| ((t - q[0]) / (q[1] - q[0]) * f64::from(pw - 1)).round() as i64);
        let no_beam = rows[r].mags.iter().all(|m| m.is_nan());
        for px in 0..pw {
            let rgb = if no_beam {
                NO_BEAM
            } else if q_px.is_some_and(|t| (i64::from(px) - t).abs() < thick) {
                Q_LINE
            } else {
                let f = ((base + span * f64::from(px)) * (bins - 1) as f64 / last).floor();
                let b = (f.max(0.0) as usize).min(bins - 1);
                Map::Inferno.rgb(norm[r][b])
            };
            let i = ((py * pw + px) * 4) as usize;
            data[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bpm_registry::tune_scan::TuneRow;

    fn row(q: Option<f64>, mag: f64) -> TuneRow {
        TuneRow {
            center_turn: 512,
            mags: vec![mag; 513],
            q,
        }
    }

    fn pixel(c: &Canvas, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * c.pm.width() + x) * 4) as usize;
        let d = c.pm.data();
        [d[i], d[i + 1], d[i + 2]]
    }

    #[test]
    fn paint_marks_the_line_column() {
        let rows = [row(Some(0.25), 1.0)];
        let norm = vec![vec![0.5; 513]];
        let c = paint(&norm, &rows, [0.0, 0.5], 101, 4).unwrap();
        assert_eq!(pixel(&c, 50, 0), Q_LINE);
        assert_ne!(pixel(&c, 40, 0), Q_LINE);
        let c = paint(&norm, &rows, [0.2, 0.3], 101, 4).unwrap();
        assert_eq!(pixel(&c, 50, 2), Q_LINE);
        assert_ne!(pixel(&c, 0, 2), Q_LINE);
        assert_ne!(pixel(&c, 100, 2), Q_LINE);
    }

    #[test]
    fn no_beam_rows_are_grey() {
        let rows = [row(Some(0.25), f64::NAN)];
        let norm = vec![vec![0.0; 513]];
        let c = paint(&norm, &rows, [0.0, 0.5], 101, 4).unwrap();
        for x in 0..101 {
            assert_eq!(pixel(&c, x, 1), NO_BEAM, "px {x}");
        }
    }

    #[test]
    fn a_row_without_a_line_has_no_mark() {
        let rows = [row(None, 1.0)];
        let norm = vec![vec![0.5; 513]];
        let c = paint(&norm, &rows, [0.0, 0.5], 101, 4).unwrap();
        for x in 0..101 {
            assert_ne!(pixel(&c, x, 0), Q_LINE, "px {x}");
            assert_ne!(pixel(&c, x, 0), NO_BEAM, "px {x}");
        }
    }

    #[test]
    fn norm_rows_scale_the_band_only() {
        use bpm_registry::tune_scan::Band;
        let band = Band {
            q: [0.05, 0.5],
            clear: 5.0,
            detrend: true,
        };
        let mut r = row(None, 1.0);
        r.mags[3] = 1000.0; // below the band: orbit drift, not scaled to
        let n = norm_rows(&[r], &band, 1024);
        assert_eq!(n[0][3], 0.0);
        assert!((n[0][100] - 1.0).abs() < 1e-12);
    }

    /// The column's tune range picks the bins: a narrow range shows the
    /// bins under it, not the whole spectrum squeezed.
    #[test]
    fn columns_map_the_tune_range() {
        let rows = [row(None, 1.0)];
        let mut norm = vec![vec![0.0; 513]];
        norm[0][256] = 1.0; // Q 0.25
        let c = paint(&norm, &rows, [0.2, 0.3], 101, 2).unwrap();
        let hot = pixel(&c, 50, 0);
        assert_ne!(hot, pixel(&c, 10, 0));
        assert_eq!(pixel(&c, 10, 0), pixel(&c, 90, 0));
    }

    /// Over 0..0.5 a column shows the bin the Booster painter always picked,
    /// `px · (bins − 1) / (pw − 1)` in integers.
    #[test]
    fn booster_range_keeps_the_old_columns() {
        for bins in [129usize, 257, 513, 1025, 2049] {
            let norm = vec![(0..bins).map(|b| b as f64 / (bins - 1) as f64).collect()];
            let rows = [TuneRow {
                center_turn: 0,
                mags: vec![1.0; bins],
                q: None,
            }];
            for pw in [1u32, 2, 3, 7, 100, 101, 333, 640, 1279] {
                let c = paint(&norm, &rows, [0.0, 0.5], pw, 1).unwrap();
                for px in 0..pw {
                    let b = (px as usize * (bins - 1) / (pw.max(2) - 1) as usize).min(bins - 1);
                    let want = tui_gfx::colormap::Map::Inferno.rgb(norm[0][b]);
                    assert_eq!(pixel(&c, px, 0), want, "bins {bins} pw {pw} px {px}");
                }
            }
        }
    }
}
