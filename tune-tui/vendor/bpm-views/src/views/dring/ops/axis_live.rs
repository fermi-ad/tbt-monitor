//! The axis box and Pause/Live on the Delivery Ring page.
//!
//! - A click on a plot's y axis (or its `auto`/`set` tag), its title, or `e`
//!   opens the box for that axis; Set, Auto and Fit apply to the plot's
//!   [`crate::widgets::axis::AxisHold`], and a set range stays put through
//!   pulses, orbit switches and Pause/Live.
//! - Pause holds the orbit, the picked BPM arrays and the server's plotted
//!   tune measurement. Health, settings, receipts and the Log stay live.
//!
//! UI state only: nothing here writes a PV.

use super::super::controls::PlotId;
use super::super::state::DringState;
use super::AxisTarget;
use crate::widgets::axis::{AxisDialog, AxisSide, Outcome};
use crate::widgets::dense_plot::DensePlotState;
use bpm_registry::dring::status::fmt_clock_utc;
use bpm_registry::dring::{bpm_at, bpm_pv};
use pv_registry::PvStatus;

pub fn plot_mut(s: &mut DringState, p: PlotId) -> &mut DensePlotState {
    match p {
        PlotId::H => &mut s.h_plot,
        PlotId::V => &mut s.v_plot,
        PlotId::Pos => &mut s.pos_plot,
        PlotId::Int => &mut s.int_plot,
        PlotId::Fft => &mut s.fft_plot,
        PlotId::TuneTrajectory => &mut s.tune.trajectory_plot,
        PlotId::TuneSpectrum => &mut s.tune.spectrum_plot,
    }
}

/// The box's title: which plot, which axis, in what unit.
pub fn axis_title(p: PlotId, side: AxisSide) -> String {
    let plot = match p {
        PlotId::H => "Horizontal",
        PlotId::V => "Vertical",
        PlotId::Pos => "TBT",
        PlotId::Int => "TBT",
        PlotId::Fft => "FFT",
        PlotId::TuneTrajectory => "Tune trajectory",
        PlotId::TuneSpectrum => "Selected-window spectrum",
    };
    let what = match (p, side) {
        (PlotId::Int, _) | (PlotId::H | PlotId::V, AxisSide::Right) => "intensity",
        (PlotId::Fft, _) => "amplitude",
        (PlotId::TuneTrajectory, _) => "Q",
        (PlotId::TuneSpectrum, _) => "power",
        _ => "position (mm)",
    };
    format!("{plot} {what}")
}

/// Opens the box for one axis of a plot, filled with the range shown.
pub fn open_axis(s: &mut DringState, p: PlotId, side: AxisSide) {
    let plot = plot_mut(s, p);
    let shown = match side {
        AxisSide::Left => plot.y_now(),
        AxisSide::Right => plot.axis(side).range().unwrap_or([f64::NAN; 2]),
    };
    let target = AxisTarget::Plot(p, side);
    s.ops.axis = Some(AxisDialog::new(target, axis_title(p, side), shown));
}

/// Opens the box for `t`: a plot's axis, or the waterfall's tune range.
pub fn open_target(s: &mut DringState, t: AxisTarget) {
    match t {
        AxisTarget::Plot(p, side) => open_axis(s, p, side),
        AxisTarget::FallQ => super::fall_actions::open_q_box(s),
        AxisTarget::DonutScale => super::super::donut_ui::open_scale(s),
        AxisTarget::DonutTol => super::super::donut_ui::open_tol(s),
    }
}

/// What the open box asked for: Open keeps it, anything else closes it,
/// Set, Auto and Fit acting on its axis first.
pub fn finish(s: &mut DringState, o: Outcome) {
    if o == Outcome::Open {
        return;
    }
    let Some(dialog) = s.ops.axis.take() else {
        return;
    };
    let AxisTarget::Plot(p, side) = dialog.target else {
        return match dialog.target {
            AxisTarget::FallQ => super::fall_actions::finish_q_box(s, o),
            t => super::super::donut_ui::finish(s, t, o),
        };
    };
    let plot = plot_mut(s, p);
    match (o, side) {
        // A set axis is shown exactly as set: any vertical pan goes.
        (Outcome::Set([lo, hi]), AxisSide::Left) => plot.pin_y(lo, hi),
        (Outcome::Set([lo, hi]), AxisSide::Right) => {
            let _ = plot.axis_mut(side).set(lo, hi);
        }
        // Auto clicked while on auto refits too, as Fit does. Either way the
        // left axis drops a vertical pan, so the refit is what shows.
        (Outcome::Auto, _) => {
            plot.axis_mut(side).auto();
            if side == AxisSide::Left {
                plot.release_y();
            }
        }
        (Outcome::Fit, _) => {
            plot.axis_mut(side).fit();
            if side == AxisSide::Left {
                plot.release_y();
            }
        }
        (Outcome::Cancel | Outcome::Open, _) => {}
    }
}

/// When a reference captured now is from: paused, the held orbit's event
/// (now if it has none), else now.
pub fn capture_time(s: &DringState) -> f64 {
    match s.orbit.event_time {
        Some(t) if s.ops.live.is_paused() => t,
        _ => s.now,
    }
}

/// Pause holds what is shown; Live goes back to the newest.
pub fn toggle_pause(s: &mut DringState) {
    if s.ops.live.is_paused() {
        s.ops.live.live();
    } else {
        let held = if s.view == super::super::state::View::Tune {
            s.tune
                .result
                .as_ref()
                .filter(|r| r.source_time_ms > 0)
                .map(|r| r.source_time_ms as f64 / 1000.0)
        } else {
            s.orbit.event_time
        }
        .map(fmt_clock_utc);
        let now = s.now;
        s.ops.live.pause(now, held);
    }
}

impl DringState {
    /// Paused, and BPM `i` has no held arrays (picked during the pause, or
    /// still waiting when it began) while its PV is not lost: Live loads them.
    pub fn held_back(&self, i: usize) -> bool {
        if !self.ops.live.is_paused() || self.turns(i).is_some_and(|d| !d.position.is_empty()) {
            return false;
        }
        let pv = bpm_pv(bpm_at(i), "POSITION");
        let status = self.feed.sample(&pv).map(|x| x.status);
        !matches!(
            status,
            Some(PvStatus::Disconnected | PvStatus::TypeUnsupported)
        )
    }
}
