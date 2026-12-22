//! Content-addressed blob file storage under `<data_dir>/blobs/`.

use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;

use crate::error::Result;
use crate::model::BlobHash;

use super::Store;

impl Store {
    fn blob_path(&self, hash: &BlobHash) -> PathBuf {
        let (prefix, rest) = hash.split_at(2.min(hash.len()));
        self.blobs_dir.join(prefix).join(rest)
    }

    /// Persist blob bytes. Idempotent: returns early if the blob already exists.
    pub fn write_blob(&self, hash: &BlobHash, bytes: &[u8]) -> Result<PathBuf> {
        let path = self.blob_path(hash);
        if path.exists() {
            return Ok(path);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Write to a temp file then rename, so a crash never leaves a partial
        // blob that later validates as complete.
        let tmp = path.with_extension("tmp");
        {
            let mut file = File::create(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    pub fn has_blob(&self, hash: &BlobHash) -> bool {
        self.blob_path(hash).exists()
    }

    pub fn read_blob(&self, hash: &BlobHash) -> Result<Option<Vec<u8>>> {
        let path = self.blob_path(hash);
        if !path.exists() {
            return Ok(None);
        }
        let mut file = File::open(&path)?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        Ok(Some(buf))
    }

    /// Open a blob for streaming, avoiding a full read into memory.
    pub fn open_blob(&self, hash: &BlobHash) -> Result<Option<File>> {
        let path = self.blob_path(hash);
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(File::open(&path)?))
    }
}
