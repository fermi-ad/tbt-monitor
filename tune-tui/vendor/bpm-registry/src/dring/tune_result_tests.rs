use super::*;

/// PR #10's fixture: three windows a plane, the middle one low confidence.
fn fixture(generation: u64) -> TuneResult {
    let mut r = TuneResult {
        schema_version: 1,
        algorithm: "paper-best-n-v1".into(),
        generation,
        acquisition_id: format!("spill-{generation}"),
        source_time_ms: 100_000,
        processed_at_ms: 100_100,
        configuration_revision: 7,
        result_kind: "measured".into(),
        ..Default::default()
    };
    for (key, q) in [("H", 0.65), ("V", 0.71)] {
        let windows = (0..3)
            .map(|i| WindowResult {
                start_turn: 128 + i * 256,
                end_turn_exclusive: 640 + i * 256,
                center_turn: 384 + i * 256,
                q: if i == 1 { None } else { Some(q) },
                state: if i == 1 { "low_confidence" } else { "valid" }.into(),
                spectrum_power: vec![Some(0.1), Some(1.0), Some(0.2)],
                ..Default::default()
            })
            .collect();
        r.planes.insert(
            key.into(),
            PlaneResult {
                state: "valid".into(),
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

#[test]
fn the_fixture_round_trips_and_validates() {
    let text = serde_json::to_string(&fixture(3)).unwrap();
    let r = parse(&text).unwrap();
    assert_eq!(r.generation, 3);
    assert_eq!(r.planes["H"].windows.len(), 3);
    assert!(r.planes["H"].windows[0].ok());
    assert!(!r.planes["H"].windows[1].ok());
}

#[test]
fn a_valid_window_without_a_tune_is_not_ok() {
    let mut w = fixture(1).planes["H"].windows[0].clone();
    assert!(w.ok());
    w.q = None;
    assert!(!w.ok());
    w.q = Some(0.65);
    w.state = "ok".into();
    assert!(w.ok());
}

#[test]
fn spec_values_with_defaults() {
    let mut r = fixture(1);
    assert_eq!(r.stale_after_ms(), 30_000.0);
    assert_eq!(r.trajectory_band("H"), None);
    r.effective_spec = serde_json::json!({
        "quality": {"stale_after_ms": 5000},
        "planes": {"H": {"trajectory_band": [0.62, 0.68]}, "V": {"trajectory_band": [0.7, 0.7]}}
    });
    assert_eq!(r.stale_after_ms(), 5000.0);
    assert_eq!(r.trajectory_band("H"), Some([0.62, 0.68]));
    assert_eq!(r.trajectory_band("V"), None, "an empty band is no band");
}

#[test]
fn bad_results_say_why() {
    assert!(parse("{not json").is_err());
    assert_eq!(parse("{}").unwrap_err(), "unsupported result schema 0");
    let mut r = fixture(1);
    r.planes.get_mut("H").unwrap().spectrum_tune = vec![0.3, 0.2, 0.4];
    let e = parse(&serde_json::to_string(&r).unwrap()).unwrap_err();
    assert_eq!(e, "H: invalid frequency coordinates");
    let mut r = fixture(1);
    r.planes.get_mut("V").unwrap().windows[2]
        .spectrum_power
        .pop();
    let e = parse(&serde_json::to_string(&r).unwrap()).unwrap_err();
    assert_eq!(e, "V: spectrum axis/value length mismatch");
    let mut r = fixture(1);
    let p = r.planes.remove("H").unwrap();
    r.planes.insert("X".into(), p);
    let e = parse(&serde_json::to_string(&r).unwrap()).unwrap_err();
    assert_eq!(e, "unknown plane X");
}

#[test]
fn fold_maps_both_sides_onto_one() {
    assert!((fold(0.65) - 0.35).abs() < 1e-12);
    assert!((fold(0.35) - 0.35).abs() < 1e-12);
    assert!((fold(9.65) - 0.35).abs() < 1e-9);
    assert_eq!(fold(0.5), 0.5);
    assert_eq!(fold(0.0), 0.0);
}

#[test]
fn only_read_leaves_are_named() {
    assert_eq!(WATCHED, ["RESULT", "HEARTBEAT", "SOURCE_AGE_MS", "STATE"]);
    assert_eq!(pv("RESULT"), "DR:BPM:TUNE:RESULT");
}
