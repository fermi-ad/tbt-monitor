use super::*;
use crate::views::dring::{state::View, Action, DringDashboard};
use bpm_registry::dring::tune_result::{PlaneResult, WindowResult, WATCHED};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use pv_registry::{PvStatus, Registry};
use ratatui::{backend::TestBackend, Terminal};
use serde_json::json;

mod capture_browser;
mod editor_fields;
mod injection;
mod precision;
mod regressions;
mod results;
mod transactions;

fn spec() -> Value {
    json!({"schema_version":1,"profile":"paper-best-n-v1","planes":{"H":{"n":5},"V":{"n":12}},"selection":{"window_turns":4096,"step_turns":256},"trajectory":{"window_turns":512,"step_turns":256},"quality":{"stale_after_ms":30000}})
}
fn result(generation: u64) -> TuneResult {
    let mut r = TuneResult {
        schema_version: 1,
        algorithm: "paper-best-n-v1".into(),
        software_version: "test".into(),
        generation,
        acquisition_id: format!("spill-{generation}"),
        source_time_ms: 100000,
        processed_at_ms: 100100,
        configuration_revision: 7,
        result_kind: "measured".into(),
        effective_spec: spec(),
        ..Default::default()
    };
    for (key, q, member) in [("H", 0.65, "HP101"), ("V", 0.71, "VP102")] {
        let windows = (0..3)
            .map(|i| WindowResult {
                start_turn: 128 + i * 256,
                end_turn_exclusive: 640 + i * 256,
                center_turn: 384 + i * 256,
                q: if i == 1 { None } else { Some(q) },
                candidate_q: Some(q),
                raw_q: Some(q),
                tracked_q: Some(q),
                state: if i == 1 { "low_confidence" } else { "valid" }.into(),
                confidence: Some(5.0),
                beam_fraction: Some(1.0),
                spectrum_power: vec![Some(0.1), Some(1.0), Some(0.2)],
                ..Default::default()
            })
            .collect();
        r.planes.insert(
            key.into(),
            PlaneResult {
                state: "valid".into(),
                mode: "best_n".into(),
                requested_n: 1,
                available_n: 60,
                selected_members: vec![member.into()],
                available_turns: 1152,
                used_turns: 1024,
                fit_windows: 3,
                q: Some(q),
                spectrum_tune: vec![q - 0.01, q, q + 0.01],
                windows,
                ..Default::default()
            },
        );
    }
    r
}
fn ingest(feed: &mut Feed, leaf: &str, v: impl serde::Serialize, now: f64) {
    feed.ingest(
        &pv(leaf),
        PvStatus::Connected,
        Some(PvValue::String(serde_json::to_string(&v).unwrap())),
        now,
    );
}
fn live(feed: &mut Feed) {
    feed.ingest(
        &pv("STATE"),
        PvStatus::Connected,
        Some(PvValue::Long(1)),
        100.1,
    );
    ingest(feed, "RESULT", result(1), 100.1);
    feed.ingest(
        &pv("HEARTBEAT"),
        PvStatus::Connected,
        Some(PvValue::Double(100.0)),
        100.1,
    );
    feed.ingest(
        &pv("SOURCE_AGE_MS"),
        PvStatus::Connected,
        Some(PvValue::Double(100.0)),
        100.1,
    );
}
fn settings(feed: &mut Feed) {
    ingest(
        feed,
        "SPEC",
        AcceptedSpec {
            revision: 7,
            spec: spec(),
        },
        100.1,
    );
    ingest(feed, "DEFAULT_SPEC", spec(), 100.1);
    ingest(
        feed,
        "SPEC_STATUS",
        SpecReceipt {
            request_id: "old".into(),
            accepted: true,
            revision: 7,
            message: "accepted".into(),
        },
        100.1,
    );
}
fn editor_ready(feed: &mut Feed) -> TuneState {
    let mut t = TuneState::default();
    t.open_settings();
    settings(feed);
    t.tick(feed, 100.2, true);
    t
}
fn pending(t: &mut TuneState) {
    let mut changed = spec();
    changed["trajectory"]["window_turns"] = json!(1024);
    t.editor.staged = Some(changed.clone());
    t.pending = Some(Pending {
        request: SpecRequest {
            request_id: "request-1".into(),
            expected_revision: 7,
            spec: changed,
        },
        sent_at: 100.2,
        receipt: None,
        ack: None,
    });
}
fn key(c: KeyCode) -> Event {
    Event::Key(KeyEvent::new(c, KeyModifiers::NONE))
}
fn draw(d: &mut DringDashboard, w: u16, h: u16) -> String {
    let _drawing = crate::test_env::drawing();
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| d.render(f, f.area())).unwrap();
    let b = terminal.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| b[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn subscriptions_never_pull_raw_tbt_for_tune_and_plane_modes_stay_local() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    live(&mut d.state.feed);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    let builds = d.state.plan_builds;
    for leaf in WATCHED {
        assert!(d.state.feed.subscribed(&pv(leaf)));
    }
    for leaf in transport::SETTINGS_LEAVES
        .into_iter()
        .chain(["H:Q", "V:Q", "H:STATUS", "V:STATUS"])
    {
        assert!(!d.state.feed.subscribed(&pv(leaf)), "{leaf}");
    }
    assert!(d.state.tune.accepted.is_none());
    assert_eq!(
        d.state.tune.current_q("H", &d.state.feed, 100.2),
        Some(0.65)
    );
    assert!(!d.state.feed.subscribed("DR:BPM:HP101:POSITION"));
    for code in [
        KeyCode::Char('x'),
        KeyCode::Char('y'),
        KeyCode::Char('b'),
        KeyCode::Right,
    ] {
        d.handle_event(&key(code), &r);
    }
    assert_eq!(d.state.plan_builds, builds);
    assert!(d.state.tbt.traces().is_empty());
    assert_eq!(d.state.tune.result_updates, 1);
    assert_eq!(d.state.tune.planes, Planes::Both);
    assert_eq!(d.state.tune.window, 1);
    assert!(d.state.tune.pending.is_none());
    assert!(d.state.writes.latest().is_none());
}

#[test]
fn settings_open_defaults_and_cancel_never_write() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    live(&mut d.state.feed);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    d.handle_event(&key(KeyCode::Char('s')), &r);
    assert!(d.state.tune.editor.open);
    for leaf in transport::SETTINGS_LEAVES {
        assert!(d.state.feed.subscribed(&pv(leaf)), "{leaf}");
    }
    settings(&mut d.state.feed);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    d.state.tune.reset_defaults();
    d.handle_event(&key(KeyCode::Esc), &r);
    assert!(!d.state.tune.editor.open);
    assert!(d.state.tune.pending.is_none());
    assert!(d.state.tune.accepted.is_none());
    assert!(d.state.writes.latest().is_none());
    for leaf in transport::SETTINGS_LEAVES {
        assert!(!d.state.feed.subscribed(&pv(leaf)), "{leaf}");
    }
}
