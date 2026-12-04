//! Position-only trajectories indexed against an existing verified archive.
use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    EARLY_TUNE_FIRST_TURN, EARLY_TUNE_STEP_TURNS, EARLY_TUNE_WINDOW_TURNS, EarlyTunePoint, Entry,
    FIT_COUNT, MAX_RECORD_BYTES, Progress, digest, entry, is_digest, reader, valid_identity,
};

pub(crate) const EVIDENCE: &str = "position_only_exploratory";
pub(super) const TABLE: &str = "archived_position_fits";
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS position_progress (
 singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
 expected INTEGER
);
INSERT OR IGNORE INTO position_progress VALUES (1, NULL);
CREATE TABLE IF NOT EXISTS archived_position_fits (
 id TEXT PRIMARY KEY REFERENCES archived_fits(id),
 source_ms INTEGER NOT NULL,
 revision TEXT NOT NULL,
 archive_sha TEXT NOT NULL,
 manifest_sha TEXT NOT NULL,
 h_accepted INTEGER NOT NULL,
 v_accepted INTEGER NOT NULL,
 unavailable INTEGER NOT NULL CHECK(unavailable IN (0, 1)),
 result TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS position_history_time ON archived_position_fits(source_ms DESC, id DESC);
CREATE INDEX IF NOT EXISTS position_history_counts ON archived_position_fits(v_accepted, h_accepted);
";
const MAX_GATE_LAST_TURN: usize = 50_000;
const GATE_TURNS: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionRecord {
    pub kind: String,
    pub id: String,
    pub source_time_ms: u64,
    pub archive_sha256: String,
    pub manifest_sha256: String,
    pub archive_schema: u64,
    pub algorithm: String,
    pub optics_sha256: String,
    pub gate_first_turn: Option<usize>,
    pub gate_last_turn: Option<usize>,
    #[serde(rename = "H")]
    pub h: Option<PositionPlane>,
    #[serde(rename = "V")]
    pub v: Option<PositionPlane>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionPlane {
    pub accepted: usize,
    pub scheduled: usize,
    pub accepted_inside_gate: usize,
    pub q: Vec<Option<f64>>,
    pub quality_reasons: BTreeMap<String, usize>,
}

pub(crate) struct StoredPosition {
    pub entry: Entry,
    pub record: PositionRecord,
}

fn window(index: usize) -> (usize, usize) {
    let start = EARLY_TUNE_FIRST_TURN + index * EARLY_TUNE_STEP_TURNS;
    (start, start + EARLY_TUNE_WINDOW_TURNS - 1)
}

impl PositionPlane {
    fn validate(&self, gate: (usize, usize)) -> Result<usize> {
        ensure!(
            self.scheduled == FIT_COUNT && self.q.len() == FIT_COUNT,
            "position-only fit requires the full scheduled grid"
        );
        let mut accepted = 0;
        let mut accepted_inside_gate = 0;
        for (index, q) in self.q.iter().enumerate() {
            if let Some(q) = q {
                ensure!(
                    (0.0..=1.0).contains(q),
                    "invalid position-only fractional tune"
                );
                accepted += 1;
                let (start, stop) = window(index);
                accepted_inside_gate += usize::from(start >= gate.0 && stop <= gate.1);
            }
        }
        ensure!(
            self.accepted == accepted && self.accepted_inside_gate == accepted_inside_gate,
            "position-only fit counts disagree with the scheduled grid"
        );
        let rejected = FIT_COUNT - accepted;
        ensure!(
            self.quality_reasons.len() <= 32
                && self
                    .quality_reasons
                    .iter()
                    .all(|(reason, count)| valid_reason(reason) && (1..=rejected).contains(count))
                && self.quality_reasons.values().sum::<usize>() >= rejected,
            "position-only quality counts disagree with rejected windows"
        );
        Ok(accepted)
    }

    fn plot(&self) -> Value {
        let points = self
            .q
            .iter()
            .enumerate()
            .map(|(index, &q)| {
                let (turn_start_1, turn_stop_1) = window(index);
                EarlyTunePoint {
                    turn_start_1,
                    turn_stop_1,
                    q,
                    beam_evidence: None,
                    n_channels: None,
                    reasons: if q.is_none() {
                        vec!["position_fit_rejected".into()]
                    } else {
                        vec![]
                    },
                }
            })
            .collect::<Vec<_>>();
        json!({
            "early_trajectory": points,
            "orbit": [],
            "trajectory": [],
            "position_quality_reasons": self.quality_reasons,
        })
    }
}

fn valid_reason(reason: &str) -> bool {
    !reason.is_empty()
        && reason.len() <= 128
        && reason
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

impl PositionRecord {
    fn validated(&self) -> Result<(usize, usize, bool)> {
        ensure!(
            self.kind == EVIDENCE
                && valid_identity(&self.id, self.source_time_ms)
                && is_digest(&self.archive_sha256)
                && is_digest(&self.manifest_sha256)
                && matches!(self.archive_schema, 1 | 2)
                && !self.algorithm.is_empty()
                && self.algorithm.len() <= 128
                && is_digest(&self.optics_sha256),
            "invalid position-only archive identity or analysis provenance"
        );
        let gate = match (self.gate_first_turn, self.gate_last_turn) {
            (None, None) => None,
            (Some(first), Some(last))
                if first > 0
                    && last <= MAX_GATE_LAST_TURN
                    && first.checked_add(GATE_TURNS - 1) == Some(last) =>
            {
                Some((first, last))
            }
            _ => bail!("invalid position-only capture gate bounds"),
        };
        match (&self.h, &self.v, &self.unavailable_reason) {
            (Some(h), Some(v), None) => {
                let gate = gate.context("position-only fits require a recorded capture gate")?;
                Ok((h.validate(gate)?, v.validate(gate)?, false))
            }
            (None, None, Some(reason)) if valid_reason(reason) => Ok((0, 0, true)),
            _ => bail!("position-only result requires both planes or a terminal reason"),
        }
    }

    pub(crate) fn plot(&self) -> Result<Value> {
        let h = self
            .h
            .as_ref()
            .context("missing horizontal position fits")?;
        let v = self.v.as_ref().context("missing vertical position fits")?;
        Ok(json!({
            "id": self.id,
            "source_time_ms": self.source_time_ms,
            "early_tune_algorithm": self.algorithm,
            "early_tune_evidence": EVIDENCE,
            "orbit_evidence": "unavailable",
            "H": h.plot(),
            "V": v.plot(),
            "profile": {
                "kind": EVIDENCE,
                "archive_schema": self.archive_schema,
                "optics_sha256": self.optics_sha256,
                "gate_first_turn": self.gate_first_turn,
                "gate_last_turn": self.gate_last_turn,
            },
            "archive_sha256": self.archive_sha256,
            "manifest_sha256": self.manifest_sha256,
        }))
    }
}

pub(super) fn has_table(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [TABLE],
        |row| row.get(0),
    )?)
}

pub(super) fn progress(db: &Connection) -> Result<Progress> {
    Ok(db.query_row(
        "SELECT count(*), coalesce(sum(unavailable), 0),
                (SELECT expected FROM position_progress WHERE singleton=1) FROM archived_position_fits",
        [],
        |row| {
            Ok(Progress {
                indexed: row.get(0)?,
                unavailable: row.get(1)?,
                expected: row.get(2)?,
            })
        },
    )?)
}

type Identity = (u64, String, String);

fn read_identity(db: &Connection, table: &str, id: &str) -> Result<Option<Identity>> {
    Ok(db
        .query_row(
            &format!("SELECT source_ms, archive_sha, manifest_sha FROM {table} WHERE id=?1"),
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?)
}

fn check_identity(
    identity: &Identity,
    id: &str,
    source_ms: u64,
    archive_sha: &str,
    manifest_sha: &str,
) -> Result<()> {
    ensure!(
        identity.0 == source_ms && identity.1 == archive_sha && identity.2 == manifest_sha,
        "conflicting archive identity or hashes for {id}"
    );
    Ok(())
}

pub(super) fn insert(tx: &Transaction<'_>, record: PositionRecord) -> Result<()> {
    let (h, v, unavailable) = record.validated()?;
    let encoded = serde_json::to_string(&record)?;
    ensure!(
        encoded.len() <= MAX_RECORD_BYTES,
        "position-only result exceeds size limit"
    );
    let canonical = read_identity(tx, "archived_fits", &record.id)?
        .with_context(|| format!("position-only result has no indexed archive {}", record.id))?;
    check_identity(
        &canonical,
        &record.id,
        record.source_time_ms,
        &record.archive_sha256,
        &record.manifest_sha256,
    )?;
    tx.execute(
        "INSERT INTO archived_position_fits
         (id,source_ms,revision,archive_sha,manifest_sha,h_accepted,v_accepted,unavailable,result)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,
             h_accepted=excluded.h_accepted, v_accepted=excluded.v_accepted,
             unavailable=excluded.unavailable, result=excluded.result
         WHERE excluded.unavailable < archived_position_fits.unavailable",
        params![
            record.id,
            record.source_time_ms,
            digest(encoded.as_bytes()),
            record.archive_sha256,
            record.manifest_sha256,
            h,
            v,
            unavailable,
            encoded,
        ],
    )?;
    Ok(())
}

pub fn position_indexed(
    path: &Path,
    id: &str,
    archive_sha: &str,
    manifest_sha: &str,
) -> Result<bool> {
    let source_ms = id
        .strip_prefix("spill_")
        .and_then(|ms| ms.parse().ok())
        .filter(|&ms| valid_identity(id, ms))
        .context("invalid position-only archive ID")?;
    ensure!(
        is_digest(archive_sha) && is_digest(manifest_sha),
        "invalid position-only archive hashes"
    );
    if !path.try_exists()? {
        return Ok(false);
    }
    let mut db = reader(path)?;
    let tx = db.transaction()?;
    if let Some(canonical) = read_identity(&tx, "archived_fits", id)? {
        check_identity(&canonical, id, source_ms, archive_sha, manifest_sha)?;
    } else {
        return Ok(false);
    }
    if !has_table(&tx)? {
        return Ok(false);
    }
    let Some(identity) = read_identity(&tx, TABLE, id)? else {
        return Ok(false);
    };
    check_identity(&identity, id, source_ms, archive_sha, manifest_sha)?;
    Ok(true)
}

pub(crate) fn get(path: &Path, id: &str, revision: Option<&str>) -> Result<Option<StoredPosition>> {
    if let Some(revision) = revision {
        ensure!(is_digest(revision), "invalid historical result revision");
    }
    let mut db = reader(path)?;
    let tx = db.transaction()?;
    if !has_table(&tx)? {
        return Ok(None);
    }
    let row = tx
        .query_row(
            "SELECT p.id,p.source_ms,p.revision,p.h_accepted,p.v_accepted,
                    'position_only_exploratory',0,p.result,
                    a.source_ms,a.archive_sha,a.manifest_sha
             FROM archived_position_fits p JOIN archived_fits a ON a.id=p.id
             WHERE p.id=?1 AND (?2 IS NULL OR p.revision=?2)",
            params![id, revision],
            |row| {
                Ok((
                    entry(row)?,
                    row.get::<_, String>(7)?,
                    (row.get(8)?, row.get(9)?, row.get(10)?),
                ))
            },
        )
        .optional()?;
    row.map(|(entry, encoded, canonical)| {
        ensure!(
            encoded.len() <= MAX_RECORD_BYTES && digest(encoded.as_bytes()) == entry.revision,
            "position-only result checksum mismatch"
        );
        let record: PositionRecord = serde_json::from_str(&encoded)?;
        let (h, v, _) = record.validated()?;
        check_identity(
            &canonical,
            &entry.id,
            record.source_time_ms,
            &record.archive_sha256,
            &record.manifest_sha256,
        )?;
        ensure!(
            record.id == entry.id
                && record.source_time_ms == entry.source_time_ms
                && h == entry.h_accepted
                && v == entry.v_accepted,
            "position-only result identity or fit counts disagree with the index"
        );
        Ok(StoredPosition { entry, record })
    })
    .transpose()
}
