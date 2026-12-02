//! The Load ref box itself: modal, on the page background over pixel plots,
//! and whole in xterm at 80x24.

use super::super::picker;
use super::super::test_util::{
    click_at, click_chip, draw_buf, find_from, live_page, rows_of, ExportDir,
};
use super::{capture_and_save, press, H, W};
use crate::test_env::gfx;
use crate::theme;
use crossterm::event::KeyCode;
use pv_registry::Registry;
use ratatui::layout::Rect;

#[test]
fn the_picker_is_modal_and_covers_pixel_plots() {
    let _g = gfx();
    let _dir = ExportDir::new("pickermodal");
    tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
    let r = Registry::spawn();
    let mut d = live_page(&r);
    capture_and_save(&mut d, &r);
    d.state.ops.message = None;
    press(&mut d, &r, KeyCode::Char('L'));
    tui_gfx::begin_frame();
    let buf = draw_buf(&mut d, W, H);
    let images = tui_gfx::frame_images();
    let rows = rows_of(&buf);
    let p = d.state.ops.picker.as_ref().unwrap();
    let rect = picker::rect(p, Rect::new(0, 0, W, H));
    let _ = crate::term_out::take_writes();
    click_chip(&mut d, &r, &rows, " Copy ");
    click_chip(&mut d, &r, &rows, " Pause ");
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    assert!(
        !images.is_empty(),
        "the orbit plots are pictures in kitty mode"
    );
    assert!(rect.width > 0 && rect.height > 0);
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            assert_eq!(buf[(x, y)].bg, theme::BG, "picker cell ({x},{y})");
        }
    }
    assert!(
        crate::term_out::take_writes().is_empty(),
        "Copy behind the picker"
    );
    assert!(d.state.ops.message.is_none(), "nothing behind it clicks");
    assert!(!d.state.ops.live.is_paused(), "Pause behind it either");
    assert!(d.state.ops.picker.is_some());
    assert!(
        d.wants_text(),
        "? and typed keys are the picker's, not the host's"
    );
    press(&mut d, &r, KeyCode::Char('s'));
    assert_eq!(d.state.panel, None, "keys are the picker's");
    press(&mut d, &r, KeyCode::Esc);
    assert!(d.state.ops.picker.is_none(), "Esc closes it");
}

#[test]
fn the_picker_fits_80x24_in_text() {
    let _g = gfx();
    let _dir = ExportDir::new("picker80");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    capture_and_save(&mut d, &r);
    press(&mut d, &r, KeyCode::Char('L'));
    let buf = draw_buf(&mut d, 80, 24);
    for c in buf.content.iter() {
        assert!(!c.symbol().contains('\x1b'), "ESC in a cell");
    }
    let rows = rows_of(&buf);
    let at = find_from(&rows, 3, "[Cancel]");
    click_at(&mut d, &r, at);
    assert!(d.state.ops.picker.is_none(), "Cancel closes it");
}
