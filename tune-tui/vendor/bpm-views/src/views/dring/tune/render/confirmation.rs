//! Confirm the change to the accepted server profile, including the CAS revision.
use super::{button, line, TuneAction, TuneState};
use crate::{
    theme,
    views::dring::{
        feed::Feed,
        ui::{clear, wrap, Tone},
        Ui,
    },
};
use ratatui::{layout::Rect, Frame};
use serde_json::Value;

pub(super) fn render(t: &mut TuneState, feed: &Feed, ui: &mut Ui, f: &mut Frame, area: Rect) {
    ui.hits.clear();
    clear(f, area, theme::BG);
    line(
        f,
        area,
        0,
        "Apply shared TUNE measurement settings",
        theme::WARN,
    );
    line(
        f,
        area,
        1,
        &format!(
            "DR:BPM:TUNE:SPEC · expected revision {} · all clients",
            t.editor.base_revision.unwrap_or(0)
        ),
        theme::FG,
    );
    let mut lines = Vec::new();
    if let (Some(a), Some(staged)) = (&t.accepted, &t.editor.staged) {
        for path in t.editor.changed_paths(&a.spec) {
            let show = |v: &Value| {
                v.pointer(&path)
                    .map_or_else(|| "<absent>".into(), Value::to_string)
            };
            lines.extend(wrap(
                &format!("{path}: {} → {}", show(&a.spec), show(staged)),
                area.width,
            ));
        }
    }
    let count = usize::from(area.height.saturating_sub(5));
    t.confirm_scroll = t.confirm_scroll.min(lines.len().saturating_sub(count));
    for (i, text) in lines.iter().skip(t.confirm_scroll).take(count).enumerate() {
        line(f, area, 2 + i as u16, text, theme::FG);
    }
    let allowed = t.can_apply(feed);
    let hint =
        allowed.as_ref().err().map(String::as_str).unwrap_or(
            "↑↓ / wheel scrolls all changes · receipt + matching readback confirms Apply",
        );
    line(
        f,
        area,
        area.height.saturating_sub(3),
        hint,
        if allowed.is_ok() {
            theme::DIM
        } else {
            theme::WARN
        },
    );
    let row = Rect {
        y: area.bottom().saturating_sub(2),
        height: 1,
        ..area
    };
    let x = button(
        f,
        ui,
        row,
        area.x,
        "Cancel",
        Tone::Plain,
        TuneAction::Cancel,
    );
    button(
        f,
        ui,
        row,
        x,
        "Apply shared settings",
        if allowed.is_ok() {
            Tone::Danger
        } else {
            Tone::Off
        },
        TuneAction::Confirm,
    );
}
