//! No 3D view in a text terminal (xterm, the ACNET console; user,
//! 2026-11-14): no `3D` chip on row 1, `D` says why (`3` is not a 3D
//! key), nothing watched or stacked for it, and an open view leaves, its
//! boxes closed, when the pixels go.

use super::ops::test_util::{draw, live_page};
use super::state::View;
use super::tests_donut::{donut_page, feed3, press};
use super::Action;
use crate::widgets::donut::NEEDS_PIXELS;
use crossterm::event::KeyCode;
use pv_registry::Registry;

#[test]
fn a_text_terminal_has_no_3d_view() {
    let _t = crate::test_env::tier(false);
    let r = Registry::spawn();
    let mut d = live_page(&r);
    for w in [80u16, 100, 120] {
        for paused in [false, true] {
            if paused {
                press(&mut d, &r, KeyCode::Char('p'));
            }
            let rows = draw(&mut d, w, 24);
            let mut top: Vec<_> = d.ui.hits.iter().filter(|h| h.0.y == 0).cloned().collect();
            top.sort_by_key(|h| h.0.x);
            assert_eq!(
                top.len(),
                14,
                "{w} {paused}: every other chip:\n{}",
                rows[0]
            );
            assert!(
                !top.iter().any(|h| h.1 == Action::View(View::Donut)),
                "{}",
                rows[0]
            );
            assert!(!rows[0].contains(" 3D "), "{}", rows[0]);
            for pair in top.windows(2) {
                assert!(pair[0].0.width >= 3, "{w}: {:?}", pair[0]);
                assert!(
                    pair[0].0.x + pair[0].0.width < pair[1].0.x,
                    "{w}:\n{}",
                    rows[0]
                );
            }
            let last = top.last().unwrap().0;
            assert!(last.x + last.width <= w, "{}", rows[0]);
            if paused {
                press(&mut d, &r, KeyCode::Char('p'));
            }
        }
    }
    press(&mut d, &r, KeyCode::Char('3'));
    let rows = draw(&mut d, 120, 24);
    assert!(
        !rows[2].contains(NEEDS_PIXELS),
        "3 is not the 3D key: {}",
        rows[2]
    );
    press(&mut d, &r, KeyCode::Char('D'));
    assert_eq!(d.state.view, View::Overview);
    let rows = draw(&mut d, 120, 24);
    assert!(rows[2].contains(NEEDS_PIXELS), "{}", rows[2]);
    feed3(&mut d, &r, 1);
    assert_eq!(d.state.donut_avail(), 0, "no stacking in a text terminal");
    assert!(!d.state.feed.subscribed("DR:BPM:ORBIT:CLOSED_LAST:POSITION"));
}

#[test]
fn the_view_leaves_when_pixels_go() {
    let r = Registry::spawn();
    let mut d = {
        let _px = crate::test_env::pixels();
        let mut d = donut_page(&r, 2);
        d.state.show_view(View::Tbt, &r);
        press(&mut d, &r, KeyCode::Char('D'));
        assert_eq!(d.state.view, View::Donut);
        press(&mut d, &r, KeyCode::Char('e'));
        assert!(d.state.ops.axis.is_some(), "the scale box is open");
        d
    };
    let _t = crate::test_env::tier(false);
    let now = d.state.now;
    d.state.tick_at(&r, now);
    assert_eq!(d.state.view, View::Tbt, "back where it came from");
    assert!(d.state.ops.axis.is_none(), "its box closed with it");
    assert!(!d.state.feed.subscribed("DR:BPM:ORBIT:CLOSED_LAST:POSITION"));
}
