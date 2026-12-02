//! Centered help overlay (matches clock-scope-tui), the rows every help
//! shares, and the clickable `? Help` button of the top bar.
//!
//! Long descriptions wrap inside the box, so the help reads at 80×24; what
//! does not fit scrolls (↑↓, PgUp/PgDn, Home/End, the wheel).

use crate::theme;
use crate::widgets::chrome::centered_rect;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

/// Width of the key column before the description.
const KEY_W: usize = 20;
/// The widest the box gets on a large terminal (it stays readable).
const MAX_W: u16 = 104;

/// A help list: `(key, description)`; an empty description is a heading.
pub type Rows = &'static [(&'static str, &'static str)];

/// The rows at the end of every help: colours, what writes, quitting.
pub const COMMON: Rows = &[
    ("COLOURS", ""),
    ("green", "OK: alive, in range, connected"),
    (
        "amber / yellow",
        "warning, or a state to notice (PAUSED, a setting that differs)",
    ),
    (
        "red",
        "alarm or fault: no heartbeat, a status bit set, disconnected",
    ),
    (
        "dim grey",
        "no data yet, never connected, or nothing to act on",
    ),
    ("cyan", "keys, headings and buttons you can click"),
    ("blue / pink", "H / V position traces"),
    (
        "themes",
        "one fixed palette, the same in every terminal (no theme switch)",
    ),
    ("PICTURES", ""),
    (
        "Ghostty / kitty",
        "plots are pixels (kitty graphics); the 3D orbit view needs them",
    ),
    (
        "xterm / tmux",
        "plots are braille and half blocks; same pages and controls",
    ),
    ("WRITES TO THE MACHINE", ""),
    (
        "reads",
        "browsing, plots, Copy, Export and references never write",
    ),
    (
        "writes",
        "MI-8 and IOTA controls panes, Linac controls and Sync DAQ arm, \
      Delivery Ring Settings / Test mode / soft trigger, Booster Settings (crate 21) and \
      Timers (ACNET)",
    ),
    (
        "Booster, DR",
        "a dialog names every PV and value; only a click on its button sends",
    ),
    (
        "MI-8, IOTA, Linac",
        "stage a value, then Enter or a write button commits; the pane tracks the put",
    ),
    (
        "Linac Sync DAQ",
        "a then Enter arms every module (two deliberate keys)",
    ),
    ("QUIT", ""),
    ("Ctrl-q", "quit BPM Hub from any screen"),
    ("Esc / ◀ Back", "close the open box, then back to Home"),
];

/// `?` or `F1`: the keys that open (and close) a help.
pub fn is_help_key(k: &KeyEvent) -> bool {
    matches!(k.code, KeyCode::Char('?') | KeyCode::F(1))
}

const BUTTON: &str = " ? Help ";

/// The top bar's `? Help` button, its right edge at `right` on row `y`.
/// Returns its rect for hit-testing.
pub fn button(frame: &mut Frame, right: u16, y: u16) -> Rect {
    let w = BUTTON.chars().count() as u16;
    let x = right.saturating_sub(w);
    let rect = Rect::new(x, y, w.min(right.saturating_sub(x)), 1);
    let style = Style::default()
        .fg(theme::INK)
        .bg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);
    frame.render_widget(Paragraph::new(BUTTON).style(style), rect);
    rect
}

/// True when `(col, row)` is inside `r`.
pub fn hit(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
}

/// The box's outer size in `area` for `rows`.
fn box_size(rows: Rows, title: &str, area: Rect) -> (u16, u16) {
    let natural = rows
        .iter()
        .map(|(k, d)| 2 + k.chars().count().max(KEY_W) + 1 + d.chars().count())
        .max()
        .unwrap_or(40)
        .max(title.chars().count() + 26);
    let w = (natural as u16 + 2).min(MAX_W).min(area.width.max(8));
    let n = lines(rows, w).len() as u16;
    let h = (n + 2).min(area.height.max(3));
    (w, h)
}

/// Split `text` into pieces of at most `width` characters, at spaces when
/// it can.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ') {
        let (cl, wl) = (cur.chars().count(), word.chars().count());
        if cl > 0 && cl + 1 + wl > width {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
        while cur.chars().count() > width {
            let head: String = cur.chars().take(width).collect();
            cur = cur.chars().skip(width).collect();
            out.push(head);
        }
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

/// The lines of `rows` in a box `w` cells wide (borders included).
fn lines(rows: Rows, w: u16) -> Vec<Line<'static>> {
    let inner = usize::from(w.saturating_sub(2));
    let key_style = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);
    let desc_style = Style::default().fg(theme::FG);
    let head = Style::default().fg(theme::OK).add_modifier(Modifier::BOLD);
    let mut out = Vec::new();
    for (key, desc) in rows {
        // Rows indent with two spaces; more marks a nested key.
        let key = key.strip_prefix("  ").unwrap_or(key);
        if desc.is_empty() {
            for piece in wrap(key, inner) {
                out.push(Line::from(Span::styled(piece, head)));
            }
            continue;
        }
        // A key wider than its column goes on a line of its own.
        let own_line = key.chars().count() >= KEY_W;
        let pad = 2 + KEY_W + 1;
        let desc_w = inner.saturating_sub(pad).max(12);
        let pieces = wrap(desc, desc_w);
        if own_line {
            out.push(Line::from(Span::styled(format!("  {key}"), key_style)));
        }
        for (i, piece) in pieces.into_iter().enumerate() {
            let k = if i == 0 && !own_line { key } else { "" };
            out.push(Line::from(vec![
                Span::styled(format!("  {k:<KEY_W$} "), key_style),
                Span::styled(piece, desc_style),
            ]));
        }
    }
    out
}

/// Render a scrollable, content-sized help over `area`. `scroll` is the
/// first visible line (the caller clamps it with [`max_scroll`]).
pub fn render(frame: &mut Frame, area: Rect, title: &str, rows: Rows, scroll: u16) {
    let (w, h) = box_size(rows, title, area);
    let overlay = centered_rect(w, h, area);
    frame.render_widget(Clear, overlay);
    let all = lines(rows, w);
    let scrollable = all.len() as u16 + 2 > h;
    let hint = if scrollable {
        format!(" {title} · ↑↓ PgUp PgDn scroll · Esc closes ")
    } else {
        format!(" {title} · Esc or a click closes ")
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(hint)
        .border_style(Style::default().fg(theme::ACCENT))
        // On the page background, so a pixel plot under it does not show
        // through (kitty images sit below cells with no background).
        .style(Style::default().bg(theme::BG));
    frame.render_widget(
        Paragraph::new(all).block(block).scroll((scroll, 0)),
        overlay,
    );
}

/// Largest valid scroll offset for `rows` in the given outer `area`, so the
/// caller can clamp without duplicating the sizing math.
pub fn max_scroll(rows: Rows, area: Rect) -> u16 {
    let (w, h) = box_size(rows, "", area);
    let n = lines(rows, w).len() as u16;
    n.saturating_sub(h.saturating_sub(2))
}

/// The scroll offset after a key, or `None` when the key is not a scroll.
pub fn scroll_key(code: KeyCode, scroll: u16, max: u16) -> Option<u16> {
    Some(match code {
        KeyCode::Down | KeyCode::Char('j') => (scroll + 1).min(max),
        KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
        KeyCode::PageDown => (scroll + 10).min(max),
        KeyCode::PageUp => scroll.saturating_sub(10),
        KeyCode::Home => 0,
        KeyCode::End => max,
        _ => return None,
    })
}

/// `rows` as a Markdown table, for the user guide (`docs/USER_GUIDE.md`
/// carries these tables; a test checks they match the help).
pub fn md_table(rows: &[(&str, &str)]) -> String {
    let esc = |t: &str| {
        t.trim()
            .replace('|', "\\|")
            .replace('*', "\\*")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut out = String::from("| Key or click | What it does |\n| --- | --- |\n");
    for (k, d) in rows {
        if d.is_empty() {
            out.push_str(&format!("| **{}** | |\n", esc(k)));
        } else {
            out.push_str(&format!("| {} | {} |\n", esc(k), esc(d)));
        }
    }
    out
}

/// One help list from parts kept in their own files (a page's 3D block
/// lives beside the 3D view), joined once into `cell`.
pub fn joined(
    cell: &'static std::sync::OnceLock<Vec<(&'static str, &'static str)>>,
    parts: &[Rows],
) -> Rows {
    cell.get_or_init(|| parts.iter().flat_map(|p| p.iter().copied()).collect())
}

#[cfg(test)]
#[path = "help_tests.rs"]
mod tests;
