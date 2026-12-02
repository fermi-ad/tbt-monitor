use super::{catalog, db, report, streams};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn database() -> Connection {
    let c = db::open(Path::new(":memory:"), true).unwrap();
    c.execute("INSERT INTO metadata VALUES ('start_ms',1)", [])
        .unwrap();
    for source in ["clock", "result", "catalog"] {
        db::health(&c, source, 1_000_000, None).unwrap();
    }
    c
}
fn pulse(c: &Connection, event: i64) {
    c.execute(
        "INSERT OR IGNORE INTO pulses VALUES ('clock',?1,0,?2,?3,?4,1,?2,?4,'redis-epoch','fixture',X'00')",
        params![
            streams::CLOCK,
            format!("{event}-0"),
            event * 1_000_000,
            event
        ],
    )
    .unwrap();
}
fn capture(c: &Connection, ms: i64, id: &str, kind: &str) {
    c.execute("INSERT INTO captures VALUES ('catalog',0,?1,?1,?2,?1+400,?3)",params![ms,kind,json!({"streams":[{"source_endpoint":"redis://board:6379/0","digitizer":"board","stream_key":"H","stream_id":id}]}).to_string()]).unwrap();
}
fn result(c: &Connection, source: i64, published: i64, kind: &str, h_ok: bool, seq: i64) -> Value {
    let id = format!("{source}-{seq}");
    let mut p = json!({"schema_version":1,"result_kind":kind,"acquisition_id":format!("capture:{source}"),"source_time_ms":source,"captured_at_ms":source+30,"processed_at_ms":source+45,"published_at_ms":published,"stale_after_ms":30000,"synthetic":false,
      "sources":[{"source_endpoint":"redis://board:6379/0","source_key":"H","source_stream_id":id,"intensity_endpoint":"redis://board:6379/0","intensity_key":"I","intensity_stream_id":id}],
      "injection":{"beam_evidence":"paired_live_intensity","planes":{"H":{"state":if h_ok{"valid"}else{"suppressed"},"delta_q":if h_ok{Some(0.001)}else{None},"reasons":if h_ok{vec![]}else{vec!["weak_peak"]}},"V":{"state":"suppressed","delta_q":null}}}});
    let algorithm = tbt_monitor::tune::injection::ALGORITHM;
    p["algorithm"] = json!(algorithm);
    p["injection"]["schema_version"] = json!(1);
    p["injection"]["algorithm"] = json!(algorithm);
    p["injection"]["acquisition_id"] = p["acquisition_id"].clone();
    p["injection"]["source_time_ms"] = p["source_time_ms"].clone();
    p["sources"][0]["id"] = json!("H");
    p["injection"]["mode_evidence"] = json!({"interval_start_ms":source-1000,"interval_end_ms":source+1000,"global":{"qualified":true},"digitizers":{"board":{"qualified":true}}});
    for window in ["early", "late"] {
        p["injection"]["planes"]["H"][window] = json!({"numerical_passed":h_ok,"contributing_bpms":["H"],"n_channels":1,"contributing_sources":[{"id":"H","digitizer":"board","source_key":"H","source_stream_id":id,"intensity_stream_id":id}]});
    }
    let bytes = serde_json::to_vec(&p).unwrap();
    streams::record_publication(
        c,
        "redis://out:6391/0",
        streams::RESULT,
        0,
        &format!("{published}-0"),
        published + 1,
        Ok(&bytes),
    )
    .unwrap();
    p
}
fn receipt(c: &Connection, p: &Value, observed: i64, client: &str) {
    db::add_receipt(
        c,
        &db::Receipt {
            kind: "rendered".into(),
            client: client.into(),
            acquisition_id: p["acquisition_id"].as_str().unwrap().into(),
            published_at_ms: p["published_at_ms"].as_i64().unwrap(),
            observed_at_ms: observed,
            visible_planes: if p["injection"]["planes"]["H"]["state"] == "valid" {
                vec!["H".into()]
            } else {
                vec![]
            },
        },
    )
    .unwrap()
}

#[test]
fn changing_cadence_and_offsets_require_mode_evidence_and_exact_render_revision() {
    let c = database();
    for event in [10_000, 15_000, 20_000] {
        pulse(&c, event);
    }
    capture(&c, 10_775, "10775-99", "accepted");
    let weak = result(&c, 10_775, 10_900, "live", false, 99);
    receipt(&c, &weak, 10_930, "w5-bpm-hub");
    let usable = result(&c, 10_775, 14_900, "source_refresh", true, 99);
    receipt(&c, &usable, 15_100, "web-bpm-hub");
    receipt(&c, &usable, 15_300, "web-bpm-hub");
    let r = report::build(&c, 10_000, 1, 20_000).unwrap();
    assert_eq!(r["qualified_expected_count"], Value::Null);
    assert_eq!(r["pulses"][0]["state"], "machine_mode_unqualified");
    db::add_mode(
        &c,
        9000,
        22_000,
        "dr_injection",
        "fixture timing comparison",
        775,
        7,
    )
    .unwrap();
    assert!(db::add_mode(&c, 10_000, 19_000, "dr_injection", "overlap", 775, 7).is_err());
    let r = report::build(&c, 10_000, 1, 20_000).unwrap();
    assert_eq!(r["qualified_expected_count"], 1);
    assert_eq!(r["before_next"]["client_render"]["met"], 1);
    assert_eq!(r["before_next"]["H_usable_rendered"]["missed"], 1);
    assert_eq!(
        r["before_next"]["H_usable_published"]["fraction_all_expected"],
        1.0
    );
    assert_eq!(
        r["before_next"]["V_usable_published"]["fraction_all_expected"],
        0.0
    );
    assert_eq!(
        r["pulses"][0]["plane_delivery"]["H"]["first_usable_frame_flush_ms"],
        15_100
    );
    assert_eq!(
        r["latency_qualified_pulses"]["H_usable_rendered"]["p95_ms"],
        5100
    );
}

#[test]
fn ambiguous_owners_conflicting_exact_ids_and_catalog_states() {
    let c = database();
    db::add_mode(&c, 1000, 99_000, "dr_injection", "fixture", 400, 25).unwrap();
    for event in [
        10_000, 10_005, 20_000, 30_000, 40_000, 50_000, 60_000, 70_000, 90_000,
    ] {
        pulse(&c, event);
    }
    capture(&c, 10_400, "10400-66", "accepted");
    result(&c, 10_400, 11_000, "live", true, 66);
    capture(&c, 20_400, "20400-1", "accepted");
    result(&c, 20_400, 21_000, "live", true, 2);
    capture(&c, 30_400, "30400-1", "rejected_no_beam");
    capture(&c, 40_400, "40400-1", "accepted");
    result(&c, 40_400, 40_500, "live", false, 1);
    capture(&c, 50_400, "50400-1", "accepted");
    let r = report::build(&c, 10_000, 9, 91_000).unwrap();
    let states: Vec<_> = r["pulses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        [
            "ambiguous",
            "ambiguous",
            "ambiguous",
            "no_beam_gate",
            "published",
            "missing_result",
            "missing_capture_evidence",
            "missing_capture_evidence",
            "pending"
        ]
    );
    assert_eq!(r["counts"]["H_usable"], 0);
    assert_eq!(
        r["pulses"][4]["result_candidates"][0]["H_reasons"][0],
        "weak_peak"
    );
    db::gap(&c, "clock", 55_000, Some(61_000), "counter jump").unwrap();
    db::gap(&c, "result", 54_000, Some(75_000), "trim").unwrap();
    let now = report::build(&c, 10_000, 9, 91_000).unwrap();
    assert!(now["qualified_expected_count"].is_null());
    assert_eq!(now["pulses"][6]["state"], "coverage_unknown");
    assert_eq!(
        now["pulses"][5]["before_next_observed_pulse"]["published"],
        "unknown"
    );
    assert_eq!(
        now["latency_qualified_pulses"]["clock_to_client_render"]["observed"],
        0
    );
}

#[test]
fn one_hundred_shot_quantiles_missing_receipts_and_replayed_publications() {
    let c = database();
    db::add_mode(&c, 1000, 999_999, "dr_injection", "fixture", 120, 2).unwrap();
    for i in 0..=100 {
        let ms = 2000 + i * 5000;
        pulse(&c, ms);
        pulse(&c, ms);
        if i < 100 {
            let target = ms + 120;
            let id = format!("{target}-1");
            capture(&c, target, &id, "accepted");
            let p = result(&c, target, ms + 200 + i, "live", true, 1);
            result(&c, target, ms + 200 + i, "live", true, 1);
            if i < 95 {
                receipt(&c, &p, ms + 300 + i, "w5-bpm-hub");
            }
        }
    }
    let r = report::build(&c, 2000, 100, 510_000).unwrap();
    assert_eq!(r["counts"]["observed"], 100);
    assert_eq!(r["counts"]["H_usable"], 100);
    assert_eq!(
        r["latency_qualified_pulses"]["H_usable_published"]["p50_ms"],
        249
    );
    assert_eq!(
        r["latency_qualified_pulses"]["H_usable_published"]["p95_ms"],
        294
    );
    assert_eq!(r["before_next"]["H_usable_rendered"]["unknown"], 5);
    assert_eq!(r["before_next"]["H_usable_rendered"]["met"], 95);
    assert!(r["before_next"]["H_usable_rendered"]["fraction_all_expected"].is_null());
}

#[test]
fn independent_catalog_tracks_trimmed_decisions_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.sqlite");
    let archive = Connection::open(&path).unwrap();
    archive.execute_batch("CREATE TABLE decisions(decision_seq INTEGER PRIMARY KEY,target_ms INTEGER,kind TEXT,created_at_ms INTEGER,details_json TEXT);CREATE TABLE archives(target_ms INTEGER,event_id TEXT,sha256 TEXT,relative_path TEXT); INSERT INTO decisions VALUES (1,1000,'rejected_mode',1050,'{}');").unwrap();
    let mut c = database();
    catalog::poll(&mut c, &path, None, 1, 1100).unwrap();
    catalog::poll(&mut c, &path, None, 1, 1101).unwrap();
    archive.execute_batch("DELETE FROM decisions;INSERT INTO decisions VALUES(4,5000,'rejected_no_beam',5050,'{}')").unwrap();
    catalog::poll(&mut c, &path, None, 1, 5555).unwrap();
    let counts:(i64,i64)=c.query_row("SELECT (SELECT COUNT(*) FROM captures),(SELECT COUNT(*) FROM gaps WHERE reason='decision_retention_gap')",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(counts, (2, 1));
    // An interrupted ingest cannot commit the next cursor.
    let prior = db::cursor(&c, path.to_str().unwrap()).unwrap();
    archive
        .execute_batch("INSERT INTO decisions VALUES(5,6000,'accepted',6500,'broken')")
        .unwrap();
    assert!(catalog::poll(&mut c, &path, None, 1, 6650).is_err());
    assert_eq!(db::cursor(&c, path.to_str().unwrap()).unwrap(), prior);
}

#[test]
fn external_logger_and_capture_exports_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let logger = dir.path().join("logger.csv");
    let inventory = dir.path().join("inventory.json");
    fs::write(&logger,"panel,logger_node,logger_list,data_event,epoch_ms,time\nH,Muon6,11,\"e,90,e,0\",10000,x\nH,Muon6,11,\"e,90,e,0\",20000,x\n").unwrap();
    fs::write(&inventory, r#"[{"plane":"H","target_ms":10254}]"#).unwrap();
    let r = report::replay(&logger, &inventory).unwrap();
    assert_eq!(r["observed"], 2);
    assert_eq!(r["archive_timing_candidates"], 1);
    assert_eq!(r["missing"][0]["event_ms"], 20_000);
}

#[test]
fn report_qualifies_both_fixed_fit_methods_with_their_recorded_identity() {
    use tbt_monitor::tune::injection::{ALGORITHM, LEGACY_ALGORITHM};

    let c = database();
    db::add_mode(&c, 1000, 40_000, "dr_injection", "fixture", 254, 5).unwrap();
    for event in [10_000, 15_000, 20_000] {
        pulse(&c, event);
    }
    capture(&c, 10_254, "10254-1", "accepted");
    let mut legacy = result(&c, 10_254, 11_000, "live", true, 1);
    legacy["algorithm"] = json!(LEGACY_ALGORITHM);
    legacy["injection"]["algorithm"] = json!(LEGACY_ALGORITHM);
    c.execute("UPDATE publications SET payload=?", [legacy.to_string()])
        .unwrap();
    capture(&c, 15_254, "15254-1", "accepted");
    result(&c, 15_254, 16_000, "live", true, 1);
    let r = report::build(&c, 10_000, 2, 21_000).unwrap();
    assert_eq!(r["counts"]["H_usable"], 2);
    assert_eq!(
        r["pulses"][0]["plane_delivery"]["H"]["algorithm"],
        LEGACY_ALGORITHM
    );
    assert_eq!(
        r["pulses"][1]["plane_delivery"]["H"]["algorithm"],
        ALGORITHM
    );
}

#[test]
fn wrong_inner_identity_or_missing_intensity_never_qualifies_a_plane() {
    for fault in [
        "unpaired",
        "wrong_mode",
        "missing_mode",
        "wrong_digitizer",
        "wrong_inner",
        "wrong_channel",
        "unsupported_algorithm",
        "render_without_value",
    ] {
        let c = database();
        db::add_mode(&c, 1000, 40_000, "dr_injection", "fixture", 254, 5).unwrap();
        pulse(&c, 10_000);
        pulse(&c, 15_000);
        capture(&c, 10_254, "10254-1", "accepted");
        let mut value = result(&c, 10_254, 11_000, "live", true, 1);
        match fault {
            "wrong_mode" => {
                value["injection"]["mode_evidence"]["digitizers"]["board"]["qualified"] =
                    json!(false)
            }
            "missing_mode" => value["injection"]["mode_evidence"] = Value::Null,
            "wrong_digitizer" => {
                value["injection"]["planes"]["H"]["late"]["contributing_sources"][0]["digitizer"] =
                    json!("other")
            }
            "unpaired" => value["sources"][0]["intensity_stream_id"] = Value::Null,
            "wrong_inner" => value["injection"]["acquisition_id"] = json!("different"),
            "wrong_channel" => {
                value["injection"]["planes"]["H"]["late"]["contributing_bpms"] =
                    json!(["different"])
            }
            "unsupported_algorithm" => value["algorithm"] = json!("different"),
            _ => {
                db::add_receipt(
                    &c,
                    &db::Receipt {
                        kind: "rendered".into(),
                        client: "w5-bpm-hub".into(),
                        acquisition_id: "capture:10254".into(),
                        published_at_ms: 11_000,
                        observed_at_ms: 11_050,
                        visible_planes: vec![],
                    },
                )
                .unwrap();
            }
        }
        c.execute("UPDATE publications SET payload=?", [value.to_string()])
            .unwrap();
        let r = report::build(&c, 10_000, 1, 20_000).unwrap();
        if fault == "render_without_value" {
            assert_eq!(r["counts"]["H_usable"], 1);
            assert_eq!(r["before_next"]["client_render"]["met"], 1);
            assert_eq!(r["before_next"]["H_usable_rendered"]["unknown"], 1);
        } else {
            assert_eq!(r["counts"]["H_usable"], 0, "{fault}");
            assert_eq!(
                r["before_next"]["H_usable_published"]["unknown"], 1,
                "{fault}"
            );
        }
    }
}

#[test]
fn live_clock_format_matches_the_full_id_and_keeps_the_wire() {
    let sec = 1_700_000_503u32;
    let subsec = 457_825_007u32;
    let bytes = [sec.to_le_bytes(), subsec.to_le_bytes()].concat();
    let total = i64::from(sec) * 1_000_000_000 + i64::from(subsec);
    let id = format!("{}-{}", total / 1_000_000, total % 1_000_000);
    assert_eq!(
        streams::clock_time(&id, &bytes).unwrap(),
        (total, "le_u32_sec_nsec")
    );
    assert_eq!(
        streams::clock_time(&id, &total.to_le_bytes()).unwrap(),
        (total, "le_i64_epoch_ns")
    );
    assert!(streams::clock_time(&format!("{}-6", total / 1_000_000), &bytes).is_err());
}

#[test]
fn clock_timestamp_reused_after_restart_never_counts_as_two_expected() {
    let c = database();
    db::add_mode(&c, 1000, 50_000, "dr_injection", "test", 200, 10).unwrap();
    pulse(&c, 5000);
    pulse(&c, 12000);
    c.execute("INSERT INTO pulses SELECT endpoint,stream_key,1,entry_id,event_ns,event_ms,1,counter_id,seen_ms,'new_run',wire_format,payload FROM pulses WHERE event_ms=5000",[]).unwrap();
    let r = report::build(&c, 5000, 2, 20_000).unwrap();
    assert_eq!(r["counts"]["observed"], 2);
    assert_eq!(r["counts"]["repeated_clock_identity"], 2);
    assert_eq!(r["counts"]["ambiguous"], 2);
    assert!(r["qualified_expected_count"].is_null());
    assert_eq!(r["before_next"]["published"]["unknown"], 2);
}

#[test]
fn capture_beyond_attested_window_retains_outlier_and_unknown_deadline() {
    let c = database();
    db::add_mode(&c, 1000, 30_000, "dr_injection", "fixture", 320, 4).unwrap();
    pulse(&c, 10_000);
    pulse(&c, 15_000);
    capture(&c, 10_363, "10363-2", "accepted");
    let r = report::build(&c, 10_000, 1, 25_500).unwrap();
    assert_eq!(r["pulses"][0]["state"], "outside_calibrated_window");
    assert_eq!(r["pulses"][0]["orphan_nearby_targets"][0]["offset_ms"], 363);
    assert_eq!(r["before_next"]["published"]["unknown"], 1);
    assert_eq!(r["counts"]["missing_capture_evidence"], 0);
}

#[test]
fn early_client_clock_and_stale_republication_do_not_qualify_delivery() {
    let c = database();
    db::add_mode(&c, 1000, 95_000, "dr_injection", "fixture", 254, 3).unwrap();
    pulse(&c, 10_000);
    pulse(&c, 15_000);
    pulse(&c, 20_000);
    capture(&c, 10_254, "10254-1", "accepted");
    let p = result(&c, 10_254, 11_000, "live", true, 1);
    receipt(&c, &p, 11_030, "w5-bpm-hub");
    c.execute("UPDATE publications SET entry_id='11300-0'", [])
        .unwrap();
    let r = report::build(&c, 10_000, 1, 18_000).unwrap();
    assert_eq!(r["before_next"]["client_render"]["unknown"], 1);
    assert_eq!(r["before_next"]["H_usable_rendered"]["unknown"], 1);
    c.execute("UPDATE publications SET entry_id='45000-0'", [])
        .unwrap();
    let r = report::build(&c, 10_000, 1, 50_000).unwrap();
    assert_eq!(r["counts"]["H_usable"], 0);
}
