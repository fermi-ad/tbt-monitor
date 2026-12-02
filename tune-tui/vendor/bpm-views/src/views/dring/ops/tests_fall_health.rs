//! The Server source's health and the waterfall's Q box: a refused RESULT
//! is said and turns the Server chip amber; PR #10's freshness rules (no
//! source, a future source, older than `stale_after_ms`) show amber in the
//! title even while STATE says live, early enough to survive 80 columns;
//! the Q box ranges each source on its own scale.

use super::super::{Action, DringDashboard};
use super::fall::server_shown;
use super::fall::FallSource;
use super::fall_actions::TO_SERVER;
use super::fall_titles::health;
use super::test_util::{click_at, draw, draw_buf, find_from, key, rows_of};
use super::tests_fall::{fall_page, feed_hp101, sine};
use super::tests_fall_server::{ms_ago, result_json, row_with, serve, served_page, with_source};
use super::OpsAction;
use crate::test_env::gfx;
use crate::theme;
use bpm_registry::dring::tune_result::pv;
use crossterm::event::KeyCode;
use pv_registry::{PvStatus, Registry};

/// How many times the page said something containing `what`.
fn said(d: &DringDashboard, what: &str) -> usize {
    d.state
        .feed
        .log_lines()
        .filter(|l| l.text.contains(what))
        .count()
}

#[test]
fn invalid_json_says_why_and_local_still_works() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    serve(&mut d, &r, "{not json".into());
    assert!(!server_shown(&d.state), "Local while RESULT is invalid");
    let buf = draw_buf(&mut d, 220, 60);
    let rows = rows_of(&buf);
    row_with(&rows, "Tune H HP101");
    let at = find_from(&rows, 3, " Server ");
    assert_eq!(buf[at].bg, theme::WARN, "connected but refused: amber");
    assert!(said(&d, "server RESULT invalid: ") == 1, "said, not silent");
    click_at(&mut d, &r, at);
    assert_eq!(d.state.ops.fall.chosen, Some(FallSource::Server));
    let buf = draw_buf(&mut d, 220, 60);
    let rows = rows_of(&buf);
    let (x, y) = find_from(&rows, 3, "server RESULT invalid: ");
    assert_eq!(buf[(x - 1, y)].fg, theme::DIM);
    let at = find_from(&rows, 3, " Local ");
    click_at(&mut d, &r, at);
    let rows = draw(&mut d, 220, 60);
    assert!(row_with(&rows, "Tune H HP101").contains("window 1024"));
}

#[test]
fn a_refused_result_is_said_once_while_it_stays_the_same() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    for gen in [1, 2] {
        let bad =
            result_json(gen, false, &[]).replace(r#""schema_version":1"#, r#""schema_version":9"#);
        serve(&mut d, &r, bad);
        draw(&mut d, 220, 60);
    }
    assert_eq!(
        said(&d, "server RESULT invalid: unsupported result schema 9"),
        1
    );
    assert!(d.state.ops.fall.server.invalid(&d.state.feed));
    serve(&mut d, &r, result_json(3, false, &[]));
    assert!(server_shown(&d.state), "a valid one brings Server back");
}

#[test]
fn freshness_follows_pr10_even_while_state_is_live() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    let quick = r#"{"quality":{"stale_after_ms":5000}}"#;
    let cases: [(f64, &str, Option<&str>); 5] = [
        (1.0, "{}", None),
        (f64::NAN, "{}", Some("no source")),
        (-10.0, "{}", Some("future source")),
        (40.0, "{}", Some("stale")),
        (6.0, quick, Some("stale")),
    ];
    for (gen, (ago, spec, want)) in cases.into_iter().enumerate() {
        let src = if ago.is_nan() { 0 } else { ms_ago(&d, ago) };
        let json = with_source(&result_json(gen as u64 + 1, false, &[]), src, spec);
        serve(&mut d, &r, json);
        assert_eq!(health(&d.state), want, "{ago} s ago, spec {spec}");
    }
    let buf = draw_buf(&mut d, 300, 60);
    let rows = rows_of(&buf);
    let (x, y) = find_from(&rows, 3, "Tune H server \u{b7} stale \u{b7} age 6.0 s");
    assert_eq!(buf[(x + 17, y)].fg, theme::WARN, "stale is amber");
}

#[test]
fn eighty_columns_keep_the_health_and_age_and_every_control() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let r = Registry::spawn();
    let mut d = served_page(&r);
    let json = with_source(&result_json(2, false, &[]), ms_ago(&d, 40.0), "{}");
    serve(&mut d, &r, json);
    assert!(server_shown(&d.state));
    let rows = draw(&mut d, 80, 24);
    let title = row_with(&rows, "H server");
    assert!(
        title.contains("H server \u{b7} stale \u{b7} 40s old"),
        "{title}"
    );
    for want in [
        OpsAction::FallQ,
        OpsAction::CopyFall,
        OpsAction::FallSource(FallSource::Local),
    ] {
        assert!(
            d.ui.hits
                .iter()
                .any(|(_, a)| matches!(a, Action::Ops(x) if *x == want)),
            "{want:?} at 80x24:\n{}",
            rows.join("\n")
        );
    }
}

fn type_range(d: &mut DringDashboard, r: &pv_registry::Handle, text: &str) {
    for c in text.chars() {
        d.handle_event(&key(KeyCode::Char(c)), r);
    }
    d.handle_event(&key(KeyCode::Enter), r);
}

#[test]
fn the_q_box_ranges_each_source_on_its_own_scale() {
    let r = Registry::spawn();
    let mut d = served_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    d.handle_event(&key(KeyCode::Char('Q')), &r);
    assert!(d.state.ops.axis.is_some(), "Q opens the box");
    type_range(&mut d, &r, "0.60 0.70");
    assert!(d.state.ops.axis.is_none());
    let f = &d.state.ops.fall;
    assert_eq!(f.q_server_range(1), [0.60, 0.70], "the real tune, past 0.5");
    assert_eq!(f.q_hold(), [0.0, 0.5], "Local's range is untouched");
    let rows = draw(&mut d, 220, 60);
    click_at(&mut d, &r, find_from(&rows, 3, " Local "));
    d.handle_event(&key(KeyCode::Char('Q')), &r);
    type_range(&mut d, &r, "0.60 0.70");
    let err = d.state.ops.axis.as_ref().and_then(|a| a.error.clone());
    assert_eq!(err.as_deref(), Some("range is 0 to 0.5"));
    d.handle_event(&key(KeyCode::Esc), &r);
    type_range(&mut d, &r, "");
    assert_eq!(d.state.ops.fall.q_server_range(0), [0.60, 0.70]);
}

/// The sum of the colour channels over panel `k`'s picture (text tier).
fn brightness(buf: &ratatui::buffer::Buffer, r: ratatui::layout::Rect) -> u64 {
    let mut sum = 0;
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            for c in [buf[(x, y)].fg, buf[(x, y)].bg] {
                if let ratatui::style::Color::Rgb(a, b, c) = c {
                    sum += u64::from(a) + u64::from(b) + u64::from(c);
                }
            }
        }
    }
    sum
}

#[test]
fn server_stays_once_shown_dim_with_the_reason() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let r = Registry::spawn();
    let mut d = served_page(&r);
    let buf = draw_buf(&mut d, 220, 60);
    assert!(server_shown(&d.state));
    assert_eq!(said(&d, TO_SERVER), 1, "the switch is said");
    let pic = d.state.ops.fall.drawn[0];
    let bright = brightness(&buf, pic);
    let q = d.state.ops.fall.q_server_range(0);
    serve(&mut d, &r, "{not json".into());
    assert!(server_shown(&d.state), "not swapped for Local");
    assert_eq!(d.state.ops.fall.q_server_range(0), q, "the Q axis holds");
    let buf = draw_buf(&mut d, 220, 60);
    let rows = rows_of(&buf);
    assert!(row_with(&rows, "Tune H server").contains("RESULT invalid"));
    assert_eq!(
        d.state.ops.fall.drawn[0], pic,
        "the last good picture stays"
    );
    assert!(brightness(&buf, pic) < bright, "dim");
    let now = d.state.now;
    let lost = PvStatus::Disconnected;
    d.state.feed.ingest(&pv("RESULT"), lost, None, now);
    d.state.tick_at(&r, now);
    assert!(server_shown(&d.state), "lost: still Server");
    let rows = draw(&mut d, 220, 60);
    assert!(row_with(&rows, "Tune H server").contains("RESULT disconnected"));
    assert_eq!(said(&d, TO_SERVER), 1, "no switch since");
}

#[test]
fn a_pause_never_changes_the_source() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    assert!(!server_shown(&d.state), "Local before any RESULT");
    d.handle_event(&key(KeyCode::Char('p')), &r);
    serve(&mut d, &r, result_json(1, false, &[]));
    draw(&mut d, 220, 60);
    assert!(!server_shown(&d.state), "paused: still Local");
    assert_eq!(said(&d, TO_SERVER), 0);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let now = d.state.now;
    d.state.tick_at(&r, now);
    draw(&mut d, 220, 60);
    assert!(server_shown(&d.state), "Live: Server");
    assert_eq!(said(&d, TO_SERVER), 1, "and said");
}
