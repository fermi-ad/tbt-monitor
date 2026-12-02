use super::*;

#[test]
fn result_identity_advances_for_identical_values_on_a_new_spill() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = TuneState::default();
    t.tick(&feed, 100.2, true);
    assert_eq!(t.result_updates, 1);
    ingest(&mut feed, "RESULT", result(2), 101.0);
    t.tick(&feed, 101.0, true);
    assert_eq!(t.result_updates, 2);
    assert_eq!(t.result.as_ref().unwrap().generation, 2);
    ingest(&mut feed, "RESULT", result(2), 102.0);
    t.tick(&feed, 102.0, true);
    assert_eq!(t.result_updates, 2);
    assert!(t.result.as_ref().unwrap().planes["H"].windows[1]
        .q
        .is_none());
}

#[test]
fn freshness_tracks_source_age_heartbeat_and_disconnect_without_mutating_result() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = TuneState::default();
    t.tick(&feed, 100.2, true);
    assert_eq!(t.freshness(&feed, 100.2), "LIVE");
    assert_eq!(t.freshness(&feed, 107.0), "SERVER SILENT");
    assert_eq!(t.freshness(&feed, 131.0), "STALE SOURCE");
    assert_eq!(t.result.as_ref().unwrap().planes["H"].q, Some(0.65));
    feed.ingest(&pv("RESULT"), PvStatus::Disconnected, None, 101.0);
    assert_eq!(t.freshness(&feed, 101.0), "DISCONNECTED");
}

#[test]
fn both_planes_settings_and_confirmations_render_at_supported_sizes() {
    let r = Registry::spawn();
    for has_data in [false, true] {
        let mut d = DringDashboard::new(&r);
        d.state.show_view(View::Tune, &r);
        d.state.now = 100.2;
        if has_data {
            live(&mut d.state.feed);
            d.state.tune.tick(&d.state.feed, 100.2, true);
        }
        for (w, h) in [(20, 5), (40, 10), (80, 24), (120, 40), (240, 70)] {
            for mode in [Planes::X, Planes::Y, Planes::Both] {
                d.state.tune.set_planes(mode);
                draw(&mut d, w, h);
                d.state.tune.open_settings();
                draw(&mut d, w, h);
                d.state.tune.confirming = true;
                draw(&mut d, w, h);
                d.state.tune.confirming = false;
                d.state.tune.editor.open = false;
                d.state.tune.details_open = true;
                draw(&mut d, w, h);
                d.state.tune.details_open = false;
            }
        }
        if has_data {
            d.state.tune.set_planes(Planes::Both);
            let text = draw(&mut d, 120, 40);
            assert!(text.contains("Tune trajectory"));
            assert!(text.contains("Power spectrum"));
            assert!(text.contains("HP101"));
            assert!(text.contains("VP102"));
            assert_eq!(d.state.tune.trajectory_plot.x_now(), [384.0, 896.0]);
            d.state.tune.set_planes(Planes::X);
            let text = draw(&mut d, 120, 40);
            assert!(text.contains("HP101"));
            assert!(!text.contains("VP102"));
        }
    }
}

#[test]
fn server_error_future_clock_and_missing_source_suppress_old_numeric_result() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = TuneState::default();
    t.tick(&feed, 100.2, true);
    for (state, label) in [(4, "SERVER ERROR"), (5, "NO SOURCE")] {
        feed.ingest(
            &pv("STATE"),
            PvStatus::Connected,
            Some(PvValue::Long(state)),
            100.3,
        );
        assert_eq!(t.freshness(&feed, 100.3), label);
        assert_eq!(t.current_q("H", &feed, 100.3), None);
    }
    feed.ingest(
        &pv("STATE"),
        PvStatus::Connected,
        Some(PvValue::Long(1)),
        100.3,
    );
    let mut future = result(2);
    future.source_time_ms = 100500;
    ingest(&mut feed, "RESULT", future, 100.3);
    t.tick(&feed, 100.3, true);
    assert_eq!(t.freshness(&feed, 100.3), "FUTURE SOURCE");
    assert_eq!(t.current_q("H", &feed, 100.3), None);
    assert_eq!(t.result.as_ref().unwrap().planes["H"].q, Some(0.65));
}

#[test]
fn accepted_revision_change_labels_reanalysis_and_suppresses_operational_q() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = editor_ready(&mut feed);
    assert_eq!(t.current_q("H", &feed, 100.2), Some(0.65));
    ingest(
        &mut feed,
        "SPEC",
        AcceptedSpec {
            revision: 8,
            spec: spec(),
        },
        100.3,
    );
    t.tick(&feed, 100.3, true);
    assert_eq!(t.freshness(&feed, 100.3), "REANALYZING");
    assert_eq!(t.current_q("H", &feed, 100.3), None);
    let mut next = result(2);
    next.configuration_revision = 8;
    ingest(&mut feed, "RESULT", next, 100.4);
    t.tick(&feed, 100.4, true);
    assert_eq!(t.current_q("H", &feed, 100.4), Some(0.65));
}

#[test]
fn synthetic_diagnostics_honor_override_and_always_show_the_badge() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    d.state.now = 100.2;
    live(&mut d.state.feed);
    for allow in [false, true] {
        let mut synthetic = result(2 + u64::from(allow));
        synthetic.synthetic = true;
        synthetic.effective_spec["quality"]["suppress_synthetic"] = json!(!allow);
        ingest(&mut d.state.feed, "RESULT", synthetic, 100.2);
        d.state.tune.tick(&d.state.feed, 100.2, true);
        assert_eq!(
            d.state.tune.current_q("H", &d.state.feed, 100.2),
            if allow { Some(0.65) } else { None }
        );
        assert!(draw(&mut d, 120, 40).contains("SYNTHETIC"));
    }
}

#[test]
fn selecting_a_window_in_both_planes_works_when_one_plane_is_unavailable() {
    let mut t = TuneState::default();
    let mut r = result(1);
    r.planes.get_mut("H").unwrap().windows.clear();
    let mut feed = Feed::new();
    ingest(&mut feed, "RESULT", r, 100.2);
    t.tick(&feed, 100.2, true);
    t.select_center(895.0);
    assert_eq!(t.window, 2);
    assert_eq!(t.window_count(), 3);
}
