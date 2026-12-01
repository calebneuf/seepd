//! `seepd`: the command-line entry point for both roles.

mod hub_client;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use seepd_core::units::human_secs;
use seepd_core::{ByteSize, Config, HumanDuration, Rate};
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
    /// Show what has been seeped so far, link rate, and ETA.
    Status,
    /// Pause seeping, e.g. `seepd edge pause 2h`. No duration pauses until
    /// `seepd edge resume`. Takes effect within a few seconds.
    Pause {
        /// How long, like `30m`, `2h`, `1h30m`.
        duration: Option<HumanDuration>,
    },
    /// Resume after a pause.
    Resume,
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
            run_edge(&config).await?;
        }
        EdgeCommand::Pair { ticket, name } => {
            init_logging(&config);
            let ticket: PairTicket = ticket.parse()?;
            let name = name.unwrap_or_else(default_edge_name);
            seepd_edge::pair(&config, &ticket, &name).await?;
            println!("paired with hub {}", ticket.hub.id);
        }
        EdgeCommand::Status => print_edge_status(&seepd_edge::status(&config)?),
        EdgeCommand::Pause { duration } => {
            seepd_edge::pause(&config, duration.map(|d| d.0))?;
            match duration {
                Some(d) => println!("paused for {d}"),
                None => println!("paused until `seepd edge resume`"),
            }
        }
        EdgeCommand::Resume => {
            seepd_edge::resume(&config)?;
            println!("resumed");
        }
    }
    Ok(())
}

fn print_edge_status(status: &seepd_edge::EdgeStatus) {
    match &status.hub {
        Some(hub) => println!("hub: {hub}"),
        None => println!("hub: not paired (run `seepd edge pair <ticket>`)"),
    }
    println!("library: {}", status.library.display());
    match status.paused_until {
        Some(seepd_edge::PAUSED_INDEFINITELY) => {
            println!("paused: until `seepd edge resume`");
        }
        Some(until) => println!(
            "paused: {} more",
            human_secs(u64::try_from(until - status.now).unwrap_or(0))
        ),
        None => {}
    }
    match &status.link {
        Some(link) if link.is_fresh(status.now) && link.state == "paused" => {
            println!("link: paused, no data moving");
        }
        Some(link) if link.is_fresh(status.now) && link.state == "offline" => {
            println!(
                "link: can't reach the hub, retrying ({})",
                link.error.as_deref().unwrap_or("no details")
            );
        }
        Some(link) if link.is_fresh(status.now) => {
            let mut line = format!(
                "link: {}, receiving {} (allowed {} of {} cap)",
                link.state,
                Rate(link.throughput_bps).human(),
                Rate(link.rate_bps).human(),
                Rate(link.ceiling_bps).human(),
            );
            if let (Some(rtt), Some(base)) = (link.rtt_ms, link.base_rtt_ms) {
                line.push_str(&format!(", rtt {rtt} ms (base {base} ms)"));
            }
            println!("{line}");
        }
        Some(link) => println!(
            "link: seeper not running (last seen {} ago)",
            human_secs(u64::try_from(status.now - link.updated_at).unwrap_or(0))
        ),
        None => println!("link: seeper has not run yet"),
    }
    if let Some(eta) = status.eta_secs() {
        println!("eta: {} for everything queued", human_secs(eta));
    }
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

/// Runs the seeper and, unless disabled, the edge page beside it. The page
/// is a convenience: if it fails (say, its port is taken) seeping continues.
async fn run_edge(config: &Config) -> Result<()> {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let page = config.edge.ui.enabled.then(|| {
        let mut stopped = stopped.clone();
        let config = config.clone();
        tokio::spawn(async move {
            let until_stopped = async move {
                let _ = stopped.wait_for(|s| *s).await;
            };
            if let Err(err) = seepd_web::serve_edge(config, until_stopped).await {
                tracing::error!("edge page stopped: {err:#}");
            }
        })
    });
    let result = seepd_edge::run(config, shutdown_signal()).await;
    stop.send(true).ok();
    if let Some(page) = page {
        page.await.ok();
    }
    result
}

/// Resolves on Ctrl-C, or on SIGTERM (what systemd and Docker send) on Unix.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "cannot listen for Ctrl-C; shutting down");
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    () = ctrl_c => {}
                    _ = term.recv() => tracing::info!("SIGTERM received; shutting down"),
                }
            }
            Err(err) => {
                tracing::warn!(%err, "cannot listen for SIGTERM; Ctrl-C only");
                ctrl_c.await;
            }
        }
    }
    #[cfg(not(unix))]
    ctrl_c.await;
}
