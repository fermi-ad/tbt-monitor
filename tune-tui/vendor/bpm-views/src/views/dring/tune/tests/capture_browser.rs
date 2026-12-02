use super::*;
use crate::views::dring::tune::{
    browser::{Origin, Pane, Request},
    captures::Capture,
    rpc::Entry,
};
use epics_client::data::{PvData, Scalar, ScalarType};
use std::sync::Arc;

fn publication(id: u64) -> String {
    let mut r = result(id);
    r.source_time_ms += id * 1000;
    r.processed_at_ms = r.source_time_ms + 100;
    serde_json::to_string(&r).unwrap()
}
fn reply(meta: Value, raw: &str) -> PvData {
    PvData::Struct {
        id: String::new(),
        fields: vec![
            (
                "meta_json".into(),
                PvData::Scalar(ScalarType::Str, Scalar::Text(meta.to_string())),
            ),
            (
                "result_json".into(),
                PvData::Scalar(ScalarType::Str, Scalar::Text(raw.into())),
            ),
        ],
    }
}
fn entry(id: u64) -> Entry {
    Entry {
        id: format!("spill-{id}"),
        generation: Some(id),
        source_time_ms: 100000 + id * 1000,
        accepted_h: Some(true),
        accepted_v: Some(true),
        ..Default::default()
    }
}
fn get(t: &TuneState, id: u64, bootstrap: bool) -> Request {
    Request::Get {
        entry: entry(id),
        epoch: t.browser.epoch,
        bootstrap,
        replay: false,
    }
}

#[test]
fn valid_snapshot_is_held_exactly_and_live_health_keeps_advancing() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = TuneState::default();
    t.tick(&feed, 100.2, true);
    let held = t.browser.selected.clone().unwrap();
    t.pause_capture();
    t.select_center(896.0);
    let mut next = result(2);
    next.source_time_ms = 101000;
    next.processed_at_ms = 101100;
    ingest(&mut feed, "RESULT", next, 101.1);
    t.tick(&feed, 101.2, false);
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &held));
    assert_eq!(t.selected_center(), Some(896));
    assert_eq!(t.browser.new_ids, 1);
    assert_eq!(t.service_freshness(&feed, 101.2), "LIVE");
    assert_eq!(t.current_q("H", &feed, 101.2), None);
    assert_eq!(t.displayed_q("H", &feed, 101.2), Some(0.65));
    assert_eq!(t.readout_name(&feed, 101.2), "Recorded Q");
    assert_eq!(t.source_age_ms(&feed, 101.2), Some(1200.0));
    t.capture_live();
    assert_eq!(t.result.as_ref().unwrap().generation, 2);
    assert_eq!(t.selected_center(), Some(896));
    assert_eq!(t.current_q("H", &feed, 101.2), Some(0.65));
}

#[test]
fn errors_disconnect_and_no_source_preserve_the_last_completed_capture() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = TuneState::default();
    t.tick(&feed, 100.2, true);
    let selected = t.browser.selected.clone().unwrap();
    for (state, label) in [(3, "STALE SOURCE"), (4, "SERVER ERROR"), (5, "NO SOURCE")] {
        feed.ingest(
            &pv("STATE"),
            PvStatus::Connected,
            Some(PvValue::Long(state)),
            100.3,
        );
        assert_eq!(t.service_freshness(&feed, 100.3), label);
        assert_eq!(t.readout_name(&feed, 100.3), "Recorded Q");
        assert_eq!(t.displayed_q("H", &feed, 100.3), Some(0.65));
        assert_eq!(t.current_q("H", &feed, 100.3), None);
    }
    for raw in [
        r#"{"schema_version":99}"#,
        r#"{"schema_version":1,"result_kind":"no_source"}"#,
    ] {
        t.observe_capture(raw);
        assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
    }
    feed.ingest(&pv("RESULT"), PvStatus::Disconnected, None, 100.4);
    assert_eq!(t.service_freshness(&feed, 100.4), "DISCONNECTED");
    assert_eq!(t.displayed_q("H", &feed, 100.4), Some(0.65));
    assert_eq!(t.source_age_ms(&feed, 101.0), Some(1000.0));
    assert_eq!(t.browser.recent.entries().len(), 1);
}

#[test]
fn rejected_candidates_stay_suppressed_in_recorded_and_replay_readouts() {
    let mut t = TuneState::default();
    let mut r = result(1);
    let h = r.planes.get_mut("H").unwrap();
    h.state = "suppressed".into();
    h.q = Some(0.65);
    t.observe_capture(&serde_json::to_string(&r).unwrap());
    t.pause_capture();
    assert_eq!(t.recorded_q("H"), None);
    assert_eq!(t.recorded_q("V"), Some(0.71));
    r.synthetic = true;
    t.show_capture(
        Capture::parse(&serde_json::to_string(&r).unwrap()).unwrap(),
        Origin::Replay,
    );
    assert_eq!(t.recorded_q("V"), None);
}

#[test]
fn pinned_selection_survives_reanalysis_eviction_and_identical_reconnect() {
    let mut t = TuneState::default();
    let first = publication(1);
    t.observe_capture(&first);
    t.pause_capture();
    let selected = t.browser.selected.clone().unwrap();
    let mut revised: Value = serde_json::from_str(&first).unwrap();
    revised["configuration_revision"] = json!(8);
    revised["processed_at_ms"] = json!(102000);
    revised["planes"]["H"]["q"] = json!(0.66);
    t.observe_capture(&revised.to_string());
    assert_eq!(t.browser.new_ids, 0);
    assert_eq!(t.browser.recent.entries().len(), 1);
    assert_eq!(t.result.as_ref().unwrap().configuration_revision, 7);
    for id in 2..=24 {
        t.observe_capture(&publication(id));
    }
    assert_eq!(t.browser.recent.entries().len(), 20);
    assert!(t.browser.recent.lookup("spill-1").is_none());
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
    assert_eq!(t.browser.new_ids, 23);
    t.observe_capture(&publication(24));
    assert_eq!(t.browser.new_ids, 23);
    t.capture_step(1);
    assert_eq!(t.result.as_ref().unwrap().generation, 5);
    t.capture_live();
    assert_eq!(t.result.as_ref().unwrap().generation, 24);
}

#[test]
fn late_saved_get_cannot_replace_new_live_data_or_a_newer_user_selection() {
    let mut t = TuneState::default();
    let request = get(&t, 1, true);
    t.observe_capture(&publication(2));
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok"}), &publication(1)),
        102.2,
    );
    assert_eq!(t.result.as_ref().unwrap().generation, 2);
    assert!(t.browser.following);
    t.pause_capture();
    let request = get(&t, 1, false);
    t.capture_live();
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok"}), &publication(1)),
        102.2,
    );
    assert_eq!(t.result.as_ref().unwrap().generation, 2);
    assert!(t.browser.following);
}

#[test]
fn cold_saved_load_blank_and_expired_replies_have_safe_fallbacks() {
    let mut t = TuneState::default();
    t.capture_reply(
        Request::List {
            kind: Pane::Saved,
            more: false,
            bootstrap: true,
        },
        &reply(json!({"version":1,"status":"ok","entries":[entry(1)]}), ""),
        100.2,
    );
    let request = t.browser.queued.take().unwrap();
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok"}), &publication(1)),
        101.2,
    );
    assert_eq!(t.result.as_ref().unwrap().generation, 1);
    assert!(
        t.browser.following,
        "bootstrap must continue following live acquisitions"
    );
    let selected = t.browser.selected.clone().unwrap();
    t.capture_reply(
        get(&t, 2, false),
        &reply(json!({"version":1,"status":"ok"}), ""),
        102.2,
    );
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
    t.capture_reply(
        get(&t, 2, false),
        &reply(
            json!({"version":1,"status":"expired","archive_id":"raw-2"}),
            "",
        ),
        102.2,
    );
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
    assert_eq!(t.browser.archive_id.as_deref(), Some("raw-2"));
}

#[test]
fn real_boolean_catalog_bootstraps_at_eighty_columns_then_follows_the_next_live_capture() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    d.state.now = 101.2;
    assert!(draw(&mut d, 80, 24).contains("Waiting for first capture"));
    d.state.tune.capture_reply(Request::List{kind:Pane::Saved,more:false,bootstrap:true},
        &reply(json!({"version":1,"status":"ok","entries":[{"id":"spill-1","source_time_ms":101000,"generation":1,"configuration_revision":7,"accepted_h":true,"accepted_v":true}]}),""),101.2);
    let request = d
        .state
        .tune
        .browser
        .queued
        .take()
        .expect("boolean catalog must queue Get");
    d.state.tune.capture_reply(
        request,
        &reply(
            json!({"version":1,"status":"ok","archive_id":"raw-1"}),
            &publication(1),
        ),
        101.2,
    );
    assert!(d.state.tune.browser.following);
    assert_eq!(d.state.tune.browser.archive_id.as_deref(), Some("raw-1"));
    let saved = draw(&mut d, 80, 24);
    assert!(!saved.contains("Waiting for first capture"), "{saved}");
    assert!(saved.contains("Recorded Q 0.65000"), "{saved}");
    assert!(saved.contains("Replay linked"), "{saved}");
    d.state.tune.observe_capture(&publication(2));
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 2);
    assert!(d.state.tune.browser.following);
    assert!(
        d.state.tune.browser.archive_id.is_none(),
        "an old linked archive must not follow a new selection"
    );
}

#[test]
fn cold_bootstrap_rpc_errors_are_visible_without_hiding_the_waiting_state() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    d.state.tune.capture_reply(
        Request::List {
            kind: Pane::Saved,
            more: false,
            bootstrap: true,
        },
        &reply(json!({"version":2,"status":"ok","entries":[]}), ""),
        101.2,
    );
    let text = draw(&mut d, 80, 24);
    assert!(text.contains("Waiting for first capture"), "{text}");
    assert!(text.contains("Unsupported capture RPC version 2"), "{text}");
}

#[test]
fn private_replay_polls_without_a_repeated_token_and_restores_exact_original() {
    let mut t = TuneState::default();
    t.observe_capture(&publication(1));
    let original = t.browser.selected.clone().unwrap();
    t.open_replay_draft("saved", entry(1));
    t.request_replay();
    let request = t.browser.queued.take().unwrap();
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"pending","token":"job-1"}), ""),
        101.2,
    );
    let (_, poll) = t.browser.retry.take().unwrap();
    t.capture_reply(
        poll,
        &reply(json!({"version":1,"status":"pending"}), ""),
        101.7,
    );
    let (_, poll) = t.browser.retry.take().unwrap();
    let mut replay: Value = serde_json::from_str(&publication(1)).unwrap();
    replay["result_kind"] = json!("position_only_replay");
    replay["planes"]["H"]["q"] = json!(0.67);
    replay["archive"] = json!({"id":"raw-1","sha256":"abc","capture_status":"complete"});
    t.capture_reply(
        poll,
        &reply(json!({"version":1,"status":"ok"}), &replay.to_string()),
        102.2,
    );
    assert_eq!(t.browser.origin, Origin::Replay);
    assert_eq!(t.recorded_q("H"), Some(0.67));
    assert_eq!(t.readout_name(&Feed::new(), 102.2), "Replay Q");
    assert_eq!(t.browser.replay_context.as_ref().unwrap()["id"], "raw-1");
    t.restore_original();
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &original));
    assert_eq!(t.recorded_q("H"), Some(0.65));
}

#[test]
fn replay_failures_and_stale_epoch_never_replace_the_original() {
    let mut t = TuneState::default();
    t.observe_capture(&publication(1));
    t.pause_capture();
    let selected = t.browser.selected.clone().unwrap();
    for status in ["busy", "unavailable", "invalid", "expired"] {
        let request = Request::Poll {
            token: "job".into(),
            epoch: t.browser.epoch,
        };
        t.capture_reply(
            request,
            &reply(json!({"version":1,"status":status,"message":"test"}), ""),
            101.2,
        );
        assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
        assert!(t.browser.message.as_ref().unwrap().contains(status));
    }
    let old = Request::Poll {
        token: "job".into(),
        epoch: t.browser.epoch,
    };
    t.capture_live();
    t.capture_reply(
        old,
        &reply(json!({"version":1,"status":"pending","token":"job"}), ""),
        101.2,
    );
    assert!(t.browser.retry.is_none());
    assert!(t.browser.following);
}

#[test]
fn export_pin_keeps_csv_png_and_raw_json_on_the_same_publication() {
    let mut t = TuneState::default();
    t.observe_capture(&publication(1));
    let selected = t.browser.selected.clone().unwrap();
    t.browser.export_pin = Some(selected.clone());
    t.observe_capture(&publication(2));
    t.capture_step(-1);
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
    assert_eq!(t.result.as_ref().unwrap().generation, 1);
    assert_eq!(
        t.browser.export_pin.as_ref().unwrap().raw.as_ref(),
        publication(1)
    );
    t.finish_capture_export();
    assert_eq!(t.result.as_ref().unwrap().generation, 2);
}

#[test]
fn private_replay_draft_is_editable_without_opening_shared_settings() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    d.state.tune.observe_capture(&publication(1));
    d.state.tune.open_replay_draft("saved", entry(1));
    d.state.tune.browser.draft.cursor = d
        .state
        .tune
        .browser
        .draft
        .rows()
        .iter()
        .position(|f| f.path == "/planes/H/n")
        .unwrap();
    d.handle_event(&key(KeyCode::Enter), &registry);
    d.handle_event(
        &Event::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        &registry,
    );
    d.handle_event(&Event::Paste("8".into()), &registry);
    d.handle_event(&key(KeyCode::End), &registry);
    assert!(
        d.state.tune.browser.draft.editing.is_some(),
        "End belongs to the text field"
    );
    d.handle_event(&key(KeyCode::Enter), &registry);
    assert_eq!(
        d.state.tune.browser.draft.staged.as_ref().unwrap()["planes"]["H"]["n"],
        8
    );
    assert!(!d.state.tune.editor.open);
    assert!(d.state.tune.pending.is_none());
    assert!(
        d.state.feed.subscribed(&pv("SPEC")),
        "private archive/settings context can read accepted SPEC"
    );
    let text = draw(&mut d, 80, 24);
    assert!(
        text.contains("Run replay") && text.contains("Private replay settings"),
        "{text}"
    );
    d.handle_event(&key(KeyCode::Char('r')), &registry);
    let Some(Request::Replay { spec, .. }) = &d.state.tune.browser.queued else {
        panic!("private RPC request")
    };
    assert_eq!(spec.as_ref().unwrap()["planes"]["H"]["n"], 8);
    assert!(d.state.tune.pending.is_none(), "no shared SPEC put pending");
}

#[test]
fn eighty_column_controls_and_modal_keys_keep_capture_and_window_navigation_separate() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    d.state.now = 102.2;
    d.state.tune.observe_capture(&publication(1));
    d.state.tune.observe_capture(&publication(2));
    let text = draw(&mut d, 80, 24);
    for label in [
        "Previous",
        "Next",
        "Live",
        "History",
        "Replay",
        "Settings",
        "Details",
        "Tune trajectory",
        "Power spectrum",
    ] {
        assert!(text.contains(label), "missing {label}: {text}");
    }
    for action in [
        TuneAction::CapturePrevious,
        TuneAction::CaptureNext,
        TuneAction::CaptureLive,
        TuneAction::History,
        TuneAction::Replay,
    ] {
        assert!(d.ui.hits.iter().any(|(r,a)|r.x+r.width<=80 && r.width>0 && matches!(a,Action::Tune(found) if std::mem::discriminant(found)==std::mem::discriminant(&action))),"missing capture button");
    }
    d.handle_event(&key(KeyCode::PageUp), &registry);
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 1);
    assert!(!d.state.tune.browser.following);
    let before = d.state.tune.selected_center();
    d.handle_event(&key(KeyCode::Right), &registry);
    assert_ne!(d.state.tune.selected_center(), before);
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 1);
    d.handle_event(&key(KeyCode::Char('h')), &registry);
    let history = draw(&mut d, 80, 24);
    for label in [
        "Recent", "Saved", "Archive", "Load", "Replay", "More", "Close",
    ] {
        assert!(history.contains(label), "{history}");
    }
    d.handle_event(&key(KeyCode::End), &registry);
    assert!(
        !d.state.tune.browser.following,
        "End selects a row in the modal"
    );
    d.handle_event(&key(KeyCode::Esc), &registry);
    d.handle_event(&key(KeyCode::End), &registry);
    assert!(d.state.tune.browser.following);
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 2);
}

#[test]
fn saved_and_session_ids_form_one_order_and_exact_get_keeps_the_pin_while_loading() {
    let mut t = TuneState::default();
    t.observe_capture(&publication(1));
    t.observe_capture(&publication(3));
    t.browser.saved = vec![entry(2), entry(3)];
    t.browser.saved_loaded = true;
    assert_eq!(
        t.browser
            .ordered_captures()
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["spill-1", "spill-2", "spill-3"]
    );
    let selected = t.browser.selected.clone().unwrap();
    t.capture_step(-1);
    assert!(Arc::ptr_eq(t.browser.selected.as_ref().unwrap(), &selected));
    let request = t.browser.queued.take().unwrap();
    assert!(
        matches!(&request,Request::Get{entry,..} if entry.id=="spill-2" && entry.generation==Some(2))
    );
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok"}), &publication(2)),
        103.2,
    );
    assert_eq!(t.result.as_ref().unwrap().generation, 2);
    t.capture_step(1);
    assert_eq!(t.result.as_ref().unwrap().generation, 3);
}

#[test]
fn previous_loads_an_older_metadata_page_then_the_exact_result() {
    let mut t = TuneState::default();
    t.observe_capture(&publication(1));
    t.browser.saved_loaded = true;
    t.browser.saved_next = Some(crate::views::dring::tune::rpc::Cursor {
        source_time_ms: 101000,
        id: "spill-1".into(),
    });
    t.capture_step(-1);
    let request = t.browser.queued.take().unwrap();
    assert!(matches!(&request, Request::List { more: true, .. }));
    assert_eq!(t.result.as_ref().unwrap().generation, 1);
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok","entries":[entry(0)]}), ""),
        101.2,
    );
    let request = t.browser.queued.take().unwrap();
    assert!(matches!(&request,Request::Get{entry,..} if entry.id=="spill-0"));
    assert_eq!(t.result.as_ref().unwrap().generation, 1);
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok"}), &publication(0)),
        101.2,
    );
    assert_eq!(t.result.as_ref().unwrap().generation, 0);
}

#[test]
fn before_date_is_utc_and_does_not_escape_into_capture_navigation() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    d.state.tune.observe_capture(&publication(1));
    d.state.tune.browser.open(Pane::Saved);
    d.handle_event(&key(KeyCode::Char('g')), &registry);
    d.handle_event(&Event::Paste("2026-11-30 12:34:56".into()), &registry);
    d.handle_event(&key(KeyCode::End), &registry);
    assert!(d.state.tune.browser.before_edit.is_some());
    d.handle_event(&key(KeyCode::Enter), &registry);
    let expected = chrono::NaiveDateTime::parse_from_str("2026-11-30 12:34:56", "%Y-%m-%d %H:%M:%S")
        .unwrap()
        .and_utc()
        .timestamp_millis() as u64;
    assert_eq!(d.state.tune.browser.before_ms, Some(expected));
    let request = d.state.tune.browser.queued.as_ref().unwrap();
    let (channel, wire) = d.state.tune.capture_request(request).unwrap();
    assert_eq!(channel, "DR:TUNE_CAPTURE_LIST_RPC");
    assert_eq!(wire["before_ms"], expected);
    assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 1);
    assert!(draw(&mut d, 80, 24).contains("Before"));
}

#[test]
fn archive_enter_uses_server_defaults_and_private_drafts_use_matching_context() {
    let mut t = TuneState::default();
    t.observe_capture(&publication(1));
    t.browser.archives = vec![Entry {
        id: "archive-2".into(),
        ..Default::default()
    }];
    t.browser.pane = Pane::Archive;
    t.browser_activate(false);
    let request = t.browser.queued.take().unwrap();
    assert!(matches!(&request,Request::Replay{kind,spec:None,..} if kind=="archive"));
    let (_, wire) = t.capture_request(&request).unwrap();
    assert!(
        wire.get("spec").is_none(),
        "omit spec so backend chooses accepted/default settings"
    );
    let mut accepted = spec();
    accepted["planes"]["H"]["n"] = json!(9);
    t.accepted = Some(AcceptedSpec {
        revision: 8,
        spec: accepted,
    });
    t.open_replay_draft(
        "archive",
        Entry {
            id: "archive-2".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        t.browser.draft.staged.as_ref().unwrap()["planes"]["H"]["n"],
        9
    );
    t.browser.open(Pane::Saved);
    t.browser.saved = vec![entry(2)];
    t.browser_activate(true);
    let request = t.browser.queued.take().unwrap();
    assert!(matches!(&request, Request::Get { replay: true, .. }));
    let mut saved: Value = serde_json::from_str(&publication(2)).unwrap();
    saved["effective_spec"]["planes"]["H"]["n"] = json!(12);
    t.capture_reply(
        request,
        &reply(json!({"version":1,"status":"ok"}), &saved.to_string()),
        102.2,
    );
    assert_eq!(t.browser.pane, Pane::Private);
    assert_eq!(
        t.browser.draft.staged.as_ref().unwrap()["planes"]["H"]["n"],
        12
    );
    assert!(
        !t.browser.draft_base_waiting,
        "saved replay owns the exact saved effective spec"
    );
}
