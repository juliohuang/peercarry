//! Windows HKCU Run registry installer for `peercarry install-service`.

use anyhow::{anyhow, Result};

use super::{run_quiet, self_path, tray_path};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "peercarry";

pub(crate) async fn install() -> Result<()> {
    let program = tray_path().unwrap_or_else(self_path);
    let out = run_quiet(
        "reg",
        &[
            "add",
            RUN_KEY,
            "/v",
            VALUE_NAME,
            "/t",
            "REG_SZ",
            "/d",
            &format!("\"{}\"", program.display()),
            "/f",
        ],
    )
    .await?;
    if !out.status.success() {
        return Err(anyhow!(
            "reg add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    println!(
        "installed login entry for {} (HKCU ...\\Run)",
        program.display()
    );
    println!("it starts at your next login");
    Ok(())
}

pub(crate) async fn remove() -> Result<()> {
    let out = run_quiet("reg", &["delete", RUN_KEY, "/v", VALUE_NAME, "/f"]).await?;
    if out.status.success() {
        println!("removed login entry");
    } else {
        println!("nothing to remove");
    }
    Ok(())
}
