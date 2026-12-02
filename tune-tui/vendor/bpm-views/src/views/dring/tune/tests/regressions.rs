use super::*;
use crate::views::dring::tune::render::trajectory_points;

#[test]
fn both_planes_navigate_actual_center_turns_even_on_different_grids() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    d.state.now = 100.2;
    live(&mut d.state.feed);
    let mut r = result(3);
    r.planes.get_mut("H").unwrap().windows.remove(1);
    let v = &mut r.planes.get_mut("V").unwrap().windows;
    v.remove(0);
    let mut last = v.last().unwrap().clone();
    last.start_turn += 256;
    last.center_turn += 256;
    last.end_turn_exclusive += 256;
    v.push(last);
    ingest(&mut d.state.feed, "RESULT", r, 100.2);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    assert_eq!(d.state.tune.centers, [384, 640, 896, 1152]);
    d.state.tune.select_center(632.0);
    let text = draw(&mut d, 120, 40);
    assert!(text.contains("X · no window at turn 640"), "{text}");
    assert!(text.contains("Y w2 · low_confidence"), "{text}");
    assert_eq!(d.state.tune.trajectory_plot.x_now(), [384.0, 1152.0]);
    assert_eq!(d.state.tune.spectrum_plot.x_now(), [0.70, 0.72]);
    d.state.tune.details_open = true;
    let details = draw(&mut d, 120, 40);
    assert!(details.contains("No window at turn 640"));
    assert!(details.contains("Window 2: [384,896) center 640"));
    d.state.tune.details_open = false;
    d.state.tune.step_window(1);
    assert_eq!(d.state.tune.selected_center(), Some(896));
    d.state.tune.set_planes(Planes::X);
    assert_eq!(d.state.tune.selected_center(), Some(896));
    assert_eq!(
        d.state.tune.window, 1,
        "the X index differs at the same center"
    );
}

#[test]
fn rejected_window_and_plane_values_do_not_become_operational_tunes() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut r = result(2);
    let h = r.planes.get_mut("H").unwrap();
    h.windows[1].q = Some(0.65);
    h.state = "suppressed".into();
    let (centers, values) = trajectory_points(h);
    assert_eq!(centers, [384.0, 640.0, 896.0]);
    assert!(values[0].is_finite() && values[1].is_nan() && values[2].is_finite());
    ingest(&mut feed, "RESULT", r, 100.2);
    let mut t = TuneState::default();
    t.tick(&feed, 100.2, true);
    assert_eq!(t.current_q("H", &feed, 100.2), None);
    assert_eq!(t.current_q("V", &feed, 100.2), Some(0.71));
}

#[test]
fn held_invalid_and_stale_measurements_label_both_plots_and_scrolled_details() {
    let registry = Registry::spawn();
    let mut d = DringDashboard::new(&registry);
    d.state.show_view(View::Tune, &registry);
    live(&mut d.state.feed);
    d.state.tune.tick(&d.state.feed, 100.2, true);
    for (label, at, read) in [
        ("STALE SOURCE", 131.0, true),
        ("HELD RESULT", 100.2, false),
        ("INVALID RESULT", 100.3, true),
    ] {
        d.state.now = at;
        if label == "INVALID RESULT" {
            ingest(
                &mut d.state.feed,
                "RESULT",
                json!({"schema_version": 99}),
                at,
            );
        }
        d.state.tune.tick(&d.state.feed, at, read);
        let text = draw(&mut d, 120, 40);
        for title in ["Tune trajectory", "Power spectrum"] {
            let row = text.lines().find(|row| row.contains(title)).unwrap();
            assert!(row.contains(label) && row.contains("HISTORICAL"), "{row}");
        }
        assert_eq!(d.state.tune.current_q("H", &d.state.feed, at), None);
        assert_eq!(d.state.tune.result.as_ref().unwrap().generation, 1);
        d.state.tune.details_open = true;
        d.state.tune.details_scroll = usize::MAX;
        let details = draw(&mut d, 80, 24);
        assert!(
            details
                .lines()
                .any(|l| l.contains(label) && l.contains("HISTORICAL")),
            "{details}"
        );
        d.state.tune.details_open = false;
    }
}

#[test]
fn dirty_draft_survives_a_reopened_settings_subscription_and_a_restored_revision() {
    for revision in [7, 8] {
        let mut feed = Feed::new();
        live(&mut feed);
        let mut t = editor_ready(&mut feed);
        t.editor.staged.as_mut().unwrap()["planes"]["H"]["n"] = json!(6);
        t.editor.open = false;
        t.reset_settings_monitors();
        assert!(t.accepted.is_none() && t.defaults.is_none() && t.schema.is_none());
        t.open_settings();
        let mut new_feed = Feed::new();
        let mut outside = spec();
        outside["planes"]["V"]["n"] = json!(10);
        ingest(
            &mut new_feed,
            "SPEC",
            AcceptedSpec {
                revision,
                spec: outside.clone(),
            },
            101.0,
        );
        assert_eq!(feed.seq(&pv("SPEC")), new_feed.seq(&pv("SPEC")));
        t.tick(&new_feed, 101.0, true);
        assert!(
            t.conflict(),
            "the original revision and payload both identify the edit base"
        );
        assert_eq!(t.editor.staged.as_ref().unwrap()["planes"]["H"]["n"], 6);
        assert!(t.can_apply(&new_feed).unwrap_err().contains("conflict"));
        t.reset_defaults();
        assert!(t.conflict());
        t.reload();
        assert_eq!(t.editor.base_revision, Some(revision));
        assert_eq!(t.editor.staged, Some(outside));
    }
}

#[test]
fn a_known_new_revision_gates_old_results_after_closing_and_a_newer_result_releases_it() {
    let mut feed = Feed::new();
    live(&mut feed);
    let mut t = editor_ready(&mut feed);
    ingest(
        &mut feed,
        "SPEC",
        AcceptedSpec {
            revision: 8,
            spec: spec(),
        },
        100.2,
    );
    t.tick(&feed, 100.2, true);
    t.editor.open = false;
    t.reset_settings_monitors();
    assert_eq!(t.freshness(&feed, 100.2), "REANALYZING");
    let mut next = result(2);
    next.configuration_revision = 9;
    ingest(&mut feed, "RESULT", next, 100.3);
    t.tick(&feed, 100.3, true);
    assert_eq!(t.current_q("H", &feed, 100.3), Some(0.65));
    t.reset_result_monitor();
    let mut next_feed = Feed::new();
    live(&mut next_feed);
    t.tick(&next_feed, 100.3, true);
    // A reconnect can repeat an older acquisition. Keep the newer capture
    // and label it recorded until a genuinely newer live acquisition arrives.
    assert_eq!(t.result.as_ref().unwrap().configuration_revision, 9);
    assert_eq!(t.browser.recent.entries().len(), 2);
    assert_eq!(t.current_q("H", &next_feed, 100.3), None);
    assert_eq!(t.readout_name(&next_feed, 100.3), "Recorded Q");
    let mut restarted = result(3);
    restarted.source_time_ms = 100200;
    restarted.processed_at_ms = 100250;
    ingest(&mut next_feed, "RESULT", restarted, 100.3);
    t.tick(&next_feed, 100.3, true);
    // A fresh monitor no longer knows the previous server's accepted
    // revision, so a new acquisition can legitimately restart at r7.
    assert_eq!(t.result.as_ref().unwrap().configuration_revision, 7);
    assert_eq!(t.current_q("H", &next_feed, 100.3), Some(0.65));
}
