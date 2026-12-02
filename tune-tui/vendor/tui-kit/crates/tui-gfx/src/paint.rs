//! A drawing surface over a tiny-skia pixmap: anti-aliased strokes, fills,
//! gradients, dots, text and nearest-neighbour blits, in pixel coordinates
//! with y down.
use ratatui::style::Color;
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, StrokeDash, Transform,
};

use super::font;

/// Coordinates are clamped to this, so a value far off the scale still
/// draws a line to the edge instead of overflowing.
const FAR: f32 = 1.0e5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    /// The theme's text colour at alpha `a` (0–255): grid, cursor, rings
    /// and labels in a picture, white on the dark themes and ink on Light.
    pub fn pen(a: u8) -> Rgba {
        let (r, g, b) = rgb_of(tui_theme::fg());
        Rgba(r, g, b, a)
    }

    /// The theme's background at alpha `a`: the backing behind a label.
    pub fn paper(a: u8) -> Rgba {
        let (r, g, b) = rgb_of(tui_theme::bg());
        Rgba(r, g, b, a)
    }

    pub fn of(c: Color, a: f32) -> Rgba {
        let (r, g, b) = rgb_of(c);
        Rgba(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    pub fn alpha(self, a: f32) -> Rgba {
        Rgba(
            self.0,
            self.1,
            self.2,
            (f32::from(self.3) * a.clamp(0.0, 1.0)).round() as u8,
        )
    }

    fn sk(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(self.0, self.1, self.2, self.3)
    }
}

/// A ratatui color as RGB (named colors get the usual xterm values).
pub fn rgb_of(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::Red => (205, 49, 49),
        Color::Green => (13, 188, 121),
        Color::Yellow => (229, 229, 16),
        Color::Blue => (36, 114, 200),
        Color::Magenta => (188, 63, 188),
        Color::Cyan => (17, 168, 205),
        Color::Gray => (180, 180, 180),
        Color::DarkGray => (102, 102, 102),
        Color::White => (240, 240, 240),
        _ => (208, 212, 218),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Canvas {
    pub pm: Pixmap,
    /// Stroke and text scale: 1 for a 20-pixel cell.
    pub s: f32,
    /// A band of a taller picture ([`banded`]): the picture's row this
    /// canvas starts at, and the picture's height. Drawing is in the
    /// picture's coordinates; only this band's rows are kept.
    top: u32,
    whole: u32,
}

/// Rows a band has at least: under this a picture is not worth cutting.
const MIN_BAND: u32 = 64;
/// Rows drawn beyond a band's own, each side.
const SEAM: u32 = 4;

/// A `w` × `h` picture drawn by `draw` on the worker threads: the picture
/// is cut into horizontal bands, `draw` runs once for each on a canvas
/// that keeps only that band's rows, and the bands are joined. `draw` has
/// to draw the same thing every time it runs. The picture is the one a
/// single canvas gives, but for the rounding of some anti-aliased edge
/// pixels. `opaque` as
/// [`Canvas::opaque`]; `scale` multiplies the stroke and text scale.
pub fn banded(
    w: u32,
    h: u32,
    opaque: bool,
    scale: f32,
    draw: impl Fn(&mut Canvas) + Sync,
) -> Option<Canvas> {
    banded_n(super::par::threads(), w, h, opaque, scale, draw)
}

/// [`banded`] on `n` threads at most.
pub fn banded_n(
    n: usize,
    w: u32,
    h: u32,
    opaque: bool,
    scale: f32,
    draw: impl Fn(&mut Canvas) + Sync,
) -> Option<Canvas> {
    let make = |w: u32, h: u32| {
        let mut c = if opaque {
            Canvas::opaque(w, h)
        } else {
            Canvas::new(w, h)
        }?;
        c.s *= scale;
        Some(c)
    };
    let (w, h) = (w.max(1), h.max(1));
    let bands = (n as u32).min(h / MIN_BAND).max(1);
    if bands == 1 {
        let mut c = make(w, h)?;
        draw(&mut c);
        return Some(c);
    }
    let rows = h.div_ceil(bands);
    let mut whole = Canvas::new(w, h)?;
    whole.s *= scale;
    let parts: Vec<std::sync::Mutex<&mut [u8]>> = whole
        .pm
        .data_mut()
        .chunks_mut((rows * w * 4) as usize)
        .map(std::sync::Mutex::new)
        .collect();
    let ok = super::par::map_n(n, parts.len(), |i| {
        let mut out = parts[i].lock().unwrap_or_else(|e| e.into_inner());
        let bh = (out.len() / (w as usize * 4)) as u32;
        // A few rows more above and below, drawn and dropped: what the
        // rasterizer does at a canvas's edge stays out of the picture.
        let start = i as u32 * rows;
        let above = SEAM.min(start);
        let below = SEAM.min(h - start - bh);
        let Some(mut c) = make(w, above + bh + below) else {
            return false;
        };
        c.top = start - above;
        c.whole = h;
        draw(&mut c);
        let skip = (above * w * 4) as usize;
        let len = out.len();
        out.copy_from_slice(&c.pm.data()[skip..skip + len]);
        true
    });
    drop(parts);
    ok.iter().all(|b| *b).then_some(whole)
}

fn clamp(p: (f32, f32)) -> (f32, f32) {
    (p.0.clamp(-FAR, FAR), p.1.clamp(-FAR, FAR))
}

impl Canvas {
    /// A transparent canvas, or `None` for a zero size.
    pub fn new(w: u32, h: u32) -> Option<Canvas> {
        Pixmap::new(w.max(1), h.max(1)).map(|pm| Canvas {
            s: super::scale(),
            top: 0,
            whole: pm.height(),
            pm,
        })
    }

    /// A canvas filled with the theme's background when images are on, so
    /// it can go without alpha and matches the painted cells around it;
    /// else transparent (half blocks mix it with the same background).
    pub fn opaque(w: u32, h: u32) -> Option<Canvas> {
        let mut c = Canvas::new(w, h)?;
        if super::caps().images {
            let (r, g, b) = rgb_of(tui_theme::bg());
            c.pm.fill(tiny_skia::Color::from_rgba8(r, g, b, 255));
        }
        Some(c)
    }

    pub fn w(&self) -> f32 {
        self.pm.width() as f32
    }

    /// The picture's height (a band's canvas holds fewer rows).
    pub fn h(&self) -> f32 {
        self.whole as f32
    }

    /// From the picture's coordinates to this canvas's rows.
    fn tf(&self) -> Transform {
        Transform::from_translate(0.0, -(self.top as f32))
    }

    /// Nothing between the picture's rows `y0` and `y1` (`pad` around
    /// them) lands on this canvas.
    fn misses(&self, y0: f32, y1: f32, pad: f32) -> bool {
        let top = self.top as f32;
        y1 + pad < top || y0 - pad > top + self.pm.height() as f32
    }

    fn misses_all(&self, pts: &[(f32, f32)], pad: f32) -> bool {
        if self.pm.height() == self.whole {
            return false;
        }
        let (lo, hi) = pts
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p.1), hi.max(p.1))
            });
        // NaNs compare false: such a path is left to the rasterizer.
        self.misses(lo, hi, pad)
    }

    fn paint(c: Rgba) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color(c.sk());
        p.anti_alias = true;
        p
    }

    pub fn fill(&mut self, c: Rgba) {
        self.pm.fill(c.sk());
    }

    /// A polyline (two points or more), optionally dashed (on, off).
    pub fn polyline(&mut self, pts: &[(f32, f32)], c: Rgba, width: f32, dash: Option<(f32, f32)>) {
        if pts.len() < 2 || c.3 == 0 || self.misses_all(pts, width + 2.0) {
            return;
        }
        let mut pb = PathBuilder::new();
        let p0 = clamp(pts[0]);
        pb.move_to(p0.0, p0.1);
        for &p in &pts[1..] {
            let p = clamp(p);
            pb.line_to(p.0, p.1);
        }
        let Some(path) = pb.finish() else {
            return;
        };
        let mut st = Stroke {
            width: width.max(0.5),
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        if let Some((on, off)) = dash {
            st.dash = StrokeDash::new(vec![on.max(0.5), off.max(0.5)], 0.0);
        }
        self.pm
            .stroke_path(&path, &Self::paint(c), &st, self.tf(), None);
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), c: Rgba, width: f32) {
        self.polyline(&[a, b], c, width, None);
    }

    pub fn dashed(&mut self, a: (f32, f32), b: (f32, f32), c: Rgba, width: f32, on: f32, off: f32) {
        self.polyline(&[a, b], c, width, Some((on, off)));
    }

    pub fn polygon(&mut self, pts: &[(f32, f32)], c: Rgba) {
        self.polygon_aa(pts, c, true);
    }

    /// A polygon with hard edges: whole pixels, no blending at the rim.
    /// Polygons that share edges tile without the background showing
    /// between them, and fill several times faster.
    pub fn polygon_hard(&mut self, pts: &[(f32, f32)], c: Rgba) {
        if pts.len() < 3 || c.3 == 0 || self.misses_all(pts, 2.0) {
            return;
        }
        if pts.len() > 8 || pts.iter().any(|p| !(p.0.is_finite() && p.1.is_finite())) {
            self.polygon_aa(pts, c, false);
            return;
        }
        // A small polygon, scanned row by row: a pixel is filled when its
        // middle is inside (even-odd), so neighbours sharing an edge
        // neither overlap nor leave a gap.
        let (pw, ph, top) = (
            self.pm.width() as i64,
            self.pm.height() as i64,
            i64::from(self.top),
        );
        let (lo, hi) = pts
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p.1), hi.max(p.1))
            });
        let r0 = (((lo - 0.5).ceil() as i64) - top).max(0);
        let r1 = (((hi - 0.5).ceil() as i64) - top).min(ph);
        let a = u32::from(c.3);
        let src = [c.0, c.1, c.2, 255].map(|v| (u32::from(v) * a / 255) as u8);
        let inv = 255 - a;
        let data = self.pm.data_mut();
        let mut xs = [0f32; 8];
        for row in r0..r1 {
            let y = (row + top) as f32 + 0.5;
            let mut n = 0;
            for (i, p) in pts.iter().enumerate() {
                let q = pts[(i + 1) % pts.len()];
                // Half-open in y, so a corner on the row counts once.
                if (p.1 <= y) != (q.1 <= y) {
                    xs[n] = p.0 + (y - p.1) * (q.0 - p.0) / (q.1 - p.1);
                    n += 1;
                }
            }
            xs[..n].sort_by(f32::total_cmp);
            for pair in xs[..n].as_chunks::<2>().0 {
                let x0 = (((pair[0] - 0.5).ceil()) as i64).clamp(0, pw);
                let x1 = (((pair[1] - 0.5).ceil()) as i64).clamp(0, pw);
                if x1 <= x0 {
                    continue;
                }
                let o = ((row * pw + x0) * 4) as usize;
                let span = &mut data[o..o + ((x1 - x0) * 4) as usize];
                if inv == 0 {
                    for px in span.as_chunks_mut::<4>().0 {
                        px.copy_from_slice(&src);
                    }
                } else {
                    for px in span.as_chunks_mut::<4>().0 {
                        for (d, s) in px.iter_mut().zip(src) {
                            *d = (u32::from(s) + u32::from(*d) * inv / 255).min(255) as u8;
                        }
                    }
                }
            }
        }
    }

    fn polygon_aa(&mut self, pts: &[(f32, f32)], c: Rgba, aa: bool) {
        if pts.len() < 3 || c.3 == 0 || self.misses_all(pts, 2.0) {
            return;
        }
        let mut pb = PathBuilder::new();
        let p0 = clamp(pts[0]);
        pb.move_to(p0.0, p0.1);
        for &p in &pts[1..] {
            let p = clamp(p);
            pb.line_to(p.0, p.1);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = Self::paint(c);
            paint.anti_alias = aa;
            self.pm
                .fill_path(&path, &paint, FillRule::Winding, self.tf(), None);
        }
    }

    /// The area between a line and `base` (a y), shaded from `top` alpha at
    /// the highest point to `bottom` alpha at the base. The line runs left
    /// to right; each pixel column is filled straight into the pixels from
    /// the line down (or up) to the base, once.
    pub fn fill_under(&mut self, pts: &[(f32, f32)], base: f32, c: Color, top: f32, bottom: f32) {
        if pts.len() < 2 {
            return;
        }
        let ymin = pts
            .iter()
            .map(|p| p.1)
            .fold(f32::INFINITY, f32::min)
            .clamp(-FAR, FAR);
        if !ymin.is_finite() {
            return;
        }
        let (pw, ph, off) = (
            self.pm.width() as i64,
            self.pm.height() as i64,
            i64::from(self.top),
        );
        let (r, g, b) = rgb_of(c);
        // Each row's alpha: `top` at the highest point, `bottom` at the
        // base and beyond.
        let end = base.max(ymin + 1.0);
        let shade: Vec<([u32; 4], u32)> = (0..ph)
            .map(|row| {
                let y = (row + off) as f32 + 0.5;
                let k = ((y - ymin) / (end - ymin)).clamp(0.0, 1.0);
                let a = ((top + (bottom - top) * k).clamp(0.0, 1.0) * 255.0) as u32;
                ([r, g, b, 255].map(|v| u32::from(v) * a / 255), 255 - a)
            })
            .collect();
        let data = self.pm.data_mut();
        let mut done_to = i64::MIN;
        for seg in pts.windows(2) {
            let (a, b) = (clamp(seg[0]), clamp(seg[1]));
            if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
                continue;
            }
            let x0 = (a.0.round() as i64).max(done_to).max(0);
            let x1 = (b.0.round() as i64).min(pw);
            for x in x0..x1 {
                // The line's height at the column's middle.
                let t = if b.0 > a.0 {
                    ((x as f32 + 0.5 - a.0) / (b.0 - a.0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let y = a.1 + (b.1 - a.1) * t;
                let (lo, hi) = if y <= base { (y, base) } else { (base, y) };
                let r0 = (lo.round() as i64 - off).max(0);
                let r1 = (hi.round() as i64 - off).min(ph);
                for row in r0..r1 {
                    let (src, inv) = shade[row as usize];
                    if inv == 255 {
                        continue;
                    }
                    let o = ((row * pw + x) * 4) as usize;
                    for (d, s) in data[o..o + 4].iter_mut().zip(src) {
                        *d = (s + u32::from(*d) * inv / 255).min(255) as u8;
                    }
                }
            }
            done_to = done_to.max(x1);
        }
    }

    pub fn dot(&mut self, x: f32, y: f32, r: f32, c: Rgba) {
        if !(x.is_finite() && y.is_finite()) || c.3 == 0 || self.misses(y, y, r + 2.0) {
            return;
        }
        if let Some(path) = PathBuilder::from_circle(x, y, r.max(0.5)) {
            self.pm
                .fill_path(&path, &Self::paint(c), FillRule::Winding, self.tf(), None);
        }
    }

    /// Many dots of one color in one fill (as fast as a few).
    pub fn dots(&mut self, pts: &[(f32, f32)], r: f32, c: Rgba) {
        if c.3 == 0 {
            return;
        }
        let mut pb = PathBuilder::new();
        for &(x, y) in pts
            .iter()
            .filter(|p| p.0.is_finite() && p.1.is_finite() && !self.misses(p.1, p.1, r + 2.0))
        {
            pb.push_circle(x, y, r.max(0.5));
        }
        if let Some(path) = pb.finish() {
            self.pm
                .fill_path(&path, &Self::paint(c), FillRule::Winding, self.tf(), None);
        }
    }

    /// Many rects (x, y, w, h) of one color in one fill.
    pub fn rects(&mut self, rs: &[(f32, f32, f32, f32)], c: Rgba) {
        let mut pb = PathBuilder::new();
        for &(x, y, w, h) in rs.iter().filter(|r| !self.misses(r.1, r.1 + r.3, 2.0)) {
            if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w.max(0.5), h.max(0.5)) {
                pb.push_rect(r);
            }
        }
        if let Some(path) = pb.finish() {
            self.pm
                .fill_path(&path, &Self::paint(c), FillRule::Winding, self.tf(), None);
        }
    }

    /// Upright bars (x, y, w, h) of one color with hard edges, each a
    /// pixel wide at least, filled straight into the pixels. Bars are taken
    /// left to right and never overlap: where two would share a column,
    /// the later one starts after the earlier.
    pub fn bars(&mut self, rs: &[(f32, f32, f32, f32)], c: Rgba) {
        if c.3 == 0 {
            return;
        }
        let (pw, ph, top) = (
            self.pm.width() as i64,
            self.pm.height() as i64,
            i64::from(self.top),
        );
        let a = u32::from(c.3);
        let src = [c.0, c.1, c.2, 255].map(|v| u32::from(v) * a / 255);
        let inv = 255 - a;
        let data = self.pm.data_mut();
        let mut done_to = i64::MIN;
        for &(x, y, w, h) in rs {
            if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
                continue;
            }
            let x0 = (x.round() as i64).max(done_to).max(0);
            let x1 = ((x + w).round() as i64).max(x.round() as i64 + 1).min(pw);
            if x1 <= x0 {
                continue;
            }
            done_to = x1;
            let y0 = (y.round() as i64 - top).max(0);
            let y1 = (((y + h).round() as i64).max(y.round() as i64 + 1) - top).min(ph);
            for row in y0..y1 {
                let o = ((row * pw + x0) * 4) as usize;
                for px in data[o..o + ((x1 - x0) * 4) as usize].as_chunks_mut::<4>().0 {
                    for (d, s) in px.iter_mut().zip(src) {
                        *d = (s + u32::from(*d) * inv / 255).min(255) as u8;
                    }
                }
            }
        }
    }

    /// Squares `side` pixels wide (one at least) centred on `pts`,
    /// hard-edged, written straight into the pixels: dense marks at a
    /// fraction of what as many circle paths cost. Overlaps are blended
    /// twice, so it is meant for opaque colors.
    pub fn squares(&mut self, pts: &[(f32, f32)], side: f32, c: Rgba) {
        if c.3 == 0 {
            return;
        }
        let (pw, ph, top) = (
            self.pm.width() as i64,
            self.pm.height() as i64,
            i64::from(self.top),
        );
        let a = u32::from(c.3);
        let src = [c.0, c.1, c.2, 255].map(|v| u32::from(v) * a / 255);
        let inv = 255 - a;
        let n = (side.round() as i64).max(1);
        let data = self.pm.data_mut();
        for &(x, y) in pts {
            if !(x.is_finite() && y.is_finite()) {
                continue;
            }
            let x0 = ((x - side / 2.0).round() as i64).max(0);
            let x1 = (x0 + n).min(pw);
            let y0 = ((y - side / 2.0).round() as i64 - top).max(0);
            let y1 = ((y - side / 2.0).round() as i64 + n - top).min(ph);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            for row in y0..y1 {
                let o = ((row * pw + x0) * 4) as usize;
                for px in data[o..o + ((x1 - x0) * 4) as usize].as_chunks_mut::<4>().0 {
                    for (d, s) in px.iter_mut().zip(src) {
                        *d = (s + u32::from(*d) * inv / 255).min(255) as u8;
                    }
                }
            }
        }
    }

    /// A line one pixel wide through `pts`, hard-edged, written straight
    /// into the pixels: a hundred ghosts cost what one stroked line does.
    /// Points that are not numbers break it.
    pub fn hairline(&mut self, pts: &[(f32, f32)], c: Rgba) {
        if c.3 == 0 {
            return;
        }
        let (pw, ph, top) = (
            self.pm.width() as i64,
            self.pm.height() as i64,
            i64::from(self.top),
        );
        let a = u32::from(c.3);
        let src = [c.0, c.1, c.2, 255].map(|v| (u32::from(v) * a / 255) as u8);
        let inv = 255 - a;
        let data = self.pm.data_mut();
        let mut put = |x: i64, y: i64| {
            let y = y - top;
            if x < 0 || y < 0 || x >= pw || y >= ph {
                return;
            }
            let o = ((y * pw + x) * 4) as usize;
            if inv == 0 {
                data[o..o + 4].copy_from_slice(&src);
            } else {
                for (d, s) in data[o..o + 4].iter_mut().zip(src) {
                    *d = (u32::from(s) + u32::from(*d) * inv / 255).min(255) as u8;
                }
            }
        };
        for seg in pts.windows(2) {
            let (p, q) = (clamp(seg[0]), clamp(seg[1]));
            if !(p.0.is_finite() && p.1.is_finite() && q.0.is_finite() && q.1.is_finite()) {
                continue;
            }
            // Only the part inside the canvas is walked (Liang–Barsky): a
            // segment may run far off both sides.
            let (x0, x1) = (-1.0f32, pw as f32 + 1.0);
            let (y0, y1) = (top as f32 - 1.0, (top + ph) as f32 + 1.0);
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            let mut inside = true;
            for (d, lo, hi) in [(dx, x0 - p.0, x1 - p.0), (dy, y0 - p.1, y1 - p.1)] {
                if d == 0.0 {
                    inside &= lo <= 0.0 && hi >= 0.0;
                } else {
                    let (a, b) = (lo / d, hi / d);
                    t0 = t0.max(a.min(b));
                    t1 = t1.min(a.max(b));
                }
            }
            if !inside || t0 > t1 {
                continue;
            }
            // Walked a pixel at a time along the whole segment's own
            // steps, so the pixels are the same whatever part is inside.
            let (dx, dy) = (f64::from(dx), f64::from(dy));
            let steps = dx.abs().max(dy.abs()).ceil().max(1.0);
            let (k0, k1) = (
                (f64::from(t0) * steps).floor() as i64,
                (f64::from(t1) * steps).ceil() as i64,
            );
            for k in k0.max(0)..=k1.min(steps as i64) {
                let t = k as f64 / steps;
                put(
                    (f64::from(p.0) + dx * t).round() as i64,
                    (f64::from(p.1) + dy * t).round() as i64,
                );
            }
        }
    }

    pub fn ring(&mut self, x: f32, y: f32, r: f32, c: Rgba, width: f32) {
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        if let Some(path) = PathBuilder::from_circle(x, y, r.max(0.5)) {
            let st = Stroke {
                width,
                ..Stroke::default()
            };
            self.pm
                .stroke_path(&path, &Self::paint(c), &st, self.tf(), None);
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
        // As a path: tiny-skia's anti-aliased fill_rect trips a debug
        // assertion on thin rects at some fractional positions.
        if let Some(r) = tiny_skia::Rect::from_xywh(x, y, w.max(0.5), h.max(0.5)) {
            let path = PathBuilder::from_rect(r);
            self.pm.fill_path(
                &path,
                &Self::paint(c),
                tiny_skia::FillRule::Winding,
                self.tf(),
                None,
            );
        }
    }

    /// Text with its top at `y`, anchored at `x` by `align`; its width.
    pub fn text(&mut self, x: f32, y: f32, px: f32, c: Rgba, s: &str, align: Align) -> f32 {
        let w = font::width(s, px);
        let x0 = match align {
            Align::Left => x,
            Align::Center => x - w / 2.0,
            Align::Right => x - w,
        };
        let base = y + font::ascent(px);
        let adv = font::advance(px);
        let (pw, ph) = (self.pm.width() as i32, self.pm.height() as i32);
        let top = self.top as i32;
        let data = self.pm.data_mut();
        for (i, ch) in s.chars().enumerate() {
            if ch == ' ' {
                continue;
            }
            let g = font::glyph(ch, px);
            let (m, cov) = (&g.0, &g.1);
            let gx = (x0 + i as f32 * adv).round() as i32 + m.xmin;
            let gy = base.round() as i32 - m.height as i32 - m.ymin - top;
            for row in 0..m.height {
                let yy = gy + row as i32;
                if yy < 0 || yy >= ph {
                    continue;
                }
                for col in 0..m.width {
                    let xx = gx + col as i32;
                    if xx < 0 || xx >= pw {
                        continue;
                    }
                    let k = u32::from(cov[row * m.width + col]) * u32::from(c.3) / 255;
                    if k == 0 {
                        continue;
                    }
                    let o = ((yy * pw + xx) * 4) as usize;
                    let inv = 255 - k;
                    for (j, v) in [c.0, c.1, c.2, 255].into_iter().enumerate() {
                        let src = u32::from(v) * k / 255;
                        data[o + j] = (src + u32::from(data[o + j]) * inv / 255).min(255) as u8;
                    }
                }
            }
        }
        w
    }

    /// Text with a dark backing plate, for labels over data.
    pub fn label(&mut self, x: f32, y: f32, px: f32, c: Rgba, s: &str, align: Align) {
        let w = font::width(s, px);
        let x0 = match align {
            Align::Left => x,
            Align::Center => x - w / 2.0,
            Align::Right => x - w,
        };
        let pad = px * 0.25;
        // Kept inside the canvas.
        let cw = self.pm.width() as f32;
        let ch = self.whole as f32;
        let x0 = x0.min(cw - w - pad).max(pad);
        let y = y.min(ch - px * 1.2 - pad * 0.5).max(pad * 0.5);
        self.rect(
            x0 - pad,
            y - pad * 0.5,
            w + 2.0 * pad,
            px * 1.2 + pad,
            Rgba::paper(190),
        );
        self.text(x0, y, px, c, s, Align::Left);
    }

    /// Fill `(x, y, w, h)` from a `cols` × `rows` grid of straight RGBA
    /// colors (row 0 at the top), nearest neighbour.
    #[allow(clippy::too_many_arguments)]
    pub fn blit(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        cols: usize,
        rows: usize,
        grid: &[[u8; 4]],
    ) {
        if cols == 0 || rows == 0 || grid.len() < cols * rows || w == 0 || h == 0 {
            return;
        }
        let (pw, top) = (self.pm.width(), self.top);
        let end = (y + h).min(top + self.pm.height());
        let x_end = (x + w).min(pw);
        if x >= x_end {
            return;
        }
        // Each cell's color once, and each pixel column's cell once: the
        // rows are then copies.
        let cells: Vec<Option<tiny_skia::PremultipliedColorU8>> = grid[..cols * rows]
            .iter()
            .map(|c| {
                // A hole (no value) leaves what is under it.
                (c[3] != 0)
                    .then(|| tiny_skia::ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply())
            })
            .collect();
        let gxs: Vec<usize> = (x..x_end)
            .map(|px| (((px - x) as usize * cols) / w as usize).min(cols - 1))
            .collect();
        let pixels = self.pm.pixels_mut();
        for py in y.max(top)..end {
            let gy = (((py - y) as usize * rows) / h as usize).min(rows - 1);
            let line = &cells[gy * cols..(gy + 1) * cols];
            let o = ((py - top) * pw + x) as usize;
            for (p, &gx) in pixels[o..o + gxs.len()].iter_mut().zip(&gxs) {
                if let Some(c) = line[gx] {
                    *p = c;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batched_dots_and_rects_ink_what_single_ones_do() {
        let pts: Vec<(f32, f32)> = (0..40).map(|k| (5.0 + k as f32 * 7.3, 20.5)).collect();
        let rs: Vec<(f32, f32, f32, f32)> = (0..40)
            .map(|k| (3.0 + k as f32 * 7.0, 30.3, 5.0, 12.7))
            .collect();
        let col = Rgba(200, 120, 40, 200);
        let mut one = Canvas::new(300, 50).unwrap();
        for &(x, y) in &pts {
            one.dot(x, y, 2.0, col);
        }
        for &(x, y, w, h) in &rs {
            one.rect(x, y, w, h, col);
        }
        let mut all = Canvas::new(300, 50).unwrap();
        all.dots(&pts, 2.0, col);
        all.rects(&rs, col);
        assert_eq!(one.pm.data(), all.pm.data());
    }

    #[test]
    fn the_fill_under_a_line_fades_to_the_base() {
        let mut c = Canvas::new(100, 80).unwrap();
        // A line down then up, with a vertical step and a gap (NaN).
        c.fill_under(
            &[(10.0, 20.0), (50.0, 60.0), (50.0, 30.0), (90.0, 30.0)],
            70.0,
            Color::Rgb(255, 255, 255),
            0.8,
            0.0,
        );
        let a = |x: u32, y: u32| c.pm.pixel(x, y).unwrap().alpha();
        // Nothing above the line, left of it, right of it or under the base.
        assert_eq!((a(30, 30), a(5, 50), a(95, 50), a(30, 72)), (0, 0, 0, 0));
        // Under the line: strongest near the top, fading to the base.
        assert!(a(12, 24) > 150, "{}", a(12, 24));
        assert!(a(70, 32) > a(70, 50) && a(70, 50) > a(70, 68), "fades down");
        assert!(a(70, 69) < 12);
        // Each column once: the step at x = 50 leaves no darker stripe.
        assert_eq!(a(49, 65), a(50, 65));
        assert_eq!(a(50, 65), a(51, 65));
        // A base above the line fills upward.
        let mut c = Canvas::new(40, 40).unwrap();
        c.fill_under(
            &[(0.0, 30.0), (40.0, 30.0)],
            10.0,
            Color::Rgb(255, 0, 0),
            0.5,
            0.5,
        );
        assert!(c.pm.pixel(20, 20).unwrap().alpha() > 100);
        assert_eq!(c.pm.pixel(20, 5).unwrap().alpha(), 0);
        assert_eq!(c.pm.pixel(20, 35).unwrap().alpha(), 0);
    }

    #[test]
    fn hard_polygons_tile_without_gaps_or_overlap() {
        // Two quads sharing a slanted edge, half see-through: every pixel
        // of their union is inked exactly once.
        let mut c = Canvas::new(60, 50).unwrap();
        let col = Rgba(10, 200, 90, 100);
        let (a, b) = ((30.3, 4.2), (24.6, 45.7));
        c.polygon_hard(&[(5.5, 6.1), a, b, (3.2, 40.9)], col);
        c.polygon_hard(&[a, (55.4, 9.8), (57.9, 44.4), b], col);
        let alpha = |x: u32, y: u32| c.pm.pixel(x, y).unwrap().alpha();
        for y in 12..38 {
            for x in 8..54 {
                assert_eq!(alpha(x, y), 100, "({x}, {y})");
            }
        }
        assert_eq!(
            (alpha(1, 25), alpha(59, 25), alpha(30, 1), alpha(30, 48)),
            (0, 0, 0, 0)
        );
        // An opaque one replaces what is under it; a bowtie fills its two
        // halves and not the crossing's outside.
        c.polygon_hard(
            &[(10.0, 10.0), (20.0, 10.0), (20.0, 20.0), (10.0, 20.0)],
            Rgba(9, 8, 7, 255),
        );
        let p = c.pm.pixel(15, 15).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (9, 8, 7, 255));
        let mut c = Canvas::new(40, 40).unwrap();
        c.polygon_hard(
            &[(5.0, 5.0), (35.0, 35.0), (35.0, 5.0), (5.0, 35.0)],
            Rgba(255, 255, 255, 255),
        );
        let alpha = |x: u32, y: u32| c.pm.pixel(x, y).unwrap().alpha();
        assert_eq!((alpha(8, 20), alpha(32, 20)), (255, 255));
        assert_eq!((alpha(20, 8), alpha(20, 32)), (0, 0));
        // The same in a band of a taller picture.
        let quad = [(20.5, 10.0), (280.0, 30.0), (250.0, 240.0), (40.0, 200.0)];
        let whole = banded_n(1, 300, 256, false, 1.0, |c| {
            c.polygon_hard(&quad, Rgba(1, 2, 3, 200))
        })
        .unwrap();
        let cut = banded_n(4, 300, 256, false, 1.0, |c| {
            c.polygon_hard(&quad, Rgba(1, 2, 3, 200))
        })
        .unwrap();
        assert!(whole.pm.data() == cut.pm.data());
        assert_eq!(whole.pm.pixel(150, 120).unwrap().alpha(), 200);
    }

    #[test]
    fn a_hairline_is_one_hard_pixel_wide() {
        let mut c = Canvas::new(60, 40).unwrap();
        c.hairline(
            &[
                (5.0, 5.0),
                (50.0, 5.0),
                (50.0, 30.0),
                (f32::NAN, 0.0),
                (10.0, 35.0),
                (20.0, 35.0),
            ],
            Rgba(120, 130, 140, 255),
        );
        let px = |x: u32, y: u32| c.pm.pixel(x, y).unwrap();
        // Along it: the color itself, no blending at its edge.
        let p = px(30, 5);
        assert_eq!(
            (p.red(), p.green(), p.blue(), p.alpha()),
            (120, 130, 140, 255)
        );
        assert_eq!(px(50, 20).alpha(), 255);
        assert_eq!(
            (px(30, 4).alpha(), px(30, 6).alpha(), px(49, 20).alpha()),
            (0, 0, 0)
        );
        // The gap at the point that is not a number: nothing joins across.
        assert_eq!(px(30, 33).alpha(), 0);
        assert_eq!(px(15, 35).alpha(), 255);
        // Off the canvas costs nothing and writes nothing.
        c.hairline(&[(-500.0, -5.0), (5000.0, -5.0)], Rgba(255, 0, 0, 255));
        c.hairline(&[(-1e9, 20.0), (1e9, 20.0)], Rgba(0, 255, 0, 255));
        assert_eq!(
            c.pm.pixel(30, 20).unwrap().green(),
            255,
            "a long one still crosses"
        );
        // In a band of a taller picture, the same pixels.
        let line = [(3.0, 250.0), (290.0, 4.0), (150.0, 200.0)];
        let whole = banded_n(1, 300, 256, false, 1.0, |c| {
            c.hairline(&line, Rgba(9, 9, 9, 255))
        })
        .unwrap();
        let cut = banded_n(4, 300, 256, false, 1.0, |c| {
            c.hairline(&line, Rgba(9, 9, 9, 255))
        })
        .unwrap();
        assert!(whole.pm.data() == cut.pm.data());
    }

    #[test]
    fn bars_fill_whole_pixels_once() {
        let mut c = Canvas::new(40, 30).unwrap();
        // Two bars sharing column 11, one thinner than a pixel, one off
        // the canvas, one not a number.
        c.bars(
            &[
                (10.0, 5.0, 1.6, 10.0),
                (11.0, 5.0, 2.0, 10.0),
                (20.2, 3.0, 0.1, 0.2),
                (-5.0, -9.0, 3.0, 4.0),
                (f32::NAN, 0.0, 1.0, 1.0),
                (38.0, 25.0, 30.0, 30.0),
            ],
            Rgba(200, 100, 50, 128),
        );
        let a = |x: u32, y: u32| c.pm.pixel(x, y).unwrap().alpha();
        // Half-covered columns are still whole pixels, blended once.
        for x in 10..13 {
            assert_eq!(a(x, 5), 128, "column {x}");
            assert_eq!(a(x, 14), 128);
            assert_eq!(a(x, 15), 0);
            assert_eq!(a(x, 4), 0);
        }
        assert_eq!((a(9, 8), a(13, 8)), (0, 0));
        assert_eq!(a(20, 3), 128, "a pixel at least");
        assert_eq!((a(20, 2), a(20, 4), a(21, 3)), (0, 0, 0));
        assert_eq!((a(38, 25), a(39, 29), a(37, 27)), (128, 128, 0));
        // Premultiplied color, as a path fill gives.
        let p = c.pm.pixel(10, 8).unwrap();
        assert_eq!((p.red(), p.green(), p.blue()), (100, 50, 25));
        // In a band of a taller picture, the same pixels.
        let whole = banded_n(1, 300, 256, false, 1.0, |c| {
            c.bars(&[(3.0, 10.0, 290.0, 240.0)], Rgba(9, 200, 30, 77))
        })
        .unwrap();
        let cut = banded_n(4, 300, 256, false, 1.0, |c| {
            c.bars(&[(3.0, 10.0, 290.0, 240.0)], Rgba(9, 200, 30, 77))
        })
        .unwrap();
        assert!(whole.pm.data() == cut.pm.data());
        assert_eq!(whole.pm.pixel(100, 249).unwrap().alpha(), 77);
        assert_eq!(whole.pm.pixel(100, 250).unwrap().alpha(), 0);
    }

    #[test]
    fn thin_rects_at_any_fraction_fill_without_panicking() {
        let mut c = Canvas::new(200, 100).unwrap();
        for k in 0..400 {
            let x = k as f32 * 0.497;
            c.rect(
                x,
                10.0 + (k % 7) as f32 * 0.31,
                1.0,
                0.6 + (k % 5) as f32 * 0.4,
                Rgba(255, 255, 255, 200),
            );
        }
        assert!(c.pm.pixels().iter().any(|p| p.alpha() > 0));
    }

    /// Everything a canvas can draw, across the whole picture.
    fn everything(c: &mut Canvas) {
        let (w, h) = (c.w(), c.h());
        c.polygon(
            &[(10.0, 5.0), (w - 20.0, 40.0), (w / 2.0, h - 9.0)],
            Rgba(40, 90, 200, 255),
        );
        c.polyline(
            &[(0.0, h), (w / 3.0, 3.0), (w / 2.0, h - 3.0), (w, 0.0)],
            Rgba(255, 160, 0, 220),
            2.5,
            None,
        );
        c.dashed(
            (0.0, h / 2.0),
            (w, h / 2.0 + 30.0),
            Rgba(255, 255, 255, 90),
            1.0,
            5.0,
            3.0,
        );
        c.fill_under(
            &[(20.0, h * 0.8), (w / 2.0, h * 0.2), (w - 20.0, h * 0.7)],
            h - 4.0,
            Color::Cyan,
            0.6,
            0.05,
        );
        let pts: Vec<(f32, f32)> = (0..400)
            .map(|i| (i as f32 * w / 400.0, (i * 37 % 400) as f32 * h / 400.0))
            .collect();
        c.dots(&pts, 1.7, Rgba(0, 255, 120, 200));
        c.dot(w / 2.0, h / 2.0, 9.0, Rgba(255, 0, 0, 255));
        c.ring(w / 3.0, h / 3.0 * 2.0, 14.0, Rgba(255, 255, 255, 235), 1.5);
        let rs: Vec<(f32, f32, f32, f32)> = (0..60)
            .map(|i| (i as f32 * 6.0, i as f32 * h / 60.0, 1.0, 22.0))
            .collect();
        c.rects(&rs, Rgba(200, 60, 200, 160));
        c.rect(30.5, h - 70.3, 44.0, 0.7, Rgba(255, 255, 0, 255));
        for k in 0..12 {
            let y = k as f32 * h / 12.0;
            c.text(
                12.0,
                y,
                13.0,
                Rgba(255, 255, 255, 255),
                "sample 0 … 49999",
                Align::Left,
            );
            c.label(
                w - 8.0,
                y + 5.0,
                12.0,
                Rgba(255, 220, 0, 255),
                "1.25 mA",
                Align::Right,
            );
        }
        let grid: Vec<[u8; 4]> = (0..35u32)
            .map(|i| {
                [
                    (i * 7) as u8,
                    255 - (i * 5) as u8,
                    30,
                    if i % 9 == 0 { 0 } else { 255 },
                ]
            })
            .collect();
        c.blit(50, 17, 120, (h as u32).saturating_sub(40), 5, 7, &grid);
    }

    #[test]
    fn a_picture_drawn_in_bands_is_the_picture_drawn_whole() {
        let _g = crate::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::set_mode(crate::Mode::Kitty, Some((10, 20)));
        crate::set_caps(crate::tier::Caps {
            images: true,
            bg: Some((0x12, 0x14, 0x18)),
            ..crate::tier::Caps::default()
        });
        for (w, h, opaque) in [(640, 480, true), (301, 257, false), (200, 130, true)] {
            let whole = banded_n(1, w, h, opaque, 0.5, everything).unwrap();
            for n in [2, 3, 4, 7] {
                let cut = banded_n(n, w, h, opaque, 0.5, everything).unwrap();
                assert_eq!((cut.pm.width(), cut.pm.height()), (w, h));
                assert_eq!(cut.s, whole.s);
                // The same but for the rounding of a few anti-aliased
                // edge pixels (an edge cut at a canvas's border is rounded
                // from there): no seams, nothing moved.
                let diffs: Vec<u8> = whole
                    .pm
                    .data()
                    .iter()
                    .zip(cut.pm.data())
                    .filter(|(a, b)| a != b)
                    .map(|(a, b)| a.abs_diff(*b))
                    .collect();
                let worst = diffs.iter().copied().max().unwrap_or(0);
                assert!(
                    diffs.len() < (w * h) as usize / 250 && worst <= 48,
                    "{w}×{h} in {n} bands: {} bytes differ, by {worst} at most",
                    diffs.len()
                );
            }
            assert!(whole.pm.pixels().iter().any(|p| p.red() > 200));
        }
        // Too short to cut: drawn once, on the caller's thread.
        let runs = std::sync::atomic::AtomicUsize::new(0);
        banded_n(8, 300, 100, true, 1.0, |_| {
            runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        crate::set_caps(crate::tier::Caps::default());
        crate::set_mode(crate::Mode::Text, None);
    }

    #[test]
    fn strokes_text_and_blits_land_on_the_pixmap() {
        let mut c = Canvas::new(120, 40).unwrap();
        c.line((0.0, 20.0), (120.0, 20.0), Rgba(255, 0, 0, 255), 2.0);
        assert!(c.pm.pixel(60, 20).unwrap().alpha() > 200);
        assert_eq!(c.pm.pixel(60, 2).unwrap().alpha(), 0);
        let w = c.text(
            2.0,
            2.0,
            14.0,
            Rgba(255, 255, 255, 255),
            "Hz 1.25",
            Align::Left,
        );
        assert!(w > 40.0);
        let lit = c.pm.pixels()[..120 * 18]
            .iter()
            .filter(|p| p.alpha() > 100)
            .count();
        assert!(lit > 20, "text drew {lit} pixels");
        c.blit(100, 30, 10, 10, 2, 1, &[[0, 255, 0, 255], [0, 0, 255, 255]]);
        assert_eq!(c.pm.pixel(101, 35).unwrap().green(), 255);
        assert_eq!(c.pm.pixel(108, 35).unwrap().blue(), 255);
        // Far off the scale still draws, clamped.
        c.line(
            (0.0, 1.0e12),
            (10.0, -1.0e12),
            Rgba(255, 255, 255, 255),
            1.0,
        );
    }
}
