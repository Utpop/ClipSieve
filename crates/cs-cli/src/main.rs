//! ClipSieve command line interface.
//!
//! Subcommands mirror the pipeline stages so that a user can run them one at a
//! time: probe a file, scan a library, compare what was scanned, then print or
//! export the report.

mod app;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use cs_core::Config;

/// Duplicate and sub-clip finder.
#[derive(Parser, Debug)]
#[command(name = "clipsieve", version, about, long_about = None)]
struct Cli {
    /// Configuration file; created with defaults when missing.
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Increase log verbosity; repeatable.
    #[arg(long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,

    /// Emit machine readable JSON where the command supports it.
    #[arg(long, global = true)]
    json: bool,

    /// Subcommand to run.
    #[command(subcommand)]
    command: Command,
}

/// Available subcommands.
#[derive(Subcommand, Debug)]
enum Command {
    /// Print container metadata for one or more files.
    Probe {
        /// Files to inspect.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Walk folders and store fingerprints for every video found.
    Scan {
        /// Folders to scan.
        #[arg(required = true)]
        folders: Vec<PathBuf>,
    },
    /// Compare the stored fingerprints and store pairs and groups.
    Compare,
    /// Print or export the stored report.
    Report {
        /// Write the report to this file instead of standard output.
        #[arg(long, short)]
        out: Option<PathBuf>,
    },
    /// Write a default configuration file and exit.
    InitConfig {
        /// Destination path.
        #[arg(default_value = "clipsieve.toml")]
        path: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    init_tracing(cli.verbose);

    let cfg = match &cli.config {
        Some(path) => Config::load_or_create(path).context("cannot load configuration")?,
        None => Config::default(),
    };

    match cli.command {
        Command::Probe { paths } => app::probe(&paths, &cfg),
        Command::Scan { folders } => app::scan(&folders, &cfg),
        Command::Compare => app::compare_all(&cfg),
        Command::Report { out } => app::report(&cfg, out.as_deref(), cli.json),
        Command::InitConfig { path } => {
            if path.exists() {
                anyhow::bail!("{} already exists", path.display());
            }
            std::fs::write(&path, cfg.to_toml()?)?;
            println!("wrote {}", path.display());
            Ok(())
        }
    }
}

fn init_tracing(verbose: u8) {
    use tracing_subscriber::EnvFilter;
    let level = match verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
