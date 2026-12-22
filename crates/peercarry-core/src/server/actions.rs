//! Clipboard and local/remote action HTTP handlers (`/v1/actions/*`).

use std::path::PathBuf;

use axum::extract::State;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::engine::Engine;
use crate::protocol;

use super::auth::launch_config;
use super::{error_response, AppState};

#[derive(serde::Deserialize)]
pub(super) struct FetchClipboardRequest {
    node_id: String,
}

pub(super) async fn action_fetch_clipboard(
    State(state): State<AppState>,
    Json(request): Json<FetchClipboardRequest>,
) -> Response {
    match state.engine.fetch_clipboard(&request.node_id).await {
        Ok(entry) => Json(entry).into_response(),
        Err(error) => error_response(error),
    }
}

/// Capture the current clipboard into this node's history.
pub(super) async fn action_capture(State(state): State<AppState>) -> Response {
    match state.engine.capture().await {
        Ok(outcome) => {
            // The body stays an Entry so older clients are unaffected; the
            // duplicate flag rides along in a header they can ignore.
            let mut response = Json(outcome.entry).into_response();
            if outcome.deduped {
                response
                    .headers_mut()
                    .insert(protocol::DEDUPED_HEADER, HeaderValue::from_static("1"));
            }
            response
        }
        Err(e) => {
            tracing::warn!("capture failed: {e}");
            error_response(e)
        }
    }
}

/// Capture the given files/directories into this node's history.
///
/// Loopback-only (the actions layer enforces it): the request names local
/// paths, which must never be readable from the tailnet.
pub(super) async fn action_capture_files(
    State(state): State<AppState>,
    Json(request): Json<protocol::CaptureFilesRequest>,
) -> Response {
    let paths: Vec<PathBuf> = request.paths.iter().map(PathBuf::from).collect();
    match state.engine.capture_files(&paths) {
        Ok(outcome) => {
            let mut response = Json(outcome.entry).into_response();
            if outcome.deduped {
                response
                    .headers_mut()
                    .insert(protocol::DEDUPED_HEADER, HeaderValue::from_static("1"));
            }
            response
        }
        Err(e) => {
            tracing::warn!("capture-files failed: {e}");
            error_response(e)
        }
    }
}

/// Put an entry onto this machine's clipboard.
pub(super) async fn action_apply(
    State(state): State<AppState>,
    Json(request): Json<protocol::ApplyRequest>,
) -> Response {
    let entry = match request.entry {
        Some(entry) => Some(entry),
        None => match request.id.as_deref() {
            Some(id) => state.engine.find(id).await.ok().flatten(),
            None => None,
        },
    };

    let Some(entry) = entry else {
        return (StatusCode::NOT_FOUND, "entry not found").into_response();
    };

    match state.engine.apply(&entry).await {
        Ok(result) => Json(protocol::ActionResult {
            ok: true,
            kind: result.kind.as_str().to_string(),
            detail: result.detail,
        })
        .into_response(),
        Err(e) => {
            tracing::warn!("apply failed: {e}");
            error_response(e)
        }
    }
}

/// Capture (or reuse) an entry and push it to one peer or all of them.
pub(super) async fn action_send(
    State(state): State<AppState>,
    Json(request): Json<protocol::SendRequest>,
) -> Response {
    let entry = match request.id.as_deref() {
        Some(id) => match state.engine.find(id).await {
            Ok(Some(entry)) => entry,
            _ => return (StatusCode::NOT_FOUND, "entry not found").into_response(),
        },
        None => match state.engine.capture().await {
            Ok(outcome) => outcome.entry,
            Err(e) => {
                tracing::warn!("capture before send failed: {e}");
                return error_response(e);
            }
        },
    };

    let outcomes = match request.host.as_deref() {
        Some(host) => {
            let peers = state.engine.peers().await;
            let needle = host.to_lowercase();
            let Some(peer) = peers.into_iter().find(|p| {
                p.host.to_lowercase().contains(&needle)
                    || p.dns_name.to_lowercase().contains(&needle)
            }) else {
                return (StatusCode::NOT_FOUND, format!("no peer matching {host}")).into_response();
            };
            let outcome = state.engine.send_to(&peer, &entry).await;
            vec![(peer.host.clone(), outcome)]
        }
        None => state.engine.broadcast(&entry).await,
    };

    Json(protocol::SendResult {
        id: entry.id.clone(),
        targets: outcomes
            .into_iter()
            .map(|(host, outcome)| {
                if let Err(e) = &outcome {
                    tracing::warn!("send to {host} failed: {e}");
                }
                (host, outcome.is_ok())
            })
            .collect(),
    })
    .into_response()
}

/// Pin (or unpin) an entry in this node's history.
///
/// Loopback-only like the other actions: pinning is a per-machine preference,
/// not something a peer should decide. Remote entries are copied into the
/// local store first so the pin actually protects a local payload.
pub(super) async fn action_pin(
    State(state): State<AppState>,
    Json(request): Json<protocol::PinRequest>,
) -> Response {
    match state.engine.pin(&request.id, request.pinned).await {
        Ok(Some(entry)) => Json(entry).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "entry not found").into_response(),
        Err(e) => error_response(e),
    }
}

/// Launch a registered app on this machine.
pub(super) async fn action_launch(
    State(state): State<AppState>,
    Json(request): Json<protocol::LaunchRequest>,
) -> Response {
    let config = launch_config(&state);
    match config.find_app(&request.name) {
        Some(app) => match Engine::spawn_app(app) {
            Ok(detail) => Json(protocol::ActionResult {
                ok: true,
                kind: "launch".to_string(),
                detail,
            })
            .into_response(),
            Err(e) => {
                tracing::warn!("launch of {:?} failed: {e}", request.name);
                error_response(e)
            }
        },
        None => (
            StatusCode::NOT_FOUND,
            format!(
                "app {:?} is not registered here - add it with `peercarry apps add`",
                request.name
            ),
        )
            .into_response(),
    }
}

/// `POST /v1/actions/dedupe` - drop older copies of the same content.
pub(super) async fn action_dedupe(State(state): State<AppState>) -> Response {
    match state.engine.dedupe() {
        Ok(removed) => Json(serde_json::json!({ "removed": removed })).into_response(),
        Err(e) => error_response(e),
    }
}
