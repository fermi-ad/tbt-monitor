//! The donut's camera and keys: a drag spins, the wheel zooms, `0` resets;
//! plane keys; views are chips only (`t` `i` `u` and `3` are the page's);
//! every matched key is consumed.

use super::donut::{key, mouse, DonutEvent, DonutState, Hit, Planes};
use super::donut_tests::{draw_into, ev, fix, press, rect_of};
use crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use tui_gfx::camera::{Camera, View3};

#[test]
fn drag_spins_and_zero_resets() {
    let fx = fix(3, 30, |_, _| 0.1);
    let mut st = DonutState::new(0.5);
    let (_, hits) = draw_into(&mut st, &fx, 80, 24);
    let az = st.cam.az;
    mouse(
        &mut st,
        ev(MouseEventKind::Down(MouseButton::Left), 40, 10),
        &hits,
        3,
    );
    mouse(
        &mut st,
        ev(MouseEventKind::Drag(MouseButton::Left), 50, 10),
        &hits,
        3,
    );
    mouse(
        &mut st,
        ev(MouseEventKind::Up(MouseButton::Left), 50, 10),
        &hits,
        3,
    );
    assert_ne!(st.cam.az, az, "a drag turns the ring");
    assert_eq!(st.cam.drag, None);
    mouse(&mut st, ev(MouseEventKind::ScrollUp, 40, 10), &hits, 3);
    assert!(st.cam.zoom > 1.0);
    let r = rect_of(&hits, Hit::View(View3::Top));
    mouse(
        &mut st,
        ev(MouseEventKind::Down(MouseButton::Left), r.x, r.y),
        &hits,
        3,
    );
    assert_eq!(st.view, View3::Top);
    key(&mut st, press(KeyCode::Char('0')), 3);
    assert_eq!(st.cam, Camera::default());
    assert_eq!(st.view, View3::Tilt);
}

#[test]
fn keys_pick_planes_and_views_and_leave_3() {
    let mut st = DonutState::new(0.5);
    for (c, p) in [('h', Planes::H), ('v', Planes::V), ('b', Planes::Both)] {
        assert_eq!(
            key(&mut st, press(KeyCode::Char(c)), 5),
            DonutEvent::Changed
        );
        assert_eq!(st.planes, p);
    }
    for c in ['t', 'i', 'u', '3'] {
        assert_eq!(
            key(&mut st, press(KeyCode::Char(c)), 5),
            DonutEvent::None,
            "{c} is the page's"
        );
        assert_eq!(st.view, View3::Tilt, "{c}: no preset by key");
    }
    let fx = fix(3, 30, |_, _| 0.1);
    let (_, hits) = draw_into(&mut st, &fx, 80, 24);
    let r = rect_of(&hits, Hit::Tolerance);
    let e = mouse(
        &mut st,
        ev(MouseEventKind::Down(MouseButton::Left), r.x, r.y),
        &hits,
        3,
    );
    assert_eq!(e, DonutEvent::Tolerance);
    let r = rect_of(&hits, Hit::Scale);
    let e = mouse(
        &mut st,
        ev(MouseEventKind::Down(MouseButton::Left), r.x, r.y),
        &hits,
        3,
    );
    assert_eq!(e, DonutEvent::Scale);
}

/// A key the widget matches never reaches the page, even when nothing moves
/// (on the Booster page `,` `.` `End` would step the Flash history).
#[test]
fn count_keys_are_consumed_at_the_ends() {
    let mut st = DonutState::new(0.5);
    st.follow(5);
    st.set_count(1, 5);
    for c in [KeyCode::Char(','), KeyCode::Home] {
        assert_ne!(key(&mut st, press(c), 5), DonutEvent::None, "{c:?} at 1");
        assert_eq!(st.count, 1);
    }
    st.set_count(5, 5);
    for c in [KeyCode::Char('.'), KeyCode::End] {
        assert_ne!(key(&mut st, press(c), 5), DonutEvent::None, "{c:?} at all");
        assert_eq!(st.count, 5);
    }
    let mut empty = DonutState::new(0.5);
    assert_ne!(
        key(&mut empty, press(KeyCode::Char(',')), 0),
        DonutEvent::None
    );
}
