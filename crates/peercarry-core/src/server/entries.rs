//! Entry, timeline, blob, thumbnail, peer, and handshake HTTP handlers.

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use tokio_util::io::ReaderStream;

use crate::model::Entry;
use crate::protocol;

use super::{error_response, AppState};

pub(crate) async fn hello(State(state): State<AppState>) -> impl IntoResponse {
    Json(protocol::HelloResponse {
        protocol: protocol::PROTOCOL_VERSION,
        host: state.origin.host.clone(),
        node_id: state.origin.node_id.clone(),
        os: state.origin.os.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        capabilities: if state.config.mobile.enabled {
            vec!["mobile-upload-v1".into()]
        } else {
            Vec::new()
        },
    })
}

/// Names of the apps this machine offers for launching.
///
/// Only names travel: paths and arguments stay in the local config.
pub(super) async fn list_apps(State(state): State<AppState>) -> impl IntoResponse {
    let mut names: Vec<String> = state.config.apps.iter().map(|a| a.name.clone()).collect();
    names.sort();
    Json(names)
}

pub(super) async fn list_entries(
    State(state): State<AppState>,
    Query(query): Query<protocol::ListQuery>,
) -> impl IntoResponse {
    let limit = query.limit.unwrap_or(50).clamp(1, 500);
    let kind = match query.kind.as_deref() {
        Some("text") => Some(crate::model::EntryKind::Text),
        Some("image") => Some(crate::model::EntryKind::Image),
        Some("files") => Some(crate::model::EntryKind::Files),
        _ => None,
    };

    match state.store.list(limit, kind) {
        Ok(entries) => Json(entries).into_response(),
        Err(e) => {
            tracing::error!("list failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    }
}

/// Aggregated, optionally filtered history - the searchable timeline behind
/// the built-in page and `peercarry search`.
pub(super) async fn timeline(
    State(state): State<AppState>,
    Query(query): Query<protocol::TimelineQuery>,
) -> impl IntoResponse {
    let per_peer = query.limit.unwrap_or(200).clamp(1, 500);
    let max = query.max.unwrap_or(1000).clamp(1, 5000);
    match state.engine.list_all(per_peer).await {
        Ok(entries) => {
            let mut entries: Vec<Entry> = entries
                .into_iter()
                .filter(|e| match query.q.as_deref() {
                    Some(q) => e.matches(q),
                    None => true,
                })
                .take(max)
                .collect();
            // `list_all` sorts when it merges, but keep the invariant local
            // so the endpoint does not depend on that detail.
            entries.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            Json(entries).into_response()
        }
        Err(e) => {
            tracing::error!("timeline failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    }
}

pub(crate) async fn push_entry(
    State(state): State<AppState>,
    Json(mut entry): Json<Entry>,
) -> impl IntoResponse {
    // Reject oversized inline payloads before they touch the store.
    if let Some(blob) = &entry.blob {
        if let Some(inline) = &blob.inline {
            if inline.len() as u64 > state.config.limits.max_transfer_bytes {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "inline payload exceeds limit",
                )
                    .into_response();
            }
        }
    }
    if entry.text.as_ref().map(|t| t.len() as u64) > Some(state.config.limits.max_transfer_bytes) {
        return (StatusCode::PAYLOAD_TOO_LARGE, "text payload exceeds limit").into_response();
    }

    entry.preview = entry.build_preview();
    let id = entry.id.clone();

    // A peer that re-captured content it already sent carries a fresh id.
    // Drop our stale copy from the same origin so the refreshed record takes
    // its place instead of piling up duplicates. A pinned copy is a local
    // promise to keep that record: the identical payload is already here, so
    // the push is acknowledged without storing a second one.
    if state.config.storage.dedupe {
        let fingerprint = entry.fingerprint();
        let stale = state
            .store
            .list(state.config.storage.history_limit.max(1), None)
            .ok()
            .and_then(|entries| {
                entries.into_iter().find(|e| {
                    e.id != entry.id
                        && e.fingerprint() == fingerprint
                        && e.origin.host == entry.origin.host
                })
            });
        match stale {
            Some(stale) if stale.pinned => {
                tracing::info!(
                    "pushed entry {} matches pinned copy {}; not stored",
                    id,
                    stale.id
                );
                return Json(protocol::PushResponse { accepted: 0, id }).into_response();
            }
            Some(stale) => match state.store.delete(&stale.id) {
                Ok(true) => tracing::info!("replaced stale copy {} with pushed entry", stale.id),
                Ok(false) => {}
                Err(e) => tracing::warn!("could not drop stale copy {}: {e}", stale.id),
            },
            None => {}
        }
    }

    match state.store.insert(&entry) {
        Ok(()) => {
            if let Err(e) = state.store.prune(state.config.storage.history_limit) {
                tracing::warn!("prune failed: {e}");
            }
            Json(protocol::PushResponse { accepted: 1, id }).into_response()
        }
        Err(e) => {
            tracing::error!("insert failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    }
}

pub(super) async fn get_entry(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match state.store.get(&id) {
        Ok(Some(entry)) => Json(entry).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub(super) async fn delete_entry(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    match state.store.delete(&id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// `GET /v1/entries/{id}/thumb` - the small preview of an image entry.
///
/// Read-only and tiny, so peers may ask for it directly. When the entry is
/// not held here the bytes are fetched from whichever node captured it.
pub(super) async fn get_thumb(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.engine.thumbnail_for(&id).await {
        Ok(bytes) => Response::builder()
            .header(header::CONTENT_TYPE, "image/png")
            .header(header::CACHE_CONTROL, "private, max-age=31536000")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(e) => error_response(e),
    }
}

pub(super) async fn get_blob(
    State(state): State<AppState>,
    AxumPath(hash): AxumPath<String>,
) -> impl IntoResponse {
    // Guard against path traversal: only hex hashes reach the filesystem.
    if !hash.chars().all(|c| c.is_ascii_hexdigit()) || hash.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }

    match state.store.open_blob(&hash) {
        Ok(Some(file)) => {
            let stream = ReaderStream::new(tokio::fs::File::from_std(file));
            Response::builder()
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CACHE_CONTROL, "private, max-age=31536000")
                .body(Body::from_stream(stream))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub(super) async fn list_peers(State(state): State<AppState>) -> Response {
    match crate::tailscale::peers(state.config.network.port).await {
        Ok(peers) => Json(peers).into_response(),
        Err(_) => (StatusCode::BAD_GATEWAY, "device discovery unavailable").into_response(),
    }
}
