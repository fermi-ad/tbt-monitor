//! Shared top status bar: app name, current screen title, LIVE/PAUSED
//! indicator. Pages with their own Pause chip (Booster, Delivery Ring) pass
//! no word, so a paused screen never also reads LIVE.

use crate::theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// `live`: `Some(true)` LIVE, `Some(false)` PAUSED, `None` no word (the
/// page says it on its own chip).
pub fn render(frame: &mut Frame, area: Rect, title: &str, live: Option<bool>) {
    let mut spans = vec![
        Span::styled(
            " tune-tui ",
            Style::default()
                .fg(theme::INK)
                .bg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            title.to_string(),
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(live) = live {
        let (label, color) = if live {
            ("LIVE", theme::OK)
        } else {
            ("PAUSED", theme::WARN)
        };
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            label,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);

    // Right-aligned release version.
    let ver = format!("v{} ", crate::version());
    let vw = ver.chars().count() as u16;
    if area.width > vw {
        let r = Rect::new(area.x + area.width - vw, area.y, vw, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(ver, Style::default().fg(theme::DIM))),
            r,
        );
    }
}
