//! Waterfall heatmap: stacked FFT magnitude rows over time (half-block cells).

use crate::theme;
use bpm_registry::buffers::{heat_rgb, WaterfallBuffer};
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;
use std::collections::VecDeque;

/// Log-scale each magnitude (`ln(1+m)`) and normalize all rows by the global
/// max so colors are comparable across the window. Returns the rows (each a
/// `Vec<f64>` in 0..=1) and the common bin width (max row length).
pub fn normalize_rows(rows: &VecDeque<Vec<f64>>) -> (Vec<Vec<f64>>, usize) {
    if rows.is_empty() {
        return (vec![], 0);
    }
    let width = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut gmax = 0.0_f64;
    for r in rows {
        for &m in r {
            gmax = gmax.max((1.0 + m.max(0.0)).ln());
        }
    }
    let gmax = gmax.max(1e-12);
    let norm = rows
        .iter()
        .map(|r| {
            (0..width)
                .map(|i| (1.0 + r.get(i).copied().unwrap_or(0.0).max(0.0)).ln() / gmax)
                .collect()
        })
        .collect();
    (norm, width)
}

/// Render the waterfall into `area`. Newest row at the bottom. Two data rows
/// share each terminal cell via the upper half-block `▀` (fg = upper, bg = lower).
pub fn render(frame: &mut Frame, area: Rect, wf: &WaterfallBuffer, live: bool, title: &str) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::ACCENT))
        .title(Span::raw(format!(
            " Waterfall — {title}  [{}]  (w: spectrum  l: {}  Esc) ",
            if live { "LIVE" } else { "BUFFERED" },
            if live { "buffered" } else { "live" },
        )));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (norm, width) = normalize_rows(wf.rows());
    if norm.is_empty() || width == 0 {
        return;
    }
    let cols = inner.width as usize;
    let cell_rows = inner.height as usize; // each cell = 2 time-rows
    let total = norm.len();
    let buf = frame.buffer_mut();

    for cy in 0..cell_rows {
        // Bottom cell (cy = cell_rows-1) is newest.
        let from_bottom = cell_rows - 1 - cy;
        let upper_idx = total.checked_sub(1 + from_bottom * 2 + 1);
        let lower_idx = total.checked_sub(1 + from_bottom * 2);
        for cx in 0..cols {
            // Resample bin index across the available width.
            let bin = cx * width / cols.max(1);
            let upper = upper_idx
                .and_then(|r| norm.get(r))
                .and_then(|r| r.get(bin))
                .copied()
                .unwrap_or(0.0);
            let lower = lower_idx
                .and_then(|r| norm.get(r))
                .and_then(|r| r.get(bin))
                .copied()
                .unwrap_or(0.0);
            let (ur, ug, ub) = heat_rgb(upper);
            let (lr, lg, lb) = heat_rgb(lower);
            if let Some(c) = buf.cell_mut((inner.x + cx as u16, inner.y + cy as u16)) {
                c.set_char('▀')
                    .set_fg(Color::Rgb(ur, ug, ub))
                    .set_bg(Color::Rgb(lr, lg, lb));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn normalize_scales_to_unit_max() {
        let mut rows: VecDeque<Vec<f64>> = VecDeque::new();
        rows.push_back(vec![0.0, 1.0, 9.0]);
        let (norm, width) = normalize_rows(&rows);
        assert_eq!(width, 3);
        assert_eq!(norm.len(), 1);
        let row = &norm[0];
        assert!((row[2] - 1.0).abs() < 1e-9, "max bin → 1.0, got {}", row[2]);
        assert!(row[0] <= row[1] && row[1] <= row[2], "monotone");
    }

    #[test]
    fn normalize_empty_is_empty() {
        let (norm, width) = normalize_rows(&VecDeque::new());
        assert!(norm.is_empty());
        assert_eq!(width, 0);
    }
}
