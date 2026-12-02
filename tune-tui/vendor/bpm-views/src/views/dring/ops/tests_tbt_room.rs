//! The TBT view on a console's 80 columns (the app gives the page 22 rows of
//! a 24-row xterm): 8 picks and every pane on keep every control reachable,
//! and a plot that was not drawn this frame takes no click and no `e`.

use super::super::controls::PlotId;
use super::super::tbt_layout::FFT_NO_ROOM;
use super::super::{Action, DringDashboard};
use super::panes::{Pane, PANES};
use super::test_util::{click_at, draw, feed_turns, key, live_page, mouse};
use super::{AxisTarget, OpsAction};
use crate::test_env::gfx;
use bpm_registry::dring::{bpm_at, BPM_COUNT};
use crossterm::event::{KeyCode, MouseEventKind};
use pv_registry::{Handle, Registry};
use ratatui::layout::Rect;

/// TBT with 8 BPMs picked and fed, every pane on.
fn crowded(r: &Handle) -> DringDashboard {
    let mut d = live_page(r);
    d.state.open_tbt(0, r);
    for i in 0..8.min(BPM_COUNT) {
        if i > 0 {
            d.state.toggle_tbt(i, r);
        }
        let p: Vec<f64> = (0..2000)
            .map(|k| (k as f64 * 1.9 + i as f64).sin())
            .collect();
        feed_turns(&mut d, r, bpm_at(i), p, vec![1500.0; 2000]);
    }
    assert_eq!(d.state.tbt.traces().len(), 8);
    d.state.fft.on = true;
    d.state.ops.fall.on = true;
    d
}

fn target(d: &DringDashboard, want: &OpsAction) -> Option<Rect> {
    d.ui.hits
        .iter()
        .find(|(_, a)| matches!(a, Action::Ops(x) if x == want))
        .map(|h| h.0)
}

#[test]
fn eighty_columns_with_8_picks_and_every_pane_keep_every_control() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = crowded(&r);
    // 22 rows is what the app gives the page; 17 leaves the waterfall none.
    for h in [22u16, 19, 17, 16] {
        let rows = draw(&mut d, 80, h);
        let at = format!("80x{h}:\n{}", rows.join("\n"));
        let mut wanted: Vec<OpsAction> = PANES.iter().map(|p| OpsAction::Pane(*p)).collect();
        wanted.extend([
            OpsAction::Window(-1),
            OpsAction::Window(1),
            OpsAction::FallQ,
            OpsAction::CopyFall,
        ]);
        let mut rects = Vec::new();
        for w in &wanted {
            let rect = target(&d, w).unwrap_or_else(|| panic!("{w:?} reachable, {at}"));
            assert!(rect.width >= 3, "{w:?} {rect:?}, {at}");
            assert!(
                rect.x + rect.width <= 80 && rect.y < h,
                "{w:?} on screen, {at}"
            );
            rects.push((w.clone(), rect));
        }
        for (k, (a, ra)) in rects.iter().enumerate() {
            for (b, rb) in &rects[k + 1..] {
                assert!(!ra.intersects(*rb), "{a:?} overlaps {b:?}, {at}");
            }
        }
        assert!(
            rows.iter().any(|l| l.contains(FFT_NO_ROOM)),
            "the FFT says it has no room, {at}"
        );
    }
    // Each pane toggle works from there.
    draw(&mut d, 80, 22);
    for p in [Pane::Position, Pane::Intensity] {
        let rect = target(&d, &OpsAction::Pane(p)).unwrap();
        click_at(&mut d, &r, (rect.x, rect.y));
        assert!(!super::panes::is_on(&d.state, p), "{p:?} off");
        draw(&mut d, 80, 22);
    }
}

#[test]
fn an_fft_too_short_to_draw_is_not_a_target() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = crowded(&r);
    // Drawn large first: the FFT has an area, and the mouse rests on its
    // title row (a title click opens its axis box).
    draw(&mut d, 160, 60);
    let fft_row = (4..60u16)
        .find(|y| d.state.fft_plot.contains(100, *y))
        .expect("the FFT drawn at 160x60");
    d.handle_event(&mouse(MouseEventKind::Moved, 100, fft_row), &r);
    for h in 14..=40u16 {
        let rows = draw(&mut d, 80, h);
        let drawn = rows.iter().any(|l| l.contains("FFT position"));
        let note = rows.iter().any(|l| l.contains(FFT_NO_ROOM));
        if drawn {
            continue;
        }
        assert!(
            note,
            "80x{h}: an FFT not drawn says so:\n{}",
            rows.join("\n")
        );
        d.handle_event(&key(KeyCode::Char('e')), &r);
        let t = d.state.ops.axis.as_ref().map(|a| a.target);
        assert!(
            !matches!(t, Some(AxisTarget::Plot(PlotId::Fft, _))),
            "80x{h}: e opened the FFT, which is not on screen"
        );
        d.state.ops.axis = None;
        // A click where the FFT was opens nothing of it either.
        click_at(&mut d, &r, (100, fft_row));
        let t = d.state.ops.axis.as_ref().map(|a| a.target);
        assert!(
            !matches!(t, Some(AxisTarget::Plot(PlotId::Fft, _))),
            "80x{h}"
        );
        d.state.ops.axis = None;
    }
    assert!(FFT_NO_ROOM.contains("turn Position or Intensity off for room"));
}
