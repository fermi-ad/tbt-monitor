use super::*;
use crate::archive::gate::ModeSample;

fn fixture_modes(source_ms: u64) -> InjectionModes {
    let policy = ArchivePolicy::default();
    let (start, end) = waveform_mode_interval(source_ms, source_ms, 600, &policy);
    let samples = [start, end].map(|ms| ModeSample {
        id: format!("{ms}-0"),
        ms,
        value: Some(0),
    });
    InjectionModes {
        interval_start_ms: start,
        interval_end_ms: end,
        global: qualify_state_history(&samples, start, end),
        digitizers: (0..6)
            .map(|j| {
                (
                    format!("digit{j}"),
                    qualify_periodic_history(&samples, start, end, policy.mode_max_gap_ms),
                )
            })
            .collect(),
    }
}
fn live(input: &SpillInput, optics: Result<&Optics, &str>) -> InjectionResult {
    measure_with(
        input,
        Evidence::Live(input.injection_modes.as_ref()),
        optics,
    )
}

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
            injection_modes: Some(fixture_modes(123)),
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
    let result = live(&spill, Ok(&optics));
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
        serde_json::to_value(live(&spill, Ok(&optics))).unwrap()
    );
}

#[test]
fn version_two_lattice_cutoff_applies_to_both_fit_products() {
    let (input, optics) = captured();
    for (expected_overlap, accepted) in [(0.70_f64, true), (0.55_f64, false)] {
        let mut perturbed = optics.clone();
        let phase_error = expected_overlap.acos();
        for trace in &input.traces {
            let sign = if (trace.ring_order as usize).is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            *perturbed.get_mut(&trace.id).unwrap() *=
                Complex64::from_polar(1.0, sign * phase_error);
        }
        let fixed = live(&input, Ok(&perturbed));
        let trajectory = early_trajectory_with(
            &input,
            Evidence::Live(fixed.mode_evidence.as_ref()),
            Ok(&perturbed),
        );
        assert_eq!(fixed.algorithm, ALGORITHM);
        for plane in ["H", "V"] {
            let result = &fixed.planes[plane];
            assert_eq!(result.delta_q.is_some(), accepted);
            for window in [&result.early, &result.late] {
                let fitted_overlap = window.spatial_overlap.unwrap();
                assert!((fitted_overlap - expected_overlap).abs() < 0.01);
                assert_eq!(window.q.is_some(), accepted);
                assert_eq!(
                    window.reasons.iter().any(|r| r == "low_spatial_overlap"),
                    !accepted
                );
                let point = trajectory[plane]
                    .iter()
                    .find(|p| p.turn_start_1 == window.turn_start_1)
                    .unwrap();
                assert_eq!(point.q, window.q);
                assert_eq!(point.reasons, window.reasons);
            }
        }
    }
}

#[test]
fn sliding_windows_match_fixed_measurements_and_rejections() {
    let (mut input, optics) = captured();
    for trace in &mut input.traces {
        trace.samples[0] = f32::NAN;
        if trace.plane == "V" {
            trace.intensity.as_mut().unwrap()[337..344].fill(0.);
        }
    }
    let fixed = live(&input, Ok(&optics));
    let series = early_trajectory_with(
        &input,
        Evidence::Live(fixed.mode_evidence.as_ref()),
        Ok(&optics),
    );
    assert!(fixed.planes["H"].delta_q.is_some());
    assert!(fixed.planes["V"].early.q.is_some());
    assert!(fixed.planes["V"].late.q.is_none());
    for plane in ["H", "V"] {
        let points = &series[plane];
        assert_eq!(points.len(), 37);
        for window in [&fixed.planes[plane].early, &fixed.planes[plane].late] {
            let point = points
                .iter()
                .find(|point| point.turn_start_1 == window.turn_start_1)
                .expect("both original windows are on the sliding grid");
            assert_eq!(point.turn_stop_1, window.turn_stop_1);
            assert_eq!(point.q, window.q);
            assert_eq!(point.reasons, window.reasons);
        }
        let last = points.last().unwrap();
        assert_eq!([last.turn_start_1, last.turn_stop_1], [866, 993]);
        assert!(last.q.is_none(), "the record ends at turn 600");
    }
}

#[test]
fn numeric_archive_prefix_matches_live_steady_tune() {
    let (mut input, optics) = captured();
    let original_turns = EARLY_TUNE_MAX_TURN + EARLY_TUNE_STEP_TURNS;
    for trace in &mut input.traces {
        let q = if trace.plane == "H" { 0.6512 } else { 0.7335 };
        trace.samples = (0..original_turns)
            .map(|i| {
                let phase = std::f64::consts::TAU * q * i as f64;
                (100. + (Complex64::from_polar(1., phase) * optics[&trace.id]).re) as f32
            })
            .collect();
        trace.beam_threshold += trace.ring_order;
        trace.intensity = Some(vec![(trace.beam_threshold + 1.) as f32; original_turns]);
    }
    let modes = checked_modes(
        &input,
        input.injection_modes.as_ref().unwrap(),
        &ArchivePolicy::default(),
    );
    assert!(modes.global.qualified);
    let live = early_trajectory_with(&input, Evidence::Live(Some(&modes)), Ok(&optics));

    let mut prefix = input.clone();
    prefix.injection_modes = Some(modes);
    for trace in &mut prefix.traces {
        trace.samples.truncate(EARLY_TUNE_MAX_TURN);
        trace
            .intensity
            .as_mut()
            .unwrap()
            .truncate(EARLY_TUNE_MAX_TURN);
    }
    let refit = |input: &SpillInput, optics: &Optics| {
        early_trajectory_with(
            input,
            Evidence::Live(input.injection_modes.as_ref()),
            Ok(optics),
        )
    };
    assert!(has_refittable_numeric_prefix(&prefix));
    let series = refit(&prefix, &optics);
    assert_eq!(series, live);
    for (plane, expected) in [("H", 0.6512), ("V", 0.7335)] {
        let points = &series[plane];
        assert_eq!(points.len(), 37);
        assert_eq!(points.first().unwrap().turn_start_1, 2);
        assert_eq!(points.last().unwrap().turn_stop_1, 993);
        for p in points {
            assert!(p.reasons.is_empty(), "{p:?}");
            assert!((p.q.unwrap() - expected).abs() < 0.0001, "{p:?}");
        }
    }

    let mut wrong_optics = optics.clone();
    for trace in &prefix.traces {
        let sign = if (trace.ring_order as usize).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };
        *wrong_optics.get_mut(&trace.id).unwrap() *=
            Complex64::from_polar(1.0, sign * 0.55_f64.acos());
    }
    let poor_quality = refit(&prefix, &wrong_optics);

    for trace in &mut prefix.traces {
        if trace.plane == "H" {
            trace.intensity.as_mut().unwrap().truncate(512);
        } else {
            trace.beam_threshold += 1.; // Equality fails the beam threshold.
        }
    }
    let changed = refit(&prefix, &optics);
    assert_eq!(changed["H"][0], live["H"][0]);
    let short = changed["H"].last().unwrap();
    let weak = changed["V"].last().unwrap();
    let quality = poor_quality["H"].last().unwrap();
    for (point, expected_reason) in [
        (short, "missing_paired_intensity"),
        (weak, "weak_beam"),
        (quality, "low_spatial_overlap"),
    ] {
        assert_eq!(point.q, None);
        assert!(
            point.reasons.iter().any(|reason| reason == expected_reason),
            "{point:?}"
        );
        assert_eq!(
            point
                .reasons
                .iter()
                .any(|reason| reason == "missing_paired_intensity"),
            expected_reason == "missing_paired_intensity"
        );
    }

    let gate = archive_proof();
    let position_only = position_only_with(&prefix, &gate, &optics);
    for ((plane, _), position) in PLANES.into_iter().zip(position_only) {
        assert_eq!(position.scheduled, 37);
        assert_eq!(position.accepted, 37);
        assert_eq!(position.accepted_inside_gate, 16);
        assert!(position.quality_reasons.is_empty());
        assert_eq!(
            position.q,
            series[plane]
                .iter()
                .map(|point| point.q)
                .collect::<Vec<_>>()
        );
    }
    let [poor_position_h, _] = position_only_with(&prefix, &gate, &wrong_optics);
    assert_eq!(poor_position_h.q.last(), Some(&None));
    assert!(
        poor_position_h
            .quality_reasons
            .contains_key("low_spatial_overlap")
    );
    assert!(
        !poor_position_h
            .quality_reasons
            .contains_key(ARCHIVE_COVERAGE_GAP)
    );
}

#[test]
fn sliding_archive_fit_skips_windows_outside_recorded_beam_evidence() {
    let (input, optics) = captured();
    let mut proof = archive_proof();
    proof.window_end = Some(464);
    let series = early_trajectory_with(&input, Evidence::Archive(&proof), Ok(&optics));
    for points in series.values() {
        assert!(points[0].q.is_some());
        let rejected = &points[14];
        assert_eq!([rejected.turn_start_1, rejected.turn_stop_1], [338, 465]);
        assert_eq!(rejected.q, None);
        assert_eq!(rejected.reasons, [ARCHIVE_COVERAGE_GAP]);
    }
    let failed_optics = early_trajectory_with(
        &input,
        Evidence::Archive(&proof),
        Err("optics_checksum_mismatch"),
    );
    assert_eq!(failed_optics["H"][0].reasons, ["optics_checksum_mismatch"]);
    assert_eq!(failed_optics["H"][14].reasons, [ARCHIVE_COVERAGE_GAP]);
}

#[test]
fn per_bpm_archive_reproduces_both_live_planes_and_window_specific_gaps() {
    use crate::archive::gate::SourceIntensitySupport;

    let (mut live_spill, optics) = captured();
    for (i, trace) in live_spill.traces.iter_mut().enumerate() {
        let q = if trace.plane == "H" { 0.6512 } else { 0.7335 };
        trace.samples = (0..EARLY_TUNE_MAX_TURN)
            .map(|turn| {
                let phase = std::f64::consts::TAU * q * turn as f64;
                (100. + (Complex64::from_polar(1., phase) * optics[&trace.id]).re) as f32
            })
            .collect();
        let mut intensity = vec![201.; EARLY_TUNE_MAX_TURN];
        if i % 24 < 5 {
            if trace.plane == "H" {
                intensity[630..650].fill(200.); // equality fails the beam threshold
            } else {
                intensity[630] = f32::NAN; // even one nonfinite sample rejects this window
            }
        }
        if i % 24 == 5 {
            intensity[337..343].fill(0.); // six bad turns still meet 95 percent
        }
        trace.intensity = Some(intensity);
    }
    // Both data sources must exclude a board that lacks qualified mode evidence.
    live_spill
        .injection_modes
        .as_mut()
        .unwrap()
        .digitizers
        .remove("digit5");
    let masks = live_spill
        .traces
        .iter()
        .map(|t| {
            (
                t.id.clone(),
                SourceIntensitySupport::from_raw(
                    &t.source_stream_id,
                    t.intensity_stream_id.as_ref().unwrap(),
                    t.beam_threshold,
                    t.intensity.as_ref().unwrap(),
                )
                .unwrap(),
            )
        })
        .collect();
    let pairs = EarlyIntensityEvidence::from_sources(masks).unwrap();
    let mut archive = live_spill.clone();
    for trace in &mut archive.traces {
        trace.intensity = None;
        trace.intensity_stream_id = None;
    }
    let fixed_live = live(&live_spill, Ok(&optics));
    let fixed_archive = measure_with(
        &archive,
        Evidence::ArchivePaired(archive.injection_modes.as_ref(), &pairs),
        Ok(&optics),
    );
    assert_eq!(fixed_archive.beam_evidence, ARCHIVE_PAIRED_INTENSITY);
    assert_eq!(
        serde_json::to_value(&fixed_live.planes).unwrap(),
        serde_json::to_value(&fixed_archive.planes).unwrap()
    );
    let early_live = early_trajectory_with(
        &live_spill,
        Evidence::Live(fixed_live.mode_evidence.as_ref()),
        Ok(&optics),
    );
    let early_archive = early_trajectory_with(
        &archive,
        Evidence::ArchivePaired(fixed_archive.mode_evidence.as_ref(), &pairs),
        Ok(&optics),
    );
    assert_eq!(early_archive, early_live);
    for (plane, reason) in [("H", "weak_beam"), ("V", "invalid_intensity")] {
        assert_eq!(fixed_archive.planes[plane].early.n_unqualified_mode, 4);
        assert_eq!(fixed_archive.planes[plane].late.n_channels, 20);
        let points = &early_archive[plane];
        assert!(
            points
                .iter()
                .filter(|p| p.turn_start_1 <= 631 && p.turn_stop_1 >= 649)
                .any(|p| p.q.is_none() && p.reasons.iter().any(|r| r == reason))
        );
        assert_eq!(points.last().unwrap().turn_stop_1, 993);
        assert!(points.last().unwrap().q.is_some());
    }
    // Only 19 vertical partners survive in this legacy recovery. Horizontal
    // late fits can still be added and the original in-gate results stay intact.
    let mut partial = BTreeMap::new();
    for trace in live_spill
        .traces
        .iter()
        .filter(|t| t.plane == "H" || t.ring_order < 19.)
    {
        partial.insert(
            trace.id.clone(),
            pairs
                .recorded_source(&trace.id, &trace.source_stream_id)
                .unwrap()
                .clone(),
        );
    }
    let partial = EarlyIntensityEvidence::from_sources(partial).unwrap();
    let gate = archive_proof();
    let old = early_trajectory_with(&archive, Evidence::Archive(&gate), Ok(&optics));
    let extended = extended_trajectory_with(
        &archive,
        &gate,
        Evidence::ArchivePaired(fixed_archive.mode_evidence.as_ref(), &partial),
        Ok(&optics),
    );
    assert_eq!(extended["V"], old["V"]);
    for (before, after) in old["H"].iter().zip(&extended["H"]) {
        if after.beam_evidence.is_some() {
            assert!(
                before
                    .reasons
                    .iter()
                    .any(|reason| reason == ARCHIVE_COVERAGE_GAP)
            );
            assert_eq!(after.n_channels, Some(20));
        } else {
            assert_eq!(before, after);
        }
    }
    assert_eq!(
        extended["H"].last().unwrap().q,
        early_live["H"].last().unwrap().q
    );
    assert_eq!(
        extended["H"].last().unwrap().beam_evidence.as_deref(),
        Some(ARCHIVE_PAIRED_INTENSITY)
    );
    // A compact mask cannot qualify a different position stream or threshold.
    archive.traces[0].source_stream_id = "123-9".into();
    archive.traces[24].beam_threshold = 199.;
    let mismatch = measure_with(
        &archive,
        Evidence::ArchivePaired(archive.injection_modes.as_ref(), &pairs),
        Ok(&optics),
    );
    for plane in ["H", "V"] {
        let early = &mismatch.planes[plane].early;
        assert!(early.q.is_none());
        assert_eq!((early.n_channels, early.n_missing_intensity), (19, 1));
    }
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
    let p = &live(&spill, Ok(&optics)).planes["H"];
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
    let p = &live(&spill, Ok(&optics)).planes["H"];
    assert_eq!(p.state, "suppressed");
    assert!(p.early.q.is_some() && p.late.q.is_none() && p.delta_q.is_none());
    assert!(p.late.reasons.iter().any(|r| r == "insufficient_channels"));
    spill.synthetic = true;
    let result = live(&spill, Ok(&optics));
    assert!(result.planes.values().all(|p| p.delta_q.is_none()));
    assert_eq!(result.planes["V"].early.n_unqualified_mode, 24);
    assert!(!result.planes["V"].early.numerical_passed);
}

#[test]
fn archive_support_is_distinct_from_per_channel_beam() {
    let (mut spill, optics) = captured();
    for t in &mut spill.traces {
        t.intensity = None;
        t.intensity_stream_id = None;
    }
    assert_eq!(live(&spill, Ok(&optics)).planes["V"].state, "suppressed");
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
    let r = live(&spill, Ok(&optics));
    assert_eq!(r.planes["H"].state, "suppressed");
    assert!(r.planes["H"].late.candidate_q.is_some());
    assert!(
        r.planes["H"]
            .late
            .reasons
            .iter()
            .any(|r| r == "ambiguous_spatial_phase")
    );
    let missing = live(&spill, Err("optics_checksum_mismatch"));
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
    let r = live(&spill, Ok(&optics));
    let p = &r.planes["H"];
    assert!(p.early.q.is_some() && p.late.q.is_none() && p.delta_q.is_none());
    assert_eq!(p.state, "unavailable");
    for t in &mut spill.traces {
        t.digitizer = "digit0".into();
    }
    assert!(
        live(&spill, Ok(&optics)).planes["H"]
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
    let r = live(&input, Ok(&optics));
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
    let r = live(&input, Ok(&optics));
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
    input.injection_modes = Some(fixture_modes(input.source_time_ms));
    for t in &mut input.traces {
        t.source_stream_id = format!("{}-0", input.source_time_ms);
        t.intensity = None;
        t.intensity_stream_id = None;
    }
    let result = measure_with(&input, Evidence::Archive(&archive_proof()), Ok(&optics));
    assert_eq!(result.source_time_ms, 1_795_290_421_223);
    assert_eq!(result.acquisition_id, "spill_1795290421223");
    assert_eq!(result.beam_evidence, "archive_gate");
    assert_eq!(result.algorithm, ALGORITHM);
    assert_eq!(result.planes["H"].state, "valid");
    assert_eq!(live(&input, Ok(&optics)).planes["H"].state, "suppressed");
}

#[test]
fn unknown_boards_are_excluded_before_quality_support_and_duplicate_checks() {
    let (mut input, optics) = captured();
    let modes = input.injection_modes.as_mut().unwrap();
    modes.digitizers.remove("digit0");
    // This rejected board must not poison the independently usable boards.
    input.traces[0].id = input.traces[4].id.clone();
    input.traces[0].intensity = None;
    input.traces[1].samples.clear();
    let result = live(&input, Ok(&optics));
    let board = &result.mode_evidence.as_ref().unwrap().digitizers["digit0"];
    assert!(!board.qualified);
    assert_eq!(board.reason, "missing_digitizer_mode_history");
    assert_eq!(result.planes["H"].state, "valid");
    for w in [&result.planes["H"].early, &result.planes["H"].late] {
        assert_eq!(
            (
                w.n_unqualified_mode,
                w.n_usable_positions,
                w.n_channels,
                w.n_digitizers
            ),
            (4, 20, 20, 5)
        );
        assert_eq!((w.n_missing_intensity, w.n_short_position), (0, 0));
        assert_eq!(w.contributing_sources.len(), 20);
        assert!(
            w.contributing_sources
                .iter()
                .all(|s| s.digitizer != "digit0"
                    && s.source_stream_id == "123-0"
                    && s.intensity_stream_id.as_deref() == Some("123-0"))
        );
    }
    // A serialized positive flag without its actual periodic brackets is unknown.
    input
        .injection_modes
        .as_mut()
        .unwrap()
        .digitizers
        .get_mut("digit1")
        .unwrap()
        .samples
        .pop();
    let result = live(&input, Ok(&optics));
    assert_eq!(
        result.mode_evidence.as_ref().unwrap().digitizers["digit1"].reason,
        "missing_mode_trailing_sample"
    );
    let w = &result.planes["H"].early;
    assert_eq!(
        (w.n_unqualified_mode, w.n_channels, w.n_digitizers),
        (8, 16, 4)
    );
    assert!(w.q.is_none() && w.reasons.iter().any(|r| r == "unqualified_digitizer_mode"));
}

#[test]
fn absent_legacy_or_uncovered_mode_proof_cannot_contribute() {
    let (mut input, optics) = captured();
    let mut serialized = serde_json::to_value(&input).unwrap();
    serialized
        .as_object_mut()
        .unwrap()
        .remove("injection_modes");
    let legacy: SpillInput = serde_json::from_value(serialized).unwrap();
    let result = live(&legacy, Ok(&optics));
    assert!(result.mode_evidence.is_none());
    let w = &result.planes["H"].early;
    assert!(w.reasons.iter().any(|r| r == "missing_mode_evidence"));
    assert_eq!(
        (w.n_usable_positions, w.n_channels, w.n_unqualified_mode),
        (0, 0, 24)
    );
    let modes = input.injection_modes.as_mut().unwrap();
    modes.interval_end_ms -= 1;
    let result = live(&input, Ok(&optics));
    assert_eq!(
        result.mode_evidence.unwrap().global.reason,
        "mode_interval_does_not_cover_acquisition"
    );
    assert!(
        result
            .planes
            .values()
            .all(|p| p.early.contributing_sources.is_empty() && p.late.q.is_none())
    );
    input.injection_modes = Some(fixture_modes(123));
    input.injection_modes.as_mut().unwrap().global.samples[0].value = Some(1);
    let result = live(&input, Ok(&optics));
    assert_eq!(
        result.mode_evidence.unwrap().global.reason,
        "test_mode_enabled"
    );
    assert!(
        result.planes["V"]
            .late
            .reasons
            .iter()
            .any(|r| r == "unqualified_global_mode")
    );
}

#[test]
fn a_rejected_history_is_never_upgraded_by_retained_zero_samples() {
    let (mut input, optics) = captured();
    let board = input
        .injection_modes
        .as_mut()
        .unwrap()
        .digitizers
        .get_mut("digit0")
        .unwrap();
    board.qualified = false;
    board.reason = "mode_baseline_changed_during_retrieval".into();
    let result = live(&input, Ok(&optics));
    assert_eq!(result.planes["H"].late.n_channels, 20);
    assert_eq!(
        result.mode_evidence.unwrap().digitizers["digit0"].reason,
        "mode_baseline_changed_during_retrieval"
    );
}
