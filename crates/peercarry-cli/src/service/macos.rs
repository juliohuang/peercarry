//! macOS LaunchAgent installer for `peercarry install-service`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{display_path, run_quiet, self_path, tray_path};

const LABEL: &str = "cn.peercarry";

extern "C" {
    fn getuid() -> u32;
}

fn uid() -> u32 {
    unsafe { getuid() }
}

fn plist_path() -> PathBuf {
    dirs::home_dir()
        .expect("home dir exists")
        .join("Library/LaunchAgents/cn.peercarry.plist")
}

fn plist_contents(program: &Path, log: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key><false/>
  </dict>
  <key>ProcessType</key><string>Interactive</string>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>StandardOutPath</key><string>{}</string>
  <key>StandardErrorPath</key><string>{}</string>
</dict>
</plist>
"#,
        program.display(),
        log.display(),
        log.display()
    )
}

/// LaunchAgents is not always on disk, and launchd wants a file it can
/// read without any ACL surprises.
fn prepare_dir(path: &Path) -> Result<()> {
    let dir = path.parent().expect("plist has a parent");
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

pub(crate) async fn install() -> Result<()> {
    let program = tray_path().unwrap_or_else(self_path);
    let log = peercarry_core::paths::data_dir().join("service.log");
    let path = plist_path();
    prepare_dir(&path)?;
    std::fs::write(&path, plist_contents(&program, &log))?;

    // A stale registration would make bootstrap fail with EIO.
    let uid = uid();
    let _ = run_quiet("launchctl", &["bootout", &format!("gui/{uid}/{LABEL}")]).await;

    match run_quiet(
        "launchctl",
        &[
            "bootstrap",
            &format!("gui/{uid}"),
            &path.display().to_string(),
        ],
    )
    .await
    {
        Ok(out) if out.status.success() => {
            println!("installed {} ({})", display_path(&path), program.display());
            println!("service started - it will also run at every login");
        }
        _ => {
            println!("installed {} ({})", display_path(&path), program.display());
            println!();
            println!("launchd did not accept the registration from this session.");
            println!("Run this once in your own terminal to activate it:");
            println!();
            println!("  launchctl bootstrap gui/{uid} {}", display_path(&path));
        }
    }
    Ok(())
}

pub(crate) async fn remove() -> Result<()> {
    let uid = uid();
    let _ = run_quiet("launchctl", &["bootout", &format!("gui/{uid}/{LABEL}")]).await;
    match std::fs::remove_file(plist_path()) {
        Ok(()) => println!("removed {}", display_path(&plist_path())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("nothing to remove");
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
