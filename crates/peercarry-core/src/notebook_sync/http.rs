//! Local management routes, peer sync feed endpoint, and Tailscale peer gating.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{ConnectInfo, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::time;

use crate::notebook::{ApiError, NotebookItem, NotebookKind, NotebookTask};
use crate::server::AppState;
use crate::store::NotebookResolveOutcome;
use crate::tailscale::{self, Node, Status as TailscaleStatus};

use super::clock::{cursor_for, parse_cursor};
use super::model::{
    DiscoveredPeer, NotebookSnapshot, PeerSyncState, SyncFeedItem, SyncFeedResponse, SyncSettings,
    MAX_SYNC_PAGE_BYTES, MAX_SYNC_PAGE_ITEMS, MAX_SYNC_PEERS, SYNC_PROTOCOL,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsRequest {
    enabled: bool,
    peer_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunRequest {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveRequest {
    expected_revision: u64,
    version_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedQuery {
    after: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Serialize)]
struct ConflictVersionResponse {
    version_id: String,
    device_id: String,
    kind: NotebookKind,
    title: String,
    markdown: String,
    tasks: Vec<NotebookTask>,
    pinned: bool,
    trashed: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct PeerStatusResponse {
    node_id: String,
    host: Option<String>,
    state: PeerSyncState,
    last_success_at: Option<DateTime<Utc>>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct SyncStatusResponse {
    enabled: bool,
    ready: bool,
    needs_authentication: bool,
    peer_ids: Vec<String>,
    conflicted_items: usize,
    peers: Vec<PeerStatusResponse>,
}

pub(crate) fn local_router() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/notebook/sync/settings",
            get(get_settings).post(put_settings),
        )
        .route("/v1/notebook/sync/status", get(get_sync_status))
        .route("/v1/notebook/sync/run", post(request_sync_run))
        .route("/v1/notebook/{id}/conflicts", get(get_conflicts))
        .route("/v1/notebook/{id}/resolve", post(resolve_conflict))
        .layer(middleware::from_fn(crate::notebook::no_store))
        .layer(middleware::from_fn(crate::notebook::notebook_gate))
}

pub(crate) fn network_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/v1/notebook-sync/records", get(sync_records))
        .layer(middleware::from_fn(crate::notebook::no_store))
        .layer(middleware::from_fn_with_state(state, network_gate))
}

async fn get_settings(State(state): State<AppState>) -> Response {
    match state.store.sync_settings() {
        Ok(settings) => Json(settings).into_response(),
        Err(_) => ApiError::Storage.into_response(),
    }
}

async fn put_settings(State(state): State<AppState>, request: Request) -> Response {
    let request: SettingsRequest = match crate::notebook::parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    if request.peer_ids.len() > MAX_SYNC_PEERS {
        return ApiError::Invalid("too_many_peers", "最多可选择 16 台设备").into_response();
    }
    let unique_ids: HashSet<_> = request.peer_ids.iter().collect();
    if unique_ids.len() != request.peer_ids.len()
        || request.peer_ids.iter().any(|id| !valid_node_id(id))
    {
        return ApiError::Invalid("invalid_peers", "设备选择无效").into_response();
    }
    if request.enabled && request.peer_ids.is_empty() {
        return ApiError::Invalid("no_peers_selected", "开启同步前请先选择设备").into_response();
    }
    let auth_ready = state
        .config
        .network
        .auth_token
        .as_deref()
        .is_some_and(|token| token.len() >= 32);
    if request.enabled && !auth_ready {
        return ApiError::Conflict {
            error: "authentication_required",
            message: "自动同步需要至少 32 字节的服务认证令牌",
            current_revision: None,
        }
        .into_response();
    }

    let current_settings = match state.store.sync_settings() {
        Ok(settings) => settings,
        Err(_) => return ApiError::Storage.into_response(),
    };
    let only_previously_discovered = request
        .peer_ids
        .iter()
        .all(|id| current_settings.peer_ids.contains(id));
    if only_previously_discovered {
        let settings = SyncSettings {
            enabled: request.enabled,
            peer_ids: request.peer_ids,
        };
        return match state.store.update_sync_settings(settings.clone()) {
            Ok(()) => Json(settings).into_response(),
            Err(_) => ApiError::Storage.into_response(),
        };
    }

    let status = match bounded_tailscale_status().await {
        Some(status) => status,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                "device discovery unavailable",
            )
                .into_response()
        }
    };
    let peers = discovered_peers(&status);
    let own_id = status.this.as_ref().and_then(|node| node.id.as_deref());
    if request
        .peer_ids
        .iter()
        .any(|id| Some(id.as_str()) == own_id || !peers.iter().any(|peer| peer.node_id == *id))
    {
        return ApiError::Invalid("unknown_peer", "设备必须来自当前 Tailscale 发现列表")
            .into_response();
    }

    let settings = SyncSettings {
        enabled: request.enabled,
        peer_ids: request.peer_ids,
    };
    match state.store.update_sync_settings(settings.clone()) {
        Ok(()) => Json(settings).into_response(),
        Err(_) => ApiError::Storage.into_response(),
    }
}

async fn get_sync_status(State(state): State<AppState>) -> Response {
    let persisted = match state.store.sync_state() {
        Ok(value) => value,
        Err(_) => return ApiError::Storage.into_response(),
    };
    let auth_ready = state
        .config
        .network
        .auth_token
        .as_deref()
        .is_some_and(|token| token.len() >= 32);
    let discovery = bounded_tailscale_status().await;
    let peers = discovery.as_ref().map(discovered_peers).unwrap_or_default();
    let mut peer_statuses = Vec::with_capacity(persisted.settings.peer_ids.len());
    for node_id in &persisted.settings.peer_ids {
        let discovered = peers.iter().find(|peer| peer.node_id == *node_id);
        let progress = persisted.peers.get(node_id);
        let state = if !persisted.settings.enabled {
            PeerSyncState::Disabled
        } else if !auth_ready {
            PeerSyncState::Denied
        } else if discovered.is_none_or(|peer| !peer.online) {
            PeerSyncState::Offline
        } else if discovered.is_some_and(|peer| peer.ipv4.is_none()) {
            PeerSyncState::Error
        } else {
            progress.map_or(PeerSyncState::Offline, |progress| progress.state)
        };
        let error = if persisted.settings.enabled && !auth_ready {
            Some("authentication_required".to_string())
        } else if discovery.is_none() {
            Some("discovery_unavailable".to_string())
        } else if discovered.is_some_and(|peer| peer.online && peer.ipv4.is_none()) {
            Some("ambiguous_peer_address".to_string())
        } else {
            progress.and_then(|progress| progress.error.clone())
        };
        peer_statuses.push(PeerStatusResponse {
            node_id: node_id.clone(),
            host: discovered.map(|peer| peer.host.clone()),
            state,
            last_success_at: progress.and_then(|progress| progress.last_success_at),
            error,
        });
    }
    let conflicted_items = match state.store.notebook_conflict_count() {
        Ok(count) => count,
        Err(_) => return ApiError::Storage.into_response(),
    };
    Json(SyncStatusResponse {
        enabled: persisted.settings.enabled,
        ready: persisted.settings.enabled
            && auth_ready
            && !persisted.settings.peer_ids.is_empty()
            && discovery.is_some(),
        needs_authentication: persisted.settings.enabled && !auth_ready,
        peer_ids: persisted.settings.peer_ids,
        conflicted_items,
        peers: peer_statuses,
    })
    .into_response()
}

async fn request_sync_run(State(state): State<AppState>, request: Request) -> Response {
    let _: RunRequest = match crate::notebook::parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    if state.store.sync_state().is_err() {
        return ApiError::Storage.into_response();
    }
    state.store.sync_notifier().notify_one();
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({ "requested": true })),
    )
        .into_response()
}

async fn get_conflicts(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, axum::extract::rejection::PathRejection>,
) -> Response {
    let id = match crate::notebook::parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let versions = match state.store.notebook_conflict_versions(&id) {
        Ok(Some(versions)) => versions,
        Ok(None) => return ApiError::NotFound.into_response(),
        Err(_) => return ApiError::Storage.into_response(),
    };
    let versions = versions
        .into_iter()
        .map(|version| ConflictVersionResponse {
            version_id: version.version_id,
            device_id: version.author_replica_id,
            kind: version.content.kind,
            title: version.content.title,
            markdown: version.content.markdown,
            tasks: version.content.tasks,
            pinned: version.content.pinned,
            trashed: version.content.trashed,
            created_at: version.content.created_at,
            updated_at: version.content.updated_at,
        })
        .collect::<Vec<_>>();
    Json(serde_json::json!({ "versions": versions })).into_response()
}

async fn resolve_conflict(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, axum::extract::rejection::PathRejection>,
    request: Request,
) -> Response {
    let id = match crate::notebook::parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request: ResolveRequest = match crate::notebook::parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    match state
        .store
        .resolve_notebook_conflict(&id, request.expected_revision, &request.version_id)
    {
        Ok(NotebookResolveOutcome::Resolved) => match state.store.get_notebook_snapshot(&id) {
            Ok(Some(snapshot)) => notebook_item_response(snapshot, StatusCode::OK),
            _ => ApiError::Storage.into_response(),
        },
        Ok(NotebookResolveOutcome::NotFound) => ApiError::NotFound.into_response(),
        Ok(NotebookResolveOutcome::Conflict { current_revision }) => ApiError::Conflict {
            error: "revision_conflict",
            message: "笔记已更新，请重新加载冲突版本",
            current_revision: Some(current_revision),
        }
        .into_response(),
        Ok(NotebookResolveOutcome::VersionNotFound) => ApiError::Conflict {
            error: "version_not_found",
            message: "所选版本已不在当前冲突分支中",
            current_revision: None,
        }
        .into_response(),
        Ok(NotebookResolveOutcome::NotConflicted) => ApiError::Conflict {
            error: "not_conflicted",
            message: "笔记当前没有冲突版本",
            current_revision: None,
        }
        .into_response(),
        Err(crate::error::Error::TooLarge { .. }) => ApiError::QuotaExceeded.into_response(),
        Err(_) => ApiError::Storage.into_response(),
    }
}

fn notebook_item_response(snapshot: NotebookSnapshot, status: StatusCode) -> Response {
    #[derive(Serialize)]
    struct ItemResponse<'a> {
        #[serde(flatten)]
        item: &'a NotebookItem,
        version_id: &'a str,
        conflict_count: usize,
    }
    let body = ItemResponse {
        item: &snapshot.item,
        version_id: &snapshot.version_id,
        conflict_count: snapshot.conflict_count,
    };
    (status, Json(body)).into_response()
}

async fn sync_records(
    State(state): State<AppState>,
    query: std::result::Result<Query<FeedQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(_) => return (StatusCode::BAD_REQUEST, "invalid query").into_response(),
    };
    let limit = query.limit.unwrap_or(MAX_SYNC_PAGE_ITEMS);
    if limit == 0 || limit > MAX_SYNC_PAGE_ITEMS {
        return (StatusCode::BAD_REQUEST, "invalid page limit").into_response();
    }
    let after = match query.after.as_deref() {
        Some(value) => match parse_cursor(value) {
            Some(cursor) => Some(cursor),
            None => return (StatusCode::BAD_REQUEST, "invalid cursor").into_response(),
        },
        None => None,
    };
    let mut versions = match state.store.all_notebook_sync_versions() {
        Ok(versions) => versions,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "sync storage error").into_response(),
    };
    versions.retain(|(note_id, version)| {
        after.as_ref().is_none_or(|cursor| {
            (note_id.as_str(), version.version_id.as_str()) > (cursor.0.as_str(), cursor.1.as_str())
        })
    });
    let mut items = Vec::new();
    for (note_id, version) in versions.iter().take(limit) {
        items.push(SyncFeedItem {
            note_id: note_id.clone(),
            versions: vec![version.clone()],
        });
        let last = items.last().and_then(|item| item.versions.first()).unwrap();
        let provisional = SyncFeedResponse {
            protocol: SYNC_PROTOCOL,
            items: items.clone(),
            next_after: Some(cursor_for(note_id, &last.version_id)),
        };
        match serde_json::to_vec(&provisional) {
            Ok(bytes) if bytes.len() <= MAX_SYNC_PAGE_BYTES => {}
            _ => {
                items.pop();
                if items.is_empty() {
                    return (StatusCode::PAYLOAD_TOO_LARGE, "sync version too large")
                        .into_response();
                }
                break;
            }
        }
    }
    let has_more = items.len() < versions.len();
    let next_after = if has_more {
        let Some(last) = items.last() else {
            return (StatusCode::PAYLOAD_TOO_LARGE, "sync version too large").into_response();
        };
        Some(cursor_for(&last.note_id, &last.versions[0].version_id))
    } else {
        None
    };
    let response = SyncFeedResponse {
        protocol: SYNC_PROTOCOL,
        items,
        next_after,
    };
    match serde_json::to_vec(&response) {
        Ok(bytes) if bytes.len() <= MAX_SYNC_PAGE_BYTES => Json(response).into_response(),
        _ => (StatusCode::PAYLOAD_TOO_LARGE, "sync page too large").into_response(),
    }
}

async fn network_gate(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let source = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    #[cfg(test)]
    let injected_status = test_tailscale_status(&request);
    #[cfg(not(test))]
    let injected_status: Option<TailscaleStatus> = None;
    let status = match injected_status {
        Some(status) => Some(status),
        None => bounded_tailscale_status().await,
    };
    let Some(status) = status else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(node_id) = authenticated_peer(
        request.headers(),
        state.config.network.auth_token.as_deref(),
        source,
        &status,
    ) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    match state.store.peer_is_selected(&node_id) {
        Ok(true) => next.run(request).await,
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct TestTailscaleStatus(pub(super) serde_json::Value);

#[cfg(test)]
fn test_tailscale_status(request: &Request) -> Option<TailscaleStatus> {
    request
        .extensions()
        .get::<TestTailscaleStatus>()
        .and_then(|status| serde_json::from_value(status.0.clone()).ok())
}

pub(super) fn authenticated_peer(
    headers: &HeaderMap,
    expected_token: Option<&str>,
    source: Option<IpAddr>,
    status: &TailscaleStatus,
) -> Option<String> {
    let expected = expected_token.filter(|token| token.len() >= 32)?;
    let provided = headers
        .get(crate::protocol::TOKEN_HEADER)
        .and_then(|value| value.to_str().ok());
    if provided != Some(expected)
        || headers.contains_key(header::ORIGIN)
        || headers.contains_key("sec-fetch-site")
    {
        return None;
    }
    resolve_peer_for_source(status, source?)
}

pub(super) async fn bounded_tailscale_status() -> Option<TailscaleStatus> {
    match time::timeout(Duration::from_secs(5), tailscale::status()).await {
        Ok(Ok(status)) => Some(status),
        _ => None,
    }
}

fn resolve_peer_for_source(status: &TailscaleStatus, source: IpAddr) -> Option<String> {
    if !is_tailscale_ip(source) {
        return None;
    }
    let mut matches = status.peers.as_ref()?.values().filter_map(|node| {
        let os = node.os.as_deref().unwrap_or_default();
        if !matches!(os, "macOS" | "windows" | "linux") {
            return None;
        }
        let id = node.id.as_deref()?;
        let found = node
            .tailscale_ips
            .as_ref()?
            .iter()
            .filter_map(|address| IpAddr::from_str(address).ok())
            .any(|address| address == source);
        found.then_some(id)
    });
    let id = matches.next()?;
    if matches.next().is_some() || !valid_node_id(id) {
        return None;
    }
    Some(id.to_owned())
}

pub(super) fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => (u32::from(ip) & 0xffc0_0000) == u32::from(Ipv4Addr::new(100, 64, 0, 0)),
        IpAddr::V6(ip) => ip.octets()[..6] == [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0],
    }
}

fn valid_node_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control)
}

pub(super) fn discovered_peers(status: &TailscaleStatus) -> Vec<DiscoveredPeer> {
    let mut peers = status
        .peers
        .as_ref()
        .into_iter()
        .flat_map(|peers| peers.values())
        .filter_map(|node: &Node| {
            if !matches!(node.os.as_deref(), Some("macOS" | "windows" | "linux")) {
                return None;
            }
            let node_id = node.id.clone()?;
            if !valid_node_id(&node_id) {
                return None;
            }
            let ipv4 = node
                .tailscale_ips
                .iter()
                .flatten()
                .filter_map(|value| Ipv4Addr::from_str(value).ok())
                .find(|address| is_tailscale_ip(IpAddr::V4(*address)));
            Some(DiscoveredPeer {
                node_id,
                host: node
                    .host_name
                    .clone()
                    .filter(|host| !host.is_empty())
                    .or_else(|| ipv4.map(|address| address.to_string()))
                    .unwrap_or_else(|| "Tailscale peer".to_string()),
                online: node.online.unwrap_or(false),
                ipv4,
            })
        })
        .collect::<Vec<_>>();
    let mut seen_ids = HashSet::new();
    let mut duplicate_ids = HashSet::new();
    for peer in &peers {
        if !seen_ids.insert(peer.node_id.clone()) {
            duplicate_ids.insert(peer.node_id.clone());
        }
    }
    peers.retain(|peer| !duplicate_ids.contains(&peer.node_id));
    let mut seen_ips = HashSet::new();
    let mut duplicate_ips = HashSet::new();
    for peer in peers.iter().filter_map(|peer| peer.ipv4) {
        if !seen_ips.insert(peer) {
            duplicate_ips.insert(peer);
        }
    }
    for peer in &mut peers {
        if peer.ipv4.is_some_and(|ip| duplicate_ips.contains(&ip)) {
            peer.ipv4 = None;
        }
    }
    peers.sort_by(|left, right| left.node_id.cmp(&right.node_id));
    peers
}
