//! Durable beam-qualified position collection and offline archive access.
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use tbt_monitor::archive::{runtime, storage};

#[derive(Parser)]
#[command(
    name = "tbt-collector",
    version,
    about = "Continuous Delivery Ring position archive"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Continuously archive beam-qualified events, independently of tune analysis.
    Serve {
        #[arg(long)]
        sources: PathBuf,
        #[arg(long)]
        policy: PathBuf,
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        spool_dir: PathBuf,
    },
    /// Inspect collection state, counters, and pending archive transfers.
    Status {
        #[arg(long)]
        state_dir: PathBuf,
    },
    /// List accepted events, optionally restricting acquisition timestamps.
    List {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        from_ms: Option<u64>,
        #[arg(long)]
        to_ms: Option<u64>,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Verify an archive's beam decision, structure, and all raw payload hashes.
    Verify {
        #[arg(long)]
        archive: PathBuf,
    },
    /// Extract a verified archive into the native captured-spill bundle format.
    Export {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        out_dir: PathBuf,
    },
    /// Qualify the latest live event without retaining position/intensity arrays.
    Probe {
        #[arg(long)]
        sources: PathBuf,
        #[arg(long)]
        policy: PathBuf,
    },
    /// Evaluate signal qualification on a retained bundle's verified prefix.
    QualifyBundle {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        sources: PathBuf,
        #[arg(long)]
        policy: PathBuf,
    },
    /// Check the collector heartbeat; healthy waiting for beam is not a failure.
    Healthcheck {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long, default_value_t = 30_000)]
        max_age_ms: u64,
    },
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Serve {
            sources,
            policy,
            state_dir,
            spool_dir,
        } => runtime::serve(&sources, &policy, &state_dir, &spool_dir),
        Command::Status { state_dir } => {
            let mut status: serde_json::Value = serde_json::from_slice(
                &fs::read(state_dir.join("status.json"))
                    .context("collector status is not available")?,
            )?;
            let catalog = storage::Catalog::open_readonly(&state_dir)?;
            status["catalog"] = catalog.summary()?;
            if let Ok(bytes) = fs::read(state_dir.join("offload_status.json")) {
                status["offload"] = serde_json::from_slice(&bytes)?;
            }
            print_json(&status)
        }
        Command::List {
            state_dir,
            from_ms,
            to_ms,
            limit,
        } => {
            ensure!(limit > 0 && limit <= 100_000, "limit must be 1..100000");
            if let (Some(start), Some(end)) = (from_ms, to_ms) {
                ensure!(start <= end, "from-ms must not exceed to-ms");
            }
            print_json(&storage::Catalog::open_readonly(&state_dir)?.list(from_ms, to_ms, limit)?)
        }
        Command::Verify { archive } => print_json(&storage::verify_archive(&archive)?),
        Command::Export { archive, out_dir } => {
            let result = storage::export_archive(&archive, &out_dir)?;
            print_json(&serde_json::json!({ "bundle_dir": result }))
        }
        Command::Probe { sources, policy } => print_json(&runtime::probe(&sources, &policy)?),
        Command::QualifyBundle {
            manifest,
            sources,
            policy,
        } => print_json(&runtime::qualify_bundle(&manifest, &sources, &policy)?),
        Command::Healthcheck {
            state_dir,
            max_age_ms,
        } => {
            let status: serde_json::Value =
                serde_json::from_slice(&fs::read(state_dir.join("status.json"))?)?;
            let updated = status
                .get("updated_at_ms")
                .and_then(serde_json::Value::as_u64)
                .context("status has no updated_at_ms heartbeat")?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
            ensure!(
                updated <= now.saturating_add(5000),
                "collector heartbeat is in the future"
            );
            ensure!(
                now.saturating_sub(updated) <= max_age_ms,
                "collector heartbeat is stale"
            );
            if let Some(age) = status
                .get("progress_age_ms")
                .and_then(serde_json::Value::as_u64)
            {
                ensure!(age <= 60_000, "collector work loop is stalled");
            }
            print_json(
                &serde_json::json!({ "healthy": true, "heartbeat_age_ms": now.saturating_sub(updated), "state": status.get("state") }),
            )
        }
    }
}
