//! The write dialog and the one-line text prompt.

use super::controls::{Dialog, DialogAction, Input, InputTarget};
use super::ui::{chip, clear, fg, put, wrap, Tone};
use super::{Action, Ui};
use crate::theme;
use crate::widgets::chrome::centered_rect;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;

/// Modal: nothing behind it can be clicked. Every PV and value is listed; when
/// they do not fit the wheel scrolls them and the buttons stay in view.
pub fn render_dialog(d: &Dialog, ui: &mut Ui, frame: &mut Frame, area: Rect) {
    ui.hits.clear();
    let w = 84.min(area.width);
    let text_w = w.saturating_sub(4);
    let mut lines: Vec<(String, ratatui::style::Color)> = Vec::new();
    for p in &d.plain {
        lines.extend(wrap(p, text_w).into_iter().map(|l| (l, theme::FG)));
    }
    let n = d.rows.len();
    let s = if n == 1 { "" } else { "s" };
    // The trigger's echo confirms nothing; its plain text says what does.
    let head = if matches!(d.action, DialogAction::Trigger) {
        format!("Writes {n} PV{s}:")
    } else {
        format!("Writes {n} PV{s}, each confirmed by its readback:")
    };
    lines.push((head, theme::DIM));
    for r in &d.rows {
        lines.extend(wrap(r, text_w).into_iter().map(|l| (l, theme::ACCENT)));
    }
    let h = (lines.len() as u16 + 4).min(area.height);
    let rect = centered_rect(w, h, area);
    clear(frame, rect, theme::BG);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(fg(theme::WARN))
        .style(Style::default().bg(theme::BG))
        .title(ratatui::text::Span::styled(
            format!(" {} ", d.title),
            fg(theme::WARN),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.height == 0 {
        return;
    }
    let body_h = inner.height.saturating_sub(1);
    let max = lines.len().saturating_sub(usize::from(body_h));
    ui.dialog_scroll = ui.dialog_scroll.min(max);
    for (k, (t, c)) in lines
        .iter()
        .skip(ui.dialog_scroll)
        .take(usize::from(body_h))
        .enumerate()
    {
        put(frame, inner.x + 1, inner.y + k as u16, text_w, t, fg(*c));
    }
    let y = inner.y + inner.height - 1;
    let right = inner.x + inner.width;
    let x = chip(
        frame,
        &mut ui.hits,
        inner.x + 1,
        y,
        right,
        "Cancel",
        Tone::Plain,
        Action::DialogCancel,
    );
    let x = chip(
        frame,
        &mut ui.hits,
        x + 1,
        y,
        right,
        &d.confirm_label,
        Tone::Danger,
        Action::DialogConfirm,
    );
    if max > 0 {
        put(
            frame,
            x + 1,
            y,
            right.saturating_sub(x + 1),
            &format!("wheel scrolls: {}/{max}", ui.dialog_scroll),
            fg(theme::DIM),
        );
    }
}

pub fn prompt_label(input: &Input) -> String {
    match &input.target {
        InputTarget::Search => "search".to_string(),
        InputTarget::Minutes => "test-mode minutes (1-60)".to_string(),
        InputTarget::Setting(n) => n.to_string(),
        InputTarget::Gate => "GATE_MARKER_DELAY".to_string(),
        InputTarget::Element(i) => format!("element [{i}]"),
    }
}

pub fn render_prompt(input: &Input, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let row = Rect {
        y: area.y + area.height - 1,
        height: 1,
        ..area
    };
    clear(frame, row, theme::BG);
    let label = format!("{}: ", prompt_label(input));
    let used = put(frame, row.x, row.y, row.width, &label, fg(theme::ACCENT));
    let t = format!("{}\u{2588}", input.text);
    let used2 = put(
        frame,
        row.x + used,
        row.y,
        row.width.saturating_sub(used),
        &t,
        fg(theme::FG),
    );
    let hint = "  Enter accepts \u{b7} Esc cancels";
    put(
        frame,
        row.x + used + used2,
        row.y,
        row.width.saturating_sub(used + used2),
        hint,
        fg(theme::DIM),
    );
}
