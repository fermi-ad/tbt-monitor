// SPDX-License-Identifier: GPL-3.0-or-later
//! The 3D view's camera and its projection, ported from plot-tui's
//! `plot-views` (`Camera`, `Proj`), so GPL-3.0-or-later like plot-tui.

/// Camera presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View3 {
    /// Straight down.
    Top,
    /// The default three-quarter view.
    Tilt,
    /// Not a camera angle: the unrolled strip view. Leaves the camera as is.
    Flat,
}

/// Turn (azimuth), tilt (elevation), zoom, and a drag in progress.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub az: f32,
    pub el: f32,
    pub zoom: f32,
    /// A drag in progress: where the pointer was.
    pub drag: Option<(u16, u16)>,
}

impl Default for Camera {
    fn default() -> Self {
        Camera {
            az: -0.65,
            el: 0.61,
            zoom: 1.0,
            drag: None,
        }
    }
}

impl Camera {
    /// Turn by a pointer move of (`dx`, `dy`) cells.
    pub fn turn(&mut self, dx: i32, dy: i32) {
        self.az += dx as f32 * 0.07;
        self.el = (self.el + dy as f32 * 0.09).clamp(-1.45, 1.45);
    }

    /// Zoom by wheel steps: 1.15 per step, 0.4 to 4.0.
    pub fn zoom_by(&mut self, steps: i32) {
        self.zoom = (self.zoom * 1.15f32.powi(steps)).clamp(0.4, 4.0);
    }

    pub fn preset(&mut self, v: View3) {
        match v {
            View3::Top => {
                self.az = 0.0;
                self.el = std::f32::consts::FRAC_PI_2 - 0.01;
            }
            View3::Tilt => {
                self.az = -0.65;
                self.el = 0.61;
            }
            View3::Flat => {}
        }
    }

    /// Back to the Tilt view at zoom 1.
    pub fn reset(&mut self) {
        *self = Camera::default();
    }
}

/// Perspective projection of a [`Camera`] onto a `w` by `h` picture.
pub struct Proj {
    ca: f32,
    sa: f32,
    ce: f32,
    se: f32,
    k: f32,
    cx: f32,
    cy: f32,
}

const EYE: f32 = 5.0;

impl Proj {
    pub fn new(cam: &Camera, w: f32, h: f32) -> Proj {
        Proj {
            ca: cam.az.cos(),
            sa: cam.az.sin(),
            ce: cam.el.cos(),
            se: cam.el.sin(),
            k: cam.zoom * w.min(h * 1.6) * 0.30,
            cx: w / 2.0,
            cy: h / 2.0,
        }
    }

    /// Screen position and depth (larger is nearer).
    pub fn p(&self, x: f32, y: f32, z: f32) -> (f32, f32, f32) {
        let x1 = x * self.ca - z * self.sa;
        let z1 = x * self.sa + z * self.ca;
        let y2 = y * self.ce - z1 * self.se;
        let z2 = y * self.se + z1 * self.ce;
        let s = self.k * EYE / (EYE - z2).max(0.5);
        (self.cx + x1 * s, self.cy - y2 * s, z2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_clamps() {
        let mut c = Camera::default();
        c.zoom_by(100);
        assert_eq!(c.zoom, 4.0);
        c.zoom_by(-100);
        assert_eq!(c.zoom, 0.4);
    }

    #[test]
    fn presets_and_reset() {
        let mut c = Camera::default();
        c.preset(View3::Top);
        assert!((c.el - (std::f32::consts::FRAC_PI_2 - 0.01)).abs() < 1e-6 && c.az == 0.0);
        c.zoom_by(3);
        c.reset();
        assert_eq!(c, Camera::default());
    }
}
