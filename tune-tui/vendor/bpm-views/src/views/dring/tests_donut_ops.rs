//! The 3D view's Copy / Export (the stats table), its tolerance and scale
//! boxes, `t` going to the page, a click abandoning a text edit, and the
//! proof that no control of it writes anything.

use super::ops::test_util::{click_at, clipboard, draw, find_from, mouse, ExportDir};
use super::tests_donut::{donut_page, press};
use crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use pv_registry::Registry;

#[test]
fn copy_and_export_take_the_stats() {
    let _px = crate::test_env::pixels();
    let dir = ExportDir::new("donut");
    let r = Registry::spawn();
    let mut d = donut_page(&r, 3);
    draw(&mut d, 80, 24);
    let _ = crate::term_out::take_writes();
    press(&mut d, &r, KeyCode::Char('y'));
    let w = crate::term_out::take_writes();
    let text = clipboard(&w[0]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "plane\tBPM\trms mm\tmax mm");
    assert_eq!(lines.len(), 121, "60 H and 60 V BPMs");
    assert!(lines[1].starts_with("H\tHP101\t"), "{}", lines[1]);
    press(&mut d, &r, KeyCode::Char('h'));
    assert_eq!(
        super::donut_ui::stats_table(&d.state).rows.len(),
        60,
        "the planes drawn"
    );
    press(&mut d, &r, KeyCode::Char('E'));
    draw(&mut d, 80, 24);
    let names: Vec<String> = dir
        .files()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .any(|n| n.starts_with("dring-donut-") && n.ends_with(".csv")),
        "{names:?}"
    );
    assert!(
        names
            .iter()
            .any(|n| n.starts_with("dring-donut-") && n.ends_with(".png")),
        "{names:?}"
    );
}

#[test]
fn tolerance_and_scale_open_the_axis_box() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 3);
    let rows = draw(&mut d, 80, 24);
    let (x, y) = find_from(&rows, 3, "tol 0.50");
    click_at(&mut d, &r, (x, y));
    assert!(
        d.state.ops.axis.as_ref().is_some_and(|a| a.one),
        "one number"
    );
    for c in "0.8".chars() {
        press(&mut d, &r, KeyCode::Char(c));
    }
    press(&mut d, &r, KeyCode::Enter);
    assert_eq!(d.state.donut.st.tol, 0.8);
    press(&mut d, &r, KeyCode::Char('e'));
    assert!(
        d.state.ops.axis.as_ref().is_some_and(|a| !a.one),
        "the scale box"
    );
    d.state.ops.axis.as_mut().unwrap().text = "0 2".into();
    press(&mut d, &r, KeyCode::Enter);
    draw(&mut d, 80, 24);
    assert_eq!(d.state.donut.st.ring_units(), 0.25 / 2.0);
}

/// Every control by pointer and key: no write, no staged value, no dialog.
#[test]
fn no_write_paths() {
    let _px = crate::test_env::pixels();
    let _dir = ExportDir::new("donut-nowrite");
    let r = Registry::spawn();
    let mut d = donut_page(&r, 5);
    draw(&mut d, 80, 24);
    let targets: Vec<_> = d.state.donut.hits.iter().map(|h| h.0).collect();
    assert!(targets.len() >= 11, "{targets:?}");
    for t in targets {
        click_at(&mut d, &r, (t.x + t.width / 2, t.y));
        if d.state.ops.axis.is_some() {
            press(&mut d, &r, KeyCode::Esc);
        }
        draw(&mut d, 80, 24);
    }
    let plot = d
        .state
        .donut
        .hits
        .iter()
        .find(|h| h.1 == crate::widgets::donut::Hit::Plot)
        .unwrap()
        .0;
    let (px, py) = (plot.x + plot.width / 2, plot.y + plot.height / 2);
    d.handle_event(&mouse(MouseEventKind::Down(MouseButton::Left), px, py), &r);
    d.handle_event(
        &mouse(MouseEventKind::Drag(MouseButton::Left), px + 4, py + 1),
        &r,
    );
    d.handle_event(
        &mouse(MouseEventKind::Up(MouseButton::Left), px + 4, py + 1),
        &r,
    );
    d.handle_event(&mouse(MouseEventKind::ScrollUp, px, py), &r);
    for c in [
        ',', '.', '0', 'h', 'v', 'b', 't', 'i', 'u', 'e', 'y', 'E', 'D', 'D',
    ] {
        press(&mut d, &r, KeyCode::Char(c));
        if d.state.ops.axis.is_some() {
            press(&mut d, &r, KeyCode::Esc);
        }
        draw(&mut d, 80, 24);
    }
    for k in [KeyCode::Home, KeyCode::End] {
        press(&mut d, &r, k);
    }
    let _ = crate::term_out::take_writes();
    assert!(d.state.writes.latest().is_none());
    assert!(d.state.controls.dialog.is_none());
    assert!(d.state.controls.staged.is_none());
    for src in [
        include_str!("donut.rs"),
        include_str!("donut_ui.rs"),
        include_str!("../../widgets/donut.rs"),
        include_str!("../../widgets/donut_input.rs"),
        include_str!("../../widgets/donut_ref.rs"),
    ] {
        for bad in [".put(", "Writes", "s.writes", "controls::"] {
            assert!(!src.contains(bad), "{bad:?} in a 3D view source");
        }
    }
}

/// `t` is TBT on the 3D view as everywhere; the presets are chips only.
#[test]
fn t_opens_tbt_and_presets_are_chips() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 2);
    let rows = draw(&mut d, 80, 24);
    click_at(&mut d, &r, find_from(&rows, 4, " Top "));
    assert_eq!(
        d.state.donut.st.view,
        tui_gfx::camera::View3::Top,
        "the chip"
    );
    press(&mut d, &r, KeyCode::Char('t'));
    assert_eq!(d.state.view, super::state::View::Tbt, "t is the page's TBT");
    assert_eq!(d.state.donut.st.view, tui_gfx::camera::View3::Top);
}

#[test]
fn a_click_on_the_view_abandons_a_text_edit() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = donut_page(&r, 2);
    draw(&mut d, 80, 24);
    press(&mut d, &r, KeyCode::Char('/'));
    assert!(d.state.controls.input.is_some(), "search open");
    let a = d.state.donut.area;
    click_at(&mut d, &r, (a.x + a.width / 2, a.y + a.height / 2));
    assert!(d.state.controls.input.is_none(), "abandoned");
}

#[test]
fn the_3d_help_is_d_and_sits_in_the_hub_help() {
    let rows = crate::machine_help::help_rows(bpm_registry::SystemId::Dring);
    let own = super::DONUT_HELP;
    let at = rows.iter().position(|r| *r == own[0]).unwrap();
    assert_eq!(&rows[at..at + own.len()], own);
    let next = rows[at + own.len()].0;
    assert_eq!(next, "DELIVERY RING WRITES");
    assert!(own.iter().any(|(k, _)| k.contains("D / 3D chip")));
    assert!(!own
        .iter()
        .any(|(k, v)| k.contains("3 /") || v.contains(" 3 ")));
}
