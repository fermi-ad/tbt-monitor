//! Bottom command-bar with context-sensitive hints (matches clock-scope-tui).

use crate::theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

pub fn render(frame: &mut Frame, area: Rect, hints: &[(&str, &str)]) {
    let key = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);
    let desc = Style::default().fg(theme::DIM);
    let mut spans: Vec<Span> = Vec::new();
    for (i, (k, d)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", desc));
        }
        spans.push(Span::styled((*k).to_string(), key));
        spans.push(Span::raw(" "));
        spans.push(Span::styled((*d).to_string(), desc));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
