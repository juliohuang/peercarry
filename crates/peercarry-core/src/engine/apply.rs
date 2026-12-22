//! On-demand payload resolution, file download fallback, and explicit clipboard writes.

use std::path::PathBuf;

use crate::clipboard;
use crate::error::{Error, Result};
use crate::model::{BlobRef, Entry, EntryKind, FileRef};

use super::{decode_png, ApplyResult, ClipboardWrite, Engine};

impl Engine {
    /// Put an entry onto the local clipboard, fetching bytes if needed.
    pub async fn apply(&self, entry: &Entry) -> Result<ApplyResult> {
        let (payload, result) = self.prepare(entry).await?;
        Self::write(payload)?;
        Ok(result)
    }

    /// Resolve everything needed to write `entry` to the clipboard.
    ///
    /// Every network and disk operation happens here, so the caller can hand
    /// the result to [`Engine::write`] on a different thread.
    pub async fn prepare(&self, entry: &Entry) -> Result<(ClipboardWrite, ApplyResult)> {
        match entry.kind {
            EntryKind::Text => {
                let text = self.resolve_text(entry).await?;
                let detail = format!("{} chars", text.chars().count());
                Ok((
                    ClipboardWrite::Text(text),
                    ApplyResult {
                        kind: EntryKind::Text,
                        detail,
                        paths: Vec::new(),
                    },
                ))
            }
            EntryKind::Image => {
                let png = self.resolve_blob(entry).await?;
                let (width, height, rgba) = decode_png(&png)?;
                let detail = format!("{width}x{height} image");
                Ok((
                    ClipboardWrite::Image {
                        width,
                        height,
                        rgba,
                    },
                    ApplyResult {
                        kind: EntryKind::Image,
                        detail,
                        paths: Vec::new(),
                    },
                ))
            }
            EntryKind::Files => {
                let (paths, result) = self.prepare_files(entry).await?;
                Ok((ClipboardWrite::Files(paths), result))
            }
        }
    }

    /// Write already-resolved content to the clipboard.
    ///
    /// Synchronous and free of I/O beyond the clipboard itself, so it is safe
    /// to call from the main thread of a GUI app.
    pub fn write(payload: ClipboardWrite) -> Result<()> {
        match payload {
            ClipboardWrite::Text(text) => clipboard::write_text(&text),
            ClipboardWrite::Image {
                width,
                height,
                rgba,
            } => clipboard::write_image(width, height, &rgba),
            ClipboardWrite::Files(paths) => clipboard::write_files(&paths),
        }
    }

    async fn resolve_text(&self, entry: &Entry) -> Result<String> {
        if let Some(text) = &entry.text {
            return Ok(text.clone());
        }
        if entry.blob.is_none() {
            return Err(Error::NotFound(entry.id.clone()));
        }
        let bytes = self.resolve_blob(entry).await?;
        String::from_utf8(bytes).map_err(|e| Error::Storage(format!("text is not utf-8: {e}")))
    }

    /// Bytes for an entry's blob, from inline data, the local cache, or the
    /// origin machine - in that order.
    async fn resolve_blob(&self, entry: &Entry) -> Result<Vec<u8>> {
        let Some(blob) = &entry.blob else {
            return Err(Error::NotFound(entry.id.clone()));
        };
        self.resolve_blob_ref(entry, blob).await
    }

    /// Thumbnail bytes for an image entry, fetched from the origin when this
    /// machine does not hold it yet. `None` when the entry has no thumbnail
    /// (text, files, or a preview that could not be generated).
    pub async fn thumbnail_bytes(&self, entry: &Entry) -> Result<Option<Vec<u8>>> {
        match &entry.thumb {
            Some(thumb) => self.resolve_blob_ref(entry, thumb).await.map(Some),
            None => Ok(None),
        }
    }

    /// Thumbnail for an entry found by id, looked up across peers like any
    /// other entry. Errors when the entry has no preview image.
    pub async fn thumbnail_for(&self, id: &str) -> Result<Vec<u8>> {
        let entry = self
            .find(id)
            .await?
            .ok_or_else(|| Error::NotFound(id.to_string()))?;
        self.thumbnail_bytes(&entry)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no preview for {id}")))
    }

    /// Resolve any blob belonging to `entry`: inline data, the local blob
    /// cache, then the machine that captured it.
    async fn resolve_blob_ref(&self, entry: &Entry, blob: &BlobRef) -> Result<Vec<u8>> {
        if let Some(inline) = &blob.inline {
            return Ok(inline.clone());
        }
        if let Some(bytes) = self.store.read_blob(&blob.hash)? {
            return Ok(bytes);
        }

        let addr = self.origin_addr(entry);
        tracing::info!("fetching blob {} from {}", blob.hash, addr);
        let bytes = match self.client.fetch_blob(&addr, &blob.hash).await {
            Ok(bytes) => bytes,
            Err(first) => {
                // The recorded origin address can be stale; a peer holding
                // the entry may have the blob cached and be able to serve it.
                tracing::warn!("blob fetch from origin {addr} failed: {first}");
                match self.peer_holding(&entry.id).await {
                    Some(alt) if alt != addr => self
                        .client
                        .fetch_blob(&alt, &blob.hash)
                        .await
                        .map_err(|second| {
                            tracing::warn!("blob fetch from peer {alt} failed: {second}");
                            first
                        })?,
                    _ => return Err(first),
                }
            }
        };
        // Cache so a second pull of the same image does not hit the network.
        self.store.write_blob(&blob.hash, &bytes)?;
        Ok(bytes)
    }

    /// Download (or locate) every file in a Files entry.
    async fn prepare_files(&self, entry: &Entry) -> Result<(Vec<PathBuf>, ApplyResult)> {
        let files = entry.files.clone().unwrap_or_default();
        if files.is_empty() {
            return Err(Error::NotFound(entry.id.clone()));
        }

        let dest_dir = self.download_dir();
        // Resolved lazily on the first failed download and reused for the
        // rest of the batch: locating the holding peer costs one list call
        // per online node.
        let mut fallback_addr: Option<Option<String>> = None;
        let mut paths = Vec::with_capacity(files.len());

        for (index, file) in files.iter().enumerate() {
            // Same-machine case: the original path is still valid, use it.
            let original = PathBuf::from(&file.path);
            if original.exists() && self.is_local(entry) {
                paths.push(original);
                continue;
            }
            let downloaded = self
                .download_file_with_fallback(entry, file, index, &dest_dir, &mut fallback_addr)
                .await?;
            paths.push(downloaded);
        }

        let detail = format!("{} item(s) -> {}", paths.len(), dest_dir.display());
        Ok((
            paths.clone(),
            ApplyResult {
                kind: EntryKind::Files,
                detail,
                paths,
            },
        ))
    }

    /// Fetch one file of `entry`, first from the recorded origin, then from
    /// whichever peer actually holds the entry - the origin address can go
    /// stale (host renamed, IP changed, entry dropped from the origin's own
    /// history). Only the origin can serve the bytes: a peer's copy is
    /// metadata, it opens the recorded path on its own disk.
    async fn download_file_with_fallback(
        &self,
        entry: &Entry,
        _file: &FileRef,
        index: usize,
        dest_dir: &std::path::Path,
        fallback_addr: &mut Option<Option<String>>,
    ) -> Result<PathBuf> {
        let primary = self.origin_addr(entry);
        let first_error = match self
            .client
            .download_file(&primary, &entry.id, index, dest_dir)
            .await
        {
            Ok(path) => return Ok(path),
            Err(first) => {
                tracing::warn!("file download from origin {primary} failed: {first}");
                first
            }
        };
        if fallback_addr.is_none() {
            *fallback_addr = Some(self.peer_holding(&entry.id).await);
        }
        if let Some(alt) = fallback_addr.clone().flatten() {
            if alt != primary {
                match self
                    .client
                    .download_file(&alt, &entry.id, index, dest_dir)
                    .await
                {
                    Ok(path) => {
                        tracing::info!("file served by peer {alt} instead of origin {primary}");
                        return Ok(path);
                    }
                    Err(second) => {
                        tracing::warn!("file download from peer {alt} failed: {second}");
                    }
                }
            }
        }

        // Preserve timeout, integrity, disk and authorization failures. They
        // are not evidence that the source file has been deleted.
        Err(first_error)
    }

    /// Address to fetch payloads from.
    fn origin_addr(&self, entry: &Entry) -> String {
        if entry.origin.addr.is_empty() {
            self.origin.addr.clone()
        } else {
            entry.origin.addr.clone()
        }
    }

    /// True when the entry was captured by this machine.
    fn is_local(&self, entry: &Entry) -> bool {
        entry.origin.host == self.origin.host
            || (!self.origin.node_id.is_empty() && entry.origin.node_id == self.origin.node_id)
    }
}
