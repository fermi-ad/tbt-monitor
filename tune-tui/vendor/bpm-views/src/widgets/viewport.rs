//! Pan/zoom viewport for charts. Holds optional x/y bound overrides; when unset
//! a plot autoscales to its data, when set the user has panned/zoomed. Converts
//! mouse pixels (within the plot's inner `Rect`) to data coordinates so drag
//! pans and wheel zooms about the cursor. Pure + unit-tested.

use ratatui::layout::Rect;

#[derive(Clone, Copy)]
struct Drag {
    col: u16,
    row: u16,
    x0: [f64; 2],
    y0: [f64; 2],
}

#[derive(Default, Clone)]
pub struct Viewport {
    x: Option<[f64; 2]>,
    y: Option<[f64; 2]>,
    area: Rect,
    drag: Option<Drag>,
}

/// Scale `[lo,hi]` about focus `f` by `factor` (<1 zooms in, >1 out).
fn scale_about(b: [f64; 2], f: f64, factor: f64) -> [f64; 2] {
    let lo = f - (f - b[0]) * factor;
    let hi = f + (b[1] - f) * factor;
    if (hi - lo).abs() < f64::EPSILON {
        [lo - 0.5, hi + 0.5]
    } else {
        [lo, hi]
    }
}

impl Viewport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the plot's inner drawing rect (for pixel→data mapping).
    pub fn set_area(&mut self, a: Rect) {
        self.area = a;
    }

    pub fn x_bounds(&self, auto: [f64; 2]) -> [f64; 2] {
        self.x.unwrap_or(auto)
    }
    pub fn y_bounds(&self, auto: [f64; 2]) -> [f64; 2] {
        self.y.unwrap_or(auto)
    }
    /// The x window set by a pan or zoom, if any.
    pub fn x_override(&self) -> Option<[f64; 2]> {
        self.x
    }
    /// The y window set by a pan or zoom, if any.
    pub fn y_override(&self) -> Option<[f64; 2]> {
        self.y
    }
    /// Sets the x window (two plots sharing one axis; `None` is automatic).
    pub fn set_x(&mut self, x: Option<[f64; 2]>) {
        self.x = x;
    }
    pub fn set_y(&mut self, y: Option<[f64; 2]>) {
        self.y = y;
    }
    pub fn active(&self) -> bool {
        self.x.is_some() || self.y.is_some()
    }
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn reset(&mut self) {
        self.x = None;
        self.y = None;
        self.drag = None;
    }

    fn data_x(&self, col: u16, b: [f64; 2]) -> f64 {
        if self.area.width <= 1 {
            return (b[0] + b[1]) / 2.0;
        }
        let frac = (col.saturating_sub(self.area.x)) as f64 / (self.area.width - 1) as f64;
        b[0] + frac.clamp(0.0, 1.0) * (b[1] - b[0])
    }
    fn data_y(&self, row: u16, b: [f64; 2]) -> f64 {
        if self.area.height <= 1 {
            return (b[0] + b[1]) / 2.0;
        }
        // Screen rows increase downward; chart y increases upward.
        let frac = (row.saturating_sub(self.area.y)) as f64 / (self.area.height - 1) as f64;
        b[1] - frac.clamp(0.0, 1.0) * (b[1] - b[0])
    }

    /// True if `(col,row)` is inside the plot area.
    pub fn contains(&self, col: u16, row: u16) -> bool {
        self.area.width > 0
            && col >= self.area.x
            && col < self.area.x + self.area.width
            && row >= self.area.y
            && row < self.area.y + self.area.height
    }

    /// Wheel zoom about the cursor. `factor` <1 zooms in, >1 out.
    #[allow(clippy::too_many_arguments)]
    pub fn zoom(
        &mut self,
        factor: f64,
        col: u16,
        row: u16,
        auto_x: [f64; 2],
        auto_y: [f64; 2],
        zoom_x: bool,
        zoom_y: bool,
    ) {
        if zoom_x {
            let x = self.x_bounds(auto_x);
            self.x = Some(scale_about(x, self.data_x(col, x), factor));
        }
        if zoom_y {
            let y = self.y_bounds(auto_y);
            self.y = Some(scale_about(y, self.data_y(row, y), factor));
        }
    }

    pub fn drag_start(&mut self, col: u16, row: u16, auto_x: [f64; 2], auto_y: [f64; 2]) {
        self.drag = Some(Drag {
            col,
            row,
            x0: self.x_bounds(auto_x),
            y0: self.y_bounds(auto_y),
        });
    }

    /// Pan so the data under the cursor follows the drag.
    pub fn drag_to(&mut self, col: u16, row: u16, pan_x: bool, pan_y: bool) {
        let d = match self.drag {
            Some(d) => d,
            None => return,
        };
        if pan_x && self.area.width > 1 {
            let dpp = (d.x0[1] - d.x0[0]) / self.area.width as f64;
            let ddx = (col as f64 - d.col as f64) * dpp;
            self.x = Some([d.x0[0] - ddx, d.x0[1] - ddx]);
        }
        if pan_y && self.area.height > 1 {
            let dpp = (d.y0[1] - d.y0[0]) / self.area.height as f64;
            let ddy = (row as f64 - d.row as f64) * dpp;
            // drag down (row+) → view content down → bounds increase
            self.y = Some([d.y0[0] + ddy, d.y0[1] + ddy]);
        }
    }

    pub fn drag_end(&mut self) {
        self.drag = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp() -> Viewport {
        let mut v = Viewport::new();
        v.set_area(Rect::new(0, 0, 100, 10));
        v
    }

    #[test]
    fn autoscale_until_touched() {
        let v = vp();
        assert!(!v.active());
        assert_eq!(v.x_bounds([0.0, 10.0]), [0.0, 10.0]);
    }

    #[test]
    fn zoom_in_about_cursor_narrows_bounds() {
        let mut v = vp();
        // cursor at left edge, zoom in (factor 0.5) about x=0 over [0,100]
        v.zoom(0.5, 0, 0, [0.0, 100.0], [-1.0, 1.0], true, false);
        let x = v.x_bounds([0.0, 100.0]);
        assert!((x[0] - 0.0).abs() < 1e-9);
        assert!((x[1] - 50.0).abs() < 1e-9, "got {x:?}");
        assert!(v.active());
    }

    #[test]
    fn drag_pans_x() {
        let mut v = vp();
        v.drag_start(50, 5, [0.0, 100.0], [-1.0, 1.0]);
        // drag right by 10 px over 100-wide area, span 100 → 10 data units left
        v.drag_to(60, 5, true, false);
        let x = v.x_bounds([0.0, 100.0]);
        assert!((x[0] + 10.0).abs() < 1e-6, "got {x:?}");
        assert!((x[1] - 90.0).abs() < 1e-6, "got {x:?}");
    }

    #[test]
    fn reset_restores_autoscale() {
        let mut v = vp();
        v.zoom(0.5, 10, 5, [0.0, 100.0], [-1.0, 1.0], true, true);
        assert!(v.active());
        v.reset();
        assert!(!v.active());
    }
}
