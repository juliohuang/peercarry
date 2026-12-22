//! On-demand entry file streaming, HTTP byte ranges, strong ETags, and directory archiving.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use crate::error::Error;
use crate::paths;
use crate::protocol;

use super::AppState;

const STREAM_BUFFER_SIZE: usize = 256 * 1024;

/// Stream wrapper that deletes a temporary file once the body is drained.
///
/// Used for directory payloads, which are tarred to a temp file before being
/// streamed so memory usage stays flat regardless of directory size.
struct CleanupStream<S> {
    inner: S,
    path: Option<PathBuf>,
}

impl<S> Stream for CleanupStream<S>
where
    S: Stream + Unpin,
{
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_next(cx);
        if matches!(result, Poll::Ready(None)) {
            if let Some(path) = this.path.take() {
                tracing::debug!("removing temp archive {}", path.display());
                let _ = std::fs::remove_file(&path);
            }
        }
        result
    }
}

/// Stream a captured file (or a tar of a captured directory).
///
/// The path comes from the stored entry, never from the request, so a peer
/// cannot turn this into an arbitrary file read.
pub(super) async fn get_entry_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath((id, index)): AxumPath<(String, usize)>,
) -> impl IntoResponse {
    let entry = match state.store.get(&id) {
        Ok(Some(entry)) => entry,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let file = match entry.files.as_ref().and_then(|files| files.get(index)) {
        Some(file) => file.clone(),
        None => return StatusCode::NOT_FOUND.into_response(),
    };

    let path = PathBuf::from(&file.path);
    if file.is_dir {
        return stream_directory(&path).await;
    }
    stream_file(
        &path,
        &file.name,
        state.config.limits.max_transfer_bytes,
        &headers,
    )
    .await
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ByteRange {
    Inclusive { start: u64, end: u64 },
    Unsatisfiable,
}

pub(super) fn parse_range(value: &str, size: u64) -> ByteRange {
    let Some(spec) = value.strip_prefix("bytes=") else {
        return ByteRange::Unsatisfiable;
    };
    if spec.contains(',') || size == 0 {
        return ByteRange::Unsatisfiable;
    }
    let Some((start, end)) = spec.split_once('-') else {
        return ByteRange::Unsatisfiable;
    };
    if start.is_empty() {
        let Ok(length) = end.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if length == 0 {
            return ByteRange::Unsatisfiable;
        }
        return ByteRange::Inclusive {
            start: size.saturating_sub(length),
            end: size - 1,
        };
    }
    let Ok(start) = start.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if start >= size {
        return ByteRange::Unsatisfiable;
    }
    let end = match end {
        "" => size - 1,
        value => match value.parse::<u64>() {
            Ok(end) if end >= start => end.min(size - 1),
            _ => return ByteRange::Unsatisfiable,
        },
    };
    ByteRange::Inclusive { start, end }
}

fn metadata_signature(metadata: &std::fs::Metadata) -> (u64, u128) {
    let modified_nanos = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    (metadata.len(), modified_nanos)
}

fn metadata_etag(digest: &[u8; 32]) -> String {
    format!("\"sha256-{}\"", hex::encode(digest))
}

async fn hash_file(file: &mut tokio::fs::File) -> std::io::Result<[u8; 32]> {
    file.seek(SeekFrom::Start(0)).await?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; STREAM_BUFFER_SIZE];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    file.seek(SeekFrom::Start(0)).await?;
    Ok(hasher.finalize().into())
}

pub(super) fn if_range_allows(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_RANGE)
        .and_then(|value| value.to_str().ok())
        .is_none_or(|if_range| if_range == etag)
}

pub(super) async fn stream_file(
    path: &Path,
    name: &str,
    max_transfer_bytes: u64,
    headers: &HeaderMap,
) -> Response {
    match tokio::fs::File::open(path).await {
        Ok(mut file) => match file.metadata().await {
            Ok(metadata) => {
                let size = metadata.len();
                if size > max_transfer_bytes {
                    return (StatusCode::PAYLOAD_TOO_LARGE, "file exceeds transfer limit")
                        .into_response();
                }
                let signature_before = metadata_signature(&metadata);
                let digest = match hash_file(&mut file).await {
                    Ok(digest) => digest,
                    Err(e) => {
                        tracing::warn!("cannot hash {}: {e}", path.display());
                        return (StatusCode::INTERNAL_SERVER_ERROR, "cannot read file")
                            .into_response();
                    }
                };
                let signature_after = match file.metadata().await {
                    Ok(metadata) => metadata_signature(&metadata),
                    Err(e) => {
                        tracing::warn!("cannot restat {}: {e}", path.display());
                        return (StatusCode::CONFLICT, "file changed while reading")
                            .into_response();
                    }
                };
                if signature_before != signature_after {
                    return (StatusCode::CONFLICT, "file changed while reading").into_response();
                }
                let etag = metadata_etag(&digest);
                let requested_range = headers
                    .get(header::RANGE)
                    .and_then(|value| value.to_str().ok());
                let range_allowed =
                    requested_range.is_some_and(|_| if_range_allows(headers, &etag));
                let selected_range = requested_range
                    .filter(|_| range_allowed)
                    .map(|value| parse_range(value, size));

                let (status, offset, length, content_range) = match selected_range {
                    Some(ByteRange::Inclusive { start, end }) => (
                        StatusCode::PARTIAL_CONTENT,
                        start,
                        end - start + 1,
                        Some(format!("bytes {start}-{end}/{size}")),
                    ),
                    Some(ByteRange::Unsatisfiable) => {
                        return Response::builder()
                            .status(StatusCode::RANGE_NOT_SATISFIABLE)
                            .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                            .header(header::ETAG, etag)
                            .body(Body::empty())
                            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
                    }
                    None => (StatusCode::OK, 0, size, None),
                };

                if offset > 0 && file.seek(SeekFrom::Start(offset)).await.is_err() {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "cannot seek file").into_response();
                }
                let stream = ReaderStream::with_capacity(file.take(length), STREAM_BUFFER_SIZE);
                build_file_response(
                    Body::from_stream(stream),
                    name,
                    false,
                    length,
                    status,
                    Some(etag),
                    content_range,
                )
            }
            Err(e) => {
                tracing::warn!("cannot stat {}: {e}", path.display());
                (StatusCode::NOT_FOUND, "file no longer exists on the origin").into_response()
            }
        },
        Err(e) => {
            tracing::warn!("cannot open {}: {e}", path.display());
            (StatusCode::NOT_FOUND, "file no longer exists on the origin").into_response()
        }
    }
}

async fn stream_directory(path: &Path) -> Response {
    let tmp = paths::data_dir().join(format!(".tar-{}.tmp", uuid::Uuid::new_v4()));
    if let Some(parent) = tmp.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let dir = path.to_path_buf();
    let out = tmp.clone();
    let tarred = tokio::task::spawn_blocking(move || {
        let file = std::fs::File::create(&out)?;
        let mut builder = tar::Builder::new(file);
        builder.append_dir_all(".", &dir)?;
        builder.into_inner()?.sync_all()?;
        Ok::<(), Error>(())
    })
    .await;

    match tarred {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!("tar failed for {}: {e}", path.display());
            let _ = std::fs::remove_file(&tmp);
            return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
        Err(e) => {
            tracing::error!("tar task panicked: {e}");
            let _ = std::fs::remove_file(&tmp);
            return (StatusCode::INTERNAL_SERVER_ERROR, "tar failed").into_response();
        }
    }

    let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    let name = path
        .file_name()
        .map(|n| format!("{}.tar", n.to_string_lossy()))
        .unwrap_or_else(|| "archive.tar".to_string());

    match tokio::fs::File::open(&tmp).await {
        Ok(file) => {
            let stream = ReaderStream::with_capacity(file, STREAM_BUFFER_SIZE);
            let wrapped = CleanupStream {
                inner: stream,
                path: Some(tmp),
            };
            build_file_response(
                Body::from_stream(wrapped),
                &name,
                true,
                size,
                StatusCode::OK,
                None,
                None,
            )
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    }
}

fn build_file_response(
    body: Body,
    name: &str,
    is_dir: bool,
    size: u64,
    status: StatusCode,
    etag: Option<String>,
    content_range: Option<String>,
) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(protocol::FILENAME_HEADER, name)
        .header(protocol::IS_DIR_HEADER, if is_dir { "1" } else { "0" })
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, size);
    if let Some(etag) = etag {
        builder = builder.header(header::ETAG, etag);
    }
    if let Some(content_range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, content_range);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
