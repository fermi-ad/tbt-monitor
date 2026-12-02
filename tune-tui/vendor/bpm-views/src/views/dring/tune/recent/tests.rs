use super::*;
use crate::views::dring::{state::View as DringView, DringDashboard};
use crossterm::event::{Event, KeyModifiers};
use epics_client::data::{Scalar, ScalarType};
use pv_registry::Registry;

fn reply(status: &str, snapshot: Value) -> PvData {
    let text = |v: String| PvData::Scalar(ScalarType::Str, Scalar::Text(v));
    PvData::Struct {
        id: "query_reply".into(),
        fields: vec![
            (
                "meta_json".into(),
                text(json!({"version":1,"status":status}).to_string()),
            ),
            ("result_json".into(), text(snapshot.to_string())),
        ],
    }
}

fn shot(n: u64) -> Value {
    let h = json!({"delta":0.008,"early":0.650,"late":0.658,"trajectory":[],"orbit":[1.0]});
    let v = json!({"delta":null,"early":0.7,"late":null,"trajectory":[],"orbit":[null]});
    json!({"id":format!("shot-{n}"),"source_time_ms":1000*n,"orbit_evidence":"archive_gate","H":h,"V":v})
}

fn snapshot(revision: &str, shots: Vec<Value>) -> Value {
    json!({"revision":revision,"bpms":{"H":["HP101"],"V":["VP204"]},"shots":shots})
}

#[test]
fn local_replay_checks_the_exact_projection_before_replacing_held_gaps() {
    let mut r = Recent {
        local_replay: true,
        ..Recent::default()
    };
    r.enter();
    let mut page = snapshot("saved", vec![shot(11), shot(12)]);
    page["shots"][0]["H"]["orbit_counts"] = json!([1]);
    assert!(r.receive_page(&page.to_string()).is_err());
    page["query"] = json!({"limit":20, "start_turn":2, "end_turn":465});
    r.receive_page(&page.to_string()).unwrap();
    r.control(Control::Select(0));
    r.control(Control::Pause);
    r.control(Control::Range(TurnRange {
        start: 900,
        end: 900,
    }));

    // These counts would also fit a one-turn slice. Only the echoed request
    // distinguishes a stale range or a reply for a different paused cohort.
    for (limit, start, end) in [(200, 899, 899), (20, 900, 900)] {
        page["query"] = json!({"limit":limit, "start_turn":start, "end_turn":end});
        assert!(r.receive_page(&page.to_string()).is_err());
        assert!(r.visible().unwrap().shots[0]
            .h
            .orbit
            .iter()
            .all(Option::is_none));
    }
    page["query"] = json!({"limit":200, "start_turn":900, "end_turn":900});
    page["shots"][0]["H"]["orbit"] = json!([9.0]);
    r.receive_page(&page.to_string()).unwrap();
    let shown = r.visible().unwrap();
    assert_eq!(shown.shots[r.selected_index().unwrap()].id, "shot-11");
    assert!(shown.shots[0].h.orbit.contains(&Some(9.0)));
    assert!(shown.shots[0].v.orbit.iter().all(Option::is_none));
}

#[test]
fn pausing_during_a_slice_read_holds_the_ids_and_fills_the_matching_orbits() {
    let mut r = Recent::default();
    r.receive_page(&snapshot("first", vec![shot(11), shot(12)]).to_string())
        .unwrap();
    r.control(Control::Select(0));
    let turn = TurnRange {
        start: 900,
        end: 900,
    };
    r.control(Control::Range(turn));
    r.control(Control::Pause);
    r.control(Control::Range(TurnRange::STANDARD));
    r.control(Control::Range(turn));
    assert_eq!(r.query_limit(), 200);
    assert!(r.visible().unwrap().shots[0]
        .h
        .orbit
        .iter()
        .all(Option::is_none));

    let mut matching = shot(11);
    matching["H"]["orbit"] = json!([9.0]);
    r.receive_page(&snapshot("new", vec![matching, shot(13)]).to_string())
        .unwrap();
    assert_eq!(r.held_orbit_missing, 1);
    let held = r.visible().unwrap();
    assert_eq!(held.shots[r.selected_index().unwrap()].id, "shot-11");
    assert!(held.shots[0].h.orbit.contains(&Some(9.0)));
    assert!(held.shots[1].h.orbit.iter().all(Option::is_none));
    r.control(Control::Range(TurnRange::STANDARD));
    r.control(Control::Range(turn));
    assert!(r.visible().unwrap().shots[0].h.orbit.contains(&Some(9.0)));
    assert_eq!(r.held_orbit_missing, 1);
}

#[test]
fn recent_holds_the_entire_series_through_eviction_and_updates_exact_id() {
    let mut r = Recent::default();
    r.enter();
    assert_eq!(
        r.request(),
        json!({"kind":"recent_injections","limit":20,"orbit":{"start":2,"end":465}})
    );
    let rows = vec![shot(11), shot(12), shot(13)];
    r.receive(&reply("ok", snapshot("series-A", rows))).unwrap();
    r.control(Control::Step(-1));
    assert_eq!(r.selected_index(), Some(1));
    r.control(Control::View(View::Orbit));
    let v = &r.visible().unwrap().shots[1].v.orbit;
    assert_eq!(v.len(), 60);
    assert!(v.iter().all(Option::is_none));
    r.control(Control::Pause);
    let mut late = shot(12);
    late["H"]["trajectory"] = json!([[2048.5, null], [2304.5, 0.659]]);
    r.receive(&reply(
        "ok",
        snapshot("series-B", vec![late, shot(13), shot(14)]),
    ))
    .unwrap();
    assert_eq!(r.visible().unwrap().revision, "series-A");
    assert!(r.visible().unwrap().shots[1].h.trajectory.is_empty());
    assert_eq!(r.request()["known_revision"], "series-B");
    r.control(Control::Live);
    let shown = r.visible().unwrap();
    assert_eq!(shown.shots.len(), 3);
    assert_eq!(shown.shots[0].id, "shot-12");
    assert_eq!(
        shown.shots[0].h.trajectory,
        [(2048.5, None), (2304.5, Some(0.659))]
    );
    assert_eq!(r.selected_index(), Some(2));
    r.receive(&reply("unchanged", Value::Null)).unwrap();
    assert_eq!(r.visible().unwrap().revision, "series-B");
}

#[test]
fn recent_recovers_from_disconnect_and_discards_replies_for_old_orbit_slice() {
    let registry = Registry::spawn_for("127.0.0.1:1".parse().unwrap());
    let mut r = Recent::default();
    r.enter();
    let (tx, rx) = crossbeam_channel::bounded(1);
    r.pending = Some(Pending {
        reply: rx,
        deadline: 15.0,
        settings_epoch: r.settings_epoch,
    });
    drop(tx);
    assert!(r.tick(&registry, 10.0));
    assert!(r.message.as_deref().unwrap().contains("offline"));
    assert!(r.pending.is_none());
    assert!(!r.tick(&registry, 11.9));
    r.tick(&registry, 12.0);
    assert!(r.pending.is_some());
    let (tx, rx) = crossbeam_channel::bounded(1);
    r.pending = Some(Pending {
        reply: rx,
        deadline: 25.0,
        settings_epoch: r.settings_epoch,
    });
    tx.send(Ok(reply("ok", snapshot("old", vec![shot(23)]))))
        .unwrap();
    r.control(Control::Range(TurnRange {
        start: 465,
        end: 465,
    }));
    r.tick(&registry, 13.0);
    assert!(r.visible().is_none());
    assert_eq!(r.request()["orbit"], json!({"start":465,"end":465}));
    assert!(r.request().get("known_revision").is_none());
    let (tx, rx) = crossbeam_channel::bounded(1);
    r.pending = Some(Pending {
        reply: rx,
        deadline: 26.0,
        settings_epoch: r.settings_epoch,
    });
    tx.send(Ok(reply("ok", snapshot("new", vec![shot(23)]))))
        .unwrap();
    assert!(r.tick(&registry, 14.0));
    assert_eq!(r.visible().unwrap().revision, "new");
    assert!(r.message.is_none());
}

#[test]
fn recent_does_not_replace_recorded_data_with_a_malformed_history() {
    let mut r = Recent::default();
    r.receive(&reply("ok", snapshot("good", vec![shot(11)])))
        .unwrap();
    let mut wrong = shot(13);
    wrong["V"]["orbit"] = json!([]);
    let mut bad_counts = shot(13);
    bad_counts["H"]["orbit_counts"] = json!([512]);
    let mut bad_fit = shot(13);
    bad_fit["H"]["early_trajectory"] = json!([{"turn_start_1":3,"turn_stop_1":130,"q":0.65}]);
    for invalid in [
        vec![shot(13), shot(12)],
        vec![shot(11), shot(11)],
        vec![wrong],
        vec![bad_counts],
        vec![bad_fit],
    ] {
        assert!(r.receive(&reply("ok", snapshot("bad", invalid))).is_err());
        assert_eq!(r.visible().unwrap().revision, "good");
    }
}

#[test]
fn recent_keyboard_routes_and_local_settings_work_on_the_operator_page() {
    let registry = Registry::spawn_for("127.0.0.1:1".parse().unwrap());
    let mut dashboard = DringDashboard::new(&registry);
    dashboard.state.show_view(DringView::Tune, &registry);
    let press = |d: &mut DringDashboard, k| {
        d.handle_event(&Event::Key(KeyEvent::new(k, KeyModifiers::NONE)), &registry);
    };
    use KeyCode::{Char, Enter, Esc};
    press(&mut dashboard, Char('j'));
    assert!(dashboard.state.tune.recent.open && dashboard.wants_text());
    assert_eq!(dashboard.state.tune.recent.range, TurnRange::STANDARD);
    assert!(dashboard.state.tune.recent.delta);
    press(&mut dashboard, Char('n'));
    dashboard.handle_event(&Event::Paste("201".into()), &registry);
    press(&mut dashboard, Enter);
    assert_eq!(dashboard.state.tune.recent.limit, 20);
    press(&mut dashboard, Esc);
    press(&mut dashboard, Char('n'));
    dashboard.handle_event(&Event::Paste("200".into()), &registry);
    press(&mut dashboard, Enter);
    assert_eq!(dashboard.state.tune.recent.limit, 200);
    press(&mut dashboard, Char('d'));
    assert!(!dashboard.state.tune.recent.delta);
    press(&mut dashboard, Char('2'));
    assert_eq!(dashboard.state.tune.recent.view, View::Trajectory);
    assert!(!dashboard.state.tune.recent.full_spill);
    press(&mut dashboard, Char('f'));
    assert!(dashboard.state.tune.recent.full_spill);
    press(&mut dashboard, Char('k'));
    assert!(!dashboard.state.tune.recent.full_spill);
    assert_eq!(dashboard.state.tune.recent.range, TurnRange::FIRST_1000);
    assert_eq!(
        dashboard.state.tune.recent.request()["orbit"],
        json!({"start":2,"end":1000})
    );
    press(&mut dashboard, Char('1'));
    assert_eq!(dashboard.state.tune.recent.range, TurnRange::FIRST_1000);
    press(&mut dashboard, Char('s'));
    assert_eq!(dashboard.state.tune.recent.range, TurnRange::STANDARD);
    press(&mut dashboard, Char('2'));
    press(&mut dashboard, Char('r'));
    dashboard.handle_event(&Event::Paste("20 1000".into()), &registry);
    press(&mut dashboard, Enter);
    assert_eq!(dashboard.state.tune.recent.view, View::Trajectory);
    assert_eq!(
        dashboard.state.tune.recent.range,
        TurnRange {
            start: 20,
            end: 1000
        }
    );
    press(&mut dashboard, Char('3'));
    assert_eq!(dashboard.state.tune.recent.view, View::Orbit);
    assert_eq!(
        dashboard.state.tune.recent.range,
        TurnRange {
            start: 20,
            end: 1000
        }
    );
    press(&mut dashboard, Esc);
    assert!(!dashboard.state.tune.recent.open);
    assert_eq!(dashboard.state.view, DringView::Tune);
    assert!(!dashboard.state.tune.editor.open);
    assert!(dashboard.state.tune.pending.is_none());
}

#[test]
fn narrow_terminals_keep_clickable_ranges_and_full_spill() {
    use crate::views::dring::ops::test_util::{click_at, draw, find_in};
    let registry = Registry::spawn_for("127.0.0.1:1".parse().unwrap());
    for width in [20, 46, 80] {
        let mut dashboard = DringDashboard::new(&registry);
        dashboard.state.show_view(DringView::Tune, &registry);
        dashboard.state.tune.recent.enter();
        dashboard
            .state
            .tune
            .recent
            .control(Control::View(View::Trajectory));
        let click = |d: &mut DringDashboard, needle: &str| {
            let rows = draw(d, width, 29);
            let point = (0..rows.len())
                .find_map(|y| find_in(&rows, y, needle))
                .unwrap_or_else(|| panic!("{needle} missing at {width} columns: {rows:?}"));
            click_at(d, &registry, point);
        };
        click(&mut dashboard, "Full spill");
        assert!(dashboard.state.tune.recent.full_spill);
        click(&mut dashboard, "2–1000 (k)");
        assert_eq!(dashboard.state.tune.recent.range, TurnRange::FIRST_1000);
        assert!(!dashboard.state.tune.recent.full_spill);
        click(&mut dashboard, "2–465 (s)");
        assert_eq!(dashboard.state.tune.recent.range, TurnRange::STANDARD);
        click(&mut dashboard, "Custom (r)");
        assert!(dashboard.state.tune.recent.edit.is_some());
    }
}

#[test]
fn selected_fit_windows_share_the_same_grid_at_any_range() {
    let range = |input| TurnRange::parse(input).unwrap();
    assert_eq!(range("2–465"), TurnRange::default());
    assert!(!range("2–512").is_standard());
    assert_eq!(range("1000").count(), 1);
    assert_eq!(range(" 2 - 1000 ").fits().count(), 37);
    assert_eq!(
        range("2 512").endpoints(),
        (Some(range("2 129")), Some(range("362 489")))
    );
    assert_eq!(
        range("2 465").endpoints(),
        (Some(range("2 129")), Some(range("338 465")))
    );
    assert_eq!(
        range("20 180").endpoints(),
        (Some(range("26 153")), Some(range("50 177")))
    );
    assert_eq!(range("2 129").endpoints(), (Some(range("2 129")), None));
    assert_eq!(range("2 128").endpoints(), (None, None));
    assert_eq!(range("1000").endpoints(), (None, None));
    for invalid in ["1 512", "512 2", "-2", "1001", "1000 1001", "2 6 9", "2–"] {
        assert!(TurnRange::parse(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn recent_paused_slice_changes_preserve_shots_tune_and_named_orbit_slots() {
    let mut r = Recent {
        limit: 2,
        ..Default::default()
    };
    r.enter();
    r.receive(&reply("ok", snapshot("early", vec![shot(11), shot(12)])))
        .unwrap();
    r.control(Control::Pause);
    r.control(Control::Select(0));
    r.control(Control::Range(TurnRange {
        start: 338,
        end: 465,
    }));
    assert_eq!(r.request()["limit"], 200);
    assert!(r
        .visible()
        .unwrap()
        .shots
        .iter()
        .all(|s| s.h.orbit.iter().all(Option::is_none)));
    // Capture 11 expired, 12's long tune arrived after the pause, and the
    // inventory is now wider. Later shots never replace a held one.
    let mut records = vec![shot(12), shot(13), shot(14)];
    for shot in &mut records {
        shot["H"]["trajectory"] = json!([[4097.5, 0.658]]);
        shot["H"]["orbit"] = json!([3.9, 1.5]);
        shot["H"]["orbit_counts"] = json!([128, 102]);
    }
    let mut late = snapshot("late-200", records);
    late["bpms"]["H"] = json!(["HP103", "HP101"]);
    r.receive(&reply("ok", late)).unwrap();
    let held = r.visible().unwrap();
    assert_eq!(held.shots.len(), 2);
    assert_eq!(held.shots[0].id, "shot-11");
    assert!(held.shots[0].h.orbit.iter().all(Option::is_none));
    assert_eq!(held.shots[1].id, "shot-12");
    let slot = |name| held.bpms.h.iter().position(|bpm| bpm == name).unwrap();
    let (hp101, hp103) = (slot("HP101"), slot("HP103"));
    let plane = &held.shots[1].h;
    assert_eq!(
        (plane.orbit[hp101], plane.orbit[hp103]),
        (Some(1.5), Some(3.9))
    );
    let counts = plane.orbit_counts.as_ref().unwrap();
    assert_eq!((counts[hp101], counts[hp103]), (102, 128));
    assert!(held.shots[1].h.trajectory.is_empty());
    assert_eq!(r.selected_index(), Some(0));
    assert_eq!(r.held_orbit_missing, 1);
    assert_eq!(r.request()["limit"], 2);
    assert!(r.request().get("known_revision").is_none());
    r.control(Control::Range(TurnRange::default()));
    assert_eq!(r.held_orbit_missing, 0);
    assert_eq!(r.visible().unwrap().shots[0].h.orbit[hp101], Some(1.0));
    r.control(Control::Range(TurnRange { start: 2, end: 2 }));
    r.control(Control::Live);
    assert!(!r.paused());
    assert_eq!(r.request()["limit"], 2);
    assert_eq!(r.request()["orbit"], json!({"start":2,"end":2}));
}

#[test]
fn recent_named_orbits_keep_physical_gaps_and_require_local_beam_evidence_for_hp201() {
    let mut rows = Vec::new();
    for (i, proof) in [
        "archive_gate",
        "unknown",
        "live_paired_intensity",
        "archive_paired_intensity",
    ]
    .iter()
    .enumerate()
    {
        let mut row = shot(i as u64 + 1);
        row["orbit_evidence"] = json!(proof);
        row["H"]["orbit"] = json!([13.0, 11.0, 12.0]);
        row["H"]["orbit_counts"] = json!([13, 11, 12]);
        row["V"]["orbit"] = json!([24.0, 21.0, 22.0]);
        row["V"]["orbit_counts"] = json!([24, 21, 22]);
        rows.push(row);
    }
    // Some earlier responses carried no counts at all.
    rows[0]["H"].as_object_mut().unwrap().remove("orbit_counts");
    let mut data = snapshot("shuffled", rows);
    data["bpms"] = json!({"H":["D:HP203", "HP301", "HP201"], "V":["VP206", "D:VP302", "VP202"]});
    let decoded = Snapshot::decode(&data.to_string(), 20, TurnRange::default()).unwrap();
    assert_eq!(&decoded.bpms.h[..3], ["HP301", "HP201", "HP203"]);
    assert_eq!(&decoded.bpms.v[..4], ["VP302", "VP202", "VP204", "VP206"]);
    assert_eq!(decoded.bpms.h.last().unwrap(), "HP303");
    assert_eq!(decoded.bpms.v.last().unwrap(), "VP304");
    for (i, shot) in decoded.shots.iter().enumerate() {
        let supported = i >= 2;
        assert_eq!(
            &shot.h.orbit[..3],
            [Some(11.), supported.then_some(12.), Some(13.)]
        );
        assert_eq!(&shot.v.orbit[..4], [Some(21.), Some(22.), None, Some(24.)]);
        assert_eq!(&shot.v.orbit_counts.as_ref().unwrap()[..4], [21, 22, 0, 24]);
        if let Some(counts) = &shot.h.orbit_counts {
            assert_eq!(&counts[..3], [11, if supported { 12 } else { 0 }, 13]);
        } else {
            assert_eq!(i, 0);
        }
        for plane in [&shot.h, &shot.v] {
            assert_eq!(plane.orbit.len(), 60);
            assert!(plane.orbit[4..].iter().all(Option::is_none));
        }
    }
    data["bpms"]["H"][2] = json!("HP203");
    assert!(
        Snapshot::decode(&data.to_string(), 20, TurnRange::default())
            .unwrap_err()
            .contains("Duplicate BPM HP203")
    );
}
