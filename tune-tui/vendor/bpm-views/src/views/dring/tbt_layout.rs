//! Where the TBT view's parts go in the plot column: the pane row on top
//! (`ops/panes.rs`), then the panes that are on, stacked in the row's order
//! (position, intensity, the FFT, the tune waterfall), the legend under them.
//!
//! With the waterfall on it takes half the column and the FFT a quarter, but
//! position and intensity keep 5 and 4 rows: the FFT gives way first, then
//! the waterfall. An FFT left fewer than [`FFT_MIN`] rows cannot be drawn,
//! so it gets none (its rows go to the waterfall, else the turn panes) and
//! says so on one line taken from the legend: its absence is never silent.
//! A waterfall left no rows takes one from the legend too, for its title
//! row and the controls the pane row has no room for.

use super::state::DringState;
use ratatui::layout::Rect;

/// The line an FFT with no room shows.
pub const FFT_NO_ROOM: &str = "FFT: no room \u{b7} turn Position or Intensity off for room";

/// The fewest rows an FFT is drawn in.
pub const FFT_MIN: u16 = 4;

/// Which panes are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct On {
    pub pos: bool,
    pub int: bool,
    pub fft: bool,
    pub fall: bool,
}

pub struct TbtLayout {
    /// The pane row.
    pub row: Rect,
    /// The event arm's row(s), under the pane row (`ops/arm_row.rs`).
    pub arm: Rect,
    pub pos: Rect,
    pub int: Rect,
    pub fft: Rect,
    pub fall: Rect,
    /// The FFT's "no room" line, when it has no rows.
    pub note: Option<Rect>,
    pub legend: Rect,
}

/// Rows for position, intensity, the FFT and the waterfall out of `h`; a
/// pane that is off gets none.
pub fn split(h: u16, on: On) -> (u16, u16, u16, u16) {
    let turns = on.pos || on.int;
    let keep = 5 * u16::from(on.pos) + 4 * u16::from(on.int);
    let (mut fft_h, mut fall_h) = match (on.fft, on.fall, turns) {
        (_, true, true) => (if on.fft { h / 4 } else { 0 }, h / 2),
        (true, true, false) => (h / 3, h - h / 3),
        (false, true, false) => (0, h),
        (true, false, true) => (h - h * 3 / 5, 0),
        (true, false, false) => (h, 0),
        (false, false, _) => (0, 0),
    };
    let mut left = h - fall_h - fft_h;
    if on.fall {
        for part in [&mut fft_h, &mut fall_h] {
            let take = keep.saturating_sub(left).min(*part);
            *part -= take;
            left += take;
        }
    }
    let pos = match (on.pos, on.int) {
        (false, _) => 0,
        (true, false) => left,
        (true, true) if on.fall && left >= keep => (left * 3 / 5).clamp(5, left - 4),
        (true, true) if on.fft && !on.fall => h * 2 / 5,
        (true, true) => left * 3 / 5,
    };
    let mut int = if on.int { left - pos } else { 0 };
    // Too few rows to draw an FFT: give them to a pane that can use them.
    let mut pos = pos;
    if on.fft && fft_h < FFT_MIN && (on.fall || on.pos || on.int) {
        if on.fall {
            fall_h += fft_h;
        } else if on.int {
            int += fft_h;
        } else {
            pos += fft_h;
        }
        fft_h = 0;
    }
    (pos, int, fft_h, fall_h)
}

impl TbtLayout {
    pub fn new(s: &DringState, right: Rect) -> Self {
        let row = Rect {
            height: right.height.min(1),
            ..right
        };
        let arm_h = super::ops::arm_row::rows(s, right.width)
            .min(right.height.saturating_sub(row.height + 4));
        let arm = Rect {
            y: right.y + row.height,
            height: arm_h,
            ..right
        };
        let body = Rect {
            y: right.y + row.height + arm_h,
            height: right.height - row.height - arm_h,
            ..right
        };
        let mut legend_h = (s.tbt.traces().len() as u16 + 2).min(body.height / 3);
        let plots_h = body.height - legend_h;
        let on = On {
            pos: s.ops.panes.pos,
            int: s.ops.panes.int,
            fft: s.fft.on,
            fall: s.ops.fall.on,
        };
        let (pos_h, int_h, fft_h, fall_h) = split(plots_h, on);
        let at = |y: u16, h: u16| Rect {
            y: body.y + y,
            height: h,
            ..body
        };
        let mut below = plots_h;
        let note = (on.fft && fft_h < FFT_MIN && legend_h >= 1).then(|| {
            legend_h -= 1;
            below += 1;
            at(below - 1, 1)
        });
        let fall = if on.fall && fall_h == 0 && legend_h >= 1 {
            legend_h -= 1;
            below += 1;
            at(below - 1, 1)
        } else {
            at(pos_h + int_h + fft_h, fall_h)
        };
        Self {
            row,
            arm,
            pos: at(0, pos_h),
            int: at(pos_h, int_h),
            fft: at(pos_h + int_h, fft_h),
            fall,
            note,
            legend: at(body.height - legend_h, legend_h),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: On = On {
        pos: true,
        int: true,
        fft: true,
        fall: true,
    };

    #[test]
    fn the_fft_gives_way_before_the_waterfall_and_both_before_the_turns() {
        assert_eq!(split(40, ALL), (6, 4, 10, 20));
        let (p, i, f, w) = split(16, ALL);
        assert!(p >= 5 && i >= 4, "{p} {i}");
        assert_eq!((f, w), (0, 7), "the FFT gives way first");
        let (p, i, f, w) = split(9, ALL);
        assert_eq!((p, i, f, w), (5, 4, 0, 0));
        let turns = On {
            fft: false,
            fall: false,
            ..ALL
        };
        assert_eq!(split(10, turns), (6, 4, 0, 0));
        let fft = On { fall: false, ..ALL };
        assert_eq!(split(40, fft), (16, 8, 16, 0));
    }

    #[test]
    fn a_pane_that_is_off_gets_no_rows_and_the_rest_share_its_room() {
        for bits in 1u8..16 {
            let on = On {
                pos: bits & 1 != 0,
                int: bits & 2 != 0,
                fft: bits & 4 != 0,
                fall: bits & 8 != 0,
            };
            for h in [9u16, 16, 24, 40] {
                let (p, i, f, w) = split(h, on);
                let at = format!("{on:?} {h}");
                assert_eq!(p + i + f + w, h, "every row used, {at}");
                for (shown, rows) in [(on.pos, p), (on.int, i), (on.fft, f), (on.fall, w)] {
                    if !shown {
                        assert_eq!(rows, 0, "{at}");
                    }
                }
                // An FFT is drawn in FFT_MIN rows or more, else gets none
                // (and says so) while another pane can take its rows.
                if on.fft && (on.pos || on.int || on.fall) {
                    assert!(f == 0 || f >= FFT_MIN, "{at}: {f}");
                }
                if h >= 24 {
                    for (shown, rows) in [(on.pos, p), (on.int, i), (on.fall, w)] {
                        assert!(!shown || rows >= 3, "{at}: {p} {i} {f} {w}");
                    }
                }
            }
        }
    }
}
