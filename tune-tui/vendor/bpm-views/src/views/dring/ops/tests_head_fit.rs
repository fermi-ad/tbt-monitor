//! Row 1's fit across a pause, and row 2's `≠` when the window has no room:
//! `Test mode` shortens first, then the `… ref` chips, so live keeps the
//! reference chips whole from 127 columns; a `used` window that differs from
//! the settings is never silently dropped.

use super::super::state::{Panel, View};
use super::super::ui::width_of;
use super::super::{Action, DringDashboard};
use super::test_util::{click_at, draw, draw_buf, key, live_page, rows_of};
use super::OpsAction;
use crate::theme;
use bpm_registry::dring::orbit_pv;
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

/// Row `y`'s targets left to right, each with the text drawn on it, and
/// the text after the last one (the PV counts on row 1).
fn labelled(d: &DringDashboard, rows: &[String], y: u16) -> (Vec<(Action, String)>, String) {
    let mut hits: Vec<_> = d.ui.hits.iter().filter(|(r, _)| r.y == y).collect();
    hits.sort_by_key(|(r, _)| r.x);
    let cells: Vec<char> = rows[usize::from(y)].chars().collect();
    let text =
        |a: u16, b: u16| -> String { cells[usize::from(a)..usize::from(b)].iter().collect() };
    let out = hits
        .iter()
        .map(|(r, a)| (a.clone(), text(r.x, r.x + r.width)))
        .collect();
    let end = hits.last().map_or(0, |(r, _)| r.x + r.width);
    (out, text(end, cells.len() as u16).trim().to_string())
}

fn press(d: &mut DringDashboard, r: &Handle, c: char) {
    d.handle_event(&key(KeyCode::Char(c)), r);
}

#[test]
fn test_mode_shortens_first_then_the_reference_chips() {
    // The pixel tier, where the 3D chip takes room (R4).
    let _t = crate::test_env::tier(true);
    test_mode_fit(true);
}

#[test]
fn a_text_terminal_shortens_the_reference_chips_first() {
    // No 3D chip. Live keeps every full label from 127 columns.
    let _t = crate::test_env::tier(false);
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let refs = |l: &str| ["Capture", "Load", "Save"].iter().any(|w| l.contains(w));
    for w in 127..=136u16 {
        let rows = draw(&mut d, w, 40);
        let (live, _) = labelled(&d, &rows, 0);
        press(&mut d, &r, 'p');
        let rows = draw(&mut d, w, 40);
        let (paused, _) = labelled(&d, &rows, 0);
        press(&mut d, &r, 'p');
        assert_eq!((live.len(), paused.len()), (14, 14), "{w}");
        assert!(
            live.iter().all(|(_, l)| !SHORT.contains(&l.trim())),
            "{w}: live keeps every full label: {live:?}"
        );
        for ((a, la), (b, lb)) in live.iter().zip(&paused) {
            assert_eq!(a, b, "{w}");
            if *a == Action::Ops(OpsAction::Pause) {
                assert!(lb.starts_with(" PAUSED "), "{w}: {lb:?}");
            } else if !refs(la) {
                assert_eq!(la, lb, "{w}: only the reference chips give room");
            }
        }
    }
    press(&mut d, &r, 'p');
    let held = bpm_registry::dring::status::fmt_clock_utc(d.state.orbit.event_time.unwrap());
    let rows = draw(&mut d, 127, 40);
    let tail =
        " Settings   Test mode   Log   Capture   Load   Save   \u{394}   Copy   Export   ? help ";
    assert_eq!(
        rows[0].trim_end(),
        format!(" Overview   TBT\u{b7}0   TUNE   PAUSED {held}  {tail}").trim_end(),
        "xterm row 1 at 127 paused"
    );
}

fn test_mode_fit(px: bool) {
    assert!(px, "the pixel tier's order");
    let n = 15;
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let gives = |l: &str| {
        ["Test mode", "Capture", "Load", "Save"]
            .iter()
            .any(|w| l.contains(w))
    };
    for w in 127..=141 {
        let rows = draw(&mut d, w, 40);
        let (live, _) = labelled(&d, &rows, 0);
        press(&mut d, &r, 'p');
        let rows = draw(&mut d, w, 40);
        let (paused, _) = labelled(&d, &rows, 0);
        press(&mut d, &r, 'p');
        assert_eq!(live.len(), n, "{px} {w}: {live:?}");
        assert_eq!(paused.len(), n, "{px} {w}: {paused:?}");
        let short: Vec<&str> = live
            .iter()
            .map(|(_, l)| l.trim())
            .filter(|l| SHORT.contains(l))
            .collect();
        let want: &[&str] = if w >= 132 { &[] } else { &["Test"] };
        assert_eq!(
            short, want,
            "{px} {w}: live shortens only Test mode, below 132"
        );
        for ((a, la), (b, lb)) in live.iter().zip(&paused) {
            assert_eq!(a, b, "{w}");
            if *a == Action::Ops(OpsAction::Pause) {
                assert_eq!(la, " Pause ", "{w}");
                assert!(lb.starts_with(" PAUSED "), "{w}: {lb:?}");
            } else if !gives(la) {
                assert_eq!(
                    la, lb,
                    "{w}: only Test mode and the reference chips give room"
                );
            }
        }
    }
    let held = bpm_registry::dring::status::fmt_clock_utc(d.state.orbit.event_time.unwrap());
    let head = " Overview   TBT\u{b7}0   TUNE   3D   ";
    let refs = "Capture ref   Load ref   Save ref";
    let rest = "\u{394}   Copy   Export   ? help";
    for (w, paused, mid) in [
        (
            127,
            false,
            format!("Pause   Settings   Test   Log   {refs}"),
        ),
        (
            132,
            false,
            format!("Pause   Settings   Test mode   Log   {refs}"),
        ),
        (
            127,
            true,
            format!("PAUSED {held}   Settings   Test   Log   Capture   Load   Save"),
        ),
        (
            132,
            true,
            format!("PAUSED {held}   Settings   Test   Log   Capture ref   Load   Save"),
        ),
    ] {
        if paused != d.state.ops.live.is_paused() {
            press(&mut d, &r, 'p');
        }
        let rows = draw(&mut d, w, 40);
        assert_eq!(
            rows[0].trim_end(),
            format!("{head}{mid}   {rest}"),
            "{px} {w} paused {paused}"
        );
        let _ = targets_ok(&d, w);
    }
    for paused in [false, true] {
        if paused != d.state.ops.live.is_paused() {
            press(&mut d, &r, 'p');
        }
        draw(&mut d, 80, 24);
        assert_eq!(targets_ok(&d, 80), n, "{px} 80 paused {paused}");
    }
}

/// Short labels row 1 can take.
const SHORT: [&str; 7] = ["Over", "Set", "Test", "Capture", "Load", "Save", "?"];

/// Row 1's targets are at least 3 cells, on screen and disjoint; how many.
fn targets_ok(d: &DringDashboard, w: u16) -> usize {
    let top: Vec<_> = d.ui.hits.iter().filter(|(r, _)| r.y == 0).collect();
    for (k, (a, x)) in top.iter().enumerate() {
        assert!(a.width >= 3 && a.x + a.width <= w, "{x:?} {a:?} at {w}");
        for (b, y) in &top[k + 1..] {
            assert!(!a.intersects(*b), "{x:?} overlaps {y:?} at {w}");
        }
    }
    top.len()
}

/// Row 2's `≠` chip, if drawn: its rect and whether it is amber.
fn differs_chip(d: &mut DringDashboard, w: u16) -> Option<(ratatui::layout::Rect, bool)> {
    let buf = draw_buf(d, w, 24);
    let rows = rows_of(&buf);
    let (row, _) = labelled(d, &rows, 1);
    row.iter().find(|(_, l)| l.trim() == "\u{2260}")?;
    let hit = d.ui.hits.iter().filter(|(r, _)| r.y == 1).find(|(r, _)| {
        let t: String = rows[1]
            .chars()
            .skip(usize::from(r.x))
            .take(usize::from(r.width))
            .collect();
        t.trim() == "\u{2260}"
    })?;
    let rect = hit.0;
    assert_eq!(hit.1, Action::Panel(Panel::Settings), "it opens Settings");
    assert_eq!(rect.width, 3, "a 3-cell target");
    let amber = buf[(rect.x + 1, 1)].bg == theme::WARN;
    Some((rect, amber))
}

#[test]
fn row_two_says_the_used_window_differs_when_the_window_has_no_room() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    // The start-turn setting reads 100 and orbit-builder used 0 · 1: they differ.
    for view in [View::Overview, View::Tbt] {
        d.state.show_view(view, &r);
        let (rect, amber) = differs_chip(&mut d, 80).expect("the ≠ chip at 80 columns");
        assert!(amber, "amber");
        let rows = draw(&mut d, 80, 24);
        assert!(
            !rows[1].contains("used"),
            "the window is dropped: {}",
            rows[1]
        );
        let (row, _) = labelled(&d, &rows, 1);
        let n = row.len();
        assert_eq!(
            [&row[n - 2].0, &row[n - 1].0],
            [&Action::Ghosts, &Action::Depth],
            "Ghosts and depth still end the row"
        );
        d.state.panel = None;
        click_at(&mut d, &r, (rect.x + 1, rect.y));
        assert_eq!(
            d.state.panel,
            Some(Panel::Settings),
            "a click opens Settings"
        );
        d.state.panel = None;
        // Wide, `used` is drawn in amber words instead.
        let rows = draw(&mut d, 200, 30);
        assert!(rows[1].contains("used 0 \u{b7} 1 turn"), "{}", rows[1]);
        assert!(differs_chip(&mut d, 200).is_none());
    }
    // Used as set: nothing to say.
    let name = d.state.orbit.name();
    let now = d.state.now;
    d.state.feed.ingest(
        &orbit_pv(&name, "WINDOW"),
        PvStatus::Connected,
        Some(PvValue::DoubleArray(vec![100.0, 1.0])),
        now,
    );
    d.state.tick_at(&r, now);
    // FLASH: start turn is the setting (100), one turn.
    assert_eq!(d.state.orbit.window, Some((100, 1)));
    assert!(differs_chip(&mut d, 80).is_none(), "no ≠ when used matches");
    let rows = draw(&mut d, 80, 24);
    assert!(width_of(rows[1].trim_end()) <= 80);
}
