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
    redis_state::RedisState,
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
    },
    /// Restore recent injection history from verified captures and saved trajectory generations.
    RecentSeed(tbt_monitor::tune::replay::seed::SeedOptions),
    /// Print one Recent injections page from tune state Redis or a local recording.
    RecentQuery(RecentQuery),
    /// Copy a consistent legacy tune state snapshot into dedicated tune state Redis.
    RedisImport {
        #[arg(long)]
        state_dir: PathBuf,
    },
    /// Export the accepted settings and last completed generation for rollback.
    RedisExport {
        #[arg(long)]
        state_dir: PathBuf,
    },
    /// Run the position replay job prepared by the query sidecar.
    #[command(hide = true)]
    ReplayWorker {
        #[arg(long)]
        job: PathBuf,
    },
}

#[derive(Args, Serialize)]
struct RecentQuery {
    /// Local state location when tune state Redis is not configured.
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
        let page = match RedisState::from_env()? {
            Some(redis) => match recent::read_redis(&redis, self.limit, orbit, None)? {
                recent::Read::Page(page) => page,
                recent::Read::Unchanged(_) => unreachable!("a first read always returns a page"),
            },
            None => recent::read_saved(&self.state_dir, self.limit, orbit)?,
        };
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
                        work_dir: replay_work_dir.clone(),
                        ssh_host,
                        identity_file,
                        known_hosts,
                    })
                }
                _ => anyhow::bail!(
                    "Spark replay requires the archive catalog, SSH host, identity and known hosts"
                ),
            };
            rpc::serve(listen, state_dir, replay, replay_work_dir)
        }
        Command::RecentSeed(options) => tbt_monitor::tune::replay::seed::run(options),
        Command::RecentQuery(options) => options.run(),
        Command::RedisImport { state_dir } => {
            let report = runtime::redis_import(&state_dir)?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        Command::RedisExport { state_dir } => runtime::redis_export(&state_dir),
        Command::ReplayWorker { job } => tbt_monitor::tune::replay::run_worker(&job),
    }
}
