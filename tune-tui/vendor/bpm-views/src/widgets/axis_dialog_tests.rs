//! The axis box: Enter sets, Esc cancels, the buttons click, limits and
//! the one-number mode are checked, and it fits a tiny window.

use super::*;
use crate::theme;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn press(d: &mut AxisDialog<u8>, c: KeyCode) -> Outcome {
    d.key(&KeyEvent::new(c, KeyModifiers::NONE))
}

#[test]
fn dialog_enter_sets_esc_cancels_tab_does_nothing() {
    let mut d = AxisDialog::new(7u8, "H position", [-1.25, 1.25]);
    assert_eq!(d.text, "-1.25 1.25", "prefilled with what is shown");
    for c in "0 4".chars() {
        assert_eq!(press(&mut d, KeyCode::Char(c)), Outcome::Open);
    }
    assert_eq!(d.text, "0 4", "typing replaces the prefill");
    assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Set([0.0, 4.0]));
    let before = d.text.clone();
    assert_eq!(press(&mut d, KeyCode::Tab), Outcome::Open);
    assert_eq!(d.text, before);
    assert_eq!(press(&mut d, KeyCode::Esc), Outcome::Cancel);
    d.text = "3 1".into();
    assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Open);
    assert_eq!(d.error.as_deref(), Some("min must be below max"));
    assert_eq!(press(&mut d, KeyCode::Backspace), Outcome::Open);
    assert_eq!(d.text, "3 ");
    assert_eq!(d.error, None, "editing clears the error");
    d.paste("9");
    assert_eq!(d.text, "3 9");
    assert_eq!(d.target, 7);
}

#[test]
fn dialog_limits_are_checked() {
    let mut d = AxisDialog::new(0u8, "Q", [0.0, 0.5]).with_limits([0.0, 0.5]);
    d.paste("0.2 0.7");
    assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Open);
    assert_eq!(d.error.as_deref(), Some("range is 0 to 0.5"));
}

fn cell_of(buf: &ratatui::buffer::Buffer, needle: &str) -> (u16, u16) {
    let a = buf.area;
    let n: Vec<char> = needle.chars().collect();
    for y in a.y..a.y + a.height {
        let row: Vec<String> = (a.x..a.x + a.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        for x in 0..row.len().saturating_sub(n.len() - 1) {
            if n.iter()
                .enumerate()
                .all(|(k, c)| row[x + k] == c.to_string())
            {
                return (a.x + x as u16, y);
            }
        }
    }
    panic!("{needle:?} not drawn");
}

#[test]
fn dialog_buttons_click() {
    let mut d = AxisDialog::new(0u8, "H position", [-1.0, 1.0]);
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| d.render(f, f.area())).unwrap();
    let buf = t.backend().buffer().clone();
    let r = d.rect;
    assert!(r.width > 0 && r.height > 0);
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            assert_eq!(buf[(x, y)].bg, theme::BG, "cell {x},{y}");
        }
    }
    let (x, y) = cell_of(&buf, "Auto");
    assert_eq!(d.click(x + 1, y), Outcome::Auto);
    let (x, y) = cell_of(&buf, "Fit");
    assert_eq!(d.click(x, y), Outcome::Fit);
    let (x, y) = cell_of(&buf, "Cancel");
    assert_eq!(d.click(x + 5, y), Outcome::Cancel);
    let (x, y) = cell_of(&buf, "Set");
    assert_eq!(d.click(x, y), Outcome::Set([-1.0, 1.0]));
    assert_eq!(d.click(0, 0), Outcome::Open, "modal: outside does nothing");
    assert_eq!(d.click(r.x + 1, r.y + 1), Outcome::Open);
}

#[test]
fn one_number_sets_a_value_and_has_no_auto() {
    let mut d = AxisDialog::new(0u8, "tolerance (mm)", [0.5, 0.5]).one_number();
    assert_eq!(d.text.parse::<f64>(), Ok(0.5), "{:?}", d.text);
    d.paste("0.8");
    assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Set([0.8, 0.8]));
    d.text = "-1".into();
    assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Open);
    assert!(d.error.is_some());
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    t.draw(|f| d.render(f, f.area())).unwrap();
    let buf = t.backend().buffer().clone();
    let text: String = (0..24)
        .flat_map(|y| (0..80).map(move |x| (x, y)))
        .map(|p| buf[p].symbol().to_string())
        .collect();
    assert!(text.contains("[Set]") && text.contains("[Cancel]"));
    assert!(!text.contains("[Auto]") && !text.contains("[Fit]"));
    let (x, y) = cell_of(&buf, "Cancel");
    assert_eq!(d.click(x, y), Outcome::Cancel);
}

#[test]
fn dialog_fits_a_tiny_window() {
    let mut d = AxisDialog::new(0u8, "a very long title for a narrow box", [0.0, 1.0]);
    d.error = Some("min must be below max".into());
    for (w, h) in [(80, 24), (20, 5), (6, 3), (1, 1)] {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| d.render(f, f.area())).unwrap();
    }
}
