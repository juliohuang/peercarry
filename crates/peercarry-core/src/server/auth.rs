//! Peer authentication, loopback checks, and desktop same-origin CSRF gates.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::config::Config;
use crate::protocol;

use super::AppState;

/// Reject requests that do not carry the configured shared secret.
pub(super) async fn auth_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    // The desktop UI runs as the local OS user. Grant only its explicit routes
    // a same-origin loopback path; never embed the peer token in HTML/storage.
    if trusted_desktop_request(&request) {
        return next.run(request).await;
    }
    let Some(expected) = state.config.network.auth_token.as_deref() else {
        return next.run(request).await;
    };
    if expected.is_empty() {
        return next.run(request).await;
    }

    let provided = request
        .headers()
        .get(protocol::TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
        });

    if provided == Some(expected) {
        next.run(request).await
    } else {
        tracing::warn!("rejected unauthorized request from a peer");
        StatusCode::UNAUTHORIZED.into_response()
    }
}

pub(crate) fn trusted_desktop_request(request: &Request) -> bool {
    let path = request.uri().path();
    let notebook_path = path == "/v1/notebook" || path.starts_with("/v1/notebook/");
    let desktop_path = matches!(
        path,
        "/" | "/quick"
            | "/assets/ui-locale.js"
            | "/assets/transfer-center.js"
            | "/assets/notebook.js"
            | "/assets/notebook.css"
            | "/assets/desktop-theme.css"
            | "/assets/timeline.css"
            | "/assets/timeline.js"
            | "/v1/timeline"
            | "/v1/peers"
            | "/v1/actions/apply"
            | "/v1/actions/pin"
            | "/v1/actions/fetch-clipboard"
            | "/v1/desktop/settings"
            | "/v1/desktop/settings/restart"
            | "/v1/desktop/language"
            | "/v1/ai/overview"
            | "/v1/ai/receiver"
            | "/v1/ai/tools"
            | "/v1/ai/bind"
            | "/v1/mobile/status"
            | "/v1/mobile/pairing"
            | "/v1/mobile/stop"
    ) || notebook_path
        || path
            .strip_prefix("/v1/mobile/devices/")
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        || path == "/v1/transfers"
        || path.starts_with("/v1/transfers/");
    if !desktop_path || !is_loopback_request(request) {
        return false;
    }
    let Some(host) = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
    else {
        return false;
    };
    let local_host = host.parse::<axum::http::uri::Authority>().is_ok_and(|a| {
        a.host() == "localhost"
            || a.host()
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    let same_origin = request
        .headers()
        .get(header::ORIGIN)
        .is_none_or(|o| o.to_str().ok() == Some(format!("http://{host}").as_str()));
    let same_site = request
        .headers()
        .get("sec-fetch-site")
        .is_none_or(|s| s == "same-origin" || s == "none");
    // A user may follow the saved loopback homepage link after changing its
    // port or bind address. Permit only activated, top-level GET navigation
    // to static HTML here; every API and embedded frame keeps its own gate.
    let activated_home_navigation = path == "/"
        && request.method() == axum::http::Method::GET
        && request.headers().get_all(header::HOST).iter().count() == 1
        && !request.headers().contains_key(header::ORIGIN)
        && request
            .headers()
            .get("sec-fetch-mode")
            .is_some_and(|v| v == "navigate")
        && request
            .headers()
            .get("sec-fetch-dest")
            .is_some_and(|v| v == "document")
        && request
            .headers()
            .get("sec-fetch-user")
            .is_some_and(|v| v == "?1")
        && request
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|v| v == "same-site" || v == "cross-site");
    local_host && same_origin && (same_site || activated_home_navigation)
}

/// Block `POST /v1/actions/*` from the tailnet unless explicitly allowed.
///
/// Reading another node's history is fine by design; making that node's
/// clipboard change without its owner asking is not.
pub(super) async fn local_only(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if state.config.node.allow_remote_apply {
        return next.run(request).await;
    }

    let is_loopback = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().is_loopback())
        .unwrap_or(false);

    if is_loopback {
        next.run(request).await
    } else {
        tracing::warn!("rejected remote action request (enable node.allow_remote_apply to permit)");
        StatusCode::FORBIDDEN.into_response()
    }
}

pub(super) fn is_loopback_request(request: &Request) -> bool {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().is_loopback())
        .unwrap_or(false)
}

pub(super) async fn capture_gate(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if is_loopback_request(&request) || state.config.node.allow_remote_capture {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

pub(super) async fn strict_local(request: Request, next: Next) -> Response {
    if is_loopback_request(&request) {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

/// The on-disk config, falling back to the snapshot the daemon started with.
///
/// Launch requests read it per call, so `peercarry apps add` and flipping
/// `node.allow_remote_launch` take effect without restarting the daemon.
pub(super) fn launch_config(state: &AppState) -> Config {
    Config::load().unwrap_or_else(|_| (*state.config).clone())
}

/// Gate `POST /v1/actions/launch`: loopback always, tailnet only when
/// `node.allow_remote_launch` is on. Separate from `local_only` because
/// launching a program is a bigger promise than applying a clipboard entry.
pub(super) async fn launch_gate(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let is_loopback = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().is_loopback())
        .unwrap_or(false);

    if is_loopback || launch_config(&state).node.allow_remote_launch {
        next.run(request).await
    } else {
        tracing::warn!(
            "rejected remote launch request (enable node.allow_remote_launch to permit)"
        );
        StatusCode::FORBIDDEN.into_response()
    }
}

/// Helper used by tests and the CLI to build headers carrying the token.
pub fn auth_headers(config: &Config) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(token) = &config.network.auth_token {
        if !token.is_empty() {
            if let Ok(value) = token.parse() {
                headers.insert(protocol::TOKEN_HEADER, value);
            }
        }
    }
    headers
}
