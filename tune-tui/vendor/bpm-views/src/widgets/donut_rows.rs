//! The donut's control row and orbits slider (the stats lines are
//! [`super::donut_stats`]), and the text helpers both use. Every target is
//! recorded in the widget's [`Hits`]; a chip that does not fit whole is not
//! drawn. Chips look like the pages'.

use super::donut::{DonutState, Hit, Hits, Planes};
use crate::theme;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::Frame;
use tui_gfx::camera::View3;

pub(crate) fn width_of(t: &str) -> u16 {
    t.chars().count().min(usize::from(u16::MAX)) as u16
}

/// At most `w` columns of `text` at (x, y); the columns used.
pub(crate) fn put(f: &mut Frame, x: u16, y: u16, w: u16, text: &str, style: Style) -> u16 {
    let a = f.area();
    if y >= a.y + a.height || x >= a.x + a.width || w == 0 {
        return 0;
    }
    let w = w.min(a.x + a.width - x);
    // No control character reaches a cell, whatever a name holds.
    let t: String = text
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(usize::from(w))
        .collect();
    let used = width_of(&t);
    f.buffer_mut().set_string(x, y, t, style);
    used
}

pub(crate) fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

/// ` text ` as a target; the next free column (unchanged when it does not fit).
#[allow(clippy::too_many_arguments)]
fn chip(
    f: &mut Frame,
    hits: &mut Hits,
    x: u16,
    y: u16,
    right: u16,
    text: &str,
    on: bool,
    hit: Hit,
) -> u16 {
    let label = format!(" {text} ");
    let w = width_of(&label);
    if x + w > right {
        return x;
    }
    let style = if on {
        Style::default()
            .fg(theme::INK)
            .bg(theme::ACCENT)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme::FG).bg(theme::GRID)
    };
    put(f, x, y, w, &label, style);
    hits.push((Rect::new(x, y, w, 1), hit));
    x + w + 1
}

pub(crate) fn blank(f: &mut Frame, r: Rect) {
    let r = r.intersection(f.area());
    let style = Style::default().fg(theme::FG).bg(theme::BG);
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            f.buffer_mut()[(x, y)].set_char(' ').set_style(style);
        }
    }
}

/// A dim note in the middle of `r`.
pub(crate) fn note(f: &mut Frame, r: Rect, text: &str) {
    let w = width_of(text).min(r.width);
    put(
        f,
        r.x + (r.width - w) / 2,
        r.y + r.height / 2,
        w,
        text,
        fg(theme::DIM),
    );
}

pub(crate) fn control_row(f: &mut Frame, hits: &mut Hits, st: &DonutState, r: Rect) {
    let long = r.width >= 70;
    let right = r.x + r.width;
    let mut x = r.x;
    let sep = |f: &mut Frame, x: u16| -> u16 {
        if long {
            x + put(f, x, r.y, right.saturating_sub(x), "| ", fg(theme::DIM))
        } else {
            x
        }
    };
    for (t, p) in [("H", Planes::H), ("V", Planes::V), ("H+V", Planes::Both)] {
        x = chip(f, hits, x, r.y, right, t, st.planes == p, Hit::Planes(p));
    }
    x = sep(f, x);
    for (t, v) in [
        ("Top", View3::Top),
        ("Tilt", View3::Tilt),
        ("Flat", View3::Flat),
    ] {
        x = chip(f, hits, x, r.y, right, t, st.view == v, Hit::View(v));
    }
    x = sep(f, x);
    let scale = if long {
        format!("scale {}", st.scale.tag())
    } else {
        st.scale.tag().to_string()
    };
    x = chip(f, hits, x, r.y, right, &scale, false, Hit::Scale);
    x = sep(f, x);
    let tol = if long {
        format!("tol {:.2} mm", st.tol)
    } else {
        format!("tol {:.2}", st.tol)
    };
    chip(f, hits, x, r.y, right, &tol, false, Hit::Tolerance);
}

/// `orbits ◀ [=====|----] ▶ 12 / 340`; the bar between the brackets is the target.
pub(crate) fn slider_row(f: &mut Frame, hits: &mut Hits, st: &DonutState, r: Rect, avail: usize) {
    let right = r.x + r.width;
    let tail = format!(" {} / {}", st.count, avail);
    let mut x = r.x + put(f, r.x, r.y, r.width, "orbits ", fg(theme::FG));
    x = chip(f, hits, x, r.y, right, "\u{25c0}", false, Hit::Less);
    // "[" bar "]" " ▶ " tail
    let bw = right.saturating_sub(x + 2 + 4 + width_of(&tail));
    if bw < 3 {
        return;
    }
    put(f, x, r.y, 1, "[", fg(theme::DIM));
    let last = usize::from(bw - 1);
    let knob = if avail <= 1 {
        if avail == 1 {
            last
        } else {
            0
        }
    } else {
        (st.count.saturating_sub(1) * last + (avail - 1) / 2) / (avail - 1)
    };
    let bar: String = (0..=last)
        .map(|i| match i.cmp(&knob) {
            std::cmp::Ordering::Less => '=',
            std::cmp::Ordering::Equal if avail > 0 => '|',
            _ => '-',
        })
        .collect();
    put(f, x + 1, r.y, bw, &bar, fg(theme::ACCENT));
    hits.push((Rect::new(x + 1, r.y, bw, 1), Hit::Slider));
    put(f, x + 1 + bw, r.y, 1, "]", fg(theme::DIM));
    x = chip(
        f,
        hits,
        x + bw + 3,
        r.y,
        right,
        "\u{25b6}",
        false,
        Hit::More,
    );
    let tx = x.saturating_sub(1);
    put(f, tx, r.y, right.saturating_sub(tx), &tail, fg(theme::FG));
}
