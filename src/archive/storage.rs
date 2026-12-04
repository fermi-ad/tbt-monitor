//! Crash-recoverable immutable capture archives and their local SQLite catalog.
//!
//! An archive is published before its cursor transaction commits. The bounded
//! journal records that crash window so startup never needs a spool-tree scan.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::SOURCE_COUNT;
use super::gate::{
    EARLY_INTENSITY_TURNS, EARLY_INTENSITY_VERSION, EarlyIntensityEvidence, GATE_VERSION,
    ModeEvidence, SourceIntensitySupport, qualify_periodic_history, qualify_state_history,
};
use super::runtime::{ArchivePolicy, MODE_HISTORY_LIMIT, MODE_KEY, waveform_mode_interval};

const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DECODED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = MAX_DECODED_BYTES + 2 * 1024 * 1024;
const MAX_RAW_BYTES: u64 = 512 * 1024 * 1024;
const POSITION_PAYLOAD_DIR: &str = "payloads";
pub(super) const INTENSITY_PREFIX_DIR: &str = "intensity_prefixes";
const MAX_JOURNAL_ROWS: usize = 128;
const DECISION_LIMIT: i64 = 10_000;
const DECISION_MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const SELECT_RECORD: &str =
    "event_id,target_ms,relative_path,sha256,bytes,capture_status,transfer_state,remote_path";

/// A hard output limit, rather than Take's synthetic EOF: an extra decoded
/// byte is an error even if a tar reader would otherwise accept that EOF.
struct DecodedLimit<R> {
    reader: R,
    remaining: u64,
    exceeded: bool,
}

impl<R: Read> DecodedLimit<R> {
    fn new(reader: R, maximum: u64) -> Self {
        Self {
            reader,
            remaining: maximum,
            exceeded: false,
        }
    }
}

impl<R: Read> Read for DecodedLimit<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.exceeded {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "decoded archive exceeds its byte budget",
            ));
        }
        if self.remaining == 0 {
            let mut probe = [0u8; 1];
            if self.reader.read(&mut probe)? == 0 {
                return Ok(0);
            }
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "decoded archive exceeds its byte budget",
            ));
        }
        let size = buffer.len().min(self.remaining as usize);
        let read = self.reader.read(&mut buffer[..size])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

pub struct Payload {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ArchiveRecord {
    pub event_id: String,
    pub target_ms: u64,
    pub relative_path: String,
    pub sha256: String,
    pub bytes: u64,
    pub capture_status: String,
    pub transfer_state: String,
    pub remote_path: Option<String>,
}

#[derive(Debug, Clone)]
struct Journal {
    event_id: String,
    target_ms: u64,
    spool_dir: PathBuf,
    relative_path: String,
    staging_path: PathBuf,
    manifest: Value,
    cursors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
struct ExpectedIntensityPrefix {
    source_sha256: String,
    support: SourceIntensitySupport,
}

#[derive(Debug, Clone, PartialEq)]
struct ExpectedPayload {
    bytes: u64,
    samples: u64,
    sha256: String,
    fnv1a64: Option<String>,
    source: (String, String),
    stream_id: String,
    intensity: Option<ExpectedIntensityPrefix>,
}

#[derive(Debug, PartialEq)]
struct ManifestInfo {
    target_ms: u64,
    capture_status: String,
    inventory: BTreeSet<(String, String)>,
    payloads: BTreeMap<String, ExpectedPayload>,
    raw_bytes: u64,
    captured_streams: usize,
}

pub struct Catalog {
    connection: Connection,
    recovery_messages: Vec<String>,
    _writer_lock: Option<File>,
}

impl Catalog {
    /// Open the collector's writable catalog and recover its journal. A process
    /// lock is retained for this Catalog's lifetime; status/list callers must
    /// use open_readonly so they never inspect or remove active staging files.
    pub fn open(state_dir: &Path) -> Result<Self> {
        fs::create_dir_all(state_dir)
            .with_context(|| format!("create catalog directory {}", state_dir.display()))?;
        let writer_lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(state_dir.join(".catalog-writer.lock"))?;
        FileExt::try_lock_exclusive(&writer_lock)
            .context("another collector owns the writable archive catalog")?;
        let connection = Connection::open(state_dir.join("catalog.sqlite"))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA wal_autocheckpoint=1000;
             PRAGMA journal_size_limit=67108864;
             CREATE TABLE IF NOT EXISTS archives (
               event_id TEXT PRIMARY KEY,
               target_ms INTEGER NOT NULL,
               relative_path TEXT NOT NULL,
               sha256 TEXT NOT NULL,
               bytes INTEGER NOT NULL,
               capture_status TEXT NOT NULL,
               transfer_state TEXT NOT NULL DEFAULT 'pending',
               remote_path TEXT,
               receipt_json TEXT,
               created_at_ms INTEGER NOT NULL,
               transferred_at_ms INTEGER,
               local_deleted INTEGER NOT NULL DEFAULT 0
             );
             CREATE UNIQUE INDEX IF NOT EXISTS archives_target ON archives(target_ms);
             CREATE INDEX IF NOT EXISTS archives_transfer ON archives(transfer_state,local_deleted,target_ms);
             CREATE TABLE IF NOT EXISTS cursors (
               source_key TEXT PRIMARY KEY,
               stream_id TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS decisions (
               decision_seq INTEGER PRIMARY KEY AUTOINCREMENT,
               target_ms INTEGER NOT NULL UNIQUE,
               kind TEXT NOT NULL,
               details_json TEXT NOT NULL,
               created_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS decisions_created ON decisions(created_at_ms);
             CREATE TABLE IF NOT EXISTS archive_journal (
               event_id TEXT PRIMARY KEY,
               target_ms INTEGER NOT NULL,
               spool_dir TEXT NOT NULL,
               relative_path TEXT NOT NULL,
               staging_path TEXT NOT NULL,
               manifest_json TEXT NOT NULL,
               cursors_json TEXT NOT NULL,
               created_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS catalog_totals (name TEXT PRIMARY KEY,value INTEGER NOT NULL);
             INSERT OR IGNORE INTO catalog_totals VALUES
               ('captured_count',0),('captured_bytes',0),('complete_count',0),('partial_count',0),
               ('pending_count',0),('pending_bytes',0),('verified_count',0),
               ('local_count',0),('local_bytes',0),('retained_decision_count',0);
             CREATE TABLE IF NOT EXISTS storage_metadata (name TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TRIGGER IF NOT EXISTS archives_insert_totals AFTER INSERT ON archives BEGIN
               UPDATE catalog_totals SET value=value+1 WHERE name='captured_count';
               UPDATE catalog_totals SET value=value+NEW.bytes WHERE name='captured_bytes';
               UPDATE catalog_totals SET value=value+(NEW.capture_status='Complete') WHERE name='complete_count';
               UPDATE catalog_totals SET value=value+(NEW.capture_status='Partial') WHERE name='partial_count';
               UPDATE catalog_totals SET value=value+(NEW.transfer_state!='verified') WHERE name='pending_count';
               UPDATE catalog_totals SET value=value+(NEW.transfer_state!='verified')*NEW.bytes WHERE name='pending_bytes';
               UPDATE catalog_totals SET value=value+(NEW.transfer_state='verified') WHERE name='verified_count';
               UPDATE catalog_totals SET value=value+(NEW.local_deleted=0) WHERE name='local_count';
               UPDATE catalog_totals SET value=value+(NEW.local_deleted=0)*NEW.bytes WHERE name='local_bytes';
             END;
             CREATE TRIGGER IF NOT EXISTS archives_update_totals AFTER UPDATE ON archives BEGIN
               UPDATE catalog_totals SET value=value+NEW.bytes-OLD.bytes WHERE name='captured_bytes';
               UPDATE catalog_totals SET value=value+(NEW.capture_status='Complete')-(OLD.capture_status='Complete') WHERE name='complete_count';
               UPDATE catalog_totals SET value=value+(NEW.capture_status='Partial')-(OLD.capture_status='Partial') WHERE name='partial_count';
               UPDATE catalog_totals SET value=value+(NEW.transfer_state!='verified')-(OLD.transfer_state!='verified') WHERE name='pending_count';
               UPDATE catalog_totals SET value=value+(NEW.transfer_state!='verified')*NEW.bytes-(OLD.transfer_state!='verified')*OLD.bytes WHERE name='pending_bytes';
               UPDATE catalog_totals SET value=value+(NEW.transfer_state='verified')-(OLD.transfer_state='verified') WHERE name='verified_count';
               UPDATE catalog_totals SET value=value+(NEW.local_deleted=0)-(OLD.local_deleted=0) WHERE name='local_count';
               UPDATE catalog_totals SET value=value+(NEW.local_deleted=0)*NEW.bytes-(OLD.local_deleted=0)*OLD.bytes WHERE name='local_bytes';
             END;
             CREATE TRIGGER IF NOT EXISTS archives_delete_totals AFTER DELETE ON archives BEGIN
               UPDATE catalog_totals SET value=value-1 WHERE name='captured_count';
               UPDATE catalog_totals SET value=value-OLD.bytes WHERE name='captured_bytes';
               UPDATE catalog_totals SET value=value-(OLD.capture_status='Complete') WHERE name='complete_count';
               UPDATE catalog_totals SET value=value-(OLD.capture_status='Partial') WHERE name='partial_count';
               UPDATE catalog_totals SET value=value-(OLD.transfer_state!='verified') WHERE name='pending_count';
               UPDATE catalog_totals SET value=value-(OLD.transfer_state!='verified')*OLD.bytes WHERE name='pending_bytes';
               UPDATE catalog_totals SET value=value-(OLD.transfer_state='verified') WHERE name='verified_count';
               UPDATE catalog_totals SET value=value-(OLD.local_deleted=0) WHERE name='local_count';
               UPDATE catalog_totals SET value=value-(OLD.local_deleted=0)*OLD.bytes WHERE name='local_bytes';
             END;
             CREATE TRIGGER IF NOT EXISTS decisions_insert_totals AFTER INSERT ON decisions BEGIN
               UPDATE catalog_totals SET value=value+1 WHERE name='retained_decision_count';
             END;
             CREATE TRIGGER IF NOT EXISTS decisions_delete_totals AFTER DELETE ON decisions BEGIN
               UPDATE catalog_totals SET value=value-1 WHERE name='retained_decision_count';
             END;",
        )?;
        // A one-time migration supports a catalog initially created by another
        // component. Normal opens and heartbeat summaries never scan archives.
        if connection
            .query_row(
                "SELECT value FROM storage_metadata WHERE name='totals_initialized'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .is_none()
        {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM archives) WHERE name='captured_count';
                 UPDATE catalog_totals SET value=(SELECT COALESCE(SUM(bytes),0) FROM archives) WHERE name='captured_bytes';
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM archives WHERE capture_status='Complete') WHERE name='complete_count';
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM archives WHERE capture_status='Partial') WHERE name='partial_count';
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM archives WHERE transfer_state!='verified') WHERE name='pending_count';
                 UPDATE catalog_totals SET value=(SELECT COALESCE(SUM(bytes),0) FROM archives WHERE transfer_state!='verified') WHERE name='pending_bytes';
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM archives WHERE transfer_state='verified') WHERE name='verified_count';
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM archives WHERE local_deleted=0) WHERE name='local_count';
                 UPDATE catalog_totals SET value=(SELECT COALESCE(SUM(bytes),0) FROM archives WHERE local_deleted=0) WHERE name='local_bytes';
                 UPDATE catalog_totals SET value=(SELECT COUNT(*) FROM decisions) WHERE name='retained_decision_count';
                 INSERT INTO storage_metadata VALUES ('totals_initialized','1');
                 COMMIT;",
            )?;
        }
        sync_directory(state_dir)?;
        let mut catalog = Self {
            connection,
            recovery_messages: Vec::new(),
            _writer_lock: Some(writer_lock),
        };
        catalog.recover()?;
        Ok(catalog)
    }

    /// Open an existing catalog for inspection without acquiring the writer
    /// lock, creating schema, or performing any archive-journal recovery.
    pub fn open_readonly(state_dir: &Path) -> Result<Self> {
        let connection = Connection::open_with_flags(
            state_dir.join("catalog.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        Ok(Self {
            connection,
            recovery_messages: Vec::new(),
            _writer_lock: None,
        })
    }

    pub fn load_cursors(&self) -> Result<BTreeMap<String, String>> {
        let mut statement = self
            .connection
            .prepare("SELECT source_key,stream_id FROM cursors ORDER BY source_key")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn event_seen(&self, target_ms: u64, tolerance_ms: u64) -> Result<bool> {
        let low = sql_ms(target_ms.saturating_sub(tolerance_ms))?;
        let high = sql_ms(target_ms.saturating_add(tolerance_ms))?;
        Ok(self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM archives WHERE target_ms BETWEEN ?1 AND ?2)
                OR EXISTS(SELECT 1 FROM decisions WHERE target_ms BETWEEN ?1 AND ?2)",
            params![low, high],
            |row| row.get(0),
        )?)
    }

    pub fn record_decision(
        &mut self,
        target_ms: u64,
        kind: &str,
        details: &Value,
        cursors: &BTreeMap<String, String>,
    ) -> Result<()> {
        ensure!(
            !kind.is_empty() && kind.len() <= 128,
            "invalid decision kind"
        );
        let encoded = serde_json::to_string(details)?;
        ensure!(
            encoded.len() <= MAX_MANIFEST_BYTES as usize,
            "decision metadata too large"
        );
        let tx = self.connection.transaction()?;
        insert_decision(&tx, target_ms, kind, &encoded)?;
        write_cursors(&tx, cursors)?;
        tx.commit()?;
        Ok(())
    }

    pub fn store_event(
        &mut self,
        spool_dir: &Path,
        target_ms: u64,
        manifest: &Value,
        payloads: &[Payload],
        cursors: &BTreeMap<String, String>,
    ) -> Result<ArchiveRecord> {
        let info = manifest_info(manifest)?;
        ensure!(
            info.target_ms == target_ms,
            "manifest target differs from requested event"
        );
        validate_payloads(&info, payloads)?;
        if let Some(record) = self.record_at(target_ms)? {
            let tx = self.connection.transaction()?;
            write_cursors(&tx, cursors)?;
            tx.commit()?;
            return Ok(record);
        }
        fs::create_dir_all(spool_dir)?;
        let spool_dir = spool_dir.canonicalize()?;
        let event_id = format!("spill_{target_ms}");
        let journal = if let Some(existing) = self.journal_at(&event_id)? {
            ensure!(
                manifest_info(&existing.manifest)? == info,
                "event retry conflicts with journaled stream identities or bytes"
            );
            ensure!(
                existing.spool_dir == spool_dir,
                "event retry changed spool directory"
            );
            existing
        } else {
            let outstanding: i64 =
                self.connection
                    .query_row("SELECT COUNT(*) FROM archive_journal", [], |row| row.get(0))?;
            ensure!(
                outstanding < MAX_JOURNAL_ROWS as i64,
                "archive recovery journal is full"
            );
            let relative_path = archive_relative_path(target_ms)?;
            let parent = relative_path.rsplit_once('/').unwrap().0;
            let destination_dir = ensure_directories(&spool_dir, Path::new(parent))?;
            let staging_path = destination_dir.join(format!(
                ".{event_id}.{}.{}.tar.zst.tmp",
                std::process::id(),
                nonce()?
            ));
            let journal = Journal {
                event_id,
                target_ms,
                spool_dir,
                relative_path,
                staging_path,
                manifest: manifest.clone(),
                cursors: cursors.clone(),
            };
            self.connection.execute(
                "INSERT INTO archive_journal(event_id,target_ms,spool_dir,relative_path,staging_path,manifest_json,cursors_json,created_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![journal.event_id,sql_ms(target_ms)?,journal.spool_dir.to_string_lossy(),journal.relative_path,
                        journal.staging_path.to_string_lossy(),serde_json::to_string(&journal.manifest)?,
                        serde_json::to_string(&journal.cursors)?,now_ms()?],
            )?;
            journal
        };
        let final_path = journal_final_path(&journal)?;
        if !path_exists(&final_path)? {
            if path_exists(&journal.staging_path)? {
                match verify_archive(&journal.staging_path) {
                    Ok(report) if report.get("manifest") == Some(&journal.manifest) => {}
                    _ => {
                        remove_regular_file(&journal.staging_path)?;
                        write_archive(
                            &journal.staging_path,
                            &journal.manifest,
                            payloads,
                            target_ms,
                        )?;
                    }
                }
            } else {
                write_archive(
                    &journal.staging_path,
                    &journal.manifest,
                    payloads,
                    target_ms,
                )?;
            }
            publish_no_replace(&journal.staging_path, &final_path)?;
        }
        let report = verify_archive(&final_path)?;
        ensure!(
            report.get("manifest") == Some(&journal.manifest),
            "existing archive conflicts with journaled event"
        );
        if path_exists(&journal.staging_path)? {
            remove_regular_file(&journal.staging_path)?;
        }
        // Remove the staging hard link while its journal row still exists.
        // Committing first could leave an untracked link after a crash and
        // prevent the offloader's later unlink from reclaiming spool space.
        self.finish_journal(&journal, &report)
    }

    pub fn summary(&self) -> Result<Value> {
        let mut summary = serde_json::Map::new();
        let mut statement = self
            .connection
            .prepare("SELECT name,value FROM catalog_totals ORDER BY name")?;
        for item in statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })? {
            let (name, value) = item?;
            summary.insert(name, json!(value));
        }
        let last: Option<i64> =
            self.connection
                .query_row("SELECT MAX(target_ms) FROM archives", [], |row| row.get(0))?;
        let journal_count: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM archive_journal", [], |row| row.get(0))?;
        summary.insert("last_target_ms".into(), json!(last));
        summary.insert("journal_entries".into(), json!(journal_count));
        summary.insert("recovery_messages".into(), json!(self.recovery_messages));
        Ok(Value::Object(summary))
    }

    pub fn list(
        &self,
        from: Option<u64>,
        to: Option<u64>,
        limit: usize,
    ) -> Result<Vec<ArchiveRecord>> {
        ensure!(limit <= 10_000, "archive list limit exceeds 10000");
        let low = sql_ms(from.unwrap_or(0))?;
        let high = sql_ms(to.unwrap_or(i64::MAX as u64))?;
        ensure!(low <= high, "archive list range is reversed");
        let mut statement = self.connection.prepare(&format!(
            "SELECT {SELECT_RECORD} FROM archives WHERE target_ms BETWEEN ?1 AND ?2 ORDER BY target_ms DESC LIMIT ?3"))?;
        Ok(statement
            .query_map(params![low, high, limit as i64], read_record)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Only events with a durable offload receipt can be read from Spark.
    pub fn list_verified(
        &self,
        from: u64,
        through: u64,
        limit: usize,
    ) -> Result<Vec<ArchiveRecord>> {
        ensure!(limit <= 51, "verified archive page exceeds its limit");
        let low = sql_ms(from)?;
        let high = sql_ms(through)?;
        let mut statement = self.connection.prepare(&format!(
            "SELECT {SELECT_RECORD} FROM archives
             WHERE target_ms BETWEEN ?1 AND ?2 AND transfer_state='verified'
               AND receipt_json IS NOT NULL AND remote_path IS NOT NULL
             ORDER BY target_ms DESC LIMIT ?3"
        ))?;
        Ok(statement
            .query_map(params![low, high, limit as i64], read_record)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn verified_archive(&self, event_id: &str) -> Result<Option<(ArchiveRecord, String)>> {
        Ok(self
            .connection
            .query_row(
                &format!(
                    "SELECT {SELECT_RECORD},receipt_json FROM archives WHERE event_id=?1
                     AND transfer_state='verified' AND receipt_json IS NOT NULL
                     AND remote_path IS NOT NULL"
                ),
                [event_id],
                |row| Ok((read_record(row)?, row.get(8)?)),
            )
            .optional()?)
    }

    /// Page by offload time so a late receipt is discoverable regardless of the shot time.
    pub(crate) fn verified_transfers(
        &self,
        from_ms: u64,
        after: Option<(u64, u64)>,
        limit: usize,
    ) -> Result<Vec<(u64, ArchiveRecord)>> {
        ensure!(
            (1..=50).contains(&limit),
            "invalid verified transfer page size"
        );
        let (after_transfer, after_target) = after.unwrap_or((0, 0));
        let mut statement = self.connection.prepare(&format!(
            "SELECT {SELECT_RECORD},transferred_at_ms FROM archives
             WHERE transfer_state='verified' AND receipt_json IS NOT NULL AND remote_path IS NOT NULL
               AND transferred_at_ms >= ?1 AND (transferred_at_ms,target_ms) > (?2,?3)
             ORDER BY transferred_at_ms,target_ms LIMIT ?4"
        ))?;
        let rows = statement.query_map(
            params![
                sql_ms(from_ms)?,
                sql_ms(after_transfer)?,
                sql_ms(after_target)?,
                limit
            ],
            |row| Ok((row.get(8)?, read_record(row)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn record_at(&self, target_ms: u64) -> Result<Option<ArchiveRecord>> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {SELECT_RECORD} FROM archives WHERE target_ms=?1"),
                [sql_ms(target_ms)?],
                read_record,
            )
            .optional()?)
    }

    fn journal_at(&self, event_id: &str) -> Result<Option<Journal>> {
        let mut statement = self.connection.prepare(
            "SELECT event_id,target_ms,spool_dir,relative_path,staging_path,manifest_json,cursors_json FROM archive_journal WHERE event_id=?1")?;
        let mut rows = statement.query([event_id])?;
        rows.next()?.map(read_journal).transpose()
    }

    fn finish_journal(&mut self, journal: &Journal, report: &Value) -> Result<ArchiveRecord> {
        let record = ArchiveRecord {
            event_id: journal.event_id.clone(),
            target_ms: journal.target_ms,
            relative_path: journal.relative_path.clone(),
            sha256: report["sha256"]
                .as_str()
                .ok_or_else(|| anyhow!("verification omitted SHA256"))?
                .to_owned(),
            bytes: report["bytes"]
                .as_u64()
                .ok_or_else(|| anyhow!("verification omitted archive size"))?,
            capture_status: report["capture_status"]
                .as_str()
                .ok_or_else(|| anyhow!("verification omitted capture status"))?
                .to_owned(),
            transfer_state: "pending".into(),
            remote_path: None,
        };
        let tx = self.connection.transaction()?;
        if let Some(existing) = tx
            .query_row(
                &format!("SELECT {SELECT_RECORD} FROM archives WHERE event_id=?1"),
                [&record.event_id],
                read_record,
            )
            .optional()?
        {
            ensure!(
                existing.sha256 == record.sha256 && existing.relative_path == record.relative_path,
                "archive catalog conflicts with recovered archive"
            );
        } else {
            tx.execute(
                "INSERT INTO archives(event_id,target_ms,relative_path,sha256,bytes,capture_status,transfer_state,created_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,'pending',?7)",
                params![record.event_id,sql_ms(record.target_ms)?,record.relative_path,record.sha256,
                        i64::try_from(record.bytes)?,record.capture_status,now_ms()?],
            )?;
        }
        insert_decision(
            &tx,
            journal.target_ms,
            "accepted",
            &serde_json::to_string(&json!({
                "capture_status":record.capture_status,"sha256":record.sha256,"relative_path":record.relative_path
            }))?,
        )?;
        write_cursors(&tx, &journal.cursors)?;
        tx.execute(
            "DELETE FROM archive_journal WHERE event_id=?1",
            [&journal.event_id],
        )?;
        tx.commit()?;
        self.record_at(journal.target_ms)?
            .ok_or_else(|| anyhow!("archive commit is missing"))
    }

    fn recover(&mut self) -> Result<()> {
        let journals = {
            let mut statement = self.connection.prepare(
                "SELECT event_id,target_ms,spool_dir,relative_path,staging_path,manifest_json,cursors_json
                 FROM archive_journal ORDER BY target_ms LIMIT 129")?;
            let mut rows = statement.query([])?;
            let mut entries = Vec::new();
            while let Some(row) = rows.next()? {
                entries.push(read_journal(row)?);
            }
            entries
        };
        ensure!(
            journals.len() <= MAX_JOURNAL_ROWS,
            "archive journal exceeds bounded recovery limit"
        );
        for journal in journals {
            let final_path = journal_final_path(&journal)?;
            if path_exists(&final_path)? {
                let report = verify_archive(&final_path).with_context(|| {
                    format!("recover published archive {}", final_path.display())
                })?;
                ensure!(
                    report.get("manifest") == Some(&journal.manifest),
                    "published archive conflicts with recovery journal"
                );
                if path_exists(&journal.staging_path)? {
                    remove_regular_file(&journal.staging_path)?;
                }
                self.finish_journal(&journal, &report)?;
                self.recovery_messages
                    .push(format!("recovered published {}", journal.event_id));
            } else if path_exists(&journal.staging_path)? {
                match verify_archive(&journal.staging_path) {
                    Ok(report) if report.get("manifest") == Some(&journal.manifest) => {
                        publish_no_replace(&journal.staging_path, &final_path)?;
                        remove_regular_file(&journal.staging_path)?;
                        self.finish_journal(&journal, &report)?;
                        self.recovery_messages
                            .push(format!("recovered staged {}", journal.event_id));
                    }
                    _ => {
                        remove_regular_file(&journal.staging_path)?;
                        self.connection.execute(
                            "DELETE FROM archive_journal WHERE event_id=?1",
                            [&journal.event_id],
                        )?;
                        self.recovery_messages.push(format!(
                            "discarded incomplete staging for {}; cursor unchanged",
                            journal.event_id
                        ));
                    }
                }
            } else {
                self.connection.execute(
                    "DELETE FROM archive_journal WHERE event_id=?1",
                    [&journal.event_id],
                )?;
                self.recovery_messages.push(format!(
                    "requeued unwritten {}; cursor unchanged",
                    journal.event_id
                ));
            }
        }
        self.recovery_messages.truncate(32);
        Ok(())
    }
}

fn read_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArchiveRecord> {
    Ok(ArchiveRecord {
        event_id: row.get(0)?,
        target_ms: row.get::<_, i64>(1)? as u64,
        relative_path: row.get(2)?,
        sha256: row.get(3)?,
        bytes: row.get::<_, i64>(4)? as u64,
        capture_status: row.get(5)?,
        transfer_state: row.get(6)?,
        remote_path: row.get(7)?,
    })
}

fn read_journal(row: &rusqlite::Row<'_>) -> Result<Journal> {
    Ok(Journal {
        event_id: row.get(0)?,
        target_ms: u64::try_from(row.get::<_, i64>(1)?)?,
        spool_dir: PathBuf::from(row.get::<_, String>(2)?),
        relative_path: row.get(3)?,
        staging_path: PathBuf::from(row.get::<_, String>(4)?),
        manifest: serde_json::from_str(&row.get::<_, String>(5)?)?,
        cursors: serde_json::from_str(&row.get::<_, String>(6)?)?,
    })
}

fn insert_decision(tx: &Transaction<'_>, target_ms: u64, kind: &str, details: &str) -> Result<()> {
    let seen: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM decisions WHERE target_ms BETWEEN ?1 AND ?2)",
        params![
            sql_ms(target_ms.saturating_sub(25))?,
            sql_ms(target_ms.saturating_add(25))?
        ],
        |row| row.get(0),
    )?;
    if !seen {
        tx.execute("INSERT OR IGNORE INTO decisions(target_ms,kind,details_json,created_at_ms) VALUES (?1,?2,?3,?4)",
            params![sql_ms(target_ms)?,kind,details,now_ms()?])?;
    }
    let newest: i64 = tx.query_row(
        "SELECT COALESCE(MAX(decision_seq),0) FROM decisions",
        [],
        |row| row.get(0),
    )?;
    tx.execute(
        "DELETE FROM decisions WHERE decision_seq<=?1",
        [newest.saturating_sub(DECISION_LIMIT)],
    )?;
    tx.execute(
        "DELETE FROM decisions WHERE created_at_ms<?1",
        [now_ms()?.saturating_sub(DECISION_MAX_AGE_MS)],
    )?;
    Ok(())
}

fn stream_id(value: &str) -> Result<(u64, u64)> {
    let (ms, sub) = value
        .split_once('-')
        .ok_or_else(|| anyhow!("invalid Redis stream ID"))?;
    Ok((ms.parse()?, sub.parse()?))
}

fn write_cursors(tx: &Transaction<'_>, cursors: &BTreeMap<String, String>) -> Result<()> {
    for (key, value) in cursors {
        ensure!(
            !key.is_empty() && key.len() <= 4096,
            "invalid cursor source identity"
        );
        let incoming = stream_id(value)?;
        let old: Option<String> = tx
            .query_row(
                "SELECT stream_id FROM cursors WHERE source_key=?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        if old
            .as_deref()
            .map(stream_id)
            .transpose()?
            .is_none_or(|prior| incoming > prior)
        {
            tx.execute(
                "INSERT INTO cursors(source_key,stream_id) VALUES (?1,?2)
                ON CONFLICT(source_key) DO UPDATE SET stream_id=excluded.stream_id",
                params![key, value],
            )?;
        }
    }
    Ok(())
}

fn sql_ms(value: u64) -> Result<i64> {
    Ok(i64::try_from(value).context("timestamp exceeds SQLite integer range")?)
}
fn now_ms() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}
fn nonce() -> Result<u128> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos())
}
fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

fn checked_relative(value: &str) -> Result<&Path> {
    ensure!(
        !value.is_empty() && value.len() <= 1024 && !value.contains('\\') && !value.contains('\0'),
        "invalid archive path"
    );
    let path = Path::new(value);
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_))),
        "unsafe archive path {value:?}"
    );
    ensure!(
        value
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".."),
        "noncanonical archive path {value:?}"
    );
    ensure!(path.to_str() == Some(value), "archive path is not UTF-8");
    Ok(path)
}

fn payload_path(value: &str, directory: &str) -> Result<()> {
    checked_relative(value)?;
    ensure!(
        value.len() < 100,
        "payload path exceeds portable tar name limit"
    );
    ensure!(
        value
            .split_once('/')
            .is_some_and(|(parent, _)| parent == directory)
            && value.ends_with(".bin"),
        "payload must be a {directory}/*.bin path"
    );
    Ok(())
}

fn ensure_directories(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut current = root.to_owned();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            bail!("unsafe destination directory");
        };
        let next = current.join(part);
        match fs::symlink_metadata(&next) {
            Ok(metadata) => ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "destination contains a non-directory or symlink"
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&next)?;
                sync_directory(&next)?;
                sync_directory(&current)?;
            }
            Err(error) => return Err(error.into()),
        }
        current = next;
    }
    Ok(current)
}

fn path_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn regular_file(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "expected regular file {}",
        path.display()
    );
    Ok(metadata)
}

fn remove_regular_file(path: &Path) -> Result<()> {
    regular_file(path)?;
    fs::remove_file(path)?;
    sync_directory(path.parent().ok_or_else(|| anyhow!("file has no parent"))?)
}

fn publish_no_replace(staging: &Path, final_path: &Path) -> Result<()> {
    regular_file(staging)?;
    // Creating the final name is atomic and cannot replace existing content.
    fs::hard_link(staging, final_path)
        .with_context(|| format!("publish immutable archive {}", final_path.display()))?;
    sync_directory(
        final_path
            .parent()
            .ok_or_else(|| anyhow!("archive has no parent"))?,
    )
}

pub(crate) fn archive_relative_path(target_ms: u64) -> Result<String> {
    let date = time::OffsetDateTime::from_unix_timestamp(sql_ms(target_ms / 1000)?)?;
    Ok(format!(
        "{:04}/{:02}/{:02}/spill_{target_ms}.tar.zst",
        date.year(),
        u8::from(date.month()),
        date.day()
    ))
}

fn journal_final_path(journal: &Journal) -> Result<PathBuf> {
    ensure!(
        journal.spool_dir.is_absolute() && journal.staging_path.is_absolute(),
        "journal paths must be absolute"
    );
    ensure!(
        journal.relative_path == archive_relative_path(journal.target_ms)?,
        "journal archive path conflicts with event timestamp"
    );
    let final_path = journal
        .spool_dir
        .join(checked_relative(&journal.relative_path)?);
    ensure!(
        journal.staging_path.parent() == final_path.parent(),
        "journal staging must share archive directory"
    );
    let filename = journal
        .staging_path
        .file_name()
        .and_then(|part| part.to_str())
        .unwrap_or("");
    ensure!(
        filename.starts_with(&format!(".{}.", journal.event_id))
            && filename.ends_with(".tar.zst.tmp"),
        "invalid journal staging filename"
    );
    let parent = Path::new(&journal.relative_path).parent().unwrap();
    ensure_directories(&journal.spool_dir, parent)?;
    Ok(final_path)
}

fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn checksum_text(value: &Value, field: &str) -> Result<String> {
    let text = value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing {field}"))?;
    ensure!(
        text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid {field}"
    );
    Ok(text.to_ascii_lowercase())
}

fn source_identity(row: &Value) -> Result<(String, String)> {
    let board = row
        .get("bpm_ip")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("stream has no bpm_ip"))?;
    let key = row
        .get("stream_key")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("stream has no stream_key"))?;
    ensure!(
        !board.is_empty() && key.ends_with(":POSITION_RAW_R"),
        "archive must contain native position sources only"
    );
    let plane = row.get("plane").and_then(Value::as_str).unwrap_or("");
    ensure!(matches!(plane, "H" | "V"), "source has invalid plane");
    let channel = key.rsplit(':').nth(1).unwrap_or("");
    ensure!(
        channel.starts_with(if plane == "H" { "HP" } else { "VP" }),
        "source plane conflicts with channel"
    );
    Ok((board.to_owned(), key.to_owned()))
}

fn validate_beam_evidence(manifest: &Value, streams: &[Value]) -> Result<()> {
    let evidence = &manifest["beam_evidence"];
    let version = evidence["gate_version"].as_str().unwrap_or("");
    ensure!(
        !version.is_empty()
            && version.len() <= 128
            && version.as_bytes()[0].is_ascii_alphanumeric()
            && version.bytes().all(|byte| byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || b"._-".contains(&byte)),
        "beam evidence has no gate version"
    );
    let start = evidence["window_start"]
        .as_u64()
        .ok_or_else(|| anyhow!("beam evidence lacks window start"))?;
    let end = evidence["window_end"]
        .as_u64()
        .ok_or_else(|| anyhow!("beam evidence lacks window end"))?;
    ensure!(
        start.checked_add(512) == Some(end) && end <= 50_000,
        "beam evidence window is not a qualified 512-turn window"
    );
    let supported = evidence["joint_supported_turns"]
        .as_u64()
        .ok_or_else(|| anyhow!("beam evidence lacks joint support"))?;
    ensure!(
        (487..=512).contains(&supported),
        "beam evidence has insufficient joint support"
    );
    let channels = evidence["channels"]
        .as_array()
        .ok_or_else(|| anyhow!("beam evidence lacks channels"))?;
    let digitizers = evidence["digitizers"]
        .as_array()
        .ok_or_else(|| anyhow!("beam evidence lacks digitizers"))?;
    let houses = evidence["houses"]
        .as_array()
        .ok_or_else(|| anyhow!("beam evidence lacks houses"))?;
    let thresholds = evidence["thresholds"]
        .as_object()
        .ok_or_else(|| anyhow!("beam evidence lacks thresholds"))?;
    ensure!(
        (3..=6).contains(&digitizers.len())
            && houses.len() == digitizers.len()
            && channels.len() == digitizers.len() * 2
            && thresholds.len() == channels.len(),
        "beam evidence pair inventory is inconsistent"
    );
    let mut seen_channels = BTreeSet::new();
    let mut seen_boards = BTreeSet::new();
    let mut seen_houses = BTreeSet::new();
    let mut physical_boards = BTreeSet::new();
    let mut by_id = BTreeMap::new();
    for row in streams {
        let id = row["source_id"]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("captured source_id is missing"))?;
        ensure!(
            by_id.insert(id, row).is_none(),
            "duplicate captured source_id"
        );
        ensure!(
            row["digitizer"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
                && row["house"].as_str().is_some_and(|value| !value.is_empty()),
            "captured source location is missing"
        );
    }
    for (pair, digitizer) in digitizers.iter().enumerate() {
        let digitizer = digitizer
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("invalid evidence digitizer"))?;
        let house = houses[pair]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("invalid evidence house"))?;
        ensure!(
            seen_boards.insert(digitizer) && seen_houses.insert(house),
            "beam evidence digitizers and houses must be distinct"
        );
        let mut physical_board = None;
        for (offset, plane) in ["H", "V"].into_iter().enumerate() {
            let channel = channels[pair * 2 + offset]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("invalid evidence channel"))?;
            ensure!(
                seen_channels.insert(channel),
                "duplicate beam evidence channel"
            );
            let threshold = thresholds
                .get(channel)
                .and_then(Value::as_f64)
                .ok_or_else(|| anyhow!("missing evidence threshold"))?;
            ensure!(
                threshold.is_finite() && threshold >= 0.0,
                "invalid evidence threshold"
            );
            let row = *by_id
                .get(channel)
                .ok_or_else(|| anyhow!("beam evidence channel is not a captured position"))?;
            let board = row["bpm_ip"]
                .as_str()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| anyhow!("supporting board IP missing"))?;
            if let Some(prior) = physical_board {
                ensure!(
                    prior == board,
                    "beam evidence H/V pair spans physical boards"
                );
            }
            physical_board = Some(board);
            ensure!(
                row["plane"].as_str() == Some(plane)
                    && row["digitizer"].as_str() == Some(digitizer)
                    && row["house"].as_str() == Some(house),
                "beam evidence H/V pair does not match captured source metadata"
            );
            ensure!(
                row["sample_count"]
                    .as_u64()
                    .is_some_and(|samples| samples >= end),
                "supporting position does not cover the beam window"
            );
        }
        ensure!(
            physical_boards.insert(physical_board.unwrap()),
            "beam evidence repeats a physical board"
        );
    }
    Ok(())
}

fn rows_by_source_id<'a>(manifest: &'a Value, name: &str) -> Result<BTreeMap<&'a str, &'a Value>> {
    let rows = manifest[name]
        .as_array()
        .with_context(|| format!("missing {name}"))?;
    ensure!(
        (1..=SOURCE_COUNT).contains(&rows.len()),
        "invalid {name} length"
    );
    let mut by_id = BTreeMap::new();
    for row in rows {
        let id = row["source_id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .with_context(|| format!("invalid {name} source ID"))?;
        ensure!(
            by_id.insert(id, row).is_none(),
            "duplicate {name} source ID"
        );
    }
    Ok(by_id)
}

fn recorded_mode(value: &Value) -> Result<ModeEvidence> {
    ensure!(
        value["qualified"] == true
            && value["samples"]
                .as_array()
                .is_some_and(|s| (1..=MODE_HISTORY_LIMIT + 1).contains(&s.len())),
        "missing or oversized zero-mode history"
    );
    Ok(ModeEvidence::deserialize(value)?)
}

/// Check the policy used at acquisition, including the entire waveform even
/// when only a thousand threshold decisions will be used for replay.
fn validate_early_modes(manifest: &Value, streams: &[Value]) -> Result<()> {
    let mode = &manifest["mode_evidence"];
    ensure!(
        mode["qualified"] == true
            && mode["digitizer_stream_key"] == MODE_KEY
            && mode["global_source"]["stream_key"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && mode["global_source"]["endpoint"]
                .as_str()
                .is_some_and(|s| s.starts_with("redis://") && s.len() > 8),
        "early intensity evidence lacks acquisition mode sources"
    );
    let policy = ArchivePolicy {
        mode_guard_ms: mode["mode_guard_ms"]
            .as_u64()
            .context("missing mode guard")?,
        mode_max_gap_ms: mode["mode_max_gap_ms"]
            .as_u64()
            .context("missing mode poll limit")?,
        turn_period_us: mode["turn_period_us"]
            .as_f64()
            .context("missing mode turn period")?,
        ..ArchivePolicy::default()
    };
    policy.validate()?;
    let start = mode["interval_start_ms"]
        .as_u64()
        .context("missing mode start")?;
    let end = mode["interval_end_ms"]
        .as_u64()
        .context("missing mode end")?;
    let target = manifest["target_ms"]
        .as_u64()
        .context("missing archive target")?;
    let tolerance = manifest
        .get("same_spill_tolerance_ms")
        .map(|v| v.as_u64().context("invalid event tolerance"))
        .transpose()?
        .unwrap_or(25);
    ensure!(tolerance <= 25, "invalid event tolerance");
    let (mut earliest, mut latest, mut longest) = (u64::MAX, 0, 0);
    let mut digitizers = BTreeSet::new();
    for row in streams {
        let (ms, _) = stream_id(
            row["stream_id"]
                .as_str()
                .context("missing position stream ID")?,
        )?;
        ensure!(
            ms.abs_diff(target) <= tolerance,
            "early intensity source outside event"
        );
        let samples = row["sample_count"]
            .as_u64()
            .context("missing position sample count")?;
        ensure!(
            (512..=250_000).contains(&samples),
            "invalid early intensity sample count"
        );
        earliest = earliest.min(ms);
        latest = latest.max(ms);
        longest = longest.max(samples as usize);
        digitizers.insert(row["digitizer"].as_str().context("missing digitizer")?);
    }
    let required = waveform_mode_interval(earliest, latest, longest, &policy);
    ensure!(
        start <= required.0 && end >= required.1,
        "mode interval omits acquisition data"
    );
    let global = recorded_mode(&mode["global"])?;
    ensure!(
        qualify_state_history(&global.samples, start, end).qualified,
        "early intensity evidence lacks zero global mode"
    );
    let boards = mode["digitizers"]
        .as_object()
        .context("missing board mode histories")?;
    ensure!(boards.len() <= 30, "too many board mode histories");
    for board in digitizers {
        let history = recorded_mode(boards.get(board).context("missing board mode")?)?;
        ensure!(
            qualify_periodic_history(&history.samples, start, end, policy.mode_max_gap_ms)
                .qualified,
            "early intensity evidence lacks zero acquisition mode on {board}"
        );
    }
    Ok(())
}

/// Check the mask against both sides of the original acquisition. The raw
/// intensity digest is attested by the verified manifest and can also be
/// checked against retained Redis data when that data still exists.
fn validate_early_source(
    id: &str,
    support: &SourceIntensitySupport,
    position: &Value,
    inventory: &Value,
    partner: &Value,
) -> Result<()> {
    let endpoint = position["source_endpoint"]
        .as_str()
        .context("missing position endpoint")?;
    let plane = match id.get(..2) {
        Some("HP") => "H",
        Some("VP") => "V",
        _ => bail!("invalid native BPM ID for early intensity evidence"),
    };
    ensure!(
        id.len() == 5
            && id.as_bytes()[2..].iter().all(u8::is_ascii_digit)
            && position["plane"] == plane
            && endpoint.starts_with("redis://")
            && endpoint.len() > 8
            && [
                "stream_key",
                "digitizer",
                "bpm_ip",
                "house",
                "plane",
                "source_endpoint"
            ]
            .iter()
            .all(|field| inventory[*field] == position[*field])
            && position["stream_key"] == format!("{{BPM}}:{id}:POSITION_RAW_R")
            && partner["stream_key"] == format!("{{BPM}}:{id}:INTENSITY_RAW_R")
            && partner["source_endpoint"] == endpoint
            && partner["digitizer"] == position["digitizer"],
        "early intensity source, key or endpoint mismatch for {id}"
    );
    let stream_id = support.intensity_stream_id();
    let samples = position["sample_count"]
        .as_u64()
        .context("missing position sample count")?;
    let prefix = partner["qualified_prefix_samples"]
        .as_u64()
        .context("missing gate prefix length")?;
    ensure!(
        support.turn_count() as u64 == samples.min(EARLY_INTENSITY_TURNS as u64)
            && support.threshold()
                == partner["beam_threshold"]
                    .as_f64()
                    .context("missing raw intensity threshold")?
            && partner["paired_by_exact_id"] == true
            && partner["qualified_for_gate"] == true
            && position["stream_id"] == stream_id
            && partner["position_stream_id"] == stream_id
            && partner["stream_id"] == stream_id
            && partner["sample_count"] == samples
            && partner["payload_bytes"].as_u64() == samples.checked_mul(4)
            && partner["payload_bytes"] == position["payload_bytes"]
            && (512..=samples.min(50_000)).contains(&prefix),
        "early intensity identity, threshold or length disagrees with raw partner for {id}"
    );
    checksum_text(partner, "checksum_sha256")?;
    ensure!(
        (0..support.turn_count().min(prefix as usize))
            .all(|turn| support.turn_supported(turn).is_some()),
        "nonfinite intensity inside qualified gate prefix for {id}"
    );
    Ok(())
}

fn validate_early_witnesses(
    gate: &Value,
    sources: &BTreeMap<String, SourceIntensitySupport>,
    partners: &BTreeMap<&str, &Value>,
) -> Result<()> {
    // The fixed admission gate may extend past turn 1000. Only the measured
    // intersection constrains its count; it supplies no bits outside the masks.
    let start = gate["window_start"]
        .as_u64()
        .context("missing gate start")? as usize;
    let end = start + 512; // validate_beam_evidence bounded this interval to 50000.
    let mut witnesses = Vec::new();
    for id in gate["channels"]
        .as_array()
        .context("missing beam witnesses")?
    {
        let id = id.as_str().context("invalid beam witness")?;
        let proof = sources.get(id).context("missing beam witness mask")?;
        ensure!(
            Some(proof.threshold()) == gate["thresholds"][id].as_f64()
                && partners[id]["qualified_prefix_samples"]
                    .as_u64()
                    .is_some_and(|n| n >= end as u64),
            "beam witness threshold or measured prefix mismatch"
        );
        witnesses.push(proof);
    }
    let (mut lower, mut upper) = (0, 512);
    for turn in start..end.min(EARLY_INTENSITY_TURNS) {
        if witnesses
            .iter()
            .any(|s| s.turn_supported(turn) == Some(false))
        {
            upper -= 1;
        } else if witnesses
            .iter()
            .all(|s| s.turn_supported(turn) == Some(true))
        {
            lower += 1;
        }
    }
    let joint = gate["joint_supported_turns"]
        .as_u64()
        .context("missing joint support")?;
    ensure!(
        (lower..=upper).contains(&joint),
        "early intensity masks contradict fixed beam gate"
    );
    Ok(())
}

/// Read the optional evidence from a checksum-verified position manifest.
/// Historical archives have no field and yield None. A present extension
/// must be complete and agree with the acquisition records before use.
pub fn early_intensity_evidence(manifest: &Value) -> Result<Option<EarlyIntensityEvidence>> {
    let Some(extension) = manifest.get("early_intensity_evidence") else {
        return Ok(None);
    };
    ensure!(
        manifest["artifact_type"] == "tbt-monitor.captured-spill"
            && matches!(manifest["schema_version"].as_u64(), Some(1 | 2))
            && manifest["synthetic"] == false
            && manifest["beam_evidence"]["passed"] == true
            && manifest["beam_evidence"]["gate_version"] == GATE_VERSION,
        "unqualified early intensity archive"
    );
    ensure!(
        extension["version"] == EARLY_INTENSITY_VERSION
            && extension.as_object().is_some_and(|v| v.len() == 2),
        "unsupported early intensity evidence"
    );
    let rows = extension["sources"]
        .as_object()
        .context("missing early intensity sources")?;
    let captured = rows_by_source_id(manifest, "streams")?;
    let inventory = rows_by_source_id(manifest, "stream_inventory")?;
    let partners = rows_by_source_id(manifest, "source_provenance")?;
    ensure!(
        rows.len() == captured.len() && inventory.len() == SOURCE_COUNT,
        "incomplete early intensity source inventory"
    );
    let streams = manifest["streams"]
        .as_array()
        .context("missing captured streams")?;
    validate_beam_evidence(manifest, streams)?;
    validate_early_modes(manifest, streams)?;
    let mut supports = BTreeMap::new();
    for (id, row) in rows {
        let proof = SourceIntensitySupport::from_archive(row)?;
        validate_early_source(
            id,
            &proof,
            captured
                .get(id.as_str())
                .context("unknown early intensity source")?,
            inventory
                .get(id.as_str())
                .context("unknown early intensity inventory source")?,
            partners
                .get(id.as_str())
                .context("missing raw intensity partner")?,
        )?;
        supports.insert(id.clone(), proof);
    }
    validate_early_witnesses(&manifest["beam_evidence"], &supports, &partners)?;
    Ok(Some(
        EarlyIntensityEvidence::from_sources(supports)
            .context("invalid early intensity source set")?,
    ))
}

fn validate_intensity_prefixes(
    manifest: &Value,
    early: &EarlyIntensityEvidence,
) -> Result<BTreeMap<String, ExpectedPayload>> {
    ensure!(
        manifest["intensity_prefix_turns"] == EARLY_INTENSITY_TURNS,
        "invalid archived intensity prefix size"
    );
    let inventory = rows_by_source_id(manifest, "stream_inventory")?;
    let captured = rows_by_source_id(manifest, "streams")?;
    let partners = rows_by_source_id(manifest, "source_provenance")?;
    let prefixes = rows_by_source_id(manifest, "intensity_prefixes")?;
    ensure!(
        prefixes.keys().eq(inventory.keys()),
        "intensity prefixes must describe all configured sources"
    );
    let mut payloads = BTreeMap::new();
    for (id, row) in prefixes {
        let position = captured.get(id).copied();
        let status = row["status"]
            .as_str()
            .context("missing intensity prefix status")?;
        if matches!(status, "missing" | "invalid") {
            ensure!(
                row.as_object().is_some_and(|record| record.len() == 3)
                    && row["reason"]
                        .as_str()
                        .is_some_and(|reason| !reason.is_empty() && reason.len() <= 160),
                "invalid unavailable intensity prefix row for {id}"
            );
            if let Some(position) = position {
                let stream_id = position["stream_id"]
                    .as_str()
                    .context("missing position ID")?;
                let support = early
                    .recorded_source(id, stream_id)
                    .context("missing early intensity mask")?;
                ensure!(
                    status == "invalid"
                        && row["reason"] == "nonfinite_intensity_in_archive_prefix"
                        && (0..support.turn_count())
                            .any(|turn| support.turn_supported(turn).is_none()),
                    "unavailable prefix conflicts with captured intensity evidence for {id}"
                );
            }
            continue;
        }
        let position = position.context("intensity prefix has no captured position")?;
        let partner = partners
            .get(id)
            .context("intensity prefix has no raw partner")?;
        let stream_id = position["stream_id"]
            .as_str()
            .context("missing position ID")?;
        let support = early
            .recorded_source(id, stream_id)
            .context("missing early intensity mask")?;
        ensure!(
            row["position_stream_id"] == stream_id
                && row["intensity_stream_id"] == stream_id
                && row["stream_key"] == partner["stream_key"]
                && row["beam_threshold"].as_f64() == Some(support.threshold()),
            "intensity prefix source, Redis ID or threshold conflicts with its raw partner for {id}"
        );
        let samples = support.turn_count() as u64;
        let bytes = samples * 4;
        let short = support.turn_count() < EARLY_INTENSITY_TURNS;
        ensure!(
            row["sample_start"].as_u64() == Some(0)
                && row["sample_end_exclusive"].as_u64() == Some(samples)
                && row["sample_count"].as_u64() == Some(samples)
                && row["payload_bytes"].as_u64() == Some(bytes)
                && if short {
                    status == "short" && row["reason"] == "fewer_than_requested_samples"
                } else {
                    status == "retained" && row.get("reason").is_none()
                },
            "invalid intensity prefix bounds or status for {id}"
        );
        let path = row["payload_file"]
            .as_str()
            .context("missing intensity payload_file")?;
        payload_path(path, INTENSITY_PREFIX_DIR)?;
        let sha256 = checksum_text(row, "checksum_sha256")?;
        let source_sha256 = checksum_text(row, "source_checksum_sha256")?;
        ensure!(
            source_sha256 == checksum_text(partner, "checksum_sha256")?
                && (position["sample_count"].as_u64() != Some(samples) || sha256 == source_sha256),
            "intensity prefix checksum conflicts with its raw partner for {id}"
        );
        let expected = ExpectedPayload {
            bytes,
            samples,
            sha256,
            fnv1a64: None,
            source: source_identity(position)?,
            stream_id: stream_id.to_owned(),
            intensity: Some(ExpectedIntensityPrefix {
                source_sha256,
                support: support.clone(),
            }),
        };
        ensure!(
            payloads.insert(path.to_owned(), expected).is_none(),
            "duplicate intensity payload"
        );
    }
    Ok(payloads)
}

fn validate_intensity_values(expected: &ExpectedPayload, bytes: &[u8]) -> Result<()> {
    if let Some(intensity) = &expected.intensity {
        ensure!(
            bytes.chunks_exact(4).enumerate().all(|(turn, sample)| {
                let value = f32::from_le_bytes(sample.try_into().expect("four-byte chunk"));
                value.is_finite()
                    && intensity.support.turn_supported(turn)
                        == Some(f64::from(value) > intensity.support.threshold())
            }),
            "intensity prefix values conflict with threshold mask"
        );
    }
    Ok(())
}

fn manifest_info(manifest: &Value) -> Result<ManifestInfo> {
    ensure!(
        manifest.get("artifact_type").and_then(Value::as_str) == Some("tbt-monitor.captured-spill"),
        "unsupported capture artifact type"
    );
    ensure!(
        manifest.get("synthetic").and_then(Value::as_bool) == Some(false),
        "synthetic status must be explicitly false"
    );
    ensure!(
        manifest
            .pointer("/beam_evidence/passed")
            .and_then(Value::as_bool)
            == Some(true),
        "archive requires confirmed beam evidence"
    );
    let target_ms = manifest
        .get("target_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("manifest has no target_ms"))?;
    sql_ms(target_ms)?;
    let status = manifest
        .pointer("/capture_diagnostics/status")
        .and_then(Value::as_str)
        .unwrap_or("");
    ensure!(
        matches!(status, "Complete" | "Partial"),
        "capture status must be Complete or Partial"
    );
    let inventory_rows = manifest
        .get("stream_inventory")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("missing stream_inventory"))?;
    ensure!(
        inventory_rows.len() == 120,
        "source inventory must contain all 120 position streams"
    );
    let mut inventory = BTreeSet::new();
    let mut boards = BTreeMap::<String, usize>::new();
    let mut horizontal = 0;
    for row in inventory_rows {
        let source = source_identity(row)?;
        ensure!(
            inventory.insert(source.clone()),
            "duplicate inventory source"
        );
        *boards.entry(source.0).or_default() += 1;
        horizontal += usize::from(row["plane"] == "H");
    }
    ensure!(
        boards.len() == 30 && boards.values().all(|count| *count == 4) && horizontal == 60,
        "inventory must describe 30 boards and 60 H plus 60 V streams"
    );
    ensure!(
        manifest.get("requested_streams").and_then(Value::as_u64) == Some(120),
        "requested_streams must be 120"
    );
    let streams = manifest
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("missing captured streams"))?;
    ensure!(
        !streams.is_empty() && streams.len() <= 120,
        "capture must contain 1..120 valid position payloads"
    );
    if status == "Complete" {
        ensure!(
            streams.len() == 120,
            "Complete capture lacks configured streams"
        );
    }
    ensure!(
        manifest.get("captured_streams").and_then(Value::as_u64) == Some(streams.len() as u64),
        "captured_streams differs from stream records"
    );
    let tolerance = match manifest.get("same_spill_tolerance_ms") {
        Some(value) => value
            .as_u64()
            .ok_or_else(|| anyhow!("invalid same-spill tolerance"))?,
        None => 25,
    };
    ensure!(
        tolerance <= 25,
        "same-spill tolerance exceeds qualified limit"
    );
    let early = early_intensity_evidence(manifest)?;
    if early.is_none() {
        validate_beam_evidence(manifest, streams)?;
    }
    let mut payloads = BTreeMap::new();
    let mut seen_sources = BTreeSet::new();
    let mut raw_bytes: u64 = 0;
    for row in streams {
        let source = source_identity(row)?;
        ensure!(
            inventory.contains(&source) && seen_sources.insert(source.clone()),
            "captured source is unknown or duplicated"
        );
        let path = row
            .get("payload_file")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("captured source has no payload_file"))?;
        payload_path(path, POSITION_PAYLOAD_DIR)?;
        let bytes = row
            .get("payload_bytes")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("missing payload_bytes"))?;
        let samples = row
            .get("sample_count")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("missing sample_count"))?;
        ensure!(
            bytes > 0 && samples.checked_mul(4) == Some(bytes),
            "payload size/sample count mismatch"
        );
        raw_bytes = raw_bytes
            .checked_add(bytes)
            .ok_or_else(|| anyhow!("payload byte count overflow"))?;
        ensure!(
            raw_bytes <= MAX_RAW_BYTES,
            "archive raw payload budget exceeded"
        );
        let id = row
            .get("stream_id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing captured stream ID"))?;
        let (stream_ms, _) = stream_id(id)?;
        ensure!(
            stream_ms.abs_diff(target_ms) <= tolerance,
            "captured payload is outside same-event tolerance"
        );
        if let Some(recorded_ms) = row.get("stream_ms").and_then(Value::as_u64) {
            ensure!(
                recorded_ms == stream_ms,
                "stream_ms conflicts with Redis ID"
            );
        }
        let fnv1a64 = row
            .get("checksum_fnv1a64")
            .map(|value| -> Result<String> {
                let text = value
                    .as_str()
                    .ok_or_else(|| anyhow!("invalid FNV1a64 checksum"))?;
                ensure!(
                    text.len() == 16 && text.bytes().all(|byte| byte.is_ascii_hexdigit()),
                    "invalid FNV1a64 checksum"
                );
                Ok(text.to_ascii_lowercase())
            })
            .transpose()?;
        let expected = ExpectedPayload {
            bytes,
            samples,
            sha256: checksum_text(row, "checksum_sha256")?,
            fnv1a64,
            source,
            stream_id: id.to_owned(),
            intensity: None,
        };
        ensure!(
            payloads.insert(path.to_owned(), expected).is_none(),
            "payload file is referenced more than once"
        );
    }
    match manifest.get("schema_version").map(Value::as_u64) {
        None | Some(Some(1)) => ensure!(
            manifest.get("intensity_prefixes").is_none()
                && manifest.get("intensity_prefix_turns").is_none(),
            "legacy archive declares intensity prefix data"
        ),
        Some(Some(2)) => {
            let intensity = validate_intensity_prefixes(
                manifest,
                early
                    .as_ref()
                    .context("numeric intensity archive requires paired masks")?,
            )?;
            raw_bytes += intensity.values().map(|payload| payload.bytes).sum::<u64>();
            ensure!(
                raw_bytes <= MAX_RAW_BYTES,
                "archive raw payload budget exceeded"
            );
            payloads.extend(intensity);
        }
        _ => bail!("unsupported archive schema version"),
    }
    let manifest_size = serde_json::to_vec(manifest)?.len() as u64;
    ensure!(
        manifest_size <= MAX_MANIFEST_BYTES,
        "manifest exceeds byte limit"
    );
    let padded = |bytes: u64| bytes.div_ceil(512) * 512;
    let tar_size = 1024
        + 512
        + padded(manifest_size)
        + payloads
            .values()
            .map(|item| 512 + padded(item.bytes))
            .sum::<u64>();
    ensure!(
        tar_size <= MAX_DECODED_BYTES,
        "total decoded archive exceeds byte budget"
    );
    Ok(ManifestInfo {
        target_ms,
        capture_status: status.to_owned(),
        inventory,
        payloads,
        raw_bytes,
        captured_streams: streams.len(),
    })
}

fn validate_payloads(info: &ManifestInfo, payloads: &[Payload]) -> Result<()> {
    ensure!(
        payloads.len() == info.payloads.len(),
        "payload count differs from manifest"
    );
    let mut seen = BTreeSet::new();
    for payload in payloads {
        ensure!(seen.insert(&payload.path), "duplicate payload path");
        let expected = info
            .payloads
            .get(&payload.path)
            .ok_or_else(|| anyhow!("payload absent from manifest"))?;
        ensure!(
            payload.bytes.len() as u64 == expected.bytes
                && hex_digest(&payload.bytes) == expected.sha256,
            "payload bytes conflict with manifest"
        );
        if let Some(fnv) = &expected.fnv1a64 {
            ensure!(
                fnv_bytes(&payload.bytes) == *fnv,
                "payload FNV1a64 checksum mismatch"
            );
        }
        validate_intensity_values(expected, &payload.bytes)?;
    }
    Ok(())
}

fn fnv_bytes(bytes: &[u8]) -> String {
    let mut state = 0xcbf29ce484222325u64;
    for byte in bytes {
        state = (state ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
    }
    format!("{state:016x}")
}

fn append_tar<W: Write>(
    archive: &mut tar::Builder<W>,
    path: &str,
    bytes: &[u8],
    target_ms: u64,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o640);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(target_ms / 1000);
    header.set_cksum();
    archive.append_data(&mut header, path, bytes)?;
    Ok(())
}

fn write_archive(
    path: &Path,
    manifest: &Value,
    payloads: &[Payload],
    target_ms: u64,
) -> Result<()> {
    let manifest_bytes = serde_json::to_vec(manifest)?;
    ensure!(
        manifest_bytes.len() as u64 <= MAX_MANIFEST_BYTES,
        "manifest exceeds byte limit"
    );
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let encoder = zstd::stream::write::Encoder::new(file, 3)?;
    let mut builder = tar::Builder::new(encoder);
    append_tar(&mut builder, "manifest.json", &manifest_bytes, target_ms)?;
    let mut ordered: Vec<_> = payloads.iter().collect();
    ordered.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    for payload in ordered {
        append_tar(&mut builder, &payload.path, &payload.bytes, target_ms)?;
    }
    builder.finish()?;
    let file = builder.into_inner()?.finish()?;
    file.sync_all()?;
    sync_directory(
        path.parent()
            .ok_or_else(|| anyhow!("archive staging has no parent"))?,
    )?;
    Ok(())
}

fn file_sha256(path: &Path) -> Result<String> {
    let mut reader = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let size = reader.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Verify archive structure and every raw payload before it can be exported or
/// acknowledged by an offloader. No archive entry is unpacked by this function.
pub fn verify_archive(path: &Path) -> Result<Value> {
    Ok(verify_archive_prefixes(path, 0)?.0)
}

/// Verify the whole archive with the same checks as the offloader, optionally
/// retaining a short byte prefix from each verified payload in memory.
pub(crate) fn verify_archive_prefixes(
    path: &Path,
    prefix_samples: usize,
) -> Result<(Value, BTreeMap<String, Vec<u8>>)> {
    ensure!(
        prefix_samples <= EARLY_INTENSITY_TURNS,
        "archive position prefix exceeds 1000 turns"
    );
    let prefix_bytes = 4 * prefix_samples;
    let mut prefixes = BTreeMap::new();
    let mut manifest_sha = String::new();
    let metadata = regular_file(path)?;
    ensure!(
        metadata.len() <= MAX_ARCHIVE_BYTES,
        "compressed archive exceeds byte budget"
    );
    let mut decoder = zstd::stream::read::Decoder::new(File::open(path)?)?;
    decoder.window_log_max(23)?;
    let mut archive = tar::Archive::new(DecodedLimit::new(decoder, MAX_DECODED_BYTES));
    let mut parsed: Option<(Value, ManifestInfo)> = None;
    let mut seen = BTreeSet::new();
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        let mut entry = entry?;
        ensure!(
            entry.header().entry_type().is_file(),
            "archive contains a link or non-regular entry"
        );
        let name =
            String::from_utf8(entry.path_bytes().into_owned()).context("non-UTF-8 archive path")?;
        checked_relative(&name)?;
        ensure!(seen.insert(name.clone()), "duplicate tar entry");
        if index == 0 {
            ensure!(
                name == "manifest.json",
                "manifest.json must be the first archive entry"
            );
            ensure!(
                entry.size() <= MAX_MANIFEST_BYTES,
                "archive manifest exceeds byte limit"
            );
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut bytes)?;
            manifest_sha = format!("{:x}", Sha256::digest(&bytes));
            let manifest: Value = serde_json::from_slice(&bytes)?;
            let info = manifest_info(&manifest)?;
            parsed = Some((manifest, info));
        } else {
            let info = &parsed
                .as_ref()
                .ok_or_else(|| anyhow!("archive has no manifest"))?
                .1;
            let expected = info
                .payloads
                .get(&name)
                .ok_or_else(|| anyhow!("unexpected archive payload {name}"))?;
            ensure!(
                entry.size() == expected.bytes,
                "archive payload length differs from manifest"
            );
            let mut sha = Sha256::new();
            let mut fnv = 0xcbf29ce484222325u64;
            let mut count = 0u64;
            let inspect_bytes = if expected.intensity.is_some() {
                expected.bytes as usize
            } else {
                prefix_bytes.min(expected.bytes as usize)
            };
            let mut prefix = Vec::with_capacity(inspect_bytes);
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let size = entry.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                sha.update(&buffer[..size]);
                if prefix.len() < inspect_bytes {
                    prefix.extend_from_slice(&buffer[..size.min(inspect_bytes - prefix.len())]);
                }
                if expected.fnv1a64.is_some() {
                    for byte in &buffer[..size] {
                        fnv = (fnv ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
                    }
                }
                count += size as u64;
            }
            ensure!(
                count == expected.bytes && format!("{:x}", sha.finalize()) == expected.sha256,
                "archive payload SHA256 mismatch"
            );
            validate_intensity_values(expected, &prefix)?;
            if prefix_bytes > 0 {
                prefix.truncate(prefix_bytes);
                prefixes.insert(name, prefix);
            }
            if let Some(expected_fnv) = &expected.fnv1a64 {
                ensure!(
                    format!("{fnv:016x}") == *expected_fnv,
                    "archive payload FNV1a64 mismatch"
                );
            }
        }
    }
    let (manifest, info) = parsed.ok_or_else(|| anyhow!("empty archive"))?;
    ensure!(
        seen.len() == info.payloads.len() + 1
            && info.payloads.keys().all(|path| seen.contains(path)),
        "archive is missing declared payloads"
    );
    // Reading to EOF also validates the zstd frame trailer and rejects a second
    // tar or nonzero data hidden after the first tar's end marker.
    let mut decoder = archive.into_inner();
    let mut buffer = [0u8; 64 * 1024];
    let mut trailing = 0u64;
    loop {
        let size = decoder.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        trailing += size as u64;
        ensure!(
            trailing <= 1024 * 1024 && buffer[..size].iter().all(|byte| *byte == 0),
            "unexpected data after tar terminator"
        );
    }
    Ok((
        json!({"valid":true,"sha256":file_sha256(path)?,"bytes":metadata.len(),
        "target_ms":info.target_ms,"capture_status":info.capture_status,
        "captured_streams":info.captured_streams,"requested_streams":info.inventory.len(),
        "raw_payload_bytes":info.raw_bytes,"manifest":manifest,"manifest_sha256":manifest_sha}),
        prefixes,
    ))
}

/// Export a verified archive to an ordinary native captured-spill directory.
/// An existing destination is always a conflict and is left unchanged.
pub fn export_archive(path: &Path, out_dir: &Path) -> Result<PathBuf> {
    let report = verify_archive(path)?;
    fs::create_dir_all(out_dir)?;
    let root = out_dir.canonicalize()?;
    let lock_path = root.join(".capture-export.lock");
    if let Ok(metadata) = fs::symlink_metadata(&lock_path) {
        ensure!(
            !metadata.file_type().is_symlink() && metadata.is_file(),
            "unsafe export lock"
        );
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    lock.try_lock_exclusive()
        .context("another export owns this output directory")?;
    let target = report["target_ms"].as_u64().unwrap();
    let destination = root.join(format!("spill_{target}"));
    ensure!(
        !path_exists(&destination)?,
        "export destination already exists"
    );
    let staging = root.join(format!(
        ".export_spill_{target}.{}.{}",
        std::process::id(),
        nonce()?
    ));
    fs::create_dir(&staging)?;
    let result = (|| -> Result<PathBuf> {
        let mut decoder = zstd::stream::read::Decoder::new(File::open(path)?)?;
        decoder.window_log_max(23)?;
        let mut archive = tar::Archive::new(DecodedLimit::new(decoder, MAX_DECODED_BYTES));
        for entry in archive.entries()?.raw(true) {
            let mut entry = entry?;
            ensure!(
                entry.header().entry_type().is_file(),
                "non-regular export entry"
            );
            let name = String::from_utf8(entry.path_bytes().into_owned())?;
            let relative = checked_relative(&name)?;
            if name != "manifest.json" {
                let (directory, _) = name
                    .split_once('/')
                    .context("export payload has no directory")?;
                ensure!(
                    matches!(directory, POSITION_PAYLOAD_DIR | INTENSITY_PREFIX_DIR),
                    "unsupported export directory"
                );
                payload_path(&name, directory)?;
            }
            let parent = relative.parent().unwrap_or_else(|| Path::new(""));
            let directory = ensure_directories(&staging, parent)?;
            let filename = relative
                .file_name()
                .ok_or_else(|| anyhow!("entry has no filename"))?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join(filename))?;
            io::copy(&mut entry, &mut file)?;
            file.sync_all()?;
            sync_directory(&directory)?;
        }
        // A concurrently replaced input must not bypass the first pass.
        ensure!(
            file_sha256(path)? == report["sha256"].as_str().unwrap(),
            "archive changed while exporting"
        );
        sync_directory(&staging)?;
        ensure!(
            !path_exists(&destination)?,
            "export destination appeared during export"
        );
        fs::rename(&staging, &destination)?;
        sync_directory(&root)?;
        Ok(destination.clone())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    let _ = FileExt::unlock(&lock);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "dr-capture-storage-{}-{}-{}",
                std::process::id(),
                nonce().unwrap(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn state(&self) -> PathBuf {
            self.0.join("state")
        }
        fn spool(&self) -> PathBuf {
            self.0.join("spool")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn event(target: u64, count: usize) -> (Value, Vec<Payload>) {
        let mut inventory = Vec::new();
        let mut streams = Vec::new();
        let mut payloads = Vec::new();
        for number in 0..120 {
            let plane = if number % 4 < 2 { "H" } else { "V" };
            let board_number = 10 + (number / 4 / 5) * 10 + (number / 4) % 5;
            let board = format!("10.200.22.{board_number}");
            let digitizer = format!("digit{board_number}");
            let house = format!("house{}", board_number / 10 * 10);
            let source_id = format!("{plane}P{}", 101 + number);
            let key = format!("{{BPM}}:{plane}P{}:POSITION_RAW_R", 101 + number);
            inventory.push(json!({"source_id":source_id,"digitizer":digitizer,"house":house,"bpm_ip":board,"stream_key":key,"plane":plane}));
            if number < count {
                let data: Vec<u8> = (0..512)
                    .map(|turn| [1.0f32, 2.0, -3.0, 0.0][turn % 4])
                    .flat_map(f32::to_le_bytes)
                    .collect();
                let path = format!("payloads/{number:03}.bin");
                streams.push(json!({"source_id":source_id,"digitizer":digitizer,"house":house,"bpm_ip":board,"stream_key":key,"plane":plane,"stream_id":format!("{target}-0"),"stream_ms":target,
                    "payload_file":path,"payload_bytes":data.len(),"sample_count":512,"checksum_sha256":hex_digest(&data),"checksum_fnv1a64":fnv_bytes(&data)}));
                payloads.push(Payload {
                    path,
                    bytes: data.to_vec(),
                });
            }
        }
        (
            json!({"schema_version":1,"artifact_type":"tbt-monitor.captured-spill","target_ms":target,"synthetic":false,
            "beam_evidence":{"passed":true,"gate_version":"raw-intensity-fixed-pairs-v1","window_start":0,"window_end":512,"joint_supported_turns":512,
                "channels":["HP101","VP103","HP121","VP123","HP141","VP143"],"digitizers":["digit10","digit20","digit30"],"houses":["house10","house20","house30"],
                "thresholds":{"HP101":200.0,"VP103":200.0,"HP121":200.0,"VP123":200.0,"HP141":200.0,"VP143":200.0}},
            "requested_streams":120,"captured_streams":count,
            "stream_inventory":inventory,"streams":streams,"capture_diagnostics":{"status":if count==120 {"Complete"} else {"Partial"}}}),
            payloads,
        )
    }

    fn cursors(target: u64) -> BTreeMap<String, String> {
        BTreeMap::from([("redis://board/|position".into(), format!("{target}-0"))])
    }

    fn paired_event(target: u64) -> (Value, Vec<Payload>) {
        let (mut manifest, payloads) = event(target, 43);
        assert!(early_intensity_evidence(&manifest).unwrap().is_none());
        let start = target - 1001;
        let end = target + 1001;
        let endpoints = [start, end].map(|ms| json!({"id":format!("{ms}-1"), "ms":ms, "value":0}));
        let board_mode = json!({"qualified":true, "reason":"zero", "samples":endpoints});
        let mut modes = BTreeMap::new();
        let mut masks = BTreeMap::new();
        let mut partners = Vec::new();
        for row in manifest["stream_inventory"].as_array_mut().unwrap() {
            row["source_endpoint"] = json!(format!(
                "redis://{}:6379/0",
                row["bpm_ip"].as_str().unwrap()
            ));
        }
        for row in manifest["streams"].as_array_mut().unwrap() {
            let id = row["source_id"].as_str().unwrap().to_owned();
            row["source_endpoint"] = json!(format!(
                "redis://{}:6379/0",
                row["bpm_ip"].as_str().unwrap()
            ));
            let stream_id = row["stream_id"].as_str().unwrap();
            let intensity = vec![if id == "HP102" { 200.0f32 } else { 250.0 }; 512];
            let raw = intensity
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>();
            partners.push(json!({"source_id": id, "stream_key":format!("{{BPM}}:{id}:INTENSITY_RAW_R"),
                "position_stream_id":stream_id, "stream_id":stream_id, "source_endpoint":row["source_endpoint"],
                "digitizer":row["digitizer"], "checksum_sha256":hex_digest(&raw), "beam_threshold":200.0,
                "paired_by_exact_id":true, "qualified_for_gate":true, "sample_count":512, "payload_bytes":2048,
                "qualified_prefix_samples":512}));
            masks.insert(
                id,
                SourceIntensitySupport::from_raw(stream_id, stream_id, 200.0, &intensity).unwrap(),
            );
            modes.insert(
                row["digitizer"].as_str().unwrap().to_owned(),
                board_mode.clone(),
            );
        }
        manifest["mode_evidence"] = json!({"qualified":true, "mode_guard_ms":1000, "mode_max_gap_ms":2500,
            "turn_period_us":1.69, "interval_start_ms":start, "interval_end_ms":end,
            "digitizer_stream_key":MODE_KEY, "global_source":{"endpoint":"redis://global:6379/0", "stream_key":"mode"},
            "global":{"qualified":true, "reason":"zero", "samples":[endpoints[0]]}, "digitizers":modes});
        manifest["source_provenance"] = json!(partners);
        manifest["early_intensity_evidence"] =
            json!({"version":EARLY_INTENSITY_VERSION,"sources":masks});
        (manifest, payloads)
    }

    #[test]
    fn early_evidence_requires_complete_acquisition_provenance_and_consistent_witnesses() {
        let target = 1_794_594_000_000;
        let (mut manifest, _) = paired_event(target);
        manifest_info(&manifest).unwrap();
        let proof = early_intensity_evidence(&manifest).unwrap().unwrap();
        let id = format!("{target}-0");
        assert_eq!(
            proof
                .source("HP102", &id, 200.0)
                .unwrap()
                .window_supported(0, 128),
            Some(false)
        );
        assert_eq!(
            proof
                .source("HP101", &id, 200.0)
                .unwrap()
                .turn_supported(512),
            None
        );
        for (pointer, invalid) in [
            ("/early_intensity_evidence/version", json!("unknown")),
            (
                "/early_intensity_evidence/sources/HP101/above_threshold_hex",
                json!("00".repeat(64)),
            ),
            (
                "/early_intensity_evidence/sources/HP101/stream_id",
                json!(format!("{target}-1")),
            ),
            (
                "/early_intensity_evidence/sources/HP101/turn_count",
                json!(511),
            ),
            (
                "/source_provenance/0/stream_key",
                json!("{BPM}:HP103:INTENSITY_RAW_R"),
            ),
            (
                "/source_provenance/0/stream_id",
                json!(format!("{target}-1")),
            ),
            ("/source_provenance/0/qualified_for_gate", json!(false)),
            ("/source_provenance/0/paired_by_exact_id", json!(false)),
            ("/source_provenance/0/beam_threshold", json!(199.0)),
            ("/source_provenance/0/checksum_sha256", json!("garbled")),
            ("/source_provenance/0/sample_count", json!(513)),
            ("/source_provenance/0/source_id", json!("HP102")),
            (
                "/source_provenance/0/source_endpoint",
                json!("redis://other:6379/0"),
            ),
            (
                "/stream_inventory/0/source_endpoint",
                json!("redis://other:6379/0"),
            ),
            ("/mode_evidence/interval_end_ms", json!(target)),
            ("/mode_evidence/mode_max_gap_ms", json!(2501)),
            ("/mode_evidence/global/samples/0/value", json!(1)),
            (
                "/mode_evidence/digitizers/digit10/samples/1/value",
                json!(1),
            ),
        ] {
            let mut changed = manifest.clone();
            *changed.pointer_mut(pointer).unwrap() = invalid;
            assert!(manifest_info(&changed).is_err(), "accepted {pointer}");
        }
        manifest["early_intensity_evidence"]["sources"]
            .as_object_mut()
            .unwrap()
            .remove("HP102");
        assert!(manifest_info(&manifest).is_err());
    }

    #[test]
    fn verified_numeric_members_are_returned_and_bound_to_the_acquisition() {
        let fixture = Fixture::new();
        let target = 1_794_594_000_000;
        let (mut manifest, mut payloads) = paired_event(target);
        let mut prefixes = Vec::new();
        let sources = rows_by_source_id(&manifest, "source_provenance").unwrap();
        for position in manifest["stream_inventory"].as_array().unwrap() {
            let id = position["source_id"].as_str().unwrap();
            let Some(partner) = sources.get(id) else {
                prefixes.push(json!({"source_id":id,"status":"missing","reason":"position_not_in_event_bucket"}));
                continue;
            };
            let value = if id == "HP102" { 200.0f32 } else { 250.0 };
            let bytes = value.to_le_bytes().repeat(512);
            let path = format!("{INTENSITY_PREFIX_DIR}/{id}.bin");
            prefixes.push(json!({"source_id":id,"status":"short","reason":"fewer_than_requested_samples",
                "position_stream_id":partner["stream_id"],"intensity_stream_id":partner["stream_id"],
                "stream_key":partner["stream_key"],"beam_threshold":200.0,"sample_start":0,
                "sample_end_exclusive":512,"sample_count":512,"payload_bytes":bytes.len(),"payload_file":path,
                "checksum_sha256":hex_digest(&bytes),"source_checksum_sha256":partner["checksum_sha256"]}));
            payloads.push(Payload { path, bytes });
        }
        manifest["schema_version"] = json!(2);
        manifest["intensity_prefix_turns"] = json!(1000);
        manifest["intensity_prefixes"] = json!(prefixes);

        let mut catalog = Catalog::open(&fixture.state()).unwrap();
        let next = cursors(target);
        let record = catalog
            .store_event(&fixture.spool(), target, &manifest, &payloads, &next)
            .unwrap();
        let path = fixture.spool().join(record.relative_path);
        let (proof, prefixes) = verify_archive_prefixes(&path, 1000).unwrap();
        assert_eq!(proof["captured_streams"], 43);
        assert_eq!(prefixes.len(), 86);
        assert_eq!(
            prefixes["intensity_prefixes/HP102.bin"],
            200.0f32.to_le_bytes().repeat(512)
        );
        let exported = export_archive(&path, &fixture.0.join("export")).unwrap();
        assert_eq!(
            fs::read(exported.join("intensity_prefixes/HP102.bin")).unwrap(),
            prefixes["intensity_prefixes/HP102.bin"]
        );

        for (pointer, value) in [
            (
                "/intensity_prefixes/1/intensity_stream_id",
                json!(format!("{target}-1")),
            ),
            (
                "/intensity_prefixes/1/source_checksum_sha256",
                json!("0".repeat(64)),
            ),
            ("/intensity_prefixes/1/sample_count", json!(511)),
            ("/mode_evidence/global/samples/0/value", json!(1)),
        ] {
            let mut changed = manifest.clone();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(manifest_info(&changed).is_err(), "accepted {pointer}");
        }
        let payload = payloads
            .iter_mut()
            .find(|p| p.path == "intensity_prefixes/HP102.bin")
            .unwrap();
        payload.bytes[..4].copy_from_slice(&201.0f32.to_le_bytes());
        let digest = json!(hex_digest(&payload.bytes));
        manifest["intensity_prefixes"][1]["checksum_sha256"] = digest.clone();
        manifest["intensity_prefixes"][1]["source_checksum_sha256"] = digest.clone();
        manifest["source_provenance"][1]["checksum_sha256"] = digest;
        let tampered = fixture.0.join("tampered.tar.zst");
        write_archive(&tampered, &manifest, &payloads, target).unwrap();
        assert!(verify_archive(&tampered).is_err());
    }

    #[test]
    fn complete_partial_roundtrip_and_restart() {
        let fixture = Fixture::new();
        let mut catalog = Catalog::open(&fixture.state()).unwrap();
        let target = 1_794_594_000_000;
        let (manifest, payloads) = event(target, 120);
        let record = catalog
            .store_event(
                &fixture.spool(),
                target,
                &manifest,
                &payloads,
                &cursors(target),
            )
            .unwrap();
        assert_eq!(record.capture_status, "Complete");
        assert_eq!(record.transfer_state, "pending");
        assert!(record.relative_path.starts_with("2026/"));
        let path = fixture.spool().join(&record.relative_path);
        let report = verify_archive(&path).unwrap();
        assert_eq!(report["captured_streams"], 120);
        assert_eq!(report["sha256"], record.sha256);
        let exported = export_archive(&path, &fixture.0.join("export")).unwrap();
        assert_eq!(
            fs::read(exported.join(&payloads[0].path)).unwrap(),
            payloads[0].bytes
        );
        assert!(export_archive(&path, &fixture.0.join("export")).is_err());
        let (partial, available) = event(target + 5000, 119);
        catalog
            .store_event(
                &fixture.spool(),
                target + 5000,
                &partial,
                &available,
                &cursors(target + 5000),
            )
            .unwrap();
        let summary = catalog.summary().unwrap();
        assert_eq!(summary["captured_count"], 2);
        assert_eq!(summary["partial_count"], 1);
        drop(catalog);
        let catalog = Catalog::open(&fixture.state()).unwrap();
        assert_eq!(catalog.load_cursors().unwrap(), cursors(target + 5000));
        assert!(catalog.event_seen(target + 24, 25).unwrap());
        assert!(!catalog.event_seen(target + 26, 25).unwrap());
        assert_eq!(catalog.list(Some(target + 1), None, 10).unwrap().len(), 1);
    }

    fn journal_event(
        catalog: &Catalog,
        fixture: &Fixture,
        target: u64,
        manifest: &Value,
    ) -> Journal {
        fs::create_dir_all(fixture.spool()).unwrap();
        let spool = fixture.spool().canonicalize().unwrap();
        let relative = archive_relative_path(target).unwrap();
        let directory = ensure_directories(&spool, Path::new(&relative).parent().unwrap()).unwrap();
        let row = Journal {
            event_id: format!("spill_{target}"),
            target_ms: target,
            spool_dir: spool,
            relative_path: relative,
            staging_path: directory.join(format!(".spill_{target}.test.tar.zst.tmp")),
            manifest: manifest.clone(),
            cursors: cursors(target),
        };
        catalog
            .connection
            .execute(
                "INSERT INTO archive_journal VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    row.event_id,
                    target as i64,
                    row.spool_dir.to_string_lossy(),
                    row.relative_path,
                    row.staging_path.to_string_lossy(),
                    serde_json::to_string(&row.manifest).unwrap(),
                    serde_json::to_string(&row.cursors).unwrap(),
                    now_ms().unwrap()
                ],
            )
            .unwrap();
        row
    }

    #[test]
    fn recovers_each_file_commit_crash_window_without_tree_scan() {
        for phase in 0..5 {
            let fixture = Fixture::new();
            let catalog = Catalog::open(&fixture.state()).unwrap();
            let target = 1_794_594_010_000;
            let (manifest, payloads) = event(target, 120);
            let journal = journal_event(&catalog, &fixture, target, &manifest);
            match phase {
                1 => {
                    fs::write(&journal.staging_path, b"unfinished zstd frame").unwrap();
                }
                2 => write_archive(&journal.staging_path, &manifest, &payloads, target).unwrap(),
                3 => {
                    write_archive(&journal.staging_path, &manifest, &payloads, target).unwrap();
                    publish_no_replace(
                        &journal.staging_path,
                        &journal_final_path(&journal).unwrap(),
                    )
                    .unwrap();
                }
                4 => {
                    write_archive(&journal.staging_path, &manifest, &payloads, target).unwrap();
                    publish_no_replace(
                        &journal.staging_path,
                        &journal_final_path(&journal).unwrap(),
                    )
                    .unwrap();
                    remove_regular_file(&journal.staging_path).unwrap();
                }
                _ => {}
            }
            // An unrelated invalid archive must never be visited by recovery.
            fs::write(fixture.spool().join("unrelated.tar.zst"), b"unrelated").unwrap();
            drop(catalog);
            let reopened = Catalog::open(&fixture.state()).unwrap();
            assert_eq!(
                reopened.list(None, None, 10).unwrap().len(),
                usize::from(phase >= 2)
            );
            assert_eq!(
                reopened.load_cursors().unwrap(),
                if phase >= 2 {
                    cursors(target)
                } else {
                    BTreeMap::new()
                }
            );
            assert_eq!(reopened.summary().unwrap()["journal_entries"], 0);
            assert!(!journal.staging_path.exists());
        }
    }

    #[test]
    fn immutable_conflict_preserves_existing_file_and_cursors() {
        let fixture = Fixture::new();
        let mut catalog = Catalog::open(&fixture.state()).unwrap();
        let target = 1_794_594_020_000;
        let (manifest, payloads) = event(target, 120);
        let relative = archive_relative_path(target).unwrap();
        fs::create_dir_all(fixture.spool().join(Path::new(&relative).parent().unwrap())).unwrap();
        let final_path = fixture.spool().join(relative);
        fs::write(&final_path, b"existing different content").unwrap();
        assert!(
            catalog
                .store_event(
                    &fixture.spool(),
                    target,
                    &manifest,
                    &payloads,
                    &cursors(target)
                )
                .is_err()
        );
        assert_eq!(
            fs::read(&final_path).unwrap(),
            b"existing different content"
        );
        assert!(catalog.load_cursors().unwrap().is_empty());
    }

    #[test]
    fn payload_and_beam_contracts_fail_before_journaling() {
        let fixture = Fixture::new();
        let mut catalog = Catalog::open(&fixture.state()).unwrap();
        let target = 1_794_594_030_000;
        let (mut manifest, mut payloads) = event(target, 120);
        payloads[0].bytes[0] ^= 1;
        assert!(
            catalog
                .store_event(
                    &fixture.spool(),
                    target,
                    &manifest,
                    &payloads,
                    &cursors(target)
                )
                .is_err()
        );
        manifest["beam_evidence"]["passed"] = json!(false);
        assert!(manifest_info(&manifest).is_err());
        manifest["beam_evidence"]["passed"] = json!(true);
        manifest["synthetic"] = json!(true);
        assert!(manifest_info(&manifest).is_err());
        assert_eq!(catalog.summary().unwrap()["journal_entries"], 0);
    }

    #[test]
    fn corrupted_archive_and_tar_links_are_rejected() {
        let fixture = Fixture::new();
        let target = 1_794_594_040_000;
        let (manifest, mut payloads) = event(target, 120);
        let corrupt = fixture.0.join("corrupt.tar.zst");
        payloads[0].bytes[0] ^= 1;
        write_archive(&corrupt, &manifest, &payloads, target).unwrap();
        assert!(verify_archive(&corrupt).is_err());
        let link = fixture.0.join("link.tar.zst");
        let mut builder = tar::Builder::new(
            zstd::stream::write::Encoder::new(File::create(&link).unwrap(), 3).unwrap(),
        );
        append_tar(
            &mut builder,
            "manifest.json",
            &serde_json::to_vec(&manifest).unwrap(),
            target,
        )
        .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_link_name("/etc/passwd").unwrap();
        header.set_cksum();
        builder
            .append_data(&mut header, "payloads/evil.bin", io::empty())
            .unwrap();
        builder.finish().unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        assert!(verify_archive(&link).is_err());
        assert!(export_archive(&link, &fixture.0.join("out")).is_err());
        assert!(!fixture.0.join("out").exists());
    }

    #[test]
    fn decisions_are_bounded_and_cursor_order_is_numeric() {
        let fixture = Fixture::new();
        let mut catalog = Catalog::open(&fixture.state()).unwrap();
        for target in 1..=10_010 {
            catalog
                .record_decision(target * 1000, "no_beam", &json!({}), &BTreeMap::new())
                .unwrap();
        }
        assert_eq!(
            catalog.summary().unwrap()["retained_decision_count"],
            10_000
        );
        catalog
            .record_decision(
                20_000,
                "uncertain",
                &json!({}),
                &BTreeMap::from([("source".into(), "10-2".into())]),
            )
            .unwrap();
        catalog
            .record_decision(
                20_001,
                "uncertain",
                &json!({}),
                &BTreeMap::from([("source".into(), "9-100".into())]),
            )
            .unwrap();
        assert_eq!(catalog.load_cursors().unwrap()["source"], "10-2");
        assert!(catalog.event_seen(20_020, 25).unwrap());
    }

    #[test]
    fn direct_shipper_updates_adjust_constant_time_summary() {
        let fixture = Fixture::new();
        let mut catalog = Catalog::open(&fixture.state()).unwrap();
        let target = 1_794_594_050_000;
        let (manifest, payloads) = event(target, 120);
        let record = catalog
            .store_event(
                &fixture.spool(),
                target,
                &manifest,
                &payloads,
                &cursors(target),
            )
            .unwrap();
        let shipper = Connection::open(fixture.state().join("catalog.sqlite")).unwrap();
        shipper.execute("UPDATE archives SET transfer_state='verified',remote_path='/archive/event',local_deleted=1 WHERE event_id=?1",[record.event_id]).unwrap();
        let summary = catalog.summary().unwrap();
        assert_eq!(summary["captured_count"], 1);
        assert_eq!(summary["verified_count"], 1);
        assert_eq!(summary["pending_count"], 0);
        assert_eq!(summary["pending_bytes"], 0);
        assert_eq!(summary["local_bytes"], 0);
    }

    #[test]
    fn readonly_inspection_cannot_recover_an_active_writer_journal() {
        let fixture = Fixture::new();
        let catalog = Catalog::open(&fixture.state()).unwrap();
        let target = 1_794_594_055_000;
        let (manifest, _) = event(target, 120);
        let journal = journal_event(&catalog, &fixture, target, &manifest);
        fs::write(&journal.staging_path, b"active writer has not finished").unwrap();
        let inspector = Catalog::open_readonly(&fixture.state()).unwrap();
        assert_eq!(inspector.summary().unwrap()["journal_entries"], 1);
        assert!(inspector.list(None, None, 10).unwrap().is_empty());
        assert!(journal.staging_path.exists());
        assert!(Catalog::open(&fixture.state()).is_err());
        assert_eq!(inspector.summary().unwrap()["journal_entries"], 1);
    }

    #[test]
    fn beam_evidence_requires_real_shape_and_fixed_captured_pairs() {
        let (manifest, _) = event(1_794_594_056_000, 120);
        for field in [
            "gate_version",
            "window_start",
            "joint_supported_turns",
            "channels",
            "houses",
            "thresholds",
        ] {
            let mut invalid = manifest.clone();
            invalid["beam_evidence"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(
                manifest_info(&invalid).is_err(),
                "accepted missing evidence {field}"
            );
        }
        let mut invalid = manifest.clone();
        invalid["beam_evidence"]["houses"][1] = json!("house10");
        assert!(manifest_info(&invalid).is_err());
        let mut invalid = manifest.clone();
        invalid["streams"][2]["bpm_ip"] = json!("10.200.22.20");
        assert!(validate_beam_evidence(&invalid, invalid["streams"].as_array().unwrap()).is_err());
        let mut invalid = manifest.clone();
        invalid["streams"][0]["sample_count"] = json!(511);
        assert!(validate_beam_evidence(&invalid, invalid["streams"].as_array().unwrap()).is_err());
        let mut invalid = manifest.clone();
        invalid["streams"][119]
            .as_object_mut()
            .unwrap()
            .remove("source_id");
        assert!(validate_beam_evidence(&invalid, invalid["streams"].as_array().unwrap()).is_err());
    }

    #[test]
    fn rejects_truncated_zstd_duplicate_entries_and_traversal() {
        let fixture = Fixture::new();
        let target = 1_794_594_060_000;
        let (mut manifest, payloads) = event(target, 120);
        let good = fixture.0.join("good.tar.zst");
        write_archive(&good, &manifest, &payloads, target).unwrap();
        let bytes = fs::read(&good).unwrap();
        fs::write(&good, &bytes[..bytes.len() - 5]).unwrap();
        assert!(verify_archive(&good).is_err());
        let duplicate = fixture.0.join("duplicate.tar.zst");
        let file = File::create(&duplicate).unwrap();
        let mut builder = tar::Builder::new(zstd::stream::write::Encoder::new(file, 3).unwrap());
        let encoded = serde_json::to_vec(&manifest).unwrap();
        append_tar(&mut builder, "manifest.json", &encoded, target).unwrap();
        append_tar(&mut builder, "manifest.json", &encoded, target).unwrap();
        builder.finish().unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        assert!(verify_archive(&duplicate).is_err());
        manifest["streams"][0]["payload_file"] = json!("payloads/../../outside.bin");
        assert!(manifest_info(&manifest).is_err());
    }

    #[test]
    fn decoded_limit_reports_overrun_instead_of_synthetic_eof() {
        let encoded = zstd::encode_all(io::repeat(0).take(1024 * 1024), 3).unwrap();
        let decoder = zstd::stream::read::Decoder::new(encoded.as_slice()).unwrap();
        let mut limited = DecodedLimit::new(decoder, 4096);
        let mut decoded = Vec::new();
        assert!(limited.read_to_end(&mut decoded).is_err());
        assert_eq!(decoded.len(), 4096);
        let mut exact = DecodedLimit::new(&b"1234"[..], 4);
        let mut decoded = Vec::new();
        exact.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, b"1234");
    }

    #[test]
    fn rejects_hidden_extensions_before_reading_their_claimed_bodies() {
        let fixture = Fixture::new();
        let target = 1_794_594_070_000;
        let (manifest, _) = event(target, 120);
        for entry_type in [b'L', b'K', b'x', b'g'] {
            let path = fixture.0.join(format!("extension-{entry_type}.tar.zst"));
            let mut first = tar::Builder::new(Vec::new());
            append_tar(
                &mut first,
                "manifest.json",
                &serde_json::to_vec(&manifest).unwrap(),
                target,
            )
            .unwrap();
            first.finish().unwrap();
            let mut prefix = first.into_inner().unwrap();
            prefix.truncate(prefix.len() - 1024);
            let mut header = tar::Header::new_gnu();
            header.set_path("extension").unwrap();
            header.set_entry_type(tar::EntryType::new(entry_type));
            header.set_size(2 * 1024 * 1024 * 1024);
            header.set_mode(0o640);
            header.set_cksum();
            let mut encoder =
                zstd::stream::write::Encoder::new(File::create(&path).unwrap(), 3).unwrap();
            encoder.write_all(&prefix).unwrap();
            encoder.write_all(header.as_bytes()).unwrap();
            encoder.write_all(&[0u8; 512]).unwrap();
            encoder.finish().unwrap();
            let error = verify_archive(&path).unwrap_err().to_string();
            assert!(
                error.contains("non-regular"),
                "unexpected extension error: {error}"
            );
        }
    }
}
