use super::super::injection::{
    ALGORITHM, ARCHIVE_PAIRED_INTENSITY, EARLY_TUNE_ALGORITHM, EXTENDED_ARCHIVE_GATE,
    LEGACY_ALGORITHM, LEGACY_EARLY_TUNE_ALGORITHM,
};
use super::super::{MeasurementSpec, PlaneResult, WindowResult};
use super::*;
use std::path::Path;

fn shot(n: u64) -> BeamShot {
    // Keep the old on-disk length to exercise reads across the upgrade.
    let mut h = vec![f32::NAN; LEGACY_LAST_TURN - FIRST + 1];
    h[0] = 1.0;
    h[127] = 3.0;
    h[336] = 8.0;
    h[463] = 12.0;
    BeamShot {
        id: format!("live-{n}"),
        source_time_ms: n,
        sources: vec![SourceProvenance {
            id: "HP101".into(),
            source_key: "position-1".into(),
            source_stream_id: format!("{n}-0"),
            intensity_stream_id: Some(format!("{n}-0")),
            sample_count: 465,
            intensity_sample_count: Some(465),
        }],
        orbit_evidence: "live_paired_intensity".into(),
        calibration_sha256: Some("d".repeat(64)),
        bpms: [
            ("H".into(), vec!["HP101".into()]),
            ("V".into(), vec!["VP204".into()]),
        ]
        .into(),
        positions: [("H".into(), vec![h]), ("V".into(), vec![vec![]])].into(),
        injection: None,
    }
}

fn long(shot: &BeamShot, gen_: u64, q: f64) -> TuneResult {
    TuneResult {
        schema_version: 1,
        algorithm: "test".into(),
        software_version: "test".into(),
        generation: gen_,
        acquisition_id: shot.id.clone(),
        source_time_ms: shot.source_time_ms,
        processed_at_ms: 100,
        configuration_revision: 1,
        result_kind: "live".into(),
        synthetic: false,
        processing_ms: 1,
        superseded_acquisitions: 0,
        effective_spec: MeasurementSpec::default(),
        injection: None,
        sources: shot.sources.clone(),
        planes: [(
            "H".into(),
            PlaneResult {
                windows: vec![
                    WindowResult {
                        start_turn: 0,
                        end_turn_exclusive: 4096,
                        state: "valid".into(),
                        q: Some(q),
                        ..Default::default()
                    },
                    WindowResult {
                        start_turn: 256,
                        end_turn_exclusive: 4352,
                        q: None,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        )]
        .into(),
        warnings: vec![],
    }
}

fn fixed(shot: &BeamShot, algorithm: &str, early_q: f64, late_q: Option<f64>) -> InjectionResult {
    use super::super::injection::{InjectionPlane, InjectionWindow};

    let window = |start, q: Option<f64>| InjectionWindow {
        turn_start_1: start,
        turn_stop_1: start + 127,
        q,
        candidate_q: Some(q.unwrap_or(0.658)),
        spatial_overlap: Some(if q.is_some() { 0.9 } else { 0.7 }),
        mirror_overlap: Some(0.1),
        prominence_db: Some(10.),
        support_fraction: Some(0.9),
        split_abs_dq: Some(0.),
        n_channels: 24,
        n_digitizers: 6,
        n_unqualified_mode: 0,
        n_usable_positions: 24,
        n_missing_optics_or_digitizer: 0,
        n_short_position: 0,
        n_nonfinite_position: 0,
        n_flat_position: 0,
        n_missing_intensity: 0,
        n_invalid_intensity: 0,
        n_weak_beam: 0,
        contributing_bpms: vec![],
        contributing_sources: vec![],
        numerical_passed: q.is_some(),
        reasons: if q.is_some() {
            vec![]
        } else {
            vec!["low_spatial_overlap".into()]
        },
    };
    InjectionResult {
        schema_version: 1,
        algorithm: algorithm.into(),
        acquisition_id: shot.id.clone(),
        source_time_ms: shot.source_time_ms,
        beam_evidence: match shot.orbit_evidence.as_str() {
            "archive_gate" => "archive_gate",
            ARCHIVE_PAIRED_INTENSITY => ARCHIVE_PAIRED_INTENSITY,
            _ => "paired_live_intensity",
        }
        .into(),
        mode_evidence: None,
        optics_table_sha256: None,
        planes: [(
            "H".into(),
            InjectionPlane {
                delta_q: late_q.map(|q| q - early_q),
                state: if late_q.is_some() {
                    "valid"
                } else {
                    "suppressed"
                }
                .into(),
                reasons: vec![],
                early: window(2, Some(early_q)),
                late: window(338, late_q),
            },
        )]
        .into(),
    }
}

fn page(dir: &Path, limit: usize, slice: OrbitSlice) -> Result<Page> {
    let Read::Page(p) = read(dir, limit, slice, None)? else {
        unreachable!()
    };
    Ok(p)
}

fn early_tunes(q: f64) -> EarlyTuneTrajectory {
    use super::super::injection::{
        EARLY_TUNE_FIRST_TURN, EARLY_TUNE_STEP_TURNS, EARLY_TUNE_WINDOW_TURNS,
    };
    let points: Vec<_> = (EARLY_TUNE_FIRST_TURN
        ..=EARLY_TUNE_MAX_TURN - EARLY_TUNE_WINDOW_TURNS + 1)
        .step_by(EARLY_TUNE_STEP_TURNS)
        .map(|start| EarlyTunePoint {
            turn_start_1: start,
            beam_evidence: None,
            n_channels: None,
            turn_stop_1: start + EARLY_TUNE_WINDOW_TURNS - 1,
            q: (start != 26).then_some(q),
            reasons: if start == 26 {
                vec!["low_spatial_overlap".into()]
            } else {
                vec![]
            },
        })
        .collect();
    [("H".into(), points.clone()), ("V".into(), points)].into()
}

#[test]
fn gate_order_readonly_masks_windows_and_revisions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let empty = page(dir, 20, OrbitSlice::Early)?;
    assert!(empty.shots.is_empty());
    assert_eq!(std::fs::read_dir(dir)?.count(), 0);
    upsert_shot(dir, &shot(200))?;
    upsert_shot(dir, &shot(100))?;
    let early = page(dir, 20, OrbitSlice::Early)?;
    assert_eq!(early.shots[0].id, "live-100");
    let h = &early.shots[0].planes["H"];
    assert_eq!(h.orbit, [Some(2.)]);
    assert_eq!(h.tune.delta, None);
    assert_eq!(early.shots[0].planes["V"].orbit, [None]);
    assert_eq!(
        page(dir, 1, OrbitSlice::Late)?.shots[0].planes["H"].orbit,
        [Some(10.)]
    );
    for (turn, value) in [
        (2, Some(1.)),
        (129, Some(3.)),
        (338, Some(8.)),
        (339, None),
        (465, Some(12.)),
    ] {
        assert_eq!(
            page(dir, 1, OrbitSlice::Turn(turn))?.shots[0].planes["H"].orbit,
            [value]
        );
    }
    assert!(read(dir, 1, OrbitSlice::Turn(466), None).is_err());
    upsert_shot(dir, &shot(100))?;
    assert!(matches!(
        read(dir, 20, OrbitSlice::Early, Some(&early.revision))?,
        Read::Unchanged(_)
    ));
    assert!(matches!(
        read(dir, 20, OrbitSlice::Late, Some(&early.revision))?,
        Read::Page(_)
    ));
    Ok(())
}

#[test]
fn shared_range_preserves_legacy_rows_and_reports_exact_bpm_support() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    upsert_shot(dir, &shot(100))?;
    let range = OrbitSlice::Range {
        start: 465,
        end: 512,
    };
    let before = page(dir, 2, range)?;
    assert_eq!(before.shots[0].planes["H"].orbit, [Some(12.)]);
    assert_eq!(before.shots[0].planes["H"].orbit_counts, [1]);
    assert_eq!(before.shots[0].planes["V"].orbit, [None]);
    assert_eq!(before.shots[0].planes["V"].orbit_counts, [0]);

    let mut extended = shot(200);
    let h = &mut extended.positions.get_mut("H").unwrap()[0];
    h.resize(MAX_ORBIT_SAMPLES, f32::NAN);
    h[466 - FIRST] = 20.;
    h[512 - FIRST] = -8.;
    h[513 - FIRST] = 100.;
    h[1000 - FIRST] = -13.;
    let new_bpm = vec![2.; MAX_ORBIT_SAMPLES];
    extended
        .bpms
        .get_mut("H")
        .unwrap()
        .insert(0, "HP203".into());
    extended.positions.get_mut("H").unwrap().insert(0, new_bpm);
    upsert_shot(dir, &extended)?;
    let p = page(dir, 2, range)?;
    assert_ne!(p.revision, before.revision);
    assert_eq!(p.bpms["H"], ["HP203", "HP101"]);
    // The old shot has no HP203 slot and no coverage past its original turn 465.
    assert_eq!(p.shots[0].planes["H"].orbit, [None, Some(12.)]);
    assert_eq!(p.shots[0].planes["H"].orbit_counts, [0, 1]);
    // Include both interval endpoints and exclude the following turn.
    assert_eq!(p.shots[1].planes["H"].orbit, [Some(2.), Some(8.)]);
    assert_eq!(p.shots[1].planes["H"].orbit_counts, [48, 3]);

    assert!(matches!(
        read(dir, 2, range, Some(&p.revision))?,
        Read::Unchanged(_)
    ));
    let turn = OrbitSlice::Range {
        start: 1000,
        end: 1000,
    };
    let end = page(dir, 2, turn)?;
    assert_ne!(end.revision, p.revision);
    assert_eq!(end.shots[0].planes["H"].orbit, [None, None]);
    assert_eq!(end.shots[0].planes["H"].orbit_counts, [0, 0]);
    assert_eq!(end.shots[1].planes["H"].orbit, [Some(2.), Some(-13.)]);
    assert_eq!(end.shots[1].planes["H"].orbit_counts, [1, 1]);
    Ok(())
}

#[test]
fn early_tunes_attach_to_current_shot_with_live_evidence_precedence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let live = shot(100);
    let slice = OrbitSlice::Range { start: 2, end: 512 };
    upsert_shot(dir, &live)?;
    update_trajectory(dir, &long(&live, 2, 0.66))?;
    let old = page(dir, 20, slice)?;
    assert!(old.shots[0].planes["H"].early_trajectory.is_empty());
    assert_eq!(old.shots[0].early_tune_evidence, None);
    assert_eq!(old.shots[0].early_tune_algorithm, None);

    let mut archived = shot(100);
    archived.id = "spill_100".into();
    archived.orbit_evidence = "archive_gate".into();
    upsert_shot_with_early(dir, &archived, &early_tunes(0.64))?;
    let seeded = page(dir, 20, slice)?;
    assert_ne!(seeded.revision, old.revision);
    assert_eq!(seeded.shots.len(), 1);
    assert_eq!(seeded.shots[0].id, live.id);
    assert_eq!(seeded.shots[0].orbit_evidence, "live_paired_intensity");
    assert_eq!(seeded.shots[0].early_tune_evidence, Some("archive_gate"));
    assert_eq!(
        seeded.shots[0].early_tune_algorithm,
        Some(EARLY_TUNE_ALGORITHM)
    );
    assert_eq!(
        seeded.shots[0].planes["H"].early_trajectory[0].q,
        Some(0.64)
    );
    assert_eq!(seeded.shots[0].planes["H"].early_trajectory[1].q, None);

    let mut uncalibrated = live;
    uncalibrated.calibration_sha256 = None;
    upsert_shot_with_early(dir, &uncalibrated, &early_tunes(0.67))?;
    let updated = page(dir, 20, slice)?;
    assert_ne!(updated.revision, seeded.revision);
    assert_eq!(
        updated.shots[0].early_tune_evidence,
        Some("paired_live_intensity")
    );
    assert_eq!(
        updated.shots[0].planes["H"].early_trajectory[0].q,
        Some(0.67)
    );
    assert_eq!(updated.shots[0].planes["H"].orbit_counts, [4]);
    assert_eq!(updated.shots[0].planes["H"].trajectory[0].1, Some(0.66));
    upsert_shot_with_early(dir, &archived, &early_tunes(0.68))?;
    let still_live = page(dir, 20, slice)?;
    assert_eq!(still_live.revision, updated.revision);
    Ok(())
}

#[test]
fn persisted_gate_upgrades_to_paired_archive_then_live_without_losing_provenance() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let dir = dir.path();
    let slice = OrbitSlice::Range { start: 2, end: 129 };
    let make = |evidence: &str, q: f64, id: &str| {
        let mut capture = shot(100);
        capture.id = id.into();
        capture.bpms.get_mut("H").unwrap()[0] = "HP201".into();
        capture.sources[0].id = "HP201".into();
        capture.orbit_evidence = evidence.into();
        capture.injection = Some(fixed(&capture, ALGORITHM, q, Some(q + 0.001)));
        capture
    };
    let gate = make("archive_gate", 0.63, "archive");
    upsert_shot_with_early(dir, &gate, &early_tunes(0.63))?;
    // Restore the actual pre-upgrade schema and a legacy HP201 orbit blob.
    let old_db = rusqlite::Connection::open(dir.join("recent-injections/history.sqlite"))?;
    old_db.execute("DROP TABLE archive_paired_profiles", [])?;
    let old = page(dir, 20, slice)?;
    assert_eq!(old.shots[0].planes["H"].orbit, [None]);
    assert_eq!(old.shots[0].planes["H"].orbit_counts, [0]);
    assert_eq!(old.shots[0].early_tune_evidence, Some("archive_gate"));

    let extension = |plane: &str, q, channels| {
        let mut partial = early_tunes(0.63);
        for point in partial
            .values_mut()
            .flatten()
            .filter(|p| p.turn_stop_1 > 512)
        {
            point.q = None;
            point.reasons = vec!["archive_beam_gate_does_not_cover_window".into()];
        }
        let added = partial.get_mut(plane).unwrap().last_mut().unwrap();
        added.q = Some(q);
        added.reasons.clear();
        added.n_channels = Some(channels);
        added.beam_evidence = Some(ARCHIVE_PAIRED_INTENSITY.into());
        partial
    };
    upsert_shot_with_early(dir, &gate, &extension("H", 0.641, 25))?;
    upsert_shot_with_early(dir, &gate, &extension("V", 0.725, 20))?;
    let joined = page(dir, 1, slice)?;
    assert_eq!(joined.shots[0].orbit_evidence, "archive_gate");
    assert_eq!(joined.shots[0].fixed_tune_evidence, Some("archive_gate"));
    assert_eq!(
        joined.shots[0].early_tune_evidence,
        Some(EXTENDED_ARCHIVE_GATE)
    );
    assert_eq!(
        joined.shots[0].planes["H"]
            .early_trajectory
            .last()
            .unwrap()
            .q,
        Some(0.641)
    );
    assert_eq!(
        joined.shots[0].planes["V"]
            .early_trajectory
            .last()
            .unwrap()
            .q,
        Some(0.725)
    );
    upsert_shot_with_early(dir, &gate, &extension("H", 0.648, 20))?;
    assert!(matches!(
        read(dir, 1, slice, Some(&joined.revision))?,
        Read::Unchanged(_)
    ));

    let mut archived = make(ARCHIVE_PAIRED_INTENSITY, 0.65, "archive");
    archived.positions.get_mut("H").unwrap()[0][0] = f32::NAN;
    for _ in 0..2 {
        upsert_shot_with_early(dir, &archived, &early_tunes(0.65))?;
        upsert_shot_with_early(dir, &gate, &early_tunes(0.63))?;
    }
    let strong = page(dir, 20, slice)?;
    assert_ne!(old.revision, strong.revision);
    assert_eq!(strong.shots.len(), 1);
    assert_eq!(strong.shots[0].orbit_evidence, ARCHIVE_PAIRED_INTENSITY);
    assert_eq!(strong.shots[0].planes["H"].orbit, [Some(3.)]);
    assert_eq!(strong.shots[0].planes["H"].orbit_counts, [1]);
    assert_eq!(
        strong.shots[0].fixed_tune_evidence,
        Some(ARCHIVE_PAIRED_INTENSITY)
    );
    assert_eq!(
        strong.shots[0].early_tune_evidence,
        Some(ARCHIVE_PAIRED_INTENSITY)
    );
    assert_eq!(strong.shots[0].planes["H"].tune.early, Some(0.65));
    assert_eq!(
        strong.shots[0].planes["H"].early_trajectory[0].q,
        Some(0.65)
    );
    upsert_shot_with_early(dir, &archived, &early_tunes(0.65))?;
    upsert_shot_with_early(dir, &gate, &extension("H", 0.64, 25))?;
    assert!(matches!(
        read(dir, 20, slice, Some(&strong.revision))?,
        Read::Unchanged(_)
    ));
    let live = make("live_paired_intensity", 0.67, "live");
    upsert_shot_with_early(dir, &live, &early_tunes(0.67))?;
    let measured = page(dir, 20, slice)?;
    assert_eq!(measured.shots.len(), 1);
    assert_eq!(measured.shots[0].orbit_evidence, "live_paired_intensity");
    assert_eq!(measured.shots[0].planes["H"].orbit_counts, [2]);
    assert_eq!(
        measured.shots[0].fixed_tune_evidence,
        Some("paired_live_intensity")
    );
    assert_eq!(
        measured.shots[0].early_tune_evidence,
        Some("paired_live_intensity")
    );
    assert_eq!(measured.shots[0].planes["H"].tune.early, Some(0.67));
    upsert_shot_with_early(dir, &archived, &early_tunes(0.65))?;
    assert!(matches!(
        read(dir, 20, slice, Some(&measured.revision))?,
        Read::Unchanged(_)
    ));
    Ok(())
}

#[test]
fn current_tune_survives_v1_restore_and_upgrade_keeps_legacy_history() -> Result<()> {
    use rusqlite::{Connection, params};

    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let mut live = shot(100);
    live.injection = Some(fixed(&live, LEGACY_ALGORITHM, 0.65, None));
    upsert_shot(dir, &live)?;
    // Reproduce the implicit v1 early data table supported by the range preview.
    let legacy = Connection::open(dir.join("recent-injections/history.sqlite"))?;
    legacy.execute(
        "CREATE TABLE early_tunes(id TEXT PRIMARY KEY REFERENCES shots, rank INTEGER, trajectory TEXT)",
        [],
    )?;
    legacy.execute(
        "INSERT INTO early_tunes VALUES(?,2,?)",
        params![live.id, serde_json::to_string(&early_tunes(0.65))?],
    )?;
    let slice = OrbitSlice::Range { start: 2, end: 465 };
    let old = page(dir, 1, slice)?;
    assert_eq!(old.shots[0].fixed_tune_algorithm, Some(LEGACY_ALGORITHM));
    assert_eq!(
        old.shots[0].fixed_tune_evidence,
        Some("paired_live_intensity")
    );
    assert_eq!(
        old.shots[0].early_tune_algorithm,
        Some(LEGACY_EARLY_TUNE_ALGORITHM)
    );
    assert_eq!(old.shots[0].planes["H"].tune.late, None);

    let mut archive = shot(100);
    archive.id = "archived-shot".into();
    archive.orbit_evidence = "archive_gate".into();
    archive.injection = Some(fixed(&archive, ALGORITHM, 0.65, Some(0.658)));
    upsert_shot_with_early(dir, &archive, &early_tunes(0.651))?;
    let archive_seeded = page(dir, 1, slice)?;
    assert_eq!(archive_seeded.shots[0].id, live.id);
    assert_eq!(
        archive_seeded.shots[0].orbit_evidence,
        "live_paired_intensity"
    );
    assert_eq!(
        archive_seeded.shots[0].fixed_tune_algorithm,
        Some(ALGORITHM)
    );
    assert_eq!(
        archive_seeded.shots[0].fixed_tune_evidence,
        Some("archive_gate")
    );
    assert_eq!(
        archive_seeded.shots[0].early_tune_algorithm,
        Some(EARLY_TUNE_ALGORITHM)
    );
    assert_eq!(
        archive_seeded.shots[0].early_tune_evidence,
        Some("archive_gate")
    );
    assert_eq!(archive_seeded.shots[0].planes["H"].tune.late, Some(0.658));

    let mut restored = long(&live, 2, 0.663);
    restored.result_kind = "restored".into();
    restored.injection = live.injection.take();
    update_trajectory(dir, &restored)?;
    let with_long = page(dir, 1, slice)?;
    assert_eq!(with_long.shots[0].planes["H"].tune.late, Some(0.658));
    assert_eq!(with_long.shots[0].planes["H"].trajectory[0].1, Some(0.663));

    live.injection = Some(fixed(&live, ALGORITHM, 0.65, Some(0.659)));
    upsert_shot_with_early(dir, &live, &early_tunes(0.65))?;
    upsert_shot_with_early(dir, &archive, &early_tunes(0.651))?;
    let updated = page(dir, 1, slice)?;
    assert_eq!(
        updated.shots[0].fixed_tune_evidence,
        Some("paired_live_intensity")
    );
    assert_eq!(
        updated.shots[0].early_tune_evidence,
        Some("paired_live_intensity")
    );
    assert_eq!(updated.shots[0].planes["H"].tune.late, Some(0.659));
    let legacy_summary: String =
        legacy.query_row("SELECT summary FROM shots WHERE id=?", [&live.id], |r| {
            r.get(0)
        })?;
    let legacy_summary: ByPlane<ShortTune> = serde_json::from_str(&legacy_summary)?;
    assert_eq!(legacy_summary["H"].early, Some(0.65));
    assert_eq!(legacy_summary["H"].late, None);
    Ok(())
}

#[test]
fn prompt_and_long_join_in_either_order_and_only_on_matching_sources() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let s = shot(100);
    let update = long(&s, 2, 0.66);
    update_trajectory(dir, &update)?;
    assert!(page(dir, 200, OrbitSlice::Early)?.shots.is_empty());
    let mut archive = shot(100);
    archive.id = "archived-shot".into();
    archive.source_time_ms = 101;
    archive.orbit_evidence = "archive_gate".into();
    upsert_shot(dir, &archive)?;
    assert!(contains_shot(dir, &s.id)? && contains_shot(dir, &archive.id)?);
    upsert_shot(dir, &s)?;
    let p = page(dir, 200, OrbitSlice::Early)?;
    assert_eq!(p.shots.len(), 1);
    assert_eq!(p.shots[0].orbit_evidence, "live_paired_intensity");
    assert_eq!(
        p.shots[0].planes["H"].trajectory,
        [(2048.5, Some(0.66)), (2304.5, None)]
    );
    update_trajectory(dir, &long(&s, 1, 0.64))?;
    assert_eq!(page(dir, 200, OrbitSlice::Early)?.revision, p.revision);
    update_trajectory(dir, &long(&s, 3, 0.67))?;
    assert_eq!(
        page(dir, 200, OrbitSlice::Early)?.shots[0].planes["H"].trajectory[0].1,
        Some(0.67)
    );
    let mut replay = long(&s, 4, 0.72);
    replay.result_kind = "archive_replay".into();
    update_trajectory(dir, &replay)?;
    let mut contradictory = shot(100);
    contradictory.sources[0].source_stream_id = "100-99".into();
    assert!(upsert_shot(dir, &contradictory).is_err());
    contradictory.id = "separate".into();
    upsert_shot(dir, &contradictory)?;
    let p = page(dir, 200, OrbitSlice::Early)?;
    assert_eq!(p.shots.len(), 2);
    assert!(
        p.shots
            .iter()
            .any(|s| s.planes["H"].trajectory.first() == Some(&(2048.5, Some(0.67))))
    );
    Ok(())
}

#[test]
fn concurrent_archive_reanalysis_and_restore_keep_only_the_newest_200() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    std::thread::scope(|scope| {
        let a = scope.spawn(|| -> Result<()> {
            for n in 1..=201 {
                upsert_shot(dir, &shot(n))?
            }
            Ok(())
        });
        let b = scope.spawn(|| -> Result<()> {
            for n in (1..=201).rev() {
                update_trajectory(dir, &long(&shot(n), 1, 0.65))?
            }
            Ok(())
        });
        a.join().unwrap()?;
        b.join().unwrap()?;
        Ok::<_, anyhow::Error>(())
    })?;
    upsert_shot(dir, &shot(1))?;
    update_trajectory(dir, &long(&shot(1), 99, 0.67))?;
    assert!(!contains_shot(dir, "live-1")?);
    let p = page(dir, 200, OrbitSlice::Turn(465))?;
    assert_eq!(p.shots.len(), CAPACITY);
    assert_eq!(p.shots.first().unwrap().source_time_ms, 2);
    assert_eq!(p.shots.last().unwrap().source_time_ms, 201);
    assert_eq!(page(dir, 1, OrbitSlice::Early)?.shots.len(), 1);
    Ok(())
}

#[test]
fn dense_trajectory_preserves_measured_extrema_and_quality_gaps() {
    let s = shot(1);
    let mut x = long(&s, 1, 0.64);
    x.planes.get_mut("H").unwrap().windows = (0..3000)
        .map(|i| WindowResult {
            state: "valid".into(),
            start_turn: i,
            end_turn_exclusive: i + 3,
            q: if i == 1705 {
                None
            } else {
                Some(if i == 2000 { 0.95 } else { 0.64 })
            },
            ..Default::default()
        })
        .collect();
    let p = projected_trajectories(&x);
    assert_eq!(p["H"].original, 3000);
    assert!(p["H"].points.len() <= 1024);
    assert!(p["H"].points.contains(&(1707., None)) && p["H"].points.contains(&(2002., Some(0.95))));
}

#[test]
fn calibration_precedes_orbit_evidence_rank_in_either_arrival_order() -> Result<()> {
    for archive_first in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut live = shot(100);
        live.calibration_sha256 = None;
        let mut archive = shot(100);
        archive.id = "spill_100".into();
        archive.orbit_evidence = "archive_gate".into();
        let pair = if archive_first {
            [&archive, &live]
        } else {
            [&live, &archive]
        };
        for source in pair {
            upsert_shot(dir.path(), source)?;
        }
        let p = page(dir.path(), 20, OrbitSlice::Early)?;
        assert_eq!(p.shots.len(), 1);
        assert_eq!(p.shots[0].calibration_sha256, archive.calibration_sha256);
        assert_eq!(p.shots[0].orbit_evidence, "archive_gate");
        assert_eq!(p.shots[0].planes["H"].orbit, [Some(2.0)]);
        live.calibration_sha256 = Some("c".repeat(64));
        upsert_shot(dir.path(), &live)?;
        upsert_shot(dir.path(), &archive)?;
        let p = page(dir.path(), 20, OrbitSlice::Early)?;
        assert_eq!(p.shots[0].orbit_evidence, "live_paired_intensity");
        assert_eq!(p.shots[0].calibration_sha256, live.calibration_sha256);
    }
    Ok(())
}

#[test]
fn fully_populated_display_fits_the_history_bridge_reply_budget() {
    let layout: Layout = ["H", "V"]
        .into_iter()
        .map(|p| {
            (
                p.to_owned(),
                (0..60)
                    .map(|i| format!("{p}P{n:03}", n = i + 101))
                    .collect(),
            )
        })
        .collect();
    let mut early = early_tunes(0.650123456789012);
    for point in early.values_mut().flatten().filter(|p| p.turn_stop_1 > 512) {
        point.beam_evidence = Some(ARCHIVE_PAIRED_INTENSITY.into());
        point.n_channels = Some(59);
    }
    let shots = (0..CAPACITY)
        .map(|i| {
            let planes = ["H", "V"]
                .into_iter()
                .map(|p| {
                    let trajectory = (0..1024)
                        .map(|w| {
                            (
                                48765.5 + 1024.0 * w as f64,
                                Some(0.650123456789012 + w as f64 / 10_000_000.0),
                            )
                        })
                        .collect();
                    (
                        p.to_owned(),
                        Plane {
                            tune: ShortTune {
                                early: Some(0.651234567890123),
                                late: Some(0.659876543210987),
                                delta: Some(0.008641975320864),
                            },
                            trajectory,
                            original_trajectory_points: 1024,
                            orbit: vec![Some(-13.123456); 60],
                            orbit_counts: vec![999; 60],
                            early_trajectory: early[p].clone(),
                        },
                    )
                })
                .collect();
            Shot {
                id: format!("1796059983034-0000000000000000-{i:03}"),
                source_time_ms: 1796059983034 + i as u64,
                orbit_evidence: "archive_gate".into(),
                calibration_sha256: Some("f".repeat(64)),
                fixed_tune_algorithm: Some(ALGORITHM),
                fixed_tune_evidence: Some("archive_gate"),
                early_tune_algorithm: Some(EARLY_TUNE_ALGORITHM),
                early_tune_evidence: Some(EXTENDED_ARCHIVE_GATE),
                planes,
            }
        })
        .collect();
    let bytes = serde_json::to_vec(&Page {
        revision: "0123456789abcdef0123456789abcdef:10:200:1".into(),
        bpms: layout,
        shots,
    })
    .unwrap()
    .len();
    eprintln!("200-injection, 1,024-window/plane, 120-BPM reply: {bytes} bytes");
    assert!(bytes < super::super::history::MAX_RESULT_BYTES);
}

#[test]
fn slow_readonly_snapshot_cannot_drop_queued_writes() -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    use std::{sync::mpsc, time::Duration};

    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    upsert_shot(dir, &shot(1))?;
    let mut readonly = Connection::open_with_flags(
        dir.join("recent-injections/history.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let snapshot = readonly.transaction()?;
    let count = || snapshot.query_row("SELECT COUNT(*) FROM shots", [], |r| r.get::<_, usize>(0));
    assert_eq!(count()?, 1);
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::scope(|scope| -> Result<()> {
        for n in [2, 3] {
            let ready = ready_tx.clone();
            let done = done_tx.clone();
            scope.spawn(move || {
                ready.send(()).unwrap();
                done.send(upsert_shot(dir, &shot(n))).unwrap();
            });
        }
        ready_rx.recv()?;
        ready_rx.recv()?;
        // Longer than the former four-second writer busy timeout. While one
        // writer waits to commit, the other waits at the process-shared lock.
        let waiting = done_rx.recv_timeout(Duration::from_millis(4300));
        snapshot.commit()?;
        assert!(
            matches!(waiting, Err(mpsc::RecvTimeoutError::Timeout)),
            "a queued write returned before the held read transaction closed: {waiting:?}"
        );
        done_rx.recv_timeout(Duration::from_secs(15))??;
        done_rx.recv_timeout(Duration::from_secs(15))??;
        Ok(())
    })?;
    let p = page(dir, 20, OrbitSlice::Early)?;
    assert_eq!(
        p.shots.iter().map(|s| s.source_time_ms).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    Ok(())
}

struct TestRedis {
    state: super::super::redis_state::RedisState,
    child: std::process::Child,
    _state_dir: tempfile::TempDir,
}

impl TestRedis {
    fn start() -> Result<Self> {
        use std::net::TcpListener;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let temp = tempfile::tempdir()?;
        let state =
            super::super::redis_state::RedisState::open(&format!("redis://127.0.0.1:{port}"))?;
        let child = Command::new("redis-server")
            .args(["--bind", "127.0.0.1", "--protected-mode", "yes", "--port"])
            .arg(port.to_string())
            .args(["--appendonly", "no", "--save", "", "--dir"])
            .arg(temp.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut test = Self {
            state,
            child,
            _state_dir: temp,
        };
        let start = Instant::now();
        loop {
            ensure!(test.child.try_wait()?.is_none(), "isolated Redis exited");
            if test.state.connect().is_ok() {
                return Ok(test);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "isolated Redis not ready"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for TestRedis {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn redis_page(state: &super::super::redis_state::RedisState, slice: OrbitSlice) -> Result<Page> {
    let Read::Page(page) = read_redis(state, CAPACITY, slice, None)? else {
        unreachable!()
    };
    Ok(page)
}

fn same_projection(before: Page, mut after: Page) -> Result<()> {
    after.revision = before.revision.clone();
    assert_eq!(serde_json::to_value(before)?, serde_json::to_value(after)?);
    Ok(())
}

#[test]
#[ignore = "starts an isolated loopback redis-server"]
fn redis_import_preserves_orbits_profiles_and_exact_aliases() -> Result<()> {
    let redis = TestRedis::start()?;
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let mut old = shot(100);
    old.orbit_evidence = "archive_gate".into();
    old.injection = Some(fixed(&old, LEGACY_ALGORITHM, 0.65, Some(0.67)));
    upsert_shot_with_early(dir, &old, &early_tunes(0.66))?;

    let mut live = shot(200);
    let mut archive = shot(200);
    archive.id = "spill-200".into();
    archive.orbit_evidence = ARCHIVE_PAIRED_INTENSITY.into();
    archive.injection = Some(fixed(&archive, ALGORITHM, 0.65, Some(0.67)));
    upsert_shot_with_early(dir, &archive, &early_tunes(0.67))?;
    live.injection = Some(fixed(&live, ALGORITHM, 0.67, Some(0.68)));
    let values = &mut live.positions.get_mut("H").unwrap()[0];
    values.resize(MAX_ORBIT_SAMPLES, f32::NAN);
    values[999 - FIRST] = 19.;
    values[1000 - FIRST] = 22.;
    upsert_shot_with_early(dir, &live, &early_tunes(0.68))?;
    update_trajectory(dir, &long(&live, 7, 0.678))?;
    update_trajectory(dir, &long(&shot(300), 3, 0.695))?;

    assert_eq!(import_redis(&redis.state, dir)?, 3);
    for orbit in [
        OrbitSlice::Early,
        OrbitSlice::Late,
        OrbitSlice::Turn(2),
        OrbitSlice::Range {
            start: 2,
            end: 1000,
        },
        OrbitSlice::Range {
            start: 999,
            end: 1000,
        },
    ] {
        same_projection(
            page(dir, CAPACITY, orbit)?,
            redis_page(&redis.state, orbit)?,
        )?;
    }
    let slice = OrbitSlice::Range {
        start: 2,
        end: 1000,
    };
    same_projection(
        read_saved_orbit(dir, &live.id, slice)?.unwrap(),
        read_saved_orbit_redis(&redis.state, &live.id, slice)?.unwrap(),
    )?;
    assert!(read_saved_orbit_redis(&redis.state, "live-300", slice)?.is_none());
    let previous = redis_page(&redis.state, slice)?.revision;
    assert_eq!(import_redis(&redis.state, dir)?, 3);
    assert!(matches!(
        read_redis(&redis.state, CAPACITY, slice, Some(&previous))?,
        Read::Unchanged(_)
    ));
    let mut bad_alias = live;
    bad_alias.sources[0].source_stream_id = "200-1".into();
    assert!(upsert_shot_redis(&redis.state, &bad_alias, &early_tunes(0.68)).is_err());
    Ok(())
}

#[test]
#[ignore = "starts an isolated loopback redis-server"]
fn redis_concurrent_trajectory_and_beam_updates_keep_newest_200() -> Result<()> {
    let redis = TestRedis::start()?;
    let state = &redis.state;
    std::thread::scope(|scope| -> Result<()> {
        let beam = scope.spawn(|| -> Result<()> {
            let early = early_tunes(0.63);
            for n in 1..=202 {
                upsert_shot_redis(state, &shot(n), &early)?;
            }
            Ok(())
        });
        let results = scope.spawn(|| -> Result<()> {
            for n in (1..=202).rev() {
                update_trajectory_redis(state, &long(&shot(n), 3, 0.67))?;
            }
            Ok(())
        });
        beam.join().unwrap()?;
        results.join().unwrap()?;
        Ok(())
    })?;
    update_trajectory_redis(state, &long(&shot(202), 2, 0.64))?;
    let page = redis_page(state, OrbitSlice::Early)?;
    assert_eq!(page.shots.len(), CAPACITY);
    assert_eq!(page.shots[0].source_time_ms, 3);
    let last = page.shots.last().unwrap();
    assert_eq!(last.source_time_ms, 202);
    assert_eq!(
        last.planes["H"].trajectory,
        [(2048.5, Some(0.67)), (2304.5, None)]
    );
    assert!(read_saved_orbit_redis(state, "live-1", OrbitSlice::Early)?.is_none());
    Ok(())
}
