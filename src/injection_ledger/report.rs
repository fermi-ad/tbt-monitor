use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const OFFSET: i64 = 254;
const TOLERANCE: i64 = 25;
const DEADLINE: i64 = 15000;
fn limits(event: i64) -> (i64, i64) {
    (event + OFFSET - TOLERANCE, event + OFFSET + TOLERANCE)
}
fn overlaps(c: &Connection, source: &str, start: i64, end: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM gaps WHERE source=?1 AND start_ms<=?2 AND COALESCE(end_ms,9223372036854775807)>=?3)
         OR COALESCE((SELECT checked_ms FROM health WHERE source=?1),0) < ?2-5000",
        params![source,end,start], |r|r.get(0))?)
}
fn owners(c: &Connection, target: i64) -> Result<i64> {
    // The covering range lets SQLite use the event-time index. The second
    // predicate evaluates each candidate with its own study calibration.
    Ok(c.query_row("SELECT COUNT(*) FROM pulses p JOIN modes m ON p.event_ms>=m.start_ms AND p.event_ms<m.end_ms
         WHERE m.mode='dr_injection' AND p.event_ms BETWEEN ?1-(SELECT MAX(offset_ms+tolerance_ms) FROM modes) AND ?1-(SELECT MIN(offset_ms-tolerance_ms) FROM modes)
         AND ?1-p.event_ms BETWEEN m.offset_ms-m.tolerance_ms AND m.offset_ms+m.tolerance_ms",[target],|r|r.get(0))?)
}
fn source_tuple(v: &Value) -> Option<(&str, &str, &str)> {
    let endpoint = v["source_endpoint"].as_str()?.trim_end_matches('/');
    let key = v["source_key"]
        .as_str()
        .or_else(|| v["stream_key"].as_str())?;
    let id = v["source_stream_id"]
        .as_str()
        .or_else(|| v["stream_id"].as_str())?;
    if endpoint.is_empty() || key.is_empty() || id.is_empty() {
        return None;
    }
    Some((endpoint, key, id))
}
fn coherent_sources(p: &Value) -> bool {
    let Some(target) = p["source_time_ms"].as_i64() else {
        return false;
    };
    p["sources"].as_array().is_some_and(|rows| {
        !rows.is_empty()
            && rows.iter().all(|s| {
                source_tuple(s).is_some_and(|(_, _, id)| {
                    id.split_once('-')
                        .and_then(|(m, n)| Some((m.parse::<i64>().ok()?, n.parse::<u64>().ok()?)))
                        .is_some_and(|(m, _)| target.abs_diff(m) <= 25)
                }) && (s["intensity_stream_id"].is_null()
                    || (s["intensity_stream_id"] == s["source_stream_id"]
                        && s["intensity_endpoint"] == s["source_endpoint"]
                        && s["intensity_key"].as_str().is_some_and(|k| !k.is_empty())))
            })
    })
}
fn identity(p: &Value, cap: &Value) -> &'static str {
    if !coherent_sources(p) {
        return "invalid_source_identity";
    }
    let Some(streams) = cap["streams"].as_array() else {
        return "provisional_timing";
    };
    let archive: BTreeMap<_, _> = streams
        .iter()
        .filter_map(source_tuple)
        .map(|(ep, k, id)| ((ep, k), id))
        .collect();
    let mut shared = 0;
    for (ep, k, id) in p["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(source_tuple)
    {
        if let Some(other) = archive.get(&(ep, k)) {
            if id != *other {
                return "conflicting_source_ids";
            }
            shared += 1;
        }
    }
    if shared > 0 {
        "shared_exact_source_ids"
    } else {
        "provisional_timing"
    }
}
fn contributors_match(p: &Value, q: &Value, cap: &Value) -> bool {
    let modes = &p["injection"]["mode_evidence"];
    let Some((start, end)) = modes["interval_start_ms"]
        .as_i64()
        .zip(modes["interval_end_ms"].as_i64())
    else {
        return false;
    };
    if modes["global"]["qualified"] != true
        || !p["source_time_ms"]
            .as_i64()
            .is_some_and(|v| (start..=end).contains(&v))
    {
        return false;
    }
    let archive: BTreeMap<_, _> = cap["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((source_tuple(s)?, s["digitizer"].as_str()?)))
        .collect();
    let sources: BTreeMap<_, _> = p["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["id"].as_str()?, s)))
        .collect();
    ["early", "late"].into_iter().all(|window| {
        let w = &q[window];
        let Some(names) = w["contributing_bpms"].as_array() else {
            return false;
        };
        let Some(contributors) = w["contributing_sources"].as_array() else {
            return false;
        };
        let unique: BTreeSet<_> = names.iter().filter_map(Value::as_str).collect();
        let detailed: BTreeSet<_> = contributors
            .iter()
            .filter_map(|v| v["id"].as_str())
            .collect();
        w["numerical_passed"] == true
            && !unique.is_empty()
            && unique.len() == names.len()
            && unique.len() as u64 == w["n_channels"].as_u64().unwrap_or(0)
            && detailed == unique
            && detailed.len() == contributors.len()
            && contributors.iter().all(|member| {
                let Some(source) = member["id"].as_str().and_then(|id| sources.get(id)) else {
                    return false;
                };
                let Some(tuple) = source_tuple(source) else {
                    return false;
                };
                let Some(board) = member["digitizer"].as_str() else {
                    return false;
                };
                let ms = tuple
                    .2
                    .split_once('-')
                    .and_then(|(ms, _)| ms.parse::<i64>().ok());
                archive.get(&tuple) == Some(&board)
                    && modes["digitizers"][board]["qualified"] == true
                    && ms.is_some_and(|v| (start..=end).contains(&v))
                    && member["source_key"] == source["source_key"]
                    && member["source_stream_id"] == source["source_stream_id"]
                    && source["intensity_stream_id"].is_string()
                    && source["intensity_stream_id"] == source["source_stream_id"]
                    && member["intensity_stream_id"] == source["intensity_stream_id"]
            })
    })
}
fn valid_plane(p: &Value, plane: &str, cap: &Value) -> bool {
    use tbt_monitor::tune::injection::{ALGORITHM, LEGACY_ALGORITHM};

    let inj = &p["injection"];
    let q = &inj["planes"][plane];
    let fresh_at_publication = p["published_at_ms"]
        .as_i64()
        .zip(p["source_time_ms"].as_i64())
        .and_then(|(published, source)| published.checked_sub(source))
        .zip(p["stale_after_ms"].as_i64())
        .is_some_and(|(age, limit)| age >= 0 && age <= limit);
    p["synthetic"] == false
        && fresh_at_publication
        && matches!(p["algorithm"].as_str(), Some(ALGORITHM | LEGACY_ALGORITHM))
        && inj["schema_version"] == 1
        && inj["algorithm"] == p["algorithm"]
        && inj["acquisition_id"] == p["acquisition_id"]
        && inj["source_time_ms"] == p["source_time_ms"]
        && contributors_match(p, q, cap)
        && inj["beam_evidence"] == "paired_live_intensity"
        && q["state"] == "valid"
        && q["delta_q"].as_f64().is_some_and(f64::is_finite)
}
fn quantiles(samples: &mut [i64]) -> Value {
    samples.sort_unstable();
    let at = |q: usize| {
        samples
            .get((samples.len() * q).div_ceil(100).saturating_sub(1))
            .copied()
    };
    json!({"observed":samples.len(),"p50_ms":at(50),"p95_ms":at(95)})
}
fn qualified_latency(start: i64, end: Option<i64>) -> Option<i64> {
    end.and_then(|n| n.checked_sub(start)).filter(|n| *n >= 0)
}

pub fn build(c: &Connection, start: i64, count: usize, as_of: i64) -> Result<Value> {
    ensure!(
        (1..=10_000).contains(&count) && start > 0 && as_of >= start,
        "invalid cohort bounds"
    );
    let mut q=c.prepare("SELECT endpoint,stream_key,epoch,entry_id,event_ns,event_ms,counter,counter_id FROM pulses WHERE event_ms BETWEEN ? AND ? ORDER BY event_ms,event_ns,entry_id LIMIT ?")?;
    let pulses: Vec<Value> = q
        .query_map(params![start, as_of, count + 1], |r| {
            Ok(json!({
                "endpoint":r.get::<_,String>(0)?, "key":r.get::<_,String>(1)?,
                "epoch":r.get::<_,i64>(2)?, "id":r.get::<_,String>(3)?,
                "event_ns":r.get::<_,i64>(4)?, "event_ms":r.get::<_,i64>(5)?,
                "counter":r.get::<_,Option<i64>>(6)?, "counter_id":r.get::<_,Option<String>>(7)?,
                "counter_key":super::streams::COUNTER
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut rows = Vec::new();
    let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
    let mut latencies: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    let mut verdicts: BTreeMap<String, usize> = BTreeMap::new();
    for (i, pulse) in pulses.iter().take(count).enumerate() {
        let event = pulse["event_ms"].as_i64().unwrap();

        let mode: Option<(String, String,i64,i64)> = c
            .query_row(
                "SELECT mode,evidence,offset_ms,tolerance_ms FROM modes WHERE start_ms<=? AND end_ms>?",
                params![event, event],
                |r| Ok((r.get(0)?, r.get(1)?,r.get(2)?,r.get(3)?)),
            )
            .optional()?;
        let qualified = mode.as_ref().is_some_and(|m| m.0 == "dr_injection");
        let (lo, hi) = mode
            .as_ref()
            .filter(|m| m.0 == "dr_injection")
            .map_or((1, 0), |m| (event + m.2 - m.3, event + m.2 + m.3));
        let mut caps: Vec<Value> = vec![];
        let mut stmt=c.prepare("SELECT catalog,epoch,decision_seq,target_ms,kind,created_ms,details FROM captures WHERE target_ms BETWEEN ? AND ? AND created_ms<=?")?;
        for r in stmt.query_map(params![lo, hi, as_of], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
            ))
        })? {
            let (db, epoch, seq, ms, kind, at, details) = r?;
            caps.push(json!({"db":db,"epoch":epoch,"seq":seq,"target_ms":ms,"kind":kind,"created_ms":at,"details":serde_json::from_str::<Value>(&details)?}));
        }
        let mut pubs = Vec::new();
        let mut stmt=c.prepare("SELECT endpoint,stream_key,epoch,entry_id,payload FROM publications WHERE source_ms BETWEEN ? AND ? ORDER BY CAST(substr(entry_id,1,instr(entry_id,'-')-1) AS INTEGER), entry_id")?;
        for r in stmt.query_map(params![lo, hi], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (ep, k, e, id, s) = r?;
            let mut p: Value = serde_json::from_str(&s)?;
            if p["published_at_ms"].as_i64().is_some_and(|ms| ms > as_of) {
                continue;
            }
            p["publication_identity"] = json!([ep, k, e, id]);
            pubs.push(p);
        }
        let acquisitions: BTreeSet<_> = pubs
            .iter()
            .filter_map(|p| p["acquisition_id"].as_str())
            .collect();
        let repeated_clock = c.query_row(
            "SELECT COUNT(*)>1 FROM pulses WHERE event_ms=? AND event_ns=?",
            params![event, pulse["event_ns"].as_i64()],
            |r| r.get::<_, bool>(0),
        )?;
        let mut ambiguous = repeated_clock || caps.len() > 1 || acquisitions.len() > 1;
        for t in caps
            .iter()
            .filter_map(|v| v["target_ms"].as_i64())
            .chain(pubs.iter().filter_map(|v| v["source_time_ms"].as_i64()))
        {
            ambiguous |= owners(c, t)? != 1;
        }
        // Locate plausible orphan targets outside the attested range. This is a
        // diagnostic search (2 seconds around the calibrated center), never an
        // alternative matching rule. Other pulses keep their own candidates.
        let mut outside = Vec::new();
        if let Some(m) = mode.as_ref().filter(|_| qualified) {
            let center = event + m.2;
            let mut stmt=c.prepare("SELECT target_ms,'collector' FROM captures WHERE target_ms BETWEEN ?1 AND ?2 AND target_ms NOT BETWEEN ?3 AND ?4 AND created_ms<=?5
                 UNION SELECT source_ms,'processor' FROM publications WHERE source_ms BETWEEN ?1 AND ?2 AND source_ms NOT BETWEEN ?3 AND ?4 AND seen_ms<=?5")?;
            for result in stmt.query_map(
                params![
                    center.saturating_sub(2000),
                    center.saturating_add(2000),
                    lo,
                    hi,
                    as_of
                ],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )? {
                let (time, origin) = result?;
                if owners(c, time)? == 0 {
                    outside.push(json!({"source":origin,"target_ms":time,"offset_ms":time-event}));
                }
            }
        }
        let uncalibrated = !outside.is_empty();
        ambiguous |= uncalibrated;
        let cap = caps.first().unwrap_or(&Value::Null);
        let kind = cap["kind"].as_str().unwrap_or("none");
        let gap_catalog = overlaps(c, "catalog", event, (event + DEADLINE).min(as_of))?;
        let gap_result = overlaps(c, "result", event, (event + DEADLINE).min(as_of))?;
        let mut candidates = Vec::new();
        let mut best: BTreeMap<&str, &Value> = BTreeMap::new();
        let mut capture = None;
        let mut computation = None;
        let mut publish = None;
        let mut received = None;
        let mut visible = None;
        let mut w5 = None;
        let mut web = None;
        let mut pair_seen = false;
        let mut first_path = None;
        let mut first_render_path = None;
        let mut unverifiable = BTreeSet::new();
        let mut plane_render: BTreeMap<&str, i64> = BTreeMap::new();
        let mut plane_metrics = BTreeMap::new();
        for p in &pubs {
            let linkage = identity(p, &cap["details"]);
            let synthetic = p["synthetic"] != false;
            let id = p["acquisition_id"].as_str().unwrap_or("");
            let first = p["published_at_ms"].as_i64();
            let redis_ms = p["publication_identity"][3]
                .as_str()
                .and_then(|id| id.split_once('-'))
                .and_then(|(ms, _)| ms.parse::<i64>().ok());
            let Some(commit_ms) = redis_ms.filter(|t| Some(*t) >= first && *t <= as_of) else {
                continue;
            };
            let observed = |stage: &str, client: Option<&str>| -> Result<Option<i64>> {
                Ok(c.query_row("SELECT MIN(observed_ms) FROM receipts WHERE kind=? AND acquisition_id=? AND published_ms=? AND observed_ms<=?4 AND (?5 IS NULL OR client=?5) AND observed_ms>=?6",params![stage,id,first,as_of,client,commit_ms],|r|r.get(0))?)
            };
            let render = observed("rendered", None)?;
            let w5_stamp = observed("rendered", Some("w5-bpm-hub"))?;
            let web_stamp = observed("rendered", Some("web-bpm-hub"))?;
            let pva = observed("pva_received", None)?;
            let planes = &p["injection"]["planes"];
            candidates.push(json!({
                "identity":p["publication_identity"], "acquisition_id":id,"kind":p["result_kind"],
                "algorithm":p["algorithm"],
                "source_ms":p["source_time_ms"],"capture_ms":p["captured_at_ms"],
                "process_ms":p["processed_at_ms"],"publish_ms":first,"pva_received_ms":pva,
                "client_rendered_ms":render,"w5_frame_flush_ms":w5_stamp,"web_frame_flush_ms":web_stamp,
                "association":linkage,"synthetic":synthetic,"H":planes["H"]["state"],"V":planes["V"]["state"],
                "H_reasons":planes["H"]["reasons"],"V_reasons":planes["V"]["reasons"],"warnings":p["warnings"]
            }));
            if matches!(
                linkage,
                "conflicting_source_ids" | "invalid_source_identity"
            ) {
                ambiguous = true;
                continue;
            }
            if synthetic || !matches!(p["result_kind"].as_str(), Some("live" | "source_refresh")) {
                continue;
            }
            let acq = p["captured_at_ms"].as_i64();
            let process = p["processed_at_ms"].as_i64();
            if !matches!((p["source_time_ms"].as_i64(),acq,process,first),(Some(s),Some(a),Some(b),Some(d)) if s<=a && a<=b && b<=d)
            {
                continue;
            }
            if first_path.is_none_or(|(_, _, prev)| commit_ms < prev) {
                first_path = Some((acq.unwrap(), process.unwrap(), commit_ms));
            }
            if let Some(shown) = render.filter(|t| *t >= commit_ms) {
                if first_render_path.is_none_or(|(_, old)| shown < old) {
                    first_render_path = Some((commit_ms, shown));
                }
            }
            capture = capture.into_iter().chain(acq).min();
            computation = computation.into_iter().chain(process).min();
            publish = publish.into_iter().chain(Some(commit_ms)).min();
            received = received.into_iter().chain(pva).min();
            visible = visible.into_iter().chain(render).min();
            w5 = w5.into_iter().chain(w5_stamp).min();
            web = web.into_iter().chain(web_stamp).min();
            pair_seen |= linkage == "shared_exact_source_ids";
            let fresh_at_commit = p["source_time_ms"]
                .as_i64()
                .zip(p["stale_after_ms"].as_i64())
                .is_some_and(|(source, ttl)| commit_ms >= source && commit_ms - source <= ttl);
            if fresh_at_commit
                && linkage == "shared_exact_source_ids"
                && kind == "accepted"
                && qualified
                && p["injection"]["beam_evidence"] == "paired_live_intensity"
            {
                for plane in ["H", "V"] {
                    if p["injection"]["planes"][plane]["state"] == "valid"
                        && !valid_plane(p, plane, &cap["details"])
                    {
                        unverifiable.insert(plane);
                    }
                    if valid_plane(p, plane, &cap["details"]) {
                        best.entry(plane).or_insert(p);
                        let plane_stamp:Option<i64>=c.query_row("SELECT min(observed_ms) FROM rendered_planes WHERE acquisition_id=? AND published_ms=? AND plane=? AND observed_ms<=? AND observed_ms<=? AND observed_ms>=?",
                            params![id,first,plane,as_of,p["source_time_ms"].as_i64().unwrap().saturating_add(p["stale_after_ms"].as_i64().unwrap_or(0)), commit_ms],|r|r.get(0))?;
                        if let Some(rendered) = plane_stamp {
                            plane_render
                                .entry(plane)
                                .and_modify(|t| *t = (*t).min(rendered))
                                .or_insert(rendered);
                        }
                    }
                }
            }
        }
        let archive = kind == "accepted";
        let state = if !qualified {
            "machine_mode_unqualified"
        } else if uncalibrated {
            "outside_calibrated_window"
        } else if ambiguous {
            "ambiguous"
        } else if kind == "rejected_no_beam" {
            "no_beam_gate"
        } else if !pubs.is_empty() && pubs.iter().all(|p| p["synthetic"] == true) {
            "synthetic"
        } else if publish.is_some() {
            "published"
        } else if pubs.iter().any(|v| v["result_kind"] == "superseded") {
            "superseded"
        } else if pubs.iter().any(|v| v["result_kind"] == "skipped") {
            "skipped"
        } else if !pubs.is_empty() {
            "unavailable"
        } else if as_of < event + DEADLINE {
            "pending"
        } else if gap_result || (!archive && gap_catalog) {
            "coverage_unknown"
        } else if archive {
            "missing_result"
        } else if kind != "none" {
            "collector_rejected"
        } else {
            "missing_capture_evidence"
        };
        let archive_commit = if archive {
            cap["created_ms"].as_i64()
        } else {
            None
        };
        let next = pulses.get(i + 1).and_then(|p| p["event_ms"].as_i64());
        let next_known = if let Some(n) = next {
            n>event && !overlaps(c, "clock", event + 1, n - 1)? &&
            c.query_row("SELECT EXISTS(SELECT 1 FROM modes WHERE mode='dr_injection' AND start_ms<=? AND end_ms>?)",params![event,n],|r|r.get::<_,bool>(0))?
        } else {
            false
        };
        for (key, ts) in [
            ("clock_to_capture", capture),
            ("clock_to_archive_commit", archive_commit),
            ("clock_to_processed", computation),
            ("clock_to_redis_publish", publish),
            ("clock_to_pva_received", received),
            ("clock_to_client_render", visible),
            ("clock_to_w5_frame_flush", w5),
            ("clock_to_web_frame_flush", web),
        ] {
            if qualified && !ambiguous {
                if let Some(delay) = qualified_latency(event, ts) {
                    latencies.entry(key).or_default().push(delay);
                }
            }
        }
        if qualified && !ambiguous {
            if let Some((captured, processed, committed)) = first_path {
                latencies
                    .entry("capture_to_processed")
                    .or_default()
                    .push(processed - captured);
                latencies
                    .entry("processed_to_redis_publish")
                    .or_default()
                    .push(committed - processed);
            }
            if let Some((committed, rendered)) = first_render_path {
                latencies
                    .entry("redis_publish_to_frame")
                    .or_default()
                    .push(rendered - committed);
            }
        }
        let mut deadlines = BTreeMap::new();
        for (stage, stamp) in [
            ("published", publish),
            ("client_render", visible),
            ("w5_frame_flush", w5),
            ("web_frame_flush", web),
        ] {
            let status = if !qualified || ambiguous || !next_known {
                "unknown"
            } else if let Some(t) = stamp {
                if Some(t) < next { "met" } else { "missed" }
            } else if stage == "published" && !gap_result {
                "missed"
            } else {
                "unknown"
            };
            deadlines.insert(stage, status);
            *verdicts
                .entry(format!("{stage}_before_next_{status}"))
                .or_default() += 1;
        }
        for (plane, pub_stage, render_stage) in [
            ("H", "H_usable_published", "H_usable_rendered"),
            ("V", "V_usable_published", "V_usable_rendered"),
        ] {
            let published = best.get(plane).and_then(|p| {
                p["publication_identity"][3]
                    .as_str()?
                    .split_once('-')?
                    .0
                    .parse::<i64>()
                    .ok()
            });
            let rendered = plane_render.get(plane).copied();
            for (stage, stamp) in [(pub_stage, published), (render_stage, rendered)] {
                if qualified && !ambiguous {
                    if let Some(delay) = qualified_latency(event, stamp) {
                        latencies.entry(stage).or_default().push(delay);
                    }
                }
                let verdict = if !qualified || !next_known || ambiguous {
                    "unknown"
                } else if let Some(ms) = stamp {
                    if Some(ms) < next { "met" } else { "missed" }
                } else if !gap_result && !gap_catalog && (stage == pub_stage || published.is_none())
                {
                    if unverifiable.contains(plane) || (archive && !pubs.is_empty() && !pair_seen) {
                        "unknown"
                    } else {
                        "missed"
                    }
                } else {
                    "unknown"
                };
                deadlines.insert(stage, verdict);
                *verdicts
                    .entry(format!("{stage}_before_next_{verdict}"))
                    .or_default() += 1;
            }
            plane_metrics.insert(
                plane,
                json!({
                    "first_usable_publication_ms":published, "first_usable_frame_flush_ms":rendered,
                    "algorithm":best.get(plane).map(|p| &p["algorithm"])
                }),
            );
        }
        for (key, yes) in [
            ("observed", true),
            ("qualified", qualified),
            ("unknown_mode", mode.is_none()),
            ("captured_archive", archive && !ambiguous),
            ("published", publish.is_some() && !ambiguous),
            ("ambiguous", ambiguous),
            ("repeated_clock_identity", repeated_clock),
            ("H_usable", !ambiguous && best.contains_key("H")),
            ("V_usable", !ambiguous && best.contains_key("V")),
            (
                "missing_capture_evidence",
                state == "missing_capture_evidence",
            ),
            ("capture_candidate", caps.len() == 1 && !ambiguous),
            ("paired_exact_sources", pair_seen && !ambiguous),
            (
                "late_publication_15s",
                publish.is_some_and(|t| t >= event + DEADLINE) && !ambiguous,
            ),
            (
                "has_superseded_revision",
                pubs.iter().any(|p| p["result_kind"] == "superseded"),
            ),
            (
                "has_skipped_revision",
                pubs.iter().any(|p| p["result_kind"] == "skipped"),
            ),
            ("pending", state == "pending"),
            ("missing_result", state == "missing_result"),
            ("no_beam_gate", state == "no_beam_gate"),
            ("coverage_unknown", state == "coverage_unknown"),
        ] {
            if yes {
                *totals.entry(key).or_default() += 1;
            }
        }
        let capture_refs: Vec<_> = caps
            .iter()
            .map(|d| {
                json!({
                    "catalog":d["db"], "epoch":d["epoch"], "seq":d["seq"],
                    "target_ms":d["target_ms"], "kind":d["kind"],
                    "archive":d["details"]["archive"], "catalog_created_ms":d["created_ms"]
                })
            })
            .collect();
        let attestation = mode.as_ref().map(|m| {
            json!({
                "mode":m.0, "evidence":m.1, "offset_ms":m.2, "tolerance_ms":m.3
            })
        });
        rows.push(json!({
            "clock":pulse, "machine_mode":attestation, "plane_delivery":plane_metrics,"orphan_nearby_targets":outside,
            "state":state, "repeated_clock_identity":repeated_clock,"matched_archive":archive&&!ambiguous,
            "next_observed_clock_ms":next, "before_next_observed_pulse":deadlines,
            "capture_candidates":capture_refs, "result_candidates":candidates,
            "usable":{"H":!ambiguous&&best.contains_key("H"),"V":!ambiguous&&best.contains_key("V")},
            "late_publication_15s":publish.map(|t|t>=event+DEADLINE),
            "first_render_ms":visible,"catalog_coverage_gap":gap_catalog,"result_coverage_gap":gap_result
        }));
    }
    for key in [
        "observed",
        "qualified",
        "unknown_mode",
        "captured_archive",
        "paired_exact_sources",
        "has_superseded_revision",
        "has_skipped_revision",
        "late_publication_15s",
        "pending",
        "missing_result",
        "no_beam_gate",
        "coverage_unknown",
        "capture_candidate",
        "published",
        "ambiguous",
        "repeated_clock_identity",
        "missing_capture_evidence",
        "H_usable",
        "V_usable",
    ] {
        totals.entry(key).or_default();
    }
    let end = pulses
        .get(count)
        .or_else(|| pulses.last())
        .and_then(|v| v["event_ms"].as_i64())
        .map_or(as_of, |ms| if rows.len() < count { as_of } else { ms });
    let mut g=c.prepare("SELECT source,start_ms,end_ms,reason FROM gaps WHERE start_ms<=? AND COALESCE(end_ms,9223372036854775807)>=? ORDER BY start_ms")?;
    let gaps=g.query_map(params![end,start],|r|Ok(json!({"source":r.get::<_,String>(0)?,"start_ms":r.get::<_,i64>(1)?,"end_ms":r.get::<_,Option<i64>>(2)?,"reason":r.get::<_,String>(3)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let covered: i64 = c.query_row(
        "SELECT COALESCE((SELECT value FROM metadata WHERE name='start_ms'),?)",
        [i64::MAX],
        |r| r.get(0),
    )?;
    let clock_unknown = totals["repeated_clock_identity"] > 0
        || start < covered
        || overlaps(c, "clock", start, end)?;
    let expected = (!clock_unknown && totals["unknown_mode"] == 0 && !rows.is_empty())
        .then_some(totals["qualified"]);
    let mut metrics = BTreeMap::new();
    for key in [
        "clock_to_capture",
        "clock_to_archive_commit",
        "capture_to_processed",
        "processed_to_redis_publish",
        "redis_publish_to_frame",
        "clock_to_processed",
        "clock_to_redis_publish",
        "clock_to_pva_received",
        "clock_to_client_render",
        "clock_to_w5_frame_flush",
        "clock_to_web_frame_flush",
        "H_usable_published",
        "H_usable_rendered",
        "V_usable_published",
        "V_usable_rendered",
    ] {
        let values = latencies.entry(key).or_default();
        let mut stats = quantiles(values);
        stats["unknown"] = json!(totals["qualified"] - values.len());
        metrics.insert(key, stats);
    }
    let mut fractions = BTreeMap::new();
    for stage in [
        "published",
        "client_render",
        "H_usable_published",
        "H_usable_rendered",
        "V_usable_published",
        "V_usable_rendered",
        "w5_frame_flush",
        "web_frame_flush",
    ] {
        let get = |status: &str| {
            *verdicts
                .get(&format!("{stage}_before_next_{status}"))
                .unwrap_or(&0)
        };
        let (met, missed, unknown) = (get("met"), get("missed"), get("unknown"));
        fractions.insert(stage,json!({"met":met,"missed":missed,"unknown":unknown,
            "fraction_observed":(met+missed>0).then(||met as f64/(met+missed) as f64),
            "fraction_all_expected":(expected==Some(met+missed) && unknown==0 && met+missed>0 && rows.len()==count).then(||met as f64/(met+missed) as f64)}));
    }
    Ok(
        json!({"before_next":fractions,"requested_observed_pulses":count,"start_ms":start,"as_of_ms":as_of,"cohort_complete":rows.len()==count,"clock_coverage_unknown":clock_unknown,"qualified_expected_count":expected,"counts":totals,"latency_qualified_pulses":metrics,"deadlines":verdicts,"gaps":gaps,"pulses":rows}),
    )
}

pub fn replay(logger: &Path, inventory: &Path) -> Result<Value> {
    let inv: Vec<Value> = serde_json::from_reader(fs::File::open(inventory)?)?;
    let raw = fs::read_to_string(logger)?;
    ensure!(
        raw.lines()
            .next()
            .is_some_and(|h| h.starts_with("panel,logger_node,logger_list,data_event,epoch_ms,")),
        "unexpected historical CSV header"
    );
    // Match the literal quoted data-event field, which contains three commas.
    let mut clocks = BTreeSet::new();
    for line in raw.lines().skip(1) {
        if let Some((plane, tail)) = line.split_once(",Muon6,11,") {
            let ms = tail
                .strip_prefix("\"e,90,e,0\",")
                .context("unexpected logger list 11 data event")?
                .split(',')
                .next()
                .context("missing logger time")?
                .parse::<i64>()?;
            ensure!(
                matches!(plane, "H" | "V") && clocks.insert((plane, ms)),
                "duplicate or invalid logger row"
            );
        }
    }
    let mut missing = vec![];
    let mut ambiguous = vec![];
    let mut matched = 0;
    for &(plane, ms) in &clocks {
        let (lo, hi) = limits(ms);
        let targets: Vec<_> = inv
            .iter()
            .filter(|r| r["plane"] == plane)
            .filter_map(|r| r["target_ms"].as_i64())
            .filter(|t| (lo..=hi).contains(t))
            .collect();
        match targets.as_slice() {
            [] => missing.push(json!({"plane":plane,"event_ms":ms})),
            [t] if clocks
                .iter()
                .filter(|(p, m)| {
                    *p == plane && {
                        let (a, b) = limits(*m);
                        (a..=b).contains(t)
                    }
                })
                .count()
                == 1 =>
            {
                matched += 1
            }
            _ => ambiguous.push(json!({"plane":plane,"event_ms":ms,"targets":targets})),
        }
    }
    let mut times: Vec<_> = clocks.iter().map(|(_, ms)| *ms).collect();
    times.sort();
    let cohort: BTreeSet<_> = times.into_iter().take(100).collect();
    let missing_in = missing
        .iter()
        .filter(|p| p["event_ms"].as_i64().is_some_and(|v| cohort.contains(&v)))
        .count();
    let ambiguous_in = ambiguous
        .iter()
        .filter(|p| p["event_ms"].as_i64().is_some_and(|v| cohort.contains(&v)))
        .count();
    Ok(json!({
        "clock_source":"Muon6 logger list 11 e,90,e,0","observed":clocks.len(),
        "archive_timing_candidates":matched,"missing":missing,"ambiguous":ambiguous,
        "offset_ms":OFFSET,"tolerance_ms":TOLERANCE,"qualified_expected_count":Value::Null,
        "first_visible_latency_ms":Value::Null,
        "first_100_historical_observations":{
            "observed":cohort.len(),"missing_capture_candidates":missing_in,
            "unique_archive_candidates":cohort.len()-missing_in-ambiguous_in,"ambiguous":ambiguous_in,
            "first_usable_render_p50_ms":Value::Null,"first_usable_render_p95_ms":Value::Null,
            "before_next_unknown":cohort.len()
        }
    }))
}
