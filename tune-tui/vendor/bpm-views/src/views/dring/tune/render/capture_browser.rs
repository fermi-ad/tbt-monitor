//! Compact capture and private-replay pickers, including 80-column terminals.
use super::super::browser::Pane;
use super::{button, line, TuneAction, TuneState};
use crate::{
    theme,
    views::dring::{
        ui::{fg, put, Tone},
        Ui,
    },
};
use ratatui::{layout::Rect, Frame};

pub(super) fn render(t: &mut TuneState, ui: &mut Ui, f: &mut Frame, area: Rect) {
    if t.browser.pane == Pane::Private {
        private(t, ui, f, area);
        return;
    }
    let title = if t.browser.pane == Pane::Archive {
        "Replay · archived raw captures"
    } else {
        "History · exact completed captures"
    };
    line(f, area, 0, title, theme::ACCENT);
    let row = Rect {
        y: area.y + 1,
        height: 1,
        ..area
    };
    let mut x = area.x;
    for (name, p) in [
        ("Recent", Pane::Recent),
        ("Saved", Pane::Saved),
        ("Archive", Pane::Archive),
    ] {
        x = button(
            f,
            ui,
            row,
            x,
            name,
            if t.browser.pane == p {
                Tone::On
            } else {
                Tone::Plain
            },
            TuneAction::BrowserTab(p),
        );
    }
    x = button(f, ui, row, x, "Load", Tone::Plain, TuneAction::BrowserLoad);
    x = button(
        f,
        ui,
        row,
        x,
        "Replay",
        Tone::Plain,
        TuneAction::BrowserReplay,
    );
    x = button(f, ui, row, x, "More", Tone::Plain, TuneAction::BrowserMore);
    x = button(
        f,
        ui,
        row,
        x,
        "Before",
        Tone::Plain,
        TuneAction::BrowserBefore,
    );
    button(
        f,
        ui,
        row,
        x,
        "Close",
        Tone::Plain,
        TuneAction::BrowserClose,
    );
    line(
        f,
        area,
        2,
        "↑↓ row · Enter load/default replay · r edit replay · m older · g UTC date",
        theme::DIM,
    );
    if let Some(edit) = &t.browser.before_edit {
        line(
            f,
            area,
            2,
            &format!("Before UTC > {} · Enter accepts · Esc cancels", edit.text),
            theme::ACCENT,
        );
    }
    let rows = t.browser.rows();
    let count = usize::from(area.height.saturating_sub(6)).max(1);
    t.browser.cursor = t.browser.cursor.min(rows.len().saturating_sub(1));
    let start = t
        .browser
        .cursor
        .saturating_sub(count / 2)
        .min(rows.len().saturating_sub(count));
    if rows.is_empty() {
        line(
            f,
            area,
            4,
            if t.browser.pending.is_some() {
                "Loading capture catalog…"
            } else {
                "No captures in this catalog. Live collection continues."
            },
            theme::WARN,
        );
    }
    for (offset, e) in rows.iter().enumerate().skip(start).take(count) {
        let stamp = bpm_registry::files::utc_stamp(e.source_time_ms as f64 / 1000.0);
        let text = format!(
            "{} {} r{} H{}/V{} {}",
            if offset == t.browser.cursor { ">" } else { " " },
            stamp,
            e.configuration_revision
                .map_or("—".into(), |x| x.to_string()),
            e.accepted_h.map_or("—", |x| if x { "yes" } else { "no" }),
            e.accepted_v.map_or("—", |x| if x { "yes" } else { "no" }),
            e.capture_status.as_deref().unwrap_or("")
        );
        let y = area.y + 3 + (offset - start) as u16;
        put(
            f,
            area.x,
            y,
            area.width,
            &text,
            fg(if offset == t.browser.cursor {
                theme::ACCENT
            } else {
                theme::FG
            }),
        );
        ui.hits.push((
            Rect::new(area.x, y, area.width, 1),
            crate::views::dring::Action::Tune(TuneAction::BrowserRow(offset)),
        ));
    }
    if let Some(e) = rows.get(t.browser.cursor) {
        line(
            f,
            area,
            area.height.saturating_sub(3),
            &format!(
                "{} · generation {}",
                e.id,
                e.generation.map_or("—".into(), |g| g.to_string())
            ),
            theme::FG,
        );
    }
    if let Some(m) = &t.browser.message {
        line(f, area, area.height.saturating_sub(2), m, theme::WARN);
    }
    line(
        f,
        area,
        area.height.saturating_sub(1),
        "Loading never changes live SPEC or digitizer settings",
        theme::DIM,
    );
}
fn private(t: &mut TuneState, ui: &mut Ui, f: &mut Frame, area: Rect) {
    line(
        f,
        area,
        0,
        "Private replay settings · editable in read-only sessions",
        theme::ACCENT,
    );
    let row = Rect {
        y: area.y + 1,
        height: 1,
        ..area
    };
    let x = button(
        f,
        ui,
        row,
        area.x,
        "Run replay",
        Tone::Plain,
        TuneAction::PrivateRun,
    );
    button(
        f,
        ui,
        row,
        x,
        "Close",
        Tone::Plain,
        TuneAction::BrowserClose,
    );
    line(
        f,
        area,
        2,
        "Position only · no beam fraction · live SPEC is never changed",
        theme::WARN,
    );
    let rows = t.browser.draft.rows();
    let count = usize::from(area.height.saturating_sub(7)).max(1);
    let cursor = t.browser.draft.cursor.min(rows.len().saturating_sub(1));
    let start = cursor
        .saturating_sub(count / 2)
        .min(rows.len().saturating_sub(count));
    for (i, field) in rows.iter().enumerate().skip(start).take(count) {
        let y = area.y + 3 + (i - start) as u16;
        let text = format!(
            "{} {} = {}",
            if i == cursor { ">" } else { " " },
            field.path,
            field.value
        );
        put(
            f,
            area.x,
            y,
            area.width,
            &text,
            fg(if i == cursor {
                theme::ACCENT
            } else {
                theme::FG
            }),
        );
        ui.hits.push((
            Rect::new(area.x, y, area.width, 1),
            crate::views::dring::Action::Tune(TuneAction::PrivateField(i)),
        ));
    }
    let bottom = area.height.saturating_sub(4);
    if let Some(edit) = &t.browser.draft.editing {
        line(f, area, bottom, &format!("> {}", edit.text), theme::FG);
        line(
            f,
            area,
            bottom + 1,
            "Enter stages · Esc cancels field · paste JSON · Ctrl-U clears",
            theme::DIM,
        );
    } else {
        line(
            f,
            area,
            bottom,
            "↑↓/PgUp/PgDn field · Enter edit · r runs private replay · Esc back",
            theme::DIM,
        );
    }
    if let Some(e) = t
        .browser
        .draft
        .error
        .as_ref()
        .or(t.browser.message.as_ref())
    {
        line(f, area, bottom + 2, e, theme::WARN);
    }
}
