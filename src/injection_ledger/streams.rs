use super::db;
use anyhow::{Context, Result, anyhow, bail, ensure};
use redis::Connection;
use rusqlite::{Connection as Db, params};
use serde_json::Value;
use std::time::Duration;

pub const CLOCK: &str = "{TCLK-MULTICAST}:90";
pub const COUNTER: &str = "{TCLK-MULTICAST}:90_C";
pub const SKIPPED: &str = "{DR:TUNE}:INJ:SKIPPED_R";
pub const RESULT: &str = "{DR:TUNE}:INJ:RESULT_R";
type Entries = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;

fn stream_id(id: &str) -> Result<(i64, u64)> {
    let (ms, seq) = id.split_once('-').context("invalid stream ID")?;
    let ms = ms.parse()?;
    ensure!(ms >= 0, "negative stream time");
    Ok((ms, seq.parse()?))
}

fn payload(fields: &[(Vec<u8>, Vec<u8>)]) -> Result<&[u8]> {
    match fields {
        [(field, value)] if field == b"_" => Ok(value),
        _ => bail!("expected exactly one '_' field"),
    }
}

fn integer(bytes: &[u8]) -> Result<i64> {
    Ok(i64::from_le_bytes(
        bytes.try_into().context("invalid int64 payload width")?,
    ))
}

// The deployed clock exposes two native little-endian uint32s (seconds,
// nanoseconds). Older adapters document an int64 epoch-nanosecond value.
// The complete Redis ID independently confirms the decoded representation.
pub(super) fn clock_time(id: &str, bytes: &[u8]) -> Result<(i64, &'static str)> {
    let (ms, sub) = stream_id(id)?;
    ensure!(
        sub < 1_000_000 && bytes.len() == 8,
        "invalid clock ID remainder or payload width"
    );
    let expected = ms
        .checked_mul(1_000_000)
        .and_then(|ns| ns.checked_add(sub as i64))
        .context("clock time out of range")?;
    ensure!(expected > 0, "invalid clock timestamp");
    let sec = u32::from_le_bytes(bytes[..4].try_into()?) as i64;
    let subsec = u32::from_le_bytes(bytes[4..].try_into()?) as i64;
    if subsec < 1_000_000_000 && sec * 1_000_000_000 + subsec == expected {
        return Ok((expected, "le_u32_sec_nsec"));
    }
    ensure!(
        integer(bytes)? == expected,
        "clock payload and stream ID disagree"
    );
    Ok((expected, "le_i64_epoch_ns"))
}

pub struct Reader {
    pub endpoint: String,
    pub key: &'static str,
    client: redis::Client,
    connection: Option<(Connection, String)>,
}
impl Reader {
    pub fn new(url: &str, key: &'static str) -> Result<Self> {
        let client = redis::Client::open(url)?;
        let info = client.get_connection_info();
        let endpoint = format!("redis://{}/{}", info.addr, info.redis.db);
        Ok(Self {
            endpoint,
            key,
            client,
            connection: None,
        })
    }

    pub fn poll(&mut self, c: &mut Db, start: i64, now: i64) -> Result<()> {
        let new = self.connection.is_none();
        if new {
            let timeout = Duration::from_millis(900);
            let mut conn = self.client.get_connection_with_timeout(timeout)?;
            conn.set_read_timeout(Some(timeout))?;
            conn.set_write_timeout(Some(timeout))?;
            let info: String = redis::cmd("INFO").arg("server").query(&mut conn)?;
            let run = info
                .lines()
                .find_map(|l| l.strip_prefix("run_id:"))
                .context("missing Redis run ID")?;
            self.connection = Some((conn, run.to_owned()));
        }
        let (conn, run) = self.connection.as_mut().unwrap();
        let res = poll_entries(conn, c, &self.endpoint, self.key, run, start, now);
        if res.is_err() {
            self.connection = None;
        }
        res
    }
}

fn poll_entries(
    conn: &mut Connection,
    c: &mut Db,
    endpoint: &str,
    key: &str,
    run: &str,
    start: i64,
    now: i64,
) -> Result<()> {
    let name = format!("{endpoint}|{key}");
    let kind = match key {
        CLOCK => "clock",
        SKIPPED => "skips",
        _ => "result",
    };
    let initial = format!("{}-0", start.saturating_sub(1));
    let checkpoint = db::cursor(c, &name)?;
    let (last_run, mut after, mut epoch, mut prev) = checkpoint
        .clone()
        .unwrap_or_else(|| (run.to_string(), initial.clone(), 0, None));
    // Inspect IDs only at the bounds. These two streams contain compact metadata, never raw waveforms.
    let (first, last): (Entries, Entries) = redis::pipe()
        .cmd("XRANGE")
        .arg(key)
        .arg("-")
        .arg("+")
        .arg("COUNT")
        .arg(1)
        .cmd("XREVRANGE")
        .arg(key)
        .arg("+")
        .arg("-")
        .arg("COUNT")
        .arg(1)
        .query(conn)?;
    let tx = c.transaction()?;
    if after == initial {
        if let Some((id, _)) = first.first() {
            let oldest = stream_id(id)?.0;
            if oldest > start {
                db::gap(
                    &tx,
                    kind,
                    start,
                    Some(oldest - 1),
                    "history_before_first_retained_entry_unknown",
                )?;
            }
        }
    }
    if checkpoint.is_some() {
        let saved = stream_id(&after)?;
        let last_id = last.first().map(|r| stream_id(&r.0)).transpose()?;
        let rewound = last_id.is_some_and(|v| v < saved);
        // Redis restart with persistence can retain the cursor. A continuity break
        // starts a new generation. The multicast producer itself never persists.
        let reconnected = run != last_run;
        if (reconnected || rewound) && after != initial {
            let anchor: Entries = redis::cmd("XRANGE")
                .arg(key)
                .arg(&after)
                .arg(&after)
                .query(conn)?;
            if anchor.is_empty() || key == CLOCK {
                db::gap(&tx, kind, saved.0, Some(now), "redis_epoch_or_stream_reset")?;
                epoch += 1;
                prev = None;
                after = initial.clone();
            }
        }
        if let Some((id, _)) = first.first() {
            let oldest = stream_id(id)?;
            if after != initial && oldest > stream_id(&after)? {
                db::gap(
                    &tx,
                    kind,
                    stream_id(&after)?.0,
                    Some(oldest.0),
                    "retained_cursor_trimmed",
                )?;
            }
        } else if after != initial {
            db::gap(&tx, kind, saved.0, Some(now), "stream_disappeared")?;
            after = initial.clone();
            prev = None;
            epoch += 1;
        }
    }
    let rows: Entries = redis::cmd("XRANGE")
        .arg(key)
        .arg(format!("({after}"))
        .arg("+")
        .arg("COUNT")
        .arg(if key == CLOCK { 128 } else { 8 })
        .query(conn)?;
    let counters: Vec<Entries> = if key == CLOCK && !rows.is_empty() {
        let mut pipe = redis::pipe();
        for (id, _) in &rows {
            pipe.cmd("XRANGE").arg(COUNTER).arg(id).arg(id);
        }
        pipe.query(conn)?
    } else {
        vec![]
    };
    for (i, (id, fields)) in rows.iter().enumerate() {
        let ms = stream_id(id)?.0;
        let count = counters
            .get(i)
            .and_then(|r| r.first())
            .and_then(|(_, f)| integer(payload(f).ok()?).ok())
            .filter(|v| *v > 0);
        // The publisher appends the clock before its counter; leave a short
        // retry window, then record exactly which companion was unavailable.
        if key == CLOCK && count.is_none() && ms >= now - 1000 && ms <= now + 1000 {
            break;
        }
        if key == CLOCK {
            if let (Some(old), Some(next)) = (prev, count) {
                if next <= old {
                    epoch += 1;
                    db::gap(
                        &tx,
                        kind,
                        stream_id(&after)?.0,
                        Some(ms),
                        "producer_counter_reset",
                    )?;
                } else if next - old > 1 {
                    db::gap(&tx, kind, stream_id(&after)?.0, Some(ms), "counter_jump")?;
                }
            }
            if count.is_none() || (prev.is_none() && after != initial) {
                db::gap(
                    &tx,
                    kind,
                    stream_id(&after)?.0,
                    Some(ms),
                    "missing_exact_counter",
                )?;
            }
        }
        let decoded = if key == CLOCK {
            (|| -> Result<()> {
                let bytes = payload(fields)?;
                let (ns, wire_format) = clock_time(id, bytes)?;
                let reused:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM pulses WHERE event_ms=? AND event_ns=? AND (endpoint!=? OR stream_key!=? OR epoch!=?))",
                    params![ms,ns,endpoint,key,epoch],|r|r.get(0))?;
                if reused {
                    db::gap(
                        &tx,
                        kind,
                        ms,
                        Some(ms),
                        "repeated_clock_timestamp_across_epochs",
                    )?;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO pulses VALUES (?,?,?,?,?,?,?,?,?,?,?,?)",
                    params![
                        endpoint,
                        key,
                        epoch,
                        id,
                        ns,
                        ms,
                        count,
                        count.map(|_| id),
                        now,
                        run,
                        wire_format,
                        bytes
                    ],
                )?;
                Ok(())
            })()
        } else {
            record_publication(&tx, endpoint, key, epoch, id, now, payload(fields))
        };
        if let Err(error) = decoded {
            // Database failures abort both writes and cursor. Only malformed wire
            // records are quarantined, allowing later records to progress.
            if error.downcast_ref::<rusqlite::Error>().is_some() {
                return Err(error);
            }
            tx.execute(
                "INSERT OR IGNORE INTO rejected_inputs VALUES (?,?,?,?,?)",
                params![name, epoch, id, error.to_string(), now],
            )?;
            db::gap(&tx, kind, ms, Some(ms), "malformed_input")?;
        }
        prev = count;
        after = id.clone();
    }
    if checkpoint
        .as_ref()
        .is_none_or(|v| v.0 != run || v.1 != after || v.2 != epoch || v.3 != prev)
    {
        db::advance(&tx, &name, run, &after, epoch, prev)?;
    }
    tx.commit()?;
    ensure!(
        !first.is_empty() || key == SKIPPED,
        "stream has no retained entries"
    );
    if key == CLOCK {
        let watchdog: i64 = redis::cmd("HLEN")
            .arg("{TCLK-MULTICAST}:watchdog")
            .query(conn)?;
        ensure!(watchdog > 0, "multicast producer watchdog absent");
    }
    Ok(())
}

pub fn record_publication(
    c: &Db,
    endpoint: &str,
    key: &str,
    epoch: i64,
    id: &str,
    now: i64,
    data: Result<&[u8]>,
) -> Result<()> {
    let bytes = data?;
    ensure!(bytes.len() <= 4 * 1024 * 1024, "oversized publication");
    let v: Value = serde_json::from_slice(bytes)?;
    ensure!(v["schema_version"] == 1, "unsupported publication schema");
    if v["result_kind"] == "unavailable" && v["acquisition_id"] == "" {
        return Ok(());
    }
    let acq = v["acquisition_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing acquisition")?;
    let source = v["source_time_ms"]
        .as_i64()
        .filter(|s| *s > 0)
        .context("missing source time")?;
    ensure!(
        matches!(
            v["result_kind"].as_str(),
            Some("live" | "source_refresh" | "superseded" | "skipped")
        ),
        "unsupported acquisition result"
    );
    ensure!(v["synthetic"].is_boolean(), "unknown synthetic status");
    let json = std::str::from_utf8(bytes).map_err(|e| anyhow!(e))?;
    c.execute(
        "INSERT OR IGNORE INTO publications VALUES (?,?,?,?,?,?,?,?)",
        params![endpoint, key, epoch, id, acq, source, now, json],
    )?;
    Ok(())
}
