use std::env;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols::Marker,
    text::{Line, Span},
    widgets::{Axis, Block, Chart, Dataset, GraphType, Paragraph, Wrap},
};

use crate::{
    app::App,
    data::{SLOTS, Samples, Shot, TurnRange, bpm_names, segments},
    ioc::CaptureView,
    prefs::{Screen, View},
};

const H: Color = Color::Cyan;
const V: Color = Color::Magenta;
const DIM: Color = Color::DarkGray;

pub fn draw(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    if area.height < 12 || area.width < 40 {
        frame.render_widget(
            Paragraph::new("Resize the terminal to at least 40 × 12"),
            area,
        );
        return;
    }
    let [header, nav, body, status, shortcuts] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(if area.width >= 100 { 1 } else { 2 }),
    ])
    .areas(area);
    let revision = env::var("TUNE_TUI_REVISION")
        .ok()
        .map(|s| format!(" · {}", clean(&s)))
        .unwrap_or_default();
    frame.render_widget(
        Line::from(vec![
            Span::styled(
                "Delivery Ring",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" · tune-tui{revision} · READ ONLY")),
        ]),
        header,
    );
    let choices = [
        (Screen::Live, "F1 Live"),
        (Screen::Saved, "F2 Saved shots"),
        (Screen::Orbit, "F3 Current orbit"),
        (Screen::Spec, "F4 Shared spec"),
    ];
    let nav_items: Vec<_> = choices
        .into_iter()
        .flat_map(|(screen, label)| {
            let style = if app.prefs.screen == screen {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(DIM)
            };
            [Span::styled(label, style), Span::raw("  ")]
        })
        .collect();
    frame.render_widget(Line::from(nav_items), nav);
    match app.prefs.screen {
        Screen::Live => live(frame, body, app),
        Screen::Saved => saved(frame, body, app),
        Screen::Orbit => current_orbit(frame, body, app),
        Screen::Spec => spec(frame, body, app),
    }
    let (message, color) = if let Some(edit) = &app.edit {
        (
            format!(
                "{}   {}▏{}",
                edit.prompt(),
                edit.text,
                edit.error
                    .as_deref()
                    .map(|error| format!("  {error}"))
                    .unwrap_or_default()
            ),
            Color::Yellow,
        )
    } else if let Some(error) = &app.error {
        (clean(error), Color::Yellow)
    } else if let Some(notice) = &app.notice {
        (clean(notice), Color::Green)
    } else {
        (format!("IOC {}", app.endpoint), DIM)
    };
    frame.render_widget(
        Paragraph::new(message).style(Style::default().fg(color)),
        status,
    );
    let keys = if app.edit.is_some() {
        "Enter Apply · Esc Cancel"
    } else {
        match app.prefs.screen {
            Screen::Live => {
                "1/2/3 Plot · s/k Turns · r Range · ←/→ Shot · p Hold · n Depth · x/y/b Plane · [/] BPM · f Full spill · S Save defaults · q Quit"
            }
            Screen::Saved => {
                "↑/↓ Shot · PgUp/PgDn Page · 2/3 Tune/orbit · f Refit/compare · k/r Turns · F5 Refresh · [/] BPM · S Save defaults · q Quit"
            }
            Screen::Orbit => "[/] BPM · x/y/b Plane · F5 Refresh · S Save defaults · q Quit",
            Screen::Spec => "↑/↓ PgUp/PgDn Scroll · F5 Refresh · q Quit",
        }
    };
    frame.render_widget(
        Paragraph::new(keys)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(DIM)),
        shortcuts,
    );
}

fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn live(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let [top, plot] = Layout::vertical([Constraint::Length(2), Constraint::Min(3)]).areas(area);
    let title = format!(
        "{} · Turns {} · Depth {} · {}",
        app.prefs.view.name(),
        app.prefs.range,
        app.prefs.depth,
        if app.paused {
            "HELD"
        } else if app.error.is_some() {
            "RECONNECTING"
        } else {
            "LIVE"
        }
    );
    let summary = app.selected_live().map(|shot| {
        let count = app.live.as_ref().map_or(0, |(_, page)| page.shots.len());
        format!(
            "Shot {}/{} · {} · {}",
            app.live_index + 1,
            count,
            shot_stamp(shot.source_time_ms),
            clean(&shot.id)
        )
    });
    frame.render_widget(
        Paragraph::new(format!("{title}\n{}", summary.as_deref().unwrap_or(""))),
        top,
    );
    let Some((_, page)) = &app.live else {
        frame.render_widget(
            Paragraph::new("Waiting for recent injections from the IOC"),
            plot,
        );
        return;
    };
    let Some(shot) = app.selected_live() else {
        frame.render_widget(
            Paragraph::new("No confirmed injections in the recent history"),
            plot,
        );
        return;
    };
    let indices = app.prefs.planes.indices();
    let regions = Layout::vertical(
        indices
            .iter()
            .map(|_| Constraint::Ratio(1, indices.len() as u32)),
    )
    .split(plot);
    for (&plane, &region) in indices.iter().zip(regions.iter()) {
        match app.prefs.view {
            View::ByShot => by_shot(frame, region, app, plane, &page.shots),
            View::Tune => tune(frame, region, shot, plane, app.prefs.range, app.full_spill),
            View::Orbit if app.live_orbit_is_current() => {
                let row = shot.planes.get(plane);
                orbit(
                    frame,
                    region,
                    plane,
                    app.orbit_slot,
                    &row.orbit,
                    row.orbit_counts.as_deref(),
                );
            }
            View::Orbit => frame.render_widget(
                Paragraph::new("Waiting for orbit data for the selected range"),
                region,
            ),
        }
    }
}

fn by_shot(frame: &mut Frame<'_>, area: Rect, app: &App, plane: usize, shots: &[Shot]) {
    let endpoints: Vec<_> = shots
        .iter()
        .map(|shot| shot.planes.get(plane).endpoints(app.prefs.range))
        .collect();
    let mut traces = vec![
        endpoints
            .iter()
            .enumerate()
            .map(|(i, &(_, _, delta))| (i as f64 + 1.0, delta))
            .collect::<Samples>(),
    ];
    let mut colors = vec![plane_color(plane)];
    if app.endpoint_values {
        traces = vec![
            endpoints
                .iter()
                .enumerate()
                .map(|(i, &(first, _, _))| (i as f64 + 1.0, first))
                .collect(),
            endpoints
                .iter()
                .enumerate()
                .map(|(i, &(_, last, _))| (i as f64 + 1.0, last))
                .collect(),
        ];
        colors = vec![plane_color(plane), Color::Yellow];
    }
    let label = if app.endpoint_values {
        "First Q / last Q (yellow)"
    } else {
        "Last Q − first Q"
    };
    let selected = endpoints
        .get(app.live_index)
        .copied()
        .unwrap_or((None, None, None));
    let selected_value = if app.endpoint_values {
        format!("first {} · last {}", q(selected.0), q(selected.1))
    } else {
        selected
            .2
            .map(|d| format!("ΔQ {d:+.6}"))
            .unwrap_or_else(|| "ΔQ —".to_owned())
    };
    plot(
        frame,
        area,
        Plot {
            title: format!("{} · {label} · {selected_value}", plane_name(plane)),
            traces: &traces,
            colors: &colors,
            x: [1.0, shots.len().max(2) as f64],
            labels: vec![Line::from("1"), Line::from(shots.len().max(2).to_string())],
            marker: Some((app.live_index as f64 + 1.0, selected.2.unwrap_or(0.0)))
                .filter(|_| !app.endpoint_values && selected.2.is_some()),
        },
    );
}

fn tune(
    frame: &mut Frame<'_>,
    area: Rect,
    shot: &Shot,
    plane: usize,
    range: TurnRange,
    full: bool,
) {
    let data = shot.planes.get(plane);
    if full {
        let x = [
            0.0,
            data.trajectory.last().map_or(1.0, |&(x, _)| x).max(1.0),
        ];
        return plot(
            frame,
            area,
            Plot {
                title: format!("{} · Full spill tune", plane_name(plane)),
                traces: std::slice::from_ref(&data.trajectory),
                colors: &[plane_color(plane)],
                x,
                labels: turn_labels(x),
                marker: None,
            },
        );
    }
    let fit = data.fit_summary(range, shot.early_tune_evidence.as_deref());
    let peak_label = fit
        .peak
        .map(|(value, at)| format!(" · Peak {value:+.5} @ {at:.1}"))
        .unwrap_or_default();
    let last = fit
        .last_center
        .map(|at| format!(" · Last {at:.1}"))
        .unwrap_or_default();
    let unknown = if fit.unknown == 0 {
        String::new()
    } else {
        format!(" · {} unknown", fit.unknown)
    };
    let [status, detail, inner] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(area.height > 5)),
        Constraint::Min(1),
    ])
    .areas(area);
    frame.render_widget(
        Line::from(format!(
            "{} {}/{} · {} coverage gaps · {} quality rejects{unknown}",
            plane_name(plane),
            fit.accepted,
            fit.scheduled,
            fit.coverage_gaps,
            fit.quality_rejects,
        )),
        status,
    );
    let reason = fit
        .trailing_reason
        .map(|(message, count)| format!(" · Late {} ({count})", clean(&message.replace('_', " "))))
        .unwrap_or_default();
    frame.render_widget(
        Line::from(
            format!("{last}{peak_label}{reason}")
                .trim_start_matches(" · ")
                .to_owned(),
        )
        .style(Style::default().fg(DIM)),
        detail,
    );
    let x = [
        f64::from(range.start),
        f64::from(range.end.max(range.start + 1)),
    ];
    let curve = data.early_curve(range);
    let marker = fit.peak.and_then(|(_, at)| {
        curve
            .iter()
            .find_map(|&(turn, value)| (turn == at).then_some(value).flatten().map(|q| (at, q)))
    });
    plot(
        frame,
        inner,
        Plot {
            title: format!("{} · Fractional tune", plane_name(plane)),
            traces: &[curve],
            colors: &[plane_color(plane)],
            x,
            labels: turn_labels(x),
            marker,
        },
    );
}

fn saved(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let [meta, detail] = Layout::vertical([Constraint::Length(3), Constraint::Min(3)]).areas(area);
    let Some(shot) = app.selected_saved() else {
        let message = if app
            .saved
            .as_ref()
            .is_some_and(|page| page.entries.is_empty())
        {
            "No saved shots on this page"
        } else {
            "Waiting for saved shots from the IOC"
        };
        frame.render_widget(Paragraph::new(message), meta);
        return;
    };
    let rows = app.saved.as_ref().map_or(0, |p| p.entries.len());
    let view = app.visible_capture();
    let quality = format!(
        "Accepted {}{}",
        if shot.accepted_h { "H" } else { "—" },
        if shot.accepted_v { "V" } else { "—" }
    );
    let detail_label = match view {
        Some(view) => {
            let meaning = if view.refit {
                "Refit"
            } else {
                view.waveforms.describe()
            };
            let threshold = view
                .capture
                .effective_spec
                .pointer("/quality/beam_threshold_override");
            let threshold = threshold
                .and_then(|t| t.as_f64())
                .map(|t| format!(" · Threshold {t}"))
                .unwrap_or_default();
            format!("{meaning}{threshold} · {quality}")
        }
        None => "Loading shot".to_owned(),
    };
    let waiting = if app.refit_in_progress() {
        " · Refit running"
    } else {
        ""
    };
    frame.render_widget(Paragraph::new(format!(
        "Saved shots · Page {} · {}/{} · {} · {} \n{} · Generation {} · Spec r{} · Turns {}{waiting}\n{}",
        app.saved_page_number(), app.saved_index + 1, rows, shot_stamp(shot.source_time_ms), clean(&shot.id),
        detail_label, shot.generation, shot.configuration_revision, app.prefs.range,
        app.refit_threshold.map(|t| format!("Private refit threshold {t}")).unwrap_or_default(),
    )), meta);
    let Some(view) = view else { return };
    let indices = app.prefs.planes.indices();
    let regions = Layout::vertical(
        indices
            .iter()
            .map(|_| Constraint::Ratio(1, indices.len() as u32)),
    )
    .split(detail);
    for (&plane, &region) in indices.iter().zip(regions.iter()) {
        let shot = view.orbit.as_ref().and_then(|page| page.shots.first());
        match app.prefs.view {
            View::Orbit => {
                if let Some(shot) = shot {
                    let row = shot.planes.get(plane);
                    orbit(
                        frame,
                        region,
                        plane,
                        app.orbit_slot,
                        &row.orbit,
                        row.orbit_counts.as_deref(),
                    );
                } else {
                    frame.render_widget(
                        Paragraph::new(format!("{} · Orbit unavailable", plane_name(plane))),
                        region,
                    );
                }
            }
            View::ByShot => {
                let row = view.capture.planes.get(plane);
                frame.render_widget(
                    Paragraph::new(format!(
                        "{} Q {} · {}\n{}",
                        plane_name(plane),
                        q(row.q),
                        clean(&row.state),
                        clean(&row.reasons.join(" · "))
                    )),
                    region,
                );
            }
            View::Tune => {
                if let Some(shot) = shot.filter(|_| !view.refit) {
                    tune(frame, region, shot, plane, app.prefs.range, false);
                } else {
                    saved_tune(frame, region, plane, view);
                }
            }
        }
    }
}

fn saved_tune(frame: &mut Frame<'_>, area: Rect, plane: usize, view: &CaptureView) {
    let data = view.capture.planes.get(plane);
    let curve = data.curve();
    let x = [0.0, curve.last().map_or(1.0, |&(x, _)| x).max(1.0)];
    let label = if view.refit {
        "Retained waveform refit"
    } else {
        "Recorded full spill"
    };
    plot(
        frame,
        area,
        Plot {
            title: format!(
                "{} · {label} · Q {} · {}",
                plane_name(plane),
                q(data.q),
                clean(&data.state)
            ),
            traces: &[curve],
            colors: &[plane_color(plane)],
            x,
            labels: turn_labels(x),
            marker: None,
        },
    );
}

fn current_orbit(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let [meta, detail] = Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(area);
    frame.render_widget(Line::from("Current orbit · DISPLAY"), meta);
    let Some(reading) = &app.current_orbit else {
        frame.render_widget(
            Paragraph::new("Waiting for current orbit from the IOC"),
            detail,
        );
        return;
    };
    let indices = app.prefs.planes.indices();
    let regions = Layout::vertical(
        indices
            .iter()
            .map(|_| Constraint::Ratio(1, indices.len() as u32)),
    )
    .split(detail);
    for (&plane, &region) in indices.iter().zip(regions.iter()) {
        let values = if plane == 0 { &reading.h } else { &reading.v };
        orbit(frame, region, plane, app.orbit_slot, values, None);
    }
}

fn orbit(
    frame: &mut Frame<'_>,
    area: Rect,
    plane: usize,
    slot: usize,
    values: &[Option<f64>],
    counts: Option<&[u16]>,
) {
    let [meta, inner] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    let names = bpm_names(plane);
    let watched = if plane == 0 { 1 } else { 2 };
    let sample = |i: usize| values.get(i).copied().flatten();
    let readout = |i: usize| {
        let position = sample(i)
            .map(|v| format!("{v:+.3} mm"))
            .unwrap_or_else(|| "gap".to_owned());
        let support = counts
            .and_then(|counts| counts.get(i))
            .map(|n| format!(" · {n} turns"))
            .unwrap_or_default();
        format!("{} slot {} {position}{support}", names[i], i + 1)
    };
    let context = if watched == slot {
        String::new()
    } else {
        format!(" · {}", readout(watched))
    };
    frame.render_widget(
        Line::from(format!(
            "{} · {}{context}",
            plane_name(plane),
            readout(slot)
        )),
        meta,
    );
    let curve: Samples = values
        .iter()
        .enumerate()
        .map(|(i, &value)| (i as f64 + 1.0, value))
        .collect();
    plot(
        frame,
        inner,
        Plot {
            title: format!("{} · Position (mm)", plane_name(plane)),
            traces: &[curve],
            colors: &[plane_color(plane)],
            x: [1.0, SLOTS as f64],
            labels: [0, 15, 30, 45, 59].map(|i| Line::from(names[i])).to_vec(),
            marker: sample(slot).map(|v| (slot as f64 + 1.0, v)),
        },
    );
}

fn spec(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let [title, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
    let heading = app
        .spec
        .as_ref()
        .map(|spec| {
            format!(
                "Accepted measurement spec · Revision {} · Read only",
                spec["revision"],
            )
        })
        .unwrap_or_else(|| "Waiting for the accepted measurement spec".to_owned());
    frame.render_widget(Line::from(heading), title);
    if let Some(spec) = &app.spec {
        let text = serde_json::to_string_pretty(&spec["spec"]).unwrap_or_default();
        let offset = app.spec_scroll.min(
            u16::try_from(text.lines().count())
                .unwrap_or(u16::MAX)
                .saturating_sub(1),
        );
        frame.render_widget(
            Paragraph::new(text)
                .scroll((offset, 0))
                .wrap(Wrap { trim: false }),
            body,
        );
    }
}

struct Plot<'a> {
    title: String,
    traces: &'a [Samples],
    colors: &'a [Color],
    x: [f64; 2],
    labels: Vec<Line<'a>>,
    marker: Option<(f64, f64)>,
}

fn plot(frame: &mut Frame<'_>, area: Rect, plot: Plot<'_>) {
    if area.height < 3 || area.width < 20 {
        frame.render_widget(Line::from(plot.title), area);
        return;
    }
    let traces: Vec<_> = plot.traces.iter().map(|trace| segments(trace)).collect();
    let y_range =
        traces
            .iter()
            .flatten()
            .flatten()
            .fold(None, |bounds: Option<[f64; 2]>, &(_, y)| {
                Some(bounds.map_or([y, y], |[lo, hi]| [lo.min(y), hi.max(y)]))
            });
    let Some([low, high]) = y_range else {
        frame.render_widget(
            Paragraph::new("No qualified values").block(Block::bordered().title(plot.title)),
            area,
        );
        return;
    };
    let span = (high - low).max(low.abs() * 0.001).max(0.0001);
    let y = [low - span * 0.07, high + span * 0.07];
    let markers: Vec<_> = plot.marker.into_iter().collect();
    let mut datasets = Vec::new();
    for (trace, &color) in traces.iter().zip(plot.colors) {
        for component in trace {
            datasets.push(
                Dataset::default()
                    .marker(Marker::Braille)
                    .graph_type(if component.len() > 1 {
                        GraphType::Line
                    } else {
                        GraphType::Scatter
                    })
                    .style(Style::default().fg(color))
                    .data(component),
            );
        }
    }
    if !markers.is_empty() {
        datasets.push(
            Dataset::default()
                .marker(Marker::Block)
                .graph_type(GraphType::Scatter)
                .style(Style::default().fg(Color::Yellow))
                .data(&markers),
        );
    }
    frame.render_widget(
        Chart::new(datasets)
            .block(Block::bordered().title(plot.title))
            .x_axis(
                Axis::default()
                    .bounds(plot.x)
                    .labels(plot.labels)
                    .style(Style::default().fg(DIM)),
            )
            .y_axis(
                Axis::default()
                    .bounds(y)
                    .labels([
                        Line::from(format!("{:.5}", y[0])),
                        Line::from(format!("{:.5}", y[1])),
                    ])
                    .style(Style::default().fg(DIM)),
            ),
        area,
    );
}

fn plane_color(plane: usize) -> Color {
    [H, V][plane]
}

fn plane_name(plane: usize) -> &'static str {
    ["H", "V"][plane]
}

fn q(value: Option<f64>) -> String {
    value
        .map(|v| format!("{v:.6}"))
        .unwrap_or_else(|| "—".to_owned())
}

fn turn_labels(x: [f64; 2]) -> Vec<Line<'static>> {
    vec![
        Line::from(format!("{:.0}", x[0])),
        Line::from(format!("{:.0}", x[1])),
    ]
}

fn shot_stamp(source_ms: u64) -> String {
    let time = source_ms / 1000 % 86_400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}
