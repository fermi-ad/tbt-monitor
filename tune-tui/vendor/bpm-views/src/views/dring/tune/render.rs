use super::{
    transport::{plane_label, Planes},
    TuneAction, TuneState,
};
use crate::theme;
use crate::views::dring::{
    feed::Feed,
    ui::{chip, fg, put, Tone},
    Action, Ui,
};
use bpm_registry::dring::tune_result::PlaneResult;
use ratatui::{layout::Rect, style::Color, Frame};
use serde_json::Value;

mod capture_browser;
mod confirmation;
mod details;
mod injection;
mod plots;
mod recent;
mod settings;
pub(super) use recent::{render as render_recent, RecentPlots};
pub(super) fn button(
    f: &mut Frame,
    ui: &mut Ui,
    area: Rect,
    x: u16,
    text: &str,
    tone: Tone,
    a: TuneAction,
) -> u16 {
    chip(
        f,
        &mut ui.hits,
        x,
        area.y,
        area.x + area.width,
        text,
        tone,
        Action::Tune(a),
    )
}
pub(super) fn line(f: &mut Frame, area: Rect, row: u16, text: &str, color: Color) {
    if row < area.height {
        put(f, area.x, area.y + row, area.width, text, fg(color));
    }
}
fn value(v: Option<f64>, decimals: usize) -> String {
    v.filter(|v| v.is_finite())
        .map_or("—".into(), |v| format!("{v:.decimals$}"))
}
fn age_text(t: &TuneState, feed: &Feed, now: f64) -> String {
    t.source_age_ms(feed, now)
        .map_or("—".into(), |v| format!("{:.1}s", v / 1000.0))
}
fn plane_color(key: &str) -> Color {
    if key == "H" {
        theme::ORBIT_H
    } else {
        theme::ORBIT_V
    }
}

pub fn render(t: &mut TuneState, feed: &Feed, now: f64, ui: &mut Ui, f: &mut Frame, area: Rect) {
    if area.width < 20 || area.height < 3 {
        return;
    }
    if t.recent.open {
        recent::render(t, ui, f, area, now);
        return;
    }
    if t.browser.open {
        capture_browser::render(t, ui, f, area);
        return;
    }
    if t.confirming {
        confirmation::render(t, feed, ui, f, area);
        return;
    }
    if t.editor.open {
        settings::render(t, feed, ui, f, area);
        return;
    }
    if t.details_open {
        details::render(t, feed, now, ui, f, area);
        return;
    }
    let row = Rect { height: 1, ..area };
    let mut x = area.x;
    for (label, action) in [
        ("Previous", TuneAction::CapturePrevious),
        ("Next", TuneAction::CaptureNext),
        ("Live", TuneAction::CaptureLive),
        ("Recent injections", TuneAction::Recent),
        ("History", TuneAction::History),
        ("Replay", TuneAction::Replay),
    ] {
        x = button(f, ui, row, x, label, Tone::Plain, action);
    }
    if t.browser.archive_id.is_some() {
        button(
            f,
            ui,
            row,
            x,
            "Replay linked",
            Tone::Plain,
            TuneAction::ReplayCandidate,
        );
    } else if t.browser.original.is_some() {
        button(f, ui, row, x, "Original", Tone::Plain, TuneAction::Original);
    }
    let row = Rect {
        y: area.y + 1,
        ..row
    };
    let mut x = area.x;
    for p in [Planes::X, Planes::Y, Planes::Both] {
        x = button(
            f,
            ui,
            row,
            x,
            p.label(),
            if t.planes == p { Tone::On } else { Tone::Plain },
            TuneAction::Plane(p),
        );
    }
    x = button(f, ui, row, x, "<", Tone::Plain, TuneAction::Window(-1));
    x = button(f, ui, row, x, ">", Tone::Plain, TuneAction::Window(1));
    x = button(f, ui, row, x, "Settings", Tone::Plain, TuneAction::Settings);
    button(f, ui, row, x, "Details", Tone::Plain, TuneAction::Details);
    let mut x = area.x;
    let row = Rect {
        y: area.y + 2,
        height: 1,
        ..area
    };
    if let Some(r) = &t.result {
        for (name, path) in [
            ("X N", "/planes/H/n"),
            ("Y N", "/planes/V/n"),
            ("Trace window", "/trajectory/window_turns"),
            ("Trace step", "/trajectory/step_turns"),
            ("Fit window", "/selection/window_turns"),
            ("X band", "/planes/H/trajectory_band"),
            ("Y band", "/planes/V/trajectory_band"),
        ] {
            let Some(value) = r.effective_spec.pointer(path) else {
                continue;
            };
            let text = format!("{name} {value}");
            x = button(
                f,
                ui,
                row,
                x,
                &text,
                Tone::Plain,
                TuneAction::EditPath(path),
            );
        }
    }
    let fresh = t.freshness(feed, now);
    let current = matches!(fresh, "LIVE" | "PROCESSING");
    let color = if current { theme::OK } else { theme::WARN };
    let age = age_text(t, feed, now);
    let mut status = format!("{fresh} · source age {age}");
    if let Some(r) = &t.result {
        status.push_str(&format!(" · result settings r{}", r.configuration_revision));
        if let Some(a) = &t.accepted {
            status.push_str(&format!(" · accepted r{}", a.revision));
        }
        if let Some(profile) = r.effective_spec.get("profile").and_then(Value::as_str) {
            status.push_str(&format!(" · {profile}"));
        }
    }
    status = format!("Long tune {} · {status}", t.service_freshness(feed, now));
    line(f, area, 3, &status, color);
    if let Some(r) = &t.result {
        let stamp = bpm_registry::files::utc_stamp(r.source_time_ms as f64 / 1000.0);
        let age = (now - r.source_time_ms as f64 / 1000.0).max(0.0);
        line(
            f,
            area,
            4,
            &format!(
                "Capture {stamp} · age {age:.1}s · {} · r{} · +{} new IDs · {} recent",
                r.acquisition_id,
                r.configuration_revision,
                t.browser.new_ids,
                t.browser.recent.entries().len()
            ),
            theme::FG,
        );
    }
    let mut y = injection::render(t, feed, now, f, area, 5);
    let Some(result) = &t.result else {
        line(f, area, 4, "Waiting for first capture", theme::WARN);
        line(
            f,
            area,
            y,
            t.browser
                .message
                .as_deref()
                .or(t.result_error.as_deref())
                .unwrap_or("Reading saved history while live collection starts."),
            if t.browser.message.is_some() || t.result_error.is_some() {
                theme::WARN
            } else {
                theme::DIM
            },
        );
        return;
    };

    if result.synthetic || result.result_kind == "replay" {
        line(
            f,
            area,
            y,
            &format!(
                "{} · {} · historical trajectory / spectrum",
                result.result_kind.to_uppercase(),
                if result.synthetic {
                    "SYNTHETIC"
                } else {
                    "recorded acquisition"
                }
            ),
            theme::WARN,
        );
        y += 1;
    }
    for key in t.planes.keys() {
        if let Some(p) = result.planes.get(*key) {
            let q = t.displayed_q(key, feed, now);
            let text = format!(
                "{} {} {} · {} · {} N {}/{} of {} · {}",
                plane_label(key),
                t.readout_name(feed, now),
                value(q, 5),
                p.state,
                p.mode,
                p.selected_members.len(),
                p.requested_n,
                p.available_n,
                p.selected_members.join(" ")
            );
            // The full member list is in Details. Keep both plots visible
            // even for a large static ensemble on an 80-column terminal.
            line(f, area, y, &text, plane_color(key));
            y += 1;
        }
    }
    let selected_center = t.selected_center();
    if let Some(center) = selected_center {
        for key in t.planes.keys() {
            let window = result.planes.get(*key).and_then(|p| p.window_at(center));
            let text = window.map_or_else(
                || format!("{} · no window at turn {center}", plane_label(key)),
                |w| {
                    format!(
                        "{} w{} · {} · peak/median {} · beam {} · [{},{}) c{}",
                        plane_label(key),
                        t.window + 1,
                        w.state,
                        value(w.confidence, 1),
                        value(
                            if t.browser.origin == super::browser::Origin::Replay {
                                None
                            } else {
                                w.beam_fraction
                            },
                            2
                        ),
                        w.start_turn,
                        w.end_turn_exclusive,
                        center
                    )
                },
            );
            line(f, area, y, &text, plane_color(key));
            y += 1;
        }
    }
    if let Some(message) = t
        .browser
        .message
        .as_deref()
        .or(t.message.as_deref())
        .or(t.result_error.as_deref())
    {
        line(f, area, y, message, theme::WARN);
        y += 1;
    } else if t.awaiting_revision(result) {
        line(
            f,
            area,
            y,
            "Accepted settings changed; this result retains its own effective settings.",
            theme::WARN,
        );
        y += 1;
    }
    if area.height.saturating_sub(y) < 6 {
        line(
            f,
            area,
            y,
            "More plot space needed · d: details · s: settings",
            theme::DIM,
        );
        return;
    }
    plots::render(
        t,
        f,
        Rect::new(area.x, area.y + y, area.width, area.height - y),
        fresh,
    );
}

/// Keep each plane on its own reported grid; a rejected window is a gap
/// even when the diagnostic candidate or an inconsistent q is present.
pub(super) fn trajectory_points(p: &PlaneResult) -> (Vec<f64>, Vec<f64>) {
    p.windows
        .iter()
        .map(|w| {
            (
                w.center_turn as f64,
                w.q.filter(|_| w.ok()).unwrap_or(f64::NAN),
            )
        })
        .unzip()
}
