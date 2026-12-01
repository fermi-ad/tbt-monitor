use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn open(path: &Path, write: bool) -> Result<Connection> {
    let c = if write {
        Connection::open(path)?
    } else {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?
    };
    c.busy_timeout(Duration::from_secs(3))?;
    if write {
        c.execute_batch(include_str!("schema.sql"))?;
    }
    Ok(c)
}

pub fn cursor(c: &Connection, name: &str) -> Result<Option<(String, String, i64, Option<i64>)>> {
    Ok(c.query_row(
        "SELECT run_id,entry_id,epoch,counter FROM cursors WHERE name=?",
        [name],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .optional()?)
}

pub fn advance(
    c: &Connection,
    name: &str,
    run: &str,
    id: &str,
    epoch: i64,
    count: Option<i64>,
) -> Result<()> {
    c.execute("INSERT INTO cursors VALUES (?,?,?,?,?) ON CONFLICT(name) DO UPDATE SET run_id=excluded.run_id,entry_id=excluded.entry_id,epoch=excluded.epoch,counter=excluded.counter",params![name,run,id,epoch,count])?;
    Ok(())
}

pub fn gap(c: &Connection, source: &str, start: i64, end: Option<i64>, reason: &str) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO gaps(source,start_ms,end_ms,reason) VALUES (?,?,?,?)",
        params![source, start, end, reason],
    )?;
    Ok(())
}

pub fn health(c: &Connection, source: &str, now: i64, error: Option<&str>) -> Result<()> {
    let previous: Option<(i64, Option<String>)> = c
        .query_row(
            "SELECT checked_ms,error FROM health WHERE source=?",
            [source],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if previous
        .as_ref()
        .is_some_and(|(ms, old)| now >= *ms && now - *ms < 2000 && old.as_deref() == error)
    {
        return Ok(());
    }
    let tx = c.unchecked_transaction()?;
    let previous_time = previous.as_ref().map_or(now, |p| p.0);
    if let Some(e) = error {
        if previous.as_ref().is_none_or(|p| p.1.is_none()) {
            gap(&tx, source, previous_time, None, e)?;
        }
    } else {
        tx.execute(
            "UPDATE gaps SET end_ms=? WHERE source=? AND end_ms IS NULL",
            params![now, source],
        )?;
    }
    tx.execute("INSERT INTO health VALUES (?,?,?) ON CONFLICT(source) DO UPDATE SET checked_ms=excluded.checked_ms,error=excluded.error",params![source,now,error])?;
    tx.commit()?;
    Ok(())
}

pub fn add_mode(
    c: &Connection,
    start: i64,
    end: i64,
    mode: &str,
    evidence: &str,
    offset: i64,
    tolerance: i64,
) -> Result<()> {
    ensure!(
        start > 0 && end > start && !evidence.trim().is_empty(),
        "a measured finite interval and its evidence are required"
    );
    ensure!(
        end <= now_ms(),
        "mode attestation may cover only elapsed observations"
    );
    ensure!(
        matches!(mode, "dr_injection" | "other"),
        "mode must be dr_injection or other"
    );
    ensure!(
        tolerance >= 0
            && start
                .checked_add(offset)
                .and_then(|t| t.checked_sub(tolerance))
                .is_some()
            && end
                .checked_add(offset)
                .and_then(|t| t.checked_add(tolerance))
                .is_some(),
        "invalid calibrated timing window"
    );
    let tx = c.unchecked_transaction()?;
    let overlaps: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM modes WHERE start_ms<? AND end_ms>?)",
        params![end, start],
        |r| r.get(0),
    )?;
    ensure!(!overlaps, "overlapping mode evidence");
    tx.execute(
        "INSERT INTO modes VALUES (?,?,?,?,?,?)",
        params![start, end, mode, evidence, offset, tolerance],
    )?;
    tx.commit()?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Receipt {
    pub kind: String,
    pub client: String,
    pub acquisition_id: String,
    pub published_at_ms: i64,
    pub observed_at_ms: i64,
    #[serde(default)]
    pub visible_planes: Vec<String>,
}

pub fn add_receipt(c: &Connection, r: &Receipt) -> Result<()> {
    ensure!(
        matches!(r.kind.as_str(), "rendered" | "pva_received"),
        "unknown receipt stage"
    );
    ensure!(
        !r.client.trim().is_empty()
            && !r.acquisition_id.trim().is_empty()
            && r.published_at_ms > 0
            && r.observed_at_ms >= r.published_at_ms,
        "invalid receipt identity or timing"
    );
    ensure!(
        r.visible_planes
            .iter()
            .all(|p| matches!(p.as_str(), "H" | "V") && r.kind == "rendered"),
        "invalid rendered plane"
    );
    for plane in &r.visible_planes {
        c.execute("INSERT INTO rendered_planes VALUES (?,?,?,?,?) ON CONFLICT(client,acquisition_id,published_ms,plane) DO UPDATE SET observed_ms=min(observed_ms,excluded.observed_ms)",params![r.client,r.acquisition_id,r.published_at_ms,plane,r.observed_at_ms])?;
    }
    c.execute("INSERT INTO receipts VALUES (?,?,?,?,?) ON CONFLICT(kind,client,acquisition_id,published_ms) DO UPDATE SET observed_ms=min(observed_ms,excluded.observed_ms)",params![r.kind,r.client,r.acquisition_id,r.published_at_ms,r.observed_at_ms])?;
    Ok(())
}

pub fn status(c: &Connection) -> Result<serde_json::Value> {
    use serde_json::{Value, json};
    let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0));
    let mut h = c.prepare("SELECT source,checked_ms,error FROM health ORDER BY source")?;
    let health=h.query_map([],|r|{let checked:i64=r.get(1)?;Ok(json!({"source":r.get::<_,String>(0)?,"checked_ms":checked,"check_age_ms":now_ms()-checked,"error":r.get::<_,Option<String>>(2)?}))})?.collect::<rusqlite::Result<Vec<Value>>>()?;
    let mut q = c.prepare("SELECT name,epoch,entry_id,counter FROM cursors ORDER BY name")?;
    let cursors=q.query_map([],|r|Ok(json!({"source":r.get::<_,String>(0)?,"epoch":r.get::<_,i64>(1)?,"entry_id":r.get::<_,String>(2)?,"counter_or_catalog_time":r.get::<_,Option<i64>>(3)?})))?.collect::<rusqlite::Result<Vec<Value>>>()?;
    let mut q = c.prepare(
        "SELECT source,start_ms,end_ms,reason FROM gaps ORDER BY start_ms DESC LIMIT 16",
    )?;
    let gaps=q.query_map([],|r|Ok(json!({"source":r.get::<_,String>(0)?,"start_ms":r.get::<_,i64>(1)?,"end_ms":r.get::<_,Option<i64>>(2)?,"reason":r.get::<_,String>(3)?})))?.collect::<rusqlite::Result<Vec<Value>>>()?;
    Ok(
        json!({"pulses":count("SELECT count(*) FROM pulses")?,"captures_or_decisions":count("SELECT count(*) FROM captures")?,"publication_entries":count("SELECT count(*) FROM publications")?,"health":health,"cursors":cursors,"recent_gaps":gaps}),
    )
}
