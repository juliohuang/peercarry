//! Clipboard and picked-file capture, deduplication, and image thumbnail generation.

use std::collections::HashSet;
use std::path::PathBuf;

use chrono::Utc;
use image::ImageEncoder;

use crate::clipboard;
use crate::error::{Error, Result};
use crate::model::{BlobRef, ClipboardPayload, Entry, EntryKind, FileRef};

use super::{hash_bytes, CaptureOutcome, Engine};

impl Engine {
    /// Read the system clipboard and record it in the local history.
    pub async fn capture(&self) -> Result<CaptureOutcome> {
        let payload = clipboard::read()?;

        let entry = match payload {
            ClipboardPayload::Empty => return Err(Error::Clipboard("clipboard is empty".into())),
            ClipboardPayload::Text(text) => self.entry_from_text(text)?,
            ClipboardPayload::Image {
                width,
                height,
                rgba,
            } => self.entry_from_image(width, height, rgba)?,
            ClipboardPayload::Files(files) => self.entry_from_files(files)?,
        };

        // Copying the same thing twice should not fill the history with
        // copies: when the content is already here the stale record is
        // dropped, so the fresh capture takes its place at the top. A pinned
        // record is a promise to keep it, so re-capturing its content points
        // at it instead of replacing it.
        if self.config.storage.dedupe {
            if let Some(existing) = self.find_duplicate(&entry)? {
                if existing.pinned {
                    tracing::info!(
                        "already pinned in history as {} (captured {})",
                        existing.id,
                        existing.created_at
                    );
                    return Ok(CaptureOutcome {
                        entry: existing,
                        deduped: true,
                    });
                }
                tracing::info!("replacing stale copy {} with fresh capture", existing.id);
                self.store.delete(&existing.id)?;
            }
        }

        self.store.insert(&entry)?;
        self.store.prune(self.config.storage.history_limit)?;
        tracing::info!(
            "captured {} entry {} ({} bytes)",
            entry.kind.as_str(),
            entry.id,
            entry.size
        );
        Ok(CaptureOutcome {
            entry,
            deduped: false,
        })
    }

    /// Record the given files/directories in the local history without going
    /// through the clipboard - "send these files" instead of "send what I
    /// copied". Only the paths and sizes are stored, exactly like a clipboard
    /// file capture; peers stream the bytes when they pull.
    pub fn capture_files(&self, paths: &[PathBuf]) -> Result<CaptureOutcome> {
        if paths.is_empty() {
            return Err(Error::Clipboard("no files given".into()));
        }
        let missing: Vec<String> = paths
            .iter()
            .filter(|p| !p.exists())
            .map(|p| p.display().to_string())
            .collect();
        if !missing.is_empty() {
            return Err(Error::Clipboard(format!(
                "no such file: {}",
                missing.join(", ")
            )));
        }

        let entry = self.entry_from_files(clipboard::describe_paths(paths))?;

        // Same dedupe contract as clipboard capture: content already in the
        // history is pointed at, not copied.
        if self.config.storage.dedupe {
            if let Some(existing) = self.find_duplicate(&entry)? {
                tracing::info!(
                    "already in history as {} (captured {})",
                    existing.id,
                    existing.created_at
                );
                return Ok(CaptureOutcome {
                    entry: existing,
                    deduped: true,
                });
            }
        }

        self.store.insert(&entry)?;
        self.store.prune(self.config.storage.history_limit)?;
        tracing::info!(
            "captured {} entry {} ({} bytes) from picked paths",
            entry.kind.as_str(),
            entry.id,
            entry.size
        );
        Ok(CaptureOutcome {
            entry,
            deduped: false,
        })
    }

    /// The entry already holding this content, newest first.
    pub fn find_duplicate(&self, entry: &Entry) -> Result<Option<Entry>> {
        let wanted = entry.fingerprint();
        Ok(self
            .store
            .list(self.config.storage.history_limit.max(1), None)?
            .into_iter()
            .find(|existing| existing.id != entry.id && existing.fingerprint() == wanted))
    }

    /// Drop older copies of the same content, keeping the newest of each.
    ///
    /// Pinned entries are left alone: pinning is a promise to keep that
    /// record, and a duplicate is still a copy of it.
    pub fn dedupe(&self) -> Result<usize> {
        let mut entries = self
            .store
            .list(self.config.storage.history_limit.max(1), None)?;
        // Newest first, so the first one seen for a fingerprint survives.
        entries.sort_by_key(|a| std::cmp::Reverse(a.created_at));

        let mut seen: HashSet<String> = HashSet::new();
        let mut removed = 0;
        for entry in entries {
            if entry.pinned {
                continue;
            }
            let fingerprint = entry.fingerprint();
            if seen.contains(&fingerprint) {
                if self.store.delete(&entry.id)? {
                    removed += 1;
                }
            } else {
                seen.insert(fingerprint);
            }
        }
        if removed > 0 {
            tracing::info!("removed {removed} duplicate entries");
        }
        Ok(removed)
    }

    fn new_entry(&self, kind: EntryKind) -> Entry {
        Entry {
            id: uuid::Uuid::new_v4().to_string(),
            kind,
            origin: self.origin.clone(),
            created_at: Utc::now(),
            text: None,
            blob: None,
            thumb: None,
            files: None,
            preview: String::new(),
            pinned: false,
            size: 0,
            holder: None,
        }
    }

    fn entry_from_text(&self, text: String) -> Result<Entry> {
        let mut entry = self.new_entry(EntryKind::Text);
        let size = text.len() as u64;

        if size <= self.config.limits.inline_text_bytes {
            entry.text = Some(text);
        } else {
            // Huge text (a whole log file, say) is stored as a blob so the
            // history stays light and peers only pay for what they pull.
            let hash = hash_bytes(text.as_bytes());
            self.store.write_blob(&hash, text.as_bytes())?;
            entry.blob = Some(BlobRef {
                hash,
                size,
                mime: Some("text/plain".to_string()),
                inline: None,
                width: None,
                height: None,
            });
        }

        entry.size = size;
        entry.preview = entry.build_preview();
        Ok(entry)
    }

    fn entry_from_image(&self, width: usize, height: usize, rgba: Vec<u8>) -> Result<Entry> {
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf).write_image(
            &rgba,
            width as u32,
            height as u32,
            image::ExtendedColorType::Rgba8,
        )?;

        let mut entry = self.new_entry(EntryKind::Image);
        let size = buf.len() as u64;
        let hash = hash_bytes(&buf);

        let inline = if size <= self.config.limits.inline_image_bytes {
            Some(buf.clone())
        } else {
            None
        };
        if inline.is_none() {
            // Keep the bytes locally; peers fetch them on demand.
            self.store.write_blob(&hash, &buf)?;
        }

        entry.blob = Some(BlobRef {
            hash,
            size,
            mime: Some("image/png".to_string()),
            inline,
            width: Some(width as u32),
            height: Some(height as u32),
        });
        entry.size = size;
        entry.thumb = self.thumbnail(width as u32, height as u32, &rgba)?;
        entry.preview = entry.build_preview();
        Ok(entry)
    }

    /// Downscale an image to a small PNG and store it as a blob.
    ///
    /// Peers pull this by hash instead of the full image, so a list of
    /// thumbnails costs kilobytes rather than megabytes. A failure here only
    /// costs the preview, never the entry, so errors are logged and swallowed.
    fn thumbnail(&self, width: u32, height: u32, rgba: &[u8]) -> Result<Option<BlobRef>> {
        let max = self.config.storage.thumbnail_px.max(16);
        let Some(image) = image::RgbaImage::from_raw(width, height, rgba.to_vec()) else {
            tracing::debug!("cannot build thumbnail: bad image buffer");
            return Ok(None);
        };
        if width == 0 || height == 0 {
            return Ok(None);
        }

        // Keep the aspect ratio and never upscale.
        let scale = (max as f64 / width.max(height) as f64).min(1.0);
        let tw = ((width as f64 * scale).round() as u32).max(1);
        let th = ((height as f64 * scale).round() as u32).max(1);

        let small = image::imageops::thumbnail(&image, tw, th);
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf).write_image(
            &small,
            tw,
            th,
            image::ExtendedColorType::Rgba8,
        )?;

        let hash = hash_bytes(&buf);
        self.store.write_blob(&hash, &buf)?;
        tracing::debug!("thumbnail {tw}x{th} ({} bytes)", buf.len());

        Ok(Some(BlobRef {
            hash,
            size: buf.len() as u64,
            mime: Some("image/png".to_string()),
            inline: None,
            width: Some(tw),
            height: Some(th),
        }))
    }

    /// Files are recorded as references only - the bytes are never copied here.
    fn entry_from_files(&self, files: Vec<FileRef>) -> Result<Entry> {
        let mut entry = self.new_entry(EntryKind::Files);
        entry.size = files.iter().map(|f| f.size).sum();
        entry.files = Some(files);
        entry.preview = entry.build_preview();
        Ok(entry)
    }
}
