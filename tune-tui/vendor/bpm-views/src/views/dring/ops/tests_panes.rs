//! The TBT pane row, as on the Booster page: each pane a toggle, the panes
//! stacked in the row's order, at least one on, and the waterfall's window
//! stepper and sources on the row while it is on.

use super::super::state::View;
use super::super::{Action, DringDashboard};
use super::panes::{Pane, LAST_PANE};
use super::test_util::{click_at, draw, feed_turns, key, live_page, status};
use super::OpsAction;
use crate::test_env::gfx;
use bpm_registry::dring::{bpm_at, BPM_COUNT};
use crossterm::event::KeyCode;
use pv_registry::{Handle, Registry};
use ratatui::layout::Rect;

/// The pane row: the plot column's first row, under the three head rows.
const ROW: u16 = 3;

fn tbt_page(r: &Handle) -> DringDashboard {
    let mut d = live_page(r);
    let i = (0..BPM_COUNT).find(|i| bpm_at(*i) == "HP101").unwrap();
    d.state.open_tbt(i, r);
    let p: Vec<f64> = (0..2000).map(|k| (k as f64 * 1.9).sin()).collect();
    feed_turns(&mut d, r, "HP101", p, vec![1500.0; 2000]);
    d
}

fn row_hits(d: &DringDashboard) -> Vec<(Rect, Action)> {
    let mut v: Vec<_> =
        d.ui.hits
            .iter()
            .filter(|(r, _)| r.y == ROW)
            .cloned()
            .collect();
    v.sort_by_key(|(r, _)| r.x);
    v
}

fn click_pane(d: &mut DringDashboard, r: &Handle, p: Pane) {
    let (rect, _) = row_hits(d)
        .into_iter()
        .find(|(_, a)| *a == Action::Ops(OpsAction::Pane(p)))
        .unwrap_or_else(|| panic!("{p:?} on the pane row"));
    click_at(d, r, (rect.x, rect.y));
}

/// The first row (from the pane row down) whose text has `title`.
fn title_row(rows: &[String], title: &str) -> Option<usize> {
    (ROW as usize + 1..rows.len()).find(|&y| rows[y].contains(title))
}

const TITLES: [(Pane, &str); 4] = [
    (Pane::Position, "TBT position"),
    (Pane::Intensity, "TBT intensity"),
    (Pane::Fft, "FFT position"),
    (Pane::Waterfall, "Tune H"),
];

#[test]
fn each_pane_chip_shows_and_hides_its_pane() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = tbt_page(&r);
    let rows = draw(&mut d, 120, 40);
    assert!(
        rows[ROW as usize].contains(" Position   Intensity   FFT   Waterfall "),
        "{}",
        rows[ROW as usize]
    );
    for (p, title) in TITLES {
        let rows = draw(&mut d, 120, 40);
        let was = title_row(&rows, title).is_some();
        click_pane(&mut d, &r, p);
        let rows = draw(&mut d, 120, 40);
        assert_ne!(
            title_row(&rows, title).is_some(),
            was,
            "{p:?} toggled:\n{}",
            rows.join("\n")
        );
        click_pane(&mut d, &r, p);
        let rows = draw(&mut d, 120, 40);
        assert_eq!(title_row(&rows, title).is_some(), was, "{p:?} back");
    }
}

#[test]
fn all_four_panes_stack_in_the_rows_order() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = tbt_page(&r);
    draw(&mut d, 120, 50);
    click_pane(&mut d, &r, Pane::Fft);
    click_pane(&mut d, &r, Pane::Waterfall);
    let rows = draw(&mut d, 120, 50);
    let ys: Vec<usize> = TITLES
        .iter()
        .map(|(p, t)| title_row(&rows, t).unwrap_or_else(|| panic!("{p:?}:\n{}", rows.join("\n"))))
        .collect();
    assert!(
        ys.windows(2).all(|w| w[0] < w[1]),
        "{ys:?}:\n{}",
        rows.join("\n")
    );
    let chips = row_hits(&d)
        .iter()
        .filter(|(_, a)| matches!(a, Action::Ops(OpsAction::Pane(_))))
        .count();
    assert_eq!(chips, 4, "one chip per pane");
    // Position off: intensity, the FFT and the waterfall stay, in order.
    click_pane(&mut d, &r, Pane::Position);
    let rows = draw(&mut d, 120, 50);
    assert!(title_row(&rows, "TBT position").is_none());
    let ys: Vec<usize> = TITLES[1..]
        .iter()
        .map(|(_, t)| title_row(&rows, t).unwrap())
        .collect();
    assert!(ys.windows(2).all(|w| w[0] < w[1]), "{ys:?}");
    // The FFT still has its turns with position hidden.
    assert!(
        !rows.join("\n").contains("too few turns"),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn the_last_pane_on_stays_on() {
    let r = Registry::spawn();
    let mut d = tbt_page(&r);
    draw(&mut d, 120, 40);
    click_pane(&mut d, &r, Pane::Position);
    assert!(!d.state.ops.panes.pos);
    draw(&mut d, 120, 40);
    click_pane(&mut d, &r, Pane::Intensity);
    assert!(d.state.ops.panes.int, "the last one stays");
    let rows = draw(&mut d, 120, 40);
    assert!(status(&rows).contains(LAST_PANE), "{}", rows[2]);
    // f and w can add panes, and the last of those stays too.
    d.handle_event(&key(KeyCode::Char('f')), &r);
    assert!(d.state.fft.on);
    click_pane(&mut d, &r, Pane::Intensity);
    assert!(!d.state.ops.panes.int, "the FFT is on, so intensity may go");
    d.handle_event(&key(KeyCode::Char('f')), &r);
    assert!(d.state.fft.on, "f keeps the last pane on");
    d.handle_event(&key(KeyCode::Char('w')), &r);
    assert!(d.state.ops.fall.on);
    d.handle_event(&key(KeyCode::Char('f')), &r);
    assert!(!d.state.fft.on);
    d.handle_event(&key(KeyCode::Char('w')), &r);
    assert!(d.state.ops.fall.on, "w keeps the last pane on");
    let rows = draw(&mut d, 120, 40);
    assert!(title_row(&rows, "Tune H").is_some(), "{}", rows.join("\n"));
}

#[test]
fn the_waterfalls_stepper_and_sources_sit_on_the_pane_row() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = tbt_page(&r);
    let rows = draw(&mut d, 120, 40);
    assert!(!rows[ROW as usize].contains('\u{25c0}'), "off: no stepper");
    d.handle_event(&key(KeyCode::Char('w')), &r);
    for (w, h) in [(80, 24), (100, 30), (120, 40), (200, 50)] {
        let rows = draw(&mut d, w, h);
        let at = format!("{w}x{h}: {}", rows[ROW as usize]);
        let hits = row_hits(&d);
        for (k, (a, _)) in hits.iter().enumerate() {
            assert!(a.width >= 3, "{at}");
            assert!(a.x + a.width <= w, "{at}");
            if let Some((b, _)) = hits.get(k + 1) {
                assert!(b.x > a.x + a.width, "{a:?} abuts {b:?}, {at}");
            }
        }
        let has = |want: &dyn Fn(&OpsAction) -> bool| {
            hits.iter()
                .any(|(_, a)| matches!(a, Action::Ops(o) if want(o)))
        };
        assert!(has(&|o| *o == OpsAction::Window(-1)), "{at}");
        assert!(has(&|o| *o == OpsAction::Window(1)), "{at}");
        assert!(
            has(&|o| matches!(o, OpsAction::FallSource(_) | OpsAction::Why(_))),
            "{at}"
        );
        assert!(
            rows[ROW as usize].contains(" Server ") && rows[ROW as usize].contains(" Local "),
            "{at}"
        );
        // Q and Copy: on the pane row if they fit, else on the waterfall's title row.
        let q_on_row = has(&|o| *o == OpsAction::FallQ);
        let q_anywhere =
            d.ui.hits
                .iter()
                .any(|(_, a)| *a == Action::Ops(OpsAction::FallQ));
        assert!(q_anywhere, "{at}: the Q box is reachable");
        let copy = d.ui.hits.iter().any(|(_, a)| {
            *a == Action::Ops(OpsAction::CopyFall)
                || *a == Action::Ops(OpsAction::Why("nothing to copy: no waterfall rows"))
        });
        assert!(copy, "{at}: Copy is reachable");
        let q_below =
            d.ui.hits
                .iter()
                .any(|(r, a)| r.y > ROW && *a == Action::Ops(OpsAction::FallQ));
        assert_eq!(
            q_below, !q_on_row,
            "{at}: the waterfall's title row has only what the pane row lacks"
        );
        if w == 200 {
            assert!(q_on_row, "{at}: room for all of it");
        }
    }
    // The stepper on the pane row steps Local's window.
    let rows = draw(&mut d, 120, 40);
    let window = d.state.ops.fall.window;
    let (rect, _) = row_hits(&d)
        .into_iter()
        .find(|(_, a)| *a == Action::Ops(OpsAction::Window(1)))
        .unwrap();
    click_at(&mut d, &r, (rect.x, rect.y));
    assert_ne!(d.state.ops.fall.window, window, "{}", rows[ROW as usize]);
    // FFT, waterfall, position and intensity together.
    d.state.fft.on = true;
    let rows = draw(&mut d, 120, 50);
    for (_, t) in TITLES {
        assert!(title_row(&rows, t).is_some(), "{t}:\n{}", rows.join("\n"));
    }
    assert_eq!(d.state.view, View::Tbt);
}
