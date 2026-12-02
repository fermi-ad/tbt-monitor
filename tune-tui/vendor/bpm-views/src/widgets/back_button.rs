//! Clickable "Back" button for drill-down screens. Right-aligned on a one-row
//! area; returns its rect for mouse hit-testing.

use crate::theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

const LABEL: &str = " ◀ Back (Esc) ";

pub fn render(frame: &mut Frame, area: Rect) -> Rect {
    let w = (LABEL.chars().count() as u16).min(area.width);
    let x = area.x + area.width.saturating_sub(w);
    let rect = Rect::new(x, area.y, w, 1);
    let p = Paragraph::new(LABEL).style(
        Style::default()
            .fg(theme::INK)
            .bg(theme::ACCENT)
            .add_modifier(Modifier::BOLD),
    );
    frame.render_widget(p, rect);
    rect
}

pub fn hit(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_inside_and_outside() {
        let r = Rect::new(10, 0, 14, 1);
        assert!(hit(r, 12, 0));
        assert!(!hit(r, 9, 0));
        assert!(!hit(r, 12, 1));
    }
}
