//! Background notebook replication worker and paginated feed client.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::Utc;
use futures_util::StreamExt;
use tokio::time::{self, MissedTickBehavior};

use crate::config::Config;
use crate::store::{Store, SyncApplyOutcome};

use super::clock::{invalid_sync_data, parse_cursor, validate_version};
use super::http::{bounded_tailscale_status, discovered_peers, is_tailscale_ip};
use super::model::{
    DiscoveredPeer, PeerSyncState, SyncFeedResponse, SyncVersion, MAX_SYNC_PAGES_PER_RUN,
    MAX_SYNC_PAGE_BYTES, MAX_SYNC_PAGE_ITEMS, SYNC_PROTOCOL,
};

pub(crate) async fn run_worker(config: Arc<Config>, store: Arc<Store>) {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            tracing::error!("notebook sync client could not be initialized");
            return;
        }
    };
    let notifier = store.sync_notifier();
    let mut interval = time::interval(Duration::from_secs(15));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let forced = tokio::select! {
            _ = interval.tick() => false,
            _ = notifier.notified() => true,
        };

        let state = match store.sync_state() {
            Ok(state) => state,
            Err(_) => continue,
        };
        if !state.settings.enabled || state.settings.peer_ids.is_empty() {
            continue;
        }
        let generation = state.settings_generation;
        let Some(token) = config
            .network
            .auth_token
            .as_deref()
            .filter(|token| token.len() >= 32)
        else {
            continue;
        };

        let discovered = match bounded_tailscale_status().await {
            Some(status) => discovered_peers(&status),
            None => {
                for node_id in &state.settings.peer_ids {
                    set_peer_error(
                        &store,
                        node_id,
                        generation,
                        PeerSyncState::Error,
                        "discovery_unavailable",
                    );
                }
                continue;
            }
        };
        for node_id in &state.settings.peer_ids {
            let current = match store.sync_state() {
                Ok(current)
                    if current.settings.enabled
                        && current.settings_generation == generation
                        && current.settings.peer_ids.iter().any(|id| id == node_id) =>
                {
                    current
                }
                _ => break,
            };
            let Some(peer) = discovered.iter().find(|peer| peer.node_id == *node_id) else {
                set_peer_error(
                    &store,
                    node_id,
                    generation,
                    PeerSyncState::Offline,
                    "peer_unavailable",
                );
                continue;
            };
            if !peer.online {
                set_peer_error(
                    &store,
                    node_id,
                    generation,
                    PeerSyncState::Offline,
                    "peer_offline",
                );
                continue;
            }
            if peer.ipv4.is_none() {
                set_peer_error(
                    &store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "ambiguous_peer_address",
                );
                continue;
            }
            let progress = current.peers.get(node_id).cloned().unwrap_or_default();
            if !forced
                && progress
                    .retry_after
                    .is_some_and(|deadline| deadline > Utc::now())
            {
                continue;
            }
            let _ = store.update_peer_progress(node_id, generation, |progress| {
                progress.state = PeerSyncState::Checking;
                progress.error = None;
            });
            sync_peer_pages(
                &client,
                config.network.port,
                token,
                &store,
                node_id,
                generation,
                peer,
            )
            .await;
        }
    }
}

fn set_peer_error(store: &Store, node_id: &str, generation: u64, state: PeerSyncState, code: &str) {
    let _ = store.update_peer_progress(node_id, generation, |progress| {
        progress.state = state;
        progress.error = Some(code.to_string());
        progress.failures = progress.failures.saturating_add(1);
        let exponent = u32::from(progress.failures.min(7));
        let delay = 1i64.checked_shl(exponent).unwrap_or(120).min(120);
        progress.retry_after = Some(Utc::now() + chrono::Duration::seconds(delay));
    });
}

async fn sync_peer_pages(
    client: &reqwest::Client,
    port: u16,
    token: &str,
    store: &Store,
    node_id: &str,
    generation: u64,
    peer: &DiscoveredPeer,
) {
    let Some(ip) = peer.ipv4 else {
        return;
    };
    let Some(endpoint) = feed_endpoint(ip, port) else {
        set_peer_error(
            store,
            node_id,
            generation,
            PeerSyncState::Error,
            "invalid_peer",
        );
        return;
    };
    sync_peer_pages_at_endpoint(client, endpoint, token, store, node_id, generation).await;
}

pub(super) async fn sync_peer_pages_at_endpoint(
    client: &reqwest::Client,
    endpoint: reqwest::Url,
    token: &str,
    store: &Store,
    node_id: &str,
    generation: u64,
) {
    for _ in 0..MAX_SYNC_PAGES_PER_RUN {
        let current = match store.sync_state() {
            Ok(current)
                if current.settings.enabled
                    && current.settings_generation == generation
                    && current.settings.peer_ids.iter().any(|id| id == node_id) =>
            {
                current
            }
            _ => return,
        };
        let expected_cursor = current
            .peers
            .get(node_id)
            .and_then(|progress| progress.cursor.clone());
        let url = feed_request_url(endpoint.clone(), expected_cursor.as_deref());
        let response = match client
            .get(url)
            .header(crate::protocol::TOKEN_HEADER, token)
            .send()
            .await
        {
            Ok(response) => response,
            Err(_) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "network_error",
                );
                return;
            }
        };
        match response.status() {
            StatusCode::NOT_FOUND => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Unsupported,
                    "unsupported_peer",
                );
                return;
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Denied,
                    "peer_denied",
                );
                return;
            }
            StatusCode::PAYLOAD_TOO_LARGE => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::QuotaExceeded,
                    "peer_page_too_large",
                );
                return;
            }
            status if !status.is_success() => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "peer_error",
                );
                return;
            }
            _ => {}
        }
        let bytes = match read_bounded_response(response).await {
            Ok(bytes) => bytes,
            Err(ResponseReadError::TooLarge) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::QuotaExceeded,
                    "peer_page_too_large",
                );
                return;
            }
            Err(ResponseReadError::Network) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "network_error",
                );
                return;
            }
        };
        let page: SyncFeedResponse = match serde_json::from_slice(&bytes) {
            Ok(page) => page,
            Err(_) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "invalid_response",
                );
                return;
            }
        };
        let versions = match validate_feed_page(&page, expected_cursor.as_deref()) {
            Ok(versions) => versions,
            Err(_) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "invalid_response",
                );
                return;
            }
        };
        if !store.peer_is_selected(node_id).unwrap_or(false) {
            return;
        }
        let completed = page.next_after.is_none();
        let next_cursor = page.next_after.clone();
        match store.apply_sync_page(
            node_id,
            generation,
            expected_cursor.as_deref(),
            next_cursor,
            completed,
            versions,
        ) {
            Ok(SyncApplyOutcome::Applied) => {
                if completed {
                    return;
                }
            }
            Ok(SyncApplyOutcome::SettingsRevoked | SyncApplyOutcome::CursorChanged) => return,
            Err(crate::error::Error::TooLarge { .. }) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::QuotaExceeded,
                    "local_quota_exceeded",
                );
                return;
            }
            Err(_) => {
                set_peer_error(
                    store,
                    node_id,
                    generation,
                    PeerSyncState::Error,
                    "merge_failed",
                );
                return;
            }
        }
    }
}

fn feed_endpoint(ip: Ipv4Addr, port: u16) -> Option<reqwest::Url> {
    if port == 0 || !is_tailscale_ip(IpAddr::V4(ip)) {
        return None;
    }
    reqwest::Url::parse(&format!("http://{ip}:{port}/v1/notebook-sync/records")).ok()
}

fn feed_request_url(mut endpoint: reqwest::Url, after: Option<&str>) -> reqwest::Url {
    endpoint.set_query(None);
    let mut query = endpoint.query_pairs_mut();
    query.append_pair("limit", &MAX_SYNC_PAGE_ITEMS.to_string());
    if let Some(after) = after {
        query.append_pair("after", after);
    }
    drop(query);
    endpoint
}

enum ResponseReadError {
    TooLarge,
    Network,
}

async fn read_bounded_response(
    response: reqwest::Response,
) -> std::result::Result<Vec<u8>, ResponseReadError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_SYNC_PAGE_BYTES as u64)
    {
        return Err(ResponseReadError::TooLarge);
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ResponseReadError::Network)?;
        if bytes.len().saturating_add(chunk.len()) > MAX_SYNC_PAGE_BYTES {
            return Err(ResponseReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) fn validate_feed_page(
    page: &SyncFeedResponse,
    after: Option<&str>,
) -> crate::error::Result<Vec<(String, SyncVersion)>> {
    if page.protocol != SYNC_PROTOCOL || page.items.len() > MAX_SYNC_PAGE_ITEMS {
        return Err(invalid_sync_data());
    }
    let after_key = after.and_then(parse_cursor);
    if after.is_some() && after_key.is_none() {
        return Err(invalid_sync_data());
    }
    let mut versions = Vec::with_capacity(page.items.len());
    let mut previous: Option<(String, String)> = after_key;
    for item in &page.items {
        if item.versions.len() != 1 {
            return Err(invalid_sync_data());
        }
        let version = item.versions[0].clone();
        validate_version(&item.note_id, &version)?;
        let key = (item.note_id.clone(), version.version_id.clone());
        if previous.as_ref().is_some_and(|previous| {
            (key.0.as_str(), key.1.as_str()) <= (previous.0.as_str(), previous.1.as_str())
        }) {
            return Err(invalid_sync_data());
        }
        previous = Some(key);
        versions.push((item.note_id.clone(), version));
    }
    match (&page.next_after, versions.last()) {
        (Some(cursor), Some((note_id, version)))
            if parse_cursor(cursor).as_ref()
                == Some(&(note_id.clone(), version.version_id.clone())) => {}
        (Some(_), _) => return Err(invalid_sync_data()),
        (None, _) => {}
    }
    Ok(versions)
}
