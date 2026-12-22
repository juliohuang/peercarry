//! Legacy `/v1/config` endpoints, config validation, and process restart handoff.

use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::protocol;

use super::AppState;

/// Current configuration for the settings page. Loopback only: the file on
/// disk is readable by the local user anyway, `auth_token` included.
pub(super) async fn get_config(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.config.as_ref().clone())
}

/// Empty optional values mean "unset" everywhere in the TOML file; a text
/// field cleared in the settings page arrives as "".
fn normalize_config(config: &mut Config) {
    fn trim(value: &mut Option<String>) {
        *value = value
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    trim(&mut config.node.name);
    trim(&mut config.network.bind);
    trim(&mut config.network.auth_token);
    if config
        .storage
        .download_dir
        .as_ref()
        .is_some_and(|d| d.as_os_str().is_empty())
    {
        config.storage.download_dir = None;
    }
    if config
        .storage
        .data_dir
        .as_ref()
        .is_some_and(|d| d.as_os_str().is_empty())
    {
        config.storage.data_dir = None;
    }
    for app in &mut config.apps {
        app.name = app.name.trim().to_string();
    }
}

pub(crate) fn validate_config(config: &Config) -> std::result::Result<(), String> {
    if config
        .ai_token
        .as_deref()
        .is_some_and(|t| !t.is_empty() && t.len() < 32)
    {
        return Err("AI shared token must contain at least 32 characters".into());
    }
    config.mobile.validate()?;
    if config.network.port == 0 {
        return Err("port must not be 0".into());
    }
    if config.limits.inline_image_bytes == 0
        || config.limits.inline_text_bytes == 0
        || config.limits.max_transfer_bytes == 0
    {
        return Err("byte limits must be positive".into());
    }
    if config.storage.history_limit == 0 {
        return Err("history limit must be positive".into());
    }
    if config.storage.thumbnail_px == 0 {
        return Err("thumbnail size must be positive".into());
    }
    let mut seen = std::collections::HashSet::new();
    for app in &config.apps {
        if app.name.is_empty() {
            return Err("app name must not be empty".into());
        }
        if app.path.as_os_str().is_empty() {
            return Err(format!("app '{}' needs a path", app.name));
        }
        if !seen.insert(app.name.to_lowercase()) {
            return Err(format!("duplicate app name: {}", app.name));
        }
    }
    Ok(())
}

/// Save the settings page's edits to config.toml. The download folder also
/// applies to the running service; everything else needs a restart because
/// it is read once at startup.
pub(super) async fn put_config(
    State(state): State<AppState>,
    Json(mut config): Json<Config>,
) -> Response {
    normalize_config(&mut config);
    if let Err(e) = validate_config(&config) {
        return (StatusCode::BAD_REQUEST, e).into_response();
    }
    if let Err(e) = config.save() {
        tracing::error!("config save failed: {e}");
        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
    }
    match &config.storage.download_dir {
        Some(dir) => state.engine.set_download_dir(dir.clone()),
        None => state.engine.clear_download_dir(),
    }
    tracing::info!("configuration updated from the settings page");
    Json(protocol::ConfigSaved {
        ok: true,
        restart_recommended: true,
    })
    .into_response()
}

/// `POST /v1/actions/restart` - hand the service over to a fresh process so
/// startup-time config takes effect. Preserve the launch mode and identify
/// this process so the successor waits for all of its handles to close.
pub(crate) async fn action_restart() -> Response {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("cannot resolve exe: {e}"),
            )
                .into_response()
        }
    };
    let Some(parent) = RestartParent::current() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "cannot identify restart parent",
        )
            .into_response();
    };
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error":"restart_pending", "message":"Restart already requested."
            })),
        )
            .into_response();
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let mut cmd = restart_command(&exe, &arguments, parent);
    match cmd.spawn() {
        Ok(_) => {
            // Give the response time to reach the browser before the
            // listener and the store lock go away.
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                std::process::exit(0);
            });
            Json(protocol::RestartResponse { ok: true }).into_response()
        }
        Err(e) => {
            PENDING.store(false, Ordering::Release);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("spawn failed: {e}"),
            )
                .into_response()
        }
    }
}

pub(super) const RESTART_PARENT_PID: &str = "PEERCARRY_RESTART_PARENT_PID";
pub(super) const RESTART_PARENT_START: &str = "PEERCARRY_RESTART_PARENT_START";

#[derive(Clone, Copy)]
pub(super) struct RestartParent {
    pub(super) pid: u32,
    pub(super) started_at: u64,
}

impl RestartParent {
    fn current() -> Option<Self> {
        let pid = std::process::id();
        let mut system = sysinfo::System::new();
        let process_id = sysinfo::Pid::from_u32(pid);
        system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[process_id]),
            true,
            sysinfo::ProcessRefreshKind::nothing(),
        );
        let started_at = system.process(process_id)?.start_time();
        (started_at > 0).then_some(Self { pid, started_at })
    }

    pub(super) fn parse(pid: Option<&str>, started_at: Option<&str>) -> Result<Option<Self>> {
        match (pid, started_at) {
            (None, None) => Ok(None),
            (Some(pid), Some(started_at)) => {
                let pid = pid.parse::<u32>().ok().filter(|value| *value > 0);
                let started_at = started_at.parse::<u64>().ok().filter(|value| *value > 0);
                match (pid, started_at) {
                    (Some(pid), Some(started_at)) => Ok(Some(Self { pid, started_at })),
                    _ => Err(Error::Network("invalid restart handoff".into())),
                }
            }
            _ => Err(Error::Network("incomplete restart handoff".into())),
        }
    }
}

pub(super) fn restart_command(
    executable: &Path,
    arguments: &[OsString],
    parent: RestartParent,
) -> std::process::Command {
    let mut command = std::process::Command::new(executable);
    command
        .args(arguments)
        .env("PEERCARRY_RESTART", "1")
        .env(RESTART_PARENT_PID, parent.pid.to_string())
        .env(RESTART_PARENT_START, parent.started_at.to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

/// Block until the local daemon port can be bound again, i.e. the previous
/// process has released it. Part of the self-restart handoff: the fresh
/// process starts while the old one is still finishing its exit, and must
/// not race it for the listener or the store lock.
pub fn wait_for_local_port(port: u16, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
        if std::time::Instant::now() >= deadline {
            tracing::warn!("port {port} still busy after {timeout:?}, starting anyway");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// Wait before opening redb in a replacement process. A saved configuration
/// may change the listen address, so the previous process identity, rather
/// than the new port, is authoritative. Legacy launches without a parent
/// identity retain a bounded port-based fallback.
pub fn wait_for_restart_handoff(port: u16, timeout: std::time::Duration) -> Result<()> {
    let pid = std::env::var(RESTART_PARENT_PID);
    let started_at = std::env::var(RESTART_PARENT_START);
    // Consume launch-only context; later tool/update subprocesses must not
    // inherit the identity of an earlier restart generation.
    std::env::remove_var(RESTART_PARENT_PID);
    std::env::remove_var(RESTART_PARENT_START);
    std::env::remove_var("PEERCARRY_RESTART");
    let optional = |value: std::result::Result<String, std::env::VarError>| match value {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(Error::Network("invalid restart handoff".into())),
    };
    let pid = optional(pid)?;
    let started_at = optional(started_at)?;
    let parent = RestartParent::parse(pid.as_deref(), started_at.as_deref())?;
    let deadline = std::time::Instant::now() + timeout;
    if let Some(parent) = parent {
        if parent.pid == std::process::id() {
            return Err(Error::Network(
                "restart parent cannot be this process".into(),
            ));
        }
        let mut system = sysinfo::System::new();
        let process_id = sysinfo::Pid::from_u32(parent.pid);
        loop {
            system.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::Some(&[process_id]),
                true,
                sysinfo::ProcessRefreshKind::nothing(),
            );
            let still_alive = system.process(process_id).is_some_and(|process| {
                (process.start_time() == parent.started_at || process.start_time() == 0)
                    && process.status() != sysinfo::ProcessStatus::Zombie
            });
            if !still_alive {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err(Error::Network(
                    "previous process did not exit before restart deadline".into(),
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
        if std::time::Instant::now() >= deadline {
            return Err(Error::Network(
                "previous listener did not close before restart deadline".into(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}
