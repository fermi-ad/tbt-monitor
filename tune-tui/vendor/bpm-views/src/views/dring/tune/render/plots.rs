//! The server trajectory and the spectrum at one actual center turn.
use super::{plane_color, plane_label, trajectory_points, value, TuneState};
use crate::{
    theme,
    widgets::{
        dense_plot::{render_empty, DensePlot, DenseTrace, XAxis},
        plot::fade,
    },
};
use ratatui::{layout::Rect, Frame};

pub(super) fn render(t: &mut TuneState, f: &mut Frame, area: Rect, fresh: &str) {
    let Some(result) = &t.result else { return };
    let selected_center = t.selected_center();
    let current = matches!(fresh, "LIVE" | "PROCESSING");
    let trace_color = |key: &str| {
        let c = plane_color(key);
        if current {
            c
        } else {
            fade(c, 0.35)
        }
    };
    let left = area.height;
    let trajectory_area = Rect::new(area.x, area.y, area.width, left / 2);
    let spectrum_area = Rect::new(
        area.x,
        trajectory_area.bottom(),
        area.width,
        left - left / 2,
    );
    let selected: Vec<_> = t
        .planes
        .keys()
        .iter()
        .filter_map(|key| result.planes.get(*key).map(|p| (*key, p)))
        .collect();
    let series: Vec<_> = selected
        .iter()
        .map(|(key, p)| (*key, trajectory_points(p)))
        .collect();
    let mut traces = Vec::new();
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (key, (xs, ys)) in &series {
        if let (Some(a), Some(b)) = (xs.first(), xs.last()) {
            lo = lo.min(*a);
            hi = hi.max(*b);
        }
        traces.push(DenseTrace::line(plane_label(key), trace_color(key), ys).coordinates(xs));
    }
    let x_auto = if lo <= hi {
        [lo, hi.max(lo + 1.0)]
    } else {
        [0.0, 1.0]
    };
    let history = if current {
        String::new()
    } else {
        format!(" · HISTORICAL · {fresh}")
    };
    let title = format!(
        "Tune trajectory{history} · window {}/{} · actual center turn",
        t.window + usize::from(t.window_count() > 0),
        t.window_count()
    );
    t.trajectory_plot.render_with_highlight_x(
        f,
        trajectory_area,
        &DensePlot {
            title,
            title_color: theme::FG,
            badges: vec![],
            traces,
            x_auto,
            x_axis: XAxis::Index,
            highlight: None,
            scale_color: None,
        },
        selected_center.map(|c| c as f64),
    );
    let powers: Vec<_> = selected
        .iter()
        .filter_map(|(key, p)| {
            selected_center
                .and_then(|center| p.window_at(center))
                .map(|w| {
                    (
                        *key,
                        *p,
                        w,
                        w.spectrum_power
                            .iter()
                            .map(|x| x.unwrap_or(f64::NAN))
                            .collect::<Vec<_>>(),
                    )
                })
        })
        .collect();
    if !powers
        .iter()
        .any(|(_, _, _, bins)| bins.iter().any(|v| v.is_finite()))
    {
        render_empty(
            f,
            spectrum_area,
            &format!("Selected-window power spectrum{history}"),
            if selected_center.is_some() {
                "No spectral power at this center turn"
            } else {
                "No window available"
            },
        );
        return;
    }
    let mut traces = Vec::new();
    let mut badges = Vec::new();
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (key, p, w, power) in &powers {
        if let (Some(a), Some(b)) = (p.spectrum_tune.first(), p.spectrum_tune.last()) {
            lo = lo.min(*a);
            hi = hi.max(*b);
        }
        traces.push(
            DenseTrace::line(plane_label(key), trace_color(key), power)
                .coordinates(&p.spectrum_tune),
        );
        badges.push((
            format!(
                "{} {} [{},{}) c{} Q{} peak/median {} beam{}",
                plane_label(key),
                w.state,
                w.start_turn,
                w.end_turn_exclusive,
                w.center_turn,
                value(w.q.filter(|_| w.ok()), 4),
                value(w.confidence, 1),
                value(
                    if t.browser.origin == super::super::browser::Origin::Replay {
                        None
                    } else {
                        w.beam_fraction
                    },
                    2
                )
            ),
            plane_color(key),
        ));
    }
    let x_auto = if lo == hi {
        [lo - 0.01, hi + 0.01]
    } else {
        [lo, hi]
    };
    t.spectrum_plot.render(
        f,
        spectrum_area,
        &DensePlot {
            title: format!("Power spectrum{history} · shared result"),
            title_color: theme::FG,
            badges,
            traces,
            x_auto,
            x_axis: XAxis::Tune,
            highlight: None,
            scale_color: None,
        },
    );
}
