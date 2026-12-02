//! The tune waterfall's Local source and the FFT tune line, driven the way a
//! person drives them, over a registry with no IOC.

use super::super::state::View;
use super::super::DringDashboard;
use super::test_util::{click_at, draw, draw_buf, feed_turns, find_from, key, live_page, rows_of};
use super::AxisTarget;
use crate::test_env::gfx;
use crate::theme;
use crate::widgets::tune_fall::Q_LINE;
use bpm_registry::dring::index_of;
use crossterm::event::KeyCode;
use pv_registry::{Handle, Registry};
use ratatui::style::Color;
use std::f64::consts::TAU;

/// A deterministic noise in -1..1.
pub fn noise(n: usize, seed: u64) -> Vec<f64> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        })
        .collect()
}

/// `n` turns of a betatron line at `q` (amplitude `amp` mm) on a 1 mm orbit,
/// with a little noise.
pub fn sine(n: usize, q: f64, amp: f64) -> Vec<f64> {
    noise(n, 7)
        .into_iter()
        .enumerate()
        .map(|(t, e)| 1.0 + amp * (TAU * q * t as f64).cos() + 0.01 * e)
        .collect()
}

/// The page with the cursor on HP101 and `w` pressed: TBT, waterfall on.
pub fn fall_page(r: &Handle) -> DringDashboard {
    let mut d = live_page(r);
    d.state.set_cursor(index_of("HP101").unwrap());
    d.handle_event(&key(KeyCode::Char('w')), r);
    d
}

/// HP101's arrays as one new acquisition: the intensity differs each time,
/// so both arrays move and the pair is taken at once.
pub fn feed_hp101(d: &mut DringDashboard, r: &Handle, p: Vec<f64>) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let n = p.len();
    feed_turns(d, r, "HP101", p, vec![1500.0 + f64::from(k % 100); n]);
}

fn h_rows(d: &DringDashboard) -> usize {
    d.state.ops.fall.panels[0].rows.as_ref().map_or(0, Vec::len)
}

/// The row holding `needle`, whole.
fn row_with<'a>(rows: &'a [String], needle: &str) -> &'a str {
    rows.iter()
        .find(|r| r.contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} drawn:\n{}", rows.join("\n")))
}

#[test]
fn w_opens_the_waterfall_with_the_cursor_bpm() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    assert_eq!(d.state.view, View::Tbt);
    assert!(d.state.ops.fall.on);
    let rows = draw(&mut d, 220, 60);
    assert_eq!(d.state.ops.fall.panels[0].bpm, index_of("HP101"));
    assert!(
        rows.join("\n").contains("pick a V BPM"),
        "{}",
        rows.join("\n")
    );
    d.handle_event(&key(KeyCode::Char('w')), &r);
    assert!(!d.state.ops.fall.on, "w in TBT turns it off");
}

#[test]
fn window_count_and_title() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    let rows = draw(&mut d, 220, 60);
    assert_eq!(h_rows(&d), 57);
    let title = row_with(&rows, "Tune H HP101");
    for want in [
        "window",
        "1024",
        "Q 0.334",
        "(or 0.66",
        "band 0.05\u{2013}0.50",
    ] {
        assert!(title.contains(want), "{want:?} in {title}");
    }
}

#[test]
fn brackets_step_the_window() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    d.handle_event(&key(KeyCode::Char(']')), &r);
    draw(&mut d, 220, 60);
    assert_eq!(d.state.ops.fall.window, 2048);
    assert_eq!(h_rows(&d), 28);
    for _ in 0..3 {
        d.handle_event(&key(KeyCode::Char('[')), &r);
    }
    assert_eq!(d.state.ops.fall.window, 256);
    let rows = draw(&mut d, 220, 60);
    let at = find_from(&rows, 3, "\u{25c0}");
    click_at(&mut d, &r, at);
    assert_eq!(d.state.ops.fall.window, 256, "◀ at the shortest stays");
    let at = find_from(&rows, 3, "\u{25b6}");
    click_at(&mut d, &r, at);
    assert_eq!(d.state.ops.fall.window, 512, "▶ steps up");
}

#[test]
fn band_limits_hold_on_screen() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    let p: Vec<f64> = sine(30_000, 0.30, 0.5)
        .into_iter()
        .enumerate()
        .map(|(t, x)| x + 5.0 * (TAU * 0.02 * t as f64).cos())
        .collect();
    feed_hp101(&mut d, &r, p);
    draw(&mut d, 220, 60);
    let rows = d.state.ops.fall.panels[0].rows.clone().unwrap();
    assert_eq!(rows.len(), 57);
    for row in rows {
        let q = row.q.expect("a clear line in every window");
        assert!((q - 0.30).abs() < 0.002, "row {}: {q}", row.center_turn);
    }
}

#[test]
fn the_line_is_marked_and_quiet_windows_are_not() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    let mut p = sine(15_000, 0.30, 0.5);
    p.extend(noise(15_000, 3).into_iter().map(|e| 1.0 + 0.01 * e));
    feed_hp101(&mut d, &r, p);
    tui_gfx::begin_frame();
    let buf = draw_buf(&mut d, 220, 60);
    let images = tui_gfx::frame_images();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let rows = d.state.ops.fall.panels[0].rows.clone().unwrap();
    assert!(rows[0].q.is_some_and(|q| (q - 0.30).abs() < 0.002));
    assert!(rows.last().unwrap().q.is_none(), "noise only: no line");
    let at = d.state.ops.fall.drawn[0];
    let (_, pm) = images
        .iter()
        .find(|(rect, _)| *rect == at)
        .expect("the H panel is a picture");
    let (pw, ph) = (pm.width(), pm.height());
    let px = |x: u32, y: u32| {
        let i = ((y * pw + x) * 4) as usize;
        let d = pm.data();
        [d[i], d[i + 1], d[i + 2]]
    };
    let col = (0.30 / 0.5 * f64::from(pw - 1)).round() as u32;
    assert_eq!(px(col, 0), Q_LINE, "the first window's line");
    assert!(
        (0..pw).all(|x| px(x, ph - 1) != Q_LINE),
        "the last window (noise) carries no mark"
    );
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            assert!(
                c.fg != theme::ALERT && c.bg != theme::ALERT,
                "red at ({x},{y}):\n{}",
                rows_of(&buf).join("\n")
            );
        }
    }
}

#[test]
fn fall_no_beam_says_so_quietly() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, vec![999.99; 30_000]);
    let buf = draw_buf(&mut d, 220, 60);
    let rows = rows_of(&buf);
    let (x, y) = find_from(&rows, 3, "not enough beam turns");
    assert_eq!(buf[(x - 1, y)].fg, theme::DIM);
}

#[test]
fn fall_window_longer_than_array() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(3000, 0.3, 0.5));
    for _ in 0..2 {
        d.handle_event(&key(KeyCode::Char(']')), &r);
    }
    let rows = draw(&mut d, 220, 60);
    assert_eq!(d.state.ops.fall.window, 4096);
    find_from(&rows, 3, "array shorter than the window (3000 < 4096)");
}

#[test]
fn xterm_fallback_is_half_blocks() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    tui_gfx::begin_frame();
    let buf = draw_buf(&mut d, 220, 60);
    assert!(tui_gfx::frame_images().is_empty(), "no picture placed");
    let at = d.state.ops.fall.drawn[0];
    assert!(at.width > 0 && at.height > 0);
    let c = &buf[(at.x + at.width / 2, at.y + at.height / 2)];
    assert_eq!(c.symbol(), "\u{2580}");
    assert!(matches!(c.fg, Color::Rgb(..)) && matches!(c.bg, Color::Rgb(..)));
    for cell in buf.content() {
        assert!(!cell.symbol().contains('\x1b'));
    }
}

#[test]
fn q_range_dialog_zooms_the_tune_axis() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    let rows = draw(&mut d, 220, 60);
    let at = find_from(&rows, 3, "Q 0.00\u{2013}0.50 auto");
    click_at(&mut d, &r, at);
    assert!(matches!(
        d.state.ops.axis.as_ref().map(|a| a.target),
        Some(AxisTarget::FallQ)
    ));
    for c in "0.30 0.40".chars() {
        d.handle_event(&key(KeyCode::Char(c)), &r);
    }
    d.handle_event(&key(KeyCode::Enter), &r);
    assert!(d.state.ops.axis.is_none());
    let rows = draw(&mut d, 220, 60);
    find_from(&rows, 3, "Q 0.30\u{2013}0.40 set");
    assert_eq!(d.state.ops.fall.q_hold(), [0.30, 0.40]);
    let at = find_from(&rows, 3, "Q 0.30\u{2013}0.40 set");
    click_at(&mut d, &r, at);
    for c in "0.3 0.7".chars() {
        d.handle_event(&key(KeyCode::Char(c)), &r);
    }
    d.handle_event(&key(KeyCode::Enter), &r);
    let err = d.state.ops.axis.as_ref().and_then(|a| a.error.clone());
    assert_eq!(err.as_deref(), Some("range is 0 to 0.5"));
    d.handle_event(&key(KeyCode::Esc), &r);
    assert_eq!(
        d.state.ops.fall.q_hold(),
        [0.30, 0.40],
        "refused: unchanged"
    );
}

#[test]
fn fft_legend_names_no_clear_line_on_noise() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.state.open_tbt(0, &r);
    let p: Vec<f64> = noise(4096, 5).into_iter().map(|e| 1.0 + 0.01 * e).collect();
    feed_turns(
        &mut d,
        &r,
        bpm_registry::dring::bpm_at(0),
        p,
        vec![1500.0; 4096],
    );
    d.handle_event(&key(KeyCode::Char('f')), &r);
    draw(&mut d, 200, 60);
    let all = draw(&mut d, 200, 60).join("\n");
    assert!(
        all.contains("no clear tune line \u{b7} strongest Q"),
        "{all}"
    );
}
