//! Copy and Export: what reaches the clipboard and the export directory.

use super::super::Action;
use super::copy;
use super::test_util::{
    click_at, click_chip, clipboard, draw, feed_turns, find_in, key, live_page, status, ExportDir,
};
use crate::test_env::gfx;
use bpm_registry::dring::{bpm_at, BPM_COUNT};
use bpm_registry::Plane;
use crossterm::event::KeyCode;
use pv_registry::Registry;
#[test]
fn copy_puts_the_shown_rows_on_both_selections() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.apply(Action::Plane(Some(Plane::Horizontal)), &r);
    let _ = crate::term_out::take_writes();
    let rows = draw(&mut d, 140, 40);
    click_chip(&mut d, &r, &rows, " Copy ");
    let w = crate::term_out::take_writes();
    assert_eq!(w.len(), 1, "{w:?}");
    let text = clipboard(&w[0]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 61, "header + 60 H BPMs:\n{text}");
    assert!(lines[0].starts_with("BPM\tplane\thouse\tnode\tFLASH_LAST mm\tref mm"));
    assert!(lines[1..].iter().all(|l| l.split('\t').nth(1) == Some("H")));
    let rows = draw(&mut d, 140, 40);
    assert!(status(&rows).contains("copied 60 rows"), "{}", rows[2]);
    assert!(status(&rows).contains("the 60 of 120 the filter shows"));
}

#[test]
fn copy_in_tbt_takes_the_turns_on_screen() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.state.open_tbt(0, &r);
    let p: Vec<f64> = (0..1000).map(|t| t as f64 / 1000.0).collect();
    feed_turns(&mut d, &r, bpm_at(0), p, vec![1500.0; 1000]);
    draw(&mut d, 140, 40);
    let t = copy::main_table(&d.state);
    assert_eq!(t.headers, ["turn", "HP101 position mm", "HP101 intensity"]);
    assert_eq!(t.rows.len(), 1000);
    assert_eq!(t.rows[500], ["500", "0.5000", "1500.0"]);
    let _ = crate::term_out::take_writes();
    d.handle_event(&key(KeyCode::Char('y')), &r);
    assert_eq!(crate::term_out::take_writes().len(), 1);
    let said = d.state.ops.fresh_message(d.state.now).unwrap_or("");
    assert!(
        said.starts_with("copied 1000 rows (turns 0\u{2013}999"),
        "{said}"
    );
}

#[test]
fn export_writes_csv_and_png() {
    let _g = gfx();
    let r = Registry::spawn();
    for (mode, cell) in [
        (tui_gfx::Mode::Kitty, Some((10, 20))),
        (tui_gfx::Mode::Text, None),
    ] {
        let dir = ExportDir::new("export");
        tui_gfx::set_mode(mode, cell);
        let mut d = live_page(&r);
        let rows = draw(&mut d, 140, 40);
        click_chip(&mut d, &r, &rows, " Export ");
        let files = dir.files();
        assert_eq!(files.len(), 1, "{mode:?}: the CSV at once");
        let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("dring-FLASH_LAST-") && name.ends_with("Z.csv"),
            "{name}"
        );
        let csv = std::fs::read_to_string(&files[0]).unwrap();
        assert_eq!(csv.lines().count(), 1 + BPM_COUNT);
        draw(&mut d, 140, 40);
        let files = dir.files();
        assert_eq!(files.len(), 2, "{mode:?}: the PNG with the next frame");
        assert_eq!(files[1].with_extension("csv"), files[0], "one stem");
        assert!(std::fs::read(&files[1]).unwrap().starts_with(b"\x89PNG"));
        let rows = draw(&mut d, 140, 40);
        assert!(status(&rows).starts_with("exported "), "{}", rows[2]);
        let said = d.state.ops.fresh_message(d.state.now).unwrap_or("");
        assert!(
            said.contains(&format!("and {}", files[1].display())),
            "{said}"
        );
    }
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
}

#[test]
fn export_to_an_unwritable_dir_says_why() {
    let _g = gfx(); // gfx before lock, as the other export tests
    let file = std::env::temp_dir().join(format!("bht-dring-notadir-{}", std::process::id()));
    std::fs::write(&file, b"x").unwrap();
    let _dir = ExportDir::at(file);
    let r = Registry::spawn();
    let mut d = live_page(&r);
    d.handle_event(&key(KeyCode::Char('E')), &r);
    let rows = draw(&mut d, 140, 40);
    assert!(status(&rows).contains("export failed:"), "{}", rows[2]);
    let rows = draw(&mut d, 140, 40);
    assert!(
        status(&rows).contains("export failed:"),
        "no PNG is attempted"
    );
}

#[test]
fn grid_copy_has_thirty_nodes() {
    let _g = gfx();
    let r = Registry::spawn();
    let mut d = live_page(&r);
    let t = copy::grid_table(&d.state);
    assert_eq!(t.rows.len(), 30);
    assert_eq!(t.headers[0], "node");
    assert_eq!(t.rows[0][0], "digit10");
    assert_eq!(t.rows[0][5], "2.500", "readout ms");
    let rows = draw(&mut d, 140, 40);
    let at = find_in(&rows, 3, " Copy ").expect("Copy on the node grid's title row");
    let _ = crate::term_out::take_writes();
    click_at(&mut d, &r, at);
    let w = crate::term_out::take_writes();
    assert_eq!(clipboard(&w[0]).lines().count(), 31);
    let rows = draw(&mut d, 140, 40);
    assert!(
        status(&rows).contains("copied 30 rows (node grid)"),
        "{}",
        rows[2]
    );
}
