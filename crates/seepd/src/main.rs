//! `seepd`: the command-line entry point for both roles.

mod hub_client;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use seepd_core::{ByteSize, Config};
use seepd_link::PairTicket;
use tracing_subscriber::EnvFilter;

use crate::hub_client::HubClient;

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
    /// The hub (fast-link side). Runs the hub when no subcommand is given.
    Hub {
        #[command(subcommand)]
        command: Option<HubCommand>,
    },
    /// The edge (slow-link side). Runs the seeper when no subcommand is given.
    Edge {
        #[command(subcommand)]
        command: Option<EdgeCommand>,
    },
    /// Inspect or create the config file.
    #[command(subcommand)]
    Config(ConfigCommand),
}

#[derive(Debug, Subcommand)]
enum HubCommand {
    /// Run the hub in the foreground.
    Run,
    /// Create a one-time ticket for pairing an edge.
    Pair,
    /// Give the running hub a task.
    #[command(subcommand)]
    Add(AddCommand),
    /// Show the running hub's status.
    Status,
}

#[derive(Debug, Subcommand)]
enum AddCommand {
    /// Publish a file on the hub machine as-is.
    File {
        /// Path to the file, as seen by the hub.
        path: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum EdgeCommand {
    /// Run the seeper in the foreground.
    Run,
    /// Pair with a hub using a ticket from `seepd hub pair`.
    Pair {
        /// The ticket.
        ticket: String,
        /// Name to show on the hub. Defaults to this machine's host name.
        #[arg(long)]
        name: Option<String>,
    },
    /// Show what has been seeped so far.
    Status,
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
    // iroh builds rustls with ring but leaves the process-wide default
    // unset; reqwest needs one. Ignore the error if something set it first.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let cli = Cli::parse();
    match cli.command {
        Command::Hub { command } => {
            hub_command(&cli.config, command.unwrap_or(HubCommand::Run)).await
        }
        Command::Edge { command } => {
            edge_command(&cli.config, command.unwrap_or(EdgeCommand::Run)).await
        }
        Command::Config(cmd) => config_command(&cli.config, cmd),
    }
}

async fn hub_command(config_path: &Path, cmd: HubCommand) -> Result<()> {
    let config = load_or_default(config_path)?;
    let client = || HubClient::new(config.hub.api_listen);
    match cmd {
        HubCommand::Run => {
            init_logging(&config);
            seepd_hub::run(&config, shutdown_signal()).await?;
        }
        HubCommand::Pair => {
            let code = client()?.pair().await?;
            println!(
                "On the edge, run (valid for {} minutes):\n",
                code.expires_in_secs / 60
            );
            println!("  seepd edge pair {}", code.ticket);
        }
        HubCommand::Add(AddCommand::File { path }) => {
            let path = std::path::absolute(&path)
                .with_context(|| format!("resolving {}", path.display()))?;
            let created = client()?.add_file(&path).await?;
            println!("published {} (task {})", path.display(), created.task_id);
        }
        HubCommand::Status => {
            let status = client()?.status().await?;
            println!("node id: {}", status.node_id);
            println!("paired edges: {}", status.peers);
            println!("published items: {}", status.items);
        }
    }
    Ok(())
}

async fn edge_command(config_path: &Path, cmd: EdgeCommand) -> Result<()> {
    let config = load_or_default(config_path)?;
    match cmd {
        EdgeCommand::Run => {
            init_logging(&config);
            seepd_edge::run(&config, shutdown_signal()).await?;
        }
        EdgeCommand::Pair { ticket, name } => {
            init_logging(&config);
            let ticket: PairTicket = ticket.parse()?;
            let name = name.unwrap_or_else(default_edge_name);
            seepd_edge::pair(&config, &ticket, &name).await?;
            println!("paired with hub {}", ticket.hub.id);
        }
        EdgeCommand::Status => print_edge_status(&seepd_edge::status(&config)?),
    }
    Ok(())
}

fn print_edge_status(status: &seepd_edge::EdgeStatus) {
    match &status.hub {
        Some(hub) => println!("hub: {hub}"),
        None => println!("hub: not paired (run `seepd edge pair <ticket>`)"),
    }
    println!("library: {}", status.library.display());
    if status.items.is_empty() {
        println!("no items yet");
        return;
    }
    println!();
    for item in &status.items {
        let percent = item
            .have
            .saturating_mul(100)
            .checked_div(item.size)
            .unwrap_or(100);
        println!(
            "{:>5}  {:<9} {:>3}%  {:>9}  {}",
            item.id,
            item.state,
            percent,
            ByteSize(item.size).human(),
            item.title
        );
    }
}

fn default_edge_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|var| std::env::var(var).ok())
        .unwrap_or_else(|| "edge".to_owned())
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
