//! The status-row chips, help, keys, the axis box and pixel plots, driven
//! the way a person drives them, over a registry with no IOC.

use super::super::state::{Panel, View};
use super::super::{Action, DringDashboard};
use super::test_util::{
    click_at, click_chip, draw, draw_buf, find_in, key, live_page, rows_of, status, ExportDir,
};
use super::{AxisTarget, OpsAction};
use crate::test_env::gfx;
use crate::theme;
use crate::views::dring::controls::PlotId;
use crate::widgets::axis::{AxisDialog, AxisSide};
use crossterm::event::KeyCode;
use pv_registry::Registry;
use ratatui::layout::Rect;

#[test]
fn chips_are_on_row_1_and_clickable() {
    let _g = gfx();
    let dir = ExportDir::new("chips");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let rows = draw(&mut d, 140, 40);
    assert!(rows[0].contains(" Copy   Export   ? help "), "{}", rows[0]);
    assert!(
        status(&rows).contains("builder"),
        "the status text: {}",
        rows[2]
    );
    assert!(
        !d.ui.hits.iter().any(|(r, _)| r.y == 2),
        "no chip on the status row: {}",
        rows[2]
    );
    let _ = crate::term_out::take_writes();
    click_chip(&mut d, &r, &rows, " Copy ");
    assert_eq!(
        crate::term_out::take_writes().len(),
        1,
        "Copy sends the clipboard"
    );
    let rows = draw(&mut d, 140, 40);
    assert!(status(&rows).starts_with("copied 120 rows"), "{}", rows[2]);
    click_chip(&mut d, &r, &rows, " Export ");
    assert_eq!(dir.files().len(), 1, "the CSV");
    let rows = draw(&mut d, 140, 40);
    assert!(!d.take_help_request());
    click_chip(&mut d, &r, &rows, " ? help ");
    assert!(d.take_help_request(), "the host opens its help");
    assert!(!d.take_help_request(), "asked once");
}

#[test]
fn chip_targets_never_overlap_at_80_columns() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    for (w, h) in [(80, 24), (100, 30)] {
        for view in [View::Overview, View::Tbt, View::Donut] {
            for panel in [None, Some(Panel::Settings), Some(Panel::Log)] {
                for fft in [false, true] {
                    d.state.show_view(view, &r);
                    d.state.panel = panel;
                    d.state.fft.on = fft;
                    let buf = draw_buf(&mut d, w, h);
                    let at = format!("{w}x{h} {view:?} {panel:?} fft {fft}");
                    for c in buf.content.iter() {
                        assert!(!c.symbol().contains('\x1b'), "ESC in a cell, {at}");
                    }
                    let head: Vec<&(Rect, Action)> =
                        d.ui.hits.iter().filter(|(r, _)| r.y <= 2).collect();
                    for (k, a) in head.iter().enumerate() {
                        for b in &head[k + 1..] {
                            assert!(
                                !a.0.intersects(b.0),
                                "{at}: {:?} at {:?} overlaps {:?} at {:?}",
                                a.1,
                                a.0,
                                b.1,
                                b.0
                            );
                        }
                    }
                    let rows = rows_of(&buf);
                    let top = head.iter().filter(|(r, _)| r.y == 0).count();
                    assert_eq!(top, 15, "{at}: every row-1 chip is drawn: {}", rows[0]);
                    assert!(rows[0].contains("TUNE"), "{at}: {}", rows[0]);
                    let on_status = head.iter().filter(|(r, _)| r.y == 2).count();
                    assert_eq!(on_status, 0, "{at}: none on the status row: {}", rows[2]);
                }
            }
        }
    }
}

#[test]
fn a_dim_chip_says_why_when_clicked() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.state.filter.query = "nothing like this".into();
    let rows = draw(&mut d, 140, 40);
    let _ = crate::term_out::take_writes();
    click_chip(&mut d, &r, &rows, " Copy ");
    assert!(crate::term_out::take_writes().is_empty(), "nothing copied");
    let rows = draw(&mut d, 140, 40);
    assert!(
        status(&rows).contains("nothing to copy: no BPM matches the filter"),
        "{}",
        rows[2]
    );
}

#[test]
fn panels_cover_pixel_plots() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.state.panel = Some(Panel::Settings);
    tui_gfx::begin_frame();
    let buf = draw_buf(&mut d, 140, 40);
    let images = tui_gfx::frame_images();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    assert!(
        !images.is_empty(),
        "the orbit plots are pictures in kitty mode"
    );
    let p = d.ui.panel;
    assert!(p.width > 0, "the panel is drawn");
    // Every cell is the page background, except the panel's own buttons,
    // which carry their chip colour: no cell is left without one.
    let mut page_bg = 0;
    for y in p.y..p.y + p.height {
        for x in p.x..p.x + p.width {
            let bg = buf[(x, y)].bg;
            assert!(
                bg == theme::BG || bg == theme::GRID || bg == theme::ACCENT,
                "panel cell ({x},{y}) is {bg:?}"
            );
            page_bg += usize::from(bg == theme::BG);
        }
    }
    assert!(
        page_bg as u32 > p.area() * 9 / 10,
        "{page_bg} of {}",
        p.area()
    );
}

#[test]
fn ops_actions_never_write() {
    let _g = gfx();
    let _dir = ExportDir::new("nowrite");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    for view in [View::Overview, View::Tbt] {
        d.state.show_view(view, &r);
        for a in [
            OpsAction::Copy,
            OpsAction::Export,
            OpsAction::Help,
            OpsAction::CopyGrid,
            OpsAction::Why("why"),
            OpsAction::Pane(super::panes::Pane::Position),
            OpsAction::Pane(super::panes::Pane::Intensity),
            OpsAction::Pane(super::panes::Pane::Fft),
            OpsAction::Pane(super::panes::Pane::Waterfall),
        ] {
            d.apply(Action::Ops(a), &r);
            draw(&mut d, 120, 40);
        }
        for c in ['y', 'E'] {
            d.handle_event(&key(KeyCode::Char(c)), &r);
            draw(&mut d, 120, 40);
        }
    }
    let _ = crate::term_out::take_writes();
    assert!(d.state.writes.latest().is_none());
    assert!(d.state.controls.dialog.is_none());
    assert!(d.state.controls.staged.is_none());
}

#[test]
fn existing_keys_unchanged() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let k = |d: &mut DringDashboard, c: char| d.handle_event(&key(KeyCode::Char(c)), &r);
    k(&mut d, 'R');
    assert!(d.state.orbit.reference().is_some(), "R captures");
    k(&mut d, 'd');
    assert!(d.state.orbit.delta_mode, "d: \u{394}");
    let ghosts = d.state.ghosts_on;
    k(&mut d, 'g');
    assert_eq!(d.state.ghosts_on, !ghosts, "g: ghosts");
    let depth = d.state.ghost_depth;
    k(&mut d, 'G');
    assert_ne!(d.state.ghost_depth, depth, "G: depth");
    for (c, p) in [
        ('s', Panel::Settings),
        ('T', Panel::Test),
        ('l', Panel::Log),
    ] {
        k(&mut d, c);
        assert_eq!(d.state.panel, Some(p), "{c}");
    }
    k(&mut d, 't');
    assert_eq!(d.state.view, View::Tbt, "t: TBT");
    k(&mut d, 'f');
    assert!(d.state.fft.on, "f: FFT");
    let src = d.state.fft.source;
    k(&mut d, 'i');
    assert_ne!(d.state.fft.source, src, "i: source");
    let gaps = d.state.fft.gaps;
    k(&mut d, 'm');
    assert_ne!(d.state.fft.gaps, gaps, "m: gaps");
    assert!(!d.state.tbt.traces().is_empty());
    k(&mut d, 'c');
    assert!(d.state.tbt.traces().is_empty(), "c: clear");
    k(&mut d, '/');
    assert!(d.wants_text(), "/: search");
}

#[test]
fn an_open_axis_box_takes_keys_and_clicks() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let t = AxisTarget::Plot(PlotId::H, AxisSide::Left);
    d.state.ops.axis = Some(AxisDialog::new(t, "H position", [-1.0, 1.0]));
    assert!(d.wants_text(), "typed keys are the box's");
    let rows = draw(&mut d, 140, 40);
    assert!(rows.join("\n").contains("H position"));
    d.handle_event(&key(KeyCode::Char('s')), &r);
    assert_eq!(d.state.panel, None, "s went to the box");
    click_at(&mut d, &r, find_in(&rows, 0, " Copy ").unwrap());
    assert!(
        d.state.ops.message.is_none(),
        "nothing behind the box clicks"
    );
    d.handle_event(&key(KeyCode::Esc), &r);
    assert!(d.state.ops.axis.is_none());
    assert!(!d.wants_text());
}

#[test]
fn row_1_labels_shorten_as_on_the_booster_page() {
    let _px = crate::test_env::pixels();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    // Booster's rule: each label padded by a cell either side, one-cell gaps.
    let labels = [
        "Overview",
        "TBT\u{b7}0",
        "TUNE",
        "3D",
        "Pause",
        "Settings",
        "Test mode",
        "Log",
        "Capture ref",
        "Load ref",
        "Save ref",
        "\u{394}",
        "Copy",
        "Export",
        "? help",
    ];
    // Live fits the full labels exactly; nothing reserved for a pause.
    let w: u16 = labels
        .iter()
        .map(|l| l.chars().count() as u16 + 3)
        .sum::<u16>()
        - 1;
    let rows = draw(&mut d, w, 24);
    let full = " Overview   TBT\u{b7}0   TUNE   3D   Pause   Settings   Test mode ";
    assert!(rows[0].starts_with(full), "{}", rows[0]);
    assert!(rows[0].contains(" Copy   Export   ? help "), "{}", rows[0]);
    assert!(
        rows[0].contains(" Capture ref   Load ref   Save ref "),
        "{}",
        rows[0]
    );
    // One at a time: Test mode first, then the reference chips (Save, Load,
    // Capture).
    let rows = draw(&mut d, w - 1, 24);
    assert!(
        rows[0].contains(" Test   Log   Capture ref   Load ref   Save ref "),
        "{}",
        rows[0]
    );
    let rows = draw(&mut d, w - 6, 24);
    assert!(
        rows[0].contains(" Capture ref   Load ref   Save   "),
        "{}",
        rows[0]
    );
    let rows = draw(&mut d, w - 17, 24);
    assert!(
        rows[0].contains(" Test   Log   Capture   Load   Save   "),
        "{}",
        rows[0]
    );
    assert!(rows[0].contains(" Copy   Export   ? help "), "{}", rows[0]);
    // Then right to left: `? help` first, Overview last.
    let rows = draw(&mut d, w - 18, 24);
    assert!(rows[0].contains(" Copy   Export   ? "), "{}", rows[0]);
    assert!(
        rows[0].starts_with(" Overview   TBT\u{b7}0   TUNE   3D   Pause   Settings   Test "),
        "{}",
        rows[0]
    );
    let all_short = w - 17 - 5 - 5 - 4;
    let rows = draw(&mut d, all_short, 24);
    let short = " Over   TBT\u{b7}0   TUNE   3D   Pause   Set   Test   Log   Capture ";
    assert!(rows[0].starts_with(short), "{}", rows[0]);
    assert!(rows[0].contains(" Copy   Export   ? "), "{}", rows[0]);
    let rows = draw(&mut d, 80, 24);
    let tight =
        "Over TBT\u{b7}0 TUNE  3D  Pause Set Test Log Capture Load Save  \u{394}  Copy Export  ? ";
    assert!(rows[0].starts_with(tight), "{}", rows[0]);
}
