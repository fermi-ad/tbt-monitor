//! Exercise the saved-state CLI and the production bounded store. The opt-in
//! archive tests use inputs verified by scripts/test_recent_injections_replay.py.
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read as _},
    path::PathBuf,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tbt_monitor::tune::{
    SourceProvenance,
    injection::InjectionResult,
    recent::{self, BeamShot, Layout, OrbitSlice, Read},
};

#[derive(Deserialize)]
struct Record {
    id: String,
    source_time_ms: u64,
    sources: Vec<SourceProvenance>,
    injection: InjectionResult,
}

#[test]
fn recent_query_reads_only_the_requested_saved_turns_and_depth() -> Result<()> {
    use serde_json::{Value, json};
    use std::{path::Path, process::Command};

    let state = tempfile::tempdir()?;
    for ms in [10_u64, 20] {
        recent::upsert_shot(
            state.path(),
            &BeamShot {
                id: format!("shot-{ms}"),
                source_time_ms: ms,
                sources: vec![SourceProvenance {
                    id: "HP301".into(),
                    source_key: "position".into(),
                    source_stream_id: format!("{ms}-0"),
                    intensity_stream_id: None,
                    sample_count: 4,
                    intensity_sample_count: None,
                }],
                orbit_evidence: "archive_gate".into(),
                calibration_sha256: Some("a".repeat(64)),
                bpms: [
                    ("H".into(), vec!["HP301".into()]),
                    ("V".into(), vec!["VP302".into()]),
                ]
                .into(),
                positions: [
                    ("H".into(), vec![vec![0.0, ms as f32, 42.0]]),
                    ("V".into(), vec![vec![f32::NAN; 3]]),
                ]
                .into(),
                injection: None,
            },
        )?;
    }
    let db = state.path().join(recent::DATABASE_FILE);
    let original = fs::read(&db)?;
    let run = |path: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tbt-processor"))
            .args(["recent-query", "--state-dir"])
            .arg(path)
            .args(args)
            .output()
    };
    let page = |args: &[&str]| -> Result<Value> {
        let out = run(state.path(), args)?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let both = page(&["--start-turn", "3", "--end-turn", "3"])?;
    assert_eq!(
        both["query"],
        json!({"limit":20, "start_turn":3, "end_turn":3})
    );
    assert_eq!(both["shots"][0]["H"]["orbit"], json!([10.0]));
    assert_eq!(both["shots"][1]["H"]["orbit"], json!([20.0]));
    assert_eq!(both["shots"][1]["V"]["orbit"], json!([null]));
    let one = page(&["--limit", "1", "--start-turn", "3", "--end-turn", "1000"])?;
    assert_eq!(one["shots"].as_array().unwrap().len(), 1);
    assert_eq!(one["shots"][0]["id"], "shot-20");
    assert_eq!(one["shots"][0]["H"]["orbit"], json!([31.0]));
    assert_eq!(one["shots"][0]["H"]["orbit_counts"], json!([2]));
    let gap = page(&["--start-turn", "1000", "--end-turn", "1000"])?;
    assert_eq!(gap["shots"][0]["H"]["orbit_counts"], json!([0]));
    assert_eq!(gap["shots"][0]["H"]["orbit"], json!([null]));
    assert!(!run(state.path(), &["--limit", "0"])?.status.success());
    assert!(!run(state.path(), &["--end-turn", "1001"])?.status.success());
    let missing = state.path().join("absent");
    assert!(!run(&missing, &[])?.status.success());
    assert!(!missing.exists());
    fs::create_dir_all(missing.join("recent-injections"))?;
    fs::File::create(missing.join(recent::DATABASE_FILE))?;
    assert!(!run(&missing, &[])?.status.success());
    assert_eq!(original, fs::read(db)?);
    Ok(())
}

#[test]
#[ignore = "requires a site-owned archive cohort; run scripts/test_recent_injections_replay.py"]
fn replay_qualified_prefixes() -> Result<()> {
    let path = |key| std::env::var_os(key).map(PathBuf::from).context(key);
    let prepared = path("RECENT_PREFIX_FIXTURE")?;
    let output = path("RECENT_REPLAY_OUTPUT")?;
    let layout: Layout = serde_json::from_reader(fs::File::open(prepared.join("layout.json"))?)?;
    let calibration_sha256 = fs::read_to_string(prepared.join("calibration.sha256"))?;
    let mut orbits = BufReader::new(fs::File::open(prepared.join("positions.f32le"))?);
    let state = output.join("state");
    for line in BufReader::new(fs::File::open(prepared.join("shots.jsonl"))?).lines() {
        let row: Record = serde_json::from_str(&line?)?;
        let mut positions = BTreeMap::new();
        for (plane, names) in &layout {
            let mut channels = Vec::new();
            for _ in names {
                let mut raw = [0; 464 * 4];
                orbits.read_exact(&mut raw)?;
                channels.push(
                    raw.chunks_exact(4)
                        .map(|q| f32::from_le_bytes(q.try_into().unwrap()))
                        .collect(),
                );
            }
            positions.insert(plane.clone(), channels);
        }
        recent::upsert_shot(
            &state,
            &BeamShot {
                id: row.id,
                source_time_ms: row.source_time_ms,
                sources: row.sources,
                orbit_evidence: "archive_gate".into(),
                calibration_sha256: Some(calibration_sha256.clone()),
                bpms: layout.clone(),
                positions,
                injection: Some(row.injection),
            },
        )?;
    }
    ensure!(orbits.read(&mut [0; 1])? == 0, "surplus waveform bytes");
    for (name, slice) in [
        ("early", OrbitSlice::Early),
        ("late", OrbitSlice::Late),
        ("turn-2", OrbitSlice::Turn(2)),
        ("turn-465", OrbitSlice::Turn(465)),
    ] {
        let Read::Page(page) = recent::read(&state, 200, slice, None)? else {
            unreachable!()
        };
        ensure!(
            page.shots.len() == 128,
            "expected exactly 128 injections; use a dedicated state dir"
        );
        serde_json::to_writer(
            fs::File::create(output.join(format!("{name}.json")))?,
            &page,
        )?;
        assert!(matches!(
            recent::read(&state, 200, slice, Some(&page.revision))?,
            Read::Unchanged(_)
        ));
    }
    Ok(())
}

/// The numerical input is the original position-only archive replay. First
/// verify that its private publication cannot update the public history. Then
/// simulate a matching processor completion and a retry, only in this test DB.
#[test]
#[ignore = "requires two receipt-verified full-length captures"]
fn full_length_delayed_completion() -> Result<()> {
    use tbt_monitor::tune::TuneResult;
    let output =
        PathBuf::from(std::env::var_os("RECENT_FULL_LENGTH").context("RECENT_FULL_LENGTH")?);
    let state = output.join("state");
    let load = || -> Result<recent::Page> {
        let Read::Page(page) = recent::read(&state, 200, OrbitSlice::Early, None)? else {
            unreachable!()
        };
        Ok(page)
    };
    let mut page = load()?;
    let ids: Vec<_> = page
        .shots
        .iter()
        .map(|s| (s.id.clone(), s.source_time_ms))
        .collect();
    ensure!(
        ids.len() == 2,
        "expected the isolated two-shot archive seed"
    );
    ensure!(
        page.shots
            .iter()
            .all(|s| s.planes.values().all(|p| p.trajectory.is_empty())),
        "need the initial state before delayed updates"
    );
    serde_json::to_writer(fs::File::create(output.join("before.json"))?, &page)?;
    let mut report = Vec::new();
    for (id, time) in &ids {
        let mut result: TuneResult =
            serde_json::from_reader(fs::File::open(output.join(id).join("result.json"))?)?;
        assert!(result.sources.iter().all(|s| s.sample_count == 30_000));
        assert_eq!(&result.result_kind, "position_only_replay");
        assert_eq!(&result.source_time_ms, time);
        recent::update_trajectory(&state, &result)?;
        assert_eq!(load()?.revision, page.revision);
        result.result_kind = "reanalysis".into(); // test-only public delivery model
        recent::update_trajectory(&state, &result)?;
        let changed = load()?;
        assert_ne!(changed.revision, page.revision);
        assert_eq!(
            ids,
            changed
                .shots
                .iter()
                .map(|s| (s.id.clone(), s.source_time_ms))
                .collect::<Vec<_>>()
        );
        let row = changed.shots.iter().find(|s| &s.id == id).unwrap();
        let mut plane_checks = BTreeMap::new();
        for (plane, result_plane) in &result.planes {
            let actual = &row.planes[plane].trajectory;
            let expected: Vec<_> = result_plane
                .windows
                .iter()
                .map(|w| {
                    (
                        (w.start_turn as f64 + w.end_turn_exclusive as f64 + 1.0) / 2.0,
                        w.q.filter(|_| matches!(w.state.as_str(), "ok" | "valid")),
                    )
                })
                .collect();
            assert_eq!(expected, *actual);
            let accepted = actual.iter().filter(|(_, q)| q.is_some()).count();
            assert!(accepted > 0 && accepted < actual.len());
            plane_checks.insert(plane,serde_json::json!({"windows":actual.len(),"accepted":accepted,"gaps":actual.len()-accepted,
                "first_stored_center":actual.first().unwrap().0,"last_stored_center":actual.last().unwrap().0}));
        }
        recent::update_trajectory(&state, &result)?;
        assert_eq!(load()?.revision, changed.revision);
        report.push(serde_json::json!({"id":id,"source_time_ms":time,"before":page.revision,"after_and_after_duplicate":changed.revision,
            "source_channels":result.sources.len(),"stored_turns":30_000,"planes":plane_checks}));
        page = changed;
    }
    serde_json::to_writer(fs::File::create(output.join("after.json"))?, &page)?;
    serde_json::to_writer_pretty(
        fs::File::create(output.join("delayed-completions.json"))?,
        &report,
    )?;
    Ok(())
}
