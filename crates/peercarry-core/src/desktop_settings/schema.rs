//! Settings payload redaction, TOML field schema, and patch validation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

use crate::config::Config;

use super::{process_settings, ApiError};

pub(super) fn envelope(config: &Config, revision: String, restart: Option<bool>) -> JsonValue {
    let mut result = json!({
        "schema": 1,
        "revision": revision,
        // Public liveness context, independent of the private revision salt.
        // This identifies a process; it is never an access credential.
        "instance_id": process_settings().instance_id.to_string(),
        "desktop_url": desktop_url(config),
        "language": crate::locale::details_for(config.ui.language, crate::locale::system_language()),
        "values": {
            "ui.language": config.ui.language,
            "node.name": config.node.name,
            "node.discoverable": config.node.discoverable,
            "node.allow_remote_apply": config.node.allow_remote_apply,
            "node.allow_remote_capture": config.node.allow_remote_capture,
            "node.allow_remote_launch": config.node.allow_remote_launch,
            "network.port": config.network.port,
            "network.bind": config.network.bind,
            "network.request_timeout_secs": config.network.request_timeout_secs,
            "network.connect_timeout_secs": config.network.connect_timeout_secs,
            "network.discovery_concurrency": config.network.discovery_concurrency,
            "limits.inline_image_bytes": config.limits.inline_image_bytes,
            "limits.inline_text_bytes": config.limits.inline_text_bytes,
            "limits.max_transfer_bytes": config.limits.max_transfer_bytes,
            "storage.history_limit": config.storage.history_limit,
            "storage.thumbnail_px": config.storage.thumbnail_px,
            "storage.dedupe": config.storage.dedupe,
            "storage.download_dir": config.storage.download_dir,
            "storage.data_dir": config.storage.data_dir,
            "updates.auto_check": config.updates.auto_check,
            "updates.check_interval_hours": config.updates.check_interval_hours,
            "updates.source": config.updates.source,
            "updates.domestic_url": config.updates.domestic_url,
            "updates.github_url": config.updates.github_url,
            "updates.custom_url": config.updates.custom_url,
            "updates.public_key": config.updates.public_key,
            "apps": config.apps,
        },
        "secrets": {
            "network.auth_token": config.network.auth_token.as_deref().is_some_and(|v| !v.is_empty()),
            "ai_token": config.ai_token.as_deref().is_some_and(|v| !v.is_empty()),
        }
    });
    // Optional empty text is presented consistently as null.
    for field in [
        "node.name",
        "network.bind",
        "storage.download_dir",
        "storage.data_dir",
    ] {
        if result["values"][field].as_str().is_some_and(|value| {
            value.is_empty()
                || (matches!(field, "node.name" | "network.bind") && value.trim().is_empty())
        }) {
            result["values"][field] = JsonValue::Null;
        }
    }
    if let Some(restart) = restart {
        result["restart_recommended"] = json!(restart);
    }
    result
}

pub(super) fn desktop_url(config: &Config) -> String {
    use std::net::{IpAddr, SocketAddr};
    // Match server::serve: a loopback main listener uses its actual socket
    // address; other main listeners also attempt 127.0.0.1:network.port.
    // This is a reconnect candidate, not evidence that the listener is up.
    let address = config.network.bind.as_deref().and_then(|bind| {
        bind.parse::<SocketAddr>().ok().or_else(|| {
            bind.parse::<IpAddr>()
                .ok()
                .map(|ip| SocketAddr::new(ip, config.network.port))
        })
    });
    let local = address
        .filter(|address| address.ip().is_loopback())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], config.network.port)));
    format!("http://{local}/")
}

pub(super) fn pending_restart(config: &Config, startup: &Config) -> Result<bool, ApiError> {
    let startup_values = |config: &Config| -> Result<JsonValue, ApiError> {
        let mut value = serde_json::to_value(config).map_err(|_| ApiError::storage())?;
        // These settings are read from disk or explicitly applied after save.
        value
            .as_object_mut()
            .ok_or_else(ApiError::storage)?
            .remove("updates");
        value
            .as_object_mut()
            .ok_or_else(ApiError::storage)?
            .remove("ui");
        value["storage"]
            .as_object_mut()
            .ok_or_else(ApiError::storage)?
            .remove("download_dir");
        Ok(value)
    };
    Ok(startup_values(config)? != startup_values(startup)?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveRequest {
    pub(super) revision: String,
    #[serde(default, deserialize_with = "unique_map")]
    pub(super) changes: BTreeMap<String, JsonValue>,
    #[serde(default, deserialize_with = "unique_map")]
    pub(super) secret_changes: BTreeMap<String, SecretChange>,
}

fn unique_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Unique<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Unique<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object with unique keys")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut access: M,
        ) -> Result<Self::Value, M::Error> {
            let mut values = BTreeMap::new();
            while let Some((key, value)) = access.next_entry::<String, T>()? {
                if values.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate key"));
                }
            }
            Ok(values)
        }
    }
    deserializer.deserialize_map(Unique(std::marker::PhantomData))
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum SecretChange {
    Replace { value: String },
    Clear {},
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestartRequest {
    pub(super) revision: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppChange {
    name: String,
    path: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Clone, Copy)]
enum Field {
    Bool,
    Number,
    Text,
    OptionalText,
    AppList,
}

fn field(key: &str) -> Option<Field> {
    Some(match key {
        "node.discoverable"
        | "node.allow_remote_apply"
        | "node.allow_remote_capture"
        | "node.allow_remote_launch"
        | "storage.dedupe"
        | "updates.auto_check" => Field::Bool,
        "network.port"
        | "network.request_timeout_secs"
        | "network.connect_timeout_secs"
        | "network.discovery_concurrency"
        | "limits.inline_image_bytes"
        | "limits.inline_text_bytes"
        | "limits.max_transfer_bytes"
        | "storage.history_limit"
        | "storage.thumbnail_px"
        | "updates.check_interval_hours" => Field::Number,
        "ui.language"
        | "updates.source"
        | "updates.domestic_url"
        | "updates.github_url"
        | "updates.custom_url"
        | "updates.public_key" => Field::Text,
        "node.name" | "network.bind" | "storage.download_dir" | "storage.data_dir" => {
            Field::OptionalText
        }
        "apps" => Field::AppList,
        _ => return None,
    })
}

pub(super) fn patch(
    document: &mut toml::Value,
    key: &str,
    value: Option<toml::Value>,
) -> Result<(), ApiError> {
    let root = document.as_table_mut().ok_or_else(ApiError::storage)?;
    let (table, name) = if let Some((section, name)) = key.split_once('.') {
        let section = root
            .entry(section)
            .or_insert_with(|| toml::Value::Table(Default::default()));
        (section.as_table_mut().ok_or_else(ApiError::storage)?, name)
    } else {
        (root, key)
    };
    if let Some(value) = value {
        table.insert(name.to_owned(), value);
    } else {
        table.remove(name);
    }
    Ok(())
}

pub(super) fn field_value(key: &str, value: JsonValue) -> Result<Option<toml::Value>, ApiError> {
    let result = match field(key).ok_or_else(ApiError::invalid)? {
        Field::Bool => toml::Value::Boolean(value.as_bool().ok_or_else(ApiError::invalid)?),
        Field::Number => {
            let number = value
                .as_u64()
                .and_then(|v| i64::try_from(v).ok())
                .ok_or_else(ApiError::invalid)?;
            toml::Value::Integer(number)
        }
        Field::Text => {
            toml::Value::String(value.as_str().ok_or_else(ApiError::invalid)?.to_owned())
        }
        Field::OptionalText => {
            if value.is_null() {
                return Ok(None);
            }
            let text = value.as_str().ok_or_else(ApiError::invalid)?;
            let text = if matches!(key, "node.name" | "network.bind") {
                text.trim()
            } else {
                text
            };
            if text.is_empty() {
                return Ok(None);
            }
            toml::Value::String(text.to_owned())
        }
        Field::AppList => {
            let mut apps: Vec<AppChange> =
                serde_json::from_value(value).map_err(|_| ApiError::invalid())?;
            for app in &mut apps {
                app.name = app.name.trim().to_owned();
            }
            toml::Value::try_from(apps).map_err(|_| ApiError::invalid())?
        }
    };
    Ok(Some(result))
}
