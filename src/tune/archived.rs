//! Rebuildable index of reference trajectories associated with verified disk archives.
use std::{path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    history::Cursor,
    injection::{
        EARLY_TUNE_FIRST_TURN, EARLY_TUNE_MAX_TURN, EARLY_TUNE_STEP_TURNS, EARLY_TUNE_WINDOW_TURNS,
        EarlyTunePoint,
    },
};

mod position;
pub(crate) use position::EVIDENCE as POSITION_EVIDENCE;
pub(super) use position::get as get_position;
pub use position::{PositionPlane, PositionRecord, position_indexed};

pub const FIT_COUNT: usize = (EARLY_TUNE_MAX_TURN - EARLY_TUNE_FIRST_TURN + 1
    - EARLY_TUNE_WINDOW_TURNS)
    / EARLY_TUNE_STEP_TURNS
    + 1;
pub const MAX_RECORD_BYTES: usize = 128 * 1024;
pub const MAX_IMPORT_RECORDS: usize = 256;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS progress (
 singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
 expected INTEGER
);
INSERT OR IGNORE INTO progress VALUES (1, NULL);
CREATE TABLE IF NOT EXISTS archived_fits (
 id TEXT PRIMARY KEY,
 source_ms INTEGER NOT NULL,
 revision TEXT NOT NULL,
 archive_sha TEXT NOT NULL,
 manifest_sha TEXT NOT NULL,
 h_accepted INTEGER NOT NULL,
 v_accepted INTEGER NOT NULL,
 evidence TEXT NOT NULL,
 refit INTEGER NOT NULL,
 coverage_unavailable INTEGER NOT NULL,
 rank INTEGER NOT NULL,
 result TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS historical_time ON archived_fits(source_ms DESC, id DESC);
CREATE INDEX IF NOT EXISTS historical_counts ON archived_fits(v_accepted, h_accepted);
";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: String,
    pub source_time_ms: u64,
    pub archive_sha256: String,
    pub manifest_sha256: String,
    pub early_tune_algorithm: String,
    pub early_tune_evidence: String,
    pub refit_available: bool,
    pub profile: Value,
    #[serde(rename = "H")]
    pub h: Vec<EarlyTunePoint>,
    #[serde(rename = "V")]
    pub v: Vec<EarlyTunePoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub source_time_ms: u64,
    pub revision: String,
    pub h_accepted: usize,
    pub v_accepted: usize,
    pub evidence: String,
    pub refit_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Progress {
    pub indexed: u64,
    /// Beam results with incomplete evidence, or terminal position-only results.
    pub unavailable: u64,
    pub expected: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    #[default]
    BeamVerified,
    PositionOnly,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filter {
    Both,
    Vertical,
}

pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<Cursor>,
    pub progress: Progress,
    pub matches: u64,
}

pub struct Stored {
    pub record: Record,
    pub entry: Entry,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_identity(id: &str, ms: u64) -> bool {
    ms > 0 && ms <= i64::MAX as u64 && id == format!("spill_{ms}")
}

fn checked_window(plane: &[EarlyTunePoint]) -> Result<(usize, bool)> {
    ensure!(
        plane.len() == FIT_COUNT,
        "historical tune requires the full scheduled fit grid"
    );
    let mut accepted = 0;
    let mut unavailable = false;
    for (i, point) in plane.iter().enumerate() {
        let first = EARLY_TUNE_FIRST_TURN + i * EARLY_TUNE_STEP_TURNS;
        ensure!(
            point.turn_start_1 == first && point.turn_stop_1 == first + EARLY_TUNE_WINDOW_TURNS - 1,
            "invalid historical tune window"
        );
        ensure!(
            point.q.is_none_or(|q| (0.0..=1.0).contains(&q)),
            "invalid fractional tune"
        );
        if point.q.is_some() && point.reasons.is_empty() {
            accepted += 1;
        } else {
            unavailable |= point.reasons.is_empty()
                || point.reasons.iter().any(|r| {
                    matches!(
                        r.as_str(),
                        "archive_beam_gate_does_not_cover_window"
                            | "missing_paired_intensity"
                            | "invalid_intensity"
                            | "archive_intensity_coverage_unavailable"
                    )
                });
        }
    }
    Ok((accepted, unavailable))
}

impl Record {
    fn validated(&self) -> Result<(usize, usize, bool, u8)> {
        ensure!(
            valid_identity(&self.id, self.source_time_ms)
                && is_digest(&self.archive_sha256)
                && is_digest(&self.manifest_sha256),
            "invalid historical archive identity or digest"
        );
        ensure!(
            self.profile["kind"] == "archive_reference",
            "a stored historical reference requires its archive analysis profile"
        );
        let rank = match self.early_tune_evidence.as_str() {
            "unavailable" => 0,
            "archive_gate" => 1,
            "retained_threshold_mask" => 2,
            "recovered_exact_intensity" => 3,
            "retained_numeric_prefix" => 4,
            "recorded" => 5,
            _ => anyhow::bail!("unrecognized historical fit evidence"),
        };
        if rank == 0 {
            ensure!(
                self.h.is_empty() && self.v.is_empty() && !self.refit_available,
                "unavailable historical result cannot contain fits or authorize a refit"
            );
            return Ok((0, 0, true, rank));
        }
        ensure!(
            !self.early_tune_algorithm.is_empty() && self.early_tune_algorithm.len() <= 128,
            "historical fit algorithm is required"
        );
        let (h, h_unavailable) = checked_window(&self.h)?;
        let (v, v_unavailable) = checked_window(&self.v)?;
        Ok((h, v, h_unavailable || v_unavailable, rank))
    }

    /// Keep the original rolling plot's Shot shape and add archive provenance.
    pub fn plot(&self) -> Value {
        let plane = |points: &[EarlyTunePoint]| json!({"early_trajectory": points, "orbit": [], "trajectory": []});
        json!({
            "id": self.id,
            "source_time_ms": self.source_time_ms,
            "early_tune_algorithm": self.early_tune_algorithm,
            "early_tune_evidence": self.early_tune_evidence,
            "orbit_evidence": "unavailable",
            "H": plane(&self.h),
            "V": plane(&self.v),
            "profile": self.profile,
            "archive_sha256": self.archive_sha256,
            "manifest_sha256": self.manifest_sha256
        })
    }
}

pub struct Writer(Connection);

impl Writer {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)
            .with_context(|| format!("open historical tune index {}", path.display()))?;
        db.busy_timeout(Duration::from_millis(900))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(position::SCHEMA)?;
        Ok(Self(db))
    }

    pub fn import(&mut self, records: Vec<Record>, expected: Option<u64>) -> Result<Progress> {
        self.import_records(records, Vec::new(), expected, FitMode::BeamVerified)
    }

    pub fn import_with_positions(
        &mut self,
        records: Vec<Record>,
        positions: Vec<PositionRecord>,
        expected: Option<u64>,
    ) -> Result<Progress> {
        self.import_records(records, positions, expected, FitMode::PositionOnly)
    }

    fn import_records(
        &mut self,
        records: Vec<Record>,
        positions: Vec<PositionRecord>,
        expected: Option<u64>,
        mode: FitMode,
    ) -> Result<Progress> {
        ensure!(
            records.len() <= MAX_IMPORT_RECORDS && positions.len() <= MAX_IMPORT_RECORDS,
            "historical batch exceeds record limit"
        );
        let update_beam_progress = mode == FitMode::BeamVerified || !records.is_empty();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for record in records {
            let (h, v, unavailable, rank) = record.validated()?;
            let encoded = serde_json::to_string(&record)?;
            ensure!(
                encoded.len() <= MAX_RECORD_BYTES,
                "historical result exceeds size limit"
            );
            let previous = tx
                .query_row(
                    "SELECT archive_sha, manifest_sha FROM archived_fits WHERE id = ?1",
                    [&record.id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            if let Some((archive_sha, manifest_sha)) = previous {
                ensure!(
                    archive_sha == record.archive_sha256 && manifest_sha == record.manifest_sha256,
                    "conflicting archive hashes for {}",
                    record.id
                );
            }
            tx.execute(
                "INSERT INTO archived_fits VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                 ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,
                   h_accepted=excluded.h_accepted,v_accepted=excluded.v_accepted,
                   evidence=excluded.evidence,refit=excluded.refit,
                   coverage_unavailable=excluded.coverage_unavailable,rank=excluded.rank,
                   result=excluded.result
                 WHERE excluded.rank > archived_fits.rank
                    OR (excluded.rank = archived_fits.rank AND excluded.refit > archived_fits.refit)",
                params![
                    record.id, record.source_time_ms, digest(encoded.as_bytes()),
                    record.archive_sha256, record.manifest_sha256, h, v,
                    record.early_tune_evidence, record.refit_available, unavailable, rank, encoded
                ],
            )?;
        }
        for record in positions {
            position::insert(&tx, record)?;
        }
        if let Some(expected) = expected {
            if update_beam_progress {
                tx.execute(
                    "UPDATE progress SET expected = max(coalesce(expected, 0), ?1) WHERE singleton = 1",
                    [expected],
                )?;
            }
            if mode == FitMode::PositionOnly {
                tx.execute(
                    "UPDATE position_progress SET expected = max(coalesce(expected, 0), ?1) WHERE singleton = 1",
                    [expected],
                )?;
            }
        }
        let progress = match mode {
            FitMode::BeamVerified => progress(&tx)?,
            FitMode::PositionOnly => position::progress(&tx)?,
        };
        tx.commit()?;
        Ok(progress)
    }
}

fn reader(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("read historical tune index {}", path.display()))?;
    db.busy_timeout(Duration::from_millis(900))?;
    Ok(db)
}

fn progress(db: &Connection) -> Result<Progress> {
    Ok(db.query_row(
        "SELECT count(*), coalesce(sum(coverage_unavailable), 0),
                (SELECT expected FROM progress WHERE singleton = 1) FROM archived_fits",
        [],
        |r| {
            Ok(Progress {
                indexed: r.get(0)?,
                unavailable: r.get(1)?,
                expected: r.get(2)?,
            })
        },
    )?)
}

fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        source_time_ms: row.get(1)?,
        revision: row.get(2)?,
        h_accepted: row.get(3)?,
        v_accepted: row.get(4)?,
        evidence: row.get(5)?,
        refit_available: row.get(6)?,
    })
}

pub fn list(
    path: &Path,
    filter: Filter,
    minimum: usize,
    before: Option<&Cursor>,
    before_ms: Option<u64>,
    limit: usize,
) -> Result<Page> {
    list_for_mode(
        path,
        FitMode::BeamVerified,
        filter,
        minimum,
        before,
        before_ms,
        limit,
    )
}

pub(super) fn list_for_mode(
    path: &Path,
    mode: FitMode,
    filter: Filter,
    minimum: usize,
    before: Option<&Cursor>,
    before_ms: Option<u64>,
    limit: usize,
) -> Result<Page> {
    ensure!(
        (1..=FIT_COUNT).contains(&minimum),
        "vertical fit minimum must be 1–{FIT_COUNT}"
    );
    ensure!((1..=50).contains(&limit), "archive page size must be 1–50");
    if let Some(cursor) = before {
        ensure!(
            valid_identity(&cursor.id, cursor.source_time_ms),
            "invalid historical tune cursor"
        );
    }
    let date = before_ms.unwrap_or(i64::MAX as u64).min(i64::MAX as u64);
    let (cursor_ms, cursor_id) = before.map_or((i64::MAX as u64, "~"), |c| {
        (c.source_time_ms, c.id.as_str())
    });
    let (h, v) = match filter {
        Filter::Both => (FIT_COUNT, FIT_COUNT),
        Filter::Vertical => (0, minimum),
    };
    let mut db = reader(path)?;
    let tx = db.transaction()?;
    let (table, evidence) = match mode {
        FitMode::BeamVerified => ("archived_fits", "evidence,refit".to_owned()),
        FitMode::PositionOnly => {
            if !position::has_table(&tx)? {
                return Ok(Page {
                    entries: Vec::new(),
                    next: None,
                    progress: Progress {
                        indexed: 0,
                        unavailable: 0,
                        expected: None,
                    },
                    matches: 0,
                });
            }
            (position::TABLE, format!("'{}',0", position::EVIDENCE))
        }
    };
    let mut entries = {
        let mut statement = tx.prepare(&format!(
            "SELECT id,source_ms,revision,h_accepted,v_accepted,{evidence} FROM {table}
             WHERE h_accepted >= ?1 AND v_accepted >= ?2 AND (source_ms,id) < (?3,?4)
               AND (?5 IS NULL OR source_ms < ?5)
             ORDER BY source_ms DESC,id DESC LIMIT ?6",
        ))?;
        let rows = statement.query_map(
            params![
                h,
                v,
                cursor_ms,
                cursor_id,
                before_ms.map(|_| date),
                limit + 1
            ],
            entry,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let next = if entries.len() > limit {
        entries.truncate(limit);
        entries.last().map(|row| Cursor {
            source_time_ms: row.source_time_ms,
            id: row.id.clone(),
        })
    } else {
        None
    };
    let matches = tx.query_row(
        &format!(
            "SELECT count(*) FROM {table} WHERE h_accepted >= ?1 AND v_accepted >= ?2
         AND (?3 IS NULL OR source_ms < ?3)"
        ),
        params![h, v, before_ms.map(|_| date)],
        |row| row.get(0),
    )?;
    let progress = match mode {
        FitMode::BeamVerified => progress(&tx)?,
        FitMode::PositionOnly => position::progress(&tx)?,
    };
    tx.commit()?;
    Ok(Page {
        entries,
        next,
        progress,
        matches,
    })
}

pub fn get(path: &Path, id: &str, revision: Option<&str>) -> Result<Option<Stored>> {
    if let Some(revision) = revision {
        ensure!(is_digest(revision), "invalid historical result revision");
    }
    let db = reader(path)?;
    let row = db
        .query_row(
            "SELECT id,source_ms,revision,h_accepted,v_accepted,evidence,refit,result
         FROM archived_fits WHERE id=?1 AND (?2 IS NULL OR revision=?2)",
            params![id, revision],
            |row| Ok((entry(row)?, row.get::<_, String>(7)?)),
        )
        .optional()?;
    row.map(|(entry, encoded)| {
        ensure!(
            encoded.len() <= MAX_RECORD_BYTES && digest(encoded.as_bytes()) == entry.revision,
            "historical result checksum mismatch"
        );
        let record: Record = serde_json::from_str(&encoded)?;
        ensure!(
            record.id == entry.id && record.source_time_ms == entry.source_time_ms,
            "historical result identity mismatch"
        );
        Ok(Stored { entry, record })
    })
    .transpose()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn sample(ms: u64, h: usize, v: usize) -> Record {
        let plane = |count| {
            (0..FIT_COUNT)
                .map(|i| {
                    let start = EARLY_TUNE_FIRST_TURN + i * EARLY_TUNE_STEP_TURNS;
                    EarlyTunePoint {
                        turn_start_1: start,
                        turn_stop_1: start + EARLY_TUNE_WINDOW_TURNS - 1,
                        q: (i < count).then_some(0.67),
                        beam_evidence: None,
                        n_channels: None,
                        reasons: if i < count {
                            vec![]
                        } else {
                            vec!["low_bpm_support".into()]
                        },
                    }
                })
                .collect()
        };
        Record {
            id: format!("spill_{ms}"),
            source_time_ms: ms,
            archive_sha256: "a".repeat(64),
            manifest_sha256: "b".repeat(64),
            early_tune_algorithm: "injection-tune-trajectory-v2".into(),
            early_tune_evidence: "recorded".into(),
            refit_available: false,
            profile: json!({"kind": "archive_reference", "result": "fixture"}),
            h: plane(h),
            v: plane(v),
        }
    }

    pub fn position_sample(ms: u64, h: usize, v: usize) -> PositionRecord {
        let plane = |accepted: usize| PositionPlane {
            accepted,
            scheduled: FIT_COUNT,
            accepted_inside_gate: accepted.min(16),
            q: (0..FIT_COUNT)
                .map(|i| (i < accepted).then_some(0.67))
                .collect(),
            quality_reasons: if accepted < FIT_COUNT {
                [("weak_peak".into(), FIT_COUNT - accepted)].into()
            } else {
                Default::default()
            },
        };
        PositionRecord {
            kind: POSITION_EVIDENCE.into(),
            id: format!("spill_{ms}"),
            source_time_ms: ms,
            archive_sha256: "a".repeat(64),
            manifest_sha256: "b".repeat(64),
            archive_schema: 1,
            algorithm: super::super::injection::EARLY_TUNE_ALGORITHM.into(),
            optics_sha256: super::super::injection::OPTICS_TABLE_SHA256.into(),
            gate_first_turn: Some(1),
            gate_last_turn: Some(512),
            h: Some(plane(h)),
            v: Some(plane(v)),
            unavailable_reason: None,
        }
    }

    pub fn unavailable_position(ms: u64) -> PositionRecord {
        let mut record = position_sample(ms, 0, 0);
        record.h = None;
        record.v = None;
        record.gate_first_turn = None;
        record.gate_last_turn = None;
        record.unavailable_reason = Some("archive_acquisition_mode_unavailable".into());
        record
    }

    #[test]
    fn position_migration_preserves_legacy_readers_and_beam_revisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("index.sqlite");
        let beam = sample(15, 16, 16);
        let db = Connection::open(&path)?;
        db.execute_batch(SCHEMA)?;
        Writer(db).import(vec![beam.clone()], Some(42))?;
        let before = get(&path, &beam.id, None)?.unwrap();
        assert!(!position_indexed(
            &path,
            &beam.id,
            &beam.archive_sha256,
            &beam.manifest_sha256
        )?);
        assert!(get_position(&path, &beam.id, None)?.is_none());
        let older_index = list_for_mode(
            &path,
            FitMode::PositionOnly,
            Filter::Both,
            31,
            None,
            None,
            20,
        )?;
        assert_eq!(older_index.progress.indexed, 0);
        assert_eq!(older_index.progress.expected, None);

        let mut writer = Writer::open(&path)?;
        let pos = position_sample(15, FIT_COUNT, 31);
        let encoded = serde_json::to_value(&pos)?;
        assert!(encoded.get("unavailable_reason").is_none());
        assert!(encoded.get("H").is_some());
        assert!(encoded.get("V").is_some());
        let positions = writer.import_with_positions(
            vec![],
            vec![serde_json::from_value(encoded)?],
            Some(100),
        )?;
        assert_eq!(
            (positions.indexed, positions.unavailable, positions.expected),
            (1, 0, Some(100))
        );
        assert_eq!(
            list(&path, Filter::Both, 31, None, None, 20)?
                .progress
                .expected,
            Some(42)
        );
        let beam_after = get(&path, &beam.id, Some(&before.entry.revision))?.unwrap();
        assert_eq!(beam_after.record.plot(), before.record.plot());
        assert!(position_indexed(
            &path,
            &beam.id,
            &beam.archive_sha256,
            &beam.manifest_sha256
        )?);
        assert!(position_indexed(&path, &beam.id, &beam.archive_sha256, &"c".repeat(64)).is_err());
        let position_after = get_position(&path, &beam.id, None)?.unwrap();
        assert_ne!(position_after.entry.revision, before.entry.revision);
        assert_eq!(position_after.entry.evidence, POSITION_EVIDENCE);
        assert!(!position_after.entry.refit_available);
        Ok(())
    }

    #[test]
    fn position_writes_are_atomic_and_terminal_rows_are_counted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("index.sqlite");
        let mut writer = Writer::open(&path)?;
        assert!(
            writer
                .import_with_positions(vec![], vec![position_sample(20, 37, 37)], Some(99))
                .is_err()
        );
        let mut wrong_archive = position_sample(21, 37, 37);
        wrong_archive.archive_sha256 = "c".repeat(64);
        assert!(
            writer
                .import_with_positions(
                    vec![sample(20, 16, 16), sample(21, 37, 37)],
                    vec![position_sample(20, 37, 37), wrong_archive],
                    Some(99),
                )
                .is_err()
        );
        assert!(get(&path, "spill_20", None)?.is_none());
        assert!(get_position(&path, "spill_20", None)?.is_none());
        let progress = writer.import_with_positions(
            vec![
                sample(20, 16, 16),
                sample(21, 37, 37),
                sample(22, 0, 0),
                sample(23, 16, 16),
            ],
            vec![
                unavailable_position(20),
                position_sample(21, 37, 37),
                position_sample(22, 0, 0),
                position_sample(23, 16, 31),
            ],
            Some(10),
        )?;
        assert_eq!(
            (progress.indexed, progress.unavailable, progress.expected),
            (4, 1, Some(10))
        );
        let terminal = get_position(&path, "spill_20", None)?.unwrap();
        assert!(terminal.record.unavailable_reason.is_some());
        assert!(position_indexed(
            &path,
            "spill_20",
            &"a".repeat(64),
            &"b".repeat(64)
        )?);
        assert_eq!(list(&path, Filter::Both, 31, None, None, 10)?.matches, 1);
        let page = list_for_mode(
            &path,
            FitMode::PositionOnly,
            Filter::Vertical,
            31,
            None,
            None,
            1,
        )?;
        assert_eq!(page.matches, 2);
        assert_eq!(page.entries[0].id, "spill_23");
        let next = list_for_mode(
            &path,
            FitMode::PositionOnly,
            Filter::Vertical,
            31,
            page.next.as_ref(),
            None,
            1,
        )?;
        assert_eq!(next.entries[0].id, "spill_21");
        assert!(next.next.is_none());
        assert_eq!(
            list_for_mode(
                &path,
                FitMode::PositionOnly,
                Filter::Both,
                31,
                None,
                Some(21),
                10
            )?
            .matches,
            0
        );

        let improved =
            writer.import_with_positions(vec![], vec![position_sample(20, 37, 37)], None)?;
        assert_eq!((improved.indexed, improved.unavailable), (4, 0));
        assert!(get_position(&path, "spill_20", Some(&terminal.entry.revision))?.is_none());
        let repeated =
            writer.import_with_positions(vec![], vec![unavailable_position(20)], Some(9))?;
        assert_eq!(
            (repeated.indexed, repeated.unavailable, repeated.expected),
            (4, 0, Some(10))
        );
        Ok(())
    }

    #[test]
    fn position_write_rechecks_grid_gate_counts_and_quality_reasons() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("index.sqlite");
        let mut writer = Writer::open(&path)?;
        writer.import(vec![sample(10, 16, 16)], None)?;
        let good = serde_json::to_value(position_sample(10, 37, 31))?;
        for (key, value) in [
            ("/archive_schema", json!(0)),
            ("/source_time_ms", json!(11)),
            ("/gate_last_turn", json!(511)),
            ("/V/accepted_inside_gate", json!(15)),
            ("/V/accepted", json!(32)),
            ("/V/q/0", json!(2.0)),
            ("/V/quality_reasons", json!({"weak_peak": 5})),
            ("/V/quality_reasons", json!({"weak_peak": 7})),
            ("/V", Value::Null),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(key).unwrap() = value;
            assert!(
                writer
                    .import_with_positions(vec![], vec![serde_json::from_value(bad)?], None)
                    .is_err(),
                "accepted invalid {key}"
            );
        }
        let progress = writer.import_with_positions(vec![], vec![], Some(8))?;
        assert_eq!(
            (progress.indexed, progress.unavailable, progress.expected),
            (0, 0, Some(8))
        );
        Ok(())
    }

    #[test]
    fn sparse_archive_search_has_stable_cursors_beyond_the_rolling_capacity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("index.sqlite");
        let mut records = (1..=203).map(|ms| sample(ms, 37, 29)).collect::<Vec<_>>();
        records[0] = sample(1, 37, 37);
        records[1] = sample(2, 37, 31);
        records[2] = sample(3, 37, 30);
        records[3].v[36].q = Some(0.72); // Accepted last fit with holes.
        records[3].v[36].reasons.clear();
        records[4].v[36].reasons = vec!["archive_intensity_coverage_unavailable".into()];
        let mut writer = Writer::open(&path)?;
        writer.import(records.clone(), Some(208))?;
        let progress = writer.import(records, Some(208))?;
        assert_eq!(
            (progress.indexed, progress.unavailable, progress.expected),
            (203, 1, Some(208))
        );
        let page = list(&path, Filter::Vertical, 31, None, None, 1)?;
        assert_eq!(page.matches, 2);
        assert_eq!(page.entries[0].id, "spill_2");
        let next = list(&path, Filter::Vertical, 31, page.next.as_ref(), None, 1)?;
        assert_eq!(next.entries[0].id, "spill_1");
        assert!(next.next.is_none());
        let perfect = list(&path, Filter::Both, 31, None, None, 25)?;
        assert_eq!(perfect.matches, 1);
        assert_eq!(perfect.entries[0].id, "spill_1");
        assert_eq!(
            list(&path, Filter::Vertical, 30, None, None, 10)?.matches,
            4
        );
        assert_eq!(
            list(&path, Filter::Vertical, 31, None, Some(2), 10)?.matches,
            1
        );
        let row = get(&path, "spill_2", Some(&page.entries[0].revision))?.unwrap();
        assert_eq!(
            row.record.plot()["V"]["early_trajectory"]
                .as_array()
                .unwrap()
                .len(),
            37
        );
        Ok(())
    }

    #[test]
    fn immutable_receipt_and_quality_check_are_transactional() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("index.sqlite");
        let mut writer = Writer::open(&path)?;
        let mut fallback = sample(2, 14, 16);
        fallback.early_tune_evidence = "archive_gate".into();
        writer.import(vec![fallback.clone()], None)?;
        let before = get(&path, "spill_2", None)?.unwrap().entry.revision;
        let mut recorded = sample(2, 37, 37);
        recorded.v[17].reasons.push("weak_peak".into());
        writer.import(vec![recorded], None)?;
        assert!(get(&path, "spill_2", Some(&before))?.is_none());
        writer.import(vec![fallback.clone()], None)?;
        assert_eq!(get(&path, "spill_2", None)?.unwrap().entry.v_accepted, 36);
        fallback.manifest_sha256 = "c".repeat(64);
        assert!(
            writer
                .import(vec![sample(3, 37, 37), fallback], None)
                .is_err()
        );
        assert!(get(&path, "spill_3", None)?.is_none());

        let mut wrong_grid = sample(4, 37, 37);
        wrong_grid.h[0].turn_stop_1 += 1;
        assert!(writer.import(vec![wrong_grid], None).is_err());
        Ok(())
    }
}
