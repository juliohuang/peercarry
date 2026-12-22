use super::clock::{
    choose_primary, content_from_item, cursor_for, initial_version, make_version, merge_version,
    validate_clock, validate_version,
};
use super::http::{authenticated_peer, network_router, TestTailscaleStatus};
use super::model::{
    PeerSyncState, SyncFeedItem, SyncFeedResponse, SyncSettings, SyncVersion, MAX_CLOCK_REPLICAS,
    MAX_SYNC_HEADS, MAX_SYNC_PAGE_BYTES, MAX_SYNC_PAGE_ITEMS, SYNC_PROTOCOL,
};
use super::worker::{run_worker, sync_peer_pages_at_endpoint, validate_feed_page};
use crate::config::Config;
use crate::notebook::{NotebookItem, NotebookKind, NotebookTask};
use crate::store::{NotebookResolveOutcome, SyncApplyOutcome};
use crate::store::{NotebookWriteOutcome, Store};
use crate::tailscale::Status as TailscaleStatus;
use crate::{engine::Engine, model::Origin, server::AppState};
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use chrono::Utc;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const TEST_TOKEN: &str = "notebook-sync-network-test-token-32-bytes";
const FEED_PATH: &str = "/v1/notebook-sync/records";
type PageHook = Arc<dyn Fn() + Send + Sync>;

struct TestFeedServer {
    endpoint: reqwest::Url,
    request_count: Arc<AtomicUsize>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl TestFeedServer {
    async fn start(
        store: Arc<Store>,
        source_ip: IpAddr,
        status: serde_json::Value,
        after_first_page: Option<PageHook>,
    ) -> Self {
        let mut config = Config::default();
        config.network.auth_token = Some(TEST_TOKEN.to_string());
        let config = Arc::new(config);
        let origin = Origin {
            host: "notebook-sync-test".to_string(),
            node_id: "notebook-sync-test-node".to_string(),
            addr: "http://127.0.0.1".to_string(),
            os: "test".to_string(),
        };
        let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin.clone()).unwrap());
        let state = AppState {
            store,
            config,
            origin,
            engine,
        };
        let request_count = Arc::new(AtomicUsize::new(0));
        let server_request_count = request_count.clone();
        let app = Router::new()
            .merge(network_router(state.clone()))
            .layer(middleware::from_fn(
                move |mut request: Request, next: Next| {
                    let status = status.clone();
                    let request_count = server_request_count.clone();
                    let after_first_page = after_first_page.clone();
                    async move {
                        let is_feed = request.uri().path() == FEED_PATH;
                        request
                            .extensions_mut()
                            .insert(ConnectInfo(SocketAddr::new(source_ip, 12345)));
                        request.extensions_mut().insert(TestTailscaleStatus(status));
                        let response = next.run(request).await;
                        if is_feed && request_count.fetch_add(1, Ordering::SeqCst) == 0 {
                            if let Some(hook) = after_first_page {
                                hook();
                            }
                        }
                        response
                    }
                },
            ))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            endpoint: reqwest::Url::parse(&format!("http://{address}{FEED_PATH}")).unwrap(),
            request_count,
            task: Some(task),
        }
    }

    async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for TestFeedServer {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

struct RawFeedServer {
    endpoint: reqwest::Url,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl RawFeedServer {
    async fn start(status: StatusCode, body: Bytes, stream_body: bool) -> Self {
        let app = Router::new().route(
            FEED_PATH,
            get(move || {
                let body = body.clone();
                async move {
                    let body = if stream_body {
                        Body::from_stream(futures_util::stream::iter(vec![Ok::<_, Infallible>(
                            body,
                        )]))
                    } else {
                        Body::from(body)
                    };
                    Response::builder().status(status).body(body).unwrap()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            endpoint: reqwest::Url::parse(&format!("http://{address}{FEED_PATH}")).unwrap(),
            task: Some(task),
        }
    }

    async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for RawFeedServer {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn source_status(node_id: &str, source_ip: IpAddr) -> serde_json::Value {
    serde_json::json!({
        "Peer": {
            "test-source": {
                "ID": node_id,
                "OS": "linux",
                "TailscaleIPs": [source_ip.to_string()],
                "Online": true
            }
        }
    })
}

fn test_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn test_store_at() -> (Store, std::path::PathBuf) {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/session-notebook-sync")
        .join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("state.redb");
    (Store::open_isolated_for_tests(&path).unwrap(), path)
}

fn test_store() -> Store {
    test_store_at().0
}

fn item(kind: NotebookKind, title: &str) -> NotebookItem {
    NotebookItem {
        id: Uuid::new_v4().hyphenated().to_string(),
        kind,
        title: title.to_string(),
        markdown: String::new(),
        tasks: if kind == NotebookKind::Todo {
            vec![NotebookTask {
                id: Uuid::new_v4().hyphenated().to_string(),
                text: "sync this task".to_string(),
                done: false,
            }]
        } else {
            Vec::new()
        },
        pinned: false,
        trashed: false,
        revision: 1,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        version_id: None,
        conflict_count: 0,
    }
}

fn select_peer(store: &Store, node_id: &str) -> u64 {
    store
        .update_sync_settings(SyncSettings {
            enabled: true,
            peer_ids: vec![node_id.to_string()],
        })
        .unwrap();
    store.sync_state().unwrap().settings_generation
}

fn versions_for(store: &Store, id: &str) -> Vec<SyncVersion> {
    store
        .all_notebook_sync_versions()
        .unwrap()
        .into_iter()
        .filter_map(|(note_id, version)| (note_id == id).then_some(version))
        .collect()
}

fn exchange_one(destination: &Store, source_node: &str, id: &str, version: SyncVersion) {
    let generation = select_peer(destination, source_node);
    assert_eq!(
        destination
            .apply_sync_page(
                source_node,
                generation,
                None,
                None,
                true,
                vec![(id.to_string(), version)],
            )
            .unwrap(),
        SyncApplyOutcome::Applied
    );
}

fn local_edit(store: &Store, id: &str, edit: impl FnOnce(&mut NotebookItem)) {
    let snapshot = store.get_notebook_snapshot(id).unwrap().unwrap();
    let expected = snapshot.item.revision;
    let mut item = snapshot.item;
    edit(&mut item);
    item.revision += 1;
    item.updated_at = Utc::now();
    assert_eq!(
        store
            .update_notebook_local(&item, expected, 1_000, 32 * 1024 * 1024)
            .unwrap(),
        NotebookWriteOutcome::Stored
    );
}

#[test]
fn todo_edit_trash_restore_exchange_is_idempotent_and_persists() {
    let (first, first_path) = test_store_at();
    let second = test_store();
    let created = item(NotebookKind::Todo, "shared todo");
    let id = created.id.clone();
    assert_eq!(
        first
            .create_notebook_local(&created, 1_000, 32 * 1024 * 1024)
            .unwrap(),
        NotebookWriteOutcome::Stored
    );
    exchange_one(
        &second,
        "node-first",
        &id,
        versions_for(&first, &id)[0].clone(),
    );

    local_edit(&second, &id, |item| item.tasks[0].done = true);
    exchange_one(
        &first,
        "node-second",
        &id,
        versions_for(&second, &id)[0].clone(),
    );
    let first_revision = first
        .get_notebook_snapshot(&id)
        .unwrap()
        .unwrap()
        .item
        .revision;
    assert!(
        first
            .get_notebook_snapshot(&id)
            .unwrap()
            .unwrap()
            .item
            .tasks[0]
            .done
    );
    exchange_one(
        &first,
        "node-second",
        &id,
        versions_for(&second, &id)[0].clone(),
    );
    assert_eq!(
        first
            .get_notebook_snapshot(&id)
            .unwrap()
            .unwrap()
            .item
            .revision,
        first_revision,
        "idempotent sync must not create a local edit"
    );

    local_edit(&first, &id, |item| item.trashed = true);
    exchange_one(
        &second,
        "node-first",
        &id,
        versions_for(&first, &id)[0].clone(),
    );
    assert!(
        second
            .get_notebook_snapshot(&id)
            .unwrap()
            .unwrap()
            .item
            .trashed
    );
    local_edit(&second, &id, |item| item.trashed = false);
    exchange_one(
        &first,
        "node-second",
        &id,
        versions_for(&second, &id)[0].clone(),
    );
    let snapshot = first.get_notebook_snapshot(&id).unwrap().unwrap();
    assert!(!snapshot.item.trashed);
    assert_eq!(snapshot.conflict_count, 0);

    let sync_state_before_restart = first.sync_state().unwrap();
    drop(first);
    let reopened = Store::open_isolated_for_tests(&first_path).unwrap();
    let persisted = reopened.get_notebook_snapshot(&id).unwrap().unwrap();
    assert!(!persisted.item.trashed);
    assert_eq!(persisted.conflict_count, 0);
    assert!(persisted.item.tasks[0].done);
    assert_eq!(reopened.sync_state().unwrap(), sync_state_before_restart);
}

#[test]
fn concurrent_branches_require_resolution_and_late_old_version_cannot_resurrect() {
    let first = test_store();
    let second = test_store();
    let created = item(NotebookKind::Markdown, "base");
    let id = created.id.clone();
    first
        .create_notebook_local(&created, 1_000, 32 * 1024 * 1024)
        .unwrap();
    exchange_one(
        &second,
        "node-first",
        &id,
        versions_for(&first, &id)[0].clone(),
    );
    local_edit(&first, &id, |item| item.title = "first branch".to_string());
    let old_first_branch = versions_for(&first, &id)[0].clone();
    local_edit(&second, &id, |item| {
        item.title = "second branch".to_string()
    });
    let second_branch = versions_for(&second, &id)[0].clone();
    exchange_one(&first, "node-second", &id, second_branch.clone());

    let conflict = first.get_notebook_snapshot(&id).unwrap().unwrap();
    assert_eq!(conflict.conflict_count, 1);
    let mut attempted = conflict.item.clone();
    attempted.title = "must not overwrite conflict".to_string();
    attempted.revision += 1;
    assert!(matches!(
        first
            .update_notebook_local(&attempted, conflict.item.revision, 1_000, 32 * 1024 * 1024)
            .unwrap(),
        NotebookWriteOutcome::SyncConflict { .. }
    ));
    assert_eq!(
        first
            .resolve_notebook_conflict(&id, conflict.item.revision, &second_branch.version_id)
            .unwrap(),
        NotebookResolveOutcome::Resolved
    );
    let resolved = first.get_notebook_snapshot(&id).unwrap().unwrap();
    assert_eq!(resolved.item.title, "second branch");
    assert_eq!(resolved.conflict_count, 0);
    let before_late = resolved.item.revision;
    exchange_one(&first, "node-second", &id, old_first_branch);
    let after_late = first.get_notebook_snapshot(&id).unwrap().unwrap();
    assert_eq!(after_late.item.revision, before_late);
    assert_eq!(after_late.item.title, "second branch");
    assert_eq!(after_late.conflict_count, 0);
}

#[test]
fn concurrent_conflict_resolutions_commit_at_most_once() {
    let first = Arc::new(test_store());
    let second = test_store();
    let created = item(NotebookKind::Markdown, "resolve race base");
    let id = created.id.clone();
    first
        .create_notebook_local(&created, 1_000, 32 * 1024 * 1024)
        .unwrap();
    exchange_one(
        &second,
        "node-first",
        &id,
        versions_for(&first, &id)[0].clone(),
    );
    local_edit(&first, &id, |item| item.title = "first branch".to_string());
    local_edit(&second, &id, |item| {
        item.title = "second branch".to_string()
    });
    exchange_one(
        &first,
        "node-second",
        &id,
        versions_for(&second, &id)[0].clone(),
    );
    let conflict = first.get_notebook_snapshot(&id).unwrap().unwrap();
    assert_eq!(conflict.conflict_count, 1);
    let revision = conflict.item.revision;
    let version_ids = first
        .notebook_conflict_versions(&id)
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|version| version.version_id)
        .collect::<Vec<_>>();
    assert_eq!(version_ids.len(), 2);

    let barrier = Arc::new(std::sync::Barrier::new(version_ids.len() + 1));
    let workers = version_ids
        .into_iter()
        .map(|version_id| {
            let store = first.clone();
            let barrier = barrier.clone();
            let id = id.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store
                    .resolve_notebook_conflict(&id, revision, &version_id)
                    .unwrap()
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    let outcomes = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| **outcome == NotebookResolveOutcome::Resolved)
            .count(),
        1
    );
    let resolved = first.get_notebook_snapshot(&id).unwrap().unwrap();
    assert_eq!(resolved.conflict_count, 0);
    assert_eq!(resolved.item.revision, revision + 1);
    assert!(matches!(
        resolved.item.title.as_str(),
        "first branch" | "second branch"
    ));
}

#[test]
fn settings_generation_revokes_an_in_flight_page_after_reselection() {
    let store = test_store();
    let item = item(NotebookKind::Markdown, "in flight");
    let id = item.id.clone();
    let replica = Uuid::new_v4().hyphenated().to_string();
    let version = make_version(
        content_from_item(&item),
        BTreeMap::from([(replica.clone(), 1)]),
        replica,
    )
    .unwrap();
    let old_generation = select_peer(&store, "node-source");
    store
        .update_sync_settings(SyncSettings {
            enabled: false,
            peer_ids: Vec::new(),
        })
        .unwrap();
    let current_generation = select_peer(&store, "node-source");
    assert!(current_generation > old_generation);
    assert_eq!(
        store
            .apply_sync_page(
                "node-source",
                old_generation,
                None,
                None,
                true,
                vec![(id.clone(), version)],
            )
            .unwrap(),
        SyncApplyOutcome::SettingsRevoked
    );
    assert!(store.get_notebook_snapshot(&id).unwrap().is_none());
}

#[test]
fn feed_gate_binds_authentication_to_one_discovered_tailnet_ip() {
    let status: TailscaleStatus = serde_json::from_value(serde_json::json!({
        "Self": { "ID": "self", "TailscaleIPs": ["100.64.0.1"] },
        "Peer": {
            "one": { "ID": "node-one", "OS": "linux", "TailscaleIPs": ["100.64.0.2"], "Online": true }
        }
    }))
    .unwrap();
    let token = "x".repeat(32);
    let mut headers = HeaderMap::new();
    headers.insert(crate::protocol::TOKEN_HEADER, token.parse().unwrap());
    let source = Some(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2)));
    assert_eq!(
        authenticated_peer(&headers, Some(&token), source, &status).as_deref(),
        Some("node-one")
    );
    assert!(authenticated_peer(&headers, Some("short"), source, &status).is_none());
    assert!(authenticated_peer(
        &headers,
        Some(&token),
        Some(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))),
        &status
    )
    .is_none());
    headers.insert(header::ORIGIN, "http://peer.example".parse().unwrap());
    assert!(authenticated_peer(&headers, Some(&token), source, &status).is_none());
    headers.remove(header::ORIGIN);
    headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
    assert!(authenticated_peer(&headers, Some(&token), source, &status).is_none());

    let ambiguous: TailscaleStatus = serde_json::from_value(serde_json::json!({
        "Peer": {
            "one": { "ID": "node-one", "OS": "linux", "TailscaleIPs": ["100.64.0.2"], "Online": true },
            "two": { "ID": "node-two", "OS": "windows", "TailscaleIPs": ["100.64.0.2"], "Online": true }
        }
    }))
    .unwrap();
    headers.remove("sec-fetch-site");
    assert!(authenticated_peer(&headers, Some(&token), source, &ambiguous).is_none());
}

#[test]
fn feed_validation_rejects_bad_hashes_and_non_advancing_cursors() {
    let item = item(NotebookKind::Markdown, "feed");
    let replica = Uuid::new_v4().hyphenated().to_string();
    let version = initial_version(&item, &replica).unwrap();
    let cursor = cursor_for(&item.id, &version.version_id);
    let valid = SyncFeedResponse {
        protocol: SYNC_PROTOCOL,
        items: vec![SyncFeedItem {
            note_id: item.id.clone(),
            versions: vec![version.clone()],
        }],
        next_after: Some(cursor.clone()),
    };
    assert!(validate_feed_page(&valid, None).is_ok());
    assert!(validate_feed_page(&valid, Some(&cursor)).is_err());
    let mut invalid = valid;
    let version_id = &mut invalid.items[0].versions[0].version_id;
    let replacement = if version_id.starts_with('f') {
        "0"
    } else {
        "f"
    };
    version_id.replace_range(..1, replacement);
    invalid.next_after = Some(cursor_for(
        &item.id,
        &invalid.items[0].versions[0].version_id,
    ));
    assert!(validate_feed_page(&invalid, None).is_err());
}

#[tokio::test]
async fn network_router_binds_feed_access_to_token_source_and_selection() {
    let (store, db_path) = test_store_at();
    let root = db_path.parent().unwrap().to_path_buf();
    let store = Arc::new(store);
    select_peer(&store, "selected-peer");
    let tailnet_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 3));
    let server = TestFeedServer::start(
        store.clone(),
        tailnet_ip,
        source_status("selected-peer", tailnet_ip),
        None,
    )
    .await;
    let client = test_http_client();

    assert_eq!(
        client
            .get(server.endpoint.clone())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
        "missing token must be rejected"
    );
    for token in ["wrong-token", "short"] {
        assert_eq!(
            client
                .get(server.endpoint.clone())
                .header(crate::protocol::TOKEN_HEADER, token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        client
            .get(server.endpoint.clone())
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .header(header::ORIGIN, "https://untrusted.example")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .get(server.endpoint.clone())
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .header("sec-fetch-site", "same-origin")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .get(format!("{}?after=not-a-cursor", server.endpoint))
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .get(format!("{}?node_id=selected-peer", server.endpoint))
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST,
        "self-reported identity is not a supported feed parameter"
    );

    store.update_sync_settings(SyncSettings::default()).unwrap();
    assert_eq!(
        client
            .get(server.endpoint.clone())
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
        "disabled sync must reject inbound reads"
    );
    select_peer(&store, "different-peer");
    assert_eq!(
        client
            .get(server.endpoint.clone())
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
        "an unselected source must not read the feed"
    );
    server.stop().await;

    select_peer(&store, "selected-peer");
    let spoofed = TestFeedServer::start(
        store.clone(),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 9)),
        source_status("selected-peer", tailnet_ip),
        None,
    )
    .await;
    assert_eq!(
        client
            .get(format!("{}?node_id=selected-peer", spoofed.endpoint))
            .header(crate::protocol::TOKEN_HEADER, TEST_TOKEN)
            .header("x-peercarry-node-id", "selected-peer")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
        "a self-reported node id cannot replace the source-IP identity"
    );
    spoofed.stop().await;
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn network_pages_round_trip_between_isolated_replicas_and_rescan_source_changes() {
    let (sender, sender_path) = test_store_at();
    let sender_root = sender_path.parent().unwrap().to_path_buf();
    let sender = Arc::new(sender);
    let (receiver, receiver_path) = test_store_at();
    let receiver_root = receiver_path.parent().unwrap().to_path_buf();
    let receiver = Arc::new(receiver);
    let mut sent_items = Vec::new();
    for index in 0..(MAX_SYNC_PAGE_ITEMS + 1) {
        let note = item(NotebookKind::Markdown, &format!("network page {index}"));
        sender
            .create_notebook_local(&note, 1_000, 32 * 1024 * 1024)
            .unwrap();
        sent_items.push(note);
    }
    let changed_id = sender.all_notebook_sync_versions().unwrap()[0].0.clone();
    select_peer(&sender, "receiver-node");
    let generation = select_peer(&receiver, "sender-node");
    let sender_for_hook = sender.clone();
    let changed_id_for_hook = changed_id.clone();
    let hook: PageHook = Arc::new(move || {
        let snapshot = sender_for_hook
            .get_notebook_snapshot(&changed_id_for_hook)
            .unwrap()
            .unwrap();
        let mut changed = snapshot.item;
        changed.title = "changed after the first encoded page".to_string();
        changed.revision += 1;
        changed.updated_at = Utc::now();
        assert_eq!(
            sender_for_hook
                .update_notebook_local(&changed, changed.revision - 1, 1_000, 32 * 1024 * 1024,)
                .unwrap(),
            NotebookWriteOutcome::Stored
        );
    });
    let source_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 3));
    let server = TestFeedServer::start(
        sender.clone(),
        source_ip,
        source_status("receiver-node", source_ip),
        Some(hook),
    )
    .await;
    let client = test_http_client();

    sync_peer_pages_at_endpoint(
        &client,
        server.endpoint.clone(),
        TEST_TOKEN,
        &receiver,
        "sender-node",
        generation,
    )
    .await;
    let first_pass = receiver.sync_state().unwrap().peers["sender-node"].clone();
    assert_eq!(first_pass.state, PeerSyncState::Checked);
    assert_eq!(first_pass.cursor, None);
    assert_eq!(
        receiver.list_notebook_snapshots().unwrap().len(),
        MAX_SYNC_PAGE_ITEMS + 1
    );
    assert_ne!(
        receiver
            .get_notebook_snapshot(&changed_id)
            .unwrap()
            .unwrap()
            .item
            .title,
        "changed after the first encoded page"
    );

    // A completed scan restarts from the beginning next time, so an edit
    // made behind the first page cursor is picked up on the following run.
    sync_peer_pages_at_endpoint(
        &client,
        server.endpoint.clone(),
        TEST_TOKEN,
        &receiver,
        "sender-node",
        generation,
    )
    .await;
    let synced = receiver
        .get_notebook_snapshot(&changed_id)
        .unwrap()
        .unwrap();
    assert_eq!(synced.item.title, "changed after the first encoded page");
    assert_eq!(versions_for(&receiver, &changed_id).len(), 1);
    assert!(receiver.sync_state().unwrap().peers["sender-node"]
        .last_success_at
        .is_some());
    assert!(server.request_count.load(Ordering::SeqCst) >= 4);

    server.stop().await;
    drop(receiver);
    drop(sender);
    std::fs::remove_dir_all(receiver_root).unwrap();
    std::fs::remove_dir_all(sender_root).unwrap();
}

#[tokio::test]
async fn network_page_revoked_while_in_flight_is_not_merged() {
    let (sender, sender_path) = test_store_at();
    let sender_root = sender_path.parent().unwrap().to_path_buf();
    let sender = Arc::new(sender);
    let (receiver, receiver_path) = test_store_at();
    let receiver_root = receiver_path.parent().unwrap().to_path_buf();
    let receiver = Arc::new(receiver);
    let note = item(NotebookKind::Markdown, "revoked during request");
    let note_id = note.id.clone();
    sender
        .create_notebook_local(&note, 1_000, 32 * 1024 * 1024)
        .unwrap();
    select_peer(&sender, "receiver-node");
    let generation = select_peer(&receiver, "sender-node");
    let receiver_for_hook = receiver.clone();
    let hook: PageHook = Arc::new(move || {
        receiver_for_hook
            .update_sync_settings(SyncSettings::default())
            .unwrap();
    });
    let source_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 3));
    let server = TestFeedServer::start(
        sender.clone(),
        source_ip,
        source_status("receiver-node", source_ip),
        Some(hook),
    )
    .await;

    sync_peer_pages_at_endpoint(
        &test_http_client(),
        server.endpoint.clone(),
        TEST_TOKEN,
        &receiver,
        "sender-node",
        generation,
    )
    .await;
    assert!(!receiver.sync_state().unwrap().settings.enabled);
    assert!(receiver.get_notebook_snapshot(&note_id).unwrap().is_none());
    assert!(receiver
        .sync_state()
        .unwrap()
        .peers
        .get("sender-node")
        .is_none_or(|progress| progress.cursor.is_none()));

    server.stop().await;
    drop(receiver);
    drop(sender);
    std::fs::remove_dir_all(receiver_root).unwrap();
    std::fs::remove_dir_all(sender_root).unwrap();
}

#[tokio::test]
async fn old_peer_404_can_retry_and_streaming_response_size_is_bounded() {
    let (store, db_path) = test_store_at();
    let root = db_path.parent().unwrap().to_path_buf();
    let store = Arc::new(store);
    let generation = select_peer(&store, "old-peer");
    let client = test_http_client();

    let old_peer = RawFeedServer::start(StatusCode::NOT_FOUND, Bytes::new(), false).await;
    sync_peer_pages_at_endpoint(
        &client,
        old_peer.endpoint.clone(),
        TEST_TOKEN,
        &store,
        "old-peer",
        generation,
    )
    .await;
    let failed = store.sync_state().unwrap().peers["old-peer"].clone();
    assert_eq!(failed.state, PeerSyncState::Unsupported);
    assert_eq!(failed.error.as_deref(), Some("unsupported_peer"));
    assert_eq!(failed.failures, 1);
    assert!(failed.retry_after.is_some());
    assert!(failed.cursor.is_none());
    old_peer.stop().await;

    let empty_page = SyncFeedResponse {
        protocol: SYNC_PROTOCOL,
        items: Vec::new(),
        next_after: None,
    };
    let retry = RawFeedServer::start(
        StatusCode::OK,
        Bytes::from(serde_json::to_vec(&empty_page).unwrap()),
        false,
    )
    .await;
    sync_peer_pages_at_endpoint(
        &client,
        retry.endpoint.clone(),
        TEST_TOKEN,
        &store,
        "old-peer",
        generation,
    )
    .await;
    let recovered = store.sync_state().unwrap().peers["old-peer"].clone();
    assert_eq!(recovered.state, PeerSyncState::Checked);
    assert_eq!(recovered.failures, 0);
    assert!(recovered.retry_after.is_none());
    retry.stop().await;

    let oversized = RawFeedServer::start(
        StatusCode::OK,
        Bytes::from(vec![b'x'; MAX_SYNC_PAGE_BYTES + 1]),
        true,
    )
    .await;
    sync_peer_pages_at_endpoint(
        &client,
        oversized.endpoint.clone(),
        TEST_TOKEN,
        &store,
        "old-peer",
        generation,
    )
    .await;
    let bounded = store.sync_state().unwrap().peers["old-peer"].clone();
    assert_eq!(bounded.state, PeerSyncState::QuotaExceeded);
    assert_eq!(bounded.error.as_deref(), Some("peer_page_too_large"));
    assert!(bounded.cursor.is_none());
    assert!(store.list_notebook_snapshots().unwrap().is_empty());
    oversized.stop().await;
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn invalid_backward_and_capacity_pages_do_not_advance_or_partially_merge() {
    let client = test_http_client();
    let (invalid_store, invalid_path) = test_store_at();
    let invalid_root = invalid_path.parent().unwrap().to_path_buf();
    let invalid_store = Arc::new(invalid_store);
    let generation = select_peer(&invalid_store, "source-node");

    let mut first = item(NotebookKind::Markdown, "first in invalid page");
    first.id = "00000000-0000-4000-8000-000000000001".to_string();
    let mut second = item(NotebookKind::Markdown, "bad hash in page");
    second.id = "00000000-0000-4000-8000-000000000002".to_string();
    let replica = Uuid::new_v4().hyphenated().to_string();
    let first_version = initial_version(&first, &replica).unwrap();
    let mut invalid_version = initial_version(&second, &replica).unwrap();
    let replacement = if invalid_version.version_id.starts_with('a') {
        'b'
    } else {
        'a'
    };
    invalid_version
        .version_id
        .replace_range(..1, &replacement.to_string());
    let invalid_page = SyncFeedResponse {
        protocol: SYNC_PROTOCOL,
        items: vec![
            SyncFeedItem {
                note_id: first.id.clone(),
                versions: vec![first_version],
            },
            SyncFeedItem {
                note_id: second.id.clone(),
                versions: vec![invalid_version.clone()],
            },
        ],
        next_after: Some(cursor_for(&second.id, &invalid_version.version_id)),
    };
    let invalid_server = RawFeedServer::start(
        StatusCode::OK,
        Bytes::from(serde_json::to_vec(&invalid_page).unwrap()),
        false,
    )
    .await;
    sync_peer_pages_at_endpoint(
        &client,
        invalid_server.endpoint.clone(),
        TEST_TOKEN,
        &invalid_store,
        "source-node",
        generation,
    )
    .await;
    assert!(invalid_store.list_notebook_snapshots().unwrap().is_empty());
    let invalid_progress = invalid_store.sync_state().unwrap().peers["source-node"].clone();
    assert!(invalid_progress.cursor.is_none());
    assert_eq!(invalid_progress.error.as_deref(), Some("invalid_response"));
    invalid_server.stop().await;
    drop(invalid_store);
    std::fs::remove_dir_all(invalid_root).unwrap();

    let (backward_store, backward_path) = test_store_at();
    let backward_root = backward_path.parent().unwrap().to_path_buf();
    let backward_store = Arc::new(backward_store);
    let baseline = item(NotebookKind::Markdown, "baseline");
    backward_store
        .create_notebook_local(&baseline, 1_000, 32 * 1024 * 1024)
        .unwrap();
    let baseline_version = versions_for(&backward_store, &baseline.id)[0].clone();
    let generation = select_peer(&backward_store, "source-node");
    let baseline_cursor = cursor_for(&baseline.id, &baseline_version.version_id);
    assert_eq!(
        backward_store
            .apply_sync_page(
                "source-node",
                generation,
                None,
                Some(baseline_cursor.clone()),
                false,
                vec![(baseline.id.clone(), baseline_version.clone())],
            )
            .unwrap(),
        SyncApplyOutcome::Applied
    );
    let backward_page = SyncFeedResponse {
        protocol: SYNC_PROTOCOL,
        items: vec![SyncFeedItem {
            note_id: baseline.id.clone(),
            versions: vec![baseline_version],
        }],
        next_after: Some(baseline_cursor.clone()),
    };
    let backward_server = RawFeedServer::start(
        StatusCode::OK,
        Bytes::from(serde_json::to_vec(&backward_page).unwrap()),
        false,
    )
    .await;
    sync_peer_pages_at_endpoint(
        &client,
        backward_server.endpoint.clone(),
        TEST_TOKEN,
        &backward_store,
        "source-node",
        generation,
    )
    .await;
    let progress = backward_store.sync_state().unwrap().peers["source-node"].clone();
    assert_eq!(progress.cursor.as_deref(), Some(baseline_cursor.as_str()));
    assert_eq!(progress.error.as_deref(), Some("invalid_response"));
    assert_eq!(backward_store.list_notebook_snapshots().unwrap().len(), 1);
    backward_server.stop().await;
    drop(backward_store);
    std::fs::remove_dir_all(backward_root).unwrap();

    let (capacity_store, capacity_path) = test_store_at();
    let capacity_root = capacity_path.parent().unwrap().to_path_buf();
    let capacity_store = Arc::new(capacity_store);
    let mut baseline = item(NotebookKind::Markdown, "cursor anchor");
    baseline.id = "00000000-0000-4000-8000-000000000001".to_string();
    let mut conflicted = item(NotebookKind::Markdown, "head capacity");
    conflicted.id = "00000000-0000-4000-8000-000000000002".to_string();
    for note in [&baseline, &conflicted] {
        capacity_store
            .create_notebook_local(note, 1_000, 32 * 1024 * 1024)
            .unwrap();
    }
    let generation = select_peer(&capacity_store, "source-node");
    let conflicted_content = content_from_item(&conflicted);
    for _ in 0..(MAX_SYNC_HEADS - 1) {
        let replica = Uuid::new_v4().hyphenated().to_string();
        let version = make_version(
            conflicted_content.clone(),
            BTreeMap::from([(replica.clone(), 1)]),
            replica,
        )
        .unwrap();
        capacity_store
            .apply_sync_page(
                "source-node",
                generation,
                None,
                None,
                true,
                vec![(conflicted.id.clone(), version)],
            )
            .unwrap();
    }
    let baseline_version = versions_for(&capacity_store, &baseline.id)[0].clone();
    let baseline_cursor = cursor_for(&baseline.id, &baseline_version.version_id);
    capacity_store
        .apply_sync_page(
            "source-node",
            generation,
            None,
            Some(baseline_cursor.clone()),
            false,
            vec![(baseline.id.clone(), baseline_version)],
        )
        .unwrap();
    assert_eq!(
        versions_for(&capacity_store, &conflicted.id).len(),
        MAX_SYNC_HEADS
    );

    let overflow_replica = Uuid::new_v4().hyphenated().to_string();
    let overflow_version = make_version(
        conflicted_content,
        BTreeMap::from([(overflow_replica.clone(), 1)]),
        overflow_replica,
    )
    .unwrap();
    let overflow_cursor = cursor_for(&conflicted.id, &overflow_version.version_id);
    let capacity_page = SyncFeedResponse {
        protocol: SYNC_PROTOCOL,
        items: vec![SyncFeedItem {
            note_id: conflicted.id.clone(),
            versions: vec![overflow_version],
        }],
        next_after: Some(overflow_cursor),
    };
    let capacity_server = RawFeedServer::start(
        StatusCode::OK,
        Bytes::from(serde_json::to_vec(&capacity_page).unwrap()),
        false,
    )
    .await;
    sync_peer_pages_at_endpoint(
        &client,
        capacity_server.endpoint.clone(),
        TEST_TOKEN,
        &capacity_store,
        "source-node",
        generation,
    )
    .await;
    let progress = capacity_store.sync_state().unwrap().peers["source-node"].clone();
    assert_eq!(progress.state, PeerSyncState::QuotaExceeded);
    assert_eq!(progress.error.as_deref(), Some("local_quota_exceeded"));
    assert_eq!(progress.cursor.as_deref(), Some(baseline_cursor.as_str()));
    assert_eq!(
        versions_for(&capacity_store, &conflicted.id).len(),
        MAX_SYNC_HEADS
    );
    assert_eq!(
        capacity_store
            .get_notebook_snapshot(&conflicted.id)
            .unwrap()
            .unwrap()
            .conflict_count,
        MAX_SYNC_HEADS - 1
    );
    capacity_server.stop().await;
    drop(capacity_store);
    std::fs::remove_dir_all(capacity_root).unwrap();
}

#[test]
fn equal_vector_with_different_content_is_preserved_as_a_conflict() {
    let original = item(NotebookKind::Markdown, "equal clock");
    let replica = Uuid::new_v4().hyphenated().to_string();
    let clock = BTreeMap::from([(replica.clone(), 1)]);
    let first = make_version(content_from_item(&original), clock.clone(), replica.clone()).unwrap();
    let mut divergent = original.clone();
    divergent.title = "different content".to_string();
    let second = make_version(content_from_item(&divergent), clock, replica).unwrap();
    let mut heads = vec![first];
    assert!(merge_version(&original.id, &mut heads, second).unwrap());
    assert_eq!(heads.len(), 2);
    assert_eq!(choose_primary(&heads).unwrap().content.id, original.id);
}

#[test]
fn clock_and_head_limits_reject_without_dropping_existing_versions() {
    let content = content_from_item(&item(NotebookKind::Markdown, "bounded"));
    let replicas = (0..MAX_CLOCK_REPLICAS + 1)
        .map(|_| Uuid::new_v4().hyphenated().to_string())
        .collect::<Vec<_>>();
    let clock = replicas
        .iter()
        .cloned()
        .map(|replica| (replica, 1))
        .collect::<BTreeMap<_, _>>();
    assert!(validate_clock(&clock, &replicas[0]).is_err());

    let mut heads = Vec::new();
    let mut overflow = None;
    for index in 0..=MAX_SYNC_HEADS {
        let replica = Uuid::new_v4().hyphenated().to_string();
        let version = make_version(
            content.clone(),
            BTreeMap::from([(replica.clone(), 1)]),
            replica,
        )
        .unwrap();
        match merge_version(&content.id, &mut heads, version.clone()) {
            Ok(true) => {}
            Err(error) => overflow = Some(error),
            other => panic!("unexpected merge result at branch {index}: {other:?}"),
        }
    }
    assert!(overflow.is_some());
    assert_eq!(heads.len(), MAX_SYNC_HEADS);
    for head in &heads {
        validate_version(&content.id, head).unwrap();
    }
}

#[tokio::test]
async fn worker_task_can_be_cancelled_cleanly() {
    let store = Arc::new(test_store());
    let worker = tokio::spawn(run_worker(Arc::new(Config::default()), store));
    tokio::task::yield_now().await;
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
}
