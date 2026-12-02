//! Multi-trace chart with a hover crosshair — the shared plot surface behind
//! every MI-8 dashboard plot.
//!
//! Every trace is drawn the same way: an interpolated braille line connecting
//! the samples, overlaid with a `Dot` at each actual sample. Bars/histograms
//! are deliberately not offered.
//!
//! A trace whose values have been squashed onto another trace's scale (see
//! [`normalize`]) carries its unsquashed samples in `readout`, so the
//! crosshair reports real units rather than the plotted ones.

use crate::theme;
use crossterm::event::{MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Axis, Block, Borders, Chart, Dataset, GraphType};
use ratatui::Frame;

/// One series on a plot.
pub struct Trace<'a> {
    pub label: String,
    pub color: Color,
    /// The points as plotted (already normalized, if this trace rides on
    /// another's scale).
    pub points: &'a [(f64, f64)],
    /// Unsquashed samples for the crosshair readout. `None` = report
    /// `points` directly.
    pub readout: Option<&'a [(f64, f64)]>,
    /// Unit suffix for this trace's crosshair readout (e.g. `" mm"`).
    pub unit: &'static str,
    /// Prior frames of this trace, oldest → newest, drawn beneath the live
    /// line in progressively faded copies of its color (or `ghost_color`,
    /// if set).
    pub ghosts: &'a [Vec<(f64, f64)>],
    /// Base color the ghost frames fade FROM, instead of the trace's own
    /// `color` — e.g. a neutral grey so a "previous acquisition" ghost
    /// reads as clearly old/reference rather than a dimmed live trace.
    /// `None` (the default) keeps the original behavior: ghosts fade the
    /// trace's own color.
    pub ghost_color: Option<Color>,
}

impl<'a> Trace<'a> {
    /// A trace plotted on the chart's own y-scale.
    pub fn new(label: impl Into<String>, color: Color, points: &'a [(f64, f64)]) -> Self {
        Self {
            label: label.into(),
            color,
            points,
            readout: None,
            unit: "",
            ghosts: &[],
            ghost_color: None,
        }
    }

    /// Prior frames to draw as faded ghosts under the live line.
    pub fn ghosts(mut self, ghosts: &'a [Vec<(f64, f64)>]) -> Self {
        self.ghosts = ghosts;
        self
    }

    /// Fade the ghost frames from `color` instead of the trace's own color.
    pub fn ghost_color(mut self, color: Color) -> Self {
        self.ghost_color = Some(color);
        self
    }

    pub fn unit(mut self, unit: &'static str) -> Self {
        self.unit = unit;
        self
    }

    /// Report `raw` in the crosshair instead of the plotted (normalized)
    /// points.
    pub fn readout(mut self, raw: &'a [(f64, f64)]) -> Self {
        self.readout = Some(raw);
        self
    }
}

/// Everything needed to draw one plot, assembled fresh each frame.
pub struct Plot<'a> {
    pub title: String,
    pub traces: Vec<Trace<'a>>,
    pub x: [f64; 2],
    pub y: [f64; 2],
    pub x_labels: Vec<String>,
    /// Per-label color for the x-axis tick labels, aligned by index with
    /// `x_labels` (round 13 — Booster no-beam classification). An index
    /// with `None`, or the whole vec empty/short, keeps today's neutral
    /// `theme::DIM` — mi8 and every other caller passes an empty vec here,
    /// unchanged. No caller populates it since the old Booster orbit strip
    /// went (0.13.0); the colours must be sampled at the same tick
    /// fractions as `x_labels`.
    pub x_label_colors: Vec<Option<Color>>,
    /// Crosshair readout names, indexed by a point's x when whole-numbered
    /// (BPM names on the orbit; empty falls back to `#<index>`).
    pub point_names: &'a [&'static str],
    /// Color for the three y-axis limit labels (bottom/mid/top) — the
    /// series that owns the scale. `None` keeps today's neutral
    /// `theme::FG` (mi8's plots all pass `None`, unchanged). X labels stay
    /// `DIM` regardless — this only ever colors the y scale.
    pub scale_color: Option<Color>,
    /// How many currently-plotted BPMs are `NoBeam` (round 13). `0` (every
    /// other caller) draws no legend span at all; `> 0` appends a red
    /// `no beam (n)` chip to the title row, after the trace-label chips.
    pub no_beam_count: usize,
}

/// Best-effort inner graph rect of a ratatui `Chart` drawn in `area`: one
/// border cell all round, a y-label gutter `ylw` wide on the left, and one
/// x-label row above the bottom border.
pub fn graph_rect(area: Rect, ylw: u16) -> Rect {
    let x = area.x.saturating_add(1).saturating_add(ylw);
    let y = area.y.saturating_add(1);
    let right = area.x + area.width.saturating_sub(1);
    let bottom = area.y + area.height.saturating_sub(1);
    Rect {
        x,
        y,
        width: right.saturating_sub(x),
        height: bottom.saturating_sub(y).saturating_sub(1),
    }
}

/// Names for `ticks` evenly spaced x-axis labels across `names`. ratatui
/// spreads labels evenly from the axis minimum to its MAXIMUM, so the label
/// text has to be sampled at exactly those fractions — walking the list with
/// a fixed stride (0, 12, 24, ...) leaves the last label short of the axis
/// end and shifts every label off the point it names.
pub fn tick_labels(names: &[&str], ticks: usize) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let n = ticks.max(2).min(names.len());
    if n == 1 {
        return vec![names[0].to_string()];
    }
    let last = (names.len() - 1) as f64;
    (0..n)
        .map(|i| {
            let idx = (last * i as f64 / (n - 1) as f64).round() as usize;
            names[idx.min(names.len() - 1)].to_string()
        })
        .collect()
}

/// Column offsets within a `width`-wide graph at which `n` evenly spaced
/// labels are drawn — the same fractions [`tick_labels`] samples at, so the
/// grid rules line up with the label text.
pub fn tick_columns(width: u16, n: usize) -> Vec<u16> {
    if width == 0 || n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![0];
    }
    let last = (width - 1) as f64;
    (0..n)
        .map(|i| (last * i as f64 / (n - 1) as f64).round() as u16)
        .collect()
}

/// How many x labels fit in `width` without the names colliding.
pub fn ticks_for_width(names: &[&str], width: u16) -> usize {
    let longest = names.iter().map(|n| n.chars().count()).max().unwrap_or(1);
    let per = longest + 2; // name plus a two-column gap
    ((width as usize) / per.max(1)).clamp(2, names.len().max(2))
}

/// The plotted sample nearest `x` (by x-distance).
pub fn nearest(points: &[(f64, f64)], x: f64) -> Option<(f64, f64)> {
    points
        .iter()
        .min_by(|a, b| {
            (a.0 - x)
                .abs()
                .partial_cmp(&(b.0 - x).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
}

/// Squash `pts` (raw y values) into the lower `frac` of the window `yb`,
/// normalized against `max`. Lets a series on a wholly different physical
/// scale share the plot; the caller labels the real scale with
/// [`render_value_axis`] and passes the raw points as the trace's `readout`.
pub fn normalize(pts: &[(f64, f64)], max: f64, yb: [f64; 2], frac: f64) -> Vec<(f64, f64)> {
    if !max.is_finite() || max <= 0.0 {
        return Vec::new();
    }
    pts.iter()
        .filter(|(_, v)| v.is_finite() && *v > 0.0)
        .map(|(x, v)| (*x, yb[0] + (v / max) * (yb[1] - yb[0]) * frac))
        .collect()
}

/// Blend `c` toward the background. `keep` 1.0 = unchanged, 0.0 = invisible.
/// Non-RGB colors pass through (the theme pins every color it uses).
pub fn fade(c: Color, keep: f64) -> Color {
    let Color::Rgb(r, g, b) = c else { return c };
    let Color::Rgb(br, bg_, bb) = theme::BG else {
        return c;
    };
    let k = keep.clamp(0.0, 1.0);
    let mix = |v: u8, base: u8| (base as f64 + (v as f64 - base as f64) * k) as u8;
    Color::Rgb(mix(r, br), mix(g, bg_), mix(b, bb))
}

/// How much of a trace's color a ghost `age` frames back retains, over a
/// `depth`-frame window: the newest ghost stays clearly readable, the oldest
/// barely there.
pub fn ghost_keep(age: usize, depth: usize) -> f64 {
    let depth = depth.max(1);
    let frac = 1.0 - (age as f64 / depth as f64);
    (GHOST_MIN_KEEP + (GHOST_MAX_KEEP - GHOST_MIN_KEEP) * frac.clamp(0.0, 1.0)).clamp(0.0, 1.0)
}

/// A held y-window is narrowed only once the live data occupies less than
/// this fraction of it — AND has stayed that small for `Y_SHRINK_FRAMES`
/// consecutive frames. The ratio alone is not enough: noisy data straddling
/// the threshold makes the axis shrink, immediately re-grow, and flap.
const Y_SHRINK_RATIO: f64 = 0.6;
const Y_SHRINK_FRAMES: usize = 45;

/// Round `b` outward to a "nice" 1/2/5 x 10^n step, so ordinary pulse-to-pulse
/// wobble lands inside the SAME window and the axis (and its printed labels)
/// simply do not move.
pub fn nice_bounds(b: [f64; 2]) -> [f64; 2] {
    let span = b[1] - b[0];
    if !span.is_finite() || span <= 0.0 {
        return b;
    }
    // The step comes from the DECADE alone. Picking it from span/mag via
    // thresholds (<=2 -> .25, <=5 -> .5, ...) means a span drifting across a
    // threshold switches step and moves the axis — the very flap this is
    // meant to prevent.
    let step = 10f64.powf(span.log10().floor()) / 4.0;
    let lo = (b[0] / step).floor() * step;
    let hi = (b[1] / step).ceil() * step;
    if hi > lo {
        [lo, hi]
    } else {
        b
    }
}
const GHOST_MIN_KEEP: f64 = 0.12;
const GHOST_MAX_KEEP: f64 = 0.55;

/// Compact number for a value axis (engineering form off-range).
pub fn fmt_value(v: f64) -> String {
    if !v.is_finite() {
        return "\u{2014}".into();
    }
    if v == 0.0 {
        "0".into()
    } else if !(0.01..10_000.0).contains(&v.abs()) {
        format!("{v:.2e}")
    } else {
        format!("{v:.2}")
    }
}

/// Per-plot interaction state: just the hover cursor behind the crosshair.
#[derive(Default, Clone)]
pub struct PlotState {
    hover: Option<(u16, u16)>,
    /// Graph rect recorded at the last render.
    graph: Rect,
    /// Operator-set y-range. `None` = automatic (see `resolve_y`).
    manual: Option<[f64; 2]>,
    /// The automatic window actually in use, held across frames so it does
    /// not re-fit on every pulse.
    held: Option<[f64; 2]>,
    /// Consecutive frames the data has fitted well inside `held`.
    small_streak: usize,
}

impl PlotState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The y-window to draw in. Manual wins outright. Otherwise the held
    /// window widens immediately to admit new data but narrows only once the
    /// data has shrunk well inside it, so the axis stays put pulse to pulse
    /// instead of re-fitting on every acquisition.
    pub fn resolve_y(&mut self, auto: [f64; 2]) -> [f64; 2] {
        if let Some(m) = self.manual {
            return m;
        }
        let want = nice_bounds(auto);
        let next = match self.held {
            None => want,
            Some(h) => {
                // Grow at once — data must never be clipped.
                let grown = [h[0].min(want[0]), h[1].max(want[1])];
                let hspan = grown[1] - grown[0];
                let aspan = want[1] - want[0];
                let small = hspan > 0.0 && aspan / hspan < Y_SHRINK_RATIO;
                self.small_streak = if small { self.small_streak + 1 } else { 0 };
                if self.small_streak >= Y_SHRINK_FRAMES {
                    self.small_streak = 0;
                    want
                } else {
                    grown
                }
            }
        };
        self.held = Some(next);
        next
    }

    /// Pin the y-range. `hi` must exceed `lo` or the call is ignored.
    pub fn set_manual_y(&mut self, lo: f64, hi: f64) {
        if hi > lo && lo.is_finite() && hi.is_finite() {
            self.manual = Some([lo, hi]);
        }
    }

    /// Back to automatic, forgetting the held window too.
    pub fn clear_manual_y(&mut self) {
        self.manual = None;
        self.held = None;
        self.small_streak = 0;
    }

    /// True when the cursor is currently over this plot.
    pub fn hovered(&self) -> bool {
        self.hover.is_some()
    }

    pub fn manual_y(&self) -> Option<[f64; 2]> {
        self.manual
    }

    /// The y-range currently on screen (for seeding the editor).
    pub fn current_y(&self) -> Option<[f64; 2]> {
        self.manual.or(self.held)
    }

    fn contains(&self, col: u16, row: u16) -> bool {
        self.graph.width > 0
            && col >= self.graph.x
            && col < self.graph.x + self.graph.width
            && row >= self.graph.y
            && row < self.graph.y + self.graph.height
    }

    /// Track the crosshair cursor. Returns true when the hover changed (the
    /// caller should redraw). Never consumes the event — the plot has no
    /// click or wheel behaviour, so those stay with the host.
    pub fn on_mouse(&mut self, me: &MouseEvent) -> bool {
        if me.kind != MouseEventKind::Moved {
            return false;
        }
        let next = if self.contains(me.column, me.row) {
            Some((me.column, me.row))
        } else {
            None
        };
        let changed = next != self.hover;
        self.hover = next;
        changed
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect, plot: &Plot) {
        let yb = self.resolve_y(plot.y);
        let yl = [fmt_value(yb[0]), fmt_value(yb[1])];
        let ylw = yl[0].len().max(yl[1].len()) as u16;
        self.graph = graph_rect(area, ylw);
        // The three y-axis limit labels take the color of whichever series
        // owns the scale (round 11); `None` keeps today's neutral FG.
        let scale_fg = plot.scale_color.unwrap_or(theme::FG);

        // Two datasets per trace: an interpolated line connecting the
        // samples, then a dot at each real sample on top. Neither is named —
        // ratatui hides its built-in legend on a short plot (exactly when
        // four traces make it most necessary), so the trace key is drawn as
        // colored chips in the title instead, which is deterministic.
        let ghost_depth = plot
            .traces
            .iter()
            .map(|t| t.ghosts.len())
            .max()
            .unwrap_or(0);
        let mut datasets: Vec<Dataset> = Vec::with_capacity(plot.traces.len() * 2);
        // Ghosts first (oldest → newest) so the live trace draws over them.
        for t in &plot.traces {
            let base = t.ghost_color.unwrap_or(t.color);
            for (i, g) in t.ghosts.iter().enumerate() {
                let age = t.ghosts.len() - 1 - i;
                datasets.push(
                    Dataset::default()
                        .marker(Marker::Braille)
                        .graph_type(GraphType::Line)
                        .style(Style::default().fg(fade(base, ghost_keep(age, ghost_depth))))
                        .data(g),
                );
            }
        }
        for t in &plot.traces {
            datasets.push(
                Dataset::default()
                    .marker(Marker::Braille)
                    .graph_type(GraphType::Line)
                    .style(Style::default().fg(t.color))
                    .data(t.points),
            );
            datasets.push(
                Dataset::default()
                    .marker(Marker::Dot)
                    .graph_type(GraphType::Scatter)
                    .style(Style::default().fg(t.color))
                    .data(t.points),
            );
        }

        let mut title = vec![Span::styled(
            format!(" {} ", plot.title),
            Style::default().fg(theme::FG),
        )];
        if self.manual.is_some() {
            title.push(Span::styled(
                "[y pinned] ",
                Style::default().fg(theme::WARN),
            ));
        }
        // No swatch glyph: U+25CF and friends have AMBIGUOUS east-asian
        // width and render two cells wide in some terminals, overlapping the
        // next character (a "V int" label came out as "/ int"). The label's
        // own color is the key; separators are the same narrow U+00B7 the
        // titles already use.
        for (i, t) in plot.traces.iter().enumerate() {
            title.push(Span::styled(
                if i == 0 { " " } else { " \u{b7} " },
                Style::default().fg(theme::DIM),
            ));
            title.push(Span::styled(t.label.clone(), Style::default().fg(t.color)));
        }
        // Round 13: a red "no beam (n)" chip, same "· "-separated chip
        // convention as the trace labels above, appended after them —
        // absent entirely (no separator, no span) when nothing is NoBeam.
        if plot.no_beam_count > 0 {
            title.push(Span::styled(" \u{b7} ", Style::default().fg(theme::DIM)));
            title.push(Span::styled(
                format!("no beam ({})", plot.no_beam_count),
                Style::default().fg(theme::ALERT),
            ));
        }
        title.push(Span::raw(" "));

        let chart = Chart::new(datasets)
            .style(Style::default().bg(theme::PLOT_BG))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme::DIM))
                    .title(Line::from(title)),
            )
            .x_axis(
                Axis::default().bounds(plot.x).labels(
                    plot.x_labels
                        .iter()
                        .map(|l| Span::styled(l.clone(), Style::default().fg(theme::DIM)))
                        .collect::<Vec<_>>(),
                ),
            )
            .y_axis(Axis::default().bounds(yb).labels(vec![
                Span::styled(yl[0].clone(), Style::default().fg(scale_fg)),
                Span::styled(
                    fmt_value((yb[0] + yb[1]) / 2.0),
                    Style::default().fg(scale_fg),
                ),
                Span::styled(yl[1].clone(), Style::default().fg(scale_fg)),
            ]));
        frame.render_widget(chart, area);
        self.draw_grid(frame, plot.x_labels.len());
        self.draw_x_labels(frame, &plot.x_labels, &plot.x_label_colors);

        if let Some((cx, cy)) = self.hover {
            self.draw_crosshair(frame, plot, cx, cy);
        }
    }

    /// Faint rules under the data: verticals at the x-label columns, plus
    /// the three y-label rows. Only EMPTY cells are painted, so the grid can
    /// never overwrite a sample, a ghost or the crosshair.
    fn draw_grid(&self, frame: &mut Frame, x_ticks: usize) {
        let g = self.graph;
        if g.width < 2 || g.height < 2 {
            return;
        }
        let style = Style::default().fg(theme::GRID).bg(theme::PLOT_BG);
        let cols: Vec<u16> = tick_columns(g.width, x_ticks)
            .into_iter()
            .map(|c| g.x + c)
            .collect();
        // Match the three y labels the axis prints: bottom, middle, top.
        let rows = [g.y, g.y + g.height / 2, g.y + g.height - 1];
        let buf = frame.buffer_mut();
        for &c in &cols {
            // Every other row: a dotted rule reads as a guide, a solid one
            // competes with the traces.
            for y in (g.y..g.y + g.height).step_by(2) {
                if let Some(cell) = buf.cell_mut((c, y)) {
                    if cell.symbol() == " " {
                        cell.set_char('\u{2502}').set_style(style);
                    }
                }
            }
        }
        for &r in &rows {
            for x in g.x..g.x + g.width {
                if let Some(cell) = buf.cell_mut((x, r)) {
                    if cell.symbol() == " " {
                        cell.set_char('\u{2500}').set_style(style);
                    }
                }
            }
        }
    }

    /// Redraws the x-axis label ROW ourselves, at the exact columns
    /// [`tick_columns`] computes — the same columns [`draw_grid`]'s dotted
    /// verticals use, which are also where the data itself lands: ratatui's
    /// `Chart` maps `plot.x`'s bounds onto the graph continuously (an
    /// `i/(n-1)`-style fraction of the width, point 0 at column 0, the last
    /// point at the last column), and `tick_columns` samples that same
    /// fraction.
    ///
    /// ratatui's OWN x-axis label text does not land there: `Chart` divides
    /// the graph into `labels.len()` EQUAL bins
    /// (`graph_area.width / labels.len()`) and centers each label in its
    /// bin — an `i/n` scheme, not `i/(n-1)` — so whenever fewer labels are
    /// shown than data points (see `ticks_for_width`, which does this on
    /// any width-constrained plot), the built-in label text drifts away
    /// from the point it names, worst for the middle labels on a wide
    /// plot. This is the bug behind "the x-labels don't line up with the
    /// points" — `tick_labels`'s own doc comment ("ratatui spreads labels
    /// evenly from the axis minimum to its MAXIMUM") assumed the `i/(n-1)`
    /// scheme throughout, which was never actually how ratatui 0.29 places
    /// the label TEXT (only where the grid/data fall).
    ///
    /// The fix: let ratatui reserve and draw its own (mis-positioned) label
    /// row as before — the reserved space keeps `graph_rect`'s height
    /// assumption unchanged, avoiding any resize regression — then
    /// overwrite that row here with the same text, positioned at the
    /// columns that actually match the data.
    fn draw_x_labels(
        &self,
        frame: &mut Frame,
        x_labels: &[String],
        x_label_colors: &[Option<Color>],
    ) {
        let g = self.graph;
        if g.width < 2 || g.height < 2 || x_labels.len() < 2 {
            return;
        }
        let row = g.y + g.height;
        let buf = frame.buffer_mut();
        if row >= buf.area.y + buf.area.height {
            return;
        }
        let dim = Style::default().fg(theme::DIM);
        // Blank the row across the graph span first — exactly the space
        // ratatui's own (mis-positioned) label text just occupied.
        buf.set_string(g.x, row, " ".repeat(g.width as usize), dim);

        let cols = tick_columns(g.width, x_labels.len());
        let last = x_labels.len() - 1;
        for (i, (label, col)) in x_labels.iter().zip(cols).enumerate() {
            let center = g.x + col;
            let w = label.chars().count() as u16;
            // First label left-aligned AT its column, last right-aligned so
            // it ENDS at its column (both pin to the graph's edges), middle
            // labels centered on theirs — mirrors ratatui's own
            // first/center/last alignment convention, just anchored at the
            // correct columns.
            let start = if i == 0 {
                center
            } else if i == last {
                center.saturating_sub(w.saturating_sub(1))
            } else {
                center.saturating_sub(w / 2)
            };
            let start = start.clamp(g.x, g.x + g.width.saturating_sub(1));
            // Round 13: a NoBeam BPM's label renders red instead of DIM —
            // `x_label_colors` is aligned by index with `x_labels`; a
            // missing/empty entry falls back to today's DIM.
            let fg = x_label_colors
                .get(i)
                .copied()
                .flatten()
                .unwrap_or(theme::DIM);
            buf.set_string(start, row, label, Style::default().fg(fg));
        }
    }

    /// Crosshair at the cursor plus a stacked readout — one row per trace,
    /// each showing that trace's sample nearest the cursor's x in its own
    /// real units.
    fn draw_crosshair(&self, frame: &mut Frame, plot: &Plot, cx: u16, cy: u16) {
        let graph = self.graph;
        if graph.width <= 1 || graph.height == 0 {
            return;
        }
        let frac = (cx.saturating_sub(graph.x)) as f64 / (graph.width - 1) as f64;
        let data_x = plot.x[0] + frac.clamp(0.0, 1.0) * (plot.x[1] - plot.x[0]);

        let dim = Style::default().fg(theme::DIM);
        let right = graph.x + graph.width;
        let buf = frame.buffer_mut();
        for y in graph.y..graph.y + graph.height {
            if let Some(c) = buf.cell_mut((cx, y)) {
                c.set_char('\u{2502}').set_style(dim);
            }
        }
        for x in graph.x..right {
            if let Some(c) = buf.cell_mut((x, cy)) {
                c.set_char('\u{2500}').set_style(dim);
            }
        }
        if let Some(c) = buf.cell_mut((cx, cy)) {
            c.set_char('\u{253c}').set_style(dim);
        }

        let rows: Vec<(String, Color)> = plot
            .traces
            .iter()
            .filter_map(|t| {
                let (px, py) = nearest(t.readout.unwrap_or(t.points), data_x)?;
                let idx = px.round().max(0.0) as usize;
                let name = plot
                    .point_names
                    .get(idx)
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| format!("#{idx}"));
                Some((
                    format!(" {} {}: {:.3}{} ", t.label, name, py, t.unit),
                    t.color,
                ))
            })
            .collect();
        let widest = rows
            .iter()
            .map(|(s, _)| s.chars().count())
            .max()
            .unwrap_or(0) as u16;
        let tx = if cx + 1 + widest <= right {
            cx + 1
        } else {
            cx.saturating_sub(widest).max(graph.x)
        };
        for (i, (txt, color)) in rows.iter().enumerate() {
            let ty = graph.y + i as u16;
            if ty >= graph.y + graph.height {
                break;
            }
            buf.set_string(
                tx,
                ty,
                txt,
                Style::default()
                    .fg(theme::INK)
                    .bg(*color)
                    .add_modifier(Modifier::BOLD),
            );
        }
    }
}

#[cfg(test)]
impl PlotState {
    /// Test hook: stand in for a render pass so hover has a graph rect.
    pub fn rendered_into(&mut self, area: Rect) {
        self.graph = graph_rect(area, 4);
    }
}

/// A right-hand strip labelling a normalized trace's REAL scale at the rows
/// where [`normalize`] actually puts those values (`max` tops out at `frac`
/// of the plot height; 0 sits on the x-axis).
pub fn render_value_axis(
    frame: &mut Frame,
    area: Rect,
    max: f64,
    frac: f64,
    label: &str,
    color: Color,
) {
    use ratatui::widgets::Paragraph;

    if area.height < 5 {
        return;
    }
    let plot_top = area.y + 1;
    let plot_bot = area.y + area.height - 3;
    let plot_h = plot_bot.saturating_sub(plot_top) as f64;
    let row_of = |f: f64| plot_bot - (f * plot_h).round() as u16;

    let mut lines: Vec<Line> = (0..area.height).map(|_| Line::default()).collect();
    let tick = |v: f64| -> Line<'static> {
        Line::from(vec![
            Span::styled("\u{2524} ", Style::default().fg(theme::DIM)),
            Span::styled(fmt_value(v), Style::default().fg(color)),
        ])
    };
    lines[0] = Line::from(Span::styled(label.to_string(), Style::default().fg(color)));
    if max.is_finite() && max > 0.0 {
        lines[(row_of(frac) - area.y) as usize] = tick(max);
        lines[(row_of(frac / 2.0) - area.y) as usize] = tick(max / 2.0);
    }
    lines[(row_of(0.0) - area.y) as usize] = tick(0.0);
    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyModifiers, MouseButton};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn mouse(kind: MouseEventKind, col: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column: col,
            row,
            modifiers: KeyModifiers::empty(),
        }
    }

    fn state() -> PlotState {
        let mut s = PlotState::new();
        s.rendered_into(Rect::new(0, 0, 40, 12));
        s
    }

    #[test]
    fn graph_rect_insets_border_gutter_and_label_row() {
        let g = graph_rect(Rect::new(0, 0, 40, 12), 4);
        assert_eq!((g.x, g.y, g.width, g.height), (5, 1, 34, 9));
    }

    #[test]
    fn graph_rect_survives_a_degenerate_area() {
        let g = graph_rect(Rect::new(0, 0, 1, 1), 8);
        assert_eq!((g.width, g.height), (0, 0));
    }

    #[test]
    fn nearest_picks_closest_by_x() {
        let pts = [(0.0, 5.0), (10.0, 7.0), (20.0, 9.0)];
        assert_eq!(nearest(&pts, 11.0), Some((10.0, 7.0)));
        assert_eq!(nearest(&pts, 19.0), Some((20.0, 9.0)));
        assert_eq!(nearest(&[], 1.0), None);
    }

    #[test]
    fn normalize_squashes_into_the_lower_fraction() {
        let pts = [(0.0, 50.0), (1.0, 100.0)];
        let out = normalize(&pts, 100.0, [0.0, 10.0], 0.8);
        assert!((out[1].1 - 8.0).abs() < 1e-9, "got {:?}", out[1]);
        assert!((out[0].1 - 4.0).abs() < 1e-9, "got {:?}", out[0]);
    }

    #[test]
    fn normalize_drops_nonpositive_and_handles_no_max() {
        let pts = [(0.0, -1.0), (1.0, f64::NAN), (2.0, 3.0)];
        let out = normalize(&pts, 3.0, [0.0, 1.0], 1.0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 2.0);
        assert!(normalize(&pts, 0.0, [0.0, 1.0], 1.0).is_empty());
    }

    #[test]
    fn moved_sets_and_clears_hover() {
        let mut s = state();
        assert!(s.on_mouse(&mouse(MouseEventKind::Moved, 10, 5)));
        assert_eq!(s.hover, Some((10, 5)));
        assert!(!s.on_mouse(&mouse(MouseEventKind::Moved, 10, 5)));
        assert!(s.on_mouse(&mouse(MouseEventKind::Moved, 0, 5)));
        assert_eq!(s.hover, None);
    }

    /// Wheel and click belong to the host now that zoom/pan are gone.
    #[test]
    fn wheel_and_click_are_not_consumed() {
        let mut s = state();
        assert!(!s.on_mouse(&mouse(MouseEventKind::ScrollUp, 10, 5)));
        assert!(!s.on_mouse(&mouse(MouseEventKind::ScrollDown, 10, 5)));
        assert!(!s.on_mouse(&mouse(MouseEventKind::Down(MouseButton::Left), 10, 5)));
        assert!(!s.on_mouse(&mouse(MouseEventKind::Drag(MouseButton::Left), 20, 5)));
    }

    /// A normalized trace must report its REAL values, not the squashed ones.
    #[test]
    fn readout_overrides_the_plotted_points() {
        let raw = [(0.0, 5000.0)];
        let squashed = normalize(&raw, 5000.0, [-1.0, 1.0], 0.85);
        let t = Trace::new("int", theme::ORBIT_I, &squashed)
            .readout(&raw)
            .unit(" cts");
        assert!(
            squashed[0].1 < 1.0,
            "plotted value is squashed into the window"
        );
        assert_eq!(nearest(t.readout.unwrap(), 0.0), Some((0.0, 5000.0)));
    }

    #[test]
    fn held_y_does_not_refit_on_every_pulse() {
        let mut s = PlotState::new();
        let first = s.resolve_y([-1.0, 1.0]);
        // A slightly smaller pulse must NOT shrink the axis.
        assert_eq!(s.resolve_y([-0.9, 0.9]), first);
        // A bigger one widens it immediately, so data is never clipped.
        let grown = s.resolve_y([-3.0, 1.0]);
        assert!(grown[0] <= -3.0, "must admit the new data: {grown:?}");
    }

    #[test]
    fn held_y_narrows_only_after_the_data_stays_small() {
        let mut s = PlotState::new();
        let wide = s.resolve_y([-10.0, 10.0]);
        // One small pulse must NOT shrink it — that is the flap.
        assert_eq!(s.resolve_y([-1.0, 1.0]), wide);
        // Sustained smallness eventually re-fits.
        let mut got = wide;
        for _ in 0..Y_SHRINK_FRAMES {
            got = s.resolve_y([-1.0, 1.0]);
        }
        assert!(
            got[1] < wide[1],
            "should re-fit after a calm stretch: {got:?}"
        );
    }

    /// The flap that shipped: alternating pulse sizes straddling the ratio
    /// must not move the axis at all.
    #[test]
    fn alternating_pulse_sizes_do_not_move_the_axis() {
        let mut s = PlotState::new();
        let first = s.resolve_y([0.0, 100.0]);
        for _ in 0..20 {
            assert_eq!(
                s.resolve_y([0.0, 50.0]),
                first,
                "small pulse must not shrink"
            );
            assert_eq!(s.resolve_y([0.0, 90.0]), first, "and it must not re-grow");
        }
    }

    #[test]
    fn nice_bounds_snap_outward_so_small_wobble_lands_in_one_window() {
        // Two nearby ranges must round to the SAME window.
        let a = nice_bounds([-0.94, 1.02]);
        let b = nice_bounds([-0.97, 1.05]);
        assert_eq!(a, b, "wobble should not move the axis: {a:?} vs {b:?}");
        // Rounding is always outward — data is never clipped.
        assert!(a[0] <= -0.97 && a[1] >= 1.05);
    }

    #[test]
    fn tick_labels_span_the_whole_axis() {
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        let l = tick_labels(&names, 5);
        assert_eq!(l.len(), 5);
        assert_eq!(l[0], "a", "first label is the first point");
        assert_eq!(l[4], "j", "last label is the LAST point, not a strided one");
        // Evenly spaced across the axis: indices round(9*i/4) = 0,2,5,7,9.
        assert_eq!(l, vec!["a", "c", "f", "h", "j"]);
    }

    #[test]
    fn tick_columns_align_with_the_label_fractions() {
        // 5 labels across a 41-wide graph land on 0, 10, 20, 30, 40.
        assert_eq!(tick_columns(41, 5), vec![0, 10, 20, 30, 40]);
        // First and last always pin to the edges.
        let c = tick_columns(100, 7);
        assert_eq!(c[0], 0);
        assert_eq!(*c.last().unwrap(), 99);
        assert!(tick_columns(0, 5).is_empty());
    }

    /// Reproduces the reported bug ("orbit x-labels don't line up with the
    /// actual points"): renders a real `PlotState` at two different widths
    /// and checks that each label's TEXT, as it actually lands in the
    /// terminal buffer, spans the same column [`tick_columns`] computed for
    /// that label — the column the data point it names is plotted at (see
    /// `draw_x_labels`'s doc comment for why ratatui's own built-in label
    /// placement does NOT land there). Distinct single-character names
    /// avoid any label text accidentally matching as a substring of another
    /// label.
    #[test]
    fn x_labels_land_on_the_column_their_point_is_plotted_at_two_widths() {
        let names: Vec<&'static str> =
            vec!["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L"];
        for &width in &[50u16, 90u16] {
            let pts: Vec<(f64, f64)> = (0..names.len()).map(|i| (i as f64, 0.0)).collect();
            let trace = Trace::new("pos", theme::FG, &pts);
            let ticks = ticks_for_width(&names, width.saturating_sub(8));
            let x_labels = tick_labels(&names, ticks);
            let p = Plot {
                title: "t".into(),
                traces: vec![trace],
                x: [0.0, (names.len() - 1) as f64],
                y: [-1.0, 1.0],
                x_labels: x_labels.clone(),
                x_label_colors: Vec::new(),
                point_names: &names,
                scale_color: None,
                no_beam_count: 0,
            };
            let area = Rect::new(0, 0, width, 14);
            let mut term = Terminal::new(TestBackend::new(width, 14)).unwrap();
            let mut state = PlotState::new();
            term.draw(|f| state.render(f, area, &p)).unwrap();

            let g = state.graph;
            let cols = tick_columns(g.width, x_labels.len());
            let label_row = g.y + g.height;
            let buf = term.backend().buffer();
            // One `String` per CELL (column), not one big joined `String` —
            // the border glyphs (`│` etc.) are multi-byte UTF-8, so a joined
            // string's byte offsets don't line up with column indices.
            let row_cells: Vec<&str> = (0..width).map(|c| buf[(c, label_row)].symbol()).collect();

            for (label, col) in x_labels.iter().zip(cols.iter()) {
                let expected = (g.x + col) as usize;
                // Single ASCII-char labels ("A".."L"), so the label occupies
                // exactly one cell — find that cell's column directly.
                let start = row_cells
                    .iter()
                    .position(|s| *s == label.as_str())
                    .unwrap_or_else(|| {
                        panic!(
                        "label {label:?} not found on the label row at width {width}: {row_cells:?}"
                    )
                    });
                assert_eq!(
                    start, expected,
                    "at width {width}, label {label:?} rendered at column {start}, \
                     but its point is plotted at column {expected}: {row_cells:?}"
                );
            }
        }
    }

    /// Round 5 (the old Booster orbit strip, gone since 0.13.0) stripped a BPM name's leading `HP`/`VP` plane prefix before it ever
    /// reaches this module (`HP01S` -> `01S`) — this test extends
    /// `x_labels_land_on_the_column_their_point_is_plotted_at_two_widths`'s
    /// alignment machinery to confirm two things about that change from
    /// THIS module's side, with no knowledge of the caller: (1) `ticks_for_width` (which sizes off the longest label
    /// string it's actually handed, not any fixed name length) fits MORE
    /// ticks for the shortened 3-char labels than the full 5-char names at
    /// the identical width, and (2) rendered with those shortened labels,
    /// each one still lands on EXACTLY the column its point is plotted at
    /// — shortening the text didn't regress the alignment fix. Fixed
    /// 3-char labels can't be a substring of one another (equal length), so
    /// exact-window matching below is unambiguous.
    #[test]
    fn shortened_period_labels_fit_more_ticks_and_still_land_on_their_columns() {
        let full: Vec<&'static str> = vec![
            "HP01S", "HP01L", "HP02S", "HP02L", "HP03S", "HP03L", "HP04S", "HP04L", "HP05S",
            "HP05L", "HP06S", "HP06L",
        ];
        let short: Vec<&'static str> = full.iter().map(|n| n.strip_prefix("HP").unwrap()).collect();

        // Same `width.saturating_sub(8)` convention the real call site uses
        // (the old Booster orbit strip's, mirrored by the sibling
        // test above) — `ticks_for_width` is sized against the graph's
        // actual usable width, not the whole widget including its borders
        // and y-axis label gutter, or the resulting ticks can crowd/overlap
        // once actually rendered.
        let width = 50u16;
        let full_ticks = ticks_for_width(&full, width.saturating_sub(8));
        let short_ticks = ticks_for_width(&short, width.saturating_sub(8));
        assert!(
            short_ticks > full_ticks,
            "3-char labels should fit more ticks than 5-char ones at the same width: \
             full={full_ticks} short={short_ticks}"
        );

        let pts: Vec<(f64, f64)> = (0..short.len()).map(|i| (i as f64, 0.0)).collect();
        let trace = Trace::new("pos", theme::FG, &pts);
        let x_labels = tick_labels(&short, short_ticks);
        let p = Plot {
            title: "t".into(),
            traces: vec![trace],
            x: [0.0, (short.len() - 1) as f64],
            y: [-1.0, 1.0],
            x_labels: x_labels.clone(),
            x_label_colors: Vec::new(),
            point_names: &short,
            scale_color: None,
            no_beam_count: 0,
        };
        let area = Rect::new(0, 0, width, 14);
        let mut term = Terminal::new(TestBackend::new(width, 14)).unwrap();
        let mut state = PlotState::new();
        term.draw(|f| state.render(f, area, &p)).unwrap();

        let g = state.graph;
        let cols = tick_columns(g.width, x_labels.len());
        let last = x_labels.len() - 1;
        let label_row = g.y + g.height;
        let buf = term.backend().buffer();
        let row_cells: Vec<&str> = (0..width).map(|c| buf[(c, label_row)].symbol()).collect();

        for (i, (label, col)) in x_labels.iter().zip(cols.iter()).enumerate() {
            let center = g.x + col;
            let w = label.chars().count() as u16;
            // Same first-left / last-right / middle-centered convention
            // `draw_x_labels` itself implements (see its doc comment) —
            // multi-char labels don't all left-align at their tick column
            // the way the single-char sibling test's labels incidentally
            // did, so this mirrors the real placement rule instead of
            // assuming a simpler one.
            let expected = if i == 0 {
                center
            } else if i == last {
                center.saturating_sub(w.saturating_sub(1))
            } else {
                center.saturating_sub(w / 2)
            }
            .clamp(g.x, g.x + g.width.saturating_sub(1)) as usize;
            let label_len = label.chars().count();
            // Each label is several cells wide now, so find it as an exact
            // run of cells rather than one cell's whole symbol.
            let start = (0..row_cells.len().saturating_sub(label_len - 1))
                .find(|&s| row_cells[s..s + label_len].concat() == *label)
                .unwrap_or_else(|| {
                    panic!(
                        "label {label:?} not found on the label row at width {width}: {row_cells:?}"
                    )
                });
            assert_eq!(
                start, expected,
                "at width {width}, label {label:?} rendered at column {start}, \
                 but its point is plotted at column {expected}: {row_cells:?}"
            );
        }
    }

    #[test]
    fn ticks_scale_with_the_available_width() {
        let names = ["HPVB1U"; 76];
        let narrow = ticks_for_width(&names, 40);
        let wide = ticks_for_width(&names, 180);
        assert!(
            wide > narrow,
            "a wider plot earns more labels: {wide} vs {narrow}"
        );
        assert!(wide <= names.len());
        // Never fewer than two, however cramped.
        assert_eq!(ticks_for_width(&names, 1), 2);
    }

    #[test]
    fn tick_labels_handle_short_and_empty_lists() {
        assert!(tick_labels(&[], 6).is_empty());
        let one = tick_labels(&["only"], 6);
        assert_eq!(one, vec!["only"]);
    }

    #[test]
    fn nice_bounds_passes_through_a_degenerate_span() {
        assert_eq!(nice_bounds([1.0, 1.0]), [1.0, 1.0]);
        let nan = nice_bounds([f64::NAN, 1.0]);
        assert!(nan[0].is_nan());
    }

    #[test]
    fn manual_y_overrides_and_clears_back_to_auto() {
        let mut s = PlotState::new();
        s.resolve_y([-1.0, 1.0]);
        s.set_manual_y(-5.0, 5.0);
        assert_eq!(
            s.resolve_y([-100.0, 100.0]),
            [-5.0, 5.0],
            "manual wins over data"
        );
        s.clear_manual_y();
        let back = s.resolve_y([-2.0, 2.0]);
        assert!(
            back[0] <= -2.0 && back[1] >= 2.0,
            "auto starts fresh: {back:?}"
        );
        assert!(back[1] < 5.0, "and is no longer the pinned window");
    }

    #[test]
    fn manual_y_rejects_an_inverted_or_nonfinite_range() {
        let mut s = PlotState::new();
        s.set_manual_y(5.0, 1.0);
        assert_eq!(s.manual_y(), None);
        s.set_manual_y(f64::NAN, 1.0);
        assert_eq!(s.manual_y(), None);
    }

    #[test]
    fn ghosts_fade_with_age_and_never_outshine_the_live_trace() {
        let depth = 8;
        let newest = ghost_keep(0, depth);
        let oldest = ghost_keep(depth - 1, depth);
        assert!(newest > oldest, "older ghosts fade further");
        assert!(newest < 1.0, "no ghost is as bright as the live trace");
        assert!(oldest > 0.0, "the oldest ghost is still drawn");
    }

    #[test]
    fn fade_moves_a_color_toward_the_background() {
        let c = Color::Rgb(200, 100, 50);
        assert_eq!(fade(c, 1.0), c, "keep=1 is unchanged");
        assert_eq!(fade(c, 0.0), theme::BG, "keep=0 is the background");
        let half = fade(c, 0.5);
        assert_ne!(half, c);
        assert_ne!(half, theme::BG);
    }

    #[test]
    fn fmt_value_uses_engineering_form_off_range() {
        assert_eq!(fmt_value(0.0), "0");
        assert_eq!(fmt_value(12.5), "12.50");
        assert_eq!(fmt_value(1.0e6), "1.00e6");
        assert_eq!(fmt_value(f64::NAN), "\u{2014}");
    }

    /// Round 11: the three y-axis limit labels take `scale_color` when set,
    /// and fall back to `theme::FG` (today's behavior) when `None` — the
    /// mechanism the orbit strips build on.
    #[test]
    fn scale_color_tints_the_y_axis_labels_none_keeps_fg() {
        let pts = [(0.0, 0.0), (1.0, 1.0)];
        let trace = Trace::new("t", theme::FG, &pts);
        let base = Plot {
            title: "t".into(),
            traces: vec![trace],
            x: [0.0, 1.0],
            y: [-1.0, 1.0],
            x_labels: vec!["a".into(), "b".into()],
            x_label_colors: Vec::new(),
            point_names: &[],
            scale_color: None,
            no_beam_count: 0,
        };
        let area = Rect::new(0, 0, 30, 12);

        // yb = nice_bounds([-1.0, 1.0]) = [-1.0, 1.0] unchanged (span 2.0
        // rounds outward to a 0.25 step that already contains it), so the
        // bottom label is a fixed, greppable "-1.00".
        let find_label_fg = |plot: &Plot, expect: &str| -> ratatui::style::Color {
            let mut term = Terminal::new(TestBackend::new(30, 12)).unwrap();
            let mut state = PlotState::new();
            term.draw(|f| state.render(f, area, plot)).unwrap();
            let buf = term.backend().buffer();
            let w = buf.area.width as usize;
            let rows: Vec<String> = (0..buf.area.height as usize)
                .map(|y| (0..w).map(|x| buf[(x as u16, y as u16)].symbol()).collect())
                .collect();
            let (y, x) = rows
                .iter()
                .enumerate()
                .find_map(|(y, r)| r.find(expect).map(|b| (y, r[..b].chars().count())))
                .unwrap_or_else(|| panic!("label {expect:?} not found:\n{rows:?}"));
            buf[(x as u16, y as u16)].fg
        };

        assert_eq!(
            find_label_fg(&base, "-1.00"),
            theme::FG,
            "None keeps neutral FG"
        );

        let tinted = Plot {
            scale_color: Some(theme::ORBIT_H),
            ..plot_with(&base)
        };
        assert_eq!(
            find_label_fg(&tinted, "-1.00"),
            theme::ORBIT_H,
            "Some(color) tints the y-axis label"
        );
    }

    /// Clones everything a `Plot<'a>` needs except `scale_color`, from an
    /// existing one — lets the test above build a second `Plot` that
    /// differs only in `scale_color` without fighting borrow lifetimes on
    /// `traces`/`point_names`.
    fn plot_with<'a>(p: &Plot<'a>) -> Plot<'a> {
        Plot {
            title: p.title.clone(),
            traces: Vec::new(),
            x: p.x,
            y: p.y,
            x_labels: p.x_labels.clone(),
            x_label_colors: p.x_label_colors.clone(),
            point_names: p.point_names,
            scale_color: p.scale_color,
            no_beam_count: p.no_beam_count,
        }
    }

    /// Round 13: an empty (or short) `x_label_colors` keeps every label the
    /// existing neutral `theme::DIM` — the default every caller gets, so this is the "existing smoke
    /// untouched" guarantee the round's spec calls for. A populated vec
    /// tints just the flagged label, leaving its neighbor DIM.
    #[test]
    fn x_label_colors_default_dim_and_tints_the_flagged_label() {
        let names: Vec<&'static str> = vec!["A", "B", "C"];
        let pts: Vec<(f64, f64)> = (0..3).map(|i| (i as f64, 0.0)).collect();
        let trace = Trace::new("pos", theme::FG, &pts);
        let base = Plot {
            title: "t".into(),
            traces: vec![trace],
            x: [0.0, 2.0],
            y: [-1.0, 1.0],
            x_labels: vec!["A".into(), "B".into(), "C".into()],
            x_label_colors: Vec::new(),
            point_names: &names,
            scale_color: None,
            no_beam_count: 0,
        };
        let area = Rect::new(0, 0, 30, 12);

        let label_fg = |plot: &Plot, label: &str| -> ratatui::style::Color {
            let mut term = Terminal::new(TestBackend::new(30, 12)).unwrap();
            let mut state = PlotState::new();
            term.draw(|f| state.render(f, area, plot)).unwrap();
            let buf = term.backend().buffer();
            let g = state.graph;
            let row_cells: Vec<&str> = (0..30u16)
                .map(|c| buf[(c, g.y + g.height)].symbol())
                .collect();
            let x = row_cells
                .iter()
                .position(|s| *s == label)
                .unwrap_or_else(|| panic!("label {label:?} not on the label row: {row_cells:?}"));
            buf[(x as u16, g.y + g.height)].fg
        };

        assert_eq!(
            label_fg(&base, "B"),
            theme::DIM,
            "empty x_label_colors keeps DIM"
        );

        let tinted = Plot {
            x_label_colors: vec![None, Some(theme::ALERT), None],
            ..plot_with(&base)
        };
        assert_eq!(
            label_fg(&tinted, "B"),
            theme::ALERT,
            "flagged label tints red"
        );
        assert_eq!(
            label_fg(&tinted, "A"),
            theme::DIM,
            "unflagged neighbor stays DIM"
        );
    }

    /// Round 13: `no_beam_count` appends a red `no beam (n)` chip to the
    /// title row after the trace-label chips; `0` (every other caller,
    /// unchanged) draws no such chip at all.
    #[test]
    fn no_beam_count_appends_a_red_legend_chip_absent_at_zero() {
        let pts = [(0.0, 0.0), (1.0, 1.0)];
        let trace = Trace::new("H pos", theme::ORBIT_H, &pts);
        let base = Plot {
            title: "t".into(),
            traces: vec![trace],
            x: [0.0, 1.0],
            y: [-1.0, 1.0],
            x_labels: vec!["a".into(), "b".into()],
            x_label_colors: Vec::new(),
            point_names: &[],
            scale_color: None,
            no_beam_count: 0,
        };
        let area = Rect::new(0, 0, 40, 12);

        let title_row = |plot: &Plot| -> String {
            let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
            let mut state = PlotState::new();
            term.draw(|f| state.render(f, area, plot)).unwrap();
            let buf = term.backend().buffer();
            (0..40u16).map(|c| buf[(c, 0)].symbol()).collect()
        };

        assert!(
            !title_row(&base).contains("no beam ("),
            "no_beam_count=0 draws no chip"
        );

        let flagged = Plot {
            no_beam_count: 3,
            ..plot_with(&base)
        };
        let row = title_row(&flagged);
        assert!(row.contains("no beam (3)"), "got: {row:?}");
    }
}
