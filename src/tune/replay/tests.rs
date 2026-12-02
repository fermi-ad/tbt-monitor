use super::*;
use crate::archive::storage::Payload;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

const TARGET: u64 = 1_794_594_000_000;

pub(super) fn archive_fixture(turns: usize, partial: bool) -> (Value, Vec<Payload>) {
    let mut inventory = Vec::new();
    let mut streams = Vec::new();
    let mut payloads = Vec::new();
    for number in 0..120 {
        let plane = if number % 4 < 2 { "H" } else { "V" };
        let board_index = number / 4;
        let house_number = board_index / 5 + 1;
        let board_number = house_number * 10 + board_index % 5;
        let source_number = 101 + number;
        let id = format!("{plane}P{source_number}");
        let source = json!({
            "source_id": id,
            "digitizer": format!("digit{board_number}"),
            "house": format!("house{house_number}"),
            "bpm_ip": format!("10.200.22.{board_number}"),
            "stream_key": format!("{{BPM}}:{id}:POSITION_RAW_R"),
            "plane": plane,
            "ring_order": source_number as f64
        });
        inventory.push(source.clone());
        if partial
            && number != 0
            && number != 1
            && number != 2
            && number != 3
            && number != 20
            && number != 22
            && number != 40
            && number != 42
        {
            continue;
        }
        let usable = if partial && number == 1 {
            turns - 512
        } else {
            turns
        };
        let frequency = if plane == "H" { 0.65 } else { 0.72 };
        let bytes: Vec<u8> = (0..turns)
            .map(|turn| {
                if turn >= usable {
                    f32::NAN
                } else {
                    (std::f64::consts::TAU * frequency * turn as f64 + number as f64 * 0.01).sin()
                        as f32
                }
            })
            .flat_map(f32::to_le_bytes)
            .collect();
        let path = format!("payloads/{number:03}.bin");
        let mut stream = source;
        stream["stream_id"] = json!(format!("{TARGET}-1"));
        stream["stream_ms"] = json!(TARGET);
        stream["payload_file"] = json!(path);
        stream["payload_bytes"] = json!(bytes.len());
        stream["sample_count"] = json!(turns);
        stream["checksum_sha256"] = json!(format!("{:x}", Sha256::digest(&bytes)));
        streams.push(stream);
        payloads.push(Payload { path, bytes });
    }
    let modes: BTreeMap<_, _> = streams
        .iter()
        .map(|row| {
            (
                row["digitizer"].as_str().unwrap().to_owned(),
                json!({"qualified": true}),
            )
        })
        .collect();
    let supported = ["HP101", "VP103", "HP121", "VP123", "HP141", "VP143"];
    (
        json!({
            "artifact_type": "tbt-monitor.captured-spill",
            "schema_version": 1,
            "target_ms": TARGET,
            "synthetic": false,
            "same_spill_tolerance_ms": 25,
            "requested_streams": 120,
            "captured_streams": streams.len(),
            "stream_inventory": inventory,
            "streams": streams,
            "mode_evidence": {"qualified": true, "digitizers": modes},
            "beam_evidence": {
                "passed": true,
                "gate_version": "raw-intensity-fixed-pairs-v1",
                "window_start": 512,
                "window_end": 1024,
                "joint_supported_turns": 512,
                "channels": supported,
                "digitizers": ["digit10", "digit20", "digit30"],
                "houses": ["house1", "house2", "house3"],
                "thresholds": supported.into_iter().map(|id| (id, 200.0)).collect::<BTreeMap<_,_>>()
            },
            "capture_diagnostics": {"status": if partial { "Partial" } else { "Complete" }}
        }),
        payloads,
    )
}

fn replay_fixture(root: &Path, turns: usize, partial: bool) -> (WorkerJob, PathBuf) {
    let mut catalog = Catalog::open(&root.join("catalog")).unwrap();
    let spool = root.join("spool");
    let (manifest, payloads) = archive_fixture(turns, partial);
    let record = catalog
        .store_event(&spool, TARGET, &manifest, &payloads, &BTreeMap::new())
        .unwrap();
    let path = spool.join(&record.relative_path);
    let mut spec = MeasurementSpec {
        analysis_start_turn: 129,
        ..Default::default()
    };
    spec.selection.window_turns = 1024;
    spec.selection.step_turns = 1024;
    spec.trajectory.window_turns = 1024;
    spec.trajectory.step_turns = 512;
    spec.search.fit_windows = 3;
    spec.search.beam_width = 4;
    spec.planes.h.n = 2;
    spec.planes.v.n = 2;
    if partial {
        spec.planes.h.mode = EnsembleMode::Static;
        spec.planes.h.members = vec!["HP101".into(), "HP102".into()];
        spec.trajectory.window_turns = 2048;
        spec.trajectory.step_turns = 1024;
    }
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&manifest).unwrap())
    );
    (
        WorkerJob {
            archive: record,
            manifest_sha256: digest,
            settings: AcceptedSpec { revision: 11, spec },
            generation: 17,
            recorded_sources: None,
        },
        path,
    )
}

#[test]
fn verified_30k_best_n_and_50k_partial_static_replay() {
    for (turns, partial) in [(30_000, false), (50_000, true)] {
        let root = tempfile::tempdir().unwrap();
        let (mut job, archive) = replay_fixture(root.path(), turns, partial);
        let matching_source = SourceProvenance {
            id: "HP101".into(),
            source_key: "{BPM}:HP101:POSITION_RAW_R".into(),
            source_stream_id: format!("{TARGET}-1"),
            intensity_stream_id: Some(format!("{TARGET}-1")),
            sample_count: turns,
            intensity_sample_count: Some(turns),
        };
        job.recorded_sources = Some(vec![matching_source]);
        let saved_settings = serde_json::to_vec(&job.settings).unwrap();
        let settings_file = root.path().join("accepted-spec.json");
        std::fs::write(&settings_file, &saved_settings).unwrap();
        let result = analyze_archive(&archive, &root.path().join("work"), job).unwrap();
        let serialized = serde_json::to_value(&result).unwrap();
        assert_eq!(result.tune.result_kind, REPLAY_KIND);
        assert!(!result.tune.effective_spec.quality.require_intensity);
        assert_eq!(result.tune.configuration_revision, 11);
        assert_eq!(result.tune.source_time_ms, TARGET);
        let injection = result.tune.injection.as_ref().unwrap();
        assert_eq!(injection.acquisition_id, result.tune.acquisition_id);
        assert_eq!(injection.source_time_ms, TARGET);
        assert_eq!(injection.beam_evidence, "archive_gate");
        // The fixture's recorded beam begins at 512, after both windows.
        assert!(
            injection
                .planes
                .values()
                .all(|p| p.state != "valid" && p.delta_q.is_none())
        );
        assert_eq!(serialized["archive"]["beam_start_turn"], 512);
        assert_eq!(serialized["archive"]["beam_end_turn"], 1024);
        assert_eq!(
            serialized["archive"]["capture_status"],
            if partial { "Partial" } else { "Complete" }
        );
        for (plane, expected_q) in [("H", 0.65), ("V", 0.72)] {
            let spectrum = &result.tune.planes[plane];
            assert!((spectrum.q.unwrap() - expected_q).abs() < 0.002);
            assert_eq!(spectrum.selected_members.len(), 2);
            assert_eq!(spectrum.windows[0].start_turn, 129);
            assert!(spectrum.windows.iter().all(|window| {
                window.beam_fraction.is_none() && window.spectrum_power.iter().any(Option::is_some)
            }));
        }
        assert!(
            result
                .tune
                .sources
                .iter()
                .all(|source| source.sample_count == turns && source.intensity_stream_id.is_none())
        );
        if partial {
            assert_eq!(result.tune.planes["H"].selected_members, ["HP101", "HP102"]);
            assert_eq!(result.tune.planes["H"].available_turns, turns - 512);
            assert_eq!(
                result.tune.planes["H"].windows[0].end_turn_exclusive,
                129 + 2048
            );
        } else {
            assert_eq!(result.tune.planes["H"].available_turns, turns);
            assert_eq!(
                result.tune.planes["H"].windows[0].end_turn_exclusive,
                129 + 1024
            );
        }
        assert_eq!(std::fs::read(settings_file).unwrap(), saved_settings);
    }
}

#[test]
fn archive_link_requires_exact_overlap_and_receipt_checksum() {
    let root = tempfile::tempdir().unwrap();
    let (mut job, path) = replay_fixture(root.path(), 1024, true);
    job.recorded_sources = Some(vec![SourceProvenance {
        id: "HP101".into(),
        source_key: "{BPM}:HP101:POSITION_RAW_R".into(),
        source_stream_id: format!("{TARGET}-2"),
        intensity_stream_id: None,
        sample_count: 1024,
        intensity_sample_count: None,
    }]);
    let error = analyze_archive(&path, &root.path().join("work"), job)
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("disagrees with recorded source HP101")
    );

    let root = tempfile::tempdir().unwrap();
    let (mut job, path) = replay_fixture(root.path(), 1024, true);
    job.manifest_sha256 = "0".repeat(64);
    let error = analyze_archive(&path, &root.path().join("work"), job)
        .err()
        .unwrap();
    assert!(error.to_string().contains("manifest checksum differs"));
}

#[test]
fn archive_catalog_pages_skip_pending_offloads_and_use_exclusive_dates() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let _catalog = Catalog::open(&state).unwrap();
    let connection = Connection::open(state.join("catalog.sqlite")).unwrap();
    for (offset, status) in [
        (0, "verified"),
        (1, "pending"),
        (2, "verified"),
        (3, "verified"),
    ] {
        let target = TARGET + offset;
        connection
            .execute(
                "INSERT INTO archives
              (event_id,target_ms,relative_path,sha256,bytes,capture_status,transfer_state,
               remote_path,receipt_json,created_at_ms)
              VALUES (?1,?2,'fixture','fixture',1,'Complete',?3,'/archive','{}',?2)",
                params![format!("spill_{target}"), target, status],
            )
            .unwrap();
    }

    let (page, next) = list_archives(&state, 2, None, None).unwrap();
    assert_eq!(
        page.iter()
            .map(|row| row.source_time_ms)
            .collect::<Vec<_>>(),
        [TARGET + 3, TARGET + 2]
    );
    let next = next.unwrap();
    let (page, last) = list_archives(&state, 2, Some((next.0, &next.1)), None).unwrap();
    assert_eq!(page[0].source_time_ms, TARGET);
    assert!(last.is_none());
    let (page, last) = list_archives(&state, 50, None, Some(TARGET + 2)).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].source_time_ms, TARGET);
    assert!(last.is_none());
}

#[test]
fn replay_cache_evicts_by_count_and_bytes() {
    let mut state = QueueState::default();
    let bytes: Arc<str> = "x".repeat(30 * 1024 * 1024).into();
    for i in 0..5 {
        let token = i.to_string();
        state.running = Some(Running {
            key: token.clone(),
            token,
        });
        state.finish(Ok(Arc::clone(&bytes)));
    }
    assert_eq!(state.cache.len(), 2);
    assert_eq!(state.bytes, 60 * 1024 * 1024);
    assert_eq!(state.cache[0].token, "3");
    for i in 5..30 {
        let token = i.to_string();
        state.running = Some(Running {
            key: token.clone(),
            token,
        });
        state.finish(Err("failed".into()));
    }
    assert_eq!(state.cache.len(), 16);
    assert_eq!(state.cache[0].token, "14");
}

#[test]
fn replay_reuses_running_and_ready_results_and_keeps_one_active_job() {
    let root = tempfile::tempdir().unwrap();
    let catalog_dir = root.path().join("catalog");
    let _catalog = Catalog::open(&catalog_dir).unwrap();
    let connection = Connection::open(catalog_dir.join("catalog.sqlite")).unwrap();
    let id = format!("spill_{TARGET}");
    let digest = "a".repeat(64);
    let receipt = json!({
        "receipt_version": 1,
        "verified": true,
        "event_id": id,
        "target_ms": TARGET,
        "relative_path": "fixture",
        "remote_path": "/archive",
        "sha256": digest,
        "manifest_sha256": "b".repeat(64),
        "bytes": 8,
        "capture_status": "Complete"
    });
    connection
        .execute(
            "INSERT INTO archives
          (event_id,target_ms,relative_path,sha256,bytes,capture_status,transfer_state,
           remote_path,receipt_json,created_at_ms)
          VALUES (?1,?2,'fixture',?3,8,'Complete','verified','/archive',?4,?2)",
            params![id, TARGET, digest, receipt.to_string()],
        )
        .unwrap();
    let options = ReplayOptions {
        catalog_dir,
        state_dir: root.path().to_owned(),
        work_dir: root.path().to_owned(),
        ssh_host: "unused.fixture".into(),
        identity_file: root.path().join("key"),
        known_hosts: root.path().join("known_hosts"),
    };
    let queue = ReplayQueue::new(options).unwrap();
    let mut settings = AcceptedSpec {
        revision: 9,
        spec: MeasurementSpec::default(),
    };
    let mut file = serde_json::to_value(&settings).unwrap();
    file["requests"] = json!(vec!["recorded fixture".repeat(150); 80]);
    std::fs::write(root.path().join("accepted-spec.json"), file.to_string()).unwrap();
    assert_eq!(queue.settings(None).unwrap().revision, 9);

    settings.spec.quality.require_intensity = false;
    let (record, _) = Catalog::open_readonly(&queue.archive.as_ref().unwrap().catalog_dir)
        .unwrap()
        .verified_archive(&id)
        .unwrap()
        .unwrap();
    queue.state.lock().unwrap().running = Some(Running {
        key: job_key(&record, &settings, None).unwrap(),
        token: "a".into(),
    });
    assert!(matches!(
        queue.request(ReplaySource::Archive(&id), None).unwrap(),
        ReplayStatus::Pending(token) if token == "a"
    ));
    let mut draft = settings.spec.clone();
    draft.trajectory.step_turns = 513;
    assert!(matches!(
        queue
            .request(ReplaySource::Archive(&id), Some(draft))
            .unwrap(),
        ReplayStatus::Busy
    ));
    queue.state.lock().unwrap().finish(Ok("fixture".into()));
    assert!(matches!(
        queue.request(ReplaySource::Archive(&id), None).unwrap(),
        ReplayStatus::Ready { token, result_json } if token == "a" && &*result_json == "fixture"
    ));
}

fn retained_fixture() -> (SpillInput, TuneResult, RetainedWorkerJob) {
    let input = SpillInput {
        schema_version: 1,
        acquisition_id: "recorded".into(),
        source_time_ms: TARGET,
        captured_at_ms: TARGET + 5,
        injection_modes: None,
        synthetic: false,
        traces: ["HP102", "HP104"]
            .into_iter()
            .enumerate()
            .map(|(index, id)| TraceInput {
                id: id.into(),
                plane: "H".into(),
                digitizer: format!("digitizer{index}"),
                ring_order: (index + 1) as f64,
                source_key: format!("{{BPM}}:{id}:POSITION_RAW_R"),
                source_stream_id: format!("{TARGET}-0"),
                intensity_stream_id: Some(format!("{TARGET}-0")),
                beam_threshold: 200.0,
                samples: (0..512)
                    .map(|i| (std::f64::consts::TAU * 0.65 * f64::from(i)).sin() as f32)
                    .collect(),
                intensity: Some(vec![500.0; 512]),
            })
            .collect(),
        warnings: vec![],
    };
    let mut spec = MeasurementSpec::default();
    spec.selection.window_turns = 128;
    spec.selection.step_turns = 64;
    spec.trajectory.window_turns = 128;
    spec.trajectory.step_turns = 64;
    spec.tracking.injection_window_turns = 128;
    spec.search.fit_windows = 3;
    spec.analysis_end_turn = None;
    spec.planes.h.n = 2;
    spec.planes.v.enabled = false;
    let capture = TuneResult {
        schema_version: 1,
        algorithm: ANALYSIS_VERSION.into(),
        software_version: "fixture".into(),
        generation: 7,
        acquisition_id: input.acquisition_id.clone(),
        source_time_ms: input.source_time_ms,
        processed_at_ms: TARGET + 50,
        configuration_revision: 9,
        result_kind: "live".into(),
        synthetic: false,
        processing_ms: 45,
        superseded_acquisitions: 0,
        effective_spec: spec.clone(),
        sources: input.traces.iter().map(SourceProvenance::from).collect(),
        injection: None,
        planes: BTreeMap::new(),
        warnings: Vec::new(),
    };
    let job = RetainedWorkerJob {
        capture_id: capture.acquisition_id.clone(),
        capture_generation: capture.generation,
        settings: AcceptedSpec {
            revision: capture.configuration_revision,
            spec,
        },
        private_spec: false,
        generation: 1,
        orbit: None,
    };
    (input, capture, job)
}

#[test]
fn retained_refit_uses_numeric_intensity_and_the_selected_generation() {
    let (input, capture, mut job) = retained_fixture();
    let original = analyze_retained(&input, &capture, &job).unwrap();
    assert_eq!(original.result_kind, RETAINED_REPLAY_KIND);
    assert_eq!(original.configuration_revision, 9);
    assert_eq!(original.generation, 1);
    assert_eq!(original.planes["H"].windows[0].beam_fraction, Some(1.0));
    assert!(original.planes["H"].windows[0].q.is_some());

    job.settings.spec.quality.beam_threshold_override = Some(600.0);
    assert!(analyze_retained(&input, &capture, &job).is_err());
    job.private_spec = true;
    let changed = analyze_retained(&input, &capture, &job).unwrap();
    assert_eq!(changed.planes["H"].windows[0].beam_fraction, Some(0.0));
    assert!(changed.planes["H"].windows[0].q.is_none());
    assert_eq!(
        original.planes["H"].windows[0].candidate_q,
        changed.planes["H"].windows[0].candidate_q
    );
    assert!(
        capture
            .effective_spec
            .quality
            .beam_threshold_override
            .is_none()
    );

    let mut mismatched = input;
    mismatched.traces[0].intensity_stream_id = Some(format!("{TARGET}-1"));
    assert!(
        analyze_retained(&mismatched, &capture, &job)
            .unwrap_err()
            .to_string()
            .contains("retained source HP102 disagrees")
    );
}

#[test]
#[ignore = "requires a fresh, isolated loopback Redis instance"]
fn retained_worker_loads_the_saved_generation_and_applies_a_private_threshold() -> Result<()> {
    let redis = RedisState::from_env()?.context("set the URL for an isolated fixture Redis")?;
    ensure!(
        redis_saved::list(&redis, None, 1, None)?
            .captures
            .is_empty(),
        "fixture requires an empty saved capture index"
    );
    let (input, capture, mut job) = retained_fixture();
    let writer = redis_saved::Writer::start(redis.clone())?;
    writer.enqueue_shared(
        Arc::new(crate::tune::injection_output::MeasuredInput::new(input)),
        Arc::new(capture),
    )?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let original_json = loop {
        if let Ok(saved) = redis_saved::get(&redis, &job.capture_id, job.capture_generation) {
            break saved.json;
        }
        ensure!(
            Instant::now() < deadline,
            "saved generation was never committed"
        );
        thread::sleep(Duration::from_millis(10));
    };

    job.private_spec = true;
    job.settings.spec.quality.beam_threshold_override = Some(600.0);
    job.orbit = Some(OrbitRange { start: 2, end: 465 });
    let work = tempfile::tempdir()?;
    let job_path = work.path().join("job.json");
    std::fs::write(&job_path, serde_json::to_vec(&job)?)?;
    run_worker(&job_path)?;
    let output: serde_json::Value =
        serde_json::from_slice(&std::fs::read(work.path().join("result.json"))?)?;
    assert_eq!(output["result_kind"], RETAINED_REPLAY_KIND);
    assert_eq!(output["retained"]["generation"], job.capture_generation);
    assert_eq!(output["retained"]["threshold_override"], 600.0);
    assert_eq!(output["retained"]["waveforms"]["paired_channels"], 2);
    assert_eq!(output["planes"]["H"]["windows"][0]["beam_fraction"], 0.0);
    assert!(output["planes"]["H"]["windows"][0]["q"].is_null());
    assert_eq!(
        redis_saved::get(&redis, &job.capture_id, job.capture_generation)?.json,
        original_json
    );
    Ok(())
}

#[test]
fn transfer_rejects_bad_receipts_corrupt_bytes_and_overrun() {
    let root = tempfile::tempdir().unwrap();
    let bytes = b"archive";
    let raw = json!({
        "receipt_version": 1, "verified": true, "event_id": "spill_1", "target_ms": 1,
        "relative_path": "fixture", "remote_path": "/fixture", "capture_status": "Complete",
        "sha256": format!("{:x}", Sha256::digest(bytes)), "manifest_sha256": "f".repeat(64),
        "bytes": bytes.len(),
    });
    let receipt: Receipt = serde_json::from_value(raw.clone()).unwrap();
    let response = |raw: &Value, data: &[u8]| {
        let mut payload = (json!({"ok": true, "receipt": raw}).to_string() + "\n").into_bytes();
        payload.extend_from_slice(data);
        io::Cursor::new(payload)
    };
    let good = root.path().join("good");
    receive_archive(response(&raw, bytes), &receipt, &good).unwrap();
    assert_eq!(std::fs::read(good).unwrap(), bytes);
    let mut wrong = raw.clone();
    wrong["manifest_sha256"] = json!("bad");
    for (label, header, data) in [
        ("receipt", &wrong, bytes.as_slice()),
        ("corrupt", &raw, b"badhash"),
        ("overrun", &raw, b"archive-extra"),
        ("truncated", &raw, b"x"),
    ] {
        assert!(
            receive_archive(response(header, data), &receipt, &root.path().join(label)).is_err()
        );
    }
}

#[test]
fn supervisor_kills_and_reaps_child_at_the_shared_deadline() {
    let mut child = Command::new("/bin/sleep").arg("2").spawn().unwrap();
    let deadline = Instant::now() + Duration::from_millis(10);
    assert!(wait_child(&mut child, deadline).is_err());
    assert!(child.try_wait().unwrap().is_some());
}

#[test]
fn early_injection_windows_retain_stored_indices_after_a_nonfinite_first_sample() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("p.bin");
    let mut values = vec![2.0_f32; 1024];
    values[0] = f32::NAN;
    values[injection::REQUIRED_TURNS - 1] = 7.0;
    std::fs::write(
        &data,
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let row = PositionStream {
        source_id: "HP101".into(),
        source_endpoint: None,
        stream_key: "HP101:P".into(),
        bpm_ip: "node".into(),
        stream_id: "123-4".into(),
        digitizer: "d".into(),
        plane: "H".into(),
        payload_file: data,
        sample_count: values.len(),
    };
    let prefix = read_position(dir.path(), &row).unwrap();
    assert_eq!(prefix.len(), injection::REQUIRED_TURNS);
    assert!(prefix[0].is_nan());
    assert_eq!(prefix[injection::REQUIRED_TURNS - 1], 7.0);
}
