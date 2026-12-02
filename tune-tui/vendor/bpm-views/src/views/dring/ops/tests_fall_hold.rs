//! The waterfall's holds and its export: the colour scale between
//! acquisitions, Pause, Export's CSVs, and every TBT mode at 80x24 in text.

use super::super::state::Panel;
use super::super::tbt_layout::FFT_NO_ROOM;
use super::super::Action;
use super::test_util::{click_chip, draw, draw_buf, key, rows_of, ExportDir};
use super::tests_fall::{fall_page, feed_hp101, sine};
use super::OpsAction;
use crate::test_env::gfx;
use crate::widgets::axis::Outcome;
use crossterm::event::KeyCode;
use pv_registry::Registry;

#[test]
fn colour_scale_holds_between_acquisitions() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    draw(&mut d, 220, 60);
    let held = d.state.ops.fall.color_max()[0];
    assert!(held > 0.0);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.25));
    draw(&mut d, 220, 60);
    assert_eq!(d.state.ops.fall.color_max()[0], held, "it only grows");
    d.apply(Action::Ops(OpsAction::FallQ), &r);
    d.apply(Action::Ops(OpsAction::AxisOutcome(Outcome::Fit)), &r);
    draw(&mut d, 220, 60);
    let refit = d.state.ops.fall.color_max()[0];
    assert!(
        refit > 0.0 && refit < held,
        "Fit starts again: {refit} vs {held}"
    );
}

#[test]
fn export_writes_the_fall_and_fft_csvs() {
    let _g = gfx();
    let dir = ExportDir::new("fall");
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    d.handle_event(&key(KeyCode::Char('f')), &r);
    draw(&mut d, 220, 60);
    let rows = draw(&mut d, 220, 60);
    click_chip(&mut d, &r, &rows, " Export ");
    draw(&mut d, 220, 60);
    let names: Vec<String> = dir
        .files()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    for end in ["Z.csv", "-fft.csv", "-fall.csv", "-fall-HP101.csv", "Z.png"] {
        assert!(names.iter().any(|n| n.ends_with(end)), "{end} in {names:?}");
    }
    assert!(
        !names.iter().any(|n| n.contains("fall-server")),
        "{names:?}"
    );
    let fall = dir
        .files()
        .into_iter()
        .find(|p| p.to_string_lossy().ends_with("-fall.csv"))
        .unwrap();
    let text = std::fs::read_to_string(fall).unwrap();
    assert_eq!(text.lines().count(), 58, "a header and 57 windows");
    assert_eq!(
        text.lines().next().unwrap(),
        "center turn,H Q local HP101 (or 1-q),V Q local none (or 1-q)"
    );
    let per_bpm = dir
        .files()
        .into_iter()
        .find(|p| p.to_string_lossy().ends_with("-fall-HP101.csv"))
        .unwrap();
    let text = std::fs::read_to_string(per_bpm).unwrap();
    assert_eq!(text.lines().count(), 58, "a header and 57 windows");
    for l in text.lines() {
        assert_eq!(
            l.split(',').count(),
            1 + 1024 / 2 + 1,
            "turn + bins 0..=N/2"
        );
    }
}

#[test]
fn every_tbt_mode_fits_80x24_in_text() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    for fft in [false, true] {
        for fall in [false, true] {
            for panel in [None, Some(Panel::Settings)] {
                for axis in [false, true] {
                    d.state.fft.on = fft;
                    d.state.ops.fall.on = fall;
                    d.state.panel = panel;
                    d.state.ops.axis = None;
                    if axis {
                        d.apply(Action::Ops(OpsAction::FallQ), &r);
                    }
                    for (w, h) in [(80, 24), (40, 10)] {
                        tui_gfx::begin_frame();
                        let buf = draw_buf(&mut d, w, h);
                        assert!(tui_gfx::frame_images().is_empty());
                        for cell in buf.content() {
                            assert!(!cell.symbol().contains('\x1b'));
                        }
                        let fall_hits: Vec<_> =
                            d.ui.hits
                                .iter()
                                .filter(|(_, a)| {
                                    matches!(
                                        a,
                                        Action::Ops(
                                            OpsAction::Window(_)
                                                | OpsAction::FallQ
                                                | OpsAction::CopyFall
                                                | OpsAction::FallSource(_)
                                        )
                                    )
                                })
                                .map(|h| h.0)
                                .collect();
                        if fall && panel.is_none() && (w, h) == (80, 24) && !axis {
                            for want in [OpsAction::FallQ, OpsAction::CopyFall] {
                                assert!(
                                    d.ui.hits
                                        .iter()
                                        .any(|(_, a)| matches!(a, Action::Ops(x) if *x == want)),
                                    "{want:?} at 80x24 fft {fft}"
                                );
                            }
                            let rows = rows_of(&buf);
                            assert_eq!(
                                rows.iter().any(|r| r.contains(FFT_NO_ROOM)),
                                fft,
                                "the FFT says it has no room:\n{}",
                                rows.join("\n")
                            );
                        }
                        for (i, a) in fall_hits.iter().enumerate() {
                            for b in &fall_hits[i + 1..] {
                                assert!(a.intersection(*b).area() == 0, "{a:?} overlaps {b:?}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn paused_waterfall_holds() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    draw(&mut d, 220, 60);
    let before = d.state.ops.fall.panels[0].rows.clone();
    d.handle_event(&key(KeyCode::Char('p')), &r);
    for k in 0..3 {
        feed_hp101(&mut d, &r, sine(30_000, 0.25 - 0.01 * k as f64, 0.5));
        draw(&mut d, 220, 60);
    }
    assert_eq!(d.state.ops.fall.panels[0].rows, before, "paused: unchanged");
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let now = d.state.now;
    d.state.tick_at(&r, now);
    draw(&mut d, 220, 60);
    let q = d.state.ops.fall.panels[0].rows.as_ref().unwrap()[0]
        .q
        .unwrap();
    assert!((q - 0.23).abs() < 0.002, "Live shows the newest: {q}");
}
