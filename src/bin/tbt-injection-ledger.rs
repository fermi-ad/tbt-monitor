//! Independent read-only observer of multicast $90, collector decisions and BPM publications.
#[path = "../injection_ledger/catalog.rs"]
mod catalog;
#[path = "../injection_ledger/db.rs"]
mod db;
#[path = "../injection_ledger/report.rs"]
mod report;
#[path = "../injection_ledger/streams.rs"]
mod streams;
#[cfg(test)]
#[path = "../injection_ledger/tests.rs"]
mod tests;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use rusqlite::params;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
    time::Duration,
};

fn default_db() -> PathBuf {
    std::env::var_os("TBT_INJECTION_LEDGER_DB").map_or_else(
        || PathBuf::from("/state/injection-ledger.sqlite"),
        PathBuf::from,
    )
}

#[derive(Parser)]
struct Args {
    #[arg(long, global = true, default_value_os_t = default_db())]
    db: PathBuf,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Observe retained streams from the first service start, then resume durable cursors.
    Serve {
        #[arg(long, default_value = "redis://bidaqt-tclk.fnal.gov:6379/0")]
        clock_url: String,
        #[arg(long, default_value = "redis://127.0.0.1:6391/0")]
        result_url: String,
        #[arg(long, default_value = "/catalog/catalog.sqlite")]
        catalog: PathBuf,
        #[arg(long)]
        spool: Option<PathBuf>,
        /// On a new database only. Earlier source coverage remains unknown.
        #[arg(long)]
        since_ms: Option<i64>,
    },
    /// Show observation cursors, last source contact, durable counts and recent coverage gaps.
    Status,
    /// Verify the configured process user can commit ledger state and read the mounted collector catalog.
    CheckStorage {
        #[arg(long, default_value = "/catalog/catalog.sqlite")]
        catalog: PathBuf,
        #[arg(long)]
        spool: Option<PathBuf>,
    },
    /// Record independent, documented machine-mode evidence for a bounded elapsed interval.
    AttestMode {
        #[arg(long)]
        start_ms: i64,
        #[arg(long)]
        end_ms: i64,
        #[arg(long)]
        mode: String,
        #[arg(long)]
        evidence: String,
        /// Measured source timestamp minus $90 event time in this interval.
        #[arg(long)]
        offset_ms: i64,
        #[arg(long)]
        tolerance_ms: i64,
    },
    /// Import client-side JSONL receipts idempotently (may precede the matching publication).
    ImportReceipts { file: PathBuf },
    /// Report the consecutive observed pulse cohort starting at the requested UTC millisecond.
    Report {
        #[arg(long)]
        start_ms: i64,
        #[arg(long, default_value_t = 100)]
        count: usize,
        #[arg(long)]
        as_of_ms: Option<i64>,
    },
    /// Reproduce the November 21 historical denominator from independent logger and archive exports.
    ReplayNov21 {
        #[arg(long)]
        logger_csv: PathBuf,
        #[arg(long)]
        inventory_json: PathBuf,
    },
}

fn main() -> Result<()> {
    let args = Args::parse();
    match args.command {
        Command::Status => {
            let c = db::open(&args.db, false)?;
            println!("{}", serde_json::to_string_pretty(&db::status(&c)?)?);
            Ok(())
        }
        Command::CheckStorage { catalog, spool } => {
            let mut c = db::open(&args.db, true)?;
            let tx = c.transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO metadata VALUES ('storage_check_ms',?)",
                [db::now_ms()],
            )?;
            tx.commit()?;
            let reader = rusqlite::Connection::open_with_flags(
                catalog,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let latest: Option<i64> =
                reader.query_row("SELECT MAX(decision_seq) FROM decisions", [], |r| r.get(0))?;
            if let Some(spool) = spool {
                std::fs::read_dir(spool)?;
            }
            println!(
                "{}",
                serde_json::json!({"state_commit":true,"catalog_read":true,"latest_decision_seq":latest})
            );
            Ok(())
        }
        Command::Serve {
            clock_url,
            result_url,
            catalog,
            spool,
            since_ms,
        } => {
            let mut c = db::open(&args.db, true)?;
            let lock = File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(args.db.with_extension("writer.lock"))?;
            fs2::FileExt::try_lock_exclusive(&lock)
                .context("another ledger observer holds the writer lock")?;
            let now = db::now_ms();
            let initial = since_ms.unwrap_or(now);
            ensure!(
                initial > 0 && initial <= now,
                "invalid initial coverage start"
            );
            c.execute(
                "INSERT OR IGNORE INTO metadata VALUES ('start_ms',?)",
                [initial],
            )?;
            let since: i64 = c.query_row(
                "SELECT value FROM metadata WHERE name='start_ms'",
                [],
                |r| r.get(0),
            )?;
            if let Some(requested) = since_ms {
                ensure!(
                    since == requested,
                    "initial coverage start already recorded"
                );
            }
            for source in ["clock", "result", "skips", "catalog"] {
                let last: i64 = c.query_row(
                    "SELECT COALESCE((SELECT checked_ms FROM health WHERE source=?),?)",
                    params![source, since],
                    |r| r.get(0),
                )?;
                if now > last {
                    db::gap(&c, source, last, Some(now), "observer_start_or_restart")?;
                }
            }
            let mut clock = streams::Reader::new(&clock_url, streams::CLOCK)?;
            let mut result = streams::Reader::new(&result_url, streams::RESULT)?;
            let mut skips = streams::Reader::new(&result_url, streams::SKIPPED)?;
            loop {
                for (name, res) in [
                    ("clock", clock.poll(&mut c, since, db::now_ms())),
                    ("result", result.poll(&mut c, since, db::now_ms())),
                    ("skips", skips.poll(&mut c, since, db::now_ms())),
                    (
                        "catalog",
                        catalog::poll(&mut c, &catalog, spool.as_deref(), since, db::now_ms()),
                    ),
                ] {
                    let message = res.err().map(|e| e.to_string());
                    db::health(&c, name, db::now_ms(), message.as_deref())?;
                }
                std::thread::sleep(Duration::from_millis(750));
            }
        }
        Command::AttestMode {
            start_ms,
            end_ms,
            mode,
            evidence,
            offset_ms,
            tolerance_ms,
        } => db::add_mode(
            &db::open(&args.db, true)?,
            start_ms,
            end_ms,
            &mode,
            &evidence,
            offset_ms,
            tolerance_ms,
        ),
        Command::ImportReceipts { file } => {
            let mut c = db::open(&args.db, true)?;
            let tx = c.transaction()?;
            for (index, line) in BufReader::new(File::open(file)?).lines().enumerate() {
                let r = serde_json::from_str(&line?)
                    .with_context(|| format!("receipt line {}", index + 1))?;
                db::add_receipt(&tx, &r)?;
            }
            tx.commit()?;
            Ok(())
        }
        Command::Report {
            start_ms,
            count,
            as_of_ms,
        } => {
            let c = db::open(&args.db, false)?;
            let tx = c.unchecked_transaction()?;
            let out = report::build(&tx, start_ms, count, as_of_ms.unwrap_or_else(db::now_ms))?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        Command::ReplayNov21 {
            logger_csv,
            inventory_json,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report::replay(&logger_csv, &inventory_json)?)?
            );
            Ok(())
        }
    }
}
