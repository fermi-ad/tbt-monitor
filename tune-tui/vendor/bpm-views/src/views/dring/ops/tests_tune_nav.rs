use super::super::controls::PlotId;
use super::super::state::View;
use super::super::tune::transport::SETTINGS_LEAVES;
use super::super::{Action, DringDashboard};
use super::fall::FallSource;
use super::test_util::{
    click_at, clipboard, draw, feed_turns, find_from, find_in, key, live_page, ExportDir,
};
use super::tests_fall::fall_page;
use super::tests_fall_server::{ingest, result_json, serve};
use super::{AxisTarget, OpsAction};
use crate::views::DashEvent;
use crate::widgets::axis::AxisSide;
use bpm_registry::dring::tune_result::{pv, WATCHED};
use crossterm::event::{Event, KeyCode};
use pv_registry::{Handle, PvValue, Registry};

fn press(d: &mut DringDashboard, r: &Handle, c: char) -> DashEvent {
    d.handle_event(&key(KeyCode::Char(c)), r)
}

fn monitors(d: &DringDashboard, result: bool, settings: bool, turns: bool) {
    for leaf in WATCHED {
        assert_eq!(d.state.feed.subscribed(&pv(leaf)), result, "{leaf}");
    }
    for leaf in SETTINGS_LEAVES {
        assert_eq!(d.state.feed.subscribed(&pv(leaf)), settings, "{leaf}");
    }
    for leaf in ["H:Q", "V:Q", "H:STATUS", "V:STATUS"] {
        assert!(!d.state.feed.subscribed(&pv(leaf)), "{leaf}");
    }
    for leaf in ["POSITION", "INTENSITY"] {
        assert_eq!(
            d.state.feed.subscribed(&format!("DR:BPM:HP101:{leaf}")),
            turns
        );
    }
}

#[test]
fn the_80_column_tune_chip_preserves_the_local_waterfall_and_fft() {
    for pixels in [false, true] {
        let _tier = crate::test_env::tier(pixels);
        let r = Registry::spawn();
        let mut d = fall_page(&r);
        feed_turns(&mut d, &r, "HP101", vec![1.0; 64], vec![1500.0; 64]);
        let version = d.state.turn_version(0);
        assert!(version > 0);
        d.apply(Action::Ops(OpsAction::FallSource(FallSource::Local)), &r);
        press(&mut d, &r, 'f');
        press(&mut d, &r, 'p');
        assert!(d.state.fft.on && d.state.ops.fall.on);
        monitors(&d, true, false, true);
        let picks = d.state.tbt.traces().to_vec();
        let window = d.state.ops.fall.window;

        let rows = draw(&mut d, 80, 22);
        click_at(&mut d, &r, find_in(&rows, 0, "TUNE").expect("TUNE tab"));
        assert_eq!(d.state.view, View::Tune);
        monitors(&d, true, false, false);
        for c in ['f', 'i', 'm', 'w', '[', ']', 'Q', 'T', 'l'] {
            assert!(
                matches!(press(&mut d, &r, c), DashEvent::NotConsumed),
                "{c}"
            );
        }
        let rows = draw(&mut d, 80, 22);
        let tbt_chip = find_in(&rows, 0, "TBT").unwrap();
        click_at(&mut d, &r, find_from(&rows, 1, " Settings "));
        monitors(&d, true, true, false);
        assert!(d.wants_text(), "the editor owns the keyboard");
        draw(&mut d, 80, 22);
        click_at(&mut d, &r, tbt_chip);
        press(&mut d, &r, 't');
        assert!(d.state.tune.editor.open && d.state.view == View::Tune);
        d.handle_event(&key(KeyCode::Esc), &r);
        monitors(&d, true, false, false);
        press(&mut d, &r, 't');
        assert_eq!(d.state.view, View::Tbt);
        assert_eq!(d.state.tbt.traces(), picks);
        assert_eq!(d.state.ops.fall.chosen, Some(FallSource::Local));
        assert_eq!(d.state.ops.fall.window, window);
        assert!(d.state.fft.on && d.state.ops.fall.on);
        monitors(&d, true, false, true);
        press(&mut d, &r, 'w');
        monitors(&d, false, false, true);
        feed_turns(&mut d, &r, "HP101", vec![2.0; 64], vec![1600.0; 64]);
        assert_eq!(
            d.state.turn_version(0),
            version,
            "the held waveform survives"
        );
        press(&mut d, &r, 'p');
        let now = d.state.now;
        d.state.tick_at(&r, now);
        assert_eq!(
            d.state.turn_version(0),
            version + 1,
            "the first reconnected arrays are taken"
        );
        press(&mut d, &r, 'u');
        press(&mut d, &r, 'd');
        assert!(d.state.tune.details_open);
        monitors(&d, true, false, false);
        d.handle_event(&key(KeyCode::Esc), &r);
        assert_eq!(d.state.view, View::Tune);
        d.handle_event(&key(KeyCode::Esc), &r);
        assert_eq!(d.state.view, View::Overview);
        monitors(&d, false, false, false);
        if pixels {
            press(&mut d, &r, 'D');
            assert_eq!(d.state.view, View::Donut);
            monitors(&d, false, false, false);
            press(&mut d, &r, 'u');
            assert_eq!(d.state.view, View::Tune);
            monitors(&d, true, false, false);
        }
    }
}

#[test]
fn a_paused_measurement_keeps_its_trajectory_while_settings_stay_live() {
    let r = Registry::spawn();
    let mut d = live_page(&r);
    press(&mut d, &r, 'u');
    serve(&mut d, &r, result_json(1, false, &[]));
    let rows = draw(&mut d, 120, 42);
    let (title_x, title_y) = find_from(&rows, 0, "Tune trajectory");
    click_at(&mut d, &r, (110, title_y + 2));
    assert_eq!(
        d.state.tune.window, 2,
        "clicking the last center selects its spectrum"
    );
    click_at(&mut d, &r, (title_x, title_y));
    assert_eq!(
        d.state.ops.axis.as_ref().unwrap().target,
        AxisTarget::Plot(PlotId::TuneTrajectory, AxisSide::Left)
    );
    d.handle_event(&key(KeyCode::Esc), &r);
    press(&mut d, &r, 'p');
    assert!(!d.state.tune.browser.following);
    assert!(
        !d.state.ops.live.is_paused(),
        "TUNE pause is local to the capture browser"
    );
    serve(&mut d, &r, result_json(2, false, &[]));
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 1);

    for revision in [7, 8] {
        press(&mut d, &r, 's');
        let accepted = serde_json::json!({"revision":revision, "spec":{"planes":{"H":{"n":3}}}});
        ingest(&mut d, "SPEC", PvValue::String(accepted.to_string()));
        let now = d.state.now;
        d.state.tick_at(&r, now);
        assert_eq!(
            d.state.tune.accepted.as_ref().unwrap().revision,
            revision,
            "a fresh monitor starts at seq 1"
        );
        d.handle_event(&key(KeyCode::Enter), &r);
        d.handle_event(&Event::Paste("12".into()), &r);
        assert!(d
            .state
            .tune
            .editor
            .editing
            .as_ref()
            .unwrap()
            .text
            .contains("12"));
        d.handle_event(&key(KeyCode::Esc), &r);
        assert!(d.state.tune.editor.open);
        d.handle_event(&key(KeyCode::Esc), &r);
        monitors(&d, true, false, false);
    }
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 1);
    press(&mut d, &r, 'p');
    let now = d.state.now;
    d.state.tick_at(&r, now);
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 2);
}

#[test]
fn tune_copy_and_export_use_the_windows_for_the_selected_planes() {
    let _gfx = crate::test_env::gfx();
    let dir = ExportDir::new("tune-export");
    let r = Registry::spawn();
    let mut d = live_page(&r);
    press(&mut d, &r, 'u');
    press(&mut d, &r, 'E');
    assert!(dir.files().is_empty());
    assert!(draw(&mut d, 80, 22)
        .join("\n")
        .contains("No measured tune windows"));

    serve(&mut d, &r, result_json(1, false, &[]));
    let _ = crate::term_out::take_writes();
    press(&mut d, &r, 'y');
    assert!(
        crate::term_out::take_writes().is_empty(),
        "y selects the vertical plane"
    );
    let rows = draw(&mut d, 80, 22);
    click_at(&mut d, &r, find_in(&rows, 0, "Copy").unwrap());
    let writes = crate::term_out::take_writes();
    assert_eq!(writes.len(), 1);
    let copied = clipboard(&writes[0]);
    assert_eq!(copied.lines().count(), 4);
    assert!(copied.lines().skip(1).all(|row| row.starts_with("V\t")));

    press(&mut d, &r, 'b');
    press(&mut d, &r, 'E');
    draw(&mut d, 80, 22);
    let files = dir.files();
    assert_eq!(files.len(), 3);
    assert!(files[0]
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("dring-tune-"));
    let csv_path = files
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "csv"))
        .unwrap();
    let png_path = files
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "png"))
        .unwrap();
    let raw_path = files
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    assert_eq!(png_path.with_extension("csv"), *csv_path);
    assert_eq!(raw_path.with_extension("csv"), *csv_path);
    assert_eq!(
        std::fs::read_to_string(raw_path).unwrap(),
        d.state.tune.browser.selected.as_ref().unwrap().raw.as_ref()
    );
    let csv = std::fs::read_to_string(csv_path).unwrap();
    assert_eq!(csv.lines().count(), 7);
    assert!(csv.contains("H,384,valid"));
    assert!(csv.contains("V,640,low_confidence"));
    assert!(draw(&mut d, 120, 22).join("\n").contains("exported "));
}
