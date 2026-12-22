//! Filesystem safety checks, bounded tar extraction, and collision-free output paths.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub(super) async fn reject_symlink(path: &Path) -> Result<()> {
    if let Ok(meta) = tokio::fs::symlink_metadata(path).await {
        if meta.file_type().is_symlink() {
            return Err(Error::Network(format!(
                "refusing symlink partial path: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

pub(super) fn validate_download_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) {
        return Err(Error::Network("peer supplied an unsafe file name".into()));
    }
    Ok(())
}

pub(super) fn unpack_bounded(file: std::fs::File, stage: &Path, limit: u64) -> std::io::Result<()> {
    let mut total = 0u64;
    let mut archive = tar::Archive::new(file);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(std::io::Error::other(
                "archive contains unsupported links or special files",
            ));
        }
        let path = entry.path()?;
        if path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        }) {
            return Err(std::io::Error::other("unsafe archive path"));
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| std::io::Error::other("archive size overflow"))?;
        if total > limit {
            return Err(std::io::Error::other(
                "extracted directory exceeds transfer limit",
            ));
        }
        if !entry.unpack_in(stage)? {
            return Err(std::io::Error::other("archive entry escaped destination"));
        }
    }
    Ok(())
}

/// Append ` (n)` before the extension until the path is free.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for i in 1..1000 {
        let candidate = dir.join(format!("{stem} ({i}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}{ext}", chrono::Utc::now().timestamp()))
}
