//! Headless Delivery Ring tune measurement service and offline replay interface.

#[cfg(feature = "tune-history-rpc")]
use std::net::SocketAddr;
use std::{io::Write, path::PathBuf};

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use tbt_monitor::tune::{
    MeasurementSpec,
    recent::{self, OrbitSlice},
    runtime::{self, ServeOptions},
};

#[derive(Parser)]
#[command(
    name = "tbt-processor",
    version,
    about = "Delivery Ring tune processor"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Read raw node streams, process complete captures, and publish derived PV streams.
    Serve {
        #[arg(long)]
        sources: PathBuf,
        #[arg(long, default_value = "/state")]
        state_dir: PathBuf,
        #[arg(long, default_value = "redis://127.0.0.1:6391/")]
        redis_url: String,
    },
    /// Print the complete, versioned default measurement specification.
    Defaults,
    /// Print the measurement specification JSON schema, including defaults.
    Schema,
    /// Analyze a native SpillInput JSON or a captured-spill bundle without Redis.
    #[command(alias = "replay")]
    Analyze {
        #[arg(long, alias = "bundle")]
        input: PathBuf,
        #[arg(long)]
        sources: Option<PathBuf>,
        #[arg(long)]
        spec: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Verify a recent successfully published heartbeat in the state directory.
    Healthcheck {
        #[arg(long, default_value = "/state")]
        state_dir: PathBuf,
        #[arg(long, default_value_t = 5000)]
        max_age_ms: u64,
    },
    /// Serve capture metadata, exact saved results and isolated position replay.
    #[cfg(feature = "tune-history-rpc")]
    HistoryServe {
        #[arg(long, default_value = "127.0.0.1:50073")]
        listen: SocketAddr,
        #[arg(long, default_value = "/state")]
        state_dir: PathBuf,
        #[arg(long)]
        archive_state_dir: Option<PathBuf>,
        #[arg(long)]
        archive_ssh_host: Option<String>,
        #[arg(long)]
        archive_identity_file: Option<PathBuf>,
        #[arg(long)]
        archive_known_hosts: Option<PathBuf>,
        #[arg(long, default_value = "/tmp")]
        replay_work_dir: PathBuf,
        /// Optional read-only saved early-tune index.
        #[arg(long)]
        archived_index: Option<PathBuf>,
    },
    /// Restore recent injection history from verified captures and saved trajectory generations.
    RecentSeed(tbt_monitor::tune::replay::seed::SeedOptions),
    /// Print one Recent injections page from a local history database (read-only).
    RecentQuery(RecentQuery),
    /// Derive one shard of saved early-tune references from local verified archives.
    ArchivedFitBatch(tbt_monitor::tune::replay::historical::FitBatchOptions),
    /// Import archive fit batches into a dedicated history index.
    ArchivedImport(tbt_monitor::tune::replay::historical::ImportOptions),
    /// Reconcile verified offload receipts with the dedicated archive fit index.
    ArchivedSync(tbt_monitor::tune::replay::historical::SyncOptions),
    /// Run the position replay job prepared by the query sidecar.
    #[command(hide = true)]
    ReplayWorker {
        #[arg(long)]
        job: PathBuf,
    },
}

#[derive(Args, Serialize)]
struct RecentQuery {
    /// Directory containing recent-injections/history.sqlite.
    #[arg(long)]
    #[serde(skip)]
    state_dir: PathBuf,
    /// Maximum number of newest beam-confirmed injections (1–200).
    #[arg(long, default_value_t = 20)]
    limit: usize,
    /// First stored turn in the inclusive range (2–1000).
    #[arg(long, default_value_t = 2)]
    start_turn: u16,
    /// Last stored turn in the inclusive range (2–1000).
    #[arg(long, default_value_t = 465)]
    end_turn: u16,
}

impl RecentQuery {
    fn run(self) -> Result<()> {
        let orbit = OrbitSlice::Range {
            start: self.start_turn,
            end: self.end_turn,
        };
        let page = recent::read_saved(&self.state_dir, self.limit, orbit)?;
        // Keep the production page fields. The echoed query lets a local
        // viewer reject an incompatible or stale slice before displaying it.
        #[derive(Serialize)]
        struct Reply {
            query: RecentQuery,
            #[serde(flatten)]
            page: recent::Page,
        }
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        serde_json::to_writer(&mut out, &Reply { query: self, page })?;
        writeln!(out)?;
        Ok(out.flush()?)
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Serve {
            sources,
            state_dir,
            redis_url,
        } => runtime::serve(ServeOptions {
            sources,
            state_dir,
            redis_url,
        }),
        Command::Defaults => {
            println!(
                "{}",
                serde_json::to_string_pretty(&MeasurementSpec::default())?
            );
            Ok(())
        }
        Command::Schema => {
            println!(
                "{}",
                serde_json::to_string_pretty(&MeasurementSpec::schema())?
            );
            Ok(())
        }
        Command::Analyze {
            input,
            sources,
            spec,
            output,
        } => runtime::analyze_file(
            &input,
            sources.as_deref(),
            spec.as_deref(),
            output.as_deref(),
        ),
        Command::Healthcheck {
            state_dir,
            max_age_ms,
        } => runtime::healthcheck(&state_dir, max_age_ms),
        #[cfg(feature = "tune-history-rpc")]
        Command::HistoryServe {
            listen,
            state_dir,
            archive_state_dir,
            archive_ssh_host,
            archive_identity_file,
            archive_known_hosts,
            replay_work_dir,
            archived_index,
        } => {
            use tbt_monitor::tune::{replay::ReplayOptions, rpc};
            let replay = match (
                archive_state_dir,
                archive_ssh_host,
                archive_identity_file,
                archive_known_hosts,
            ) {
                (None, None, None, None) => None,
                (Some(catalog_dir), Some(ssh_host), Some(identity_file), Some(known_hosts)) => {
                    Some(ReplayOptions {
                        catalog_dir,
                        state_dir: state_dir.clone(),
                        work_dir: replay_work_dir,
                        ssh_host,
                        identity_file,
                        known_hosts,
                    })
                }
                _ => anyhow::bail!(
                    "Spark replay requires the archive catalog, SSH host, identity and known hosts"
                ),
            };
            rpc::serve_with_archived_index(listen, state_dir, replay, archived_index)
        }
        Command::RecentSeed(options) => tbt_monitor::tune::replay::seed::run(options),
        Command::RecentQuery(options) => options.run(),
        Command::ArchivedFitBatch(options) => {
            tbt_monitor::tune::replay::historical::fit_batch(options)
        }
        Command::ArchivedImport(options) => tbt_monitor::tune::replay::historical::import(options),
        Command::ArchivedSync(options) => tbt_monitor::tune::replay::historical::sync(options),
        Command::ReplayWorker { job } => tbt_monitor::tune::replay::run_worker(&job),
    }
}
