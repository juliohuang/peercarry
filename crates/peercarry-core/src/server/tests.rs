use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::Router;
use tokio::net::TcpListener;

use crate::config::Config;
use crate::engine::Engine;
use crate::model::Origin;
use crate::store::Store;

use super::assets::locale_ui_script;
use super::auth::{capture_gate, strict_local, trusted_desktop_request};
use super::files::{if_range_allows, parse_range, stream_file, ByteRange};
use super::restart::{restart_command, RestartParent, RESTART_PARENT_PID, RESTART_PARENT_START};
use super::{with_worker, AppState};

#[test]
fn cross_origin_local_navigation_only_admits_an_activated_home_document() {
    for (path, method, dest, user, peer, origin, expected) in [
        ("/", "GET", "document", "?1", "127.0.0.1:1234", None, true),
        (
            "/v1/desktop/settings",
            "GET",
            "document",
            "?1",
            "127.0.0.1:1234",
            None,
            false,
        ),
        (
            "/v1/config",
            "GET",
            "document",
            "?1",
            "127.0.0.1:1234",
            None,
            false,
        ),
        ("/", "POST", "document", "?1", "127.0.0.1:1234", None, false),
        ("/", "GET", "iframe", "?1", "127.0.0.1:1234", None, false),
        ("/", "GET", "document", "", "127.0.0.1:1234", None, false),
        ("/", "GET", "document", "?1", "100.64.0.8:1234", None, false),
        (
            "/",
            "GET",
            "document",
            "?1",
            "127.0.0.1:1234",
            Some("http://other.example"),
            false,
        ),
    ] {
        for site in ["same-site", "cross-site"] {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header(header::HOST, "127.0.0.1:5199")
                .header("sec-fetch-site", site)
                .header("sec-fetch-mode", "navigate")
                .header("sec-fetch-dest", dest)
                .header("sec-fetch-user", user)
                .body(Body::empty())
                .unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            if let Some(origin) = origin {
                request
                    .headers_mut()
                    .insert(header::ORIGIN, origin.parse().unwrap());
            }
            assert_eq!(
                trusted_desktop_request(&request),
                expected,
                "{site} {method} {path}"
            );
        }
    }
}

#[test]
fn desktop_theme_and_phone_controls_preserve_local_origin_boundary() {
    for path in [
        "/assets/desktop-theme.css",
        "/assets/timeline.css",
        "/assets/timeline.js",
        "/v1/desktop/language",
        "/v1/mobile/status",
        "/v1/mobile/pairing",
        "/v1/mobile/stop",
        "/v1/mobile/devices/test-device",
    ] {
        for (peer, host, origin, site, expected) in [
            ("127.0.0.1:1234", "127.0.0.1:5199", None, "none", true),
            (
                "127.0.0.1:1234",
                "127.0.0.1:5199",
                Some("http://127.0.0.1:5199"),
                "same-origin",
                true,
            ),
            ("100.64.0.8:1234", "127.0.0.1:5199", None, "none", false),
            ("127.0.0.1:1234", "other.example", None, "none", false),
            (
                "127.0.0.1:1234",
                "127.0.0.1:5199",
                Some("https://other.example"),
                "cross-site",
                false,
            ),
        ] {
            let mut request = Request::builder()
                .uri(path)
                .header(header::HOST, host)
                .header("sec-fetch-site", site)
                .body(Body::empty())
                .unwrap();
            request
                .extensions_mut()
                .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            if let Some(origin) = origin {
                request
                    .headers_mut()
                    .insert(header::ORIGIN, origin.parse().unwrap());
            }
            assert_eq!(trusted_desktop_request(&request), expected, "{peer} {host}");
        }
    }
}

#[test]
fn restart_command_preserves_launch_mode_and_parent_identity() {
    for arguments in [
        vec![
            OsString::from("--json"),
            OsString::from("-vv"),
            OsString::from("serve"),
        ],
        Vec::new(),
    ] {
        let parent = RestartParent {
            pid: 123,
            started_at: 456,
        };
        let command = restart_command(Path::new("synthetic application path"), &arguments, parent);
        assert_eq!(
            command.get_args().map(OsString::from).collect::<Vec<_>>(),
            arguments
        );
        let env: std::collections::BTreeMap<_, _> = command
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(std::ffi::OsStr::to_os_string)))
            .collect();
        assert_eq!(
            env[std::ffi::OsStr::new("PEERCARRY_RESTART")],
            Some(OsString::from("1"))
        );
        assert_eq!(
            env[std::ffi::OsStr::new(RESTART_PARENT_PID)],
            Some(OsString::from("123"))
        );
        assert_eq!(
            env[std::ffi::OsStr::new(RESTART_PARENT_START)],
            Some(OsString::from("456"))
        );
    }
}

#[test]
fn restart_parent_requires_a_complete_nonzero_identity() {
    assert!(RestartParent::parse(None, None).unwrap().is_none());
    for (pid, start) in [
        (Some("123"), None),
        (None, Some("456")),
        (Some("0"), Some("456")),
        (Some("123"), Some("0")),
        (Some("invalid"), Some("456")),
    ] {
        assert!(RestartParent::parse(pid, start).is_err());
    }
    let parent = RestartParent::parse(Some("123"), Some("456"))
        .unwrap()
        .unwrap();
    assert_eq!((parent.pid, parent.started_at), (123, 456));
}

#[tokio::test]
async fn locale_asset_includes_shared_device_preferences() {
    let response = locale_ui_script().await.into_response();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/javascript; charset=utf-8"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    let (bootstrap, script) = text.split_once('\n').unwrap();
    let metadata: serde_json::Value = serde_json::from_str(
        bootstrap
            .strip_prefix("window.__PEERCARRY_LOCALE__ = ")
            .unwrap()
            .trim_end_matches(';'),
    )
    .unwrap();
    assert_eq!(metadata.as_object().unwrap().len(), 3);
    assert!(matches!(metadata["language"].as_str(), Some("zh" | "en")));
    assert_eq!(
        script,
        concat!(
            include_str!("../../ui-locale.js"),
            "\n",
            include_str!("../../device-preferences.js")
        )
    );
}

#[tokio::test]
async fn remote_capture_permission_is_independent_and_fetch_stays_local() {
    let root =
        std::env::temp_dir().join(format!("peercarry-capture-gate-{}", uuid::Uuid::new_v4()));
    let store = Arc::new(Store::open(&root.join("state.redb")).unwrap());
    for allowed in [false, true] {
        let mut config = Config::default();
        config.node.allow_remote_apply = true;
        config.node.allow_remote_capture = allowed;
        let config = Arc::new(config);
        let origin = Origin {
            host: "test".into(),
            node_id: "test".into(),
            addr: "http://127.0.0.1".into(),
            os: "test".into(),
        };
        let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin.clone()).unwrap());
        let state = AppState {
            config,
            store: store.clone(),
            origin,
            engine,
        };
        // Stub handlers ensure tests never read or overwrite the system clipboard.
        let capture = Router::new()
            .route("/capture", post(|| async { StatusCode::NO_CONTENT }))
            .layer(middleware::from_fn_with_state(state, capture_gate));
        let app = Router::new()
            .merge(capture)
            .merge(
                Router::new()
                    .route("/fetch", post(|| async { StatusCode::NO_CONTENT }))
                    .layer(middleware::from_fn(strict_local)),
            )
            .layer(middleware::from_fn(
                |mut request: Request, next: Next| async move {
                    let addr = if request.headers().contains_key("test-local") {
                        "127.0.0.1:1234"
                    } else {
                        "100.64.0.2:1234"
                    };
                    request
                        .extensions_mut()
                        .insert(ConnectInfo(addr.parse::<SocketAddr>().unwrap()));
                    next.run(request).await
                },
            ));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        assert_eq!(
            client
                .post(format!("{url}/capture"))
                .send()
                .await
                .unwrap()
                .status(),
            if allowed {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::FORBIDDEN
            }
        );
        assert_eq!(
            client
                .post(format!("{url}/fetch"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        for route in ["capture", "fetch"] {
            assert_eq!(
                client
                    .post(format!("{url}/{route}"))
                    .header("test-local", "1")
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );
        }
        task.abort();
        let _ = task.await;
    }
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parses_single_byte_ranges() {
    assert_eq!(
        parse_range("bytes=10-19", 100),
        ByteRange::Inclusive { start: 10, end: 19 }
    );
    assert_eq!(
        parse_range("bytes=10-", 100),
        ByteRange::Inclusive { start: 10, end: 99 }
    );
    assert_eq!(
        parse_range("bytes=-10", 100),
        ByteRange::Inclusive { start: 90, end: 99 }
    );
}

#[test]
fn clamps_end_and_rejects_invalid_ranges() {
    assert_eq!(
        parse_range("bytes=90-200", 100),
        ByteRange::Inclusive { start: 90, end: 99 }
    );
    assert_eq!(parse_range("bytes=100-", 100), ByteRange::Unsatisfiable);
    assert_eq!(parse_range("bytes=20-10", 100), ByteRange::Unsatisfiable);
    assert_eq!(parse_range("bytes=1-2,4-5", 100), ByteRange::Unsatisfiable);
    assert_eq!(parse_range("bytes=-0", 100), ByteRange::Unsatisfiable);
}

#[test]
fn if_range_requires_the_current_etag() {
    let etag = r#""sha256-abc""#;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::IF_RANGE,
        HeaderValue::from_static(r#""sha256-abc""#),
    );
    assert!(if_range_allows(&headers, etag));
    headers.insert(
        header::IF_RANGE,
        HeaderValue::from_static(r#""sha256-def""#),
    );
    assert!(!if_range_allows(&headers, etag));
}

#[tokio::test]
async fn streams_range_with_strong_etag_and_ignores_stale_if_range() {
    let path = std::env::temp_dir().join(format!("peercarry-server-{}.bin", uuid::Uuid::new_v4()));
    let contents = b"0123456789";
    std::fs::write(&path, contents).unwrap();

    let mut range_headers = HeaderMap::new();
    range_headers.insert(header::RANGE, HeaderValue::from_static("bytes=2-4"));
    let response = stream_file(&path, "sample.bin", 100, &range_headers).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 2-4/10");
    let etag = response.headers()[header::ETAG].clone();
    assert!(etag.to_str().unwrap().starts_with("\"sha256-"));
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], b"234");

    let mut stale_headers = HeaderMap::new();
    stale_headers.insert(header::RANGE, HeaderValue::from_static("bytes=2-4"));
    stale_headers.insert(
        header::IF_RANGE,
        HeaderValue::from_static("\"sha256-stale\""),
    );
    let response = stream_file(&path, "sample.bin", 100, &stale_headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&body[..], contents);

    std::fs::remove_file(path).unwrap();
}

struct NotifyDrop(Option<tokio::sync::oneshot::Sender<()>>);

impl Drop for NotifyDrop {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

fn worker_store() -> (Arc<Store>, std::path::PathBuf) {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/session-server-worker")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&root).unwrap();
    let store = Arc::new(Store::open_isolated_for_tests(&root.join("state.redb")).unwrap());
    (store, root)
}

#[tokio::test]
async fn completed_server_aborts_and_joins_its_worker() {
    use std::future::pending;

    let (store, root) = worker_store();
    let weak_store = Arc::downgrade(&store);
    let worker_store = store.clone();
    drop(store);
    let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
    let drop_signal = NotifyDrop(Some(dropped_tx));
    let worker = async move {
        let _drop_signal = drop_signal;
        let _store = worker_store;
        pending::<()>().await;
    };

    assert_eq!(with_worker(worker, async { 42 }).await, 42);
    tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
        .await
        .expect("worker was not dropped")
        .expect("drop signal was lost");
    assert!(weak_store.upgrade().is_none(), "worker retained its Store");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn cancelling_server_future_aborts_its_worker_and_releases_store() {
    use std::future::pending;

    let (store, root) = worker_store();
    let weak_store = Arc::downgrade(&store);
    let worker_store = store.clone();
    drop(store);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
    let drop_signal = NotifyDrop(Some(dropped_tx));
    let worker = async move {
        let _drop_signal = drop_signal;
        let _store = worker_store;
        let _ = started_tx.send(());
        pending::<()>().await;
    };

    let server = tokio::spawn(with_worker(worker, pending::<()>()));
    tokio::time::timeout(std::time::Duration::from_secs(1), started_rx)
        .await
        .expect("worker did not start")
        .expect("worker start signal was lost");
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
        .await
        .expect("worker was not aborted after server cancellation")
        .expect("drop signal was lost");
    assert!(weak_store.upgrade().is_none(), "worker retained its Store");
    std::fs::remove_dir_all(root).unwrap();
}
