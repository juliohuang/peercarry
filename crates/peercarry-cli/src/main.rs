//! `peercarry` - command line interface for peercarry.
//!
//! Works two ways:
//!
//! * against a running daemon (`peercarry serve`) - the normal case, and the only way
//!   to use the tray app at the same time, since redb locks the store
//!   exclusively;
//! * directly against the local store when no daemon is running.

mod ai;
mod args;
mod backend;
mod commands;
mod format;
mod service;

use anyhow::Result;
use clap::Parser;
use peercarry_core::config::Config;

use args::{Cli, Commands};
use backend::Backend;
use commands::{
    cmd_apps, cmd_clear, cmd_dedupe, cmd_delete, cmd_download_dir, cmd_install_service, cmd_launch,
    cmd_list, cmd_peers, cmd_pin, cmd_pull, cmd_push, cmd_rename, cmd_search, cmd_send, cmd_serve,
    cmd_status, cmd_thumb,
};
use format::select;

fn init_logging(verbose: u8) {
    let default = match verbose {
        0 => "peercarry_core=warn",
        1 => "peercarry_core=info",
        2 => "peercarry_core=debug",
        _ => "debug",
    };
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| default.to_string());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(cli.verbose);

    let command = match cli.command {
        Commands::Ai { command } => return ai::run(command).await,
        command => command,
    };

    let config = Config::load()?;

    match command {
        Commands::Ai { command } => ai::run(command).await,
        Commands::Serve => cmd_serve(config).await,

        Commands::Push => {
            let backend = Backend::connect(&config).await?;
            cmd_push(&backend, cli.json).await
        }

        Commands::List { limit, local, kind } => {
            let backend = Backend::connect(&config).await?;
            cmd_list(&backend, &config, limit, local, kind.as_deref(), cli.json).await
        }

        Commands::Thumb { selector, out } => {
            let backend = Backend::connect(&config).await?;
            cmd_thumb(&backend, &config, &selector, out.as_deref()).await
        }

        Commands::Search { words, limit } => {
            let backend = Backend::connect(&config).await?;
            cmd_search(&backend, &config, &words, limit, cli.json).await
        }

        Commands::Show { selector } => {
            let backend = Backend::connect(&config).await?;
            let entries = backend.list(&config, 200).await?;
            let entry = select(&entries, Some(&selector))?;
            println!("{}", serde_json::to_string_pretty(entry)?);
            Ok(())
        }

        Commands::Pull { selector } => {
            let backend = Backend::connect(&config).await?;
            cmd_pull(&backend, &config, selector).await
        }

        Commands::Send { host, id, files } => {
            let backend = Backend::connect(&config).await?;
            cmd_send(&backend, &config, host, id, &files, cli.json).await
        }

        Commands::Peers => cmd_peers(&config, cli.json).await,

        Commands::Status => {
            let backend = Backend::connect(&config).await?;
            cmd_status(&config, &backend).await
        }

        Commands::Delete { selector } => {
            let backend = Backend::connect(&config).await?;
            cmd_delete(&backend, &config, &selector).await
        }

        Commands::Pin { selector, off } => {
            let backend = Backend::connect(&config).await?;
            cmd_pin(&backend, &config, &selector, off).await
        }

        Commands::Clear { yes } => {
            let backend = Backend::connect(&config).await?;
            cmd_clear(&backend, yes).await
        }

        Commands::Dedupe => {
            let backend = Backend::connect(&config).await?;
            cmd_dedupe(&backend).await
        }

        Commands::Config { init } => {
            if init {
                config.save()?;
                println!("wrote {}", peercarry_core::paths::config_path().display());
            } else {
                // The active values, not a template: a template reads like
                // the current state and hides whatever you have changed.
                println!("# {}", peercarry_core::paths::config_path().display());
                print!("{}", config.to_toml()?);
            }
            Ok(())
        }

        Commands::Rename { name, clear } => cmd_rename(&config, name.as_deref(), clear).await,

        Commands::DownloadDir { path, reset } => {
            cmd_download_dir(&config, path.as_deref(), reset).await
        }

        Commands::Launch { name, on } => {
            let backend = Backend::connect(&config).await?;
            cmd_launch(&backend, &config, &name, on.as_deref()).await
        }

        Commands::Apps { command } => cmd_apps(&config, command).await,

        Commands::InstallService { remove } => cmd_install_service(remove).await,
    }
}
