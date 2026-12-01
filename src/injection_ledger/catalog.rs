use super::db;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Read,
    path::{Component, Path},
};

fn read_manifest(spool: &Path, relative: &str, target: i64) -> Result<Value> {
    let path = Path::new(relative);
    ensure!(
        path.components().all(|p| matches!(p, Component::Normal(_))),
        "invalid spool path"
    );
    let spool = spool.canonicalize()?;
    let path = spool.join(path).canonicalize()?;
    ensure!(path.starts_with(&spool), "archive outside spool");
    let decoder = zstd::stream::read::Decoder::new(File::open(path)?)?;
    // The collector always writes manifest.json first. No position arrays are
    // decompressed or transferred to the ledger.
    let mut tar = tar::Archive::new(decoder.take(2 * 1024 * 1024 + 8192));
    let mut entries = tar.entries()?;
    let mut first = entries.next().context("empty archive")??;
    ensure!(
        first.path()?.as_ref() == Path::new("manifest.json") && first.size() <= 2 * 1024 * 1024,
        "invalid leading manifest"
    );
    let mut buf = Vec::new();
    first.read_to_end(&mut buf)?;
    let manifest: Value = serde_json::from_slice(&buf)?;
    ensure!(
        manifest["target_ms"] == target && manifest["synthetic"] == false,
        "archive identity mismatch"
    );
    Ok(manifest)
}

pub fn poll(
    c: &mut Connection,
    path: &Path,
    spool: Option<&Path>,
    start: i64,
    now: i64,
) -> Result<()> {
    let source = path.to_string_lossy();
    let catalog = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    catalog.busy_timeout(std::time::Duration::from_millis(500))?;
    let checkpoint = db::cursor(c, &source)?;
    let mut after: i64 = checkpoint
        .as_ref()
        .map(|v| v.1.parse())
        .transpose()?
        .unwrap_or(0);
    let mut epoch = checkpoint.as_ref().map_or(0, |v| v.2);
    let bounds: (Option<i64>, Option<i64>) = catalog.query_row(
        "SELECT MIN(decision_seq),MAX(decision_seq) FROM decisions",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let tx = c.transaction()?;
    let ended = checkpoint.as_ref().and_then(|v| v.3).unwrap_or(start);
    if after > 0 && bounds.1.unwrap_or(0) < after {
        db::gap(&tx, "catalog", ended, Some(now), "catalog_reset")?;
        after = 0;
        epoch += 1;
    }
    if after > 0 && bounds.0.is_some_and(|n| n > after + 1) {
        db::gap(&tx, "catalog", ended, Some(now), "decision_retention_gap")?;
    }
    let mut query=catalog.prepare("SELECT d.decision_seq,d.target_ms,d.kind,d.created_at_ms,d.details_json,a.event_id,a.sha256,a.relative_path FROM decisions d LEFT JOIN archives a ON a.target_ms=d.target_ms WHERE d.decision_seq>? AND d.created_at_ms>=? ORDER BY d.decision_seq LIMIT 32")?;
    let mut rows = query.query(params![after, start])?;
    let mut last_ms = ended;
    while let Some(row) = rows.next()? {
        after = row.get(0)?;
        let target: i64 = row.get(1)?;
        let kind: String = row.get(2)?;
        let created: i64 = row.get(3)?;
        let mut details: Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
        let path: Option<String> = row.get(7)?;
        if let Some(rel) = path {
            details["archive"] = json!({"id":row.get::<_,String>(5)?,"sha256":row.get::<_,String>(6)?,"relative_path":rel});
            if let Some(spool) = spool {
                match read_manifest(spool, &rel, target) {
                    Ok(manifest) => {
                        details["streams"] = manifest["streams"].clone();
                        details["source_provenance"] = manifest["source_provenance"].clone();
                        details["beam_evidence"] = manifest["beam_evidence"].clone();
                        details["mode_evidence"] = manifest["mode_evidence"].clone();
                    }
                    Err(e) => details["manifest_unavailable"] = json!(e.to_string()),
                }
            }
        }
        tx.execute(
            "INSERT OR IGNORE INTO captures VALUES (?,?,?,?,?,?,?)",
            params![
                source,
                epoch,
                after,
                target,
                kind,
                created,
                details.to_string()
            ],
        )?;
        last_ms = created;
    }
    if checkpoint
        .as_ref()
        .is_none_or(|v| v.1 != after.to_string() || v.2 != epoch || v.3 != Some(last_ms))
    {
        db::advance(
            &tx,
            &source,
            "catalog",
            &after.to_string(),
            epoch,
            Some(last_ms),
        )?;
    }
    tx.commit()?;
    Ok(())
}
