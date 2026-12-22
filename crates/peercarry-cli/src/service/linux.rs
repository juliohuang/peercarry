//! Linux systemd user unit installer for `peercarry install-service`.

use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{display_path, run_quiet, self_path};

/// A daemon started by systemd runs outside the graphical session, so
/// `DISPLAY` / `WAYLAND_DISPLAY` are not in its environment and arboard
/// could never touch the clipboard. This launcher re-attaches to whichever
/// display sockets exist at start time.
fn launcher_contents(program: &Path) -> String {
    format!(
        r#"#!/bin/sh
# peercarry service launcher: attach to the active graphical session if present
u="${{XDG_RUNTIME_DIR:-/run/user/$(id -u)}}"
export XDG_RUNTIME_DIR="$u"
if [ -z "$WAYLAND_DISPLAY" ]; then
    for w in "$u"/wayland-*; do
        [ -S "$w" ] || continue
        WAYLAND_DISPLAY="${{w##*/}}"
        export WAYLAND_DISPLAY
        break
    done
fi
if [ -z "$DISPLAY" ]; then
    for x in /tmp/.X11-unix/X*; do
        [ -S "$x" ] || continue
        DISPLAY=":${{x#/tmp/.X11-unix/X}}"
        export DISPLAY
        break
    done
fi
if [ -z "$XAUTHORITY" ]; then
    for a in "$u"/.mutter-Xwaylandauth-* "$HOME/.Xauthority" "$u/gdm/Xauthority"; do
        [ -f "$a" ] || continue
        XAUTHORITY="$a"
        export XAUTHORITY
        break
    done
fi
exec "{}" serve
"#,
        program.display()
    )
}

fn unit_path() -> PathBuf {
    dirs::home_dir()
        .expect("home dir exists")
        .join(".config/systemd/user/peercarry.service")
}

fn launcher_path() -> PathBuf {
    dirs::home_dir()
        .expect("home dir exists")
        .join(".local/bin/peercarry-serve.sh")
}

fn unit_contents(launcher: &Path) -> String {
    format!(
        r#"[Unit]
Description=peercarry daemon
# Clipboard access only exists inside a graphical session, so the daemon
# follows it: it starts when you log into the desktop and stops on logout.
PartOf=graphical-session.target
After=graphical-session.target

[Service]
ExecStart={}
Restart=on-failure

[Install]
WantedBy=graphical-session.target
"#,
        launcher.display()
    )
}

pub(crate) async fn install() -> Result<()> {
    let program = self_path();
    let launcher = launcher_path();
    std::fs::create_dir_all(launcher.parent().expect("launcher has a parent"))?;
    std::fs::write(&launcher, launcher_contents(&program))?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))?;

    let path = unit_path();
    std::fs::create_dir_all(path.parent().expect("unit has a parent"))?;
    std::fs::write(&path, unit_contents(&launcher))?;

    let _ = run_quiet("systemctl", &["--user", "daemon-reload"]).await;
    let enabled = run_quiet(
        "systemctl",
        &["--user", "enable", "--now", "peercarry.service"],
    )
    .await;

    match enabled {
        Ok(out) if out.status.success() => {
            let state = run_quiet("systemctl", &["--user", "is-active", "peercarry.service"])
                .await
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            println!("installed {} ({})", display_path(&path), program.display());
            if state == "active" {
                println!("service started - it also starts with every desktop login");
            } else {
                println!();
                println!("no graphical session is running, so the daemon is not started");
                println!("yet. It will start automatically when you log into the desktop.");
                println!("(To run it anyway as a history relay: systemctl --user start peercarry)");
            }
        }
        _ => {
            println!("installed {}", display_path(&path));
            println!();
            println!("systemctl is not usable from this session. Run this once:");
            println!();
            println!("  systemctl --user daemon-reload");
            println!("  systemctl --user enable --now peercarry.service");
        }
    }
    Ok(())
}

pub(crate) async fn remove() -> Result<()> {
    let _ = run_quiet(
        "systemctl",
        &["--user", "disable", "--now", "peercarry.service"],
    )
    .await;
    let mut removed = false;
    for path in [unit_path(), launcher_path()] {
        match std::fs::remove_file(&path) {
            Ok(()) => {
                removed = true;
                println!("removed {}", display_path(&path));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    if removed {
        let _ = run_quiet("systemctl", &["--user", "daemon-reload"]).await;
    } else {
        println!("nothing to remove");
    }
    Ok(())
}
