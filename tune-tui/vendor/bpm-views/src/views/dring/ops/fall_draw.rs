//! Drawing the tune waterfall: its controls (`fall_controls.rs`: window,
//! source, tune range, Copy) go on the TBT pane row while there is room
//! (`panes.rs`), the rest on a title row of its own; then the H and V panels
//! side by side, each a title, a gutter of centre turns (first, middle,
//! last), the picture, and tune ticks under it.
//!
//! Pixels through `tui_gfx::show`: an image in Ghostty / kitty, half blocks
//! in the cells in xterm, so every control is the same in both.

use super::super::state::DringState;
use super::super::ui::{fg, put, width_of, Hits, Tone};
use super::fall::{refresh, server_shown};
use super::fall_controls::{draw_items, q_and_copy, stepper_and_sources, width, Item};
use super::panes::OnRow;
use super::{fall_titles, server_paint};
use crate::theme;
use crate::widgets::dense_plot::tune_ticks;
use crate::widgets::tune_fall;
use ratatui::layout::Rect;
use ratatui::Frame;

/// Columns of the centre-turn gutter.
const GUTTER: u16 = 6;

/// The waterfall's own title row, for the controls the pane row had no room
/// for: `Tune waterfall`, then those controls (long labels if they fit).
fn header(
    s: &DringState,
    hits: &mut Hits,
    frame: &mut Frame,
    r: Rect,
    server: bool,
    on_row: OnRow,
) {
    let build = |long: bool| {
        let mut v = Vec::new();
        if long {
            v.push(Item::Text("Tune waterfall ".into(), Tone::Plain));
        }
        if on_row == OnRow::Nothing {
            v.extend(stepper_and_sources(s, server));
        }
        v.extend(q_and_copy(s, server, long));
        v
    };
    let mut items = build(true);
    if width(&items) > r.width {
        items = build(false);
    }
    draw_items(frame, hits, r.x, r.y, r.x + r.width, items);
}

/// The waterfall in `area`: recomputed first if its BPMs or window moved.
/// `on_row` is what of its controls the pane row drew; a title row above
/// the panels carries the rest.
pub fn render(s: &mut DringState, hits: &mut Hits, frame: &mut Frame, area: Rect, on_row: OnRow) {
    s.ops.fall.drawn = [Rect::default(); 2];
    if area.height == 0 || area.width < 8 {
        return;
    }
    refresh(s);
    let server = server_shown(s);
    let head = u16::from(!matches!(on_row, OnRow::All { .. }));
    if head == 1 {
        header(s, hits, frame, Rect { height: 1, ..area }, server, on_row);
    }
    if area.height <= head {
        return;
    }
    let body = Rect {
        y: area.y + head,
        height: area.height - head,
        ..area
    };
    let half = body.width / 2;
    for k in 0..2 {
        let r = Rect {
            x: body.x + half * k as u16,
            width: if k == 0 {
                half.saturating_sub(1)
            } else {
                body.width - half
            },
            ..body
        };
        panel(s, frame, r, k, server);
    }
}

fn panel(s: &mut DringState, frame: &mut Frame, r: Rect, k: usize, server: bool) {
    if r.width < 4 {
        return;
    }
    let runs = if server {
        fall_titles::server(s, k, r.width)
    } else {
        fall_titles::local(s, k)
    };
    let mut x = r.x;
    for (t, c) in runs {
        x += put(frame, x, r.y, (r.x + r.width).saturating_sub(x), &t, fg(c));
    }
    if r.height < 2 {
        return;
    }
    let text_at = |frame: &mut Frame, t: &str| {
        put(frame, r.x, r.y + 1, r.width, t, fg(theme::DIM));
    };
    let note = if server {
        fall_titles::server_note(s, k)
    } else {
        s.ops.fall.panels[k].rows.as_ref().err().cloned()
    };
    if let Some(n) = note {
        text_at(frame, &n);
        return;
    }
    let gutter = if r.width >= 3 * GUTTER { GUTTER } else { 0 };
    let ticks = u16::from(r.height >= 4);
    let pic = Rect {
        x: r.x + gutter,
        y: r.y + 1,
        width: r.width - gutter,
        height: r.height - 1 - ticks,
    };
    let fall = &s.ops.fall;
    let (pw, ph) = tui_gfx::canvas_px(pic);
    let h = pic.height;
    let (canvas, q, labels) = if server {
        let q = fall.q_server_range(k);
        let span = fall.server.turn_span().unwrap_or([0, 0]);
        let at =
            |row: u16| server_paint::turn_at(span, u32::from(row), u32::from(h)).round() as usize;
        let labels = [Some(at(0)), Some(at(h / 2)), Some(at(h.saturating_sub(1)))];
        let p = &fall.server.panels[k];
        let mut c = server_paint::paint(p, span, q, pw, ph);
        if let Some(c) = c.as_mut().filter(|_| !fall.server.valid(&s.feed)) {
            server_paint::dim(c);
        }
        (c, q, labels)
    } else {
        let p = &fall.panels[k];
        let rows = p.rows.as_ref().map_or(&[][..], |r| &r[..]);
        let q = fall.q_hold();
        let n = rows.len();
        let c = |i: usize| rows.get(i.min(n.saturating_sub(1))).map(|r| r.center_turn);
        let mid = usize::from(h / 2) * n / usize::from(h.max(1));
        let labels = [c(0), c(mid), c(n.saturating_sub(1))];
        (tune_fall::paint(&p.norm, rows, q, pw, ph), q, labels)
    };
    if let Some(c) = canvas {
        tui_gfx::show(frame, pic, c);
        s.ops.fall.drawn[k] = pic;
    }
    if gutter > 0 {
        gutter_labels(
            frame,
            Rect {
                x: r.x,
                width: gutter,
                ..pic
            },
            labels,
        );
    }
    if ticks > 0 {
        tick_row(frame, pic.x, pic.y + pic.height, pic.width, q);
    }
}

/// Turns at the top, middle and bottom rows of the picture.
fn gutter_labels(frame: &mut Frame, g: Rect, labels: [Option<usize>; 3]) {
    let h = g.height;
    if h == 0 {
        return;
    }
    let rows = [(0, true), (h / 2, h >= 3), (h.saturating_sub(1), h >= 2)];
    for ((dy, shown), t) in rows.into_iter().zip(labels) {
        let Some(t) = t.filter(|_| shown) else {
            continue;
        };
        let label = format!("{t:>w$}", w = usize::from(g.width - 1));
        put(frame, g.x, g.y + dy, g.width - 1, &label, fg(theme::DIM));
    }
}

/// Tune labels across the picture's columns, none over another.
fn tick_row(frame: &mut Frame, x0: u16, y: u16, w: u16, q: [f64; 2]) {
    if w < 2 || q[1] <= q[0] {
        return;
    }
    let mut free = x0;
    for (v, label) in tune_ticks(q, w) {
        let col = x0 + ((v - q[0]) / (q[1] - q[0]) * f64::from(w - 1)).round() as u16;
        let lw = width_of(&label);
        let start = col.saturating_sub(lw / 2).max(x0);
        if start < free || start + lw > x0 + w {
            continue;
        }
        put(frame, start, y, lw, &label, fg(theme::DIM));
        free = start + lw + 1;
    }
}
