//! `seepd`: the command-line entry point for both roles.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use seepd_core::Config;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    /// Path to the config file.
    #[arg(
        short,
        long,
        global = true,
        env = "SEEPD_CONFIG",
        default_value = "seepd.toml"
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the hub (fast-link side).
    Hub,
    /// Run the edge (slow-link side).
    Edge,
    /// Inspect or create the config file.
    #[command(subcommand)]
    Config(ConfigCommand),
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Write a config file with every default spelled out.
    Init {
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
    },
    /// Check that the config file parses.
    Check,
    /// Print the effective config (file merged over defaults).
    Show,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Hub => {
            let config = load_or_default(&cli.config)?;
            init_logging(&config);
            seepd_hub::run(&config, shutdown_signal()).await?;
        }
        Command::Edge => {
            let config = load_or_default(&cli.config)?;
            init_logging(&config);
            seepd_edge::run(&config, shutdown_signal()).await?;
        }
        Command::Config(cmd) => config_command(&cli.config, cmd)?,
    }
    Ok(())
}

fn config_command(path: &Path, cmd: ConfigCommand) -> Result<()> {
    match cmd {
        ConfigCommand::Init { force } => {
            if path.exists() && !force {
                bail!(
                    "{} already exists (use --force to overwrite)",
                    path.display()
                );
            }
            std::fs::write(path, Config::default().to_toml_string()?)
                .with_context(|| format!("writing {}", path.display()))?;
            println!("wrote {}", path.display());
        }
        ConfigCommand::Check => {
            Config::load(path)?;
            println!("{} is valid", path.display());
        }
        ConfigCommand::Show => {
            print!("{}", load_or_default(path)?.to_toml_string()?);
        }
    }
    Ok(())
}

/// Loads the config, falling back to defaults only when the file is absent.
/// A file that exists but is invalid is always an error.
fn load_or_default(path: &Path) -> Result<Config> {
    if path.exists() {
        Ok(Config::load(path)?)
    } else {
        Ok(Config::default())
    }
}

fn init_logging(config: &Config) {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&config.general.log));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn shutdown_signal() {
    if let Err(err) = tokio::signal::ctrl_c().await {
        tracing::error!(%err, "cannot listen for Ctrl-C; shutting down");
    }
}
