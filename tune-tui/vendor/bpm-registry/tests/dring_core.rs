//! Delivery Ring pure logic. The vectors are the Flutter suite's
//! (`test/unit_tests/dring/*`), so the two front ends read the ring alike.

use bpm_registry::dring::array_edit::{array_matches, ArrayEdit, Element};
use bpm_registry::dring::listing::{
    first_shown_of_node, matches, snap_rows, step_rows, table_order, visible_rows, Filter,
};
use bpm_registry::dring::orbit::{decode_orbit, orbit_slots, OrbitState, OrbitType, PosKind};
use bpm_registry::dring::settings_text::{node_setting_effect, setting_effect, write_plain};
use bpm_registry::dring::status::{
    acq_health, ms_text, node_stack, seen_age_cell, seen_change_text, since_seen_change, NodeStack,
    SeenChange,
};
use bpm_registry::dring::test_mode::{
    bpm_verdicts, is_test_mode, per_ring, test_mode_banner, test_mode_leftovers, test_mode_of,
    test_stages, BpmVerdict, JudgeOutcome, TestModeJudge, TestModeState, TestRequest,
};
use bpm_registry::dring::{
    bpm_pv, channel_of, h_indices, house_of, index_of, no_beam_intensity, node_index_of, node_pv,
    orbit_builder_pv, orbit_pv, plane_of, ring_bpms, setting_pv, v_indices, NODES, ROTATED,
    SETTINGS,
};
use bpm_registry::status::Health;
use bpm_registry::Plane;

#[test]
fn roster_has_120_bpms_on_30_nodes_in_house_order() {
    let b = ring_bpms();
    assert_eq!(b.len(), 120);
    assert_eq!(NODES.len(), 30);
    assert_eq!(b[0], "HP101");
    assert_eq!(b[119], "HP601");
    assert_eq!(h_indices().len(), 60);
    assert_eq!(v_indices().len(), 60);
    assert_eq!(index_of("HP303"), Some(42));
    assert_eq!(node_index_of("VP219"), Some(5));
    assert_eq!(house_of("VP219"), Some(20));
    assert_eq!(channel_of("HP201"), Some(3));
    assert_eq!(plane_of("VP119"), Plane::Vertical);
    assert_eq!(plane_of("HP119"), Plane::Horizontal);
    assert_eq!(index_of("HP999"), None);
    // Names repeat by number across planes, never whole.
    let mut seen = b.clone();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 120);
}

#[test]
fn pv_names_follow_the_map() {
    assert_eq!(bpm_pv("HP101", "POSITION"), "DR:BPM:HP101:POSITION");
    assert_eq!(node_pv("digit21", "GAIN"), "DR:BPM:digit21:GAIN");
    assert_eq!(setting_pv("TEST_MODE"), "DR:BPM:TEST_MODE");
    assert_eq!(
        orbit_pv("FLASH_9A", "WINDOW"),
        "DR:BPM:ORBIT:FLASH_9A:WINDOW"
    );
    assert_eq!(orbit_builder_pv("HEARTBEAT"), "DR:BPM:ORBIT:HEARTBEAT");
    assert_eq!(SETTINGS.len(), 16);
    assert!(ROTATED.contains(&"HP303") && ROTATED.contains(&"VP304"));
}

#[test]
fn legacy_placeholder_is_a_float32() {
    assert_eq!(no_beam_intensity("HP301"), 1301.0);
    assert_eq!(no_beam_intensity("VP119"), 1119.0);
}

#[test]
fn seen_change_counts_only_changes_seen() {
    let c = |first: f64, changed: f64| SeenChange {
        first_seen: first,
        changed,
    };
    assert_eq!(since_seen_change(None, 100.0, 12.0), None);
    assert_eq!(
        since_seen_change(Some(c(0.0, 90.0)), 100.0, 12.0),
        Some(10.0)
    );
    // Unchanged since first seen: unknown through the grace, then unchanged.
    assert_eq!(since_seen_change(Some(c(95.0, 95.0)), 100.0, 12.0), None);
    assert_eq!(since_seen_change(Some(c(88.0, 88.0)), 100.0, 12.0), None);
    assert_eq!(
        since_seen_change(Some(c(50.0, 50.0)), 100.0, 12.0),
        Some(50.0)
    );
    assert_eq!(
        seen_change_text(Some(c(0.0, 96.0)), 100.0),
        "changed 4s ago"
    );
    assert_eq!(
        seen_change_text(Some(c(58.0, 58.0)), 100.0),
        "no change in 42s"
    );
    assert_eq!(seen_change_text(None, 100.0), "\u{2014}");
    assert_eq!(seen_age_cell(Some(c(0.0, 96.0)), 100.0), "4s");
    assert_eq!(seen_age_cell(Some(c(58.0, 58.0)), 100.0), "\u{2265}42s");
    assert_eq!(seen_age_cell(None, 100.0), "");
}

#[test]
fn acq_windows_are_45_and_120_s() {
    assert_eq!(acq_health(None), Health::Unknown);
    assert_eq!(acq_health(Some(45.0)), Health::Ok);
    assert_eq!(acq_health(Some(46.0)), Health::Warn);
    assert_eq!(acq_health(Some(120.0)), Health::Warn);
    assert_eq!(acq_health(Some(121.0)), Health::Error);
    assert_eq!(ms_text(Some(2208)), "2");
    assert_eq!(ms_text(None), "\u{2014}");
}

#[test]
fn stack_is_ours_only_when_processing_done_answers() {
    assert_eq!(node_stack(true, false), NodeStack::Ours);
    assert_eq!(node_stack(false, true), NodeStack::Legacy);
    assert_eq!(node_stack(false, false), NodeStack::Unknown);
    assert_eq!(NodeStack::Ours.short(), "N");
    assert_eq!(NodeStack::Legacy.short(), "L");
}

#[test]
fn slots_follow_the_bpms_list() {
    let id = orbit_slots(None);
    assert_eq!(id[5], Some(5));
    let s = orbit_slots(Some("VP102, HP101"));
    assert_eq!(s[0], Some(1));
    assert_eq!(s[1], Some(0));
    assert_eq!(s[2], None);
}

#[test]
fn decode_tells_real_nodata_and_missing_apart() {
    let slots = orbit_slots(Some("HP101 VP102 HP103"));
    let pos = [1.5, f64::NAN];
    let int = [100.0, 200.0, 300.0];
    let d = decode_orbit(Some(&pos), Some(&int), &slots);
    assert_eq!(d.kinds[0], PosKind::Real);
    assert_eq!(d.position[0], 1.5);
    assert_eq!(d.kinds[1], PosKind::NoData);
    assert!(d.position[1].is_nan());
    assert_eq!(d.intensity[1], 200.0, "keeps the intensity it was sent");
    assert_eq!(d.kinds[2], PosKind::Missing, "past the end of POSITION");
    assert_eq!(d.intensity[2], 300.0);
    assert_eq!(d.kinds[3], PosKind::Missing, "not in the list");
    assert!(d.intensity[3].is_nan());
    let none = decode_orbit(None, None, &slots);
    assert!(none.kinds.iter().all(|k| *k == PosKind::Missing));
}

#[test]
fn orbit_names_and_windows() {
    assert_eq!(OrbitType::Flash.orbit_name("9A"), "FLASH_9A");
    assert_eq!(OrbitType::Display.orbit_name("9A"), "DISPLAY");
    assert_eq!(OrbitType::Flash.settings(), vec!["FLASH_ORBIT_START_TURN"]);
    assert_eq!(
        OrbitType::Display.settings(),
        vec!["DISPLAY_ORBIT_START_TURN", "DISPLAY_ORBIT_SIZE"]
    );
    assert!(OrbitType::Closed.settings().is_empty());
}

#[test]
fn delta_needs_a_reference_under_this_orbit() {
    let mut o = OrbitState::new();
    let slots = orbit_slots(None);
    let mut pos = vec![f64::NAN; 120];
    let first = index_of("HP301").unwrap();
    pos[first] = 2.0;
    o.set(Some(&pos), None, &slots, None, None, None);
    o.toggle_delta();
    assert!(!o.delta_mode);
    assert!(o.notice.as_deref().unwrap().contains("capture one first"));
    o.capture_reference(10.0);
    o.toggle_delta();
    assert!(o.delta_mode);
    pos[first] = 2.5;
    o.set(Some(&pos), None, &slots, None, None, None);
    assert!((o.plane_values(false)[0] - 0.5).abs() < 1e-12);
    // Another orbit has no reference: nothing subtracts under it.
    o.orbit_type = OrbitType::Display;
    assert!(o.active_reference().is_none());
    assert_eq!(o.plane_values(false)[0], 2.5);
}

#[test]
fn two_dimensional_orbits_follow_named_beam_slots_for_every_orbit_type() {
    use bpm_registry::dring::{bpm_at, orbit_order};
    use std::collections::HashSet;

    let names: Vec<_> = ring_bpms()
        .into_iter()
        .rev()
        .filter(|&name| name != "VP204")
        .collect();
    let wire = names
        .iter()
        .map(|name| format!("D:{name}"))
        .collect::<Vec<_>>()
        .join(", ");
    let slots = orbit_slots(Some(&wire));
    let pos: Vec<_> = names
        .iter()
        .map(|&name| {
            if name == "HP201" {
                f64::NAN
            } else {
                index_of(name).unwrap() as f64
            }
        })
        .collect();
    let intensity: Vec<_> = pos.iter().map(|v| v + 1000.).collect();
    let mut plotted: HashSet<usize> = HashSet::new();
    for vertical in [false, true] {
        for (&i, &name) in orbit_order::ring_indices(vertical)
            .iter()
            .zip(orbit_order::names(vertical))
        {
            assert_eq!(bpm_at(i), name);
            assert!(plotted.insert(i), "duplicate {name}");
        }
    }
    assert_eq!(plotted.len(), 120);
    for ty in OrbitType::ALL {
        let mut orbit = OrbitState::new();
        orbit.orbit_type = ty;
        orbit.set(Some(&pos), Some(&intensity), &slots, None, None, None);
        orbit.capture_reference(10.);
        for vertical in [false, true] {
            let labels = OrbitState::plane_labels(vertical);
            let values = orbit.plane_raw(vertical);
            let reference = orbit.reference_plane(vertical).unwrap();
            let intensity = orbit.plane_intensity(vertical);
            let kinds = orbit.plane_kinds(vertical);
            assert_eq!(labels.len(), 60);
            assert_eq!(kinds.iter().filter(|&&k| k == PosKind::Real).count(), 59);
            for (slot, name) in labels.iter().enumerate() {
                match name.as_str() {
                    "HP201" | "VP204" => {
                        assert!(
                            values[slot].is_nan()
                                && reference[slot].is_nan()
                                && intensity[slot].is_nan()
                        );
                        assert_eq!(
                            kinds[slot],
                            if name == "HP201" {
                                PosKind::NoData
                            } else {
                                PosKind::Missing
                            }
                        );
                    }
                    _ => {
                        let expected = index_of(name).unwrap() as f64;
                        assert_eq!(
                            (values[slot], reference[slot], intensity[slot]),
                            (expected, expected, expected + 1000.)
                        );
                    }
                }
            }
        }
        // A new complete acquisition restores both missing BPMs. The old
        // reference still has gaps, so those two deltas remain unknown.
        let next: Vec<_> = (0..120).map(|i| i as f64 + 0.5).collect();
        orbit.set(
            Some(&next),
            Some(&[1200.; 120]),
            &orbit_slots(None),
            None,
            None,
            None,
        );
        assert_eq!(
            orbit.plane_raw(false)[1],
            index_of("HP201").unwrap() as f64 + 0.5
        );
        assert_eq!(
            orbit.plane_raw(true)[2],
            index_of("VP204").unwrap() as f64 + 0.5
        );
        orbit.toggle_delta();
        for (vertical, gap) in [(false, 1), (true, 2)] {
            let deltas = orbit.plane_values(vertical);
            assert!(deltas[gap].is_nan());
            assert_eq!(orbit.plane_kinds(vertical)[gap], PosKind::Missing);
            assert_eq!(deltas.iter().filter(|&&v| v == 0.5).count(), 59);
        }
    }
}

#[test]
fn node_beam_counts_real_and_is_none_when_all_missing() {
    let mut o = OrbitState::new();
    assert_eq!(o.node_beam(0), None);
    let slots = orbit_slots(None);
    let mut pos = vec![f64::NAN; 120];
    pos[1] = 1.0;
    o.set(Some(&pos), None, &slots, None, None, None);
    assert_eq!(o.node_beam(0), Some(1));
    assert_eq!(o.node_beam(1), Some(0));
}

#[test]
fn test_mode_states() {
    assert_eq!(test_mode_of(Some(0.0)), Some(TestModeState::Off));
    assert_eq!(test_mode_of(Some(1.0)), Some(TestModeState::On));
    assert_eq!(test_mode_of(Some(2.0)), Some(TestModeState::Starting));
    assert_eq!(test_mode_of(Some(3.0)), Some(TestModeState::Stopping));
    assert_eq!(test_mode_of(None), None);
    assert_eq!(test_mode_of(Some(7.0)), None);
    assert!(is_test_mode(Some(TestModeState::Stopping)));
    assert!(!is_test_mode(Some(TestModeState::Off)));
    assert!(!is_test_mode(None));
}

/// 2026-10-26 16:10:32 UTC.
const NOW: f64 = 1_792_944_632.0;

#[test]
fn banner_names_state_stop_time_and_status() {
    assert_eq!(
        test_mode_banner(
            TestModeState::On,
            Some(NOW as i64 + 161),
            NOW,
            Some("on: 30 nodes until 16:13Z")
        ),
        "TEST MODE \u{b7} values are synthetic \u{b7} on, stops 16:13 UTC (2:41 left) \u{b7} \
         on: 30 nodes until 16:13Z"
    );
    assert_eq!(
        test_mode_banner(TestModeState::Starting, Some(0), NOW, Some("starting")),
        "TEST MODE \u{b7} values are synthetic \u{b7} starting \u{b7} starting"
    );
    assert_eq!(
        test_mode_banner(TestModeState::On, Some(NOW as i64 - 39), NOW, None),
        "TEST MODE \u{b7} values are synthetic \u{b7} on, stops 16:09 UTC (0:00 left)"
    );
}

#[test]
fn stages_pair_names_with_results() {
    let s = test_stages(Some("clock,settings,nodes"), Some(&[1.0, 2.0, 0.0]));
    assert_eq!(
        s,
        vec![
            ("clock".to_string(), 1),
            ("settings".to_string(), 2),
            ("nodes".to_string(), 0)
        ]
    );
    assert_eq!(test_stages(Some("clock,settings"), Some(&[1.0])).len(), 1);
    assert!(test_stages(None, Some(&[1.0])).is_empty());
    assert!(test_stages(Some("clock"), None).is_empty());
}

#[test]
fn verdicts_follow_the_bpms_list() {
    let v = bpm_verdicts(Some(&[1.0, 2.0]), Some("VP102 HP101"));
    assert_eq!(v.len(), 120);
    assert_eq!(v[index_of("HP101").unwrap()], BpmVerdict::Fail);
    assert_eq!(v[index_of("VP102").unwrap()], BpmVerdict::Pass);
    assert_eq!(v[index_of("HP103").unwrap()], BpmVerdict::Untested);
    assert!(bpm_verdicts(None, None)
        .iter()
        .all(|x| *x == BpmVerdict::Untested));
    let p = per_ring(Some(&[1.5]), Some("HP101"));
    assert_eq!(p[0], 1.5);
    assert!(p[1].is_nan());
}

#[test]
fn leftovers_name_nodes_from_the_status() {
    let a = test_mode_leftovers(Some("off: gains not confirmed on digit10, digit11; x"));
    assert_eq!(a.gains, vec!["digit10", "digit11"]);
    assert!(a.values.is_empty());
    let b = test_mode_leftovers(Some("refused: digit20 not restored after the last test"));
    assert_eq!(b.gains, vec!["digit20"]);
    let c = test_mode_leftovers(Some("off: no normal acquisition from digit30, digit31"));
    assert_eq!(c.values, vec!["digit30", "digit31"]);
    let none = test_mode_leftovers(None);
    assert!(none.gains.is_empty() && none.values.is_empty());
}

fn judge(r: TestRequest, status: Option<&str>, expires: Option<i64>) -> TestModeJudge {
    TestModeJudge::new(r, NOW, status.map(str::to_string), expires)
}

#[test]
fn judge_start() {
    let mut j = judge(TestRequest::Start, Some("off: stopped by request"), Some(0));
    assert_eq!(
        j.judge(Some(2.0), Some("starting"), Some(0), NOW),
        JudgeOutcome::Wait
    );
    assert_eq!(
        j.judge(Some(1.0), Some("on"), Some(9), NOW),
        JudgeOutcome::Done
    );

    // A refusal is seen only as 0 plus a new "refused:" status.
    let mut j = judge(TestRequest::Start, Some("off: stopped by request"), Some(0));
    assert_eq!(
        j.judge(Some(0.0), Some("refused: real acquisition"), Some(0), NOW),
        JudgeOutcome::Refused
    );

    // A 0 before the controller acted is no refusal.
    let mut j = judge(TestRequest::Start, Some("off: stopped by request"), Some(0));
    assert_eq!(
        j.judge(
            Some(0.0),
            Some("off: stopped by request"),
            Some(0),
            NOW + 1.0
        ),
        JudgeOutcome::Wait
    );

    // The same refusal again counts only after the grace.
    let same = "refused: real acquisition";
    let mut j = judge(TestRequest::Start, Some(same), Some(0));
    assert_eq!(
        j.judge(Some(0.0), Some(same), Some(0), NOW + 7.0),
        JudgeOutcome::Wait
    );
    assert_eq!(
        j.judge(Some(0.0), Some(same), Some(0), NOW + 8.0),
        JudgeOutcome::Refused
    );

    // Seen starting, then back to 0: it failed.
    let mut j = judge(TestRequest::Start, Some("off"), Some(0));
    assert_eq!(
        j.judge(Some(2.0), Some("starting"), Some(0), NOW),
        JudgeOutcome::Wait
    );
    assert_eq!(
        j.judge(Some(0.0), Some("off: failed"), Some(0), NOW),
        JudgeOutcome::Refused
    );
}

#[test]
fn judge_extend_and_stop() {
    let mut j = judge(TestRequest::Extend, Some("on"), Some(100));
    assert_eq!(
        j.judge(Some(1.0), Some("on"), Some(100), NOW),
        JudgeOutcome::Wait
    );
    assert_eq!(
        j.judge(Some(1.0), Some("on"), Some(200), NOW),
        JudgeOutcome::Done
    );
    let mut j = judge(TestRequest::Extend, Some("on"), Some(100));
    assert_eq!(
        j.judge(Some(0.0), Some("off"), Some(100), NOW),
        JudgeOutcome::Refused
    );
    let mut j = judge(TestRequest::Stop, Some("on"), Some(100));
    assert_eq!(
        j.judge(Some(3.0), Some("stopping"), Some(100), NOW),
        JudgeOutcome::Wait
    );
    assert_eq!(
        j.judge(Some(0.0), Some("off"), Some(100), NOW),
        JudgeOutcome::Done
    );
}

#[test]
fn array_staging_checks_the_element_type() {
    let mut e = ArrayEdit::new(Element::I32);
    assert_eq!(e.stage(0, "abc").as_deref(), Some("not a number"));
    assert_eq!(e.stage(0, "1.5").as_deref(), Some("whole numbers only"));
    assert_eq!(
        e.stage(0, "3000000000").as_deref(),
        Some("out of the int32 range")
    );
    assert_eq!(e.stage(0, "-3"), None);
    assert_eq!(e.merged(&[9.0, 8.0]), vec![-3.0, 8.0]);
    assert_eq!(e.stage(0, " "), None);
    assert!(e.staged.is_empty());
    let mut u = ArrayEdit::new(Element::U32);
    assert_eq!(u.stage(0, "-1").as_deref(), Some("out of the uint32 range"));
    assert_eq!(u.stage(0, "4294967295"), None);
    let mut f = ArrayEdit::new(Element::F32);
    assert_eq!(f.stage(0, "1.01"), None);
    assert_eq!(f.stage(1, "inf").as_deref(), Some("not a number"));
}

#[test]
fn a_float32_readback_matches_a_double_write() {
    let rb = [f64::from(1.01_f32), 2.0];
    assert!(array_matches(Element::F32, Some(&rb), &[1.01, 2.0]));
    assert!(!array_matches(Element::F32, Some(&rb), &[1.02, 2.0]));
    assert!(!array_matches(Element::I32, Some(&rb), &[1.01, 2.0]));
    assert!(!array_matches(Element::F32, None, &[1.01, 2.0]));
    assert!(!array_matches(Element::F32, Some(&rb), &[1.01]));
}

#[test]
fn settings_say_what_they_act_on() {
    assert!(setting_effect("BPM_DIGITAL_STATUS").contains("fires every board"));
    assert!(setting_effect("DMA_READOUT_SIZE").contains("524288"));
    assert!(setting_effect("DMA_SIZE").contains("32768"));
    assert!(setting_effect("ORBIT_EVENT").contains("changes their orbits"));
    assert!(setting_effect("CLOSED_ORBIT_SIZE").contains("echoed only"));
    assert!(setting_effect("BP1_CALIBRATION").contains("nothing acts on it"));
    assert!(node_setting_effect("GAIN").contains("plates"));
    assert_eq!(
        write_plain("DMA_SIZE = 5", 1, Some("digit10"))[0],
        "Sets DMA_SIZE = 5 on digit10."
    );
    assert_eq!(
        write_plain("GATE_MARKER_DELAY = 5", 30, None),
        vec![
            "Sets GATE_MARKER_DELAY = 5 on 30 nodes.".to_string(),
            "What it does: the node's gate marker delay.".to_string()
        ]
    );
}

#[test]
fn table_is_h_then_v_and_filters() {
    let t = table_order();
    assert_eq!(t.len(), 120);
    assert_eq!(ring_bpms()[t[0]], "HP101");
    assert_eq!(ring_bpms()[t[60]], "VP102");
    let f = Filter {
        plane: Some(Plane::Vertical),
        ..Filter::default()
    };
    assert_eq!(visible_rows(&f).len(), 60);
    let f = Filter {
        houses: vec![20],
        ..Filter::default()
    };
    assert_eq!(visible_rows(&f).len(), 20);
    let f = Filter {
        query: "hp30".into(),
        ..Filter::default()
    };
    assert_eq!(visible_rows(&f).len(), 5, "HP301 303 305 307 309");
    let f = Filter {
        query: "digit10".into(),
        ..Filter::default()
    };
    assert_eq!(visible_rows(&f).len(), 4);
    assert!(matches(0, &Filter::default()));
}

#[test]
fn cursor_steps_and_snaps_over_shown_rows() {
    let rows = vec![4, 8, 12];
    assert_eq!(step_rows(8, 1, &rows), 12);
    assert_eq!(step_rows(12, 1, &rows), 4);
    assert_eq!(step_rows(4, -1, &rows), 12);
    assert_eq!(step_rows(5, 1, &rows), 4);
    assert_eq!(step_rows(5, -1, &rows), 12);
    assert_eq!(step_rows(5, 1, &[]), 5);
    assert_eq!(snap_rows(8, &rows), 8);
    assert_eq!(snap_rows(6, &rows), 4, "tie goes to the lower index");
    assert_eq!(snap_rows(7, &rows), 8);
    assert_eq!(snap_rows(7, &[]), 7);
}

#[test]
fn node_selection_lands_on_its_first_shown_bpm() {
    let f = Filter {
        plane: Some(Plane::Vertical),
        ..Filter::default()
    };
    assert_eq!(first_shown_of_node(0, &f), Some(1));
    assert_eq!(first_shown_of_node(5, &f), Some(20), "digit20 starts VP219");
    let f = Filter {
        houses: vec![20],
        ..Filter::default()
    };
    assert_eq!(first_shown_of_node(0, &f), None);
}

#[test]
fn set_reference_applies_to_the_orbit_shown() {
    use bpm_registry::dring::orbit::Reference;
    let mut o = OrbitState::new();
    let name = o.name();
    o.capture_reference(5.0);
    let mut r = o.reference().unwrap().clone();
    r.orbit = "FLASH_9A".into();
    o.orbit_type = OrbitType::Closed;
    assert_ne!(o.name(), name);
    assert!(o.reference().is_none());
    o.set_reference(Reference { ..r });
    assert_eq!(o.reference().unwrap().orbit, "FLASH_9A");
    o.toggle_delta();
    assert!(o.delta_mode);
    assert_eq!(o.reference_plane(false).unwrap().len(), h_indices().len());
}

#[test]
fn idle_only_when_no_node_triggered() {
    use bpm_registry::dring::status::{last_change, node_acq_health, ring_idle};
    assert!(ring_idle(&[Some(200.0); 30]));
    let mut one = vec![Some(200.0); 29];
    one.push(Some(3.0));
    assert!(!ring_idle(&one));
    assert!(!ring_idle(&[None; 30]));
    assert!(!ring_idle(
        &[Some(bpm_registry::dring::status::ACQ_WARN_WITHIN); 30]
    ));
    let mut mixed = vec![None; 10];
    mixed.extend([Some(200.0); 20]);
    assert!(ring_idle(&mixed));
    assert_eq!(last_change(&[]), None);
    assert_eq!(last_change(&[None, None]), None);
    assert_eq!(node_acq_health(Some(200.0), true), Health::Unknown);
    assert_eq!(node_acq_health(Some(200.0), false), Health::Error);
    let c = |f, ch| {
        Some(SeenChange {
            first_seen: f,
            changed: ch,
        })
    };
    assert_eq!(
        last_change(&[c(1.0, 1.0), c(1.0, 9.0), None, c(2.0, 5.0)]),
        Some(9.0)
    );
    assert_eq!(last_change(&[c(1.0, 1.0)]), None);
}

#[test]
fn reference_plane_tolerates_a_short_reference() {
    use bpm_registry::dring::orbit::Reference;
    let mut o = OrbitState::new();
    o.set_reference(Reference {
        orbit: "FLASH_LAST".into(),
        captured_at: 0.0,
        position: vec![1.0],
    });
    let p = o.reference_plane(true).unwrap();
    assert_eq!(p.len(), v_indices().len());
    assert!(p.iter().all(|x| x.is_nan()));
}
