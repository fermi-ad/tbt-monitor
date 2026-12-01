use super::*;

fn captured() -> (SpillInput, Optics) {
    let mut traces = Vec::new();
    let mut optics = Optics::new();
    for (plane, q0, q1) in [("H", 0.6512, 0.6587), ("V", 0.7335, 0.7270)] {
        for j in 0..24 {
            let id = format!("{plane}P{:03}", j + 101);
            let angle = j as f64 * 0.73;
            let model = Complex64::from_polar(1.0 + (j % 5) as f64 * 0.12, angle);
            optics.insert(id.clone(), model);
            let samples = (0..600)
                .map(|i| {
                    let q = if i < 220 { q0 } else { q1 };
                    let ph = std::f64::consts::TAU * q * i as f64;
                    (100.0 + (Complex64::from_polar(1.0, ph) * model).re) as f32
                })
                .collect();
            traces.push(TraceInput {
                id,
                plane: plane.into(),
                digitizer: format!("digit{}", j / 4),
                ring_order: j as f64,
                source_key: format!("position-{j}"),
                source_stream_id: "123-0".into(),
                intensity_stream_id: Some("123-0".into()),
                beam_threshold: 200.,
                samples,
                intensity: Some(vec![201.; 600]),
            });
        }
    }
    (
        SpillInput {
            schema_version: 1,
            acquisition_id: "spill_123".into(),
            source_time_ms: 123,
            captured_at_ms: 1000,
            synthetic: false,
            traces,
            warnings: vec![],
        },
        optics,
    )
}

fn archive_proof() -> BeamEvidence {
    BeamEvidence {
        passed: true,
        reason: "qualified_joint_beam_window".into(),
        gate_version: "raw-intensity-fixed-pairs-v1".into(),
        window_start: Some(0),
        window_end: Some(512),
        joint_supported_turns: 511,
        channels: vec![],
        digitizers: vec![],
        houses: vec![],
        thresholds: BTreeMap::new(),
    }
}

#[test]
fn signed_windows_are_prefix_invariant() {
    let (mut spill, optics) = captured();
    let result = measure_with(&spill, Evidence::Live, Ok(&optics));
    for (plane, delta) in [("H", 0.0075), ("V", -0.0065)] {
        let p = &result.planes[plane];
        assert_eq!(p.state, "valid", "{p:?}");
        assert!((p.delta_q.unwrap() - delta).abs() < 0.0001);
        assert_eq!(
            [
                p.early.turn_start_1,
                p.early.turn_stop_1,
                p.late.turn_start_1,
                p.late.turn_stop_1
            ],
            [2, 129, 338, 465]
        );
        assert_eq!((p.late.n_channels, p.late.n_digitizers), (24, 6));
        assert!(p.early.spatial_overlap.unwrap() > 0.999);
        assert!(p.early.mirror_overlap.unwrap() < 0.3);
    }
    for t in &mut spill.traces {
        t.samples.truncate(465);
        t.samples[0] = f32::NAN;
        t.samples[129..337].fill(f32::INFINITY);
        t.intensity.as_mut().unwrap().truncate(465);
    }
    spill.traces.reverse();
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        serde_json::to_value(measure_with(&spill, Evidence::Live, Ok(&optics))).unwrap()
    );
}

#[test]
fn live_beam_and_mode_are_qualified_per_member_and_window() {
    let (mut spill, optics) = captured();
    spill.traces[0].intensity = None;
    spill.traces[1].intensity_stream_id = Some("122-1".into());
    spill.traces[2].intensity.as_mut().unwrap()[337] = f32::NAN;
    // Six unsupported turns pass the 95% cut; seven fail it.
    spill.traces[3].intensity.as_mut().unwrap()[337..343].fill(0.);
    spill.traces[4].intensity.as_mut().unwrap()[337..344].fill(0.);
    let p = &measure_with(&spill, Evidence::Live, Ok(&optics)).planes["H"];
    assert_eq!(p.state, "valid", "{p:?}");
    assert_eq!((p.early.n_channels, p.late.n_channels), (22, 20));
    assert_eq!(
        (
            p.late.n_missing_intensity,
            p.late.n_invalid_intensity,
            p.late.n_weak_beam
        ),
        (2, 1, 1)
    );
    spill.traces[5].intensity = None;
    let p = &measure_with(&spill, Evidence::Live, Ok(&optics)).planes["H"];
    assert_eq!(p.state, "suppressed");
    assert!(p.early.q.is_some() && p.late.q.is_none() && p.delta_q.is_none());
    assert!(p.late.reasons.iter().any(|r| r == "insufficient_channels"));
    spill.synthetic = true;
    let result = measure_with(&spill, Evidence::Live, Ok(&optics));
    assert!(result.planes.values().all(|p| p.delta_q.is_none()));
    assert!(result.planes["V"].early.numerical_passed);
}

#[test]
fn archive_support_is_distinct_from_per_channel_beam() {
    let (mut spill, optics) = captured();
    for t in &mut spill.traces {
        t.intensity = None;
        t.intensity_stream_id = None;
    }
    assert_eq!(
        measure_with(&spill, Evidence::Live, Ok(&optics)).planes["V"].state,
        "suppressed"
    );
    let mut proof = archive_proof();
    let r = measure_with(&spill, Evidence::Archive(&proof), Ok(&optics));
    assert_eq!(r.beam_evidence, "archive_gate");
    assert_eq!(r.planes["V"].state, "valid");
    proof.window_end = Some(464);
    let p = &measure_with(&spill, Evidence::Archive(&proof), Ok(&optics)).planes["H"];
    assert!(p.early.q.is_some() && p.late.q.is_none() && p.late.numerical_passed);
    proof.passed = false;
    assert!(
        measure_with(&spill, Evidence::Archive(&proof), Ok(&optics)).planes["H"]
            .early
            .q
            .is_none()
    );
}

#[test]
fn mirror_pick_and_unavailable_calibration_are_rejected() {
    let (spill, mut optics) = captured();
    for m in optics.values_mut() {
        *m = m.conj();
    }
    let r = measure_with(&spill, Evidence::Live, Ok(&optics));
    assert_eq!(r.planes["H"].state, "suppressed");
    assert!(r.planes["H"].late.candidate_q.is_some());
    assert!(
        r.planes["H"]
            .late
            .reasons
            .iter()
            .any(|r| r == "ambiguous_spatial_phase")
    );
    let missing = measure_with(&spill, Evidence::Live, Err("optics_checksum_mismatch"));
    assert_eq!(missing.optics_table_sha256, None);
    assert_eq!(missing.planes["V"].state, "unavailable");
    assert!(
        missing.planes["V"]
            .late
            .reasons
            .iter()
            .any(|r| r == "optics_checksum_mismatch")
    );
}

#[test]
fn site_table_checks_bytes_and_converts_centimeters_to_meters() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("optics.csv");
    let bytes = b"bpm,beta_cm,phase_turns\nHP101,900,0.25\n";
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(
        load_optics(&path, OPTICS_TABLE_SHA256),
        Err("optics_checksum_mismatch")
    );
    let digest = format!("{:x}", Sha256::digest(bytes));
    let table = load_optics(&path, &digest).unwrap();
    assert!((table["HP101"] - Complex64::new(0., 3.)).norm() < 1e-12);
}

#[test]
fn short_record_retains_early_measurement_and_digitizer_gate_fails_closed() {
    let (mut spill, optics) = captured();
    for t in &mut spill.traces {
        t.samples.truncate(464);
    }
    let r = measure_with(&spill, Evidence::Live, Ok(&optics));
    let p = &r.planes["H"];
    assert!(p.early.q.is_some() && p.late.q.is_none() && p.delta_q.is_none());
    assert_eq!(p.state, "unavailable");
    for t in &mut spill.traces {
        t.digitizer = "one-board".into();
    }
    assert!(
        measure_with(&spill, Evidence::Live, Ok(&optics)).planes["H"]
            .early
            .reasons
            .iter()
            .any(|r| r == "insufficient_digitizers")
    );
}

#[test]
fn one_missing_member_leaves_twenty_beam_qualified_bpms_on_four_boards() {
    let (mut input, optics) = captured();
    input.traces.truncate(21); // all horizontal
    for (i, trace) in input.traces.iter_mut().enumerate() {
        trace.digitizer = format!("digit{}", i % 4);
    }
    input.traces[0].intensity = None;
    let r = measure_with(&input, Evidence::Live, Ok(&optics));
    assert_eq!(r.planes["H"].state, "valid");
    assert_eq!(r.planes["V"].state, "unavailable");
    for w in [&r.planes["H"].early, &r.planes["H"].late] {
        assert_eq!(
            (w.n_channels, w.n_digitizers, w.n_missing_intensity),
            (20, 4, 1)
        );
        assert_eq!(w.n_usable_positions, 21);
        assert!(w.q.is_some() && w.numerical_passed);
    }

    // Equal to the producer threshold is unqualified. Seven such turns in a
    // 128-turn window leave 121 supported turns, one short of the 95% gate.
    input.traces[1].intensity.as_mut().unwrap()[337..344].fill(200.);
    let r = measure_with(&input, Evidence::Live, Ok(&optics));
    let p = &r.planes["H"];
    assert_eq!(p.state, "suppressed");
    assert!(p.early.q.is_some() && p.late.q.is_none() && p.delta_q.is_none());
    assert_eq!(
        (p.late.n_channels, p.late.n_digitizers, p.late.n_weak_beam),
        (19, 4, 1)
    );
}

#[test]
fn historical_replay_preserves_acquisition_clock_and_archive_evidence() {
    let (mut input, optics) = captured();
    input.source_time_ms = 1_795_290_421_223;
    input.captured_at_ms = input.source_time_ms + 86_400_000;
    input.acquisition_id = format!("spill_{}", input.source_time_ms);
    for t in &mut input.traces {
        t.intensity = None;
        t.intensity_stream_id = None;
    }
    let result = measure_with(&input, Evidence::Archive(&archive_proof()), Ok(&optics));
    assert_eq!(result.source_time_ms, 1_795_290_421_223);
    assert_eq!(result.acquisition_id, "spill_1795290421223");
    assert_eq!(result.beam_evidence, "archive_gate");
    assert_eq!(result.algorithm, ALGORITHM);
    assert_eq!(result.planes["H"].state, "valid");
    assert_eq!(
        measure_with(&input, Evidence::Live, Ok(&optics)).planes["H"].state,
        "suppressed"
    );
}
