//! Daemon, node configuration, remote app launch, and service management commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use peercarry_core::client::PeerClient;
use peercarry_core::config::Config;
use peercarry_core::model::Peer;
use peercarry_core::store::Store;

use crate::args::AppsCommands;
use crate::backend::{Backend, LocalDaemon};
use crate::format::truncate;
use crate::service;

pub(crate) async fn cmd_serve(config: Config) -> Result<()> {
    // Wait for the prior process to release its listener and redb lock.
    if std::env::var_os("PEERCARRY_RESTART").is_some() {
        peercarry_core::server::wait_for_restart_handoff(
            config.network.port,
            std::time::Duration::from_secs(10),
        )?;
    }
    let bind = peercarry_core::server::bind_addr(&config).await;
    println!(
        "peercarry {} starting on {bind} (node {:?})",
        env!("CARGO_PKG_VERSION"),
        config.display_name()
    );

    let store = Arc::new(Store::open_default()?);
    peercarry_core::server::serve(Arc::new(config), store).await?;
    Ok(())
}

pub(crate) async fn cmd_peers(config: &Config, json: bool) -> Result<()> {
    let peers: Vec<Peer> = peercarry_core::tailscale::peers(config.network.port).await?;
    let client = PeerClient::new(config)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&peers)?);
        return Ok(());
    }

    println!("{:<24} {:<8} {:<10} ADDRESS", "HOST", "OS", "STATE");
    for peer in &peers {
        let addr = peer.addr_with_port(config.network.port).unwrap_or_default();
        let state = if !peer.online {
            "offline".to_string()
        } else if client.is_alive(&addr).await {
            "online".to_string()
        } else {
            "no daemon".to_string()
        };
        println!(
            "{:<24} {:<8} {:<10} {}",
            truncate(&peer.host, 24),
            peer.os,
            state,
            addr
        );
    }
    if peers.is_empty() {
        println!("(no desktop peers - is Tailscale running?)");
    }
    Ok(())
}

pub(crate) async fn cmd_status(config: &Config, backend: &Backend) -> Result<()> {
    let self_ip = peercarry_core::tailscale::self_ipv4().await.ok().flatten();
    let daemon = LocalDaemon::discover(config.network.port, config.network.auth_token.clone())
        .await
        .is_some();

    let local_count = match backend {
        Backend::Daemon(d) => d.list(usize::MAX).await.map(|e| e.len()).unwrap_or(0),
        Backend::Direct(e) => e.store.list(usize::MAX, None).map(|e| e.len()).unwrap_or(0),
    };

    let peers = peercarry_core::tailscale::peers(config.network.port)
        .await
        .unwrap_or_default();

    println!("node          {}", config.display_name());
    println!("tailscale ip  {}", self_ip.unwrap_or_else(|| "-".into()));
    println!("port          {}", config.network.port);
    println!(
        "daemon        {}",
        if daemon { "running" } else { "stopped" }
    );
    println!("entries       {local_count}");
    println!(
        "peers         {} ({} online)",
        peers.len(),
        peers.iter().filter(|p| p.online).count()
    );
    println!(
        "data dir      {}",
        peercarry_core::paths::data_dir().display()
    );
    println!("downloads     {}", config.download_dir().display());
    Ok(())
}

/// Set (or clear) this node's display name.
pub(crate) async fn cmd_rename(config: &Config, name: Option<&str>, clear: bool) -> Result<()> {
    let before = config.display_name();

    let chosen = match (name, clear) {
        (Some(_), true) => return Err(anyhow!("pass a name or --clear, not both")),
        (Some(raw), false) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(anyhow!("name cannot be empty"));
            }
            Some(trimmed.to_string())
        }
        (None, true) => None,
        (None, false) => return Err(anyhow!("give a name, or --clear to use the hostname again")),
    };

    let mut updated = config.clone();
    updated.node.name = chosen;
    updated.save()?;

    println!("{}  ->  {}", before, updated.display_name());
    println!(
        "written to {}",
        peercarry_core::paths::config_path().display()
    );
    // The name is part of the origin advertised at startup, so a running
    // daemon keeps the old one until it is restarted.
    println!("restart the service to apply it:");
    if cfg!(target_os = "macos") {
        println!("  launchctl kickstart gui/$(id -u)/cn.peercarry");
    } else if cfg!(target_os = "linux") {
        println!("  systemctl --user restart peercarry");
    } else {
        println!("  quit and reopen peercarry-tray");
    }
    Ok(())
}

/// Print or change the folder that receives pulled files.
pub(crate) async fn cmd_download_dir(
    config: &Config,
    path: Option<&Path>,
    reset: bool,
) -> Result<()> {
    if path.is_none() && !reset {
        println!("{}", config.download_dir().display());
        return Ok(());
    }
    if path.is_some() && reset {
        return Err(anyhow!("pass a path or --reset, not both"));
    }

    let before = config.download_dir();
    let mut updated = config.clone();
    updated.storage.download_dir = match path {
        Some(raw) => {
            // Store an absolute path so a daemon started from another
            // directory resolves the same folder.
            let absolute = if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                std::env::current_dir()?.join(raw)
            };
            std::fs::create_dir_all(&absolute)
                .with_context(|| format!("cannot create {}", absolute.display()))?;
            Some(absolute)
        }
        None => None,
    };
    updated.save()?;

    println!(
        "{}  ->  {}",
        before.display(),
        updated.download_dir().display()
    );
    println!(
        "written to {}",
        peercarry_core::paths::config_path().display()
    );
    // A running daemon keeps its copy of the config in memory.
    println!("restart the service to apply it to tray/daemon pulls:");
    if cfg!(target_os = "macos") {
        println!("  launchctl kickstart gui/$(id -u)/cn.peercarry");
    } else if cfg!(target_os = "linux") {
        println!("  systemctl --user restart peercarry");
    } else {
        println!("  quit and reopen peercarry-tray");
    }
    Ok(())
}

/// Launch a registered app here, or ask a peer to launch its copy.
pub(crate) async fn cmd_launch(
    backend: &Backend,
    config: &Config,
    name: &str,
    on: Option<&str>,
) -> Result<()> {
    let detail = match on {
        // Straight to the peer: the local daemon has no role in a remote
        // launch, and this works even while no daemon runs here.
        Some(host) => {
            let client = PeerClient::new(config)?;
            client.launch_on(host, name).await?
        }
        None => match backend {
            Backend::Daemon(daemon) => daemon.launch(name).await?,
            Backend::Direct(engine) => engine.launch_app(name)?,
        },
    };
    println!("{detail}");
    Ok(())
}

/// Print the local app registry and what online peers advertise.
pub(crate) async fn cmd_apps(config: &Config, command: Option<AppsCommands>) -> Result<()> {
    match command {
        Some(AppsCommands::Add { name, path, args }) => {
            return cmd_apps_add(config, name, path, args).await;
        }
        Some(AppsCommands::Remove { name }) => {
            return cmd_apps_remove(config, &name).await;
        }
        None => {}
    }

    println!("local:");
    if config.apps.is_empty() {
        println!("  (none - `peercarry apps add <name> <path>` registers one)");
    }
    for app in &config.apps {
        let args = app.args.join(" ");
        println!(
            "  {} -> {}{}",
            app.name,
            app.path.display(),
            if args.is_empty() {
                String::new()
            } else {
                format!(" {args}")
            }
        );
    }

    let client = PeerClient::new(config)?;
    let remote = client.remote_apps().await;
    if !remote.is_empty() {
        println!("peers (launch with `peercarry launch <name> --on <host>`):");
        for (host, apps) in remote {
            println!("  {}: {}", host, apps.join(", "));
        }
    } else {
        println!("peers: none advertise launchable apps");
    }
    Ok(())
}

/// Validate and store one `[[apps]]` entry.
async fn cmd_apps_add(
    config: &Config,
    name: String,
    path: PathBuf,
    args: Vec<String>,
) -> Result<()> {
    if name.is_empty() || name.contains(':') || name.split_whitespace().count() != 1 {
        return Err(anyhow!(
            "app name must be non-empty and free of colons and whitespace"
        ));
    }
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    if !absolute.exists() {
        return Err(anyhow!("{} does not exist", absolute.display()));
    }

    let mut updated = config.clone();
    let entry = peercarry_core::config::AppEntry {
        name: name.clone(),
        path: absolute,
        args,
    };
    // Re-adding a name replaces the old registration.
    updated.apps.retain(|a| !a.name.eq_ignore_ascii_case(&name));
    updated.apps.push(entry);
    updated.save()?;

    println!("registered {name} (peers can launch it once allow_remote_launch is on)");
    Ok(())
}

async fn cmd_apps_remove(config: &Config, name: &str) -> Result<()> {
    let mut updated = config.clone();
    let before = updated.apps.len();
    updated.apps.retain(|a| !a.name.eq_ignore_ascii_case(name));
    if updated.apps.len() == before {
        return Err(anyhow!("no app named {name:?} is registered here"));
    }
    updated.save()?;
    println!("removed {name}");
    Ok(())
}

pub(crate) async fn cmd_install_service(remove: bool) -> Result<()> {
    if remove {
        service::remove().await
    } else {
        service::install().await
    }
}
