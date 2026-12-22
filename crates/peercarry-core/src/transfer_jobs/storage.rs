//! Durable JSON queue persistence and size-bounded recovery.

use std::collections::HashMap;
use std::path::Path;

use super::{DiskState, MAX_JOBS, MAX_QUEUE_BYTES};

pub(super) fn persist(root: &Path, state: &DiskState) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(state).map_err(std::io::Error::other)?;
    if bytes.len() as u64 > MAX_QUEUE_BYTES {
        return Err(std::io::Error::other(
            "transfer queue storage limit exceeded",
        ));
    }
    std::fs::create_dir_all(root)?;
    let temp = root.join("jobs.json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temp)?;
    use std::io::Write;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(temp, root.join("jobs.json"))
}

pub(super) fn load(root: &Path) -> std::io::Result<DiskState> {
    let path = root.join("jobs.json");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_QUEUE_BYTES {
            return Err(std::io::Error::other(
                "transfer queue file exceeds storage limit",
            ));
        }
    }
    let bytes = match std::fs::read(path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DiskState {
                jobs: vec![],
                entries: HashMap::new(),
            })
        }
        Err(e) => return Err(e),
    };
    let mut state: DiskState = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
    state.jobs.truncate(MAX_JOBS);
    Ok(state)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use uuid::Uuid;

    use crate::model::{Entry, EntryKind};

    use super::*;

    #[test]
    fn oversized_job_store_write_fails_without_publishing_file() {
        let root = std::env::temp_dir().join(format!("peercarry-job-limit-{}", Uuid::new_v4()));
        let entry = Entry {
            id: "oversized".into(),
            kind: EntryKind::Text,
            origin: crate::model::Origin {
                host: "test".into(),
                node_id: "test".into(),
                addr: String::new(),
                os: String::new(),
            },
            created_at: Utc::now(),
            text: Some("x".repeat(MAX_QUEUE_BYTES as usize)),
            blob: None,
            thumb: None,
            files: None,
            preview: String::new(),
            pinned: false,
            size: MAX_QUEUE_BYTES,
            holder: None,
        };
        let state = DiskState {
            jobs: Vec::new(),
            entries: HashMap::from([("task".into(), entry)]),
        };
        assert!(persist(&root, &state).is_err());
        assert!(!root.join("jobs.json").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
