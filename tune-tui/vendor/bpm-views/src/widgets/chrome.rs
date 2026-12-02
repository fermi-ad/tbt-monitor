//! Small shared chrome helpers.

use ratatui::layout::Rect;

/// A `width`×`height` rect centered in `area` (clamped to fit). Mirrors the
/// sibling `clock-scope-tui` overlay helper.
pub fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centers_and_clamps() {
        let area = Rect::new(0, 0, 80, 24);
        let r = centered_rect(40, 10, area);
        assert_eq!(r.width, 40);
        assert_eq!(r.height, 10);
        assert_eq!(r.x, 20);
        assert_eq!(r.y, 7);
        // clamps to area
        let big = centered_rect(200, 200, area);
        assert_eq!(big.width, 80);
        assert_eq!(big.height, 24);
    }
}
