use super::super::super::{render::render_recent, TuneAction, TuneState};
use super::*;
use crate::views::dring::{ui::width_of, Ui};
use crossbeam_channel::{bounded, Sender};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use epics_client::data::{Scalar, ScalarType};
use ratatui::{backend::TestBackend, layout::Rect, Terminal};

type Call = (&'static str, Value, Sender<Result<PvData, PvaError>>);

fn request(archive: &mut ArchivedFits, now: f64) -> Call {
    let mut call = None;
    archive.drive(now, |channel, args| {
        let (tx, rx) = bounded(1);
        call = Some((channel, args, tx));
        Some(rx)
    });
    call.expect("dispatched archive history RPC")
}

fn tick_without_request(archive: &mut ArchivedFits, now: f64) {
    archive.drive(now, |_, _| panic!("unexpected archive history RPC"));
}

fn reply(mut meta: Value, result: Option<Value>) -> PvData {
    meta["version"] = json!(1);
    let text = |string| PvData::Scalar(ScalarType::Str, Scalar::Text(string));
    PvData::Struct {
        id: "tune_capture_reply".into(),
        fields: vec![
            ("meta_json".into(), text(meta.to_string())),
            (
                "result_json".into(),
                text(result.map_or_else(String::new, |v| v.to_string())),
            ),
        ],
    }
}

fn send(call: Call, meta: Value, result: Option<Value>) {
    call.2.send(Ok(reply(meta, result))).unwrap();
}

fn entry(ms: u64, h: usize, v: usize, refit: bool) -> Value {
    json!({"id":format!("spill_{ms}"), "source_time_ms":ms,
        "revision":format!("{ms:064x}"), "h_accepted":h, "v_accepted":v,
        "evidence": if refit {"retained_numeric_prefix"} else {"archive_gate"},
        "refit_available":refit})
}

fn position_entry(ms: u64, h: usize, v: usize) -> Value {
    let mut entry = entry(ms, h, v, false);
    entry["revision"] = json!(format!("{:064x}", ms + 1));
    entry["evidence"] = json!(POSITION_EVIDENCE);
    entry
}

fn cursor(entry: &Value) -> Value {
    json!({"id":entry["id"],"source_time_ms":entry["source_time_ms"]})
}

fn list(entries: &[Value], next: Option<Value>) -> Value {
    list_mode(FitMode::BeamVerified, entries, next)
}

fn list_mode(mode: FitMode, entries: &[Value], next: Option<Value>) -> Value {
    json!({"status":"ok", "entries":entries, "next":next, "fit_mode":mode,
        "progress":{"indexed":81,"expected":85,"unavailable":12}})
}

fn plot(entry: &Value, h: u64, v: u64, baseline: f64) -> Value {
    let position_only = entry["evidence"] == POSITION_EVIDENCE;
    let plane = |accepted, baseline, reason| {
        let fits: Vec<_> = TurnRange::FIRST_1000
            .fits()
            .enumerate()
            .map(|(i, window)| {
                let valid = (i as u64) < accepted;
                json!({"turn_start_1":window.start, "turn_stop_1":window.end,
                "q":valid.then_some(baseline + i as f64 * 0.00017),
                    "reasons":if valid {vec![]} else if position_only {vec!["position_fit_rejected"]} else {vec![reason]}})
            })
            .collect();
        let mut payload = json!({"orbit":[], "trajectory":[], "early_trajectory":fits});
        if position_only {
            let rejected = FULL_TUNE_FIT_COUNT as u64 - accepted;
            payload["position_quality_reasons"] = if rejected == 0 {
                json!({})
            } else {
                json!({(reason):rejected})
            };
        }
        payload
    };
    json!({"id":entry["id"],"source_time_ms":entry["source_time_ms"],
        "early_tune_evidence":entry["evidence"], "early_tune_algorithm":"injection-tune-trajectory-v2",
        "orbit_evidence":"unavailable", "profile":{},
        "H":plane(h, baseline, "weak_peak"),
        "V":plane(v, baseline + 0.01, if position_only { "low_bpm_support" } else { "missing_paired_intensity" })})
}

fn send_fit(call: Call, entry: Value) {
    let mode = if entry["evidence"] == POSITION_EVIDENCE {
        FitMode::PositionOnly
    } else {
        FitMode::BeamVerified
    };
    assert_eq!(call.0, rpc::GET);
    assert_eq!(
        call.1,
        json!({"kind":"archived_tune","fit_mode":mode,"id":entry["id"],"revision":entry["revision"]})
    );
    let (meta, result) = fit_response(entry, Some(mode));
    send(call, meta, Some(result));
}

fn fit_response(mut entry: Value, mode: Option<FitMode>) -> (Value, Value) {
    entry["status"] = json!("ok");
    if let Some(mode) = mode {
        entry["fit_mode"] = json!(mode);
    }
    let h = entry["h_accepted"].as_u64().unwrap();
    let v = entry["v_accepted"].as_u64().unwrap();
    let result = plot(&entry, h, v, 0.65);
    (entry, result)
}

fn assert_current(call: &Call, mode: FitMode, id: &Value) {
    assert_eq!(call.0, rpc::GET);
    assert_eq!(
        call.1,
        json!({"kind":"archived_tune","fit_mode":mode,"id":id})
    );
}

fn press(t: &mut TuneState, key: KeyCode) {
    let modifiers = if key == KeyCode::Char('V') {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    t.recent_key(&KeyEvent::new(key, modifiers));
}

fn archive(t: &mut TuneState) -> &mut ArchivedFits {
    t.recent.archived.as_mut().unwrap()
}

fn enter(t: &mut TuneState) {
    t.recent.enter();
    press(t, KeyCode::Char('2'));
    press(t, KeyCode::Char('k'));
    press(t, KeyCode::Char('a'));
}

fn bootstrap(archive: &mut ArchivedFits, entry: &Value) {
    let first = request(archive, 1.0);
    assert_eq!(
        (first.0, &first.1),
        (
            rpc::LIST,
            &json!({"kind":"archived_tune","fit_mode":"beam_verified",
        "filter":"vertical","vertical_minimum":31,"limit":25})
        )
    );
    send(first, list(std::slice::from_ref(entry), None), None);
    send_fit(request(archive, 2.0), entry.clone());
    tick_without_request(archive, 3.0);
}

#[test]
fn archived_navigation_uses_exact_revision_and_descends_across_pages_and_filters() {
    let recent = entry(6000, 35, 31, true);
    let second = entry(5000, 36, 33, false);
    let older = entry(4000, 37, 37, false);
    let oldest = entry(3000, 37, 37, false);
    let mut archive = ArchivedFits::new(31);
    let call = request(&mut archive, 1.0);
    assert_eq!(call.0, rpc::LIST);
    assert!(call.1.get("before").is_none());
    send(
        call,
        list(&[recent.clone(), second.clone()], Some(cursor(&second))),
        None,
    );
    send_fit(request(&mut archive, 2.0), recent.clone());
    tick_without_request(&mut archive, 3.0);
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.source_time_ms,
        6000
    );
    archive.advance(TuneFlag::Vertical, 31);
    send_fit(request(&mut archive, 4.0), second.clone());
    tick_without_request(&mut archive, 5.0);
    archive.advance(TuneFlag::Vertical, 31);
    let call = request(&mut archive, 6.0);
    assert_eq!((call.0, &call.1["before"]), (rpc::LIST, &cursor(&second)));
    send(call, list(std::slice::from_ref(&older), None), None);
    send_fit(request(&mut archive, 7.0), older.clone());
    tick_without_request(&mut archive, 8.0);
    archive.advance(TuneFlag::Both, 31);
    let call = request(&mut archive, 9.0);
    assert_eq!(call.1["filter"], "both");
    assert_eq!(call.1["before"], cursor(&older));
    send(call, list(std::slice::from_ref(&oldest), None), None);
    send_fit(request(&mut archive, 10.0), oldest.clone());
    tick_without_request(&mut archive, 11.0);
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.source_time_ms,
        3000
    );
    archive.advance(TuneFlag::Both, 31);
    let call = request(&mut archive, 12.0);
    assert_eq!(call.1["before"], cursor(&oldest));
    send(call, list(&[], Some(cursor(&oldest))), None);
    tick_without_request(&mut archive, 13.0);
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("cursor did not advance"));
    archive.advance(TuneFlag::Both, 31);
    send(request(&mut archive, 14.0), list(&[], None), None);
    tick_without_request(&mut archive, 15.0);
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("No older matches"));
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.source_time_ms,
        3000
    );
}

#[test]
fn archived_cutoff_ignores_delayed_results_and_requeries_the_pinned_cursor() {
    let mut t = TuneState::default();
    enter(&mut t);
    let original = entry(6000, 35, 31, true);
    bootstrap(archive(&mut t), &original);
    press(&mut t, KeyCode::Char('v'));
    let stale = request(archive(&mut t), 4.0);
    press(&mut t, KeyCode::Char('V'));
    t.recent.edit.as_mut().unwrap().insert("38");
    press(&mut t, KeyCode::Enter);
    assert!(t.recent.edit.as_ref().unwrap().invalid);
    press(&mut t, KeyCode::Backspace);
    press(&mut t, KeyCode::Char('7'));
    press(&mut t, KeyCode::Enter);
    assert_eq!(t.recent.vertical_minimum(), 37);
    assert!(t.recent.edit.is_none());
    let without_full_v = entry(5000, 37, 31, false);
    send(stale, list(&[without_full_v], None), None);
    let stricter = request(archive(&mut t), 5.0);
    assert_eq!(
        (stricter.0, &stricter.1["vertical_minimum"]),
        (rpc::LIST, &json!(37))
    );
    assert_eq!(stricter.1["before"], cursor(&original));
    assert_eq!(
        archive(&mut t)
            .selection
            .as_ref()
            .unwrap()
            .entry
            .source_time_ms,
        6000
    );
    let full_v = entry(4000, 36, 37, false);
    send(stricter, list(std::slice::from_ref(&full_v), None), None);
    send_fit(request(archive(&mut t), 6.0), full_v);
    tick_without_request(archive(&mut t), 7.0);
    assert_eq!(
        archive(&mut t)
            .selection
            .as_ref()
            .unwrap()
            .entry
            .source_time_ms,
        4000
    );
}

#[test]
fn archived_reconnect_retries_the_same_cursor_and_keeps_the_selection() {
    let newest = entry(6000, 35, 31, true);
    let older = entry(4000, 37, 37, false);
    let mut archive = ArchivedFits::new(31);
    bootstrap(&mut archive, &newest);
    archive.advance(TuneFlag::Vertical, 31);
    let call = request(&mut archive, 4.0);
    let original = call.1.clone();
    drop(call);
    tick_without_request(&mut archive, 5.0);
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("connection closed"));
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.source_time_ms,
        6000
    );
    tick_without_request(&mut archive, 6.0);
    let call = request(&mut archive, 7.0);
    assert_eq!(call.1, original);
    send(call, list(std::slice::from_ref(&older), None), None);
    send_fit(request(&mut archive, 8.0), older);
    tick_without_request(&mut archive, 9.0);
    assert!(archive.message.is_none());
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.source_time_ms,
        4000
    );

    let mut old_server = ArchivedFits::new(31);
    send(
        request(&mut old_server, 10.0),
        json!({"status":"ok","entries":[]}),
        None,
    );
    tick_without_request(&mut old_server, 11.0);
    assert!(old_server
        .message
        .as_deref()
        .unwrap()
        .contains("did not return an archived-fit catalog"));
    assert!(old_server.selection.is_none());
}

fn draw(t: &mut TuneState, pixels: bool, ui: &mut Ui) -> (String, usize) {
    let _tier = crate::test_env::tier(pixels);
    let _drawing = crate::test_env::drawing();
    let mut terminal = Terminal::new(TestBackend::new(80, 28)).unwrap();
    ui.hits.clear();
    tui_gfx::begin_frame();
    terminal
        .draw(|frame| render_recent(t, ui, frame, Rect::new(0, 0, 80, 28), 4.0))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text = (0..28)
        .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    (text, tui_gfx::frame_images().len())
}

fn click(t: &mut TuneState, ui: &Ui, screen: &str, button: &str) {
    let (row, col) = screen
        .lines()
        .enumerate()
        .find_map(|(row, line)| line.find(button).map(|col| (row, width_of(&line[..col]))))
        .unwrap_or_else(|| panic!("missing {button}\n{screen}"));
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row: row as u16,
        modifiers: KeyModifiers::NONE,
    };
    let Some(TuneAction::RecentControl(control)) = t.recent_mouse_action(&mouse, ui) else {
        panic!("{button} has no click action\n{screen}");
    };
    t.recent.control(control);
}

#[test]
fn position_mode_selects_the_same_archive_and_shows_its_own_quality_in_both_tiers() {
    let mut t = TuneState::default();
    let mut ui = Ui::default();
    t.recent.enter();
    press(&mut t, KeyCode::Char('2'));
    press(&mut t, KeyCode::Char('k'));
    press(&mut t, KeyCode::Char('i'));
    assert!(t.recent.archived.is_none());
    press(&mut t, KeyCode::Char('a'));
    let beam = entry(6000, 37, 35, true);
    let position = position_entry(6000, 34, 30);
    bootstrap(archive(&mut t), &beam);

    let (screen, _) = draw(&mut t, false, &mut ui);
    assert!(screen.contains("Beam verified") && screen.contains("Refit (r)"));
    click(&mut t, &ui, &screen, "Position only");
    let exact_shot = request(archive(&mut t), 4.0);
    assert_current(&exact_shot, FitMode::PositionOnly, &beam["id"]);
    let (loading, _) = draw(&mut t, false, &mut ui);
    assert!(loading.contains("Selected archive") && loading.contains("spill_6000"));
    assert!(!loading.contains("retained numeric intensity prefix"));

    let (meta, mut plot) = fit_response(position.clone(), Some(FitMode::PositionOnly));
    plot["H"]["position_quality_reasons"]["low_spatial_overlap"] = json!(2);
    plot["H"]["position_quality_reasons"]["ambiguous_spatial_phase"] = json!(1);
    plot["H"]["position_quality_reasons"]["band_edge"] = json!(0);
    send(exact_shot, meta, Some(plot));
    tick_without_request(archive(&mut t), 5.0);
    for pixels in [false, true] {
        let (screen, images) = draw(&mut t, pixels, &mut ui);
        for expected in [
            "Exploratory position fits · beam unverified",
            "Position only · 1970",
            "H 34/37 fits · 3 position quality rejects",
            "H weak peak (3)",
            "low spatial overlap (2)",
            "ambiguous spatial phase (1)",
            "V 30/37 fits · 7 position quality rejects",
            "V low BPM support (7)",
            "H Q vs stored turn",
            "V Q vs stored turn",
            "V ≥31/37 (v)",
        ] {
            assert!(screen.contains(expected), "missing {expected}\n{screen}");
        }
        assert!(!screen.contains("Refit (r)") && !screen.contains("position fit rejected"));
        assert!(!screen.contains("band edge (0)"));
        assert_eq!(images, if pixels { 2 } else { 0 });
    }
    press(&mut t, KeyCode::Char('r'));
    assert!(t.recent.edit.is_none());
    press(&mut t, KeyCode::Char('i'));
    let return_to_beam = request(archive(&mut t), 6.0);
    assert_current(&return_to_beam, FitMode::BeamVerified, &beam["id"]);
    let (meta, plot) = fit_response(beam, Some(FitMode::BeamVerified));
    send(return_to_beam, meta, Some(plot));
    tick_without_request(archive(&mut t), 7.0);
    assert!(archive(&mut t).can_refit());
    assert_eq!(
        archive(&mut t).selection.as_ref().unwrap().entry.v_accepted,
        35
    );
}

#[test]
fn position_paging_uses_the_active_31_or_30_cutoff_and_reconnects_at_the_same_cursor() {
    let minimum_31 = position_entry(6000, 35, 31);
    let minimum_30 = position_entry(5000, 36, 30);
    let both = position_entry(4000, 37, 37);
    let mut archive = ArchivedFits::new(31);
    archive.set_mode(FitMode::PositionOnly, 31);
    let first = request(&mut archive, 1.0);
    assert_eq!(
        first.1,
        json!({"kind":"archived_tune","fit_mode":"position_only",
        "filter":"vertical","vertical_minimum":31,"limit":25})
    );
    send(
        first,
        list_mode(
            FitMode::PositionOnly,
            std::slice::from_ref(&minimum_31),
            Some(cursor(&minimum_31)),
        ),
        None,
    );
    send_fit(request(&mut archive, 2.0), minimum_31.clone());
    tick_without_request(&mut archive, 3.0);
    archive.advance(TuneFlag::Vertical, 31);
    let excluded = request(&mut archive, 4.0);
    assert_eq!(excluded.1["before"], cursor(&minimum_31));
    send(
        excluded,
        list_mode(
            FitMode::PositionOnly,
            std::slice::from_ref(&minimum_30),
            None,
        ),
        None,
    );
    tick_without_request(&mut archive, 5.0);
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("invalid or nonadvancing entry"));

    archive.advance(TuneFlag::Vertical, 30);
    let disconnected = request(&mut archive, 6.0);
    let expected = disconnected.1.clone();
    assert_eq!(expected["vertical_minimum"], 30);
    assert_eq!(expected["before"], cursor(&minimum_31));
    drop(disconnected);
    tick_without_request(&mut archive, 7.0);
    assert_eq!(archive.selection.as_ref().unwrap().entry.v_accepted, 31);
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("connection closed"));
    let retry = request(&mut archive, 9.0);
    assert_eq!(retry.1, expected);
    send(
        retry,
        list_mode(
            FitMode::PositionOnly,
            std::slice::from_ref(&minimum_30),
            None,
        ),
        None,
    );
    send_fit(request(&mut archive, 10.0), minimum_30.clone());
    tick_without_request(&mut archive, 11.0);
    assert_eq!(archive.selection.as_ref().unwrap().entry.v_accepted, 30);

    archive.advance(TuneFlag::Both, 30);
    let older = request(&mut archive, 12.0);
    assert_eq!(older.1["filter"], "both");
    assert_eq!(older.1["fit_mode"], "position_only");
    assert_eq!(older.1["before"], cursor(&minimum_30));
    send(
        older,
        list_mode(FitMode::PositionOnly, std::slice::from_ref(&both), None),
        None,
    );
    send_fit(request(&mut archive, 13.0), both);
    tick_without_request(&mut archive, 14.0);
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.source_time_ms,
        4000
    );
}

#[test]
fn an_unavailable_alternate_keeps_its_anchor_while_old_mode_replies_are_discarded() {
    let beam = entry(6000, 35, 31, true);
    let position = position_entry(6000, 37, 37);
    let mut archive = ArchivedFits::new(31);
    bootstrap(&mut archive, &beam);
    archive.advance(TuneFlag::Vertical, 31);
    let stale_page = request(&mut archive, 4.0);
    archive.set_mode(FitMode::PositionOnly, 31);
    send(stale_page, list(&[entry(5000, 37, 37, true)], None), None);
    let probe = request(&mut archive, 5.0);
    assert_current(&probe, FitMode::PositionOnly, &beam["id"]);
    send(
        probe,
        json!({"status":"unavailable", "fit_mode":"position_only", "message":"no position result"}),
        None,
    );
    tick_without_request(&mut archive, 6.0);
    assert!(archive.selection.is_none());
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("unavailable for this archive"));
    assert_eq!(json!(archive.anchor()), cursor(&beam));

    // Paging starts strictly before the pinned archive even though its alternate did not load.
    archive.advance(TuneFlag::Vertical, 31);
    let page = request(&mut archive, 7.0);
    assert_eq!(page.1["before"], cursor(&beam));
    archive.set_mode(FitMode::BeamVerified, 31);
    send(
        page,
        list_mode(FitMode::PositionOnly, &[position_entry(5000, 37, 37)], None),
        None,
    );
    let older_beam = request(&mut archive, 8.0);
    assert_current(&older_beam, FitMode::BeamVerified, &beam["id"]);
    archive.set_mode(FitMode::PositionOnly, 31);
    let (meta, result) = fit_response(beam.clone(), Some(FitMode::BeamVerified));
    send(older_beam, meta, Some(result));
    let last = request(&mut archive, 9.0);
    assert_current(&last, FitMode::PositionOnly, &beam["id"]);
    assert!(archive.selection.is_none());
    let (meta, result) = fit_response(position, Some(FitMode::PositionOnly));
    send(last, meta, Some(result));
    tick_without_request(&mut archive, 10.0);
    assert_eq!(
        archive.selection.as_ref().unwrap().entry.evidence,
        POSITION_EVIDENCE
    );
}

#[test]
fn legacy_beam_replies_remain_usable_and_cannot_become_position_results() {
    let entry = entry(6000, 35, 31, true);
    let mut archive = ArchivedFits::new(31);
    let mut legacy_list = list(std::slice::from_ref(&entry), None);
    legacy_list.as_object_mut().unwrap().remove("fit_mode");
    let mut position_before_bootstrap = ArchivedFits::new(31);
    position_before_bootstrap.set_mode(FitMode::PositionOnly, 31);
    send(
        request(&mut position_before_bootstrap, 1.0),
        legacy_list.clone(),
        None,
    );
    tick_without_request(&mut position_before_bootstrap, 2.0);
    assert!(position_before_bootstrap.selection.is_none());
    assert_eq!(
        position_before_bootstrap.message.as_deref(),
        Some(POSITION_UNSUPPORTED)
    );
    send(request(&mut archive, 1.0), legacy_list, None);
    let (meta, result) = fit_response(entry.clone(), None);
    send(request(&mut archive, 2.0), meta, Some(result));
    tick_without_request(&mut archive, 3.0);
    let selected = archive.selection.as_mut().unwrap();
    selected.private = Some((150.0, selected.indexed.clone()));
    archive.set_mode(FitMode::PositionOnly, 31);
    tick_without_request(&mut archive, 4.0);
    assert_eq!(archive.mode, FitMode::BeamVerified);
    assert_eq!(archive.message.as_deref(), Some(POSITION_UNSUPPORTED));
    assert!(archive
        .selection
        .as_ref()
        .unwrap()
        .private_threshold()
        .is_none());

    let mut previously_supported = ArchivedFits::new(31);
    bootstrap(&mut previously_supported, &entry);
    previously_supported.set_mode(FitMode::PositionOnly, 31);
    let (meta, result) = fit_response(entry, None);
    send(request(&mut previously_supported, 4.0), meta, Some(result));
    tick_without_request(&mut previously_supported, 5.0);
    assert_eq!(previously_supported.mode, FitMode::BeamVerified);
    assert_eq!(
        previously_supported.message.as_deref(),
        Some(POSITION_UNSUPPORTED)
    );
    assert_eq!(
        previously_supported.selection.unwrap().entry.evidence,
        "retained_numeric_prefix"
    );
}

#[test]
fn a_same_shot_reply_must_confirm_mode_identity_counts_and_position_reasons() {
    let beam = entry(6000, 35, 31, true);
    let position = position_entry(6000, 34, 30);
    let (valid_meta, valid_plot) = fit_response(position, Some(FitMode::PositionOnly));
    let cases = [
        ("fit_mode", json!("beam_verified"), "did not confirm"),
        ("source_time_ms", json!(5000), "changed while loading"),
        ("h_accepted", json!(33), "counts did not match"),
    ];
    for (field, payload, message) in cases {
        let mut archive = ArchivedFits::new(31);
        bootstrap(&mut archive, &beam);
        archive.set_mode(FitMode::PositionOnly, 31);
        let mut meta = valid_meta.clone();
        meta[field] = payload;
        send(request(&mut archive, 4.0), meta, Some(valid_plot.clone()));
        tick_without_request(&mut archive, 5.0);
        assert!(archive.selection.is_none());
        assert!(archive.message.as_deref().unwrap().contains(message));
    }
    let mut archive = ArchivedFits::new(31);
    bootstrap(&mut archive, &beam);
    archive.set_mode(FitMode::PositionOnly, 31);
    let mut plot = valid_plot;
    plot["V"]["position_quality_reasons"] = json!({"low_bpm_support":6});
    send(request(&mut archive, 4.0), valid_meta, Some(plot));
    tick_without_request(&mut archive, 5.0);
    assert!(archive.selection.is_none());
    assert!(archive
        .message
        .as_deref()
        .unwrap()
        .contains("rejection counts"));
}

#[test]
fn renders_archived_fits_in_both_tiers_and_restores_indexed_and_rolling_results() {
    let mut t = TuneState::default();
    let mut ui = Ui::default();
    t.recent.enter();
    press(&mut t, KeyCode::Char('2'));
    press(&mut t, KeyCode::Char('k'));
    let source = entry(1000, 37, 37, false);
    let rolling = json!({"revision":"rolling","bpms":{"H":[],"V":[]},
        "shots":[plot(&source, 37, 37, 0.63),plot(&entry(2000, 37, 37, false), 37, 37, 0.66)]});
    t.recent
        .receive(&reply(json!({"status":"ok"}), Some(rolling)))
        .unwrap();
    press(&mut t, KeyCode::Left);
    press(&mut t, KeyCode::Char('p'));
    let (rolling_screen, _) = draw(&mut t, false, &mut ui);
    click(&mut t, &ui, &rolling_screen, "Archived fits (a)");

    let selected = entry(6000, 35, 33, true);
    bootstrap(archive(&mut t), &selected);
    for pixels in [false, true] {
        let (screen, images) = draw(&mut t, pixels, &mut ui);
        for expected in [
            "Archived fits · Turns 2–1000",
            "81/85 indexed · 12 with evidence gaps",
            "retained numeric intensity prefix",
            "H 35/37 fits · 2 quality rejects",
            "H weak peak (2)",
            "V 33/37 fits · 4 beam gaps",
            "V paired intensity unavailable (4)",
            "H Q vs stored turn",
            "V Q vs stored turn",
            "Live (End)",
            "Refit (r)",
        ] {
            assert!(screen.contains(expected), "missing {expected}\n{screen}");
        }
        assert_eq!(images, if pixels { 2 } else { 0 });
        if !pixels {
            assert!(screen
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)));
        }
    }

    let (screen, _) = draw(&mut t, false, &mut ui);
    click(&mut t, &ui, &screen, "Refit (r)");
    t.recent.edit.as_mut().unwrap().insert("-3.4");
    press(&mut t, KeyCode::Enter);
    assert!(t.recent.edit.as_ref().unwrap().invalid);
    press(&mut t, KeyCode::Esc);
    press(&mut t, KeyCode::Char('r'));
    t.recent.edit.as_mut().unwrap().insert("1.25e2");
    press(&mut t, KeyCode::Enter);
    let start = request(archive(&mut t), 4.0);
    assert_eq!(start.0, rpc::REPLAY);
    assert_eq!(
        start.1,
        json!({"kind":"archived_tune", "id":selected["id"],
        "revision":selected["revision"],"threshold":125.0})
    );
    send(start, json!({"status":"pending","token":"abc"}), None);
    tick_without_request(archive(&mut t), 5.0);
    let poll = request(archive(&mut t), 6.0);
    assert_eq!((poll.0, &poll.1), (rpc::POLL, &json!({"token":"abc"})));
    send(
        poll,
        json!({"status":"ok","token":"abc"}),
        Some(plot(&selected, 22, 18, 0.60)),
    );
    tick_without_request(archive(&mut t), 7.0);
    let (private, _) = draw(&mut t, true, &mut ui);
    assert!(
        private.contains("Private refit · 125 counts") && private.contains("V 18/37 fits"),
        "{private}"
    );
    click(&mut t, &ui, &private, "Indexed (o)");
    let (indexed, _) = draw(&mut t, true, &mut ui);
    assert!(indexed.contains("V 33/37 fits"), "{indexed}");

    // Restoring while a private result is in flight discards its late reply.
    press(&mut t, KeyCode::Char('r'));
    t.recent.edit.as_mut().unwrap().insert("100");
    press(&mut t, KeyCode::Enter);
    let start = request(archive(&mut t), 8.0);
    send(start, json!({"status":"pending","token":"def"}), None);
    tick_without_request(archive(&mut t), 9.0);
    let poll = request(archive(&mut t), 10.0);
    press(&mut t, KeyCode::Char('o'));
    send(
        poll,
        json!({"status":"ok","token":"def"}),
        Some(plot(&selected, 22, 18, 0.60)),
    );
    tick_without_request(archive(&mut t), 11.0);
    assert!(archive(&mut t)
        .selection
        .as_ref()
        .unwrap()
        .private_threshold()
        .is_none());

    press(&mut t, KeyCode::Char('v'));
    let stale = request(archive(&mut t), 12.0);
    press(&mut t, KeyCode::End);
    assert!(stale.2.send(Ok(reply(list(&[], None), None))).is_err());
    assert!(t.recent.archived.is_none());
    assert!(t.recent.paused());
    assert_eq!(t.recent.selected_index(), Some(0));
    assert_eq!(t.recent.visible().unwrap().revision, "rolling");

    press(&mut t, KeyCode::Char('a'));
    bootstrap(archive(&mut t), &entry(5000, 36, 31, false));
    let (gate, _) = draw(&mut t, false, &mut ui);
    assert!(gate.contains("Evidence · archive beam gate"), "{gate}");
    assert!(gate.contains("Private refit requires retained numeric intensity"));
    assert!(!gate.contains("Refit (r)"));
    press(&mut t, KeyCode::Char('r'));
    assert!(t.recent.edit.is_none());
    click(&mut t, &ui, &gate, "Live (End)");
    assert!(t.recent.archived.is_none() && t.recent.paused());
}
