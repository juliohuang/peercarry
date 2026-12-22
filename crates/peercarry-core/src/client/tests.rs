use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use axum::{
    body::{Body, Bytes},
    http::{Request, StatusCode},
    response::Response,
    routing::any,
    Router,
};
use futures_util::stream::StreamExt;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::error::Error;
use crate::protocol;

use super::download::{is_strong_etag, write_download_meta, DownloadMeta};
use super::fs::{unpack_bounded, validate_download_name};
use super::PeerClient;

#[tokio::test]
async fn transfer_mock_interruption_leaves_part_then_resumes_with_range() {
    let payload = b"0123456789abcdef".to_vec();
    let etag = format!(r#""sha256-{}""#, hex::encode(Sha256::digest(&payload)));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_handler = calls.clone();
    let payload_for_handler = payload.clone();
    let etag_for_handler = etag.clone();
    let app = Router::new().fallback(any(move |req: Request<Body>| {
        let calls = calls_for_handler.clone();
        let payload = payload_for_handler.clone();
        let etag = etag_for_handler.clone();
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let range = req
                .headers()
                .get(reqwest::header::RANGE)
                .and_then(|v| v.to_str().ok());
            let mut response = Response::builder()
                .header(protocol::FILENAME_HEADER, "resume.bin")
                .header(reqwest::header::ETAG, etag);
            assert_eq!(range, Some("bytes=5-"));
            response = response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(
                    reqwest::header::CONTENT_RANGE,
                    format!("bytes 5-15/{}", payload.len()),
                )
                .header(reqwest::header::CONTENT_LENGTH, payload.len() - 5);
            response
                .body(Body::from(Bytes::copy_from_slice(&payload[5..])))
                .unwrap()
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut cfg = Config::default();
    cfg.limits.max_transfer_bytes = 1024;
    let client = PeerClient::new(&cfg).unwrap();
    let dir = std::env::temp_dir().join(format!("peercarry-test-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&dir).await.unwrap();
    let url = protocol::entry_file_url(&format!("http://{addr}"), "e", 0);
    let hash = hex::encode(Sha256::digest(url.as_bytes()));
    tokio::fs::write(dir.join(format!(".peercarry-{hash}.part")), &payload[..5])
        .await
        .unwrap();
    write_download_meta(
        &dir.join(format!(".peercarry-{hash}.meta")),
        &DownloadMeta {
            etag: Some(etag),
            total: payload.len() as u64,
            name: "resume.bin".into(),
        },
    )
    .await
    .unwrap();
    assert!(!dir.join("resume.bin").exists());
    let final_path = client
        .download_file(&format!("http://{addr}"), "e", 0, &dir)
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(&final_path).await.unwrap(), payload);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let _ = tokio::fs::remove_dir_all(&dir).await;
    server.abort();
}

#[test]
fn transfer_rejects_filename_traversal_and_weak_etag_resume() {
    assert!(validate_download_name("../evil").is_err());
    assert!(validate_download_name("a:b").is_err());
    assert!(!is_strong_etag(
        r#"W/"sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#
    ));
}

#[tokio::test]
async fn transfer_cancel_after_first_chunk_preserves_part_then_resumes() {
    let payload = b"0123456789abcdef".to_vec();
    let etag = format!(r#""sha256-{}""#, hex::encode(Sha256::digest(&payload)));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_handler = calls.clone();
    let payload_for_handler = payload.clone();
    let etag_for_handler = etag.clone();
    let app = Router::new().fallback(any(move |req: Request<Body>| {
        let calls = calls_for_handler.clone();
        let payload = payload_for_handler.clone();
        let etag = etag_for_handler.clone();
        async move {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let range = req
                .headers()
                .get(reqwest::header::RANGE)
                .and_then(|v| v.to_str().ok());
            let mut response = Response::builder()
                .header(protocol::FILENAME_HEADER, "cancel.bin")
                .header(reqwest::header::ETAG, etag);
            if call == 0 {
                let first = Bytes::copy_from_slice(&payload[..8]);
                let body = Body::from_stream(
                    futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(first) })
                        .chain(futures_util::stream::once(async {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            Ok::<Bytes, std::io::Error>(Bytes::new())
                        })),
                );
                return response
                    .status(StatusCode::OK)
                    .header(reqwest::header::CONTENT_LENGTH, payload.len())
                    .body(body)
                    .unwrap();
            }
            assert_eq!(range, Some("bytes=8-"));
            response = response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(
                    reqwest::header::CONTENT_RANGE,
                    format!("bytes 8-15/{}", payload.len()),
                )
                .header(reqwest::header::CONTENT_LENGTH, payload.len() - 8);
            response
                .body(Body::from(Bytes::copy_from_slice(&payload[8..])))
                .unwrap()
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut cfg = Config::default();
    cfg.limits.max_transfer_bytes = 1024;
    let client = PeerClient::new(&cfg).unwrap();
    let dir = std::env::temp_dir().join(format!("peercarry-cancel-{}", uuid::Uuid::new_v4()));
    let base = format!("http://{addr}");
    let cancellation = CancellationToken::new();
    let cancel_from_progress = cancellation.clone();
    let first_progress = move |bytes: u64, _total: Option<u64>| {
        if bytes >= 8 {
            cancel_from_progress.cancel();
        }
    };
    let cancelled = client
        .download_file_observed(
            &base,
            "cancel",
            0,
            &dir,
            Some(&first_progress),
            Some(&cancellation),
        )
        .await;
    assert!(
        cancelled.is_err(),
        "first transfer should be cancelled immediately after progress"
    );
    assert!(!dir.join("cancel.bin").exists());
    let url = protocol::entry_file_url(&base, "cancel", 0);
    let hash = hex::encode(Sha256::digest(url.as_bytes()));
    let part = dir.join(format!(".peercarry-{hash}.part"));
    assert!(tokio::fs::metadata(&part).await.unwrap().len() >= 8);
    let progress_bytes = Arc::new(AtomicU64::new(0));
    let progress_total = Arc::new(AtomicU64::new(0));
    let bytes_ref = progress_bytes.clone();
    let total_ref = progress_total.clone();
    let report = move |bytes: u64, total: Option<u64>| {
        bytes_ref.store(bytes, Ordering::SeqCst);
        total_ref.store(total.unwrap_or(0), Ordering::SeqCst);
    };
    let final_path = client
        .download_file_observed(&base, "cancel", 0, &dir, Some(&report), None)
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(final_path).await.unwrap(), payload);
    assert_eq!(progress_bytes.load(Ordering::SeqCst), payload.len() as u64);
    assert_eq!(progress_total.load(Ordering::SeqCst), payload.len() as u64);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let _ = tokio::fs::remove_dir_all(&dir).await;
    server.abort();
}

#[tokio::test]
async fn transfer_200_replaces_smaller_stale_partial_without_tail() {
    let old = b"old-partial-data".to_vec();
    let payload = b"new".to_vec();
    let etag = format!(r#""sha256-{}""#, hex::encode(Sha256::digest(&payload)));
    let app = Router::new().fallback(any(move |_req: Request<Body>| {
        let payload = payload.clone();
        let etag = etag.clone();
        async move {
            Response::builder()
                .status(StatusCode::OK)
                .header(protocol::FILENAME_HEADER, "replace.bin")
                .header(reqwest::header::ETAG, etag)
                .header(reqwest::header::CONTENT_LENGTH, payload.len())
                .body(Body::from(payload))
                .unwrap()
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = PeerClient::new(&Config::default()).unwrap();
    let dir = std::env::temp_dir().join(format!("peercarry-replace-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&dir).await.unwrap();
    let base = format!("http://{addr}");
    let url = protocol::entry_file_url(&base, "replace", 0);
    let hash = hex::encode(Sha256::digest(url.as_bytes()));
    tokio::fs::write(dir.join(format!(".peercarry-{hash}.part")), &old)
        .await
        .unwrap();
    write_download_meta(
        &dir.join(format!(".peercarry-{hash}.meta")),
        &DownloadMeta {
            etag: Some(
                r#""sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#
                    .into(),
            ),
            total: old.len() as u64,
            name: "replace.bin".into(),
        },
    )
    .await
    .unwrap();
    let final_path = client
        .download_file(&base, "replace", 0, &dir)
        .await
        .unwrap();
    assert_eq!(tokio::fs::read(final_path).await.unwrap(), b"new");
    let _ = tokio::fs::remove_dir_all(&dir).await;
    server.abort();
}

#[tokio::test]
async fn transfer_wrong_strong_etag_retries_once_and_never_publishes() {
    let payload = b"wrong-hash".to_vec();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_for_handler = requests.clone();
    let app = Router::new().fallback(any(move |_req: Request<Body>| {
        let requests = requests_for_handler.clone();
        let payload = payload.clone();
        async move {
            requests.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .status(StatusCode::OK)
                .header(protocol::FILENAME_HEADER, "bad.bin")
                .header(
                    reqwest::header::ETAG,
                    r#""sha256-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#,
                )
                .header(reqwest::header::CONTENT_LENGTH, payload.len())
                .body(Body::from(payload))
                .unwrap()
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = PeerClient::new(&Config::default()).unwrap();
    let dir = std::env::temp_dir().join(format!("peercarry-hash-{}", uuid::Uuid::new_v4()));
    let result = client
        .download_file(&format!("http://{addr}"), "bad", 0, &dir)
        .await;
    assert!(result.is_err());
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert!(!dir.join("bad.bin").exists());
    let _ = tokio::fs::remove_dir_all(&dir).await;
    server.abort();
}

#[tokio::test]
async fn transfer_rejects_content_length_over_limit_without_final() {
    let payload = vec![b'x'; 16];
    let app = Router::new().fallback(any(move |_req: Request<Body>| {
        let payload = payload.clone();
        async move {
            Response::builder()
                .status(StatusCode::OK)
                .header(protocol::FILENAME_HEADER, "large.bin")
                .header(reqwest::header::CONTENT_LENGTH, payload.len())
                .body(Body::from(payload))
                .unwrap()
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut cfg = Config::default();
    cfg.limits.max_transfer_bytes = 4;
    let client = PeerClient::new(&cfg).unwrap();
    let dir = std::env::temp_dir().join(format!("peercarry-limit-{}", uuid::Uuid::new_v4()));
    let result = client
        .download_file(&format!("http://{addr}"), "large", 0, &dir)
        .await;
    assert!(matches!(result, Err(Error::TooLarge { .. })));
    assert!(!dir.join("large.bin").exists());
    let _ = tokio::fs::remove_dir_all(&dir).await;
    server.abort();
}

#[test]
fn archive_limit_and_links_are_rejected_before_extraction() {
    let root = std::env::temp_dir().join(format!("peercarry-tar-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let archive = root.join("test.tar");
    let mut builder = tar::Builder::new(std::fs::File::create(&archive).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_size(4);
    header.set_mode(0o600);
    header.set_cksum();
    builder
        .append_data(&mut header, "sample.txt", &b"data"[..])
        .unwrap();
    builder.finish().unwrap();
    drop(builder);
    let stage = root.join("stage");
    std::fs::create_dir(&stage).unwrap();
    assert!(unpack_bounded(std::fs::File::open(&archive).unwrap(), &stage, 3).is_err());
    assert!(!stage.join("sample.txt").exists());
    unpack_bounded(std::fs::File::open(&archive).unwrap(), &stage, 4).unwrap();
    assert_eq!(std::fs::read(stage.join("sample.txt")).unwrap(), b"data");
    let mut builder = tar::Builder::new(std::fs::File::create(&archive).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    builder
        .append_link(&mut header, "escape", "../outside")
        .unwrap();
    builder.finish().unwrap();
    drop(builder);
    assert!(unpack_bounded(std::fs::File::open(&archive).unwrap(), &stage, 100).is_err());
    assert!(!stage.join("escape").exists());
    std::fs::remove_dir_all(root).unwrap();
}
