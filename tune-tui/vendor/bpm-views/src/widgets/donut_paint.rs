//! The donut's picture: a dim ring at radial 0, the shown orbits as loops
//! (oldest first, fading to 25 %; each BPM coloured by its deviation from the
//! reference over the shown orbits, on Inferno, 0 → tolerance), and the
//! reference loop on top in the foreground colour. Flat unrolls the ring:
//! H in the upper strip, V the lower, the reference dashed.
//!
//! Orbit loops are rasterised straight into the pixmap (one pass per point,
//! no anti-aliasing): 60 000 points a frame has to stay cheap on the console.
//! The reference and the ring go through the canvas's anti-aliased strokes.

use super::donut::{DonutInput, DonutState};
use super::donut_loops::{flat_runs, pick, runs, shade, Raster, MAX_POINTS};
use crate::theme;
use bpm_registry::orbit3d::{valid, Orbit3, PlaneStats};
use tui_gfx::camera::{Camera, Proj, View3};
use tui_gfx::colormap::Map;
use tui_gfx::donut::{azimuth, flat_point, ring_point, Strip};
use tui_gfx::paint::{rgb_of, Rgba};
use tui_gfx::Canvas;

/// The part of the pages' map (Inferno) used: its first 30 % is too dark to
/// see on the page's near-black (luminance 45 at 0.3 against the page's 16),
/// so 0 deviation starts there; the tolerance is the map's bright end.
const LIFT: f64 = 0.30;
const SPAN: f64 = 0.70;

/// A BPM's colour: its max deviation over the tolerance on the colormap.
pub(crate) fn bpm_colour(max: f64, tol: f64) -> [u8; 3] {
    if !max.is_finite() || tol.is_nan() || tol <= 0.0 {
        let (r, g, b) = rgb_of(theme::DIM);
        return [r, g, b];
    }
    Map::Inferno.rgb(LIFT + SPAN * (max / tol).clamp(0.0, 1.0))
}

struct Plane<'a> {
    vertical: bool,
    /// BPM indices in ring order.
    order: Vec<usize>,
    az: Vec<f32>,
    colour: Vec<[u8; 3]>,
    reference: &'a [f64],
}

impl Plane<'_> {
    fn values<'o>(&self, o: &'o Orbit3) -> &'o [f64] {
        if self.vertical {
            &o.v
        } else {
            &o.h
        }
    }
}

/// What one frame draws.
pub(crate) struct Scene<'a> {
    planes: Vec<Plane<'a>>,
    /// The orbits drawn and their brightness, oldest first.
    orbits: Vec<(&'a Orbit3, f32)>,
    cam: Camera,
    flat: bool,
    k: f32,
}

impl<'a> Scene<'a> {
    pub(crate) fn new(
        st: &DonutState,
        input: &'a DonutInput,
        shown: &[&'a Orbit3],
        stats: [Option<&PlaneStats>; 2],
    ) -> Scene<'a> {
        let mut planes = vec![];
        for vertical in [false, true] {
            let on = if vertical {
                st.planes.v()
            } else {
                st.planes.h()
            };
            if !on {
                continue;
            }
            let (reference, ring, base) = if vertical {
                (&input.reference_v[..], input.v_ring_index, theme::ORBIT_V)
            } else {
                (&input.reference[..], input.h_ring_index, theme::ORBIT_H)
            };
            let len = |o: &&Orbit3| if vertical { o.v.len() } else { o.h.len() };
            let nb = shown
                .iter()
                .map(len)
                .max()
                .unwrap_or(0)
                .max(reference.len());
            let at = |i: usize| ring.get(i).copied().unwrap_or(i);
            let n_ring = (0..nb)
                .map(|i| at(i) + 1)
                .max()
                .unwrap_or(1)
                .max(input.n_ring);
            let mut order: Vec<usize> = (0..nb).collect();
            order.sort_by_key(|&i| at(i));
            let az = (0..nb).map(|i| azimuth(at(i), n_ring)).collect();
            let colour = match stats[usize::from(vertical)] {
                Some(s) => (0..nb)
                    .map(|i| bpm_colour(s.per_bpm_max.get(i).copied().unwrap_or(f64::NAN), st.tol))
                    .collect(),
                None => vec![rgb_of(base).into(); nb],
            };
            planes.push(Plane {
                vertical,
                order,
                az,
                colour,
                reference,
            });
        }
        let per_orbit = planes.iter().map(|p| p.order.len()).sum();
        let m = shown.len();
        let orbits = pick(m, per_orbit, MAX_POINTS)
            .into_iter()
            .map(|i| {
                let age = if m > 1 {
                    i as f32 / (m - 1) as f32
                } else {
                    1.0
                };
                (shown[i], 0.25 + 0.75 * age)
            })
            .collect();
        Scene {
            planes,
            orbits,
            cam: st.cam,
            flat: st.view == View3::Flat,
            k: st.k,
        }
    }
}

pub(crate) fn paint(sc: &Scene, w: u32, h: u32) -> Option<Canvas> {
    let mut c = Canvas::new(w, h)?;
    let (wf, hf, s) = (c.w(), c.h(), c.s);
    let proj = Proj::new(&sc.cam, wf, hf);
    let pad = 2.0 * s;
    let place = |vertical: bool, az: f32, v: f64| -> (f32, f32) {
        let v = v as f32 * sc.k;
        if sc.flat {
            let strip = if vertical { Strip::Lower } else { Strip::Upper };
            let (fx, fy) = flat_point(az, v, strip);
            (pad + fx * (wf - 2.0 * pad), (1.0 - fy) * hf)
        } else {
            let p = if vertical {
                ring_point(az, 0.0, v)
            } else {
                ring_point(az, v, 0.0)
            };
            let (x, y, _) = proj.p(p[0], p[1], p[2]);
            (x, y)
        }
    };
    let dim = Rgba::of(theme::DIM, 1.0);
    if sc.flat {
        for p in &sc.planes {
            let y = place(p.vertical, 0.0, 0.0).1;
            c.line((0.0, y), (wf, y), dim, s);
        }
    } else if !sc.planes.is_empty() {
        let ring: Vec<(f32, f32)> = (0..=96)
            .map(|i| place(false, azimuth(i, 96), 0.0))
            .collect();
        c.polyline(&ring, dim, s, None);
    }
    let walk = |ok: &[bool]| if sc.flat { flat_runs(ok) } else { runs(ok) };
    {
        let t = (s.round() as i32).max(1);
        let mut r = Raster {
            data: c.pm.data_mut(),
            w: w as i32,
            h: h as i32,
            t,
        };
        for &(o, b) in &sc.orbits {
            for p in &sc.planes {
                let vals = p.values(o);
                let ok: Vec<bool> = p
                    .order
                    .iter()
                    .map(|&i| vals.get(i).is_some_and(|x| valid(*x)))
                    .collect();
                for run in walk(&ok) {
                    let bpm = |j: usize| p.order[j];
                    let at = |j: usize| place(p.vertical, p.az[bpm(j)], vals[bpm(j)]);
                    let col = |j: usize| shade(p.colour[bpm(j)], b);
                    if run.len() == 1 {
                        let (x, y) = at(run[0]);
                        r.dot(x, y, 2 * t, col(run[0]));
                        continue;
                    }
                    for pair in run.windows(2) {
                        r.line(at(pair[0]), at(pair[1]), col(pair[0]), col(pair[1]));
                    }
                }
            }
        }
    }
    let fg = Rgba::of(theme::FG, 1.0);
    let dash = sc.flat.then_some((4.0 * s, 3.0 * s));
    for p in &sc.planes {
        let ok: Vec<bool> = p
            .order
            .iter()
            .map(|&i| p.reference.get(i).is_some_and(|x| valid(*x)))
            .collect();
        for run in walk(&ok) {
            let pts: Vec<(f32, f32)> = run
                .iter()
                .map(|&j| place(p.vertical, p.az[p.order[j]], p.reference[p.order[j]]))
                .collect();
            if pts.len() == 1 {
                c.dot(pts[0].0, pts[0].1, 1.5 * s, fg);
            } else {
                c.polyline(&pts, fg, 1.5 * s, dash);
            }
        }
    }
    Some(c)
}
