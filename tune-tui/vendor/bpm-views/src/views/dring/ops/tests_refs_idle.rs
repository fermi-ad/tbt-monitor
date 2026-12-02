//! Saved references (Save ref, the Load ref picker, the reference line) and
//! the idle ring, driven the way a person drives them, over a registry with
//! no IOC.
//!
//! The idle-ring tests are in `tests_refs_idle/idle.rs`, the picker box's
//! own in `tests_refs_idle/picker_box.rs`.

mod idle;
mod picker_box;

use super::super::DringDashboard;
use super::test_util::{
    click_at, click_chip, draw, draw_buf, feed_orbit, find_from, key, live_page, rows_of, status,
    ExportDir,
};
use crate::export;
use crate::test_env::gfx;
use crate::theme;
use bpm_registry::dring::orbit::OrbitType;
use crossterm::event::KeyCode;
use pv_registry::{Handle, Registry};

pub(super) const W: u16 = 220;
pub(super) const H: u16 = 50;

pub(super) fn press(d: &mut DringDashboard, r: &Handle, c: KeyCode) {
    d.handle_event(&key(c), r);
}

/// Captures the orbit shown and saves it with the Save ref chip.
pub(super) fn capture_and_save(d: &mut DringDashboard, r: &Handle) {
    press(d, r, KeyCode::Char('R'));
    let rows = draw(d, W, H);
    click_chip(d, r, &rows, " Save ref ");
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().unwrap().to_string_lossy().into_owned()
}

#[test]
fn save_ref_writes_a_file_and_says_where() {
    let _g = gfx();
    let dir = ExportDir::new("saveref");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    capture_and_save(&mut d, &r);
    let files = dir.files();
    assert_eq!(files.len(), 1, "{files:?}");
    let name = file_name(&files[0]);
    assert!(
        name.starts_with("dring-ref-FLASH_LAST-") && name.ends_with(".json"),
        "{name}"
    );
    let rows = draw(&mut d, W, H);
    let row = status(&rows);
    assert!(row.contains(&files[0].display().to_string()), "{row}");
    let lost = export::lost_on_exit(&dir.path);
    assert_eq!(
        row.contains("(lost when the console closes)"),
        lost,
        "{row}"
    );
}

#[test]
fn save_without_a_reference_says_why() {
    let _g = gfx();
    let dir = ExportDir::new("savenone");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let rows = draw(&mut d, W, H);
    click_chip(&mut d, &r, &rows, " Save ref ");
    let rows = draw(&mut d, W, H);
    assert!(
        status(&rows).contains("Save ref needs a reference"),
        "{}",
        rows[2]
    );
    assert!(dir.files().is_empty(), "no file");
    press(&mut d, &r, KeyCode::Char('S'));
    assert!(dir.files().is_empty(), "S writes nothing either");
}

#[test]
fn load_ref_picker_lists_and_loads() {
    let _g = gfx();
    let dir = ExportDir::new("loadref");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    // Captured now: the file must give back exactly this time.
    let old_at = d.state.now;
    capture_and_save(&mut d, &r);
    d.state.now += 60.0;
    feed_orbit(&mut d, &r, |i| i as f64 / 50.0);
    capture_and_save(&mut d, &r);
    let files = dir.files();
    assert_eq!(files.len(), 2, "{files:?}");
    let older = files
        .iter()
        .find(|p| {
            bpm_registry::dring::ref_file::load(p)
                .unwrap()
                .reference
                .captured_at
                == old_at
        })
        .unwrap()
        .clone();
    let rows = draw(&mut d, W, H);
    click_chip(&mut d, &r, &rows, " Load ref ");
    let p = d.state.ops.picker.as_ref().expect("the picker opens");
    assert_eq!(p.entries.len(), 2);
    assert_eq!(p.entries[1].0, older, "newest first");
    let rows = draw(&mut d, W, H);
    let at = find_from(&rows, 3, &file_name(&older));
    click_at(&mut d, &r, at);
    assert!(d.state.ops.picker.is_none(), "a pick closes the picker");
    let reference = d.state.orbit.reference().expect("a reference");
    assert_eq!(reference.captured_at, old_at);
    assert_eq!(reference.position[1], 1.0 / 100.0, "the older orbit");
    press(&mut d, &r, KeyCode::Char('d'));
    assert!(d.state.orbit.delta_mode, "\u{394} available");
    let rows = draw(&mut d, W, H);
    assert!(
        status(&rows).contains(&format!("loaded reference {}", file_name(&older))),
        "{}",
        rows[2]
    );
}

#[test]
fn a_reference_from_another_orbit_is_named() {
    let _g = gfx();
    let _dir = ExportDir::new("otherorbit");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    capture_and_save(&mut d, &r);
    d.state.set_type(OrbitType::Closed, &r);
    assert_eq!(d.state.orbit.name(), "CLOSED_LAST");
    assert!(d.state.orbit.reference().is_none());
    press(&mut d, &r, KeyCode::Char('L'));
    assert!(d.state.ops.picker.is_some(), "L opens the picker");
    draw(&mut d, W, H);
    press(&mut d, &r, KeyCode::Enter);
    assert!(d.state.ops.picker.is_none());
    assert_eq!(d.state.orbit.reference().unwrap().orbit, "FLASH_LAST");
    let rows = draw(&mut d, W, H);
    assert!(
        status(&rows).contains("captured under FLASH_LAST, applied to CLOSED_LAST"),
        "{}",
        rows[2]
    );
}

#[test]
fn a_bad_file_leaves_the_reference_alone() {
    let _g = gfx();
    let dir = ExportDir::new("badref");
    std::fs::create_dir_all(&dir.path).unwrap();
    std::fs::write(dir.path.join("dring-ref-x.json"), "{").unwrap();
    // A Booster reference copied in under a Delivery Ring name.
    std::fs::write(
        dir.path.join("dring-ref-booster.json"),
        r#"{"version":1,"machine":"booster","orbit":"FLASH_9A","label":"","captured_at":1,
           "bpms":[],"position":[]}"#,
    )
    .unwrap();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    press(&mut d, &r, KeyCode::Char('L'));
    let p = d.state.ops.picker.as_ref().unwrap();
    assert_eq!(p.entries.len(), 2, "listed, not dropped");
    assert!(p.entries.iter().all(|e| e.1.is_err()));
    let buf = draw_buf(&mut d, W, H);
    let rows = rows_of(&buf);
    for (file, why) in [
        ("dring-ref-x.json", "not a Delivery Ring reference"),
        (
            "dring-ref-booster.json",
            "a \"booster\" reference, not the Delivery Ring",
        ),
    ] {
        let (x, y) = find_from(&rows, 3, file);
        assert_eq!(buf[(x, y)].fg, theme::DIM, "{file} dim");
        assert!(
            rows[usize::from(y)].contains(why),
            "{file}: {}",
            rows[usize::from(y)]
        );
    }
    click_at(&mut d, &r, find_from(&rows, 3, "dring-ref-x.json"));
    assert!(
        d.state.ops.picker.is_some(),
        "a bad row loads nothing, the picker stays"
    );
    assert!(d.state.orbit.reference().is_none());
    let said = d.state.ops.fresh_message(d.state.now).unwrap_or("");
    assert!(
        said.starts_with("not a Delivery Ring reference")
            && said.ends_with("dring-ref-x.json not loaded"),
        "{said}"
    );
    press(&mut d, &r, KeyCode::Esc);
    capture_and_save(&mut d, &r);
    let before = d.state.orbit.reference().unwrap().clone();
    let good = dir
        .files()
        .into_iter()
        .find(|p| file_name(p).starts_with("dring-ref-FLASH_LAST-"))
        .unwrap();
    press(&mut d, &r, KeyCode::Char('L'));
    draw(&mut d, W, H);
    // The file goes bad between the listing and the pick.
    std::fs::write(
        &good,
        r#"{"version":1,"machine":"dring","orbit":"FLASH_LAST","label":"","captured_at":1,
           "bpms":["HP999"],"position":[1.0]}"#,
    )
    .unwrap();
    press(&mut d, &r, KeyCode::Enter);
    let rows = draw(&mut d, W, H);
    let row = status(&rows);
    let name = file_name(&good);
    assert!(
        row.starts_with("unknown BPM HP999"),
        "the reason leads: {row}"
    );
    assert!(
        row.contains(&format!("{name} not loaded, reference unchanged")),
        "{row}"
    );
    assert!(
        !row.contains(&dir.path.display().to_string()),
        "no path: {row}"
    );
    let rows = draw(&mut d, 80, 24);
    assert!(
        status(&rows).contains("unknown BPM HP999"),
        "80 columns: {}",
        rows[2]
    );
    let logged = d.state.feed.log_lines().any(|l| {
        l.text.starts_with("reference not loaded: ") && l.text.contains(&good.display().to_string())
    });
    assert!(logged, "the Log keeps the full path");
    let after = d.state.orbit.reference().expect("still the captured one");
    assert_eq!(after.captured_at, before.captured_at);
    assert_eq!(after.position[1], before.position[1]);
}

pub(super) fn title_row(rows: &[String], plane: &str) -> String {
    let (_, y) = find_from(rows, 3, &format!("{plane} \u{2014} "));
    rows[usize::from(y)].clone()
}

#[test]
fn the_reference_is_drawn_as_a_ghost_line() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    press(&mut d, &r, KeyCode::Char('R'));
    feed_orbit(&mut d, &r, |i| i as f64 / 100.0 + 0.5);
    let rows = draw(&mut d, W, H);
    let t = title_row(&rows, "Horizontal");
    assert!(t.contains("intensity \u{b7} ref \u{b7} H mm"), "{t}");
    press(&mut d, &r, KeyCode::Char('d'));
    let rows = draw(&mut d, W, H);
    let t = title_row(&rows, "Horizontal");
    assert!(
        !t.contains("\u{b7} ref \u{b7}"),
        "no ref line under \u{394}: {t}"
    );
    assert!(t.contains("\u{394} vs ref"), "{t}");
    let all = rows.join("\n");
    assert!(all.contains("H \u{394}  mean 0.500"), "differences:\n{all}");
}
