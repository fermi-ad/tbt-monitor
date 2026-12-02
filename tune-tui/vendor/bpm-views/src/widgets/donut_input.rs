//! The donut's pointer and keys. Pointer first: every key has a target on
//! screen. A drag on the plot spins the ring, the wheel zooms it, a drag on
//! the slider picks the count. Nothing here writes anything.

use super::donut::{DonutEvent, DonutState, Hit, Hits, Planes};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use tui_gfx::camera::View3;

fn hit_at(hits: &Hits, x: u16, y: u16) -> Option<(Rect, Hit)> {
    hits.iter()
        .rev()
        .find(|(r, _)| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height)
        .copied()
}

/// A count step is consumed even at an end: the page must not act on the key.
fn count(st: &mut DonutState, to: impl Fn(usize) -> usize, avail: usize) -> DonutEvent {
    st.set_count(to(st.count), avail);
    DonutEvent::Changed
}

/// The count at column `x` of the slider bar `r`.
fn slide_to(st: &mut DonutState, r: Rect, x: u16, avail: usize) -> DonutEvent {
    let last = u32::from(r.width.max(1) - 1);
    let dx = u32::from(x.clamp(r.x, r.x + r.width.max(1) - 1) - r.x);
    let n = if last == 0 || avail <= 1 {
        avail
    } else {
        1 + ((dx as f64 * (avail - 1) as f64) / last as f64).round() as usize
    };
    st.set_count(n, avail);
    DonutEvent::Changed
}

pub fn mouse(st: &mut DonutState, ev: MouseEvent, hits: &Hits, avail: usize) -> DonutEvent {
    let (x, y) = (ev.column, ev.row);
    match ev.kind {
        MouseEventKind::Down(MouseButton::Left) => match hit_at(hits, x, y) {
            Some((_, Hit::Planes(p))) => {
                st.planes = p;
                DonutEvent::Changed
            }
            Some((_, Hit::View(v))) => {
                st.set_view(v);
                DonutEvent::Changed
            }
            Some((_, Hit::Scale)) => DonutEvent::Scale,
            Some((_, Hit::Tolerance)) => DonutEvent::Tolerance,
            Some((_, Hit::Less)) => count(st, |c| c.saturating_sub(1), avail),
            Some((_, Hit::More)) => count(st, |c| c + 1, avail),
            Some((r, Hit::Slider)) => {
                st.slide = true;
                slide_to(st, r, x, avail)
            }
            Some((_, Hit::Plot)) => {
                st.cam.drag = Some((x, y));
                DonutEvent::None
            }
            None => DonutEvent::None,
        },
        MouseEventKind::Drag(MouseButton::Left) => {
            if st.slide {
                let bar = hits.iter().find(|(_, h)| *h == Hit::Slider);
                return bar.map_or(DonutEvent::None, |(r, _)| slide_to(st, *r, x, avail));
            }
            let Some((px, py)) = st.cam.drag else {
                return DonutEvent::None;
            };
            st.cam.drag = Some((x, y));
            if st.view == View3::Flat {
                return DonutEvent::None;
            }
            st.cam
                .turn(i32::from(x) - i32::from(px), i32::from(y) - i32::from(py));
            DonutEvent::Changed
        }
        MouseEventKind::Up(_) => {
            st.slide = false;
            st.cam.drag = None;
            DonutEvent::None
        }
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            if !matches!(hit_at(hits, x, y), Some((_, Hit::Plot))) || st.view == View3::Flat {
                return DonutEvent::None;
            }
            st.cam.zoom_by(if ev.kind == MouseEventKind::ScrollUp {
                1
            } else {
                -1
            });
            DonutEvent::Changed
        }
        _ => DonutEvent::None,
    }
}

/// `,` `.` count ∓1, `Home` 1, `End` all, `0` camera reset, `h` `v` `b`
/// planes: each is consumed (never `None`), even when nothing moves. Top,
/// Tilt and Flat are chips only: `t` is the pages' TBT, and `3` theirs too,
/// so neither is ever taken.
pub fn key(st: &mut DonutState, k: KeyEvent, avail: usize) -> DonutEvent {
    if k.kind == KeyEventKind::Release {
        return DonutEvent::None;
    }
    let planes = |st: &mut DonutState, p| {
        st.planes = p;
        DonutEvent::Changed
    };
    match k.code {
        KeyCode::Char(',') => count(st, |c| c.saturating_sub(1), avail),
        KeyCode::Char('.') => count(st, |c| c + 1, avail),
        KeyCode::Home => count(st, |_| 1, avail),
        KeyCode::End => count(st, |_| avail, avail),
        KeyCode::Char('0') => {
            st.cam.reset();
            st.view = View3::Tilt;
            DonutEvent::Changed
        }
        KeyCode::Char('h') => planes(st, Planes::H),
        KeyCode::Char('v') => planes(st, Planes::V),
        KeyCode::Char('b') => planes(st, Planes::Both),
        _ => DonutEvent::None,
    }
}
