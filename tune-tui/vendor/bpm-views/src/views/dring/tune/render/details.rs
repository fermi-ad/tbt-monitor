//! Provenance, reasons and effective settings for the selected acquisition.
use super::{age_text, button, line, plane_label, value, TuneAction, TuneState};
use crate::{
    theme,
    views::dring::{
        feed::Feed,
        tune::editor::fields,
        ui::{fg, put, wrap, Tone},
        Ui,
    },
};
use ratatui::{layout::Rect, Frame};

pub(super) fn render(
    t: &mut TuneState,
    feed: &Feed,
    now: f64,
    ui: &mut Ui,
    f: &mut Frame,
    area: Rect,
) {
    let fresh = t.freshness(feed, now);
    let historical = if t.result.is_some() && !matches!(fresh, "LIVE" | "PROCESSING") {
        " · HISTORICAL"
    } else {
        ""
    };
    let status = format!(
        "TUNE {fresh}{historical} · source age {}",
        age_text(t, feed, now)
    );
    line(
        f,
        area,
        0,
        &status,
        if historical.is_empty() {
            theme::FG
        } else {
            theme::WARN
        },
    );
    let mut text = Vec::new();
    if let Some(context) = &t.browser.replay_context {
        text.push(format!("Position-only replay archive: {context}"));
    }
    text.push(format!(
        "Readout: {} · live service {}",
        t.readout_name(feed, now),
        t.service_freshness(feed, now)
    ));
    if let Some(r) = &t.result {
        text.push(format!(
            "Acquisition {} · generation {} · settings revision {}",
            r.acquisition_id, r.generation, r.configuration_revision
        ));
        text.push(format!(
            "{} · {} · {} · processing {}ms",
            r.algorithm, r.software_version, r.result_kind, r.processing_ms
        ));
        text.extend(r.warnings.iter().map(|s| format!("Warning: {s}")));
        for key in t.planes.keys() {
            let Some(p) = r.planes.get(*key) else {
                continue;
            };
            text.push(format!(
                "{}: {} · {} · selected N {}/{} of {} · turns {}/{} · fit windows {}",
                plane_label(key),
                p.state,
                p.mode,
                p.selected_members.len(),
                p.requested_n,
                p.available_n,
                p.used_turns,
                p.available_turns,
                p.fit_windows
            ));
            text.push(format!("Members: {}", p.selected_members.join(", ")));
            text.extend(p.reasons.iter().map(|s| format!("Reason: {s}")));
            if let Some(w) = t.selected_center().and_then(|center| p.window_at(center)) {
                text.push(format!(
                    "Window {}: [{},{}) center {} · {}",
                    t.window + 1,
                    w.start_turn,
                    w.end_turn_exclusive,
                    w.center_turn,
                    w.state
                ));
                text.push(format!(
                    "Recorded Q {} · candidate {} · raw {} · tracked {} · peak/median power {} · beam fraction {}",
                    value(w.q.filter(|_| w.ok()), 6),
                    value(w.candidate_q, 6),
                    value(w.raw_q, 6),
                    value(w.tracked_q, 6),
                    value(w.confidence, 3),
                    value(w.beam_fraction, 3)
                ));
                text.push(format!(
                    "Suspicious step {} · raw fallback {}",
                    w.suspicious_step, w.used_raw_fallback
                ));
                text.extend(w.reasons.iter().map(|s| format!("Window reason: {s}")));
            } else if let Some(center) = t.selected_center() {
                text.push(format!("No window at turn {center}"));
            }
        }
        text.extend(super::injection::details(t, feed, now));
        text.push("Source provenance:".into());
        for source in &r.sources {
            text.push(format!(
                "{} · {} @ {} · {} turns · intensity {} @ {}",
                source.id,
                source.source_key,
                source.source_stream_id,
                source.sample_count,
                source
                    .intensity_sample_count
                    .map_or("—".into(), |n| n.to_string()),
                source.intensity_stream_id.as_deref().unwrap_or("—")
            ));
        }
        text.push("Effective settings for this immutable result:".into());
        text.extend(
            fields(&r.effective_spec)
                .iter()
                .map(|s| format!("{} = {}", s.path, s.value)),
        );
    }
    if t.result.is_none() {
        text.extend(super::injection::details(t, feed, now));
    }
    let rows: Vec<_> = text.iter().flat_map(|s| wrap(s, area.width)).collect();
    let count = usize::from(area.height.saturating_sub(2));
    t.details_scroll = t.details_scroll.min(rows.len().saturating_sub(count));
    for (i, row) in rows.iter().skip(t.details_scroll).take(count).enumerate() {
        line(f, area, 1 + i as u16, row, theme::FG);
    }
    let row = Rect {
        y: area.bottom() - 1,
        height: 1,
        ..area
    };
    let x = button(f, ui, row, area.x, "Close", Tone::Plain, TuneAction::Close);
    put(
        f,
        x,
        row.y,
        area.right().saturating_sub(x),
        "↑↓ / PgUp / PgDn / wheel: full provenance and effective settings",
        fg(theme::DIM),
    );
}
