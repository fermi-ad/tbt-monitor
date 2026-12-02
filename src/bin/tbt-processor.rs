//! Headless Delivery Ring tune measurement service and offline replay interface.

#[cfg(feature = "tune-history-rpc")]
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tbt_monitor::tune::{
    MeasurementSpec,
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
    /// Run the position replay job prepared by the query sidecar.
    #[command(hide = true)]
    ReplayWorker {
        #[arg(long)]
        job: PathBuf,
    },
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
            rpc::serve(listen, state_dir, replay)
        }
        Command::RecentSeed(options) => tbt_monitor::tune::replay::seed::run(options),
        Command::ReplayWorker { job } => tbt_monitor::tune::replay::run_worker(&job),
    }
}
