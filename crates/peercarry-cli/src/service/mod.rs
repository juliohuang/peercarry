//! Cross-platform auto-start service installation helpers.

use std::path::PathBuf;

use anyhow::{Context, Result};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
pub(crate) use linux::{install, remove};
#[cfg(target_os = "macos")]
pub(crate) use macos::{install, remove};
#[cfg(target_os = "windows")]
pub(crate) use windows::{install, remove};

/// Absolute path of this binary.
pub(super) fn self_path() -> PathBuf {
    std::env::current_exe().expect("current_exe is always available")
}

/// The tray app next to this binary, if present. It bundles the HTTP service,
/// so on GUI platforms it is the preferred thing to auto-start.
///
/// Only the launchd and registry installers need it: the systemd unit runs
/// `peercarry serve` directly, so the helper would be dead code on Linux.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn tray_path() -> Option<PathBuf> {
    let exe = self_path();
    let name = if cfg!(windows) {
        "peercarry-tray.exe"
    } else {
        "peercarry-tray"
    };
    let sibling = exe.with_file_name(name);
    if sibling.exists() {
        return Some(sibling);
    }
    // Common install locations outside of the release directory.
    let candidates = [
        PathBuf::from("/usr/local/bin").join(name),
        dirs::home_dir()?.join(".local/bin").join(name),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub(super) async fn run_quiet(program: &str, args: &[&str]) -> Result<std::process::Output> {
    tokio::process::Command::new(program)
        .args(args)
        .output()
        .await
        .with_context(|| format!("cannot execute {program}"))
}

/// Resolve `~`-relative paths for display.
#[cfg(not(windows))]
pub(super) fn display_path(path: &std::path::Path) -> String {
    if let Some(home) = dirs::home_dir() {
        if let Ok(rest) = path.strip_prefix(&home) {
            return format!("~/{}", rest.display());
        }
    }
    path.display().to_string()
}
