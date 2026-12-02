//! The modal box an operator types an axis range into, with Set, Auto, Fit
//! and Cancel buttons. Enter sets, Esc cancels; never Tab-driven. It only
//! reports an [`Outcome`]: its owner applies it to the axis's
//! [`crate::widgets::axis::AxisHold`]. UI state only: nothing is written.

use crate::theme;
use crate::widgets::axis::parse_range;
use crate::widgets::chrome::centered_rect;
use crate::widgets::dense_plot::fmt_tick;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;

/// What the axis box asks of its owner after a key or a click.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    /// Still open.
    Open,
    Cancel,
    Set([f64; 2]),
    Auto,
    Fit,
}

const BUTTONS: [(&str, Outcome); 4] = [
    ("Set", Outcome::Open), // stands for Set: the text decides the range
    ("Auto", Outcome::Auto),
    ("Fit", Outcome::Fit),
    ("Cancel", Outcome::Cancel),
];

/// Modal box to type an axis range into, for the axis named by `target`.
pub struct AxisDialog<T> {
    pub target: T,
    pub title: String,
    pub text: String,
    pub error: Option<String>,
    pub limits: Option<[f64; 2]>,
    /// One number (`Set([v, v])`), not a range: Set and Cancel only.
    pub one: bool,
    /// The prefill is selected: the first key replaces it.
    fresh: bool,
    rect: Rect,
    buttons: Vec<(Rect, usize)>,
}

impl<T: Copy> AxisDialog<T> {
    /// Opened on the range now `shown`, as the plot labels print it.
    pub fn new(target: T, title: impl Into<String>, shown: [f64; 2]) -> Self {
        let step = (shown[1] - shown[0]) / 2.0;
        let text = if shown[0].is_finite() && shown[1].is_finite() {
            format!("{} {}", fmt_tick(shown[0], step), fmt_tick(shown[1], step))
        } else {
            String::new()
        };
        Self {
            target,
            title: title.into(),
            text,
            error: None,
            limits: None,
            one: false,
            fresh: true,
            rect: Rect::default(),
            buttons: Vec::new(),
        }
    }

    /// Ranges outside `limits` are refused with a message.
    pub fn with_limits(mut self, limits: [f64; 2]) -> Self {
        self.limits = Some(limits);
        self
    }

    /// Takes one positive number (a tolerance): prefilled with `shown[1]`,
    /// Set gives `Set([v, v])`; no Auto or Fit.
    pub fn one_number(mut self) -> Self {
        self.one = true;
        self.text = self
            .text
            .split_whitespace()
            .last()
            .unwrap_or("")
            .to_string();
        self
    }

    fn edit(&mut self) {
        if self.fresh {
            self.text.clear();
            self.fresh = false;
        }
        self.error = None;
    }

    fn submit(&mut self) -> Outcome {
        let parsed = if self.one {
            parse_one(&self.text).map(|v| [v, v])
        } else {
            parse_range(&self.text, self.limits)
        };
        match parsed {
            Ok(r) => {
                self.error = None;
                Outcome::Set(r)
            }
            Err(e) => {
                self.error = Some(e);
                Outcome::Open
            }
        }
    }

    /// Characters and Backspace edit, Enter sets, Esc cancels; nothing else.
    pub fn key(&mut self, k: &KeyEvent) -> Outcome {
        if k.kind == KeyEventKind::Release {
            return Outcome::Open;
        }
        match k.code {
            KeyCode::Enter => self.submit(),
            KeyCode::Esc => Outcome::Cancel,
            KeyCode::Backspace => {
                let was_fresh = self.fresh;
                self.edit();
                if !was_fresh {
                    self.text.pop();
                }
                Outcome::Open
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.edit();
                self.text.push(c);
                Outcome::Open
            }
            _ => Outcome::Open,
        }
    }

    /// Pasted text, line breaks as spaces.
    pub fn paste(&mut self, s: &str) {
        self.edit();
        self.text
            .extend(s.chars().map(|c| if c.is_control() { ' ' } else { c }));
    }

    /// A click on a button does what it says; anywhere else does nothing.
    pub fn click(&mut self, col: u16, row: u16) -> Outcome {
        let hit = self
            .buttons
            .iter()
            .find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height);
        match hit.map(|&(_, i)| i) {
            Some(0) => self.submit(),
            Some(_) if self.one => Outcome::Cancel,
            Some(i) => BUTTONS[i].1,
            None => Outcome::Open,
        }
    }

    /// A centred box, every cell on the page background (pictures stay under it).
    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        self.buttons.clear();
        let rect = centered_rect(48, 6, area);
        self.rect = rect;
        let bg = Style::default().bg(theme::BG);
        let buf = frame.buffer_mut();
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                if let Some(c) = buf.cell_mut((x, y)) {
                    c.reset();
                    c.set_style(bg);
                }
            }
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme::ACCENT))
            .style(bg)
            .title(Span::styled(
                format!(" {} ", self.title),
                Style::default().fg(theme::ACCENT),
            ));
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        if inner.width < 2 || inner.height == 0 {
            return;
        }
        let (x0, right) = (inner.x + 1, inner.x + inner.width);
        let put = |frame: &mut Frame, x: u16, y: u16, s: &str, fg: Style| -> u16 {
            let room = usize::from(right.saturating_sub(x));
            let s: String = s.chars().take(room).collect();
            frame.buffer_mut().set_string(x, y, &s, fg.bg(theme::BG));
            s.chars().count() as u16
        };
        let fg = |c: Color| Style::default().fg(c);
        let y = inner.y;
        let prompt = if self.one { "value " } else { "min max " };
        let mut x = x0 + put(frame, x0, y, prompt, fg(theme::DIM));
        let text_style = if self.fresh {
            fg(theme::WARN).add_modifier(Modifier::UNDERLINED)
        } else {
            fg(theme::FG)
        };
        x += put(frame, x, y, &self.text, text_style);
        put(frame, x, y, "\u{2588}", fg(theme::FG));
        if inner.height >= 2 {
            let y = inner.y + 1;
            match &self.error {
                Some(e) => {
                    put(frame, x0, y, e, fg(theme::ALERT));
                }
                None => {
                    let mut hint = "Enter sets \u{b7} Esc cancels".to_string();
                    if let Some([a, b]) = self.limits {
                        hint.push_str(&format!(" \u{b7} {a} to {b}"));
                    }
                    put(frame, x0, y, &hint, fg(theme::DIM));
                }
            }
        }
        let y = inner.y + inner.height - 1;
        if inner.height < 3 {
            return;
        }
        let mut x = x0;
        for (i, (label, _)) in BUTTONS.iter().enumerate() {
            if self.one && (i == 1 || i == 2) {
                continue;
            }
            let text = format!("[{label}]");
            let w = text.chars().count() as u16;
            if x + w > right {
                break;
            }
            let c = if i == 0 { theme::ACCENT } else { theme::FG };
            put(frame, x, y, &text, fg(c).add_modifier(Modifier::BOLD));
            self.buttons.push((Rect::new(x, y, w, 1), i));
            x += w + 2;
        }
    }
}

/// One positive number.
fn parse_one(text: &str) -> Result<f64, String> {
    let t = text.trim();
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => Ok(v),
        Ok(_) => Err("type a number above 0".into()),
        Err(_) if t.is_empty() => Err("type a number above 0".into()),
        Err(_) => Err(format!("not a number: {t}")),
    }
}

#[cfg(test)]
#[path = "axis_dialog_tests.rs"]
mod tests;
