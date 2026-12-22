//! HTTP service exposed to the tailnet.
//!
//! The daemon binds to its Tailscale address by default, so the service is
//! reachable from the tailnet but never from the local LAN or the internet.

mod actions;
mod assets;
mod auth;
mod entries;
mod files;
mod restart;
#[cfg(test)]
mod tests;

use std::future::{Future, IntoFuture};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use tokio::net::TcpListener;

use crate::config::Config;
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::model::Origin;
use crate::store::Store;

pub use auth::auth_headers;
pub(crate) use auth::trusted_desktop_request;
pub(crate) use entries::{hello, push_entry};
pub(crate) use restart::{action_restart, validate_config};
pub use restart::{wait_for_local_port, wait_for_restart_handoff};

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub config: Arc<Config>,
    /// Identity stamped onto entries captured by this node.
    pub origin: Origin,
    /// Drives clipboard capture/apply. Kept in the daemon so all clipboard
    /// access happens in one long-lived process.
    pub engine: Arc<Engine>,
}

/// Canonical OS label, matching the casing used by `tailscale status`.
pub fn os_label() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "windows",
        "linux" => "linux",
        other => other,
    }
}

/// Pick the bind address: explicit config, then Tailscale, then loopback.
pub async fn bind_addr(config: &Config) -> SocketAddr {
    if let Some(bind) = &config.network.bind {
        if let Ok(addr) = bind.parse::<SocketAddr>() {
            return addr;
        }
        if let Ok(ip) = bind.parse::<IpAddr>() {
            return SocketAddr::new(ip, config.network.port);
        }
        tracing::warn!("ignoring invalid bind address {bind:?}");
    }

    match crate::tailscale::self_ipv4().await {
        Ok(Some(ip)) => {
            if let Ok(parsed) = ip.parse::<IpAddr>() {
                return SocketAddr::new(parsed, config.network.port);
            }
        }
        Ok(None) => tracing::warn!("no Tailscale IPv4 found"),
        Err(e) => tracing::warn!("tailscale lookup failed: {e}"),
    }

    tracing::info!(
        "no Tailscale address; using loopback (mobile pairing uses its own TLS service)"
    );
    SocketAddr::from(([127, 0, 0, 1], config.network.port))
}

/// Identity this node stamps onto the entries it captures.
pub async fn build_origin(config: &Config, bind: SocketAddr) -> Origin {
    let node = crate::tailscale::self_node().await.ok().flatten();
    Origin {
        host: config.display_name(),
        node_id: node.and_then(|n| n.id).unwrap_or_default(),
        addr: format!("http://{bind}"),
        os: os_label().to_string(),
    }
}

pub(super) fn error_response(error: Error) -> Response {
    match error {
        Error::Clipboard(_) => {
            (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()).into_response()
        }
        Error::NotFound(_) => (StatusCode::NOT_FOUND, error.to_string()).into_response(),
        Error::Unauthorized | Error::PeerUnreachable { .. } => {
            StatusCode::BAD_GATEWAY.into_response()
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

pub fn router(state: AppState) -> Router {
    // Routes reachable from the tailnet.
    let shared = Router::new()
        .route("/v1/hello", get(entries::hello))
        .route("/v1/apps", get(entries::list_apps))
        .route(
            "/v1/entries",
            get(entries::list_entries).post(entries::push_entry),
        )
        .route(
            "/v1/entries/{id}",
            get(entries::get_entry).delete(entries::delete_entry),
        )
        .route("/v1/blobs/{hash}", get(entries::get_blob))
        .route("/v1/entries/{id}/thumb", get(entries::get_thumb))
        .route("/v1/entries/{id}/files/{index}", get(files::get_entry_file));

    // Routes that drive this machine's clipboard: local by default.
    let actions_routes = Router::new()
        .route(
            "/v1/actions/capture-files",
            post(actions::action_capture_files),
        )
        .route("/v1/actions/apply", post(actions::action_apply))
        .route("/v1/actions/send", post(actions::action_send))
        .route("/v1/actions/pin", post(actions::action_pin))
        .route("/v1/actions/dedupe", post(actions::action_dedupe))
        .route("/v1/actions/restart", post(restart::action_restart))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::local_only,
        ));

    let capture = Router::new()
        .route("/v1/actions/capture", post(actions::action_capture))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::capture_gate,
        ));
    let ai_local = Router::new()
        .route("/v1/ai/overview", get(crate::ai_monitor::overview))
        .route("/v1/ai/tools", get(crate::ai_monitor::tools))
        .route("/v1/ai/bind", post(crate::ai_monitor::bind_tool))
        .route("/v1/ai/receiver", post(crate::ai_monitor::receiver))
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn(crate::ai_monitor::local_gate));
    let fetch = Router::new()
        .route("/v1/peers", get(entries::list_peers))
        .route(
            "/v1/actions/fetch-clipboard",
            post(actions::action_fetch_clipboard),
        )
        .layer(middleware::from_fn(auth::strict_local));

    let desktop_tools = Router::new()
        .route("/quick", get(assets::quick_ui))
        .route("/v1/desktop/language", get(assets::desktop_language))
        .route("/assets/desktop-theme.css", get(assets::desktop_ui_style))
        .route("/assets/timeline.css", get(assets::timeline_style))
        .route("/assets/timeline.js", get(assets::timeline_script))
        .route("/assets/ui-locale.js", get(assets::locale_ui_script))
        .route(
            "/assets/transfer-center.js",
            get(assets::transfer_ui_script),
        )
        .layer(middleware::from_fn(crate::ai_monitor::local_gate));

    // Launching a program gets its own gate: loopback always, the tailnet
    // only after `node.allow_remote_launch`.
    let launch_routes = Router::new()
        .route("/v1/actions/launch", post(actions::action_launch))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::launch_gate,
        ));

    // The searchable timeline: its page and its feed stay loopback-only.
    // The feed aggregates every machine's metadata, and the page drives the
    // local clipboard - both are for the local user's browser. The settings
    // endpoints live here too: they expose `auth_token` and write the
    // config, which only the local user may do.
    let timeline = Router::new()
        .route("/", get(assets::timeline_ui))
        .route("/v1/timeline", get(entries::timeline))
        .route(
            "/v1/config",
            get(restart::get_config).post(restart::put_config),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::local_only,
        ));

    Router::new()
        .merge(shared)
        .merge(crate::ai_tasks::router())
        .merge(crate::uploads::router(state.clone()))
        .merge(crate::transfer_jobs::router(state.clone()))
        .merge(crate::mobile_connect::local_router(state.clone()))
        .merge(crate::notebook::router())
        .merge(crate::notebook_sync::local_router())
        .merge(crate::notebook_sync::network_router(state.clone()))
        .merge(crate::desktop_settings::router(&state))
        .merge(actions_routes)
        .merge(capture)
        .merge(fetch)
        .merge(desktop_tools)
        .merge(ai_local)
        .merge(launch_routes)
        .merge(timeline)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state)
        .layer(middleware::from_fn(track_activity))
        .layer(middleware::from_fn(crate::desktop_settings::outer_gate))
}

pub(crate) async fn track_activity(request: Request, next: Next) -> Response {
    use futures_util::StreamExt;
    let Some(activity) = crate::maintenance::enter() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "update in progress").into_response();
    };
    let response = next.run(request).await;
    let (parts, body) = response.into_parts();
    let stream = body.into_data_stream().map(move |chunk| {
        let _keep_until_body_finishes = &activity;
        chunk
    });
    Response::from_parts(parts, Body::from_stream(stream))
}

/// Run the service until the process is shut down.
pub async fn serve(config: Arc<Config>, store: Arc<Store>) -> Result<()> {
    tokio::spawn(crate::ai_monitor::run(config.clone()));
    let bind = bind_addr(&config).await;
    let origin = build_origin(&config, bind).await;

    tracing::info!(
        "peercarry {} listening on {} as {:?}",
        env!("CARGO_PKG_VERSION"),
        bind,
        origin.host
    );
    if config.network.auth_token.is_none() {
        tracing::warn!("no auth_token configured - relying on Tailscale for access control");
    }

    let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin.clone())?);
    let state = AppState {
        store,
        config: config.clone(),
        origin,
        engine,
    };
    let sync_store = state.store.clone();
    let app = router(state);

    let listener = TcpListener::bind(bind).await?;
    // ConnectInfo lets the local-only middleware inspect the peer address.
    let mut tailnet = AbortOnDrop::new(tokio::spawn(
        axum::serve(
            listener,
            app.clone()
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .into_future(),
    ));

    // The advertised address is the Tailscale IP, which loopback clients
    // cannot reach. Listen on 127.0.0.1 as well so the local CLI and tray app
    // always have a way in.
    let local = if bind.ip().is_loopback() {
        None
    } else {
        let addr = SocketAddr::from(([127, 0, 0, 1], config.network.port));
        match TcpListener::bind(addr).await {
            Ok(listener) => {
                tracing::info!("also listening on {addr} for local clients");
                Some(AbortOnDrop::new(tokio::spawn(
                    axum::serve(
                        listener,
                        app.into_make_service_with_connect_info::<SocketAddr>(),
                    )
                    .into_future(),
                )))
            }
            Err(e) => {
                tracing::warn!("cannot bind {addr} for local clients: {e}");
                None
            }
        }
    };

    let outcome = with_worker(
        crate::notebook_sync::run_worker(config.clone(), sync_store),
        async move {
            match local {
                Some(mut handle) => tokio::select! {
                    result = tailnet.handle_mut() => result,
                    result = handle.handle_mut() => result,
                },
                None => tailnet.handle_mut().await,
            }
        },
    )
    .await;

    outcome
        .map_err(|e| Error::Network(format!("server task panicked: {e}")))?
        .map_err(|e| Error::Network(format!("server error: {e}")))
}

struct AbortOnDrop<T> {
    handle: Option<tokio::task::JoinHandle<T>>,
}

impl<T> AbortOnDrop<T> {
    fn new(handle: tokio::task::JoinHandle<T>) -> Self {
        Self {
            handle: Some(handle),
        }
    }

    async fn abort_and_join(&mut self) {
        if let Some(handle) = self.handle.as_mut() {
            handle.abort();
            let _ = handle.await;
        }
        self.handle.take();
    }

    fn handle_mut(&mut self) -> &mut tokio::task::JoinHandle<T> {
        self.handle
            .as_mut()
            .expect("task handle stays owned until the guard is dropped")
    }
}

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

pub(super) async fn with_worker<W, S, O>(worker: W, server: S) -> O
where
    W: Future<Output = ()> + Send + 'static,
    S: Future<Output = O>,
{
    let mut owner = AbortOnDrop::new(tokio::spawn(worker));
    let output = server.await;
    owner.abort_and_join().await;
    output
}

/// Re-exported so callers do not depend on `Bytes` directly.
pub type PayloadChunk = Bytes;
