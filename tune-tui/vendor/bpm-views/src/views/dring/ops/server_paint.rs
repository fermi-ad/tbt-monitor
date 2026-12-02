//! The Server panel's picture. Rows are placed by centre turn over the span
//! both planes cover, so H and V line up and an uneven step or a missing
//! window shows as such; columns are the spectrum's own tune grid.
//!
//! Colours: the spectrum (Inferno, zero power its darkest), [`NONE_BIN`]
//! where the server sent no value, [`OFF_GRID`] for columns outside its grid
//! and turns with no window, `NO_BEAM` for a window it did not call good (or
//! one with no spectrum, which still marks its tune), `Q_LINE` its tune.

use super::server_tune::{ServerPanel, ServerRow};
use crate::widgets::tune_fall::{NO_BEAM, Q_LINE};
use tui_gfx::colormap::Map;
use tui_gfx::Canvas;

/// A grid point the server sent no value for.
pub const NONE_BIN: [u8; 3] = [96, 96, 96];
/// Off the server's tune grid, or a turn no window covers.
pub const OFF_GRID: [u8; 3] = [20, 22, 28];

/// The window drawn at turn `t`: the nearest centre within half the
/// panel's usual step; `None` is a gap.
fn row_at(p: &ServerPanel, t: f64, half: f64) -> Option<&ServerRow> {
    let rows = &p.rows;
    let i = rows.partition_point(|r| (r.center_turn as f64) < t);
    let near = [i.checked_sub(1), Some(i)]
        .into_iter()
        .flatten()
        .filter_map(|j| rows.get(j))
        .min_by(|a, b| {
            let da = (a.center_turn as f64 - t).abs();
            let db = (b.center_turn as f64 - t).abs();
            da.total_cmp(&db)
        })?;
    ((near.center_turn as f64 - t).abs() <= half).then_some(near)
}

/// Half the median step between centres (all of `span` with one window).
fn half_step(p: &ServerPanel, span: [usize; 2]) -> f64 {
    let mut d: Vec<usize> = p
        .rows
        .windows(2)
        .map(|w| w[1].center_turn - w[0].center_turn)
        .collect();
    if d.is_empty() {
        return (span[1] - span[0]).max(1) as f64;
    }
    d.sort_unstable();
    d[d.len() / 2] as f64 / 2.0
}

/// The grid point nearest `v` (the grid is increasing, not empty).
fn nearest(g: &[f64], v: f64) -> usize {
    let i = g.partition_point(|x| *x < v);
    if i == 0 {
        0
    } else if i >= g.len() {
        g.len() - 1
    } else if (g[i] - v).abs() < (v - g[i - 1]).abs() {
        i
    } else {
        i - 1
    }
}

/// The turn at pixel row `py` of `ph` over `span`.
pub fn turn_at(span: [usize; 2], py: u32, ph: u32) -> f64 {
    let f = if ph > 1 {
        f64::from(py) / f64::from(ph - 1)
    } else {
        0.0
    };
    span[0] as f64 + (span[1] - span[0]) as f64 * f
}

/// Dims a picture to a third: the last good RESULT, shown while the
/// current one is invalid or lost.
pub fn dim(c: &mut Canvas) {
    for px in c.pm.data_mut().chunks_exact_mut(4) {
        for v in &mut px[..3] {
            *v /= 3;
        }
    }
}

/// `p` over turns `span`, tune `q` across, at `w` × `h` pixels.
pub fn paint(p: &ServerPanel, span: [usize; 2], q: [f64; 2], w: u32, h: u32) -> Option<Canvas> {
    let mut c = Canvas::new(w, h)?;
    let (pw, ph) = (c.pm.width(), c.pm.height());
    let half = half_step(p, span);
    let g = &p.grid;
    let tol = match g.len() {
        0 => 0.0,
        1 => 0.005,
        n => 0.75 * (g[n - 1] - g[0]) / (n - 1) as f64,
    };
    let thick = (pw / 300).max(1) as i64;
    let at = |px: u32| q[0] + (q[1] - q[0]) * f64::from(px) / f64::from(pw.max(2) - 1);
    let data = c.pm.data_mut();
    for py in 0..ph {
        let row = row_at(p, turn_at(span, py, ph), half);
        let q_px = row
            .and_then(|r| r.q)
            .map(|t| ((t - q[0]) / (q[1] - q[0]) * f64::from(pw - 1)).round() as i64);
        for px in 0..pw {
            let rgb = match row {
                None => OFF_GRID,
                Some(r) if !r.ok => NO_BEAM,
                Some(_) if q_px.is_some_and(|t| (i64::from(px) - t).abs() < thick) => Q_LINE,
                Some(r) if r.norm.is_empty() || g.is_empty() => NO_BEAM,
                Some(r) => {
                    let v = at(px);
                    let j = nearest(g, v);
                    if (g[j] - v).abs() > tol {
                        OFF_GRID
                    } else {
                        match r.norm.get(j).copied() {
                            Some(x) if x.is_finite() => Map::Inferno.rgb(x),
                            _ => NONE_BIN,
                        }
                    }
                }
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

    fn row(center: usize, ok: bool, q: Option<f64>, norm: Vec<f64>) -> ServerRow {
        ServerRow {
            center_turn: center,
            ok,
            q,
            norm,
        }
    }

    fn px(c: &Canvas, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * c.pm.width() + x) * 4) as usize;
        let d = c.pm.data();
        [d[i], d[i + 1], d[i + 2]]
    }

    fn panel(rows: Vec<ServerRow>) -> ServerPanel {
        ServerPanel {
            grid: vec![0.60, 0.65, 0.70],
            rows,
            band: None,
        }
    }

    #[test]
    fn none_bins_zero_power_and_off_grid_differ() {
        let p = panel(vec![row(100, true, Some(0.70), vec![0.0, f64::NAN, 0.5])]);
        // 0.55..0.75 over 41 px: px 4 = 0.57 (off), 10 = 0.60, 20 = 0.65.
        let c = paint(&p, [100, 100], [0.55, 0.75], 41, 2).unwrap();
        let (zero, none, off) = (px(&c, 10, 0), px(&c, 20, 0), px(&c, 1, 0));
        assert_eq!(zero, Map::Inferno.rgb(0.0));
        assert_eq!(none, NONE_BIN);
        assert_eq!(off, OFF_GRID);
        assert!(zero != none && none != off && zero != off);
        assert_eq!(px(&c, 30, 0), Q_LINE, "the window's real tune, 0.70");
    }

    #[test]
    fn a_good_window_without_a_spectrum_is_grey_with_its_mark() {
        let p = panel(vec![row(100, true, Some(0.65), vec![])]);
        let c = paint(&p, [100, 100], [0.55, 0.75], 41, 2).unwrap();
        assert_eq!(px(&c, 20, 0), Q_LINE);
        assert_eq!(px(&c, 5, 0), NO_BEAM);
    }

    #[test]
    fn rows_sit_at_their_turns_and_a_missing_window_is_a_gap() {
        let n = vec![0.5; 3];
        let p = panel(vec![
            row(0, true, None, n.clone()),
            row(100, true, None, n.clone()),
            // 200 missing
            row(300, true, None, n.clone()),
            row(400, true, None, n),
        ]);
        let c = paint(&p, [0, 400], [0.55, 0.75], 41, 41).unwrap();
        assert_ne!(px(&c, 20, 0), OFF_GRID);
        assert_eq!(px(&c, 20, 20), OFF_GRID, "turn 200 has no window");
        assert_ne!(px(&c, 20, 40), OFF_GRID);
    }
}
