//! Persistent AI alert monitor state, Lamport receiver selection, and feed deduplication.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{config::Config, paths};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ReceiverSelection {
    pub device_id: String,
    pub display_name: String,
    pub counter: u64,
    pub operation_id: String,
    pub enabled: bool,
    pub group: String,
}

pub(super) fn selection_order(a: &ReceiverSelection, b: &ReceiverSelection) -> std::cmp::Ordering {
    (a.counter, &a.operation_id).cmp(&(b.counter, &b.operation_id))
}

pub(super) fn group_id(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub(super) fn active_group(config: &Config) -> Option<String> {
    config
        .ai_token
        .as_deref()
        .filter(|t| t.len() >= 32)
        .map(group_id)
}

#[derive(Default)]
pub(super) struct Monitor {
    pub(super) initialized: bool,
    pub(super) dirty: bool,
    pub(super) enabled: bool,
    pub(super) seen: VecDeque<String>,
    pub(super) devices: BTreeMap<String, Value>,
    pub(super) alerts: VecDeque<(String, String)>,
    pub(super) discovery_error: Option<String>,
    pub(super) device_id: String,
    pub(super) selection: Option<ReceiverSelection>,
    pub(super) sync_devices: BTreeMap<String, String>,
    pub(super) sync_configured: bool,
    pub(super) sync_group: Option<String>,
    pub(super) baseline_sources: HashSet<String>,
    pub(super) baseline_pending: HashSet<String>,
}

pub(super) struct MonitorRollback {
    enabled: bool,
    alerts: VecDeque<(String, String)>,
    selection: Option<ReceiverSelection>,
    sync_devices: BTreeMap<String, String>,
    pub(super) sync_configured: bool,
    dirty: bool,
    baseline_pending: HashSet<String>,
    sync_group: Option<String>,
    baseline_sources: HashSet<String>,
}

impl MonitorRollback {
    pub(super) fn capture(m: &Monitor) -> Self {
        Self {
            enabled: m.enabled,
            alerts: m.alerts.clone(),
            selection: m.selection.clone(),
            sync_devices: m.sync_devices.clone(),
            sync_configured: m.sync_configured,
            dirty: m.dirty,
            baseline_pending: m.baseline_pending.clone(),
            sync_group: m.sync_group.clone(),
            baseline_sources: m.baseline_sources.clone(),
        }
    }

    pub(super) fn changed_receiver(&self, m: &Monitor) -> bool {
        self.enabled != m.enabled
            || self.alerts != m.alerts
            || self.selection != m.selection
            || self.sync_devices != m.sync_devices
            || self.sync_configured != m.sync_configured
            || self.baseline_pending != m.baseline_pending
    }

    pub(super) fn restore(self, m: &mut Monitor) {
        m.enabled = self.enabled;
        m.alerts = self.alerts;
        m.selection = self.selection;
        m.sync_devices = self.sync_devices;
        m.sync_configured = self.sync_configured;
        m.dirty = self.dirty;
        m.baseline_pending = self.baseline_pending;
        m.sync_group = self.sync_group;
        m.baseline_sources = self.baseline_sources;
    }

    pub(super) fn restore_after_poll_save_failure(self, m: &mut Monitor) {
        m.enabled = self.enabled;
        m.alerts = self.alerts;
        m.selection = self.selection;
        m.baseline_pending = self.baseline_pending;
        m.dirty = true;
        m.baseline_sources = self.baseline_sources;
        m.sync_devices.clear();
    }
}

pub(super) fn seed_baseline_pending(m: &mut Monitor) {
    m.baseline_pending = m.baseline_sources.clone();
    m.baseline_pending.extend(m.devices.keys().cloned());
    m.baseline_pending.insert("local".into());
}

static MONITOR: OnceLock<Mutex<Monitor>> = OnceLock::new();

pub(super) fn lock_monitor() -> MutexGuard<'static, Monitor> {
    MONITOR
        .get_or_init(|| Mutex::new(Monitor::default()))
        .lock()
        .unwrap_or_else(|poisoned| {
            tracing::error!("AI monitor mutex poisoned; recovering inner state");
            poisoned.into_inner()
        })
}

pub(super) fn initialize(m: &mut Monitor) {
    if m.initialized {
        return;
    }
    if let Ok(bytes) = std::fs::read(paths::data_dir().join("ai-monitor.json")) {
        if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
            m.enabled = v["enabled"].as_bool().unwrap_or(false);
            m.seen = v["seen"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .take(8192)
                .collect();
            m.alerts = serde_json::from_value(v["alerts"].clone()).unwrap_or_default();
            m.alerts.truncate(32);
            m.device_id = v["device_id"]
                .as_str()
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                .unwrap_or("")
                .to_owned();
            m.selection = serde_json::from_value(v["selection"].clone()).ok();
            m.sync_configured = v["sync_configured"].as_bool().unwrap_or(false);
            m.sync_group = v["sync_group"].as_str().map(str::to_owned);
            m.baseline_sources =
                serde_json::from_value(v["baseline_sources"].clone()).unwrap_or_default();
            m.baseline_pending =
                serde_json::from_value(v["baseline_pending"].clone()).unwrap_or_default();
        }
    }
    if m.device_id.is_empty() {
        m.device_id = uuid::Uuid::new_v4().to_string();
        m.dirty = true;
    }
    m.initialized = true;
}

pub(super) fn save(m: &mut Monitor) -> std::io::Result<()> {
    if !m.dirty {
        return Ok(());
    }
    std::fs::create_dir_all(paths::data_dir())?;
    let temp = paths::data_dir().join("ai-monitor.json.tmp");
    std::fs::write(
        &temp,
        serde_json::to_vec(
            &json!({"enabled":m.enabled,"seen":m.seen,"alerts":m.alerts,"device_id":m.device_id,"selection":m.selection,"sync_configured":m.sync_configured,"sync_group":m.sync_group,"baseline_sources":m.baseline_sources,"baseline_pending":m.baseline_pending}),
        )?,
    )?;
    std::fs::rename(temp, paths::data_dir().join("ai-monitor.json"))?;
    m.dirty = false;
    Ok(())
}

pub(crate) fn published_selection(token: &str) -> Option<ReceiverSelection> {
    let mut m = lock_monitor();
    initialize(&mut m);
    let selection = m.selection.as_ref()?.clone();
    (selection.group == group_id(token)).then_some(selection)
}

pub(super) fn merge_selection(m: &mut Monitor, remote: ReceiverSelection, group: &str) {
    if remote.group != group
        || uuid::Uuid::parse_str(&remote.device_id).is_err()
        || uuid::Uuid::parse_str(&remote.operation_id).is_err()
        || remote.display_name.len() > 128
        || remote.display_name.chars().any(char::is_control)
        || remote.counter > u64::MAX - 1
    {
        return;
    }
    if m.selection
        .as_ref()
        .is_none_or(|current| selection_order(current, &remote).is_lt())
    {
        let previous_enabled = m.enabled;
        m.selection = Some(remote.clone());
        let enabled = remote.enabled && remote.device_id == m.device_id;
        m.dirty = true;
        if m.enabled != enabled || !enabled && !m.alerts.is_empty() {
            m.enabled = enabled;
            m.alerts.clear();
            m.dirty = true;
            if enabled && !previous_enabled {
                seed_baseline_pending(m);
            }
        }
    }
}

pub(super) fn receiver_active(m: &Monitor, config: &Config) -> bool {
    if !m.enabled {
        return false;
    }
    match active_group(config) {
        Some(group) => {
            m.sync_group.as_deref() == Some(group.as_str())
                && m.selection
                    .as_ref()
                    .is_some_and(|s| s.group == group && s.enabled && s.device_id == m.device_id)
        }
        None => !m.sync_configured && m.sync_group.is_none() && m.selection.is_none(),
    }
}

pub fn take_alert(config: &Config) -> Option<String> {
    let mut m = lock_monitor();
    // A restored queue may be read before the first async discovery finishes.
    // Validate the active configuration at consumption, not only on polling.
    if receiver_active(&m, config) {
        let alert = m.alerts.pop_front().map(|(_, text)| text);
        if alert.is_some() {
            m.dirty = true;
            let _ = save(&mut m);
        }
        alert
    } else {
        None
    }
}

fn alert_label(event: &str) -> Option<&'static str> {
    match event {
        "Stop" => Some("本轮结束信号 / Turn stopped"),
        "PermissionRequest" => Some("请求授权 / Approval requested"),
        _ => None,
    }
}

pub(super) fn record(m: &mut Monitor, key: String, host: &str, events: Vec<Value>) {
    let previous_alerts = m.alerts.clone();
    let first_feed = !m.baseline_sources.contains(&key);
    if first_feed && m.baseline_sources.len() < 1024 {
        m.baseline_sources.insert(key.clone());
    }
    let activation_baseline = m.baseline_pending.remove(&key);
    let suppress = first_feed || activation_baseline;
    m.dirty |= first_feed || activation_baseline;
    let mut latest = BTreeMap::new();
    // Feed is ordered server-side, but compare sequence explicitly.
    for event in &events {
        let session = format!("{}:{}", event["tool"], event["session_id"]);
        let order = event["sequence"].as_u64().unwrap_or(0);
        let current: &mut (u64, &Value) = latest.entry(session).or_insert((0, event));
        if order >= current.0 {
            *current = (order, event);
        }
    }
    let mut seen: HashSet<_> = m.seen.iter().cloned().collect();
    for (_, event) in latest.values() {
        let session = format!("{}:{}:{}", key, event["tool"], event["session_id"]);
        if event["hook"].as_str().and_then(alert_label).is_none() {
            m.alerts.retain(|(s, _)| s != &session);
        }
        let id = format!("{}:{}", key, event["id"].as_str().unwrap_or(""));
        if !seen.contains(&id) && m.enabled && !suppress {
            if let Some(label) = event["hook"].as_str().and_then(alert_label) {
                let text = format!(
                    "{} · {} · {}\n{}",
                    host,
                    event["tool"].as_str().unwrap_or("AI"),
                    event["project"].as_str().unwrap_or(""),
                    label
                );
                m.alerts.retain(|(s, _)| s != &session);
                if m.alerts.len() < 32 {
                    m.alerts.push_back((session, text));
                }
            }
        }
    }
    for event in &events {
        let id = format!("{}:{}", key, event["id"].as_str().unwrap_or(""));
        if seen.insert(id.clone()) {
            m.dirty = true;
            m.seen.push_back(id);
        }
    }
    while m.seen.len() > 8192 {
        m.seen.pop_front();
    }
    m.dirty |= m.alerts != previous_alerts;
    m.devices
        .insert(key, json!({"host":host,"online":true,"events":events}));
}

pub(super) fn record_failure(m: &mut Monitor, key: String, host: &str) {
    let device = m
        .devices
        .entry(key)
        .or_insert_with(|| json!({"host":host,"events":[]}));
    device["online"] = json!(false);
    device["error"] =
        json!("请检查版本、网络与共享认证令牌 / Check version, network and shared auth token");
}
