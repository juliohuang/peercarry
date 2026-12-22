//! Resumable file and directory archive downloads with ETag and Range verification.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use futures_util::stream::StreamExt;
use reqwest::StatusCode;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::error::{Error, Result};
use crate::protocol;

use super::fs::{reject_symlink, unique_path, unpack_bounded, validate_download_name};
use super::PeerClient;

static DOWNLOAD_GUARD: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

struct DownloadGuard {
    key: String,
    set: &'static Mutex<HashSet<String>>,
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.set.lock() {
            active.remove(&self.key);
        }
    }
}

impl PeerClient {
    /// Stream one captured file (or directory archive) into `dest_dir`.
    ///
    /// Returns the final path on disk. Names are de-duplicated so pulling the
    /// same entry twice never clobbers the previous copy. Directory payloads
    /// arrive as a tar stream and are unpacked here.
    pub async fn download_file(
        &self,
        addr: &str,
        entry_id: &str,
        index: usize,
        dest_dir: &Path,
    ) -> Result<PathBuf> {
        self.download_file_observed(addr, entry_id, index, dest_dir, None, None)
            .await
    }

    /// Download with optional byte progress reporting and cooperative cancel.
    /// Progress reports bytes already present in the resumable part plus new
    /// bytes written; total is `None` until the response provides it.
    pub async fn download_file_observed(
        &self,
        addr: &str,
        entry_id: &str,
        index: usize,
        dest_dir: &Path,
        progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf> {
        let url = protocol::entry_file_url(addr, entry_id, index);
        tokio::fs::create_dir_all(dest_dir).await?;
        let dest_dir = tokio::fs::canonicalize(dest_dir).await?;
        let guard_key = format!("{}\n{}", url, dest_dir.display());
        let guard = DOWNLOAD_GUARD.get_or_init(|| Mutex::new(HashSet::new()));
        {
            let mut active = guard
                .lock()
                .map_err(|_| Error::Network("download lock poisoned".into()))?;
            if !active.insert(guard_key.clone()) {
                return Err(Error::Network(
                    "same download is already in progress".into(),
                ));
            }
        }
        let _guard = DownloadGuard {
            key: guard_key,
            set: guard,
        };
        self.download_file_inner(&url, entry_id, index, &dest_dir, progress, cancel)
            .await
    }

    async fn download_file_inner(
        &self,
        url: &str,
        entry_id: &str,
        index: usize,
        dest_dir: &Path,
        progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf> {
        let mut restarted = false;
        let hash = hex::encode(Sha256::digest(url.as_bytes()));
        let lock_path = dest_dir.join(format!(".peercarry-{hash}.lock"));
        reject_symlink(&lock_path).await?;
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        lock_file
            .try_lock()
            .map_err(|e| Error::Network(format!("download lock unavailable: {e}")))?;
        loop {
            let part = dest_dir.join(format!(".peercarry-{hash}.part"));
            let meta_path = dest_dir.join(format!(".peercarry-{hash}.meta"));
            reject_symlink(&part).await?;
            reject_symlink(&meta_path).await?;
            let existing_len = tokio::fs::metadata(&part)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            let meta = read_download_meta(&meta_path).await?;
            let mut req = self.request_with_transfer(reqwest::Method::GET, url);
            let requested_range = existing_len > 0
                && meta
                    .as_ref()
                    .and_then(|m| m.etag.as_deref())
                    .is_some_and(is_strong_etag);
            if requested_range {
                req = req.header(reqwest::header::RANGE, format!("bytes={existing_len}-"));
                req = req.header(
                    reqwest::header::IF_RANGE,
                    meta.as_ref().unwrap().etag.as_ref().unwrap(),
                );
            }
            let resp = tokio::time::timeout(
                Duration::from_secs(self.transfer_prepare_timeout_secs.max(1)),
                req.send(),
            )
            .await
            .map_err(|_| Error::Network("transfer response preparation timeout".into()))??;
            if resp.status() == StatusCode::NOT_FOUND {
                return Err(Error::NotFound(format!(
                    "file #{index} of entry {entry_id}"
                )));
            }
            if matches!(
                resp.status(),
                StatusCode::PRECONDITION_FAILED | StatusCode::RANGE_NOT_SATISFIABLE
            ) {
                if !restarted {
                    restarted = true;
                    remove_partial(&part, &meta_path).await;
                    continue;
                }
                return Err(Error::Network(format!(
                    "file download failed: {}",
                    resp.status()
                )));
            }
            if resp.status() != StatusCode::OK && resp.status() != StatusCode::PARTIAL_CONTENT {
                return Err(Error::Network(format!(
                    "file download failed: {}",
                    resp.status()
                )));
            }

            let fallback = format!("download-{entry_id}-{index}.bin");
            let mut name = resp
                .headers()
                .get(protocol::FILENAME_HEADER)
                .map(|v| String::from_utf8_lossy(v.as_bytes()).to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback);
            let is_dir = resp
                .headers()
                .get(protocol::IS_DIR_HEADER)
                .and_then(|v| v.to_str().ok())
                == Some("1");
            if is_dir {
                if let Some(stem) = name.strip_suffix(".tar") {
                    name = stem.to_string();
                }
            }
            validate_download_name(&name)?;
            let etag = resp
                .headers()
                .get(reqwest::header::ETAG)
                .map(|v| v.to_str().unwrap_or_default().to_string())
                .filter(|s| !s.is_empty());
            let total = response_total(&resp)?;
            if total > self.max_transfer_bytes {
                return Err(Error::TooLarge {
                    size: total,
                    limit: self.max_transfer_bytes,
                });
            }
            if resp.status() == StatusCode::PARTIAL_CONTENT && !requested_range {
                return Err(Error::Network(
                    "unexpected 206 response without a requested range".into(),
                ));
            }
            let resumed = resp.status() == StatusCode::PARTIAL_CONTENT;
            if resumed {
                validate_partial_response(
                    &resp,
                    existing_len,
                    total,
                    etag.as_deref(),
                    meta.as_ref(),
                )?;
            } else if resp.status() == StatusCode::OK && existing_len > 0 {
                // A 200 means the peer ignored the range or the source changed.
                if existing_len > 0 {
                    tokio::fs::File::create(&part).await?;
                }
            }
            let mode_append = resumed;
            let new_meta = DownloadMeta {
                etag: etag.clone(),
                total,
                name: name.clone(),
            };
            write_download_meta(&meta_path, &new_meta).await?;
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(Error::Network("download cancelled".into()));
            }
            write_response_to_part(
                resp,
                &part,
                PartWriteOptions {
                    append: mode_append,
                    total,
                    limit: self.max_transfer_bytes,
                    idle: self.transfer_idle_timeout,
                },
                progress,
                cancel,
            )
            .await?;
            if let Some(etag) = etag.as_deref() {
                if is_strong_etag(etag) && !verify_part_hash(&part, etag).await? {
                    if !restarted {
                        restarted = true;
                        remove_partial(&part, &meta_path).await;
                        continue;
                    }
                    return Err(Error::Network("download ETag hash mismatch".into()));
                }
            }
            if is_dir {
                let stage = dest_dir.join(format!(
                    ".peercarry-{hash}.extract-{}",
                    uuid::Uuid::new_v4()
                ));
                let part_clone = part.clone();
                let stage_clone = stage.clone();
                let limit = self.max_transfer_bytes;
                let unpack = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                    std::fs::create_dir_all(&stage_clone)?;
                    let file = std::fs::File::open(&part_clone)?;
                    unpack_bounded(file, &stage_clone, limit)
                })
                .await
                .map_err(|e| Error::Network(format!("unpack task failed: {e}")))?;
                if let Err(e) = unpack {
                    let _ = tokio::fs::remove_dir_all(&stage).await;
                    return Err(Error::Network(format!("cannot unpack tar: {e}")));
                }
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    let _ = tokio::fs::remove_dir_all(&stage).await;
                    return Err(Error::Network("download cancelled".into()));
                }
                let dest = unique_path(dest_dir, &name);
                tokio::fs::rename(&stage, &dest).await?;
                remove_partial(&part, &meta_path).await;
                return Ok(dest);
            }
            let dest = unique_path(dest_dir, &name);
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(Error::Network("download cancelled".into()));
            }
            match tokio::fs::hard_link(&part, &dest).await {
                Ok(()) => {
                    remove_partial(&part, &meta_path).await;
                    return Ok(dest);
                }
                Err(e) => {
                    return Err(Error::Network(format!(
                        "cannot atomically publish file (hard link required): {e}"
                    )))
                }
            }
        }
    }

    fn request_with_transfer(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        let mut req = self.transfer_http.request(method, url);
        if let Some(token) = &self.token {
            if !token.is_empty() {
                req = req.header(protocol::TOKEN_HEADER, token);
            }
        }
        req
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct DownloadMeta {
    pub(super) etag: Option<String>,
    pub(super) total: u64,
    pub(super) name: String,
}

async fn read_download_meta(path: &Path) -> Result<Option<DownloadMeta>> {
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) async fn write_download_meta(path: &Path, meta: &DownloadMeta) -> Result<()> {
    let bytes = serde_json::to_vec(meta)?;
    let tmp = path.with_extension("meta.tmp");
    reject_symlink(&tmp).await?;
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(tmp, path).await?;
    Ok(())
}

async fn remove_partial(part: &Path, meta: &Path) {
    let _ = tokio::fs::remove_file(part).await;
    let _ = tokio::fs::remove_file(meta).await;
}

pub(super) fn is_strong_etag(etag: &str) -> bool {
    let Some(value) = etag.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return false;
    };
    let Some(hash) = value.strip_prefix("sha256-") else {
        return false;
    };
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn verify_part_hash(path: &Path, etag: &str) -> Result<bool> {
    let expected = etag
        .trim()
        .trim_matches('"')
        .strip_prefix("sha256-")
        .unwrap_or("")
        .to_ascii_lowercase();
    let path = path.to_path_buf();
    let actual = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    })
    .await
    .map_err(|e| Error::Network(format!("hash task failed: {e}")))??;
    Ok(actual == expected)
}

fn response_total(resp: &reqwest::Response) -> Result<u64> {
    if resp.status() == StatusCode::PARTIAL_CONTENT {
        let value = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Error::Network("206 response missing Content-Range".into()))?;
        let total = value
            .rsplit('/')
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| Error::Network("invalid Content-Range".into()))?;
        Ok(total)
    } else {
        Ok(resp.content_length().unwrap_or(0))
    }
}

fn validate_partial_response(
    resp: &reqwest::Response,
    start: u64,
    total: u64,
    etag: Option<&str>,
    meta: Option<&DownloadMeta>,
) -> Result<()> {
    let cr = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some((spec, total_text)) = cr.strip_prefix("bytes ").and_then(|s| s.split_once('/')) else {
        return Err(Error::Network("206 Content-Range is invalid".into()));
    };
    if total_text.parse::<u64>().ok() != Some(total) {
        return Err(Error::Network("206 Content-Range total is invalid".into()));
    }
    let mut bounds = spec.split('-');
    let range_start = bounds.next().and_then(|v| v.parse().ok());
    let range_end = bounds.next().and_then(|v| v.parse().ok());
    if bounds.next().is_some()
        || range_start != Some(start)
        || range_end != Some(total.saturating_sub(1))
    {
        return Err(Error::Network(
            "206 Content-Range does not match partial length".into(),
        ));
    }
    if let Some(old_total) = meta.map(|m| m.total).filter(|v| *v > 0) {
        if old_total != total {
            return Err(Error::Network("206 total changed".into()));
        }
    }
    if let Some(old) = meta.and_then(|m| m.etag.as_deref()) {
        if etag != Some(old) {
            return Err(Error::Network("206 ETag changed".into()));
        }
    }
    if let Some(len) = resp.content_length() {
        if len != total.saturating_sub(start) {
            return Err(Error::Network("206 Content-Length mismatch".into()));
        }
    }
    Ok(())
}

struct PartWriteOptions {
    append: bool,
    total: u64,
    limit: u64,
    idle: Duration,
}

async fn write_response_to_part(
    resp: reqwest::Response,
    part: &Path,
    opts: PartWriteOptions,
    progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
    cancel: Option<&CancellationToken>,
) -> Result<()> {
    let PartWriteOptions {
        append,
        total,
        limit,
        idle,
    } = opts;
    let mut stream = resp.bytes_stream();
    let mut file = if append {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(part)
            .await?
    } else {
        tokio::fs::File::create(part).await?
    };
    let mut written = if append {
        tokio::fs::metadata(part).await?.len()
    } else {
        0
    };
    if let Some(progress) = progress {
        progress(written, (total > 0).then_some(total));
    }
    loop {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = file.flush().await;
            let _ = file.sync_all().await;
            return Err(Error::Network("download cancelled".into()));
        }
        let next = match cancel {
            Some(token) => tokio::select! {
                _ = token.cancelled() => { let _=file.flush().await;let _=file.sync_all().await;return Err(Error::Network("download cancelled".into())); }
                result = tokio::time::timeout(idle, stream.next()) => match result { Ok(next)=>next,Err(_)=>{let _=file.flush().await;return Err(Error::Network("transfer idle timeout".into()));} }
            },
            None => match tokio::time::timeout(idle, stream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    let _ = file.flush().await;
                    return Err(Error::Network("transfer idle timeout".into()));
                }
            },
        };
        let Some(chunk) = next else {
            break;
        };
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) => {
                let _ = file.flush().await;
                return Err(e.into());
            }
        };
        written = written.saturating_add(chunk.len() as u64);
        if written > limit {
            let _ = file.flush().await;
            return Err(Error::TooLarge {
                size: written,
                limit,
            });
        }
        if let Err(e) = file.write_all(&chunk).await {
            let _ = file.flush().await;
            return Err(e.into());
        }
        if let Some(progress) = progress {
            progress(written, (total > 0).then_some(total));
        }
    }
    file.flush().await?;
    file.sync_all().await?;
    if total > 0 && written != total {
        return Err(Error::Network(format!(
            "transfer length mismatch: got {written}, expected {total}"
        )));
    }
    Ok(())
}
