use super::super::{browser::Origin, captures::Capture};
use super::*;
use bpm_registry::dring::injection::RESULT_LEAF;

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/dring_injection_publication.json"
    ))
    .unwrap()
}

fn publish(d: &mut DringDashboard, payload: &Value, now: f64) -> String {
    ingest(&mut d.state.feed, RESULT_LEAF, payload, now);
    d.state.tune.tick(&d.state.feed, now, true);
    d.state.now = now;
    draw(d, 80, 24)
}

#[test]
fn fast_publication_precedes_long_result_and_expires_on_source_clock() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    assert!(d.state.feed.subscribed(&pv(RESULT_LEAF)));
    let mut p = fixture();
    let now = p["source_time_ms"].as_u64().unwrap() as f64 / 1000. + 0.2;
    let text = publish(&mut d, &p, now);
    assert!(
        text.contains("INJECTION LIVE · id 1796133600100-0123456789abcdef · pub 1796133600170"),
        "{text}"
    );
    for expected in [
        "H ΔQ +0.00200",
        "V ΔQ -0.00350",
        "E 2–129 / L 338–465 · overlap ≥0.80",
        "30/12",
        "28/11",
        "Waiting for first capture",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    d.state.now += 31.;
    let text = draw(&mut d, 80, 24);
    assert!(
        text.contains("INJECTION STALE") && !text.contains("ΔQ +0.00200"),
        "{text}"
    );
    for (pointer, bad, reason) in [
        ("/synthetic", json!(true), "SYNTHETIC"),
        ("/captured_at_ms", json!(1), "FUTURE SOURCE"),
        (
            "/injection/acquisition_id",
            json!("wrong"),
            "MISSING OR MISMATCHED RESULT",
        ),
        (
            "/injection/source_time_ms",
            json!(1),
            "MISSING OR MISMATCHED RESULT",
        ),
        (
            "/injection/beam_evidence",
            json!("archive_gate"),
            "UNQUALIFIED BEAM",
        ),
        ("/injection/mode_evidence", Value::Null, "UNQUALIFIED MODE"),
    ] {
        let mut bad_payload = p.clone();
        *bad_payload.pointer_mut(pointer).unwrap() = bad;
        let text = publish(&mut d, &bad_payload, now);
        assert!(
            text.contains(reason) && !text.contains("ΔQ +0.00200"),
            "{text}"
        );
    }
    p["injection"]["planes"]["H"]["state"] = json!("suppressed");
    p["injection"]["planes"]["H"]["reasons"] = json!(["early_weak_beam"]);
    let text = publish(&mut d, &p, now);
    assert!(
        text.contains("early_weak_beam")
            && text.contains("H ΔQ —")
            && text.contains("V ΔQ -0.00350"),
        "{text}"
    );
    d.state
        .feed
        .ingest(&pv(RESULT_LEAF), PvStatus::Disconnected, None, now);
    let text = draw(&mut d, 80, 24);
    assert!(text.contains("INJECTION DISCONNECTED") && !text.contains("V ΔQ -0.00350"));
}

#[test]
fn fast_publication_requires_the_same_supported_fit_version_on_both_records() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    let mut payload = fixture();
    let now = payload["source_time_ms"].as_u64().unwrap() as f64 / 1000. + 0.2;
    payload["algorithm"] = json!("injection-tune-delta-v2");
    let text = publish(&mut d, &payload, now);
    assert!(text.contains("MISSING OR MISMATCHED RESULT"), "{text}");
    assert!(!text.contains("H ΔQ +0.00200"), "{text}");

    payload["injection"]["algorithm"] = payload["algorithm"].clone();
    let text = publish(&mut d, &payload, now);
    assert!(text.contains("INJECTION LIVE"), "{text}");
    assert!(text.contains("H ΔQ +0.00200"), "{text}");
    assert!(
        text.contains("E 2–129 / L 338–465 · overlap ≥0.60"),
        "{text}"
    );

    payload["algorithm"] = json!("injection-tune-delta-v3");
    payload["injection"]["algorithm"] = payload["algorithm"].clone();
    let text = publish(&mut d, &payload, now);
    assert!(text.contains("INJECTION INVALID"), "{text}");
    assert!(!text.contains("H ΔQ +0.00200"), "{text}");
}

#[test]
fn held_saved_and_private_replay_use_only_their_exact_embedded_measurement() {
    let r = Registry::spawn();
    let mut d = DringDashboard::new(&r);
    d.state.show_view(View::Tune, &r);
    let p = fixture();
    publish(&mut d, &p, 1796133600.2);
    d.state.tune.pause_capture();
    let mut held = serde_json::to_value(result(2)).unwrap();
    for (origin, beam, expected) in [
        (
            Origin::Saved,
            "paired_live_intensity",
            "INJECTION SAVED · id spill-2",
        ),
        (
            Origin::Replay,
            "archive_gate",
            "INJECTION REPLAY · id spill-2",
        ),
    ] {
        held["injection"] = p["injection"].clone();
        let overlap = if origin == Origin::Saved {
            held["injection"]["algorithm"] = json!("injection-tune-delta-v2");
            "0.60"
        } else {
            "0.80"
        };
        held["injection"]["beam_evidence"] = json!(beam);
        let show = |d: &mut DringDashboard, v: &Value| {
            d.state
                .tune
                .show_capture(Capture::parse(&v.to_string()).unwrap(), origin);
            draw(d, 80, 24)
        };
        let text = show(&mut d, &held);
        assert!(
            text.contains("Injection identity or schema mismatch") && !text.contains("ΔQ +0.00200"),
            "{text}"
        );
        held["injection"]["acquisition_id"] = held["acquisition_id"].clone();
        held["injection"]["source_time_ms"] = held["source_time_ms"].clone();
        let text = show(&mut d, &held);
        assert!(
            text.contains(expected)
                && text.contains("ΔQ +0.00200")
                && text.contains(&format!("overlap ≥{overlap}"))
                && !text.contains("INJECTION LIVE"),
            "{text}"
        );
        if origin == Origin::Saved {
            held["injection"]["mode_evidence"] = Value::Null;
            let text = show(&mut d, &held);
            assert!(
                text.contains("H ΔQ —") && !text.contains("ΔQ +0.00200"),
                "{text}"
            );
        }
        held.as_object_mut().unwrap().remove("injection");
        let text = show(&mut d, &held);
        assert!(
            text.contains("No injection result in this capture") && !text.contains("ΔQ +0.00200"),
            "{text}"
        );
    }
}
