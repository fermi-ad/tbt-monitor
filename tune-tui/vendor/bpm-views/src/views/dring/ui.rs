//! Small drawing helpers: text, chips and scrollable lines that record what a
//! click on them does.

use super::Action;
use crate::theme;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::Frame;

pub type Hits = Vec<(Rect, Action)>;

pub fn width_of(text: &str) -> u16 {
    text.chars().count().min(usize::from(u16::MAX)) as u16
}

/// Draws at most `w` columns of `text`; returns the columns used.
pub fn put(frame: &mut Frame, x: u16, y: u16, w: u16, text: &str, style: Style) -> u16 {
    let area = frame.area();
    if y >= area.y + area.height || x >= area.x + area.width || w == 0 {
        return 0;
    }
    let w = w.min(area.x + area.width - x);
    let clipped: String = text.chars().take(usize::from(w)).collect();
    let used = width_of(&clipped);
    frame.buffer_mut().set_string(x, y, clipped, style);
    used
}

pub fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

pub fn clear(frame: &mut Frame, area: Rect, bg: Color) {
    let style = Style::default().bg(bg).fg(theme::FG);
    let buf = frame.buffer_mut();
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            if let Some(c) = buf.cell_mut((x, y)) {
                c.set_char(' ').set_style(style);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    On,
    Off,
    Danger,
    /// Dim, but still a click target: the click says why.
    Idle,
    /// The Pause chip while paused: ink on amber.
    Paused,
}

/// A clickable `[text]`; returns the next free column. A chip that does not fit
/// whole is not drawn, so a click can never land on half a label.
#[allow(clippy::too_many_arguments)]
pub fn chip(
    frame: &mut Frame,
    hits: &mut Hits,
    x: u16,
    y: u16,
    right: u16,
    text: &str,
    tone: Tone,
    action: Action,
) -> u16 {
    chip_text(frame, hits, x, y, right, &format!(" {text} "), tone, action)
}

/// [`chip`] with its label as given, pads included or not.
#[allow(clippy::too_many_arguments)]
pub fn chip_text(
    frame: &mut Frame,
    hits: &mut Hits,
    x: u16,
    y: u16,
    right: u16,
    label: &str,
    tone: Tone,
    action: Action,
) -> u16 {
    let w = width_of(label);
    if x + w > right {
        return x;
    }
    let style = match tone {
        Tone::On => Style::default()
            .fg(theme::INK)
            .bg(theme::ACCENT)
            .add_modifier(Modifier::BOLD),
        Tone::Plain => Style::default().fg(theme::FG).bg(theme::GRID),
        Tone::Off => Style::default().fg(theme::DIM),
        Tone::Idle => Style::default().fg(theme::DIM).bg(theme::BG),
        Tone::Danger => Style::default()
            .fg(theme::INK)
            .bg(theme::WARN)
            .add_modifier(Modifier::BOLD),
        Tone::Paused => crate::widgets::live::paused_style(),
    };
    put(frame, x, y, w, label, style);
    if tone != Tone::Off {
        hits.push((Rect::new(x, y, w, 1), action));
    }
    x + w + 1
}

/// One run of text in a [`Ln`].
#[derive(Clone)]
pub struct Sp {
    pub text: String,
    pub style: Style,
    pub action: Option<Action>,
}

pub type Ln = Vec<Sp>;

pub fn sp(text: impl Into<String>, color: Color) -> Sp {
    Sp {
        text: text.into(),
        style: fg(color),
        action: None,
    }
}

pub fn button(text: impl Into<String>, enabled: bool, action: Action) -> Sp {
    let label = format!(" {} ", text.into());
    if enabled {
        Sp {
            text: label,
            style: Style::default().fg(theme::FG).bg(theme::GRID),
            action: Some(action),
        }
    } else {
        Sp {
            text: label,
            style: fg(theme::DIM),
            action: None,
        }
    }
}

pub fn link(text: impl Into<String>, color: Color, action: Action) -> Sp {
    Sp {
        text: text.into(),
        style: fg(color),
        action: Some(action),
    }
}

pub fn line(text: impl Into<String>, color: Color) -> Ln {
    vec![sp(text, color)]
}

pub fn draw_line(frame: &mut Frame, hits: &mut Hits, x: u16, y: u16, w: u16, ln: &Ln) {
    let mut at = x;
    for s in ln {
        let left = (x + w).saturating_sub(at);
        if left == 0 {
            break;
        }
        let used = put(frame, at, y, left, &s.text, s.style);
        if let Some(a) = &s.action {
            hits.push((Rect::new(at, y, used, 1), a.clone()));
        }
        at += used;
    }
}

/// Greedy word wrap; a word wider than `w` is split.
pub fn wrap(text: &str, w: u16) -> Vec<String> {
    let w = usize::from(w.max(1));
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut len = 0;
    for word in text.split_whitespace() {
        let n = word.chars().count();
        if len > 0 && len + 1 + n > w {
            out.push(std::mem::take(&mut cur));
            len = 0;
        }
        if n > w {
            let chars: Vec<char> = word.chars().collect();
            for piece in chars.chunks(w) {
                if len > 0 {
                    out.push(std::mem::take(&mut cur));
                }
                cur = piece.iter().collect();
                len = piece.len();
            }
            continue;
        }
        if len > 0 {
            cur.push(' ');
            len += 1;
        }
        cur.push_str(word);
        len += n;
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

pub fn wrapped(text: &str, w: u16, color: Color) -> Vec<Ln> {
    wrap(text, w).into_iter().map(|l| line(l, color)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_keeps_every_word_within_the_width() {
        assert_eq!(wrap("a bb ccc", 4), vec!["a bb", "ccc"]);
        assert_eq!(wrap("", 4), vec![""]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert!(wrap("DR:BPM:CLOSED_ORBIT_START_TURN set now", 10)
            .iter()
            .all(|l| l.chars().count() <= 10));
    }
}
