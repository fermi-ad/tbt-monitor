//! The Load ref box: the saved references in the export directory, newest
//! first, then any file that does not load, dim with its reason (a click on
//! one says why and loads nothing). A click on a row (or Enter on the
//! highlighted one) loads it; Cancel or Esc closes the box. While it is open it owns the keys and clicks
//! (`modal_key`, `modal_mouse`). Every cell is on `theme::BG`, so the box
//! covers pixel plots under it, and nothing in it needs more than text.

use super::super::ui::Hits;
use super::super::Action;
use super::OpsAction;
use crate::theme;
use crate::widgets::chrome::centered_rect;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;
use std::path::PathBuf;

/// The open picker: where it looked, what it found (a label, or why the
/// file does not load), the highlighted row.
pub struct Picker {
    pub dir: PathBuf,
    pub entries: Vec<(PathBuf, Result<String, String>)>,
    pub cursor: usize,
}

impl Picker {
    /// Moves the highlight by `by` rows, kept on the list.
    pub fn step(&mut self, by: isize) {
        let last = self.entries.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(by).min(last);
    }
}

/// Where the box is drawn within `area`: one row per entry (at least one),
/// a button row and the border, at most 96 columns wide.
pub fn rect(p: &Picker, area: Rect) -> Rect {
    let rows = p.entries.len().max(1) as u16;
    centered_rect(96, rows.saturating_add(3).max(4), area)
}

/// No control characters reach a cell, whatever a file is called.
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn put(frame: &mut Frame, x: u16, y: u16, right: u16, text: &str, style: Style) -> u16 {
    let room = usize::from(right.saturating_sub(x));
    let text: String = printable(text).chars().take(room).collect();
    frame
        .buffer_mut()
        .set_string(x, y, &text, style.bg(theme::BG));
    text.chars().count() as u16
}

pub fn render(p: &Picker, hits: &mut Hits, frame: &mut Frame, area: Rect) {
    let r = rect(p, area);
    let bg = Style::default().bg(theme::BG).fg(theme::FG);
    let buf = frame.buffer_mut();
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            if let Some(c) = buf.cell_mut((x, y)) {
                c.reset();
                c.set_style(bg);
            }
        }
    }
    let title = printable(&format!(" Load ref \u{b7} {} ", p.dir.display()));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::ACCENT).bg(theme::BG))
        .style(bg)
        .title(Span::styled(title, Style::default().fg(theme::ACCENT)));
    let inner = block.inner(r);
    frame.render_widget(block, r);
    if inner.width < 2 || inner.height == 0 {
        return;
    }
    let (x0, right) = (inner.x, inner.x + inner.width);
    let fg = |c| Style::default().fg(c);
    let shown = usize::from(inner.height.saturating_sub(1)).max(1);
    if p.entries.is_empty() {
        put(
            frame,
            x0,
            inner.y,
            right,
            "no saved references here",
            fg(theme::DIM),
        );
    }
    let first = p.cursor.saturating_sub(shown - 1);
    for (k, (path, label)) in p.entries.iter().enumerate().skip(first).take(shown) {
        let y = inner.y + (k - first) as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let file = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (mark, style) = match (k == p.cursor, label.is_ok()) {
            (true, true) => ("\u{25b6} ", fg(theme::ACCENT).add_modifier(Modifier::BOLD)),
            (true, false) => ("\u{25b6} ", fg(theme::DIM).add_modifier(Modifier::BOLD)),
            (false, true) => ("  ", fg(theme::FG)),
            (false, false) => ("  ", fg(theme::DIM)),
        };
        let text = match label {
            Ok(l) => format!("{mark}{:<30} {file}", l.trim_end()),
            Err(why) => format!("{mark}{file} \u{b7} {why}"),
        };
        put(frame, x0, y, right, &text, style);
        hits.push((
            Rect::new(x0, y, inner.width, 1),
            Action::Ops(OpsAction::Pick(k)),
        ));
    }
    if inner.height < 2 {
        return;
    }
    let y = inner.y + inner.height - 1;
    let cancel = "[Cancel]";
    let w = put(
        frame,
        x0,
        y,
        right,
        cancel,
        fg(theme::FG).add_modifier(Modifier::BOLD),
    );
    if w == cancel.len() as u16 {
        hits.push((Rect::new(x0, y, w, 1), Action::Ops(OpsAction::ClosePicker)));
    }
    let hint = "click or \u{2191}\u{2193} Enter loads \u{b7} Esc cancels";
    put(frame, x0 + w + 2, y, right, hint, fg(theme::DIM));
}
