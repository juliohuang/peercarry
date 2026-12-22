//! Background polling loop fetching AI event feeds and receiver selections from peers.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

use crate::{config::Config, paths, protocol};

use super::state::{
    group_id, initialize, lock_monitor, merge_selection, record, record_failure, save,
    ReceiverSelection,
};

async fn fetch(
    client: &reqwest::Client,
    config: &Config,
    address: &str,
) -> anyhow::Result<Vec<Value>> {
    let mut request = client.get(format!("{address}/v1/ai/events"));
    if let Some(token) = &config.network.auth_token {
        request = request.header(protocol::TOKEN_HEADER, token);
    }
    if let Some(token) = &config.ai_token {
        request = request.header("x-peercarry-ai-token", token);
    }
    let mut response = request.send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            anyhow::bail!("event feed too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    let events: Vec<Value> = serde_json::from_slice(&bytes)?;
    if events.len() > 1000 {
        anyhow::bail!("too many events");
    }
    Ok(events)
}

async fn fetch_selection(
    client: &reqwest::Client,
    config: &Config,
    address: &str,
) -> anyhow::Result<Option<ReceiverSelection>> {
    let token = config
        .ai_token
        .as_deref()
        .filter(|t| t.len() >= 32)
        .ok_or_else(|| anyhow::anyhow!("AI token is not configured"))?;
    let mut request = client.get(format!("{address}/v1/ai/receiver-selection"));
    if let Some(shared) = &config.network.auth_token {
        request = request.header(protocol::TOKEN_HEADER, shared);
    }
    request = request.header("x-peercarry-ai-token", token);
    let mut response = request.send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            bytes.len() + chunk.len() <= 4096,
            "receiver selection too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn run(config: Arc<Config>) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return;
    };
    loop {
        let node = config.display_name();
        let _ = tokio::task::spawn_blocking(move || {
            crate::ai_tasks::drain_outbox(&paths::data_dir(), node)
        })
        .await;
        let local = fetch(
            &client,
            &config,
            &format!("http://127.0.0.1:{}", config.network.port),
        )
        .await;
        {
            let mut m = lock_monitor();
            initialize(&mut m);
            if let Some(token) = config.ai_token.as_deref().filter(|t| t.len() >= 32) {
                let group = group_id(token);
                let group_changed = m.sync_group.as_deref() != Some(&group);
                let stale_selection = m.selection.as_ref().is_some_and(|s| s.group != group);
                if group_changed || stale_selection {
                    if stale_selection || (m.selection.is_none() && !m.sync_configured && m.enabled)
                    {
                        m.enabled = false;
                        m.alerts.clear();
                        m.selection = None;
                    }
                    if stale_selection {
                        m.selection = None;
                    }
                    if group_changed {
                        m.sync_devices.clear();
                        m.baseline_pending.clear();
                    }
                    m.sync_group = Some(group);
                    m.dirty = true;
                }
                m.sync_configured = true;
            } else {
                if m.selection.is_some() || m.sync_configured || m.sync_group.is_some() {
                    m.selection = None;
                    m.enabled = false;
                    m.alerts.clear();
                    m.baseline_pending.clear();
                    m.dirty = true;
                }
                m.sync_configured = false;
                m.sync_group = None;
                m.sync_devices.clear();
            }
        }
        let peers = tokio::time::timeout(
            Duration::from_secs(4),
            crate::tailscale::peers(config.network.port),
        )
        .await;
        let peers = match peers {
            Ok(Ok(p)) => {
                lock_monitor().discovery_error = None;
                p
            }
            _ => {
                let mut m = lock_monitor();
                m.discovery_error =
                    Some("设备发现失败；远端状态未知 / Peer discovery unavailable".into());
                for (key, device) in &mut m.devices {
                    if key != "local" {
                        device["online"] = json!(false);
                    }
                }
                Vec::new()
            }
        };
        let results = stream::iter(peers.into_iter().take(64).map(|peer| {
            let client = &client;
            let config = &config;
            async move {
                let address = peer.addr_with_port(config.network.port);
                let result = if !peer.online {
                    Err(anyhow::anyhow!("设备离线 / Device offline"))
                } else if let Some(address) = address {
                    fetch(client, config, &address).await
                } else {
                    Err(anyhow::anyhow!("没有设备地址 / Missing address"))
                };
                let selection = if peer.online {
                    if let Some(address) = peer.addr_with_port(config.network.port) {
                        fetch_selection(client, config, &address).await
                    } else {
                        Err(anyhow::anyhow!("no address"))
                    }
                } else {
                    Err(anyhow::anyhow!("offline"))
                };
                (peer.node_id, peer.host, result, selection)
            }
        }))
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
        {
            let mut m = lock_monitor();
            let receiver_before = (
                m.enabled,
                m.alerts.clone(),
                m.selection.clone(),
                m.baseline_pending.clone(),
                m.dirty,
                m.baseline_sources.clone(),
            );
            m.sync_devices.clear();
            for (key, device) in &mut m.devices {
                if key != "local" {
                    device["online"] = json!(false);
                }
            }
            let group = config
                .ai_token
                .as_deref()
                .filter(|t| t.len() >= 32)
                .map(group_id);
            for (_, _, _, selection) in &results {
                if let (Some(group), Ok(Some(selection))) = (&group, selection) {
                    merge_selection(&mut m, selection.clone(), group);
                }
            }
            match local {
                Ok(events) => record(&mut m, "local".into(), &config.display_name(), events),
                Err(_) => record_failure(&mut m, "local".into(), &config.display_name()),
            }
            for (node_id, host, result, selection) in results {
                match result {
                    Ok(events) => {
                        record(&mut m, node_id.clone(), &host, events);
                        match (&group, selection) {
                            (Some(_), Err(_)) => {
                                m.sync_devices.insert(node_id, "unsupported".into());
                            }
                            (Some(_), Ok(selection)) => {
                                let echoed = selection.as_ref() == m.selection.as_ref();
                                m.sync_devices.insert(
                                    node_id,
                                    if echoed { "synced" } else { "pending" }.into(),
                                );
                            }
                            (None, _) => {}
                        }
                    }
                    Err(_) => {
                        record_failure(&mut m, node_id.clone(), &host);
                        if group.is_some() {
                            m.sync_devices.insert(node_id, "offline".into());
                        }
                    }
                }
            }
            if let Err(error) = save(&mut m) {
                m.enabled = receiver_before.0;
                m.alerts = receiver_before.1;
                m.selection = receiver_before.2;
                m.baseline_pending = receiver_before.3;
                m.dirty = true;
                m.baseline_sources = receiver_before.5;
                m.sync_devices.clear();
                tracing::warn!("AI notification state save failed: {error}");
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
