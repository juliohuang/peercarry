//! Command-line argument definitions for `peercarry`.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::ai;

#[derive(Parser)]
#[command(
    name = "peercarry",
    version,
    about = "Manual, peer-to-peer clipboard sharing across a Tailscale tailnet",
    long_about = "Nothing is synced automatically. Capture with `peercarry push`, then pull with `peercarry pull` on another machine."
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Commands,

    /// Machine readable output.
    #[arg(long, global = true)]
    pub(crate) json: bool,

    /// Repeat for more detail (-v info, -vv debug).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub(crate) verbose: u8,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Discover and bind AI tool notification hooks.
    Ai {
        #[command(subcommand)]
        command: ai::Args,
    },
    /// Run the daemon that serves this machine's clipboard history.
    Serve,

    /// Capture the current system clipboard into the local history.
    #[command(alias = "capture")]
    Push,

    /// List entries from this machine and every online peer.
    List {
        /// Max entries per machine.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Only show this machine's history.
        #[arg(long)]
        local: bool,
        /// Filter by kind: text, image or files.
        #[arg(long)]
        kind: Option<String>,
    },

    /// Search the aggregated timeline across every machine.
    ///
    /// Words are ANDed, matching case-insensitively against previews,
    /// inline text, file names and device names.
    ///
    /// The same view lives in the browser: `http://127.0.0.1:<port>/`.
    Search {
        /// Words to look for.
        #[arg(value_name = "WORD")]
        words: Vec<String>,
        /// Max entries per machine.
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },

    /// Show one entry in full.
    Show { selector: String },

    /// Save an image entry's preview and print where it landed.
    ///
    /// Handy for a quick look: `open "$(peercarry thumb 3)"`.
    Thumb {
        selector: String,
        /// Write here instead of the download directory.
        #[arg(long, short)]
        out: Option<PathBuf>,
    },

    /// Copy an entry onto this machine's clipboard.
    ///
    /// SELECTOR is a list index (1-based), an id prefix, or omitted for the
    /// newest entry in the aggregated list.
    Pull { selector: Option<String> },

    /// Capture (or resend) and push to peers.
    ///
    /// With no HOST the entry goes to every online peer. Peers only record the
    /// entry; they fetch the bytes when someone actually pulls it.
    Send {
        /// Host name or DNS name fragment. Omit to broadcast.
        host: Option<String>,
        /// Resend an existing entry instead of capturing the clipboard.
        #[arg(long)]
        id: Option<String>,
        /// Send these files/directories instead of the clipboard contents.
        /// Repeatable: --file a.pdf --file notes.txt
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<PathBuf>,
    },

    /// List desktop machines in the tailnet and whether they answer.
    Peers,

    /// Show daemon, tailnet and history status.
    Status,

    /// Forget one entry from the local history.
    Delete { selector: String },

    /// Pin an entry so `clear` and history pruning skip it.
    ///
    /// Remote entries are copied into the local history first. Undo with
    /// `peercarry pin --off`.
    Pin {
        selector: String,
        /// Unpin instead of pin.
        #[arg(long)]
        off: bool,
    },

    /// Drop the entire local history (pinned entries survive).
    Clear {
        #[arg(long)]
        yes: bool,
    },

    /// Drop older copies of the same content, keeping the newest of each.
    /// Pinned entries are never removed.
    Dedupe,

    /// Print the active configuration.
    Config {
        /// Write a default config file if none exists.
        #[arg(long)]
        init: bool,
    },

    /// Rename this node as it appears to you and to other machines.
    ///
    /// Defaults to the hostname. Entries already in the history keep the
    /// name they were captured under; they stay recognised as local
    /// through the Tailscale node id.
    Rename {
        /// New name for this node.
        name: Option<String>,
        /// Drop the override and use the hostname again.
        #[arg(long)]
        clear: bool,
    },

    /// Print or change the folder that receives pulled files.
    ///
    /// `peercarry download-dir` prints the current folder;
    /// `peercarry download-dir D:\recv` sets (and creates) it;
    /// `peercarry download-dir --reset` returns to ~/Downloads/peercarry.
    DownloadDir {
        /// New download folder. Omit to print the current one.
        path: Option<PathBuf>,
        /// Back to the platform default (~/Downloads/peercarry).
        #[arg(long)]
        reset: bool,
    },

    /// Launch a registered app.
    ///
    /// `peercarry launch chrome` starts it on this machine;
    /// `peercarry launch chrome --on legion` asks the peer to start its copy.
    /// Peers can only launch apps registered in the target's `[[apps]]`
    /// config, and only when that machine enables allow_remote_launch.
    Launch {
        /// App name as registered on the target machine.
        name: String,
        /// Launch on this peer (host name fragment) instead of locally.
        #[arg(long)]
        on: Option<String>,
    },

    /// Show the apps this machine offers and what online peers offer.
    ///
    /// Manage the local list with `peercarry apps add` / `peercarry apps remove`.
    Apps {
        #[command(subcommand)]
        command: Option<AppsCommands>,
    },

    /// Install (or with --remove, uninstall) the auto-start service.
    ///
    /// macOS: a LaunchAgent for the tray app (falls back to `peercarry serve`).
    /// Linux: a systemd user unit running `peercarry serve`.
    /// Windows: an HKCU Run entry for the tray app.
    InstallService {
        /// Remove the service instead of installing it.
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum AppsCommands {
    /// Register an app this machine offers for launching.
    ///
    /// Example: `peercarry apps add chrome "C:\\Program Files\\...\\chrome.exe"`
    /// The path is stored as given; peers launch it by name only.
    Add {
        /// Short name peers will refer to it by (no colons/whitespace).
        name: String,
        /// Executable path on this machine.
        path: PathBuf,
        /// Fixed arguments, stored with the registration.
        args: Vec<String>,
    },

    /// Remove a registered app.
    Remove { name: String },
}
