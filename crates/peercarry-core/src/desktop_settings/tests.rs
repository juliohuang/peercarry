use super::fs_atomic::copy_security;
use super::schema::{desktop_url, SecretChange};
use super::*;
use std::fs::OpenOptions;
use std::sync::atomic::{AtomicUsize, Ordering};

static RESTART_CALLS: AtomicUsize = AtomicUsize::new(0);

#[test]
fn reconnect_address_matches_loopback_listener_and_stays_local() {
    let mut config = crate::config::Config::default();
    config.network.port = 6200;
    for (bind, expected) in [
        (None, "http://127.0.0.1:6200/"),
        (Some("127.0.0.2"), "http://127.0.0.2:6200/"),
        (Some("127.0.0.1:6300"), "http://127.0.0.1:6300/"),
        (Some("::1"), "http://[::1]:6200/"),
        (Some("[::1]:6400"), "http://[::1]:6400/"),
        (Some("100.64.0.7:6500"), "http://127.0.0.1:6200/"),
        (Some("0.0.0.0:6500"), "http://127.0.0.1:6200/"),
        (Some("http://example.com/"), "http://127.0.0.1:6200/"),
    ] {
        config.network.bind = bind.map(str::to_owned);
        assert_eq!(desktop_url(&config), expected);
    }
}

#[test]
fn secret_operations_reject_unknown_members() {
    assert!(serde_json::from_str::<SecretChange>(r#"{"op":"clear","value":"unused"}"#).is_err());
    assert!(
        serde_json::from_str::<SecretChange>(r#"{"op":"replace","value":"new","extra":true}"#)
            .is_err()
    );
    assert!(serde_json::from_str::<SecretChange>(r#"{"op":"clear"}"#).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_security_preserves_extended_attributes() {
    use std::ffi::{c_char, c_void};
    use std::os::fd::AsRawFd;
    extern "C" {
        fn fsetxattr(
            fd: i32,
            name: *const c_char,
            value: *const c_void,
            size: usize,
            flags: i32,
        ) -> i32;
        fn fgetxattr(fd: i32, name: *const c_char, value: *mut c_void, size: usize) -> isize;
    }
    let root =
        std::env::temp_dir().join(format!("peercarry-settings-xattr-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("source");
    let destination = root.join("destination");
    let source_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&source)
        .unwrap();
    let destination_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&destination)
        .unwrap();
    let keep = b"user.peercarry.keep\0";
    let stale = b"user.peercarry.stale\0";
    let value = b"synthetic";
    let result = unsafe {
        fsetxattr(
            source_file.as_raw_fd(),
            keep.as_ptr().cast(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    if result != 0 && io::Error::last_os_error().raw_os_error() == Some(95) {
        eprintln!("SKIP: test filesystem does not support extended attributes");
        return;
    }
    assert_eq!(result, 0);
    assert_eq!(
        unsafe {
            fsetxattr(
                destination_file.as_raw_fd(),
                stale.as_ptr().cast(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        },
        0
    );
    copy_security(&source, &destination_file).unwrap();
    let mut received = [0u8; 9];
    assert_eq!(
        unsafe {
            fgetxattr(
                destination_file.as_raw_fd(),
                keep.as_ptr().cast(),
                received.as_mut_ptr().cast(),
                received.len(),
            )
        },
        9
    );
    assert_eq!(&received, value);
    assert_eq!(
        unsafe {
            fgetxattr(
                destination_file.as_raw_fd(),
                stale.as_ptr().cast(),
                std::ptr::null_mut(),
                0,
            )
        },
        -1
    );
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(61)); // ENODATA
}

#[cfg(windows)]
#[test]
fn copy_windows_permissions_for_synthetic_file() {
    use std::io::Write;
    let root =
        std::env::temp_dir().join(format!("peercarry-settings-acl-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("source");
    let destination = root.join("destination");
    fs::write(&source, b"synthetic").unwrap();
    use std::os::windows::fs::OpenOptionsExt;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(0x4000_0000 | 0x0004_0000 | 0x0008_0000)
        .open(&destination)
        .unwrap();
    copy_security(&source, &file).expect("copy synthetic file security");
    file.write_all(b"new synthetic contents")
        .expect("write temporary file");
    file.sync_all().expect("sync temporary file");
    fs::set_permissions(&destination, fs::metadata(&source).unwrap().permissions())
        .expect("copy attributes");
    file.sync_all().expect("sync attributes");
    drop(file);
    fs::rename(&destination, &source).expect("replace synthetic source");
}

fn restart_spy() -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>> {
    Box::pin(async {
        RESTART_CALLS.fetch_add(1, Ordering::SeqCst);
        Json(json!({"ok": true})).into_response()
    })
}

#[tokio::test]
async fn restart_advice_tracks_pending_startup_changes_across_saves() {
    use crate::{engine::Engine, model::Origin, store::Store};
    let root = std::env::temp_dir().join(format!(
        "peercarry-settings-advice-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&root).unwrap();
    let config = Arc::new(Config::default());
    let context = SettingsContext::new(root.join("config.toml"), config.clone(), restart_spy);
    let store = Arc::new(Store::open(&root.join("state.redb")).unwrap());
    let origin = Origin {
        host: "test".into(),
        node_id: "test".into(),
        addr: "http://127.0.0.1:1".into(),
        os: "test".into(),
    };
    let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin.clone()).unwrap());
    let state = AppState {
        store,
        config,
        origin,
        engine,
    };
    for (changes, expected) in [
        (json!({"ui.language":"en"}), false),
        (json!({"ui.language":"zh"}), false),
        (json!({"ui.language":"system"}), false),
        (json!({"node.name":"Pending restart"}), true),
        (json!({"storage.download_dir":root.join("downloads")}), true),
        (json!({}), true),
        (json!({"updates.auto_check":false}), true),
        (json!({"node.name":null}), false),
    ] {
        let revision = context.read().unwrap().revision;
        let request = Request::builder()
            .method("POST")
            .body(axum::body::Body::from(
                json!({"revision":revision,"changes":changes}).to_string(),
            ))
            .unwrap();
        let response = save(&state, &context, request).await.unwrap();
        assert_eq!(response["restart_recommended"], expected);
        assert!(matches!(
            response["values"]["ui.language"].as_str(),
            Some("system" | "zh" | "en")
        ));
    }
}

#[tokio::test]
async fn clearing_download_directory_applies_default_after_save() {
    use crate::{engine::Engine, model::Origin, store::Store};
    let root = std::env::temp_dir().join(format!(
        "peercarry-settings-download-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("config.toml");
    let mut config = Config::default();
    config.storage.download_dir = Some(root.join("old-downloads"));
    fs::write(&path, config.to_toml().unwrap()).unwrap();
    let config = Arc::new(config);
    let mut context = SettingsContext::new(path, config.clone(), restart_spy);
    let default_dir = root.join("default-downloads");
    context.default_download_dir = Some(default_dir.clone());
    let revision = context.read().unwrap().revision;
    let store = Arc::new(Store::open(&root.join("state.redb")).unwrap());
    let origin = Origin {
        host: "test".into(),
        node_id: "test".into(),
        addr: "http://127.0.0.1:1".into(),
        os: "test".into(),
    };
    let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin.clone()).unwrap());
    let state = AppState {
        store,
        config,
        origin,
        engine: engine.clone(),
    };
    let body = json!({"revision":revision,"changes":{"storage.download_dir":null}}).to_string();
    let request = Request::builder()
        .method("POST")
        .body(axum::body::Body::from(body))
        .unwrap();
    let response = save(&state, &context, request).await.unwrap();
    assert!(response["values"]["storage.download_dir"].is_null());
    assert_eq!(engine.download_dir(), default_dir);
}

#[tokio::test]
async fn restart_requires_a_current_saved_revision_and_trusted_http_origin() {
    use crate::{engine::Engine, model::Origin, store::Store};
    use std::net::SocketAddr;
    RESTART_CALLS.store(0, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!(
        "peercarry-settings-restart-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("config.toml");
    let config = Arc::new(Config::default());
    let context = SettingsContext::new(path.clone(), config.clone(), restart_spy);
    let missing_revision = context.read().unwrap().revision;
    let store = Arc::new(Store::open(&root.join("state.redb")).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let origin = Origin {
        host: "test".into(),
        node_id: "test".into(),
        addr: base.clone(),
        os: "test".into(),
    };
    let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin.clone()).unwrap());
    let state = AppState {
        store,
        config,
        origin,
        engine,
    };
    let app = routes(context.clone())
        .with_state(state)
        .layer(middleware::from_fn(outer_gate));
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{base}{RESTART_PATH}");
    let unsaved = client
        .post(&endpoint)
        .json(&json!({"revision":missing_revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(unsaved.status(), StatusCode::CONFLICT);
    assert_eq!(RESTART_CALLS.load(Ordering::SeqCst), 0);
    fs::write(&path, context.startup.to_toml().unwrap()).unwrap();
    let revision = context.read().unwrap().revision;
    let foreign = client
        .post(&endpoint)
        .header("origin", "https://untrusted.example")
        .json(&json!({"revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let stale = client
        .post(&endpoint)
        .json(&json!({"revision":missing_revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let extra = client
        .post(&endpoint)
        .json(&json!({"revision":revision,"extra":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(extra.status(), StatusCode::BAD_REQUEST);
    assert_eq!(RESTART_CALLS.load(Ordering::SeqCst), 0);
    let allowed = client
        .post(&endpoint)
        .header("origin", &base)
        .header("sec-fetch-site", "same-origin")
        .json(&json!({"revision":revision}))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(allowed.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(RESTART_CALLS.load(Ordering::SeqCst), 1);
    task.abort();
}
