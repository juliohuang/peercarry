//! Local-only HTTP endpoints for AI monitor overview, receiver selection, and tool binding.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::State;
use axum::{
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use serde_json::{json, Value};

use crate::server::AppState;

use super::state::{group_id, initialize, lock_monitor, save, ReceiverSelection};

pub async fn overview(State(state): State<AppState>) -> impl IntoResponse {
    let mut m = lock_monitor();
    initialize(&mut m);
    let old = (
        m.enabled,
        m.alerts.clone(),
        m.selection.clone(),
        m.sync_devices.clone(),
        m.sync_configured,
        m.dirty,
        m.baseline_pending.clone(),
        m.sync_group.clone(),
    );
    let group = state
        .config
        .ai_token
        .as_deref()
        .filter(|t| t.len() >= 32)
        .map(group_id);
    let group_changed = m.sync_group != group;
    let stale_selection = m
        .selection
        .as_ref()
        .is_some_and(|s| group.as_ref().is_none_or(|g| &s.group != g));
    if stale_selection || group_changed {
        if stale_selection || group.is_none() {
            m.selection = None;
            m.enabled = false;
            m.alerts.clear();
        }
        if group_changed && m.selection.is_none() && m.enabled {
            m.enabled = false;
            m.alerts.clear();
        }
        m.sync_group = group.clone();
        m.baseline_pending.clear();
        m.sync_devices.clear();
        m.sync_configured = group.is_some();
        m.dirty = true;
    } else {
        m.sync_configured = group.is_some();
        if group.is_some() && !old.4 && m.selection.is_none() && m.enabled {
            m.enabled = false;
            m.alerts.clear();
            m.dirty = true;
        }
    }
    m.dirty |= m.sync_configured != old.4;
    if save(&mut m).is_err() {
        m.enabled = old.0;
        m.alerts = old.1;
        m.selection = old.2;
        m.sync_devices = old.3;
        m.sync_configured = old.4;
        m.dirty = old.5;
        m.baseline_pending = old.6;
        m.sync_group = old.7;
    }
    let group_current = m.sync_group == group;
    let selection = m
        .selection
        .as_ref()
        .filter(|s| group.as_ref().is_some_and(|g| &s.group == g));
    let receiver_enabled = if group.is_some() {
        group_current
            && selection.is_some_and(|s| s.enabled && s.device_id == m.device_id)
            && m.enabled
    } else {
        selection.is_none() && m.enabled
    };
    let sync_devices = if group_current {
        m.sync_devices.clone()
    } else {
        BTreeMap::new()
    };
    Json(
        json!({"receiver_enabled":receiver_enabled,"receiver_selection":selection,"receiver_sync":{"status":if group.is_none() {"local_only"} else if !group_current || sync_devices.is_empty() {"pending"} else if sync_devices.values().all(|s| s == "synced") {"synced"} else {"partial"},"devices":sync_devices},"devices":m.devices.values().collect::<Vec<_>>(),"discovery_error":m.discovery_error}),
    )
}

pub async fn receiver(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    // JSON-only endpoint; cross-origin browser POSTs must not toggle alerts.
    if headers.contains_key("origin")
        && !headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "same-origin")
    {
        return (StatusCode::FORBIDDEN, "same-origin request required");
    }
    let Some(enabled) = body["enabled"].as_bool() else {
        return (StatusCode::BAD_REQUEST, "enabled must be boolean");
    };
    let Some(token) = state.config.ai_token.as_deref().filter(|t| t.len() >= 32) else {
        let mut m = lock_monitor();
        initialize(&mut m);
        let old = (
            m.enabled,
            m.alerts.clone(),
            m.dirty,
            m.selection.clone(),
            m.sync_devices.clone(),
            m.sync_configured,
            m.sync_group.clone(),
            m.baseline_pending.clone(),
        );
        m.selection = None;
        m.sync_devices.clear();
        m.alerts.clear();
        m.sync_configured = false;
        m.sync_group = None;
        m.enabled = enabled;
        if enabled {
            m.baseline_pending = m.baseline_sources.clone();
            let device_keys = m.devices.keys().cloned().collect::<Vec<_>>();
            m.baseline_pending.extend(device_keys);
            m.baseline_pending.insert("local".into());
        } else {
            m.baseline_pending.clear();
        }
        m.dirty |= old.0 != m.enabled
            || old.1 != m.alerts
            || old.3 != m.selection
            || old.4 != m.sync_devices
            || old.5 != m.sync_configured
            || old.7 != m.baseline_pending;
        if save(&mut m).is_err() {
            m.enabled = old.0;
            m.alerts = old.1;
            m.dirty = old.2;
            m.selection = old.3;
            m.sync_devices = old.4;
            m.sync_configured = old.5;
            m.sync_group = old.6;
            m.baseline_pending = old.7;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "cannot save receiver setting",
            );
        }
        return (StatusCode::NO_CONTENT, "");
    };
    let mut m = lock_monitor();
    initialize(&mut m);
    let old = (
        m.enabled,
        m.alerts.clone(),
        m.dirty,
        m.selection.clone(),
        m.baseline_pending.clone(),
        m.sync_devices.clone(),
        m.sync_configured,
        m.sync_group.clone(),
    );
    let group = group_id(token);
    if m.selection.as_ref().is_some_and(|s| s.group != group) {
        m.selection = None;
        m.enabled = false;
        m.alerts.clear();
        m.baseline_pending.clear();
        m.sync_devices.clear();
    }
    m.sync_configured = true;
    m.sync_group = Some(group.clone());
    if enabled {
        let counter = m
            .selection
            .as_ref()
            .map(|s| s.counter)
            .unwrap_or(0)
            .saturating_add(1);
        m.selection = Some(ReceiverSelection {
            device_id: m.device_id.clone(),
            display_name: state.config.display_name(),
            counter,
            operation_id: uuid::Uuid::new_v4().to_string(),
            enabled: true,
            group,
        });
        m.enabled = true;
        m.baseline_pending = m.baseline_sources.clone();
        let device_keys = m.devices.keys().cloned().collect::<Vec<_>>();
        m.baseline_pending.extend(device_keys);
        m.baseline_pending.insert("local".into());
        m.alerts.clear();
    } else {
        // A local release only wins when this device currently owns the declaration.
        if let Some(current) = m
            .selection
            .clone()
            .filter(|s| s.enabled && s.device_id == m.device_id)
        {
            m.selection = Some(ReceiverSelection {
                counter: current.counter.saturating_add(1),
                operation_id: uuid::Uuid::new_v4().to_string(),
                enabled: false,
                ..current
            });
        }
        m.enabled = false;
        m.alerts.clear();
    }
    m.dirty = true;
    if save(&mut m).is_err() {
        m.enabled = old.0;
        m.alerts = old.1;
        m.dirty = old.2;
        m.selection = old.3;
        m.baseline_pending = old.4;
        m.sync_devices = old.5;
        m.sync_configured = old.6;
        m.sync_group = old.7;
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "cannot save receiver setting",
        );
    }
    (StatusCode::NO_CONTENT, "")
}

fn cli_command() -> anyhow::Result<tokio::process::Command> {
    let executable = std::env::current_exe()?;
    let cli = executable
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no executable directory"))?
        .join(if cfg!(windows) {
            "peercarry.exe"
        } else {
            "peercarry"
        });
    if !cli.is_file() {
        anyhow::bail!("Install peercarry alongside the tray before binding tools");
    }
    let mut command = tokio::process::Command::new(cli);
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    Ok(command)
}

pub async fn tools() -> axum::response::Response {
    let result = async {
        let output = tokio::time::timeout(
            Duration::from_secs(5),
            cli_command()?.args(["ai", "scan"]).output(),
        )
        .await??;
        anyhow::ensure!(output.status.success(), "tool scan failed");
        Ok::<Value, anyhow::Error>(serde_json::from_slice(&output.stdout)?)
    }
    .await;
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"message":error.to_string()})),
        )
            .into_response(),
    }
}

pub async fn bind_tool(headers: HeaderMap, Json(body): Json<Value>) -> axum::response::Response {
    if headers.contains_key("origin")
        && !headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "same-origin")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let tool = body["tool"].as_str().unwrap_or("");
    if !matches!(tool, "codex" | "zcode") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let remove = body["remove"].as_bool().unwrap_or(false);
    let result = async {
        let mut command = cli_command()?;
        command.args(["ai", "bind", tool]);
        if remove {
            command.arg("--remove");
        }
        let output = tokio::time::timeout(Duration::from_secs(10), command.output()).await??;
        anyhow::ensure!(
            output.status.success(),
            "Binding failed; check existing hook configuration and file permissions"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    match result {
        Ok(()) => Json(json!({
            "message": if remove {
                "已移除本工具的绑定 / Binding removed"
            } else {
                "配置已写入；请在工具中审核信任，并新建会话验证 / Configuration saved; review trust and verify in a new session"
            }
        }))
        .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"message":error.to_string()})),
        )
            .into_response(),
    }
}
