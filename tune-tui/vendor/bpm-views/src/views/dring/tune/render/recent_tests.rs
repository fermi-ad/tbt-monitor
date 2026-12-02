use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use epics_client::data::{PvData, Scalar, ScalarType};
use ratatui::{backend::TestBackend, Terminal};
use serde_json::{json, Value};

fn response(raw: String) -> PvData {
    let string = |s| PvData::Scalar(ScalarType::Str, Scalar::Text(s));
    PvData::Struct {
        id: String::new(),
        fields: vec![
            (
                "meta_json".into(),
                string(r#"{"version":1,"status":"ok"}"#.into()),
            ),
            ("result_json".into(), string(raw)),
        ],
    }
}

fn fixture() -> Value {
    let shots: Vec<_> = (1..=3)
        .map(|i| {
            let orbit = [Some(i as f64), None, Some(-(i as f64))];
            let fits = TurnRange::default()
                .fits()
                .enumerate()
                .map(|(j, window)| {
                    let q = (j != 1).then_some(0.640 + j as f64 / 1000. + f64::from(i) / 1000.);
                    json!({"turn_start_1":window.start,"turn_stop_1":window.end,"q":q})
                })
                .collect::<Vec<_>>();
            let h = json!({"early":0.64,"late":0.66,"delta":0.02,
            "trajectory":[[1024.5,0.65],[1280.5,null],[1536.5,0.66]],"early_trajectory":fits,
            "orbit":orbit,"orbit_counts":[420,0,464]});
            let mut v = h.clone();
            if i == 2 {
                v["early"] = Value::Null;
                v["delta"] = Value::Null;
                v["early_trajectory"][0]["q"] = Value::Null;
            }
            let fixed_version = if i == 1 { 1 } else { 2 };
            let early_version = if i == 3 { 2 } else { 1 };
            json!({"id":format!("shot-{i}"),"source_time_ms":1000*i,
            "orbit_evidence":"archive_gate","early_tune_evidence":"archive_gate",
            "fixed_tune_evidence":"paired_live_intensity",
            "fixed_tune_algorithm":format!("injection-tune-delta-v{fixed_version}"),
            "early_tune_algorithm":format!("injection-tune-trajectory-v{early_version}"),
            "H":h,"V":v})
        })
        .collect();
    json!({"revision":"r1","bpms":{"H":["HP101","HP103","HP105"],"V":["VP102","VP104","VP106"]},"shots":shots})
}

fn draw(t: &mut TuneState, pixels: bool) -> (String, usize) {
    draw_size(t, pixels, 80, 18)
}

fn draw_size(t: &mut TuneState, pixels: bool, width: u16, height: u16) -> (String, usize) {
    draw_with_ui(t, pixels, width, height, &mut Ui::default())
}

fn draw_with_ui(
    t: &mut TuneState,
    pixels: bool,
    width: u16,
    height: u16,
    ui: &mut Ui,
) -> (String, usize) {
    let _tier = crate::test_env::tier(pixels);
    let _drawing = crate::test_env::drawing();
    let mut terminal = Terminal::new(TestBackend::new(width, height + 6)).unwrap();
    tui_gfx::begin_frame();
    terminal
        .draw(|frame| render(t, ui, frame, Rect::new(0, 4, width, height), 4.))
        .unwrap();
    let b = terminal.backend().buffer();
    let text = (4..height + 4)
        .map(|y| (0..width).map(|x| b[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    (text, tui_gfx::frame_images().len())
}

#[test]
fn fit_coverage_chips_navigate_and_edit_the_full_early_grid_in_both_tiers() {
    let mut payload = fixture();
    let shots = payload["shots"].as_array_mut().unwrap();
    let cases = [
        ("dual-old", 0, 0),
        ("vertical-complete", 1, 0),
        ("vertical-31", 0, 6),
        ("dual-new", 0, 0),
        ("vertical-30", 0, 7),
    ];
    shots.resize(cases.len(), shots.last().unwrap().clone());
    for (index, (shot, (id, h_rejected, v_rejected))) in shots.iter_mut().zip(cases).enumerate() {
        shot["id"] = json!(id);
        shot["source_time_ms"] = json!(1000 * (index + 1));
        shot["orbit_evidence"] = json!("live_paired_intensity");
        shot["early_tune_evidence"] = json!("paired_live_intensity");
        shot["early_tune_algorithm"] = json!("injection-tune-trajectory-v2");
        for (plane, baseline, rejected) in [("H", 0.65, h_rejected), ("V", 0.75, v_rejected)] {
            let fits: Vec<_> = TurnRange::FIRST_1000
                .fits()
                .enumerate()
                .map(|(i, window)| {
                    // Rejected windows have finite Q and valid fits on either side.
                    let reasons: &[&str] = if (17..17 + rejected).contains(&i) {
                        &["weak_peak"]
                    } else {
                        &[]
                    };
                    json!({"turn_start_1":window.start, "turn_stop_1":window.end,
                        "q":baseline + 0.0001 * (i + index) as f64, "reasons":reasons})
                })
                .collect();
            shot[plane]["early_trajectory"] = json!(fits);
            shot[plane]["orbit_counts"] = json!([999, 0, 999]);
        }
    }
    let mut t = TuneState::default();
    t.recent.enter();
    let press = |t: &mut TuneState, ch| {
        t.recent_key(&KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    };
    let assert_selection = |t: &TuneState, id| {
        let shot = &t.recent.visible().unwrap().shots[t.recent.selected_index().unwrap()];
        assert_eq!(shot.id, id);
    };
    let assert_title_badge = |text: &str, plane, badge| {
        let title = format!("{plane} Q vs stored turn");
        assert!(
            text.lines()
                .any(|line| line.contains(&title) && line.contains(badge)),
            "{text}"
        );
    };
    let click = |t: &mut TuneState, ui: &Ui, text: &str, chip: &str| {
        let (row, col) = text
            .lines()
            .enumerate()
            .find_map(|(row, line)| line.find(chip).map(|col| (row, width_of(&line[..col]))))
            .unwrap_or_else(|| panic!("missing {chip}\n{text}"));
        let mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row: row as u16 + 4,
            modifiers: KeyModifiers::NONE,
        };
        let Some(TuneAction::RecentControl(control)) = t.recent_mouse_action(&mouse, ui) else {
            panic!("{chip} has no click action\n{text}");
        };
        t.recent.control(control);
    };
    let enter_min = |t: &mut TuneState, min: &str| {
        for _ in 0..t.recent.edit.as_ref().unwrap().text.len() {
            t.recent_key(&KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        }
        for ch in min.chars() {
            press(t, ch);
        }
        t.recent_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    };

    press(&mut t, '2');
    press(&mut t, 'k');
    t.recent.receive(&response(payload.to_string())).unwrap();
    let snapshot = std::ptr::from_ref(t.recent.visible().unwrap());
    assert_selection(&t, "vertical-30");
    let dual_chip = "Both 37/37 · 2 (g)";
    let vertical_chip = "V ≥31/37 · 4 (v)";
    let min_chip = "V min (V)";
    let (text, _) = draw_size(&mut t, false, 80, 30);
    assert!(
        text.contains(dual_chip) && text.contains(vertical_chip) && text.contains(min_chip),
        "{text}"
    );
    assert!(
        !text.contains("Complete H+V") && !text.contains("Complete V") && !text.contains("Good V"),
        "{text}"
    );

    for (key, id) in [
        ('g', "dual-new"),
        ('g', "dual-old"),
        ('g', "dual-new"),
        ('v', "vertical-31"),
        ('v', "vertical-complete"),
        ('v', "dual-old"),
        ('v', "dual-new"),
    ] {
        press(&mut t, key);
        assert_selection(&t, id);
    }

    let mut ui = Ui::default();
    let (dual, images) = draw_with_ui(&mut t, true, 80, 30, &mut ui);
    assert_eq!(images, 2);
    for plane in ["H", "V"] {
        assert_title_badge(&dual, plane, "Complete H+V");
    }
    click(&mut t, &ui, &dual, vertical_chip);
    assert_selection(&t, "vertical-31");

    let (good, images) = draw_size(&mut t, false, 80, 30);
    assert_eq!(images, 0);
    assert_eq!(good.matches("Good V").count(), 1, "{good}");
    assert_title_badge(&good, "V", "Good V");
    press(&mut t, 'v');
    assert_selection(&t, "vertical-complete");

    let mut ui = Ui::default();
    let (vertical, _) = draw_with_ui(&mut t, false, 80, 30, &mut ui);
    assert_eq!(vertical.matches("Complete V").count(), 1, "{vertical}");
    assert_title_badge(&vertical, "V", "Complete V");
    assert!(!vertical.contains("Complete H+V"), "{vertical}");
    click(&mut t, &ui, &vertical, dual_chip);
    assert_selection(&t, "dual-old");

    let mut ui = Ui::default();
    let (text, _) = draw_with_ui(&mut t, false, 80, 30, &mut ui);
    click(&mut t, &ui, &text, min_chip);
    enter_min(&mut t, "30");
    assert!(t.recent.edit.is_none());
    assert_eq!(std::ptr::from_ref(t.recent.visible().unwrap()), snapshot);
    press(&mut t, 'v');
    assert_selection(&t, "vertical-30");
    let (lowered, _) = draw_size(&mut t, false, 80, 30);
    assert!(
        lowered.contains("V ≥30/37 · 5 (v)") && lowered.contains(dual_chip),
        "{lowered}"
    );
    assert_title_badge(&lowered, "V", "Good V");

    t.recent_key(&KeyEvent::new(KeyCode::Char('V'), KeyModifiers::SHIFT));
    enter_min(&mut t, "38");
    assert!(t.recent.edit.as_ref().unwrap().invalid);
    enter_min(&mut t, "37");
    assert!(t.recent.edit.is_none());
    assert_eq!(std::ptr::from_ref(t.recent.visible().unwrap()), snapshot);
    let (raised, _) = draw_size(&mut t, false, 80, 30);
    assert!(
        raised.contains("V ≥37/37 · 3 (v)") && raised.contains(dual_chip),
        "{raised}"
    );
    assert!(!raised.contains("Good V"), "{raised}");

    for mode in ['s', 'f', '1'] {
        press(&mut t, 'k');
        press(&mut t, mode);
        let (text, _) = draw_size(&mut t, false, 80, 30);
        assert!(
            !text.contains(dual_chip)
                && !text.contains("V ≥")
                && !text.contains(min_chip)
                && !text.contains("Complete H+V")
                && !text.contains("Complete V")
                && !text.contains("Good V"),
            "{text}"
        );
        press(&mut t, 'g');
        press(&mut t, 'v');
        assert_selection(&t, "vertical-30");
    }
}

#[test]
fn text_and_pixel_tiers_show_both_planes_and_the_same_selected_shot() {
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.receive(&response(fixture().to_string())).unwrap();
    t.recent.control(Control::Select(1));
    for pixels in [false, true] {
        for (mode, title) in [
            (View::ByShot, "ΔQ by shot"),
            (View::Trajectory, "Q vs stored turn"),
            (View::Orbit, "position (mm) vs BPM"),
        ] {
            t.recent.control(Control::View(mode));
            let (text, images) = draw(&mut t, pixels);
            for prefix in ["H", "V"] {
                assert!(text.contains(&format!("{prefix} {title}")), "{text}");
            }
            assert!(
                text.contains("#2 ")
                    && text.contains("3/20 beam shots")
                    && text.contains("Turns 2–465")
                    && text.contains("Custom (r)"),
                "{text}"
            );
            assert_eq!(images, if pixels { 2 } else { 0 });
            if !pixels {
                assert!(text.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)));
            }
            match mode {
                View::ByShot => {
                    assert!(text.contains("fits 2–129, 338–465 · mixed gates"), "{text}");
                    assert!(text.contains("overlap ≥0.60 · paired live"), "{text}");
                }
                View::Trajectory => {
                    assert!(text.contains("128-turn fits every 24 turns"), "{text}");
                    assert!(
                        text.contains("overlap ≥0.80 · archive gate · mixed gates"),
                        "{text}"
                    );
                }
                View::Orbit => {
                    assert!(
                        text.contains("HP301") && text.contains("VP302") && text.contains("shot-2")
                    );
                    assert!(text.contains("Mean position over stored turns 2–465"));
                    assert!(text.contains("Valid turns per BPM"));
                }
            }
        }
    }
}

#[test]
fn plot_series_keep_missing_slots_and_measured_turn_coordinates() {
    let snap: Snapshot = serde_json::from_value(fixture()).unwrap();
    let mut recent = Recent::default();
    let trend = by_shot_curves(&snap.shots, "V", &recent);
    assert_eq!(trend[0].ys.len(), 3);
    assert!(trend[0].ys[1].is_nan());
    assert_eq!(trend[0].ys[0], 0.02);
    recent.control(Control::View(View::Orbit));
    let orbit = overlay_curves(&snap, "H", &recent, 0, &[]);
    assert_eq!(orbit.last().unwrap().color, theme::WARN);
    assert_eq!(orbit[1].color, plane_color("H"));
    assert!(orbit.iter().all(|c| c.ys[1].is_nan()));
    recent.control(Control::View(View::Trajectory));
    let early = overlay_curves(&snap, "H", &recent, 0, &[]);
    assert_eq!(early.len(), snap.shots.len());
    assert_eq!(early[0].xs.len(), 15);
    assert_eq!(early[0].xs[0..3], [65.5, 89.5, 113.5]);
    assert_eq!(early[0].xs.last().copied(), Some(401.5));
    assert!(early[0].ys[1].is_nan());
    recent.control(Control::ToggleFullSpill);
    let turn = overlay_curves(&snap, "H", &recent, 0, &[]);
    assert!(turn
        .iter()
        .any(|c| c.xs == [1024.5, 1280.5, 1536.5] && c.ys[1].is_nan()));
    assert!(turn
        .iter()
        .any(|c| c.xs == [2., 129., 130., 338., 465.] && c.ys[2].is_nan()));
}

#[test]
fn recent_hp201_gap_at_80_columns_follows_the_selected_orbit() {
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.control(Control::View(View::Orbit));
    assert!(!draw(&mut t, false).0.contains("HP201 gap"));
    let mut payload = fixture();
    payload["bpms"]["H"][2] = json!("D:HP201");
    payload["shots"][1]["orbit_evidence"] = json!("archive_paired_intensity");
    payload["shots"][2]["orbit_evidence"] = json!("live_paired_intensity");
    payload["shots"][2]["H"]["orbit"][2] = Value::Null;
    payload["shots"][2]["H"]["orbit_counts"][2] = json!(0);
    t.recent.receive(&response(payload.to_string())).unwrap();
    t.recent.control(Control::Pause);
    for pixels in [false, true] {
        for (index, gap) in [(0, true), (1, false), (2, true)] {
            t.recent.control(Control::Select(index));
            let (text, _) = draw(&mut t, pixels);
            assert_eq!(
                text.matches("HP201 gap").count(),
                usize::from(gap),
                "{text}"
            );
        }
    }
}

#[test]
fn extended_range_keeps_gaps_and_marks_the_signed_excursion_in_each_plane() {
    let mut payload = fixture();
    let shot = &mut payload["shots"][0];
    for key in ["H", "V"] {
        let baseline = if key == "H" { 0.65 } else { 0.75 };
        let points: Vec<_> = TurnRange::FIRST_1000.fits().enumerate().map(|(i, window)| {
            // A second equal excursion at index 15 tests earliest-center selection.
            let (q, reasons) = match (key, i) {
                (_, 16..) => (None, vec!["archive_beam_gate_does_not_cover_window"]),
                ("H", 2 | 10) => (None, vec!["low_spatial_overlap", "weak_peak"]),
                ("H", 13 | 15) => (Some(baseline + 0.00752), vec![]),
                ("V", 14 | 15) => (Some(baseline - 0.00850), vec![]),
                _ => (Some(baseline), vec![]),
            };
            json!({"turn_start_1":window.start, "turn_stop_1":window.end, "q":q, "reasons":reasons})
        }).collect();
        shot[key]["early_trajectory"] = json!(points);
    }
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.control(Control::Range(TurnRange::FIRST_1000));
    t.recent.control(Control::View(View::Trajectory));
    t.recent.receive(&response(payload.to_string())).unwrap();
    t.recent.control(Control::Select(0));
    let snapshot = t.recent.visible().unwrap();
    let h = overlay_curves(snapshot, "H", &t.recent, 0, &[]);
    let selected = h.last().unwrap();
    assert_eq!(selected.xs.len(), 37);
    assert!(selected.ys[2].is_nan() && selected.ys[10].is_nan());
    assert!(selected.ys[16..].iter().all(|q| q.is_nan()));
    for pixels in [false, true] {
        let (text, _) = draw(&mut t, pixels);
        for expected in [
            "Turns 2–1000 (k)",
            "H 14/37 fits · 21 archive beam gaps · 2 quality rejects",
            "V 16/37 fits · 21 archive beam gaps · 0 quality rejects",
            "Max |ΔQ| vs first @65.5 · H +0.00752 @377.5 · V -0.00850 @401.5",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        // The vertical line in each graph follows its selected plane's maximum.
        let rows: Vec<_> = text.lines().collect();
        for (plot, turn) in [
            (&t.recent_plots.horizontal.early_trajectory, 377.5),
            (&t.recent_plots.vertical.early_trajectory, 401.5),
        ] {
            let (y, left) = (4..22)
                .find_map(|y| (0..80).find(|&x| plot.vp.contains(x, y)).map(|x| (y, x)))
                .unwrap();
            let right = (left..80).rfind(|&x| plot.vp.contains(x, y)).unwrap();
            let col =
                left + ((turn - 2.) / 998. * f64::from(2 * (right - left) + 1)).round() as u16 / 2;
            assert!(
                (y..22)
                    .take_while(|&yy| plot.vp.contains(col, yy))
                    .any(|yy| rows[usize::from(yy - 4)].chars().nth(usize::from(col)) == Some('│')),
                "missing marker at {turn}\n{text}"
            );
        }
    }
    t.recent.control(Control::View(View::ByShot));
    let (text, _) = draw(&mut t, false);
    assert!(
        text.contains("fits 2–129, 866–993") && text.contains("H ΔQ —  ·  V ΔQ —"),
        "{text}"
    );
    t.recent.control(Control::View(View::Trajectory));
    t.recent.control(Control::ToggleFullSpill);
    let (text, _) = draw(&mut t, false);
    assert!(
        text.contains("Full spill · ensemble trajectory") && !text.contains("Max |ΔQ|"),
        "{text}"
    );
}

#[test]
fn last_center_and_recorded_tail_reasons_follow_the_selected_plane() {
    let mut payload = fixture();
    let shot = &mut payload["shots"][0];
    shot["early_tune_evidence"] = json!("paired_live_intensity");
    for key in ["H", "V"] {
        let points: Vec<_> = TurnRange::FIRST_1000
            .fits()
            .enumerate()
            .map(|(i, window)| {
                let reasons = match (key, i) {
                    ("H", 3) | ("V", 17) => vec!["low_bpm_support"],
                    ("V", 18..=32) => vec!["weak_peak", "low_spatial_overlap"],
                    ("V", 33..) => vec!["weak_peak", "weak_peak"],
                    _ => vec![],
                };
                json!({"turn_start_1":window.start, "turn_stop_1":window.end,
                   "q":reasons.is_empty().then_some(0.65), "reasons":reasons})
            })
            .collect();
        shot[key]["early_trajectory"] = json!(points);
    }
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.control(Control::View(View::Trajectory));
    t.recent.control(Control::Range(TurnRange::FIRST_1000));
    t.recent.receive(&response(payload.to_string())).unwrap();
    t.recent.control(Control::Select(0));
    let (normal, _) = draw(&mut t, false);
    assert!(
        normal.contains("1 quality reject · last @929.5"),
        "{normal}"
    );
    assert!(
        normal.contains("V last @449.5 · later windows · weak peak (19/20)"),
        "{normal}"
    );
    assert!(
        !normal.contains("low BPM support") && !normal.contains("1 quality rejects"),
        "{normal}"
    );
    let (narrow, _) = draw_size(&mut t, false, 20, 29);
    for wanted in [
        "fits H36/37 V17/37",
        "fit rejects H1 V20",
        "H last @929.5",
        "V last @449.5",
        "weak peak (19/20)",
    ] {
        assert!(narrow.contains(wanted), "{narrow}");
    }
    // Select a different shot with a rejected interior fit followed by valid windows.
    t.recent.control(Control::Select(1));
    t.recent.control(Control::Range(TurnRange::STANDARD));
    let (resumed, _) = draw(&mut t, false);
    assert!(
        resumed.contains("last @401.5") && !resumed.contains("later windows"),
        "{resumed}"
    );
}

#[test]
fn excursion_requires_the_scheduled_baseline_and_a_later_accepted_fit() {
    let mut shot = fixture()["shots"][1].clone();
    let range = TurnRange { start: 2, end: 201 };
    // The V baseline is null in this older reply and the gap has no recorded reason.
    let old: Shot = serde_json::from_value(shot.clone()).unwrap();
    let report = old.v.fit_summary(range, old.early_tune_evidence.as_deref());
    assert_eq!(
        (
            report.scheduled,
            report.accepted,
            report.unknown,
            report.peak
        ),
        (4, 2, 2, None)
    );
    let one = old.h.fit_summary(TurnRange { start: 2, end: 153 }, None);
    assert_eq!((one.accepted, one.peak), (1, None));
    assert_eq!(one.last_center, Some(65.5));
    assert_eq!(
        trailing_cause(&one).as_deref(),
        Some("reason unrecorded (1/1)")
    );
    // A custom range takes its own first complete fit, even when earlier fits exist.
    let custom = old.v.fit_summary(
        TurnRange {
            start: 49,
            end: 201,
        },
        None,
    );
    let (delta, turn) = custom.peak.unwrap();
    assert!((delta - 0.001).abs() < 1e-12);
    assert_eq!(turn, 137.5);
    let partial = old.h.fit_summary(
        TurnRange {
            start: 49,
            end: 153,
        },
        None,
    );
    assert_eq!((partial.scheduled, partial.peak), (0, None));
    let pts = shot["V"]["early_trajectory"].as_array_mut().unwrap();
    pts[0]["reasons"] = json!(["insufficient_channels", "missing_paired_intensity"]);
    pts[1]["reasons"] = json!(["invalid_intensity"]);
    pts[2]["q"] = Value::Null;
    pts[2]["reasons"] = json!(["weak_beam"]);
    pts.remove(3);
    let paired: Shot = serde_json::from_value(shot.clone()).unwrap();
    let a = paired
        .v
        .fit_summary(range, Some("archive_paired_intensity"));
    assert_eq!(
        (a.archive_gaps, a.quality_rejects, a.unknown, a.peak),
        (2, 1, 1, None)
    );
    let live = paired.v.fit_summary(range, Some("paired_live_intensity"));
    assert_eq!(
        (live.archive_gaps, live.quality_rejects, live.unknown),
        (0, 3, 1)
    );
    shot["V"]["early_trajectory"][0]["beam_evidence"] = json!("archive_paired_intensity");
    let mixed: Shot = serde_json::from_value(shot).unwrap();
    let m = mixed
        .v
        .fit_summary(range, Some("archive_gate_and_paired_intensity"));
    assert_eq!((m.archive_gaps, m.quality_rejects, m.unknown), (1, 2, 1));
    assert_eq!(m.last_center, None);
    assert_eq!(
        trailing_cause(&m).as_deref(),
        Some("insufficient channels (1/4) · tied · 1 unrecorded")
    );
}

#[test]
fn standard_by_shot_displays_archived_fixed_values_while_early_fits_are_pending() {
    let mut payload = fixture();
    let old = &mut payload["shots"][0];
    old["fixed_tune_evidence"] = json!("archive_gate");
    for key in ["early_tune_algorithm", "early_tune_evidence"] {
        old.as_object_mut().unwrap().remove(key);
    }
    for key in ["H", "V"] {
        old[key].as_object_mut().unwrap().remove("early_trajectory");
    }
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.receive(&response(payload.to_string())).unwrap();
    t.recent.control(Control::Select(0));
    let (text, _) = draw(&mut t, false);
    assert!(text.contains("H ΔQ +0.02000  ·  V ΔQ +0.02000"), "{text}");
    assert!(text.contains("overlap ≥0.80 · archive gate"), "{text}");
    t.recent.control(Control::View(View::Trajectory));
    let (text, _) = draw(&mut t, false);
    assert!(text.contains("early fits unavailable"), "{text}");
    t.recent.control(Control::View(View::ByShot));
    t.recent
        .control(Control::Range(TurnRange { start: 2, end: 464 }));
    // Every history response includes orbit support for the requested range.
    for shot in payload["shots"].as_array_mut().unwrap() {
        for key in ["H", "V"] {
            shot[key]["orbit_counts"] = json!([420, 0, 463]);
        }
    }
    t.recent.receive(&response(payload.to_string())).unwrap();
    let (text, _) = draw(&mut t, false);
    assert!(text.contains("Turns 2–464 · Custom"), "{text}");
    assert!(text.contains("fits 2–129, 314–441"), "{text}");
    assert!(text.contains("H ΔQ —  ·  V ΔQ —"), "{text}");
    t.recent.control(Control::Select(1));
    let (text, _) = draw(&mut t, false);
    assert!(text.contains("H ΔQ +0.01300  ·  V ΔQ —"), "{text}");
    assert!(text.contains("overlap ≥0.80 · archive gate"), "{text}");
}

#[test]
fn one_turn_draws_orbit_and_explains_the_unavailable_delta() {
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.control(Control::Range(TurnRange {
        start: 900,
        end: 900,
    }));
    let mut payload = fixture();
    for shot in payload["shots"].as_array_mut().unwrap() {
        for p in ["H", "V"] {
            shot[p]["orbit_counts"] = json!([1, 0, 1]);
        }
    }
    t.recent.receive(&response(payload.to_string())).unwrap();
    let (text, _) = draw(&mut t, false);
    assert!(
        text.contains("Select enough turns for two 128-turn fits"),
        "{text}"
    );
    assert!(text.contains("H ΔQ —  ·  V ΔQ —"), "{text}");
    t.recent.control(Control::View(View::Orbit));
    let (text, _) = draw(&mut t, false);
    assert!(text.contains("Turns 900 · Custom"), "{text}");
    assert!(text.contains("Stored turn 900"), "{text}");
}

#[test]
fn orbit_scales_hold_after_large_orbit_leaves_the_history() {
    let mut t = TuneState::default();
    t.recent.enter();
    t.recent.control(Control::View(View::Orbit));
    let mut payload = fixture();
    payload["shots"][0]["H"]["orbit"][0] = json!(36.);
    t.recent.receive(&response(payload.to_string())).unwrap();
    draw(&mut t, false);
    let original = t.recent_plots.horizontal.orbit.y_now();
    payload["shots"].as_array_mut().unwrap().remove(0);
    payload["revision"] = json!("r2");
    t.recent.receive(&response(payload.to_string())).unwrap();
    draw(&mut t, false);
    assert!(original[1] >= 36.);
    assert_eq!(t.recent_plots.horizontal.orbit.y_now(), original);
}

/// The machine cohort stays on site. Supply the server's unwrapped result_json
/// for the historical v1 November 30 cohort with orbit turns 2–465.
#[test]
fn recent_injection_replay_display() {
    let path = std::env::var_os("BPM_HUB_RECENT_REPLAY");
    let raw = match &path {
        Some(path) => std::fs::read_to_string(path).unwrap(),
        None => fixture().to_string(),
    };
    let mut t = TuneState::default();
    t.recent.limit = 200;
    t.recent.enter();
    t.recent.receive(&response(raw.clone())).unwrap();
    let snap = t.recent.visible().unwrap();
    if path.is_some() {
        assert_eq!(snap.shots.len(), 128);
        for (plane, accepted) in [("H", 61), ("V", 65)] {
            let curves = by_shot_curves(&snap.shots, plane, &t.recent);
            assert_eq!(
                curves[0].ys.iter().filter(|q| q.is_finite()).count(),
                accepted
            );
        }
        let bad = snap.bpms.v.iter().position(|s| s == "VP204").unwrap();
        assert!(snap.shots.iter().all(|s| s.v.orbit[bad].is_none()));
    }
    for view in [View::ByShot, View::Trajectory, View::Orbit] {
        t.recent.control(Control::View(view));
        let (text, _) = draw(&mut t, false);
        assert!(text.contains("Recent injections · LIVE"));
        if path.is_some() {
            println!("{text}");
        }
    }
}

#[test]
fn eighty_columns_keep_the_selected_shot_and_complete_age_at_full_depth() {
    let snap: Snapshot = serde_json::from_value(fixture()).unwrap();
    let text = status_header(
        200,
        200,
        "PAUSED",
        Some((&snap.shots[0], 198)),
        Some(3000),
        3. + 26.3 * 3600.,
        80,
    );
    assert!(text.chars().count() <= 80, "{text}");
    assert!(
        text.contains("200/200 beam shots · #199 ") && text.contains("0000Z"),
        "{text}"
    );
    assert!(text.ends_with(" · newest 26.3h ago"), "{text}");
}
