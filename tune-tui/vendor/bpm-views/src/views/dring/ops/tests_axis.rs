//! Settable, steady axes on the Delivery Ring page, driven the way a person
//! drives them, over a registry with no IOC.

use super::super::DringDashboard;
use super::test_util::{
    click_at, draw, feed_orbit, feed_turns, find_from, find_in, key, live_page, mouse,
};
use super::AxisTarget;
use crate::views::dring::controls::PlotId;
use crate::views::DashEvent;
use crate::widgets::axis::AxisSide;
use bpm_registry::dring::orbit::OrbitType;
use crossterm::event::{Event, KeyCode, MouseButton, MouseEventKind};
use pv_registry::{Handle, Registry};

/// An orbit whose positions alternate `±a`: rms `a`.
fn rms_orbit(a: f64) -> impl Fn(usize) -> f64 {
    move |i| if i % 2 == 0 { a } else { -a }
}

fn type_text(d: &mut DringDashboard, r: &Handle, text: &str) {
    for c in text.chars() {
        d.handle_event(&key(KeyCode::Char(c)), r);
    }
}

/// Opens the box at `tag`'s first match, types `range` and presses Enter.
fn set_axis(d: &mut DringDashboard, r: &Handle, w: u16, h: u16, tag: &str, range: &str) {
    let rows = draw(d, w, h);
    click_at(d, r, find_from(&rows, 3, tag));
    assert!(d.state.ops.axis.is_some(), "{tag} opens the box");
    type_text(d, r, range);
    d.handle_event(&key(KeyCode::Enter), r);
    assert!(d.state.ops.axis.is_none(), "Enter sets and closes");
}

#[test]
fn clicking_the_h_position_axis_opens_the_box() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let rows = draw(&mut d, 80, 24);
    click_at(&mut d, &r, find_from(&rows, 3, "y auto"));
    let axis = d.state.ops.axis.as_ref().expect("the box is open");
    assert_eq!(axis.target, AxisTarget::Plot(PlotId::H, AxisSide::Left));
    assert!(axis.title.contains("Horizontal"), "{}", axis.title);
    assert!(axis.title.contains("position"), "{}", axis.title);
    let rows = draw(&mut d, 80, 24);
    assert!(rows.join("\n").contains("Horizontal position"), "drawn");
    type_text(&mut d, &r, "-3 3");
    d.handle_event(&key(KeyCode::Enter), &r);
    assert!(d.state.ops.axis.is_none());
    let rows = draw(&mut d, 80, 24);
    assert_eq!(d.state.h_plot.y_now(), [-3.0, 3.0]);
    assert!(rows.join("\n").contains("y set"), "{}", rows.join("\n"));
}

#[test]
fn clicking_the_intensity_axis_sets_the_bars() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    set_axis(&mut d, &r, 80, 24, "int auto", "0 3000");
    draw(&mut d, 80, 24);
    let a = d.state.h_plot.axis(AxisSide::Right);
    assert_eq!(a.range(), Some([0.0, 3000.0]));
    assert!(a.is_set());
    assert!(
        !d.state.h_plot.axis(AxisSide::Left).is_set(),
        "only the bars"
    );
}

#[test]
fn a_set_axis_survives_pulses_and_orbit_switches() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    set_axis(&mut d, &r, 120, 40, "y auto", "-3 3");
    for span in [0.1, 0.5, 2.0, 5.0, 9.0] {
        feed_orbit(&mut d, &r, rms_orbit(span));
        draw(&mut d, 120, 40);
        assert_eq!(d.state.h_plot.y_now(), [-3.0, 3.0], "span {span}");
    }
    d.state.set_type(OrbitType::Closed, &r);
    draw(&mut d, 120, 40);
    assert_eq!(d.state.h_plot.y_now(), [-3.0, 3.0], "CLOSED");
    d.state.set_type(OrbitType::Flash, &r);
    feed_orbit(&mut d, &r, rms_orbit(7.0));
    draw(&mut d, 120, 40);
    assert_eq!(d.state.h_plot.y_now(), [-3.0, 3.0], "back on FLASH");
}

#[test]
fn auto_is_steady_across_pulses() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    feed_orbit(&mut d, &r, rms_orbit(1.0));
    draw(&mut d, 120, 40);
    let r0 = d.state.h_plot.y_now();
    assert!(r0[0] <= -1.0 && r0[1] >= 1.0, "{r0:?}");
    for a in [0.2, 0.8] {
        feed_orbit(&mut d, &r, rms_orbit(a));
        draw(&mut d, 120, 40);
        assert_eq!(d.state.h_plot.y_now(), r0, "rms {a}");
    }
    feed_orbit(&mut d, &r, |i| 5.0 + (i % 2) as f64);
    draw(&mut d, 120, 40);
    let r1 = d.state.h_plot.y_now();
    assert!(r1[1] >= 6.0 && r1[0] <= r0[0], "grows to hold it: {r1:?}");
    let rows = draw(&mut d, 120, 40);
    click_at(&mut d, &r, find_from(&rows, 3, "y auto"));
    let rows = draw(&mut d, 120, 40);
    click_at(&mut d, &r, find_from(&rows, 3, "[Fit]"));
    assert!(d.state.ops.axis.is_none(), "Fit closes the box");
    draw(&mut d, 120, 40);
    let r2 = d.state.h_plot.y_now();
    assert!(
        r2[0] > 0.0 && r2[0] <= 5.0 && r2[1] >= 6.0,
        "fitted to 5..6: {r2:?}"
    );
    assert!(!d.state.h_plot.axis(AxisSide::Left).is_set(), "still auto");
}

#[test]
fn tbt_axes_are_settable_and_steady() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.state.open_tbt(0, &r);
    let p: Vec<f64> = (0..1000).map(|t| (t % 7) as f64 / 10.0).collect();
    feed_turns(&mut d, &r, "HP101", p, vec![1500.0; 1000]);
    let rows = draw(&mut d, 120, 40);
    let first = find_from(&rows, 3, "y auto");
    // The intensity plot's tag is the second, below the position plot's.
    click_at(
        &mut d,
        &r,
        find_from(&rows, usize::from(first.1) + 1, "y auto"),
    );
    let target = d.state.ops.axis.as_ref().map(|a| a.target);
    assert_eq!(target, Some(AxisTarget::Plot(PlotId::Int, AxisSide::Left)));
    type_text(&mut d, &r, "0 2000");
    d.handle_event(&key(KeyCode::Enter), &r);
    draw(&mut d, 120, 40);
    assert_eq!(d.state.int_plot.y_now(), [0.0, 2000.0]);
    let pos = d.state.pos_plot.y_now();
    for k in 1..=2 {
        let p: Vec<f64> = (0..1000)
            .map(|t| (t % 5) as f64 / (10.0 * k as f64))
            .collect();
        feed_turns(&mut d, &r, "HP101", p, vec![900.0 * k as f64; 1000]);
        draw(&mut d, 120, 40);
        assert_eq!(d.state.int_plot.y_now(), [0.0, 2000.0], "acquisition {k}");
        assert_eq!(d.state.pos_plot.y_now(), pos, "auto holds, acquisition {k}");
    }
}

#[test]
fn bad_input_explains_itself() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let rows = draw(&mut d, 80, 24);
    click_at(&mut d, &r, find_from(&rows, 3, "y auto"));
    type_text(&mut d, &r, "5 1");
    d.handle_event(&key(KeyCode::Enter), &r);
    assert!(d.state.ops.axis.is_some(), "the box stays open");
    let rows = draw(&mut d, 80, 24);
    let line = rows
        .iter()
        .find(|l| l.contains("min must be below max"))
        .unwrap_or_else(|| panic!("said in the box:\n{}", rows.join("\n")));
    let (x, _) = find_in(std::slice::from_ref(line), 0, "min must").unwrap();
    assert!(x > 10 && x < 70, "inside the centred box: {line}");
    assert!(!d.state.h_plot.axis(AxisSide::Left).is_set());
    assert!(d.wants_text(), "keys are the box's");
    d.handle_event(&key(KeyCode::Char('?')), &r);
    assert!(!d.take_help_request(), "? is not help here");
    assert!(d.state.ops.axis.as_ref().unwrap().text.ends_with('?'));
}

#[test]
fn auto_and_fit_drop_a_vertical_pan() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    feed_orbit(&mut d, &r, rms_orbit(1.0));
    let rows = draw(&mut d, 120, 40);
    let auto = d.state.h_plot.y_now();
    // Drag inside the H plot's graph, a few rows down.
    let (_, tag_y) = find_from(&rows, 3, "y auto");
    let (int_x, _) = find_from(&rows, 3, "int auto");
    let (x, y) = (int_x - 12, tag_y - 6);
    d.handle_event(&mouse(MouseEventKind::Down(MouseButton::Left), x, y), &r);
    d.handle_event(
        &mouse(MouseEventKind::Drag(MouseButton::Left), x, y + 3),
        &r,
    );
    d.handle_event(&mouse(MouseEventKind::Up(MouseButton::Left), x, y + 3), &r);
    let rows = draw(&mut d, 120, 40);
    assert_ne!(d.state.h_plot.y_now(), auto, "panned");
    assert!(rows.join("\n").contains("[y moved]"));
    for button in ["[Fit]", "[Auto]"] {
        click_at(&mut d, &r, find_from(&rows, 3, "y auto"));
        let boxed = draw(&mut d, 120, 40);
        click_at(&mut d, &r, find_from(&boxed, 3, button));
        assert!(d.state.ops.axis.is_none(), "{button} closes the box");
        let rows = draw(&mut d, 120, 40);
        assert!(!rows.join("\n").contains("[y moved]"), "{button}");
        let held = d.state.h_plot.axis(AxisSide::Left).range();
        assert_eq!(
            Some(d.state.h_plot.y_now()),
            held,
            "{button}: the fit shows"
        );
        assert_eq!(
            d.state.h_plot.y_now(),
            auto,
            "{button}: fitted to the same orbit"
        );
    }
}

#[test]
fn pasted_text_reaches_the_box() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let rows = draw(&mut d, 120, 40);
    let e = d.handle_event(&Event::Paste("1 2".into()), &r);
    assert!(matches!(e, DashEvent::NotConsumed), "no box, no taker");
    click_at(&mut d, &r, find_from(&rows, 3, "y auto"));
    d.handle_event(&Event::Paste("-2.5\n4".into()), &r);
    assert_eq!(d.state.ops.axis.as_ref().unwrap().text, "-2.5 4");
    d.handle_event(&key(KeyCode::Enter), &r);
    draw(&mut d, 120, 40);
    assert_eq!(d.state.h_plot.y_now(), [-2.5, 4.0]);
}
