//! Plot for indexed arrays with gaps: tens of thousands of samples, NaN breaks
//! the line, bars for intensity, x in whole indices, names or tune.
//!
//! The shared [`crate::widgets::plot`] hands every sample to ratatui's `Chart`,
//! which draws NaN at the origin and walks every segment each frame. This widget
//! paints braille dots itself, one trace at a time: above one sample per dot
//! column it draws each column's min-max span, so 30000 turns cost one pass over
//! the array and a spike between two columns still shows. A trace's cells replace
//! those of the traces under it, so a line stays legible over bars.

use crate::theme;
use crate::widgets::axis::{AxisHold, AxisSide};
use crate::widgets::plot::{fade, fmt_value, nice_bounds};
use crate::widgets::viewport::Viewport;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use std::time::{Duration, Instant};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Below this many dot columns per sample, each real sample gets a heavy dot.
const DOTS_FROM: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Line,
    Bars,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YAxis {
    Left,
    Right,
}

/// One series. Samples use explicit coordinates or `x_offset + index * x_scale`.
pub struct DenseTrace<'a> {
    pub label: String,
    pub color: Color,
    pub values: &'a [f64],
    pub x_scale: f64,
    pub x_offset: f64,
    /// Finite, increasing coordinates shared by the trace and its ghosts.
    pub xs: Option<&'a [f64]>,
    pub kind: Kind,
    pub axis: YAxis,
    pub unit: &'static str,
    /// Prior frames, oldest first, drawn faded under this trace.
    pub ghosts: &'a [Vec<f64>],
    /// Name it in the title and the crosshair.
    pub chip: bool,
}

impl<'a> DenseTrace<'a> {
    pub fn line(label: impl Into<String>, color: Color, values: &'a [f64]) -> Self {
        Self {
            label: label.into(),
            color,
            values,
            x_scale: 1.0,
            x_offset: 0.0,
            xs: None,
            kind: Kind::Line,
            axis: YAxis::Left,
            unit: "",
            ghosts: &[],
            chip: true,
        }
    }

    pub fn bars(label: impl Into<String>, color: Color, values: &'a [f64]) -> Self {
        Self {
            kind: Kind::Bars,
            ..Self::line(label, color, values)
        }
    }

    pub fn unit(mut self, unit: &'static str) -> Self {
        self.unit = unit;
        self
    }

    pub fn right(mut self) -> Self {
        self.axis = YAxis::Right;
        self
    }

    pub fn scale(mut self, x_scale: f64) -> Self {
        self.x_scale = x_scale;
        self
    }

    pub fn offset(mut self, x_offset: f64) -> Self {
        self.x_offset = x_offset;
        self
    }

    pub fn coordinates(mut self, xs: &'a [f64]) -> Self {
        self.xs = Some(xs);
        self
    }

    pub fn x_at(&self, i: usize) -> f64 {
        match self.xs {
            Some(xs) => xs.get(i).copied().unwrap_or(f64::NAN),
            None => self.x_offset + i as f64 * self.x_scale,
        }
    }

    fn coordinates_for(&self, len: usize) -> Option<&[f64]> {
        self.xs.map(|xs| &xs[..xs.len().min(len)])
    }

    /// Explicit centers inside the viewport, or the regular plot's padded index
    /// span. A ghost can have a different length.
    fn span(&self, x: [f64; 2], len: usize) -> (usize, usize) {
        if let Some(xs) = self.coordinates_for(len) {
            (
                xs.partition_point(|&v| v < x[0]),
                xs.partition_point(|&v| v <= x[1]),
            )
        } else {
            index_span(
                [x[0] - self.x_offset, x[1] - self.x_offset],
                self.x_scale,
                len,
            )
        }
    }

    /// Where the line between adjacent explicit centers crosses each edge.
    /// A missing value on either side leaves that edge open.
    fn clipped_ends(
        &self,
        x: [f64; 2],
        values: &[f64],
        (a, b): (usize, usize),
    ) -> [Option<f64>; 2] {
        let Some(xs) = self.coordinates_for(values.len()) else {
            return [None, None];
        };
        let crossing = |edge: f64, i: usize| {
            if i == 0 || i == xs.len() || edge <= xs[i - 1] || edge >= xs[i] {
                return None;
            }
            let f = (edge - xs[i - 1]) / (xs[i] - xs[i - 1]);
            let y = values[i - 1] + f * (values[i] - values[i - 1]);
            y.is_finite().then_some(y)
        };
        [crossing(x[0], a), crossing(x[1], b)]
    }

    fn nearest(&self, x: f64) -> Option<usize> {
        if let Some(xs) = self.coordinates_for(self.values.len()) {
            let last = xs.len().checked_sub(1)?;
            let hi = xs.partition_point(|&v| v < x).min(last);
            let lo = hi.saturating_sub(1);
            Some(if (xs[lo] - x).abs() <= (xs[hi] - x).abs() {
                lo
            } else {
                hi
            })
        } else {
            let last = self.values.len().checked_sub(1)?;
            let i = ((x - self.x_offset) / self.x_scale).round() as usize;
            Some(i.min(last))
        }
    }

    pub fn ghosts(mut self, ghosts: &'a [Vec<f64>]) -> Self {
        self.ghosts = ghosts;
        self
    }

    pub fn quiet(mut self) -> Self {
        self.chip = false;
        self
    }
}

/// What the x axis counts.
pub enum XAxis<'a> {
    /// Whole indices: never a fraction, never an exponent.
    Index,
    /// One name per index, with an optional colour per name.
    Names {
        names: &'a [String],
        colors: &'a [Option<Color>],
        word: &'static str,
    },
    /// Fractional tune.
    Tune,
}

pub struct DensePlot<'a> {
    pub title: String,
    pub title_color: Color,
    pub badges: Vec<(String, Color)>,
    pub traces: Vec<DenseTrace<'a>>,
    pub x_auto: [f64; 2],
    pub x_axis: XAxis<'a>,
    /// Sample index drawn in the accent colour (the selected BPM).
    pub highlight: Option<usize>,
    /// Fades the y labels to a trace's colour when one owns the scale.
    pub scale_color: Option<Color>,
}

/// Both backends paint the same visible vertices. Clip only the two crossing
/// segments, before projection, to keep their slope even at very tight zoom.
fn line_points<'a>(
    t: &'a DenseTrace<'a>,
    values: &'a [f64],
    x: [f64; 2],
) -> (usize, impl Iterator<Item = (usize, f64, f64)> + 'a) {
    let (a, b) = t.span(x, values.len());
    let [left, right] = t.clipped_ends(x, values, (a, b));
    let n = b - a + usize::from(left.is_some()) + usize::from(right.is_some());
    let left = left.map(|y| (a - 1, x[0], y));
    let right = right.map(|y| (b, x[1], y));
    let samples = (a..b).map(move |i| (i, t.x_at(i), values[i]));
    (n, left.into_iter().chain(samples).chain(right))
}

/// Finite y range over the visible part of the traces on `axis`.
fn visible_range(traces: &[DenseTrace], axis: YAxis, x: [f64; 2]) -> Option<[f64; 2]> {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for t in traces.iter().filter(|t| t.axis == axis) {
        let series = std::iter::once((t.values, t.kind))
            .chain(t.ghosts.iter().map(|g| (g.as_slice(), Kind::Line)));
        for (s, kind) in series {
            let mut fit = |v: f64| {
                if v.is_finite() {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            };
            let (a, b) = t.span(x, s.len());
            if kind == Kind::Line {
                for y in t.clipped_ends(x, s, (a, b)).into_iter().flatten() {
                    fit(y);
                }
            }
            for v in &s[a..b] {
                fit(*v);
            }
        }
        if t.kind == Kind::Bars && lo <= hi {
            lo = lo.min(0.0);
        }
    }
    (lo <= hi).then_some([lo, hi])
}

/// Sample indices `a..b` that fall in `x`, one extra on each side so a line runs
/// off the edge of the graph rather than stopping short.
fn index_span(x: [f64; 2], scale: f64, n: usize) -> (usize, usize) {
    if n == 0 || scale <= 0.0 {
        return (0, 0);
    }
    let a = (x[0] / scale).floor().max(0.0) as usize;
    let b = ((x[1] / scale).ceil().max(0.0) as usize)
        .saturating_add(2)
        .min(n);
    (a.saturating_sub(1).min(n), b)
}

/// Whole-number ticks across `x`, at a 1/2/5 step that leaves room for labels
/// `width` columns wide. Plain integers, whatever the span.
pub fn index_ticks(x: [f64; 2], cols: u16) -> Vec<i64> {
    let (lo, hi) = (x[0].ceil() as i64, x[1].floor() as i64);
    if hi < lo || cols == 0 {
        return Vec::new();
    }
    let digits = hi.abs().max(lo.abs()).max(1).to_string().len() as i64 + 2;
    let want = (i64::from(cols) / digits).max(2);
    let step = nice_step(((hi - lo) as f64 / want as f64).max(1.0)) as i64;
    let first = lo.div_euclid(step) * step + if lo.rem_euclid(step) == 0 { 0 } else { step };
    (0..)
        .map(|k| first + k * step)
        .take_while(|v| *v <= hi)
        .collect()
}

/// Rounds `span` up to 1, 2 or 5 times a power of ten.
fn nice_step(span: f64) -> f64 {
    let mag = 10f64.powf(span.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if m * mag >= span {
            return m * mag;
        }
    }
    10.0 * mag
}

/// Ticks for a tune axis: `(value, text)`, with the decimals the step needs.
pub fn tune_ticks(x: [f64; 2], cols: u16) -> Vec<(f64, String)> {
    let span = x[1] - x[0];
    if span <= 0.0 || cols == 0 {
        return Vec::new();
    }
    let want = (f64::from(cols) / 8.0).max(2.0);
    let step = nice_step(span / want);
    let decimals = (-step.log10().floor()).max(1.0) as usize;
    let first = (x[0] / step).ceil() as i64;
    (0..)
        .map(|k| (first + k) as f64 * step)
        .take_while(|v| *v <= x[1] + step * 1e-6)
        .map(|v| (v, format!("{v:.decimals$}")))
        .collect()
}

/// A y-axis label that stays distinct from its neighbour `step` away: more
/// decimals than [`fmt_value`] gives when the window is narrow.
pub fn fmt_tick(v: f64, step: f64) -> String {
    let st = step.abs();
    if !v.is_finite() || st == 0.0 || st >= 0.01 || v.abs() >= 10000.0 {
        return fmt_value(v);
    }
    let digits = ((-st.log10()).ceil() as usize).clamp(2, 10);
    format!("{v:.digits$}")
}

/// A braille layer in dot coordinates (2 x 4 dots per cell).
struct Dots {
    w: usize,
    h: usize,
    cells: Vec<u8>,
}

const BRAILLE: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

impl Dots {
    fn new(g: Rect) -> Self {
        let (cw, ch) = (usize::from(g.width), usize::from(g.height));
        Self {
            w: cw * 2,
            h: ch * 4,
            cells: vec![0; cw * ch],
        }
    }

    fn set(&mut self, x: i64, y: i64) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let (x, y) = (x as usize, y as usize);
        self.cells[y / 4 * (self.w / 2) + x / 2] |= BRAILLE[x % 2][y % 4];
    }

    fn column(&mut self, x: i64, y0: i64, y1: i64) {
        let (a, b) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        for y in a.max(0)..=b.min(self.h as i64 - 1) {
            self.set(x, y);
        }
    }

    fn line(&mut self, a: (i64, i64), b: (i64, i64)) {
        let (dx, dy) = ((b.0 - a.0).abs(), -(b.1 - a.1).abs());
        // A segment far off screen is clipped to the columns on it.
        let (sx, sy) = ((b.0 - a.0).signum(), (b.1 - a.1).signum());
        let (mut x, mut y, mut err) = (a.0, a.1, dx + dy);
        let mut guard = dx.saturating_sub(dy).saturating_add(2);
        loop {
            self.set(x, y);
            guard -= 1;
            if (x == b.0 && y == b.1) || guard < 0 {
                return;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    fn flush(&self, frame: &mut Frame, g: Rect, color: Color) {
        let buf = frame.buffer_mut();
        let style = Style::default().fg(color).bg(theme::PLOT_BG);
        for row in 0..g.height {
            for col in 0..g.width {
                let d = self.cells[usize::from(row) * usize::from(g.width) + usize::from(col)];
                if d != 0 {
                    if let Some(c) = buf.cell_mut((g.x + col, g.y + row)) {
                        let ch = char::from_u32(0x2800 + u32::from(d)).unwrap_or(' ');
                        c.set_char(ch).set_style(style);
                    }
                }
            }
        }
    }
}

struct Map {
    x: [f64; 2],
    y: [f64; 2],
    w: f64,
    h: f64,
}

impl Map {
    fn px(&self, x: f64) -> f64 {
        (x - self.x[0]) / (self.x[1] - self.x[0]) * (self.w - 1.0)
    }

    fn dot_x(&self, x: f64) -> i64 {
        self.px(x).round().clamp(-1e6, 1e6) as i64
    }

    fn y_pos(&self, y: f64) -> f64 {
        (self.y[1] - y) / (self.y[1] - self.y[0]) * (self.h - 1.0)
    }

    fn py(&self, y: f64) -> i64 {
        // Far off the graph the slope no longer shows; stay a short walk away.
        self.y_pos(y).round().clamp(-4.0 * self.h, 5.0 * self.h) as i64
    }
}

/// Paints `values` as a line: min-max spans when dense, segments when not. NaN
/// never connects.
fn paint_line(d: &mut Dots, m: &Map, t: &DenseTrace, values: &[f64]) {
    let (n, points) = line_points(t, values, m.x);
    if n == 0 {
        return;
    }
    let per_col = n as f64 / m.w;
    if per_col <= 1.0 {
        let mut prev: Option<(i64, i64)> = None;
        for (i, x, v) in points {
            if !v.is_finite() {
                prev = None;
                continue;
            }
            let p = (m.dot_x(x), m.py(v));
            if let Some(q) = prev {
                d.line(q, p);
            }
            let finite =
                |k: Option<usize>| k.and_then(|k| values.get(k)).is_some_and(|x| x.is_finite());
            if !finite(i.checked_sub(1)) && !finite(Some(i + 1)) {
                lone_mark(d, p.0, p.1);
            } else if per_col * DOTS_FROM < 1.0 {
                d.column(p.0, p.1 - 1, p.1 + 1);
            } else {
                d.set(p.0, p.1);
            }
            prev = Some(p);
        }
        return;
    }
    // Dense: walk the samples once, one span per dot column.
    let mut col: Option<(i64, f64, f64, f64, bool)> = None; // x, min, max, last, joined
    let mut prev_end: Option<(i64, i64)> = None;
    let mut flush = |d: &mut Dots, c: (i64, f64, f64, f64, bool), next_joined: bool| {
        let (x, lo, hi, last, joined) = c;
        if let (Some(q), true) = (prev_end, joined) {
            d.line(q, (x, m.py(lo.max(q_value(q, m)).min(hi))));
        }
        d.column(x, m.py(lo), m.py(hi));
        if !joined && !next_joined {
            lone_mark(d, x, m.py(last));
        }
        prev_end = Some((x, m.py(last)));
    };
    let mut after_gap = true;
    for (_, x, v) in points {
        if !v.is_finite() {
            after_gap = true;
            continue;
        }
        let x = m.dot_x(x);
        match &mut col {
            Some(c) if c.0 == x && !after_gap => {
                c.1 = c.1.min(v);
                c.2 = c.2.max(v);
                c.3 = v;
            }
            _ => {
                if let Some(c) = col.take() {
                    flush(d, c, !after_gap);
                }
                col = Some((x, v, v, v, !after_gap));
            }
        }
        after_gap = false;
    }
    if let Some(c) = col {
        flush(d, c, false);
    }
}

/// A sample with a gap on both sides has no line to be seen by: one dot among
/// 30000 turns of gaps would be lost.
fn lone_mark(d: &mut Dots, x: i64, y: i64) {
    d.column(x, y - 1, y + 1);
    d.column(x + 1, y - 1, y + 1);
}

/// The data value at a painted point's row.
fn q_value(q: (i64, i64), m: &Map) -> f64 {
    m.y[1] - q.1 as f64 / (m.h - 1.0) * (m.y[1] - m.y[0])
}

/// Paints `values` as bars from zero: one dot column per sample or per dot
/// column, whichever is coarser, up to its largest magnitude.
fn paint_bars(d: &mut Dots, m: &Map, t: &DenseTrace) {
    let values = t.values;
    let (a, b) = t.span(m.x, values.len());
    let base = m.py(0.0_f64.clamp(m.y[0], m.y[1]));
    // Sparse samples get wider bars: a BPM's bar should be seen, not hunted for.
    let half = ((m.w / (b - a).max(1) as f64 / 4.0) as i64).clamp(0, 3);
    let draw = |d: &mut Dots, c: i64, top: f64| {
        for k in c - half..=c + half {
            d.column(k, base, m.py(top));
        }
    };
    let (mut cur, mut top): (Option<i64>, f64) = (None, f64::NAN);
    for (i, v) in values.iter().enumerate().take(b).skip(a) {
        if !v.is_finite() {
            continue;
        }
        let x = m.dot_x(t.x_at(i));
        if cur != Some(x) {
            if let Some(c) = cur {
                draw(d, c, top);
            }
            cur = Some(x);
            top = *v;
        } else if v.abs() > top.abs() {
            top = *v;
        }
    }
    if let Some(c) = cur {
        draw(d, c, top);
    }
}

/// Pixel position of a sample on a [`Map`] whose `w`/`h` are pixels.
fn px_at(m: &Map, x: f64, v: f64) -> (f32, f32) {
    // The axis endpoints are the centers of the first and last pixels.
    let x = m.px(x) + 0.5;
    let y = m.y_pos(v) + 0.5;
    (
        x.clamp(-1e6, 1e6) as f32,
        y.clamp(-4.0 * m.h, 5.0 * m.h) as f32,
    )
}

/// A line in pixels: segments when sparse, one min-max span per pixel column
/// when dense. NaN never connects.
fn px_line(c: &mut tui_gfx::Canvas, m: &Map, t: &DenseTrace, values: &[f64], color: Color, s: f32) {
    use tui_gfx::paint::Rgba;
    let (n, points) = line_points(t, values, m.x);
    if n == 0 {
        return;
    }
    let col = Rgba::of(color, 1.0);
    let width = 1.5 * s;
    let per_px = n as f64 / m.w;
    if per_px <= 1.0 {
        let mut run: Vec<(f32, f32)> = Vec::new();
        let end = |c: &mut tui_gfx::Canvas, run: &mut Vec<(f32, f32)>| {
            match run.len() {
                0 => {}
                1 => c.dot(run[0].0, run[0].1, 1.5 * s, col),
                _ => c.polyline(run, col, width, None),
            }
            run.clear();
        };
        for (_, x, v) in points {
            if v.is_finite() {
                run.push(px_at(m, x, v));
            } else {
                end(c, &mut run);
            }
        }
        end(c, &mut run);
        return;
    }
    // Dense: bucket by pixel column.
    let mut spans: Vec<(f32, f32, f32)> = Vec::new(); // x, lo, hi (pixel y)
    let mut cur: Option<(i64, f32, f32)> = None;
    let mut gap_before = Vec::new(); // spans after a NaN do not join the one before
    let mut gap = true;
    for (_, x, v) in points {
        if !v.is_finite() {
            gap = true;
            continue;
        }
        let (x, y) = px_at(m, x, v);
        let xi = x.floor() as i64;
        match &mut cur {
            Some(k) if k.0 == xi && !gap => {
                k.1 = k.1.min(y);
                k.2 = k.2.max(y);
            }
            _ => {
                if let Some(k) = cur.take() {
                    spans.push((k.0 as f32 + 0.5, k.1, k.2));
                }
                gap_before.push(gap);
                cur = Some((xi, y, y));
            }
        }
        gap = false;
    }
    if let Some(k) = cur {
        spans.push((k.0 as f32 + 0.5, k.1, k.2));
    }
    let rects: Vec<(f32, f32, f32, f32)> = spans
        .iter()
        .map(|&(x, lo, hi)| (x - 0.5, lo, 1.0 * s.max(1.0), (hi - lo).max(1.5 * s)))
        .collect();
    c.rects(&rects, col);
    let mut run: Vec<(f32, f32)> = Vec::new();
    for (k, &(x, lo, hi)) in spans.iter().enumerate() {
        if gap_before.get(k).copied().unwrap_or(true) && run.len() > 1 {
            c.polyline(&run, col, width, None);
            run.clear();
        } else if gap_before.get(k).copied().unwrap_or(true) {
            run.clear();
        }
        run.push((x, (lo + hi) / 2.0));
    }
    if run.len() > 1 {
        c.polyline(&run, col, width, None);
    }
}

/// Bars from zero in pixels: the largest magnitude per pixel column.
fn px_bars(c: &mut tui_gfx::Canvas, m: &Map, t: &DenseTrace) {
    let values = t.values;
    let (a, b) = t.span(m.x, values.len());
    if a >= b {
        return;
    }
    let base = px_at(m, m.x[0], 0.0_f64.clamp(m.y[0], m.y[1])).1;
    let bar_w = ((m.w / (b - a) as f64) * 0.7).clamp(1.0, 12.0) as f32;
    let mut rects: Vec<(f32, f32, f32, f32)> = Vec::new();
    let mut cur: Option<(i64, f32, f32)> = None; // pixel column, x, farthest y
    let mut push = |k: Option<(i64, f32, f32)>| {
        if let Some((_, x, y)) = k {
            rects.push((
                x - bar_w / 2.0,
                y.min(base),
                bar_w,
                (y - base).abs().max(1.0),
            ));
        }
    };
    for (i, v) in values.iter().enumerate().take(b).skip(a) {
        if !v.is_finite() {
            continue;
        }
        let (x, y) = px_at(m, t.x_at(i), *v);
        let xi = x.floor() as i64;
        match &mut cur {
            Some(k) if k.0 == xi => {
                if (y - base).abs() > (k.2 - base).abs() {
                    k.2 = y;
                }
            }
            _ => {
                push(cur.take());
                cur = Some((xi, x, y));
            }
        }
    }
    push(cur);
    c.rects(&rects, tui_gfx::paint::Rgba::of(t.color, 1.0));
}

/// What a mouse event did to a plot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlotEvent {
    None,
    /// Hover, pan or zoom: redraw.
    Changed,
    /// A click with no drag, at this x in data units.
    Clicked(f64),
    /// A click on the title row.
    Title,
    /// A click on a y axis's labels or its `auto`/`set` tag.
    Axis(AxisSide),
}

/// Per-plot interaction state.
#[derive(Default)]
pub struct DensePlotState {
    pub vp: Viewport,
    hover: Option<(u16, u16)>,
    area: Rect,
    graph: Rect,
    x_now: [f64; 2],
    y_now: [f64; 2],
    x_auto: [f64; 2],
    y_axis: AxisHold,
    y2_axis: AxisHold,
    /// A trace uses the right axis (drawn last frame).
    has_right: bool,
    /// The `y …` and `int …` tags on the bottom border.
    tag_left: Rect,
    tag_right: Rect,
    pressed: Option<(u16, u16)>,
    dragged: bool,
    last_click: Option<Instant>,
    /// Draw traces as pixels when the terminal shows kitty graphics; off by
    /// default, and without kitty the braille path is used either way.
    pub pixels: bool,
}

impl DensePlotState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Opts this plot in to pixel rendering (kitty graphics terminals only).
    pub fn with_pixels(mut self, on: bool) -> Self {
        self.pixels = on;
        self
    }

    /// Forgets where it was drawn, before a frame: until it is drawn again
    /// it takes no click, no hover and no `e`.
    pub fn forget_area(&mut self) {
        self.area = Rect::default();
        self.graph = Rect::default();
        self.tag_left = Rect::default();
        self.tag_right = Rect::default();
    }

    /// It was drawn since the last [`Self::forget_area`].
    pub fn drawn(&self) -> bool {
        !self.area.is_empty()
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        let a = self.area;
        col >= a.x && col < a.x + a.width && row >= a.y && row < a.y + a.height
    }

    /// The x window on screen after the last render.
    pub fn x_now(&self) -> [f64; 2] {
        self.x_now
    }

    /// The y window on screen after the last render.
    pub fn y_now(&self) -> [f64; 2] {
        self.y_now
    }

    pub fn pin_y(&mut self, lo: f64, hi: f64) {
        let _ = self.y_axis.set(lo, hi); // an invalid range is ignored
        self.vp.set_y(None);
    }

    /// Drops a vertical pan, so the y axis shows what it resolves to.
    pub fn release_y(&mut self) {
        self.vp.set_y(None);
    }

    pub fn y_pinned(&self) -> bool {
        self.y_axis.is_set()
    }

    /// Zoom off and both axes back to auto.
    pub fn reset(&mut self) {
        self.vp.reset();
        self.y_axis.auto();
        self.y2_axis.auto();
    }

    /// Refits each auto axis once to the data on screen; a set range and the
    /// zoom are kept.
    pub fn refit(&mut self) {
        for a in [&mut self.y_axis, &mut self.y2_axis] {
            if !a.is_set() {
                a.fit();
            }
        }
    }

    pub fn axis(&self, side: AxisSide) -> &AxisHold {
        match side {
            AxisSide::Left => &self.y_axis,
            AxisSide::Right => &self.y2_axis,
        }
    }

    pub fn axis_mut(&mut self, side: AxisSide) -> &mut AxisHold {
        match side {
            AxisSide::Left => &mut self.y_axis,
            AxisSide::Right => &mut self.y2_axis,
        }
    }

    /// The y axis whose labels or tag are under `(col, row)`.
    fn axis_at(&self, col: u16, row: u16) -> Option<AxisSide> {
        let within =
            |r: Rect| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height;
        let (a, g) = (self.area, self.graph);
        if g.width == 0 {
            return None;
        }
        let rows = |x: u16, w: u16| Rect::new(x, g.y, w, g.height);
        if within(self.tag_left) || within(rows(a.x + 1, g.x.saturating_sub(a.x + 1))) {
            return Some(AxisSide::Left);
        }
        let right_x = g.x + g.width;
        let right_w = (a.x + a.width).saturating_sub(1 + right_x);
        if self.has_right && (within(self.tag_right) || within(rows(right_x, right_w))) {
            return Some(AxisSide::Right);
        }
        None
    }

    /// Keeps the x window inside the data: never panned off it, and a window
    /// wider than the data is the data.
    fn clamp_x(&mut self) {
        let Some(x) = self.vp.x_override() else {
            return;
        };
        let a = self.x_auto;
        let span = x[1] - x[0];
        if span >= a[1] - a[0] {
            self.vp.set_x(None);
        } else if x[0] < a[0] {
            self.vp.set_x(Some([a[0], a[0] + span]));
        } else if x[1] > a[1] {
            self.vp.set_x(Some([a[1] - span, a[1]]));
        }
    }

    pub fn on_mouse(&mut self, me: &MouseEvent, pan_y: bool) -> PlotEvent {
        let inside = self.contains(me.column, me.row);
        let g = self.graph;
        let on_graph = g.width > 0
            && me.column >= g.x
            && me.column < g.x + g.width
            && me.row >= g.y
            && me.row <= g.y + g.height;
        match me.kind {
            MouseEventKind::Moved => {
                let next = (on_graph && me.row < g.y + g.height).then_some((me.column, me.row));
                let changed = next != self.hover;
                self.hover = next;
                if changed {
                    PlotEvent::Changed
                } else {
                    PlotEvent::None
                }
            }
            MouseEventKind::Down(MouseButton::Left) if inside => {
                if me.row == self.area.y {
                    return PlotEvent::Title;
                }
                if let Some(side) = self.axis_at(me.column, me.row) {
                    return PlotEvent::Axis(side);
                }
                if !on_graph {
                    return PlotEvent::None;
                }
                let now = Instant::now();
                if self
                    .last_click
                    .is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK)
                {
                    self.last_click = None;
                    self.pressed = None;
                    self.reset();
                    return PlotEvent::Changed;
                }
                self.last_click = Some(now);
                self.pressed = Some((me.column, me.row));
                self.dragged = false;
                self.vp
                    .drag_start(me.column, me.row, self.x_now, self.y_now);
                PlotEvent::None
            }
            MouseEventKind::Drag(MouseButton::Left) if self.vp.is_dragging() => {
                self.dragged = true;
                self.last_click = None;
                // A set axis is shown exactly as set: a drag pans x only.
                let pan_y = pan_y && !self.y_axis.is_set();
                self.vp.drag_to(me.column, me.row, true, pan_y);
                self.clamp_x();
                PlotEvent::Changed
            }
            MouseEventKind::Up(MouseButton::Left) if self.pressed.is_some() => {
                self.vp.drag_end();
                self.pressed = None;
                if self.dragged || g.width < 2 {
                    return PlotEvent::Changed;
                }
                let frac = f64::from(me.column.saturating_sub(g.x)) / f64::from(g.width - 1);
                PlotEvent::Clicked(
                    self.x_now[0] + frac.clamp(0.0, 1.0) * (self.x_now[1] - self.x_now[0]),
                )
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if on_graph => {
                let f = if me.kind == MouseEventKind::ScrollUp {
                    0.8
                } else {
                    1.25
                };
                self.vp
                    .zoom(f, me.column, me.row, self.x_now, self.y_now, true, false);
                self.clamp_x();
                PlotEvent::Changed
            }
            _ => PlotEvent::None,
        }
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect, plot: &DensePlot) {
        let highlight_x = plot.highlight.and_then(|i| {
            plot.traces
                .iter()
                .filter(|t| t.kind == Kind::Line && t.axis == YAxis::Left && i < t.values.len())
                .map(|t| t.x_at(i))
                .find(|x| x.is_finite())
        });
        self.render_with_highlight_x(frame, area, plot, highlight_x);
    }

    /// Draw the selection at a data coordinate shared by traces with different
    /// sample grids (for example the two planes' window center turns).
    pub fn render_with_highlight_x(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        plot: &DensePlot,
        highlight_x: Option<f64>,
    ) {
        self.area = area;
        self.x_auto = plot.x_auto;
        let x = self.vp.x_bounds(plot.x_auto);
        let x = if x[1] > x[0] { x } else { [x[0], x[0] + 1.0] };
        let y = self
            .y_axis
            .resolve(visible_range(&plot.traces, YAxis::Left, x));
        // A set axis is shown exactly as set: an earlier pan is dropped.
        let y = if self.y_axis.is_set() {
            self.vp.set_y(None);
            y
        } else {
            self.vp.y_bounds(y)
        };
        // The right axis holds the real intensity range, set or auto (a held
        // one stays through a gap). Its bars keep to the lower half, so
        // position reads over them: drawn on twice the range, the range's top
        // at mid height, where its label is.
        self.has_right = plot.traces.iter().any(|t| t.axis == YAxis::Right);
        let r_data = visible_range(&plot.traces, YAxis::Right, x);
        let y2 = (self.has_right && (r_data.is_some() || self.y2_axis.range().is_some()))
            .then(|| self.y2_axis.resolve(r_data));
        let y2_draw = y2.map(|r| [r[0], r[0] + (r[1] - r[0]) * 2.0]);
        self.x_now = x;
        self.y_now = y;

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme::DIM))
            .style(Style::default().bg(theme::PLOT_BG))
            .title(self.title(plot));
        frame.render_widget(block, area);
        self.tag_left = Rect::default();
        self.tag_right = Rect::default();
        if area.width < 12 || area.height < 4 {
            self.graph = Rect::default();
            return;
        }
        self.draw_tags(frame, area);

        let mid = (y[0] + y[1]) / 2.0;
        let step = (y[1] - y[0]) / 2.0;
        let labels = [
            fmt_tick(y[1], step),
            fmt_tick(mid, step),
            fmt_tick(y[0], step),
        ];
        let ylw = labels.iter().map(|s| s.chars().count()).max().unwrap_or(1) as u16;
        let y2_labels = y2.map(|r| [fmt_value(r[1]), fmt_value(r[0])]);
        let y2w = y2_labels.as_ref().map_or(0, |l| {
            l.iter().map(|s| s.chars().count()).max().unwrap_or(0) as u16 + 1
        });
        let g = Rect {
            x: area.x + 1 + ylw,
            y: area.y + 1,
            width: area.width.saturating_sub(2 + ylw + y2w),
            height: area.height.saturating_sub(3),
        };
        self.graph = g;
        self.vp.set_area(g);
        if g.width < 2 || g.height == 0 {
            return;
        }

        let label_fg = Style::default().fg(plot.scale_color.unwrap_or(theme::FG));
        let rows = [g.y, g.y + g.height / 2, g.y + g.height - 1];
        let buf = frame.buffer_mut();
        for (l, r) in labels.iter().zip(rows) {
            buf.set_string(
                area.x + 1,
                r,
                format!("{l:>w$}", w = usize::from(ylw)),
                label_fg,
            );
        }
        if let Some(l) = &y2_labels {
            let at = g.x + g.width + 1;
            let dim = Style::default().fg(theme::DIM);
            buf.set_string(at, rows[1], &l[0], dim);
            buf.set_string(at, rows[2], &l[1], dim);
        }
        let ticks = self.x_ticks(plot, g, x);
        self.draw_grid(frame, g, &ticks, rows);
        self.draw_x_labels(frame, g, &ticks);

        let map = Map {
            x,
            y,
            w: f64::from(g.width) * 2.0,
            h: f64::from(g.height) * 4.0,
        };
        let map2 = y2_draw.map(|r| Map {
            x,
            y: r,
            w: map.w,
            h: map.h,
        });
        let pixels = self.pixels && tui_gfx::kitty();
        if pixels {
            self.paint_pixels(plot, g, &map, map2.as_ref());
        } else {
            // Bars lowest, then ghosts, then the lines, then the highlight.
            for pass in [Kind::Bars, Kind::Line] {
                for t in plot.traces.iter().filter(|t| t.kind == pass) {
                    let m = match (t.axis, &map2) {
                        (YAxis::Right, Some(m2)) => m2,
                        _ => &map,
                    };
                    let depth = t.ghosts.len();
                    for (i, ghost) in t.ghosts.iter().enumerate() {
                        let mut d = Dots::new(g);
                        paint_line(&mut d, m, t, ghost);
                        let keep = crate::widgets::plot::ghost_keep(depth - 1 - i, depth);
                        d.flush(frame, g, fade(t.color, keep));
                    }
                    let mut d = Dots::new(g);
                    match t.kind {
                        Kind::Line => paint_line(&mut d, m, t, t.values),
                        Kind::Bars => paint_bars(&mut d, m, t),
                    }
                    d.flush(frame, g, t.color);
                }
            }
        }
        if let Some(x) = highlight_x {
            self.draw_highlight(frame, &map, g, x);
        }
        if let Some((cx, cy)) = self.hover {
            self.draw_crosshair(frame, plot, g, x, cx, cy);
        }
        if pixels {
            // The picture sits under cell backgrounds: let it show.
            let buf = frame.buffer_mut();
            for yy in g.y..g.y + g.height {
                for xx in g.x..g.x + g.width {
                    if let Some(c) = buf.cell_mut((xx, yy)) {
                        if c.bg == theme::PLOT_BG {
                            c.set_bg(Color::Reset);
                        }
                    }
                }
            }
        }
    }

    /// `y auto`/`y set` at the left of the bottom border, `int …` at its right.
    fn draw_tags(&mut self, frame: &mut Frame, area: Rect) {
        let row = area.y + area.height - 1;
        let style =
            |a: &AxisHold| Style::default().fg(if a.is_set() { theme::WARN } else { theme::FG });
        let buf = frame.buffer_mut();
        let left = format!("y {}", self.y_axis.tag());
        let lw = left.chars().count() as u16;
        let x0 = area.x + 1;
        buf.set_string(x0, row, &left, style(&self.y_axis));
        self.tag_left = Rect::new(x0, row, lw, 1);
        if !self.has_right {
            return;
        }
        let right = format!("int {}", self.y2_axis.tag());
        let rw = right.chars().count() as u16;
        let start = (area.x + area.width - 1).saturating_sub(rw);
        if start > x0 + lw {
            buf.set_string(start, row, &right, style(&self.y2_axis));
            self.tag_right = Rect::new(start, row, rw, 1);
        }
    }

    /// Draws every trace into one pixmap over the graph cells and places it.
    fn paint_pixels(&self, plot: &DensePlot, g: Rect, map: &Map, map2: Option<&Map>) {
        let (pw, ph) = tui_gfx::canvas_px(g);
        let Some(mut c) = tui_gfx::Canvas::new(pw, ph) else {
            return;
        };
        let bg = tui_gfx::paint::Rgba::of(theme::PLOT_BG, 1.0);
        c.fill(bg);
        let s = tui_gfx::scale();
        let (w, h) = (pw as f64, ph as f64);
        for pass in [Kind::Bars, Kind::Line] {
            for t in plot.traces.iter().filter(|t| t.kind == pass) {
                let m = match (t.axis, map2) {
                    (YAxis::Right, Some(m2)) => m2,
                    _ => map,
                };
                let m = Map {
                    x: m.x,
                    y: m.y,
                    w,
                    h,
                };
                let depth = t.ghosts.len();
                for (i, ghost) in t.ghosts.iter().enumerate() {
                    let keep = crate::widgets::plot::ghost_keep(depth - 1 - i, depth);
                    px_line(&mut c, &m, t, ghost, fade(t.color, keep), s);
                }
                match t.kind {
                    Kind::Line => px_line(&mut c, &m, t, t.values, t.color, s),
                    Kind::Bars => px_bars(&mut c, &m, t),
                }
            }
        }
        tui_gfx::place(g, c.pm);
    }

    fn title(&self, plot: &DensePlot) -> Line<'static> {
        let dim = Style::default().fg(theme::DIM);
        let mut spans = vec![Span::styled(
            format!(" {} ", plot.title),
            Style::default().fg(plot.title_color),
        )];
        // A set axis says so on the bottom border (`y set`).
        if self.vp.y_override().is_some() {
            spans.push(Span::styled("[y moved] ", Style::default().fg(theme::WARN)));
        }
        for t in plot.traces.iter().filter(|t| t.chip) {
            spans.push(Span::styled(" \u{b7} ", dim));
            spans.push(Span::styled(t.label.clone(), Style::default().fg(t.color)));
        }
        for (b, c) in &plot.badges {
            spans.push(Span::styled(" \u{b7} ", dim));
            spans.push(Span::styled(b.clone(), Style::default().fg(*c)));
        }
        spans.push(Span::raw(" "));
        Line::from(spans)
    }

    /// `(column offset, text, colour)` of each x label.
    fn x_ticks(&self, plot: &DensePlot, g: Rect, x: [f64; 2]) -> Vec<(u16, String, Option<Color>)> {
        let col = |v: f64| {
            ((v - x[0]) / (x[1] - x[0]) * f64::from(g.width - 1))
                .round()
                .max(0.0) as u16
        };
        match &plot.x_axis {
            XAxis::Index => index_ticks(x, g.width)
                .into_iter()
                .map(|v| (col(v as f64), v.to_string(), None))
                .collect(),
            XAxis::Tune => tune_ticks(x, g.width)
                .into_iter()
                .map(|(v, s)| (col(v), s, None))
                .collect(),
            XAxis::Names { names, colors, .. } => {
                let (a, b) = (
                    x[0].ceil().max(0.0) as usize,
                    (x[1].floor().max(0.0) as usize) + 1,
                );
                let b = b.min(names.len());
                if a >= b {
                    return Vec::new();
                }
                let width = names[a..b]
                    .iter()
                    .map(|n| n.chars().count())
                    .max()
                    .unwrap_or(1)
                    + 1;
                let room = (usize::from(g.width) / width).max(1);
                let stride = (b - a).div_ceil(room).max(1);
                (a..b)
                    .step_by(stride)
                    .map(|i| {
                        (
                            col(i as f64),
                            names[i].clone(),
                            colors.get(i).copied().flatten(),
                        )
                    })
                    .collect()
            }
        }
    }

    fn draw_grid(
        &self,
        frame: &mut Frame,
        g: Rect,
        ticks: &[(u16, String, Option<Color>)],
        rows: [u16; 3],
    ) {
        let style = Style::default().fg(theme::GRID).bg(theme::PLOT_BG);
        let buf = frame.buffer_mut();
        for (c, _, _) in ticks {
            for y in (g.y..g.y + g.height).step_by(2) {
                if let Some(cell) = buf.cell_mut((g.x + c, y)) {
                    cell.set_char('\u{2502}').set_style(style);
                }
            }
        }
        for r in rows {
            for x in g.x..g.x + g.width {
                if let Some(cell) = buf.cell_mut((x, r)) {
                    if cell.symbol() == " " {
                        cell.set_char('\u{2500}').set_style(style);
                    }
                }
            }
        }
    }

    fn draw_x_labels(&self, frame: &mut Frame, g: Rect, ticks: &[(u16, String, Option<Color>)]) {
        let row = g.y + g.height;
        let buf = frame.buffer_mut();
        let mut next_free = g.x;
        for (c, text, color) in ticks {
            let w = text.chars().count() as u16;
            let start = (g.x + c)
                .saturating_sub(w / 2)
                .max(g.x)
                .min((g.x + g.width).saturating_sub(w));
            if start < next_free {
                continue;
            }
            buf.set_string(
                start,
                row,
                text,
                Style::default().fg(color.unwrap_or(theme::DIM)),
            );
            next_free = start + w + 1;
        }
    }

    fn draw_highlight(&self, frame: &mut Frame, map: &Map, g: Rect, x: f64) {
        if !(map.x[0]..=map.x[1]).contains(&x) {
            return;
        }
        let col = g.x + (map.dot_x(x) / 2) as u16;
        let style = Style::default().fg(theme::ACCENT).bg(theme::PLOT_BG);
        let buf = frame.buffer_mut();
        for y in g.y..g.y + g.height {
            if let Some(c) = buf.cell_mut((col, y)) {
                if c.symbol() == " " || c.symbol() == "\u{2500}" || c.symbol() == "\u{2502}" {
                    c.set_char('\u{2502}').set_style(style);
                }
            }
        }
    }

    fn draw_crosshair(
        &self,
        frame: &mut Frame,
        plot: &DensePlot,
        g: Rect,
        x: [f64; 2],
        cx: u16,
        cy: u16,
    ) {
        let frac = f64::from(cx.saturating_sub(g.x)) / f64::from(g.width.saturating_sub(1).max(1));
        let data_x = x[0] + frac.clamp(0.0, 1.0) * (x[1] - x[0]);
        let dim = Style::default().fg(theme::DIM);
        let right = g.x + g.width;
        let rows: Vec<(String, Color)> = plot
            .traces
            .iter()
            .filter(|t| t.chip)
            .filter_map(|t| {
                let i = t.nearest(data_x)?;
                let v = t.values[i];
                let value = if v.is_finite() {
                    format!("{v:.3}{}", t.unit)
                } else {
                    "\u{2014}".to_string()
                };
                let at = match &plot.x_axis {
                    XAxis::Index => format!("turn {}", t.x_at(i)),
                    XAxis::Tune => format!("tune {:.4}", t.x_at(i)),
                    XAxis::Names { names, word, .. } => {
                        format!("{word}{}", names.get(i).map_or("", String::as_str))
                    }
                };
                Some((format!(" {} {at}: {value} ", t.label), t.color))
            })
            .collect();
        let buf = frame.buffer_mut();
        for y in g.y..g.y + g.height {
            if let Some(c) = buf.cell_mut((cx, y)) {
                c.set_char('\u{2502}').set_style(dim);
            }
        }
        for px in g.x..right {
            if let Some(c) = buf.cell_mut((px, cy)) {
                c.set_char('\u{2500}').set_style(dim);
            }
        }
        if let Some(c) = buf.cell_mut((cx, cy)) {
            c.set_char('\u{253c}').set_style(dim);
        }
        let widest = rows
            .iter()
            .map(|(s, _)| s.chars().count())
            .max()
            .unwrap_or(0) as u16;
        let tx = if cx + 1 + widest <= right {
            cx + 1
        } else {
            cx.saturating_sub(widest).max(g.x)
        };
        for (i, (text, color)) in rows.iter().enumerate() {
            let ty = g.y + i as u16;
            if ty >= g.y + g.height {
                break;
            }
            buf.set_string(
                tx,
                ty,
                text,
                Style::default()
                    .fg(theme::INK)
                    .bg(*color)
                    .add_modifier(Modifier::BOLD),
            );
        }
    }
}

/// A one-line plot placeholder for an empty view.
pub fn render_empty(frame: &mut Frame, area: Rect, title: &str, text: &str) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::DIM))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(theme::FG),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(
        Paragraph::new(Span::styled(
            text.to_string(),
            Style::default().fg(theme::DIM),
        ))
        .wrap(ratatui::widgets::Wrap { trim: true }),
        inner,
    );
}

/// `nice_bounds` for callers that size a y window ahead of a render.
pub fn nice(b: [f64; 2]) -> [f64; 2] {
    nice_bounds(b)
}

#[cfg(test)]
#[path = "dense_plot_coords_tests.rs"]
mod coordinate_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn draw(plot: DensePlot, st: &mut DensePlotState, w: u16, h: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| st.render(f, f.area(), &plot)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    pub(super) fn plot<'a>(traces: Vec<DenseTrace<'a>>, n: usize) -> DensePlot<'a> {
        DensePlot {
            title: "t".into(),
            title_color: theme::FG,
            badges: vec![],
            traces,
            x_auto: [0.0, n as f64 - 1.0],
            x_axis: XAxis::Index,
            highlight: None,
            scale_color: None,
        }
    }

    #[test]
    fn index_ticks_are_whole_and_plain_at_any_span() {
        let t = index_ticks([0.0, 29999.0], 100);
        assert!(t.len() >= 3);
        assert!(t.iter().all(|v| (0..=29999).contains(v)));
        assert_eq!(t[0], 0);
        let z = index_ticks([10.2, 13.7], 100);
        assert_eq!(z, vec![11, 12, 13]);
        assert!(
            index_ticks([1.2, 1.8], 100).is_empty(),
            "no whole turn in view"
        );
    }

    #[test]
    fn x_labels_never_use_a_point_or_an_exponent() {
        let v = vec![1.0; 30000];
        let mut st = DensePlotState::new();
        let rows = draw(
            plot(vec![DenseTrace::line("HP101", theme::ACCENT, &v)], 30000),
            &mut st,
            120,
            12,
        );
        let labels = &rows[10];
        assert!(labels.contains("10000"), "{labels}");
        assert!(!labels.contains('e') && !labels.contains('.'), "{labels}");
    }

    #[test]
    fn tune_ticks_get_more_decimals_when_zoomed() {
        let wide = tune_ticks([0.0, 0.5], 100);
        assert_eq!(wide[0].1, "0.00");
        assert!(wide.iter().any(|(_, s)| s == "0.50"));
        let close = tune_ticks([0.31, 0.32], 100);
        assert!(close.iter().all(|(v, _)| *v >= 0.31 && *v <= 0.32));
        assert!(close[0].1.len() >= 5, "{:?}", close[0]);
    }

    #[test]
    fn a_nan_gap_breaks_the_line_and_draws_nothing_at_the_origin() {
        let mut v = vec![0.5; 200];
        for x in v.iter_mut().take(150).skip(50) {
            *x = f64::NAN;
        }
        let mut st = DensePlotState::new();
        let rows = draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 200),
            &mut st,
            110,
            12,
        );
        let braille: Vec<usize> = rows
            .iter()
            .map(|r| {
                r.chars()
                    .filter(|c| ('\u{2801}'..='\u{28ff}').contains(c))
                    .count()
            })
            .collect();
        let total: usize = braille.iter().sum();
        assert!(
            total > 0 && total < 70,
            "half the width is a gap: {total} of ~100"
        );
    }

    #[test]
    fn an_all_nan_trace_draws_no_dots() {
        let v = vec![f64::NAN; 1000];
        let mut st = DensePlotState::new();
        let rows = draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 1000),
            &mut st,
            80,
            10,
        );
        assert!(!rows
            .concat()
            .chars()
            .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)));
    }

    #[test]
    fn dense_spikes_survive_decimation() {
        let mut v = vec![0.0; 30000];
        v[12345] = 10.0;
        let mut st = DensePlotState::new();
        // The range the fit gave before auto had headroom: the spike's own top.
        st.axis_mut(AxisSide::Left).set(0.0, 10.0).unwrap();
        let rows = draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 30000),
            &mut st,
            100,
            14,
        );
        // The spike climbs to the top row of the graph.
        assert!(
            rows[1]
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)),
            "{}",
            rows[1]
        );
        // On auto, headroom sits above it, but the spike still reaches the
        // top quarter of the graph (rows 1..=11 here).
        let mut auto = DensePlotState::new();
        let rows = draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 30000),
            &mut auto,
            100,
            14,
        );
        assert!(!auto.y_pinned());
        assert!(
            rows[1..=3]
                .iter()
                .any(|r| r.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))),
            "{:?} {:?}",
            auto.y_now(),
            &rows[1..=3]
        );
    }

    #[test]
    fn a_lone_beam_turn_among_30000_can_be_seen() {
        let mut v = vec![f64::NAN; 30000];
        // Two inside the y range, and one at each edge, where a mark is clipped.
        v[12345] = 0.5;
        v[20000] = -0.5;
        v[5000] = 1.0;
        v[6000] = -1.0;
        let mut st = DensePlotState::new();
        let rows = draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 30000),
            &mut st,
            100,
            14,
        );
        let dots: u32 = rows
            .concat()
            .chars()
            .filter(|c| ('\u{2801}'..='\u{28ff}').contains(c))
            .map(|c| (c as u32 - 0x2800).count_ones())
            .sum();
        assert!(dots >= 20, "four turns, each several dots: {dots}");
    }

    #[test]
    fn the_crosshair_reads_a_whole_turn_and_a_dash_at_a_gap() {
        use crossterm::event::KeyModifiers;
        let mut v = vec![1.5; 1000];
        for x in v.iter_mut().skip(500) {
            *x = f64::NAN;
        }
        let mut st = DensePlotState::new();
        let draw_it = |st: &mut DensePlotState, v: &[f64]| {
            draw(
                plot(
                    vec![DenseTrace::line("HP101", theme::ACCENT, v).unit(" mm")],
                    1000,
                ),
                st,
                100,
                14,
            )
        };
        draw_it(&mut st, &v);
        let g = st.graph;
        let hover = |st: &mut DensePlotState, column: u16| {
            st.on_mouse(
                &MouseEvent {
                    kind: MouseEventKind::Moved,
                    column,
                    row: g.y + 5,
                    modifiers: KeyModifiers::NONE,
                },
                true,
            );
        };
        hover(&mut st, g.x + g.width / 4);
        let on_data = draw_it(&mut st, &v).join("\n");
        assert!(on_data.contains("1.500 mm"), "{on_data}");
        let at = on_data.find("HP101 turn ").expect("a turn") + "HP101 turn ".len();
        let turn: String = on_data[at..].chars().take_while(|c| *c != ':').collect();
        assert!(turn.parse::<u32>().is_ok(), "a whole number: {turn}");
        hover(&mut st, g.x + g.width * 3 / 4);
        let on_gap = draw_it(&mut st, &v).join("\n");
        assert!(on_gap.contains(": \u{2014}"), "{on_gap}");
    }

    #[test]
    fn bars_stand_on_zero() {
        let v = vec![100.0; 50];
        let mut st = DensePlotState::new();
        // Zero on the bottom row, as the fit gave before auto had headroom.
        st.axis_mut(AxisSide::Left).set(0.0, 100.0).unwrap();
        let rows = draw(
            plot(vec![DenseTrace::bars("i", theme::DIM, &v)], 50),
            &mut st,
            80,
            12,
        );
        assert!(
            rows[9]
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)),
            "bottom row"
        );
        assert!(
            rows[2]
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)),
            "near the top"
        );
        // On auto, zero has headroom under it: the bars start on zero's row,
        // and nothing is drawn below it.
        let mut auto = DensePlotState::new();
        let rows = draw(
            plot(vec![DenseTrace::bars("i", theme::DIM, &v)], 50),
            &mut auto,
            80,
            12,
        );
        let (y, g) = (auto.y_now(), auto.graph);
        assert!(y[0] < 0.0, "{y:?}");
        let dots = f64::from(g.height) * 4.0 - 1.0;
        let zero_row = g.y + ((y[1] / (y[1] - y[0]) * dots).round() as u16) / 4;
        let braille = |r: &String| r.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c));
        assert!(braille(&rows[usize::from(zero_row)]), "zero row {zero_row}");
        for r in zero_row + 1..g.y + g.height {
            assert!(!braille(&rows[usize::from(r)]), "row {r} under zero");
        }
        assert!(braille(&rows[usize::from(g.y + 1)]), "near the top");
    }

    #[test]
    fn drag_pans_both_ways_and_double_click_resets() {
        use crossterm::event::KeyModifiers;
        let v: Vec<f64> = (0..1000).map(|i| f64::from(i % 7)).collect();
        let mut st = DensePlotState::new();
        draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 1000),
            &mut st,
            100,
            20,
        );
        let ev = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        // Zoom in first: a window as wide as the data has nowhere to pan.
        st.on_mouse(&ev(MouseEventKind::ScrollUp, 50, 10), true);
        draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 1000),
            &mut st,
            100,
            20,
        );
        let (x0, y0) = (st.x_now(), st.y_now());
        st.on_mouse(&ev(MouseEventKind::Down(MouseButton::Left), 50, 10), true);
        assert_eq!(
            st.on_mouse(&ev(MouseEventKind::Drag(MouseButton::Left), 40, 13), true),
            PlotEvent::Changed
        );
        st.on_mouse(&ev(MouseEventKind::Up(MouseButton::Left), 40, 13), true);
        draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 1000),
            &mut st,
            100,
            20,
        );
        assert!(st.x_now()[0] > x0[0], "dragged left: later turns");
        assert!(st.y_now()[0] > y0[0], "dragged down: higher values");
        st.on_mouse(&ev(MouseEventKind::Down(MouseButton::Left), 50, 10), true);
        st.on_mouse(&ev(MouseEventKind::Up(MouseButton::Left), 50, 10), true);
        st.on_mouse(&ev(MouseEventKind::Down(MouseButton::Left), 50, 10), true);
        draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 1000),
            &mut st,
            100,
            20,
        );
        assert_eq!(st.x_now(), [0.0, 999.0]);
        assert!(!st.vp.active());
    }

    #[test]
    fn a_click_without_a_drag_reports_where() {
        use crossterm::event::KeyModifiers;
        let v = vec![1.0; 101];
        let mut st = DensePlotState::new();
        draw(
            plot(vec![DenseTrace::line("a", theme::ACCENT, &v)], 101),
            &mut st,
            110,
            20,
        );
        let g = st.graph;
        let ev = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        st.on_mouse(
            &ev(
                MouseEventKind::Down(MouseButton::Left),
                g.x + g.width / 2,
                g.y + 2,
            ),
            true,
        );
        match st.on_mouse(
            &ev(
                MouseEventKind::Up(MouseButton::Left),
                g.x + g.width / 2,
                g.y + 2,
            ),
            true,
        ) {
            PlotEvent::Clicked(x) => assert!((x - 50.0).abs() < 2.0, "{x}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            st.on_mouse(
                &ev(MouseEventKind::Down(MouseButton::Left), g.x + 2, g.y - 1),
                true
            ),
            PlotEvent::Title
        );
    }

    #[test]
    fn panning_stops_at_the_ends_of_the_data() {
        let mut st = DensePlotState::new();
        st.x_auto = [0.0, 100.0];
        st.vp.set_x(Some([-20.0, 30.0]));
        st.clamp_x();
        assert_eq!(st.vp.x_override(), Some([0.0, 50.0]));
        st.vp.set_x(Some([-20.0, 300.0]));
        st.clamp_x();
        assert_eq!(st.vp.x_override(), None);
    }
    /// Held by tests that change or depend on the graphics mode.
    pub(crate) static GFX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn kitty_draw(st: &mut DensePlotState, vals: &[f64]) {
        let mut t = Terminal::new(TestBackend::new(40, 12)).unwrap();
        tui_gfx::begin_frame();
        let p = plot(vec![DenseTrace::line("a", theme::FG, vals)], vals.len());
        t.draw(|f| st.render(f, f.area(), &p)).unwrap();
    }

    #[test]
    fn dense_plot_kitty_places_one_image() {
        let _g = GFX.lock().unwrap_or_else(|e| e.into_inner());
        tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
        tui_gfx::set_rate(tui_gfx::DEFAULT_KBPS);
        tui_gfx::invalidate();
        let vals: Vec<f64> = (0..200).map(|i| (i as f64 / 10.0).sin()).collect();
        let mut st = DensePlotState::new().with_pixels(true);
        kitty_draw(&mut st, &vals);
        assert_eq!(tui_gfx::frame_images().len(), 1, "one placement");
        let mut out = Vec::new();
        tui_gfx::flush(&mut out).unwrap();
        let first = tui_gfx::sent();
        assert!(first[0].0 + first[1].0 >= 1, "sent once");
        kitty_draw(&mut st, &vals);
        assert_eq!(tui_gfx::frame_images().len(), 1, "one placement again");
        let mut out = Vec::new();
        tui_gfx::flush(&mut out).unwrap();
        assert_eq!(tui_gfx::sent(), first, "identical data is not resent");
        // Off by default: the same plot in kitty mode draws braille, no image.
        let mut plain = DensePlotState::new();
        kitty_draw(&mut plain, &vals);
        assert!(tui_gfx::frame_images().is_empty());
        tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    }

    #[test]
    fn dense_plot_pixels_on_text_mode_is_braille() {
        let _g = GFX.lock().unwrap_or_else(|e| e.into_inner());
        tui_gfx::set_mode(tui_gfx::Mode::Text, None);
        let vals: Vec<f64> = (0..200).map(|i| (i as f64 / 10.0).sin()).collect();
        let a = draw(
            plot(vec![DenseTrace::line("a", theme::FG, &vals)], 200),
            &mut DensePlotState::new().with_pixels(true),
            40,
            12,
        );
        let b = draw(
            plot(vec![DenseTrace::line("a", theme::FG, &vals)], 200),
            &mut DensePlotState::new(),
            40,
            12,
        );
        assert_eq!(a, b);
        assert!(a
            .iter()
            .any(|l| l.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))));
    }

    #[test]
    fn dense_plot_text_tier_unchanged() {
        // pixels default to off: every test above runs the braille path.
        assert!(!DensePlotState::new().pixels);
    }

    fn wave(amp: f64) -> Vec<f64> {
        (0..60).map(|i| amp * (i as f64 / 5.0).sin()).collect()
    }

    #[test]
    fn dense_plot_auto_holds_between_pulses() {
        let mut st = DensePlotState::new();
        let mut seen = Vec::new();
        for amp in [1.0, 0.3, 0.9] {
            let v = wave(amp);
            draw(
                plot(vec![DenseTrace::line("a", theme::FG, &v)], 60),
                &mut st,
                60,
                12,
            );
            seen.push(st.y_now());
        }
        assert!(seen.iter().all(|y| *y == seen[0]), "{seen:?}");
        let v = wave(4.0);
        draw(
            plot(vec![DenseTrace::line("a", theme::FG, &v)], 60),
            &mut st,
            60,
            12,
        );
        let y = st.y_now();
        assert!(y[0] <= -4.0 && y[1] >= 4.0, "{y:?}");
    }

    #[test]
    fn refit_keeps_a_set_axis() {
        let mut st = DensePlotState::new();
        st.axis_mut(AxisSide::Left).set(-2.0, 2.0).unwrap();
        st.refit();
        let v = wave(9.0);
        draw(
            plot(vec![DenseTrace::line("a", theme::FG, &v)], 60),
            &mut st,
            60,
            12,
        );
        assert_eq!(st.y_now(), [-2.0, 2.0]);
        assert!(st.y_pinned());
        assert_eq!(st.axis(AxisSide::Left).tag(), "set");
        st.reset();
        assert_eq!(
            st.axis(AxisSide::Left).tag(),
            "auto",
            "reset = both axes auto"
        );
    }

    #[test]
    fn a_set_axis_ignores_a_pan() {
        let v = wave(1.0);
        let mut st = DensePlotState::new();
        let p = || plot(vec![DenseTrace::line("a", theme::FG, &v)], 60);
        draw(p(), &mut st, 60, 12);
        let g = st.graph;
        let ev = |kind, row| MouseEvent {
            kind,
            column: g.x + 5,
            row,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        let drag = |st: &mut DensePlotState| {
            st.on_mouse(&ev(MouseEventKind::Down(MouseButton::Left), g.y + 2), true);
            st.on_mouse(&ev(MouseEventKind::Drag(MouseButton::Left), g.y + 6), true);
            st.on_mouse(&ev(MouseEventKind::Up(MouseButton::Left), g.y + 6), true);
            st.last_click = None;
        };
        drag(&mut st);
        draw(p(), &mut st, 60, 12);
        assert!(st.vp.y_override().is_some(), "panned while on auto");
        st.axis_mut(AxisSide::Left).set(-2.0, 2.0).unwrap();
        draw(p(), &mut st, 60, 12);
        assert_eq!(st.y_now(), [-2.0, 2.0], "pan dropped once set");
        drag(&mut st);
        let rows = draw(p(), &mut st, 60, 12);
        assert_eq!(st.y_now(), [-2.0, 2.0], "a drag does not move a set axis");
        assert!(!rows[0].contains("[y "), "no title tag: {}", rows[0]);
        st.axis_mut(AxisSide::Left).auto();
        draw(p(), &mut st, 60, 12);
        assert!(
            st.vp.y_override().is_none(),
            "no stale pan comes back on auto"
        );
    }

    #[test]
    fn refit_drops_an_auto_range_that_grew() {
        let mut st = DensePlotState::new();
        let big = wave(4.0);
        draw(
            plot(vec![DenseTrace::line("a", theme::FG, &big)], 60),
            &mut st,
            60,
            12,
        );
        let wide = st.y_now();
        let small = wave(0.5);
        draw(
            plot(vec![DenseTrace::line("a", theme::FG, &small)], 60),
            &mut st,
            60,
            12,
        );
        assert_eq!(st.y_now(), wide, "auto never shrinks by itself");
        st.refit();
        draw(
            plot(vec![DenseTrace::line("a", theme::FG, &small)], 60),
            &mut st,
            60,
            12,
        );
        assert!(st.y_now()[1] - st.y_now()[0] < wide[1] - wide[0]);
    }

    fn row_cells(buf: &ratatui::buffer::Buffer, y: u16) -> Vec<String> {
        (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect()
    }

    fn col_of(cells: &[String], needle: &str) -> Option<u16> {
        let n: Vec<String> = needle.chars().map(|c| c.to_string()).collect();
        (0..cells.len().saturating_sub(n.len() - 1))
            .find(|&x| cells[x..x + n.len()] == n[..])
            .map(|x| x as u16)
    }

    fn down(st: &mut DensePlotState, column: u16, row: u16) -> PlotEvent {
        st.on_mouse(
            &MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
            true,
        )
    }

    #[test]
    fn axis_tag_and_gutter_are_targets_at_80x24() {
        let line = wave(1.0);
        let bars: Vec<f64> = (0..60).map(|i| (i % 7) as f64).collect();
        let p = plot(
            vec![
                DenseTrace::bars("int", theme::ORBIT_I, &bars).right(),
                DenseTrace::line("x", theme::ORBIT_H, &line),
            ],
            60,
        );
        let area = Rect::new(0, 6, 80, 12);
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut st = DensePlotState::new();
        t.draw(|f| st.render(f, area, &p)).unwrap();
        let buf = t.backend().buffer().clone();
        let last = area.y + area.height - 1;
        let cells = row_cells(&buf, last);
        assert_eq!(col_of(&cells, "y auto"), Some(area.x + 1), "{cells:?}");
        let ri = col_of(&cells, "int auto").expect("right tag drawn");
        assert_eq!(ri + 8, area.x + area.width - 1, "right-aligned");
        let g = st.graph;
        assert!(g.x > area.x + 1, "there is a left gutter");
        assert_eq!(
            down(&mut st, area.x + 1, g.y + 1),
            PlotEvent::Axis(AxisSide::Left)
        );
        assert_eq!(
            down(&mut st, area.x + 3, last),
            PlotEvent::Axis(AxisSide::Left)
        );
        assert_eq!(
            down(&mut st, ri + 1, last),
            PlotEvent::Axis(AxisSide::Right)
        );
        assert_eq!(
            down(&mut st, g.x + g.width + 1, g.y + 1),
            PlotEvent::Axis(AxisSide::Right)
        );
        assert_eq!(
            down(&mut st, area.x + 40, last),
            PlotEvent::None,
            "plain border"
        );
        // A set axis says so, and the right tag goes when no trace uses it.
        st.axis_mut(AxisSide::Left).set(-3.0, 3.0).unwrap();
        let p = plot(vec![DenseTrace::line("x", theme::ORBIT_H, &line)], 60);
        t.draw(|f| st.render(f, area, &p)).unwrap();
        let cells = row_cells(t.backend().buffer(), last);
        assert_eq!(col_of(&cells, "y set"), Some(area.x + 1));
        assert_eq!(col_of(&cells, "int "), None);
        let g = st.graph;
        assert_eq!(
            down(&mut st, area.x + area.width - 3, last),
            PlotEvent::None
        );
        assert_ne!(
            down(&mut st, g.x + g.width, g.y + 1),
            PlotEvent::Axis(AxisSide::Right)
        );
    }

    #[test]
    fn a_right_axis_holds_through_a_pulse_with_no_bars() {
        let line = wave(1.0);
        let bars: Vec<f64> = (0..60).map(|i| (i % 7) as f64).collect();
        let none = vec![f64::NAN; 60];
        let mut st = DensePlotState::new();
        let draw_bars = |st: &mut DensePlotState, b: &[f64]| {
            let p = plot(
                vec![
                    DenseTrace::bars("int", theme::ORBIT_I, b).right(),
                    DenseTrace::line("x", theme::ORBIT_H, &line),
                ],
                60,
            );
            draw(p, st, 80, 12)
        };
        draw_bars(&mut st, &bars);
        let held = st.axis(AxisSide::Right).range();
        assert!(held.is_some());
        draw_bars(&mut st, &none);
        assert_eq!(st.axis(AxisSide::Right).range(), held);
    }

    /// Rows of the graph holding a cell in `color`, top down.
    fn rows_in(buf: &ratatui::buffer::Buffer, g: Rect, color: Color) -> Vec<u16> {
        (g.y..g.y + g.height)
            .filter(|&y| (g.x..g.x + g.width).any(|x| buf[(x, y)].fg == color))
            .collect()
    }

    #[test]
    fn the_right_axis_takes_real_intensity_and_keeps_bars_low() {
        let bars = vec![3000.0; 60];
        let p = plot(
            vec![DenseTrace::bars("int", theme::ORBIT_I, &bars).right()],
            60,
        );
        let mut t = Terminal::new(TestBackend::new(60, 22)).unwrap();
        let mut st = DensePlotState::new();
        t.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let auto = st.axis(AxisSide::Right).range().unwrap();
        assert!(
            auto[1] >= 3000.0 && auto[1] < 4500.0,
            "the real range, not doubled: {auto:?}"
        );
        st.axis_mut(AxisSide::Right).set(0.0, 3000.0).unwrap();
        t.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let buf = t.backend().buffer().clone();
        let g = st.graph;
        let mid = g.y + g.height / 2;
        let top = rows_in(&buf, g, theme::ORBIT_I)[0];
        assert!(
            top + 1 >= mid && top <= mid + 1,
            "3000 at mid height: {top} vs {mid}"
        );
        let cells = row_cells(&buf, mid);
        assert!(
            col_of(&cells, "3000.00").is_some(),
            "its label at mid height: {cells:?}"
        );
        let cells = row_cells(&buf, g.y);
        assert!(
            col_of(&cells, "6000").is_none(),
            "no doubled label: {cells:?}"
        );
    }

    #[test]
    fn axis_tags_in_kitty_mode() {
        let _g = crate::test_env::gfx();
        tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
        tui_gfx::set_rate(tui_gfx::DEFAULT_KBPS);
        tui_gfx::invalidate();
        let vals: Vec<f64> = (0..200).map(|i| (i as f64 / 10.0).sin()).collect();
        let mut st = DensePlotState::new().with_pixels(true);
        let mut t = Terminal::new(TestBackend::new(40, 12)).unwrap();
        tui_gfx::begin_frame();
        let p = plot(vec![DenseTrace::line("a", theme::FG, &vals)], vals.len());
        t.draw(|f| st.render(f, f.area(), &p)).unwrap();
        let images = tui_gfx::frame_images().len();
        let cells = row_cells(t.backend().buffer(), 11);
        tui_gfx::set_mode(tui_gfx::Mode::Text, None);
        assert_eq!(col_of(&cells, "y auto"), Some(1), "{cells:?}");
        assert_eq!(images, 1, "one image placed");
    }
}
