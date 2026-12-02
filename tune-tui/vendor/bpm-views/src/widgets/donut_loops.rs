//! Which orbits and which stretches of them the donut draws: the
//! decimation that caps a frame's points, the gap-broken runs of a loop, and
//! the plain rasteriser the orbit loops are drawn with.

/// Points drawn per frame at most.
pub const MAX_POINTS: usize = 60_000;
/// The newest orbits are always drawn, whatever the decimation.
pub const NEWEST: usize = 10;
/// Indices (oldest first) of `count` orbits of `per_orbit` points to draw:
/// all of them under `cap`, else the newest [`NEWEST`] and every k-th older one.
pub fn pick(count: usize, per_orbit: usize, cap: usize) -> Vec<usize> {
    if per_orbit == 0 || count * per_orbit <= cap {
        return (0..count).collect();
    }
    let newest = NEWEST.min(count);
    let older = count - newest;
    let room = cap.saturating_sub(newest * per_orbit) / per_orbit;
    let mut v: Vec<usize> = if room == 0 {
        vec![]
    } else {
        let k = older.div_ceil(room);
        (0..older).filter(|i| (older - 1 - i) % k == 0).collect()
    };
    v.extend(older..count);
    v
}

/// Runs of valid positions as `tui_gfx::donut::loop_segments` makes them:
/// all valid is one closed loop (first repeated), else runs starting after
/// the first gap, joined across the seam.
pub fn runs(ok: &[bool]) -> Vec<Vec<usize>> {
    let n = ok.len();
    if !ok.iter().any(|&b| b) {
        return vec![];
    }
    if ok.iter().all(|&b| b) {
        return vec![(0..n).chain([0]).collect()];
    }
    let start = ok.iter().position(|&b| !b).unwrap_or(0) + 1;
    let mut out = vec![];
    let mut cur = vec![];
    for k in 0..n {
        let i = (start + k) % n;
        if ok[i] {
            cur.push(i);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Runs for the unrolled view: no seam, nothing joined.
pub(crate) fn flat_runs(ok: &[bool]) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = vec![];
    let mut cur = vec![];
    for (i, &b) in ok.iter().enumerate() {
        if b {
            cur.push(i);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Square dots of side `t` and DDA lines straight into an RGBA pixmap.
pub(crate) struct Raster<'d> {
    pub(crate) data: &'d mut [u8],
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) t: i32,
}

impl Raster<'_> {
    pub(crate) fn dot(&mut self, x: f32, y: f32, t: i32, c: [u8; 3]) {
        let (x0, y0) = (x.round() as i32 - t / 2, y.round() as i32 - t / 2);
        for py in y0.max(0)..(y0 + t).min(self.h) {
            for px in x0.max(0)..(x0 + t).min(self.w) {
                let i = ((py * self.w + px) * 4) as usize;
                self.data[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    }

    /// `a` to `b`, the first half in `ca`, the second in `cb`.
    pub(crate) fn line(&mut self, a: (f32, f32), b: (f32, f32), ca: [u8; 3], cb: [u8; 3]) {
        let (w, h) = (self.w as f32, self.h as f32);
        let off = |p: (f32, f32)| p.0 < 0.0 || p.1 < 0.0 || p.0 >= w || p.1 >= h;
        if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
            return;
        }
        let n = (b.0 - a.0).abs().max((b.1 - a.1).abs()).ceil().max(1.0);
        if n > 4.0 * (w + h) && off(a) && off(b) {
            return;
        }
        let n = n.min(4.0 * (w + h)) as i32;
        for s in 0..=n {
            let f = s as f32 / n as f32;
            let c = if 2 * s < n { ca } else { cb };
            self.dot(a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f, self.t, c);
        }
    }
}

pub(crate) fn shade(c: [u8; 3], k: f32) -> [u8; 3] {
    c.map(|v| (f32::from(v) * k).round() as u8)
}
