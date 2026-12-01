use super::super::{MeasurementSpec, PlaneResult, WindowResult};
use super::*;
use std::path::Path;

fn shot(n: u64) -> BeamShot {
    let mut h = vec![f32::NAN; SAMPLES];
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

fn page(dir: &Path, limit: usize, slice: OrbitSlice) -> Result<Page> {
    let Read::Page(p) = read(dir, limit, slice, None)? else {
        unreachable!()
    };
    Ok(p)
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
                        },
                    )
                })
                .collect();
            Shot {
                id: format!("1796059983034-0000000000000000-{i:03}"),
                source_time_ms: 1796059983034 + i as u64,
                orbit_evidence: "live_paired_intensity".into(),
                calibration_sha256: Some("f".repeat(64)),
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
