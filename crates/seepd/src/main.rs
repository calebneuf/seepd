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
    /// Queue items: `add <module> <id>...`, or `add file <path>` for a file on
    /// the hub machine. Find IDs with `seepd hub browse <module>`.
    Add {
        /// `file`, or a module name from `seepd hub modules`.
        module: String,
        /// Item IDs (or a path for `file`).
        #[arg(required = true)]
        items: Vec<String>,
        /// Transform profile, e.g. `video-480p`, `audio-speech`, or `none` to
        /// send the original. Defaults to the module's `profile`.
        #[arg(short, long)]
        profile: Option<String>,
    },
    /// List configured modules (from `[[hub.module]]` in the config).
    Modules,
    /// List what a module offers. Browse into a folder entry (series,
    /// channel, feed) by passing its ID as the query.
    Browse {
        /// Module name.
        module: String,
        /// Search text or folder ID.
        query: Option<String>,
        /// Most entries to show.
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,
    },
    /// Show recent tasks and their state.
    Tasks {
        /// Most tasks to show.
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: u32,
    },
    /// Show the running hub's status.
    Status,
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
    /// Set the web page's password (prompts for it). Logs out every device.
    Password {
        /// Remove the password: the page is open to the LAN again.
        #[arg(long, conflicts_with = "stdin")]
        clear: bool,
        /// Read the password from the first line of stdin (for scripts).
        #[arg(long)]
        stdin: bool,
    },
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
        HubCommand::Add {
            module,
            items,
            profile,
        } if module == "file" => {
            if profile.is_some() {
                bail!("`add file` publishes as-is; use a `folder` module to apply a profile");
            }
            for path in items {
                let path =
                    std::path::absolute(&path).with_context(|| format!("resolving {path}"))?;
                let created = client()?.add_file(&path).await?;
                println!("published {} (task {})", path.display(), created.task_id);
            }
        }
        HubCommand::Add {
            module,
            items,
            profile,
        } => {
            let created = client()?.add(&module, items, profile).await?;
            let ids: Vec<_> = created.task_ids.iter().map(i64::to_string).collect();
            println!(
                "queued task(s) {}; watch with `seepd hub tasks`",
                ids.join(", ")
            );
        }
        HubCommand::Modules => {
            let modules = client()?.modules().await?;
            if modules.is_empty() {
                println!("no modules configured; add [[hub.module]] tables to the config");
            }
            for m in modules {
                let profile = m
                    .profile
                    .map(|p| format!("  profile={p}"))
                    .unwrap_or_default();
                println!(
                    "{:<14} {:<14} {:<8} {}{profile}",
                    m.name, m.kind, m.transport, m.target
                );
            }
        }
        HubCommand::Browse {
            module,
            query,
            limit,
        } => {
            let entries = client()?.browse(&module, query.as_deref(), limit).await?;
            if entries.is_empty() {
                println!("nothing found");
            }
            for e in &entries {
                let marker = if e.kind == "folder" { "+" } else { " " };
                let size = e.size.map(|s| ByteSize(s).human()).unwrap_or_default();
                let group = e
                    .group
                    .as_deref()
                    .map(|g| format!("  [{g}]"))
                    .unwrap_or_default();
                println!("{marker} {:<24} {:>9}  {}{group}", e.id, size, e.title);
            }
            if entries.iter().any(|e| e.kind == "folder") {
                println!(
                    "
+ = folder: `seepd hub browse {module} <id>` to look inside"
                );
            }
        }
        HubCommand::Tasks { limit } => {
            for t in client()?.tasks(limit).await? {
                let profile = t.profile.map(|p| format!(" -> {p}")).unwrap_or_default();
                println!(
                    "{:>5}  {:<12} {} {}{profile}",
                    t.id,
                    t.state,
                    t.module,
                    t.args.join(" ")
                );
                if let Some(err) = t.error {
                    println!("       {err}");
                }
            }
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
        EdgeCommand::Password { clear: true, .. } => {
            seepd_web::auth::clear_password(&config)?;
            println!("password removed: anyone on the LAN can use the page");
        }
        EdgeCommand::Password { stdin, .. } => {
            let password = if stdin {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                line.trim_end_matches(['\r', '\n']).to_owned()
            } else {
                let first = rpassword::prompt_password("New password: ")?;
                let again = rpassword::prompt_password("Again: ")?;
                if first != again {
                    bail!("the two passwords are different");
                }
                first
            };
            seepd_web::auth::set_password(&config, &password)?;
            println!("password set; every device must log in again");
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
    let link = seepd_edge::HubLink::new();
    let page = config.edge.ui.enabled.then(|| {
        let mut stopped = stopped.clone();
        let config = config.clone();
        let link = link.clone();
        tokio::spawn(async move {
            let until_stopped = async move {
                let _ = stopped.wait_for(|s| *s).await;
            };
            if let Err(err) = seepd_web::serve_edge(config, link, until_stopped).await {
                tracing::error!("edge page stopped: {err:#}");
            }
        })
    });
    let result = seepd_edge::run_with_link(config, link, shutdown_signal()).await;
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
