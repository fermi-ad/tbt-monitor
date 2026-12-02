//! The final review's page-level fixes: Δ refits the auto axes, the top row
//! keeps every chip at 80 columns (Booster's order) and the orbit row ends
//! with Ghosts and depth, the waterfall's keys act only while it is on
//! screen, the status row keeps the builder's heartbeat at 80 columns, and
//! the footer follows an open box.

use super::super::state::View;
use super::super::{Action, DringDashboard};
use super::test_util::{click_at, draw, feed_orbit, find_in, key, live_page, status, ExportDir};
use super::OpsAction;
use crate::test_env::gfx;
use crate::views::DashEvent;
use bpm_registry::dring::orbit_builder_pv;
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

fn press(d: &mut DringDashboard, r: &Handle, c: char) -> DashEvent {
    d.handle_event(&key(KeyCode::Char(c)), r)
}

/// `±5` mm alternating, plus `extra(i)`.
fn orbit(extra: impl Fn(usize) -> f64) -> impl Fn(usize) -> f64 {
    move |i| if i % 2 == 0 { 5.0 } else { -5.0 } + extra(i)
}

fn h_span(d: &mut DringDashboard) -> f64 {
    draw(d, 120, 40);
    let y = d.state.h_plot.y_now();
    y[1] - y[0]
}

#[test]
fn delta_refits_the_auto_axes_and_keeps_a_set_one() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    feed_orbit(&mut d, &r, orbit(|_| 0.0));
    assert!(h_span(&mut d) >= 10.0);
    press(&mut d, &r, 'R');
    feed_orbit(&mut d, &r, orbit(|i| 0.05 * (i % 3) as f64));
    h_span(&mut d);
    press(&mut d, &r, 'd');
    assert!(d.state.orbit.delta_mode);
    let span = h_span(&mut d);
    assert!(span < 1.0, "a 0.05 mm difference is not drawn flat: {span}");
    press(&mut d, &r, 'd');
    assert!(h_span(&mut d) >= 10.0, "off: the orbit's scale again");
    // The chip does the same.
    let rows = draw(&mut d, 120, 40);
    click_at(
        &mut d,
        &r,
        find_in(&rows, 0, " \u{394} ").expect("the chip"),
    );
    assert!(d.state.orbit.delta_mode);
    assert!(h_span(&mut d) < 1.0, "the chip refits too");
    // Grown by a bigger difference, then captured: the flat delta is fitted.
    feed_orbit(&mut d, &r, orbit(|i| if i % 2 == 0 { 3.0 } else { -3.0 }));
    assert!(h_span(&mut d) >= 6.0);
    press(&mut d, &r, 'R');
    assert!(h_span(&mut d) <= 2.5, "a capture in \u{394} refits");
    // A set axis is kept through all of it.
    d.state.h_plot.pin_y(-3.0, 3.0);
    for _ in 0..2 {
        press(&mut d, &r, 'd');
        draw(&mut d, 120, 40);
        assert_eq!(d.state.h_plot.y_now(), [-3.0, 3.0]);
    }
}

#[test]
fn a_reference_loaded_in_delta_refits() {
    let _g = gfx();
    let _dir = ExportDir::new("deltaload");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    feed_orbit(&mut d, &r, orbit(|_| 0.0));
    press(&mut d, &r, 'R');
    let rows = draw(&mut d, 220, 50);
    click_at(
        &mut d,
        &r,
        find_in(&rows, 0, " Save ref ").expect("Save ref"),
    );
    // A flat reference, so Δ is the whole ±5 mm orbit.
    feed_orbit(&mut d, &r, |_| 0.0);
    press(&mut d, &r, 'R');
    feed_orbit(&mut d, &r, orbit(|i| 0.05 * (i % 3) as f64));
    press(&mut d, &r, 'd');
    assert!(h_span(&mut d) >= 10.0);
    press(&mut d, &r, 'L');
    draw(&mut d, 220, 50);
    d.handle_event(&key(KeyCode::Enter), &r);
    assert!(d.state.ops.picker.is_none(), "loaded");
    assert!(
        h_span(&mut d) < 1.0,
        "the loaded reference's delta is fitted"
    );
}

/// Row `y`'s targets, left to right: each at least 3 cells, on screen, with
/// a gap after it.
fn row_targets(d: &DringDashboard, y: u16, w: u16, at: &str) -> Vec<Action> {
    let mut top: Vec<_> = d.ui.hits.iter().filter(|(r, _)| r.y == y).collect();
    top.sort_by_key(|(r, _)| r.x);
    for (k, (rect, a)) in top.iter().enumerate() {
        assert!(rect.width >= 3, "{a:?} {rect:?}, {at}");
        assert!(rect.x + rect.width <= w, "{at}");
        for (other, b) in &top[k + 1..] {
            assert!(!rect.intersects(*other), "{a:?} overlaps {b:?}, {at}");
            assert!(other.x > rect.x + rect.width, "a gap after {a:?}, {at}");
        }
    }
    top.into_iter().map(|(_, a)| a.clone()).collect()
}

#[test]
fn the_top_row_keeps_every_chip_at_80_100_and_120_columns() {
    // Both tiers: a text terminal draws every chip but 3D.
    for px in [true, false] {
        let _t = crate::test_env::tier(px);
        top_row_keeps_every_chip(px);
    }
}

fn top_row_keeps_every_chip(px: bool) {
    use super::super::state::Panel;
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let mut want: Vec<Action> = vec![
        Action::View(View::Overview),
        Action::View(View::Tbt),
        Action::View(View::Tune),
        Action::View(View::Donut),
        Action::Ops(OpsAction::Pause),
        Action::Panel(Panel::Settings),
        Action::Panel(Panel::Test),
        Action::Panel(Panel::Log),
        Action::Capture,
        Action::Ops(OpsAction::LoadRef),
        Action::Ops(OpsAction::SaveRef),
        Action::Delta,
        Action::Ops(OpsAction::Copy),
        Action::Ops(OpsAction::Export),
        Action::Ops(OpsAction::Help),
    ];
    if !px {
        want.remove(3);
    }
    let save = want
        .iter()
        .position(|a| *a == Action::Ops(OpsAction::SaveRef))
        .unwrap();
    for captured in [false, true] {
        if captured {
            press(&mut d, &r, 'R');
        }
        for (w, h) in [(80, 24), (100, 30), (120, 40)] {
            for paused in [false, true] {
                if paused != d.state.ops.live.is_paused() {
                    press(&mut d, &r, 'p');
                }
                let rows = draw(&mut d, w, h);
                let at = format!("{px} {w}x{h} ref {captured} paused {paused}: {}", rows[0]);
                let top = row_targets(&d, 0, w, &at);
                // Without a reference Save ref is dim: its click says why.
                let mut want = want.clone();
                if !captured {
                    want[save] = Action::Ops(OpsAction::Why(super::refs::SAVE_NEEDS));
                }
                assert_eq!(top, want, "{at}");
                for gone in [
                    Action::Ops(OpsAction::Pane(super::panes::Pane::Fft)),
                    Action::Ops(OpsAction::Pane(super::panes::Pane::Waterfall)),
                    Action::Ops(OpsAction::Waterfall),
                    Action::Ghosts,
                ] {
                    assert!(!top.contains(&gone), "{gone:?} left row 1, {at}");
                }
                assert!(
                    !d.ui.hits.iter().any(|(r, _)| r.y == 2),
                    "row 3 has no chips, {at}: {}",
                    rows[2]
                );
            }
        }
    }
    let rows = draw(&mut d, 80, 24);
    for label in [
        if px { "Cap" } else { "Capture" },
        "TUNE",
        "Load",
        "Save",
        "Copy",
        "Export",
        " ? ",
        " \u{394} ",
    ] {
        assert!(rows[0].contains(label), "{label}: {}", rows[0]);
    }
    assert_eq!(rows[0].contains(" 3D "), px, "{px}: {}", rows[0]);
    for label in ["FFT", "Fall", "Ghost"] {
        assert!(!rows[0].contains(label), "{label}: {}", rows[0]);
    }
    let rows = draw(&mut d, 200, 30);
    assert!(rows[0].contains(" Capture ref ") && rows[0].contains(" ? help "));
    assert!(
        rows[0].trim_end().ends_with("lost"),
        "the PV counts: {}",
        rows[0]
    );
}

#[test]
fn the_orbit_row_ends_with_ghosts_and_depth_at_every_width() {
    use bpm_registry::dring::orbit::OrbitType;
    let r = Registry::spawn();
    let mut d = live_page(&r);
    for t in OrbitType::ALL {
        d.state.set_type(t, &r);
        for (w, h) in [(80, 24), (100, 30), (120, 40)] {
            for view in [View::Overview, View::Tbt] {
                d.state.show_view(view, &r);
                let rows = draw(&mut d, w, h);
                let at = format!("{t:?} {w}x{h} {view:?}: {}", rows[1]);
                let row = row_targets(&d, 1, w, &at);
                let types = row
                    .iter()
                    .filter(|a| matches!(a, Action::OrbitType(_)))
                    .count();
                assert_eq!(types, 4, "{at}");
                let events = row
                    .iter()
                    .filter(|a| matches!(a, Action::OrbitEvent(_)))
                    .count();
                let want = if t.events() { 9 } else { 0 };
                assert_eq!(events, want, "every event chip, {at}");
                assert_eq!(
                    &row[row.len() - 2..],
                    [Action::Ghosts, Action::Depth],
                    "{at}"
                );
            }
        }
    }
    // Wide, the row reads as it did, Ghosts after the window.
    d.state.set_type(OrbitType::Flash, &r);
    let rows = draw(&mut d, 200, 30);
    assert!(rows[1].starts_with("ORBIT  FLASH "), "{}", rows[1]);
    let g = rows[1].find(" Ghosts ").expect("Ghosts");
    assert!(rows[1].find("turns 1").unwrap() < g, "{}", rows[1]);
    assert!(rows[1].contains(" depth 16 "), "{}", rows[1]);
}

#[test]
fn waterfall_keys_act_only_while_it_is_on_screen() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    for c in ['[', ']', 'Q'] {
        assert!(
            matches!(press(&mut d, &r, c), DashEvent::NotConsumed),
            "{c}"
        );
    }
    press(&mut d, &r, 'w');
    assert!(d.state.view == View::Tbt && d.state.ops.fall.on);
    let window = d.state.ops.fall.window;
    assert!(matches!(press(&mut d, &r, ']'), DashEvent::Consumed));
    assert_ne!(d.state.ops.fall.window, window, "] steps the window");
    d.state.show_view(View::Overview, &r);
    assert!(d.state.ops.fall.on, "still on, off screen");
    for c in ['[', ']', 'Q'] {
        assert!(
            matches!(press(&mut d, &r, c), DashEvent::NotConsumed),
            "{c}"
        );
    }
    assert!(d.state.ops.axis.is_none(), "no Q box from the Overview");
}

#[test]
fn eighty_columns_paused_keep_paused_and_the_heartbeat() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let now = d.state.now;
    let beat = orbit_builder_pv("HEARTBEAT");
    for (k, t) in [(1, now - 1.0), (2, now)] {
        let v = Some(PvValue::Long(k));
        d.state.feed.ingest(&beat, PvStatus::Connected, v, t);
    }
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 80, 24);
    assert!(
        status(&rows).contains("builder beating"),
        "live: {}",
        rows[2]
    );
    press(&mut d, &r, 'p');
    let held = bpm_registry::dring::status::fmt_clock_utc(d.state.orbit.event_time.unwrap());
    let rows = draw(&mut d, 80, 24);
    let hm = format!("PAUSED {}", &held[..5]);
    assert!(rows[0].contains(&hm), "the chip's short form: {}", rows[0]);
    assert!(!rows[0].contains(&format!("PAUSED {held}")), "{}", rows[0]);
    assert!(status(&rows).contains("builder beating"), "{}", rows[2]);
    assert!(!status(&rows).contains("PAUSED"), "{}", rows[2]);
    let rows = draw(&mut d, 220, 50);
    assert!(rows[0].contains(&format!(" PAUSED {held} ")), "{}", rows[0]);
}

#[test]
fn the_footer_follows_an_open_box() {
    let _g = gfx();
    let _dir = ExportDir::new("footer");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let keys = |d: &DringDashboard| d.footer_hints().iter().map(|h| h.0).collect::<Vec<_>>();
    let overview = keys(&d);
    for k in ["p", "w", "y/E"] {
        assert!(overview.contains(&k), "{k}: {overview:?}");
    }
    press(&mut d, &r, 'e');
    assert!(d.state.ops.axis.is_some());
    assert_eq!(keys(&d), ["Enter", "Esc"]);
    d.handle_event(&key(KeyCode::Esc), &r);
    press(&mut d, &r, 'L');
    assert!(d.state.ops.picker.is_some());
    assert!(keys(&d).ends_with(&["Enter", "Esc"]), "{:?}", keys(&d));
    d.handle_event(&key(KeyCode::Esc), &r);
    assert_eq!(keys(&d), overview);
}
