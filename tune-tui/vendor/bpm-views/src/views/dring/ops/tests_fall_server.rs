//! The waterfall's Server source, `DR:BPM:TUNE:RESULT`, fed as the server
//! would feed it (PR #10's fixture shapes), and the proof that nothing on
//! the page writes a TUNE PV. Health and the Q box: `tests_fall_health.rs`.

use super::super::DringDashboard;
use super::fall::server_shown;
use super::server_tune::UNAVAILABLE;
use super::test_util::{click_at, click_chip, draw, draw_buf, find_from, key, rows_of, ExportDir};
use super::tests_fall::{fall_page, feed_hp101, sine};
use crate::test_env::gfx;
use crate::theme;
use crate::widgets::tune_fall::NO_BEAM;
use bpm_registry::dring::tune_result::pv;
use crossterm::event::KeyCode;
use pv_registry::{Handle, PvStatus, PvValue, Registry};

/// A RESULT in the server's shape: three windows a plane, the middle one
/// low confidence (no q). Its source time is `SRC`, which [`serve`] sets to
/// 1.5 s before now unless [`with_source`] set it.
pub fn result_json(generation: u64, synthetic: bool, warnings: &[&str]) -> String {
    let plane = |q: f64| {
        let windows: Vec<String> = (0..3)
            .map(|i| {
                let (state, wq) = if i == 1 {
                    ("low_confidence", "null".to_string())
                } else {
                    ("valid", format!("{q}"))
                };
                format!(
                    r#"{{"start_turn":{},"end_turn_exclusive":{},"center_turn":{},"state":"{state}","reasons":[],"q":{wq},"candidate_q":{q},"raw_q":{q},"tracked_q":{q},"confidence":5.0,"beam_fraction":1.0,"suspicious_step":false,"used_raw_fallback":false,"spectrum_power":[0.1,1.0,0.2]}}"#,
                    128 + i * 256,
                    640 + i * 256,
                    384 + i * 256
                )
            })
            .collect();
        format!(
            r#"{{"state":"valid","reasons":[],"mode":"best_n","requested_n":1,"available_n":60,"selected_members":["HP101"],"available_turns":1152,"used_turns":1024,"fit_windows":3,"q":{q},"spectrum_tune":[{},{q},{}],"windows":[{}]}}"#,
            q - 0.01,
            q + 0.01,
            windows.join(",")
        )
    };
    let w: Vec<String> = warnings.iter().map(|w| format!("\"{w}\"")).collect();
    format!(
        r#"{{"schema_version":1,"algorithm":"paper-best-n-v1","software_version":"test","generation":{generation},"acquisition_id":"spill-{generation}","source_time_ms":SRC,"processed_at_ms":{generation},"configuration_revision":7,"result_kind":"measured","synthetic":{synthetic},"processing_ms":5,"effective_spec":{{}},"sources":[],"planes":{{"H":{},"V":{}}},"warnings":[{}]}}"#,
        plane(0.65),
        plane(0.71),
        w.join(",")
    )
}

/// `json` with its source time and effective spec set.
pub fn with_source(json: &str, source_ms: u64, spec: &str) -> String {
    json.replace("SRC", &source_ms.to_string()).replace(
        r#""effective_spec":{}"#,
        &format!(r#""effective_spec":{spec}"#),
    )
}

/// Now, in ms, `ago` seconds back.
pub fn ms_ago(d: &DringDashboard, ago: f64) -> u64 {
    ((d.state.now - ago) * 1000.0) as u64
}

pub fn ingest(d: &mut DringDashboard, leaf: &str, v: PvValue) {
    let now = d.state.now;
    d.state
        .feed
        .ingest(&pv(leaf), PvStatus::Connected, Some(v), now);
}

/// The server answering: STATE live, a heartbeat, the source age, `result`.
pub fn serve(d: &mut DringDashboard, r: &Handle, result: String) {
    let result = result.replace("SRC", &ms_ago(d, 1.5).to_string());
    let beat = d.state.now;
    ingest(d, "STATE", PvValue::Long(1));
    ingest(d, "HEARTBEAT", PvValue::Double(beat));
    ingest(d, "SOURCE_AGE_MS", PvValue::Double(1500.0));
    ingest(d, "RESULT", PvValue::String(result));
    let now = d.state.now;
    d.state.tick_at(r, now);
}

pub fn served_page(r: &Handle) -> DringDashboard {
    let mut d = fall_page(r);
    feed_hp101(&mut d, r, sine(30_000, 0.3342, 0.5));
    serve(&mut d, r, result_json(1, false, &[]));
    d
}

pub fn row_with<'a>(rows: &'a [String], needle: &str) -> &'a str {
    rows.iter()
        .find(|r| r.contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} drawn:\n{}", rows.join("\n")))
}

#[test]
fn server_rows_and_title_from_a_fixture_result() {
    let r = Registry::spawn();
    let mut d = served_page(&r);
    assert!(server_shown(&d.state), "Server is the default while valid");
    let rows = draw(&mut d, 300, 60);
    let title = row_with(&rows, "Tune H server");
    assert!(
        title.contains(
            "Tune H server \u{b7} age 1.5 s \u{b7} valid \u{b7} Q 0.6500 (or 0.3500) \u{b7} 1024 turns \u{b7} 3 windows \u{b7} gen 1"
        ),
        "{title}"
    );
    assert!(row_with(&rows, "Tune V server").contains("Q 0.7100 (or 0.2900)"));
    let f = &d.state.ops.fall;
    assert_eq!(f.server.panels[0].rows.len(), 3);
    assert!(f.drawn[0].width > 0, "drawn as a picture");
    // Not folded: the axis is the spectrum's own grid, 0.64–0.66, and the
    // marks sit at the real 0.65.
    let q = f.q_server_range(0);
    assert!(
        (q[0] - 0.64).abs() < 1e-9 && (q[1] - 0.66).abs() < 1e-9,
        "{q:?}"
    );
    assert_eq!(f.server.panels[0].rows[0].q, Some(0.65));
    find_from(&rows, 3, "Q server auto");
}

#[test]
fn the_server_axis_is_its_trajectory_band_when_the_spec_has_one() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    let spec = r#"{"planes":{"H":{"trajectory_band":[0.62,0.68]}}}"#;
    let json = with_source(&result_json(1, false, &[]), ms_ago(&d, 1.0), spec);
    serve(&mut d, &r, json);
    let f = &d.state.ops.fall;
    assert_eq!(f.q_server_range(0), [0.62, 0.68]);
    let v = f.q_server_range(1);
    assert!(
        (v[0] - 0.70).abs() < 1e-9 && (v[1] - 0.72).abs() < 1e-9,
        "V: its grid {v:?}"
    );
}

#[test]
fn server_and_local_switch_by_click() {
    let r = Registry::spawn();
    let mut d = served_page(&r);
    let rows = draw(&mut d, 220, 60);
    click_at(&mut d, &r, find_from(&rows, 3, " Local "));
    let rows = draw(&mut d, 220, 60);
    row_with(&rows, "Tune H HP101");
    assert!(!rows.join("\n").contains("Tune H server"));
    click_at(&mut d, &r, find_from(&rows, 3, " Server "));
    let rows = draw(&mut d, 220, 60);
    row_with(&rows, "Tune H server");
}

#[test]
fn a_server_not_connected_is_dim_and_says_why() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    feed_hp101(&mut d, &r, sine(30_000, 0.3342, 0.5));
    let buf = draw_buf(&mut d, 220, 60);
    let rows = rows_of(&buf);
    let (x, y) = find_from(&rows, 3, " Server ");
    assert_eq!(buf[(x, y)].fg, theme::DIM, "dim");
    click_at(&mut d, &r, (x, y));
    assert_eq!(d.state.ops.fall.chosen, None, "not chosen");
    let said = d.state.ops.fresh_message(d.state.now).unwrap_or("");
    assert_eq!(said, UNAVAILABLE);
    row_with(&draw(&mut d, 220, 60), "Tune H HP101");
}

#[test]
fn a_non_ok_window_is_grey_not_red() {
    let _g = gfx();
    tui_gfx::set_mode(tui_gfx::Mode::Kitty, Some((10, 20)));
    let r = Registry::spawn();
    let mut d = served_page(&r);
    tui_gfx::begin_frame();
    let buf = draw_buf(&mut d, 220, 60);
    let images = tui_gfx::frame_images();
    tui_gfx::set_mode(tui_gfx::Mode::Text, None);
    let at = d.state.ops.fall.drawn[0];
    let (_, pm) = images.iter().find(|(rect, _)| *rect == at).unwrap();
    let (pw, ph) = (pm.width(), pm.height());
    let y = ph / 2; // the middle window: low confidence
    let data = pm.data();
    for x in 0..pw {
        let i = ((y * pw + x) * 4) as usize;
        assert_eq!([data[i], data[i + 1], data[i + 2]], NO_BEAM, "px {x}");
    }
    for cell in buf.content() {
        assert!(cell.fg != theme::ALERT && cell.bg != theme::ALERT);
    }
}

#[test]
fn paused_holds_the_server_result() {
    let r = Registry::spawn();
    let mut d = served_page(&r);
    d.handle_event(&key(KeyCode::Char('p')), &r);
    serve(&mut d, &r, result_json(2, false, &[]));
    let rows = draw(&mut d, 300, 60);
    assert!(row_with(&rows, "Tune H server").contains("gen 1"));
    d.handle_event(&key(KeyCode::Char('p')), &r);
    let now = d.state.now;
    d.state.tick_at(&r, now);
    let rows = draw(&mut d, 300, 60);
    assert!(row_with(&rows, "Tune H server").contains("gen 2"));
}

#[test]
fn synthetic_and_warnings_are_said() {
    let r = Registry::spawn();
    let mut d = fall_page(&r);
    serve(&mut d, &r, result_json(1, true, &["beam below threshold"]));
    let buf = draw_buf(&mut d, 220, 60);
    let rows = rows_of(&buf);
    let (x, y) = find_from(&rows, 3, "synthetic");
    assert_eq!(buf[(x - 1, y)].fg, theme::WARN, "synthetic is amber");
    assert!(
        rows[2].contains("server tune: beam below threshold"),
        "{}",
        rows[2]
    );
    serve(&mut d, &r, result_json(2, true, &["beam below threshold"]));
    let said = d
        .state
        .feed
        .log_lines()
        .filter(|l| l.text.contains("server tune:"))
        .count();
    assert_eq!(said, 1, "said when it changes, not every result");
}

#[test]
fn export_writes_the_server_csv_when_server_is_shown() {
    let _g = gfx();
    let dir = ExportDir::new("fall-server");
    let r = Registry::spawn();
    let mut d = served_page(&r);
    let rows = draw(&mut d, 220, 60);
    click_chip(&mut d, &r, &rows, " Export ");
    let f = dir
        .files()
        .into_iter()
        .find(|p| p.to_string_lossy().ends_with("-fall-server.csv"))
        .expect("the server CSV");
    let text = std::fs::read_to_string(f).unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next().unwrap(),
        "plane,center_turn,state,q,tracked_q,raw_q,confidence,beam_fraction"
    );
    assert_eq!(text.lines().count(), 7, "3 windows a plane");
    assert!(text.contains("H,640,low_confidence,,0.650000"), "{text}");
}

/// Leaving TBT drops the TUNE PVs; coming back, the first RESULT is taken
/// even though its sample count starts again.
#[test]
fn a_result_after_leaving_and_coming_back_is_taken() {
    let r = Registry::spawn();
    let mut d = served_page(&r);
    d.handle_event(&key(KeyCode::Char('t')), &r);
    assert!(!d.state.feed.subscribed(&pv("RESULT")));
    d.state.now += 1.0;
    d.handle_event(&key(KeyCode::Char('t')), &r);
    assert!(d.state.feed.subscribed(&pv("RESULT")));
    serve(&mut d, &r, result_json(5, false, &[]));
    let rows = draw(&mut d, 300, 60);
    assert!(row_with(&rows, "Tune H server").contains("gen 5"));
}
