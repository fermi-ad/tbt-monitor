use super::{button, line};
use crate::theme;
use crate::views::dring::{
    feed::Feed,
    tune::{transactions::READ_ONLY, TuneAction, TuneState},
    ui::{fg, put, Tone},
    Action, Ui,
};
use ratatui::{layout::Rect, style::Style, Frame};
use serde_json::Value;

pub fn render(t: &mut TuneState, feed: &Feed, ui: &mut Ui, f: &mut Frame, area: Rect) {
    let read_only = epics_client::read_only::on();
    let mut title = "TUNE shared settings".to_string();
    if read_only {
        title.push_str(" · READ ONLY");
    }
    if let Some(a) = &t.accepted {
        title.push_str(&format!(" · accepted r{}", a.revision));
    } else {
        title.push_str(" · waiting for SPEC");
    }
    if let Some(rev) = t.editor.base_revision {
        title.push_str(&format!(" · staged from r{rev}"));
    }
    if t.conflict() {
        title.push_str(" · CONFLICT: Reload accepted");
    } else if t.accepted.is_some() && t.defaults.is_some() {
        title.push_str(if t.overrides() {
            " · ACTIVE OVERRIDES"
        } else {
            " · default profile"
        });
    }
    line(
        f,
        area,
        0,
        &title,
        if t.conflict() { theme::WARN } else { theme::FG },
    );
    let row = Rect {
        y: area.y + 1,
        height: 1,
        ..area
    };
    let mut x = button(
        f,
        ui,
        row,
        area.x,
        "Apply",
        if t.can_apply(feed).is_err() {
            Tone::Off
        } else {
            Tone::Plain
        },
        TuneAction::Apply,
    );
    x = button(
        f,
        ui,
        row,
        x,
        "Reset defaults",
        if !read_only
            && t.defaults.is_some()
            && t.accepted.is_some()
            && !t.conflict()
            && t.pending.is_none()
        {
            Tone::Plain
        } else {
            Tone::Off
        },
        TuneAction::Defaults,
    );
    x = button(
        f,
        ui,
        row,
        x,
        "Reload accepted",
        if t.accepted.is_some() && t.pending.is_none() {
            Tone::Plain
        } else {
            Tone::Off
        },
        TuneAction::Reload,
    );
    button(f, ui, row, x, "Close", Tone::Plain, TuneAction::Close);
    let keys = if read_only {
        READ_ONLY
    } else {
        "↑↓/PgUp/PgDn: every field · Enter: edit JSON value · Esc: close · Apply affects all clients"
    };
    line(f, area, 2, keys, theme::DIM);
    if area.height < 8 {
        line(f, area, 3, "Enlarge terminal to edit settings", theme::WARN);
        return;
    }
    let rows = t.editor.rows();
    let count = usize::from(area.height.saturating_sub(8)).max(1);
    if t.editor.cursor < t.editor.scroll {
        t.editor.scroll = t.editor.cursor;
    }
    if t.editor.cursor >= t.editor.scroll + count {
        t.editor.scroll = t.editor.cursor + 1 - count;
    }
    t.editor.scroll = t.editor.scroll.min(rows.len().saturating_sub(count));
    for (i, field) in rows.iter().enumerate().skip(t.editor.scroll).take(count) {
        let changed = t
            .accepted
            .as_ref()
            .is_some_and(|a| a.spec.pointer(&field.path) != Some(&field.value));
        let prefix = if changed { "*" } else { " " };
        let text = format!(
            "{prefix} {} = {}",
            field.path.trim_start_matches('/').replace('/', "."),
            field.value
        );
        let y = area.y + 3 + (i - t.editor.scroll) as u16;
        let style = if i == t.editor.cursor {
            Style::default().fg(theme::INK).bg(theme::ACCENT)
        } else {
            fg(theme::FG)
        };
        put(f, area.x, y, area.width, &text, style);
        ui.hits.push((
            Rect::new(area.x, y, area.width, 1),
            Action::Tune(TuneAction::Field(i)),
        ));
    }
    let bottom = area.height - 5;
    let selected = rows.get(t.editor.cursor);
    let detail = selected.map_or("Waiting for accepted SPEC".into(), |field| {
        format!(
            "Field {}/{} · {}",
            t.editor.cursor + 1,
            rows.len(),
            field.path
        )
    });
    line(f, area, bottom, &detail, theme::ACCENT);
    if let Some(edit) = &t.editor.editing {
        let before: Vec<_> = edit.text[..edit.cursor].chars().collect();
        let available = usize::from(area.width.saturating_sub(3));
        let skip = before.len().saturating_sub(available / 2);
        let shown: String = edit.text.chars().skip(skip).take(available).collect();
        line(f, area, bottom + 1, &format!("> {shown}"), theme::FG);
        let cursor = before.len().saturating_sub(skip).min(available) as u16;
        f.set_cursor_position((area.x + 2 + cursor, area.y + bottom + 1));
        line(
            f,
            area,
            bottom + 2,
            "Enter: stage · Esc: cancel field · Home/End/←→/Del · Ctrl-U: clear · paste JSON",
            theme::DIM,
        );
    } else if let Some(field) = selected {
        let default = t
            .defaults
            .as_ref()
            .and_then(|v| v.pointer(&field.path))
            .map_or("—".into(), Value::to_string);
        line(
            f,
            area,
            bottom + 1,
            &format!("Value {} · default {default}", field.value),
            theme::FG,
        );
        let hint = schema_hint(t.schema.as_ref(), &field.path);
        line(f, area, bottom + 2, &hint, theme::DIM);
    }
    line(
        f,
        area,
        bottom + 3,
        t.editor
            .error
            .as_deref()
            .or(t.message.as_deref())
            .unwrap_or("* marks a staged change. Opening or closing this editor sends nothing."),
        theme::WARN,
    );
}

fn schema_hint(schema: Option<&Value>, path: &str) -> String {
    let Some(root) = schema else {
        return "JSON: strings use quotes; arrays use [..]; optional values accept null".into();
    };
    let mut current = root;
    for part in path.trim_start_matches('/').split('/') {
        if let Some(reference) = current.get("$ref").and_then(Value::as_str) {
            current = root
                .pointer(reference.trim_start_matches('#'))
                .unwrap_or(current);
        }
        current = current
            .get("properties")
            .and_then(|p| p.get(part))
            .unwrap_or(&Value::Null);
    }
    if let Some(reference) = current.get("$ref").and_then(Value::as_str) {
        current = root
            .pointer(reference.trim_start_matches('#'))
            .unwrap_or(current);
    }
    let kind = current
        .get("enum")
        .map(|v| format!("Allowed: {v}"))
        .unwrap_or_else(|| format!("Type: {}", current.get("type").unwrap_or(&Value::Null)));
    format!(
        "{kind} · {}",
        current
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("JSON value; server validates constraints on Apply")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn schema_resolves_enum_refs_and_exposes_allowed_values() {
        let schema = json!({"properties":{"mode":{"$ref":"#/$defs/Mode"}},"$defs":{"Mode":{"type":"string","enum":["best_n","static"]}}});
        assert!(schema_hint(Some(&schema), "/mode").contains(r#"["best_n","static"]"#));
    }
}
