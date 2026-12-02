//! The orbit donut, shared by the Delivery Ring and Booster pages: a page's
//! orbits drawn as loops around the ring (H out of the ring plane's radius,
//! V above it), the newest bright and older ones fading, against a reference
//! loop, with stats that say whether the beam is on that reference.
//!
//! The widget owns its state ([`DonutState`]) and its click targets
//! ([`Hits`], recorded while drawing); the page hands it every orbit it has
//! ([`DonutInput`], oldest first) and opens the axis dialog when an event
//! asks for it. Text rows are [`super::donut_rows`] and
//! [`super::donut_stats`], the picture
//! [`super::donut_paint`], pointer and keys [`super::donut_input`], the
//! reference and stats [`super::donut_ref`]. Nothing here writes anything.

pub use super::donut_input::{key, mouse};
use super::donut_paint::{self, Scene};
pub use super::donut_ref::stats;
use super::{donut_ref, donut_rows, donut_stats};
use crate::widgets::axis::AxisHold;
use bpm_registry::orbit3d::{valid, Orbit3, RefKind};
use ratatui::layout::Rect;
use ratatui::Frame;
use tui_gfx::camera::{Camera, View3};

/// Which loops draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Planes {
    H,
    V,
    Both,
}

impl Planes {
    pub fn h(self) -> bool {
        self != Planes::V
    }
    pub fn v(self) -> bool {
        self != Planes::H
    }
}

#[derive(Debug, Clone)]
pub struct DonutState {
    pub cam: Camera,
    pub view: View3,
    /// Orbits shown, the newest `count`: `min(pick, avail)`, set by
    /// [`DonutState::follow`] and [`DonutState::set_count`]. Read it; to
    /// change it call `set_count`.
    pub count: usize,
    pub planes: Planes,
    /// mm range whose top reaches a quarter of the ring radius.
    pub scale: AxisHold,
    /// Max |orbit − reference| that is still on the reference, mm.
    pub tol: f64,
    /// The operator's pick; `None` is all (follows new orbits).
    pub(crate) want: Option<usize>,
    /// The orbits there were at the last [`DonutState::follow`].
    pub(crate) avail: usize,
    /// A slider drag in progress.
    pub(crate) slide: bool,
    /// Ring units per mm, as last drawn.
    pub(crate) k: f32,
}

impl DonutState {
    /// Tilt, both planes, auto scale, all orbits.
    pub fn new(tol: f64) -> Self {
        DonutState {
            cam: Camera::default(),
            view: View3::Tilt,
            count: 0,
            planes: Planes::Both,
            scale: AxisHold::default(),
            tol,
            want: None,
            avail: 0,
            slide: false,
            k: 0.25,
        }
    }

    /// The page now has `avail` orbits: all stays all, a pick is kept
    /// (shown as `min(pick, avail)`, so it survives an empty stack), and the
    /// count is 0 only when there are none. [`draw`] calls it.
    pub fn follow(&mut self, avail: usize) {
        self.avail = avail;
        self.count = self.want.map_or(avail, |w| w.min(avail));
    }

    /// Show the newest `n` of `avail`: `n >= avail` is all, else a pick of
    /// at least 1.
    pub fn set_count(&mut self, n: usize, avail: usize) {
        self.want = (n < avail).then_some(n.max(1));
        self.follow(avail);
    }

    /// Ring units per mm of the last draw: `0.25 / hi` of the scale.
    pub fn ring_units(&self) -> f32 {
        self.k
    }

    /// The newest `count` of `orbits` (oldest first): what is drawn and what
    /// the stats and the mean reference cover.
    pub fn shown<'b>(&self, orbits: &[&'b Orbit3]) -> Vec<&'b Orbit3> {
        orbits[orbits.len().saturating_sub(self.count)..].to_vec()
    }

    pub(crate) fn set_view(&mut self, v: View3) {
        self.cam.preset(v);
        self.view = v;
    }
}

/// What a click on a target does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Planes(Planes),
    View(View3),
    Scale,
    Tolerance,
    Less,
    More,
    Slider,
    Plot,
}

/// The widget's click targets, recorded by [`draw`].
pub type Hits = Vec<(Rect, Hit)>;

/// Everything the page has, oldest orbit first; mm, NaN or 999 sentinels are gaps.
pub struct DonutInput<'a> {
    pub orbits: Vec<&'a Orbit3>,
    /// H reference, indexed like `Orbit3::h`.
    pub reference: Vec<f64>,
    pub reference_v: Vec<f64>,
    /// `Mean(_)`: the widget takes the mean of the orbits it shows itself
    /// (the page's `reference` vectors and number are ignored), so the label
    /// and the band always agree; under 2 shown orbits there is none.
    pub ref_kind: RefKind,
    /// Said after the reference words, e.g. `(different times)`.
    pub ref_note: Option<&'a str>,
    pub h_names: &'a [String],
    pub v_names: &'a [String],
    /// BPM positions around the ring (azimuths are `index / n_ring`).
    pub n_ring: usize,
    /// `h_ring_index[k]`: H BPM k's index in the page's ring order.
    pub h_ring_index: &'a [usize],
    pub v_ring_index: &'a [usize],
    /// The page's Pause: the page stops feeding orbits; the widget draws
    /// the same either way.
    pub paused: bool,
}

/// What the page should do after an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DonutEvent {
    None,
    Changed,
    /// Open the axis dialog for the tolerance (one number).
    Tolerance,
    /// Open the axis dialog for the scale.
    Scale,
}

/// Largest |offset| over the shown orbits (both planes) and the reference.
fn largest(shown: &[&Orbit3], input: &DonutInput) -> Option<f64> {
    let all = shown
        .iter()
        .flat_map(|o| o.h.iter().chain(&o.v))
        .chain(&input.reference)
        .chain(&input.reference_v);
    let m = all
        .filter(|x| valid(**x))
        .fold(f64::NAN, |m, x| m.max(x.abs()));
    m.is_finite().then_some(m)
}

/// The pages offer the 3D view only where the terminal draws pixels (the
/// kitty graphics tier: Ghostty, kitty, WezTerm). In xterm (the ACNET
/// console) and tmux it is not offered at all.
#[cfg(not(test))]
pub fn available() -> bool {
    tui_gfx::mode() == tui_gfx::Mode::Kitty
}

/// In tests the tier is chosen per thread (`test_env::pixels`, `tier`); a
/// test that chose none is in the text tier, whatever mode another set.
#[cfg(test)]
pub fn available() -> bool {
    crate::test_env::tier_override().unwrap_or(false)
}

/// What a page says when the 3D view is asked for in a text terminal.
pub const NEEDS_PIXELS: &str = "3D needs a pixel terminal (Ghostty or kitty)";

/// The widget in `area`; `hits` is emptied and refilled with its targets.
pub fn draw(f: &mut Frame, area: Rect, st: &mut DonutState, input: &DonutInput, hits: &mut Hits) {
    hits.clear();
    st.follow(input.orbits.len());
    let n = st.avail;
    let resolved = donut_ref::resolve(st, input);
    let input = resolved.as_ref().unwrap_or(input);
    if area.height < 3 || area.width < 20 {
        return;
    }
    let shown = st.shown(&input.orbits);
    let r = st.scale.resolve(largest(&shown, input).map(|m| [0.0, m]));
    let hi = r[0].abs().max(r[1].abs());
    st.k = if hi.is_finite() && hi > 0.0 {
        (0.25 / hi) as f32
    } else {
        0.25
    };
    let sh = st
        .planes
        .h()
        .then(|| donut_ref::plane(st, input, false))
        .flatten();
    let sv = st
        .planes
        .v()
        .then(|| donut_ref::plane(st, input, true))
        .flatten();

    let lines = u16::from(st.planes.h()) + u16::from(st.planes.v()) + 1;
    let lines = lines.min(area.height.saturating_sub(3));
    let wide = area.width >= 110;
    let side = if wide { 24 } else { 0 };
    let plot = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width - side,
        height: area.height - 2 - lines,
    };
    donut_rows::control_row(f, hits, st, Rect { height: 1, ..area });
    let slider = Rect {
        y: plot.y + plot.height,
        height: 1,
        ..area
    };
    donut_rows::slider_row(f, hits, st, slider, n);
    let text = Rect {
        y: slider.y + 1,
        height: lines,
        ..area
    };
    donut_stats::stats_lines(f, st, input, [sh.as_ref(), sv.as_ref()], text, !wide);
    if wide {
        let col = Rect {
            x: plot.x + plot.width + 1,
            width: side - 1,
            ..plot
        };
        donut_stats::worst_column(f, st, input, [sh.as_ref(), sv.as_ref()], col);
    }
    donut_rows::blank(f, plot);
    hits.push((plot, Hit::Plot));
    if shown.is_empty() {
        donut_rows::note(f, plot, "no orbits yet");
        return;
    }
    let (pw, ph) = tui_gfx::canvas_px(plot);
    let scene = Scene::new(st, input, &shown, [sh.as_ref(), sv.as_ref()]);
    if let Some(c) = donut_paint::paint(&scene, pw, ph) {
        tui_gfx::show(f, plot, c);
    }
}
