//! Redacted settings for the desktop process's local user.
//!
//! The peer-facing configuration API is deliberately separate. These routes
//! never serialize `Config` into a response and never accept peer credentials
//! as a substitute for the local-origin gate.

mod fs_atomic;
mod schema;
#[cfg(test)]
mod tests;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Extension, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value as JsonValue};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::config::Config;
use crate::server::{self, AppState};

use fs_atomic::atomic_save;
use schema::{
    envelope, field_value, patch, pending_restart, RestartRequest, SaveRequest, SecretChange,
};

const SETTINGS_PATH: &str = "/v1/desktop/settings";
pub(super) const RESTART_PATH: &str = "/v1/desktop/settings/restart";
const MAX_BODY: usize = 256 * 1024;
const LOCK_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(super) struct SettingsContext {
    pub(super) path: PathBuf,
    pub(super) startup: Arc<Config>,
    salt: [u8; 32],
    lock: Arc<Mutex<()>>,
    restart: Restart,
    #[cfg(test)]
    pub(super) default_download_dir: Option<PathBuf>,
}

pub(super) type Restart =
    fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>;

pub(super) struct ProcessSettings {
    salt: [u8; 32],
    pub(super) instance_id: uuid::Uuid,
    lock: Arc<Mutex<()>>,
}

pub(super) fn process_settings() -> &'static ProcessSettings {
    static SETTINGS: OnceLock<ProcessSettings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let mut salt = [0; 32];
        salt[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        salt[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        ProcessSettings {
            salt,
            instance_id: uuid::Uuid::new_v4(),
            lock: Arc::new(Mutex::new(())),
        }
    })
}

fn restart_service() -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>> {
    Box::pin(server::action_restart())
}

impl SettingsContext {
    pub(super) fn new(path: PathBuf, startup: Arc<Config>, restart: Restart) -> Self {
        let process = process_settings();
        Self {
            path,
            startup,
            salt: process.salt,
            lock: process.lock.clone(),
            restart,
            #[cfg(test)]
            default_download_dir: None,
        }
    }

    pub(super) fn revision(&self, exists: bool, bytes: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(self.salt);
        hash.update([u8::from(exists)]);
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
        hash.update(self.salt);
        hex::encode(hash.finalize())
    }

    fn default_download_dir(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(directory) = &self.default_download_dir {
            return directory.clone();
        }
        crate::paths::download_dir()
    }

    pub(super) fn read(&self) -> Result<Snapshot, ApiError> {
        let bytes = match fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                Some(fs::read(&self.path).map_err(|_| ApiError::storage())?)
            }
            Ok(_) => return Err(ApiError::storage()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return Err(ApiError::storage()),
        };
        let exists = bytes.is_some();
        let bytes = match bytes {
            Some(bytes) => bytes,
            None => self
                .startup
                .to_toml()
                .map_err(|_| ApiError::storage())?
                .into_bytes(),
        };
        let raw = std::str::from_utf8(&bytes).map_err(|_| ApiError::storage())?;
        let document: toml::Value = toml::from_str(raw).map_err(|_| ApiError::storage())?;
        if !document.is_table() {
            return Err(ApiError::storage());
        }
        let config: Config = toml::from_str(raw).map_err(|_| ApiError::storage())?;
        config.mobile.validate().map_err(|_| ApiError::storage())?;
        Ok(Snapshot {
            revision: self.revision(exists, &bytes),
            exists,
            bytes,
            document,
            config,
        })
    }
}

pub(super) struct Snapshot {
    pub(super) revision: String,
    pub(super) exists: bool,
    pub(super) bytes: Vec<u8>,
    pub(super) document: toml::Value,
    pub(super) config: Config,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

impl ApiError {
    pub(super) fn invalid() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "settings_invalid",
            message: "Invalid settings request.",
        }
    }
    pub(super) fn forbidden() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "settings_forbidden",
            message: "Settings require a local same-origin request.",
        }
    }
    pub(super) fn conflict() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "settings_conflict",
            message: "Settings changed. Reload before saving.",
        }
    }
    pub(super) fn too_large() -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: "settings_too_large",
            message: "Settings request is too large.",
        }
    }
    pub(super) fn storage() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "settings_unavailable",
            message: "Settings are unavailable.",
        }
    }
    pub(super) fn restart_pending() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "restart_pending",
            message: "Restart already requested.",
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"error": self.code, "message": self.message})),
        )
            .into_response()
    }
}

fn is_settings_path(path: &str) -> bool {
    matches!(path, SETTINGS_PATH | RESTART_PATH)
}

fn trusted(request: &Request) -> bool {
    if !server::trusted_desktop_request(request) {
        return false;
    }
    let headers = request.headers();
    if headers.get_all(header::HOST).iter().count() != 1
        || headers.get_all(header::ORIGIN).iter().count() > 1
        || headers.get_all("sec-fetch-site").iter().count() > 1
    {
        return false;
    }
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    if host.contains('@') {
        return false;
    }
    if let Some(authority) = request.uri().authority() {
        if authority.as_str() != host {
            return false;
        }
    }
    request
        .uri()
        .scheme_str()
        .is_none_or(|scheme| scheme == "http")
}

/// Run before peer authentication, so rejected local-only requests get the
/// same 403/no-store response whether or not they supplied a peer token.
pub(crate) async fn outer_gate(request: Request, next: Next) -> Response {
    if !is_settings_path(request.uri().path()) {
        return next.run(request).await;
    }
    let mut response = if trusted(&request) {
        next.run(request).await
    } else {
        ApiError::forbidden().into_response()
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn inner_gate(request: Request, next: Next) -> Response {
    if trusted(&request) {
        next.run(request).await
    } else {
        ApiError::forbidden().into_response()
    }
}

pub(crate) fn router(state: &AppState) -> Router<AppState> {
    routes(SettingsContext::new(
        crate::paths::config_path(),
        state.config.clone(),
        restart_service,
    ))
}

pub(super) fn routes(context: SettingsContext) -> Router<AppState> {
    Router::new()
        .route(SETTINGS_PATH, get(get_settings).post(save_settings))
        .route(RESTART_PATH, post(restart_settings))
        .layer(Extension(context))
        .layer(middleware::from_fn(inner_gate))
}

async fn get_settings(Extension(context): Extension<SettingsContext>) -> Response {
    let Ok(_guard) = tokio::time::timeout(LOCK_WAIT, context.lock.lock()).await else {
        return ApiError::storage().into_response();
    };
    match context.read() {
        Ok(snapshot) => match pending_restart(&snapshot.config, &context.startup) {
            Ok(pending) => {
                Json(envelope(&snapshot.config, snapshot.revision, Some(pending))).into_response()
            }
            Err(error) => error.into_response(),
        },
        Err(error) => error.into_response(),
    }
}

async fn read_body<T: for<'de> Deserialize<'de>>(request: Request) -> Result<T, ApiError> {
    let bytes = to_bytes(request.into_body(), MAX_BODY)
        .await
        .map_err(|_| ApiError::too_large())?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError::invalid())
}

async fn save_settings(
    State(state): State<AppState>,
    Extension(context): Extension<SettingsContext>,
    request: Request,
) -> Response {
    match save(&state, &context, request).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(),
    }
}

pub(super) async fn save(
    state: &AppState,
    context: &SettingsContext,
    request: Request,
) -> Result<JsonValue, ApiError> {
    let input: SaveRequest = read_body(request).await?;
    let _guard = tokio::time::timeout(LOCK_WAIT, context.lock.lock())
        .await
        .map_err(|_| ApiError::storage())?;
    let original = context.read()?;
    if input.revision != original.revision {
        return Err(ApiError::conflict());
    }
    let mut document = original.document.clone();
    let mut download_changed = false;
    for (key, value) in input.changes {
        let value = field_value(&key, value)?;
        patch(&mut document, &key, value)?;
        if key == "storage.download_dir" {
            download_changed = true;
        }
    }
    let ai_changed = input.secret_changes.contains_key("ai_token");
    for (key, change) in input.secret_changes {
        if !matches!(key.as_str(), "network.auth_token" | "ai_token") {
            return Err(ApiError::invalid());
        }
        let value = match change {
            SecretChange::Clear {} => None,
            SecretChange::Replace { value } => {
                if !(32..=256).contains(&value.len())
                    || !value.bytes().all(|c| c.is_ascii_graphic())
                {
                    return Err(ApiError::invalid());
                }
                Some(toml::Value::String(value))
            }
        };
        patch(&mut document, &key, value)?;
    }
    let raw = toml::to_string_pretty(&document).map_err(|_| ApiError::storage())?;
    let config: Config = toml::from_str(&raw).map_err(|_| ApiError::invalid())?;
    // Legacy secrets are preserved byte-for-byte in the TOML value unless an
    // explicit secret operation is supplied. Only new AI secrets are checked.
    let mut validation = config.clone();
    if !ai_changed {
        validation.ai_token = None;
    }
    server::validate_config(&validation).map_err(|_| ApiError::invalid())?;
    let restart_recommended = pending_restart(&config, &context.startup)?;
    if document != original.document || !original.exists {
        atomic_save(context, &original, raw.as_bytes())?;
    } else {
        // A writer outside this endpoint may have changed the file meanwhile.
        if context.read()?.revision != original.revision {
            return Err(ApiError::conflict());
        }
        if download_changed {
            apply_download_dir(state, context, &config);
        }
        return Ok(envelope(
            &config,
            original.revision,
            Some(restart_recommended),
        ));
    }
    if download_changed {
        apply_download_dir(state, context, &config);
    }
    Ok(envelope(
        &config,
        context.revision(true, raw.as_bytes()),
        Some(restart_recommended),
    ))
}

fn apply_download_dir(state: &AppState, context: &SettingsContext, config: &Config) {
    let directory = config
        .storage
        .download_dir
        .clone()
        .unwrap_or_else(|| context.default_download_dir());
    state.engine.set_download_dir(directory);
}

async fn restart_settings(
    Extension(context): Extension<SettingsContext>,
    request: Request,
) -> Response {
    match restart(&context, request).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn restart(context: &SettingsContext, request: Request) -> Result<Response, ApiError> {
    let input: RestartRequest = read_body(request).await?;
    let _guard = tokio::time::timeout(LOCK_WAIT, context.lock.lock())
        .await
        .map_err(|_| ApiError::storage())?;
    let current = context.read()?;
    if !current.exists || input.revision != current.revision {
        return Err(ApiError::conflict());
    }
    let response = (context.restart)().await;
    if response.status().is_success() {
        Ok(response)
    } else if response.status() == StatusCode::CONFLICT {
        Err(ApiError::restart_pending())
    } else {
        Err(ApiError::storage())
    }
}
