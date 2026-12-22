//! Local notebook item persistence, snapshots, and explicit clipboard publishing in redb.

use redb::ReadableTable;

use crate::error::{Error, Result};
use crate::model::Entry;
use crate::notebook::NotebookItem;
use crate::notebook_sync::{self, NotebookSnapshot, SyncVersion};

use super::notebook_sync::{
    check_notebook_sync_quotas, read_note_sync_metadata, read_sync_global, sync_note_key,
    SYNC_GLOBAL_KEY,
};
use super::{Store, ENTRIES, NOTEBOOKS, NOTEBOOK_SYNC};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotebookWriteOutcome {
    Stored,
    NotFound,
    Conflict {
        current_revision: u64,
    },
    SyncConflict {
        current_revision: u64,
        conflict_count: usize,
    },
    QuotaExceeded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotebookPublishOutcome {
    Published { entry_id: String },
    NotFound,
    Trashed,
    Conflict { current_revision: u64 },
}

impl Store {
    #[cfg(test)]
    pub(crate) fn get_notebook_raw(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let db = self.db.lock().map_err(|e| Error::Storage(e.to_string()))?;
        let txn = db.begin_read()?;
        let table = txn.open_table(NOTEBOOKS)?;
        Ok(table.get(id)?.map(|guard| guard.value().to_vec()))
    }

    /// Store one notebook record with revision CAS and quota checks in the
    /// same redb write transaction. `expected_revision=None` means create.
    #[cfg(test)]
    pub(crate) fn save_notebook_raw(
        &self,
        id: &str,
        value: &[u8],
        expected_revision: Option<u64>,
        max_items: usize,
        max_total_bytes: usize,
    ) -> Result<NotebookWriteOutcome> {
        let db = self.db.lock().map_err(|e| Error::Storage(e.to_string()))?;
        let txn = db.begin_write()?;
        let outcome = {
            let mut table = txn.open_table(NOTEBOOKS)?;
            let existing = table.get(id)?.map(|guard| guard.value().to_vec());
            match (&existing, expected_revision) {
                (Some(bytes), None) => {
                    return Ok(NotebookWriteOutcome::Conflict {
                        current_revision: notebook_revision(bytes)?,
                    });
                }
                (None, Some(_)) => return Ok(NotebookWriteOutcome::NotFound),
                (Some(bytes), Some(expected)) => {
                    let current_revision = notebook_revision(bytes)?;
                    if current_revision != expected {
                        return Ok(NotebookWriteOutcome::Conflict { current_revision });
                    }
                }
                (None, None) => {}
            }

            let mut count = 0usize;
            let mut total_bytes = 0usize;
            for item in table.iter()? {
                let (_, value) = item?;
                count = count.saturating_add(1);
                total_bytes = total_bytes.saturating_add(value.value().len());
            }
            let new_count = count.saturating_add(usize::from(existing.is_none()));
            let replaced_bytes = existing.as_ref().map_or(0, Vec::len);
            let new_total_bytes = total_bytes
                .saturating_sub(replaced_bytes)
                .saturating_add(value.len());
            if new_count > max_items || new_total_bytes > max_total_bytes {
                return Ok(NotebookWriteOutcome::QuotaExceeded);
            }

            table.insert(id, value)?;
            NotebookWriteOutcome::Stored
        };
        if outcome == NotebookWriteOutcome::Stored {
            txn.commit()?;
        }
        Ok(outcome)
    }

    /// CAS-check a notebook snapshot and insert its explicitly published text
    /// entry atomically. The caller builds the entry from the stored snapshot.
    pub(crate) fn publish_notebook_entry<F>(
        &self,
        id: &str,
        expected_revision: u64,
        build_entry: F,
    ) -> Result<NotebookPublishOutcome>
    where
        F: FnOnce(&[u8]) -> Result<Entry>,
    {
        let db = self.db.lock().map_err(|e| Error::Storage(e.to_string()))?;
        let txn = db.begin_write()?;
        let notebook = {
            let table = txn.open_table(NOTEBOOKS)?;
            let Some(guard) = table.get(id)? else {
                return Ok(NotebookPublishOutcome::NotFound);
            };
            guard.value().to_vec()
        };
        let current_revision = notebook_revision(&notebook)?;
        if current_revision != expected_revision {
            return Ok(NotebookPublishOutcome::Conflict { current_revision });
        }
        if notebook_trashed(&notebook)? {
            return Ok(NotebookPublishOutcome::Trashed);
        }

        let entry = build_entry(&notebook)?;
        let entry_id = entry.id.clone();
        let entry_bytes = serde_json::to_vec(&entry)?;
        {
            let mut entries = txn.open_table(ENTRIES)?;
            entries.insert(entry.id.as_str(), entry_bytes.as_slice())?;
        }
        txn.commit()?;
        Ok(NotebookPublishOutcome::Published { entry_id })
    }

    pub(crate) fn get_notebook_snapshot(&self, id: &str) -> Result<Option<NotebookSnapshot>> {
        let db = self.db.lock().map_err(|e| Error::Storage(e.to_string()))?;
        let txn = db.begin_read()?;
        let notes = txn.open_table(NOTEBOOKS)?;
        let Some(bytes) = notes.get(id)? else {
            return Ok(None);
        };
        let item: NotebookItem = serde_json::from_slice(bytes.value())?;
        if item.id != id {
            return Err(Error::Storage("invalid notebook key".into()));
        }
        let sync = txn.open_table(NOTEBOOK_SYNC)?;
        let metadata = read_note_sync_metadata(&sync, id)?
            .ok_or_else(|| Error::Storage("missing notebook sync metadata".into()))?;
        let heads = notebook_sync::materialize_heads(&item, &metadata)?;
        Ok(Some(snapshot_from_heads(item, heads)?))
    }

    pub(crate) fn list_notebook_snapshots(&self) -> Result<Vec<NotebookSnapshot>> {
        let db = self.db.lock().map_err(|e| Error::Storage(e.to_string()))?;
        let txn = db.begin_read()?;
        let rows = {
            let notes = txn.open_table(NOTEBOOKS)?;
            let mut rows = Vec::new();
            for entry in notes.iter()? {
                let (key, value) = entry?;
                rows.push((key.value().to_owned(), value.value().to_vec()));
            }
            rows
        };
        let sync = txn.open_table(NOTEBOOK_SYNC)?;
        let mut snapshots = Vec::with_capacity(rows.len());
        for (id, bytes) in rows {
            let item: NotebookItem = serde_json::from_slice(&bytes)?;
            if item.id != id {
                return Err(Error::Storage("invalid notebook key".into()));
            }
            let metadata = read_note_sync_metadata(&sync, &id)?
                .ok_or_else(|| Error::Storage("missing notebook sync metadata".into()))?;
            let heads = notebook_sync::materialize_heads(&item, &metadata)?;
            snapshots.push(snapshot_from_heads(item, heads)?);
        }
        Ok(snapshots)
    }

    pub(crate) fn create_notebook_local(
        &self,
        item: &NotebookItem,
        max_items: usize,
        max_total_bytes: usize,
    ) -> Result<NotebookWriteOutcome> {
        self.save_notebook_local(item, None, max_items, max_total_bytes)
    }

    pub(crate) fn update_notebook_local(
        &self,
        item: &NotebookItem,
        expected_revision: u64,
        max_items: usize,
        max_total_bytes: usize,
    ) -> Result<NotebookWriteOutcome> {
        self.save_notebook_local(item, Some(expected_revision), max_items, max_total_bytes)
    }

    fn save_notebook_local(
        &self,
        item: &NotebookItem,
        expected_revision: Option<u64>,
        max_items: usize,
        max_total_bytes: usize,
    ) -> Result<NotebookWriteOutcome> {
        let note_bytes = serde_json::to_vec(item)?;
        if note_bytes.len() > 256 * 1024 {
            return Ok(NotebookWriteOutcome::QuotaExceeded);
        }
        let db = self.db.lock().map_err(|e| Error::Storage(e.to_string()))?;
        let txn = db.begin_write()?;
        let mut global;
        let current_bytes = {
            let sync = txn.open_table(NOTEBOOK_SYNC)?;
            global = read_sync_global(&sync)?;
            let notes = txn.open_table(NOTEBOOKS)?;
            let current = notes
                .get(item.id.as_str())?
                .map(|value| value.value().to_vec());
            current
        };
        let current = current_bytes
            .as_deref()
            .map(serde_json::from_slice::<NotebookItem>)
            .transpose()?;
        match (current.as_ref(), expected_revision) {
            (Some(existing), None) => {
                return Ok(NotebookWriteOutcome::Conflict {
                    current_revision: existing.revision,
                });
            }
            (None, Some(_)) => return Ok(NotebookWriteOutcome::NotFound),
            (Some(existing), Some(_)) => {
                let sync = txn.open_table(NOTEBOOK_SYNC)?;
                let metadata = read_note_sync_metadata(&sync, &item.id)?
                    .ok_or_else(|| Error::Storage("missing notebook sync metadata".into()))?;
                if metadata.heads.len() > 1 {
                    return Ok(NotebookWriteOutcome::SyncConflict {
                        current_revision: existing.revision,
                        conflict_count: metadata.heads.len() - 1,
                    });
                }
                if Some(existing.revision) != expected_revision {
                    return Ok(NotebookWriteOutcome::Conflict {
                        current_revision: existing.revision,
                    });
                }
                if item.kind != existing.kind || item.created_at != existing.created_at {
                    return Err(Error::Storage("invalid local notebook mutation".into()));
                }
            }
            (None, None) => {}
        }
        let next_version = if let Some(existing) = current.as_ref() {
            let sync = txn.open_table(NOTEBOOK_SYNC)?;
            let metadata = read_note_sync_metadata(&sync, &item.id)?
                .ok_or_else(|| Error::Storage("missing notebook sync metadata".into()))?;
            let existing_heads = notebook_sync::materialize_heads(existing, &metadata)?;
            let Some(head) = existing_heads.first() else {
                return Err(Error::Storage("missing notebook sync head".into()));
            };
            notebook_sync::next_local_version(item, &head.clock, &global.replica_id)?
        } else {
            notebook_sync::initial_version(item, &global.replica_id)?
        };
        let metadata = notebook_sync::metadata_from_heads(&[next_version])?;
        let metadata_bytes = serde_json::to_vec(&metadata)?;
        {
            let mut notes = txn.open_table(NOTEBOOKS)?;
            notes.insert(item.id.as_str(), note_bytes.as_slice())?;
        }
        {
            let mut sync = txn.open_table(NOTEBOOK_SYNC)?;
            let key = sync_note_key(&item.id);
            sync.insert(key.as_str(), metadata_bytes.as_slice())?;
            let selected_peer_ids = global.settings.peer_ids.clone();
            global
                .peers
                .retain(|node_id, _| selected_peer_ids.contains(node_id));
            let global_bytes = serde_json::to_vec(&global)?;
            sync.insert(SYNC_GLOBAL_KEY, global_bytes.as_slice())?;
        }
        check_notebook_sync_quotas(&txn, max_items, max_total_bytes)?;
        txn.commit()?;
        self.sync_notify.notify_one();
        Ok(NotebookWriteOutcome::Stored)
    }
}

fn notebook_revision(bytes: &[u8]) -> Result<u64> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    value
        .get("revision")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| Error::Storage("invalid notebook revision".into()))
}

fn notebook_trashed(bytes: &[u8]) -> Result<bool> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    value
        .get("trashed")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| Error::Storage("invalid notebook trash state".into()))
}

fn snapshot_from_heads(
    mut item: NotebookItem,
    heads: Vec<SyncVersion>,
) -> Result<NotebookSnapshot> {
    let primary = notebook_sync::choose_primary(&heads)
        .ok_or_else(|| Error::Storage("missing notebook sync head".into()))?;
    let version_id = primary.version_id.clone();
    let conflict_count = heads.len().saturating_sub(1);
    item.version_id = Some(version_id.clone());
    item.conflict_count = conflict_count;
    Ok(NotebookSnapshot {
        item,
        version_id,
        conflict_count,
    })
}

#[cfg(test)]
mod notebook_storage_tests {
    use super::*;
    use redb::Database;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use tokio::sync::Notify;

    fn isolated_root() -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/session-notebook-store")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn isolated_store_at(root: &Path) -> Store {
        std::fs::create_dir_all(root).unwrap();
        let db = Database::create(root.join("state.redb")).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(ENTRIES).unwrap();
        txn.open_table(NOTEBOOKS).unwrap();
        txn.open_table(NOTEBOOK_SYNC).unwrap();
        txn.commit().unwrap();
        let store = Store {
            db: Mutex::new(db),
            blobs_dir: root.join("blobs"),
            sync_notify: Arc::new(Notify::new()),
        };
        store.initialize_notebook_sync().unwrap();
        store
    }

    fn isolated_store() -> Store {
        isolated_store_at(&isolated_root())
    }

    #[test]
    fn notebook_cas_and_quotas_are_atomic() {
        let store = isolated_store();
        let first = br#"{"revision":1,"trashed":false}"#;
        assert_eq!(
            store.save_notebook_raw("one", first, None, 1, 128).unwrap(),
            NotebookWriteOutcome::Stored
        );
        assert_eq!(
            store.save_notebook_raw("two", first, None, 1, 128).unwrap(),
            NotebookWriteOutcome::QuotaExceeded
        );
        assert_eq!(
            store
                .save_notebook_raw("one", br#"{"revision":2,"trashed":false}"#, Some(0), 1, 128)
                .unwrap(),
            NotebookWriteOutcome::Conflict {
                current_revision: 1
            }
        );

        let oversized = serde_json::to_vec(&serde_json::json!({
            "revision": 2,
            "trashed": false,
            "body": "x".repeat(256),
        }))
        .unwrap();
        assert_eq!(
            store
                .save_notebook_raw("one", &oversized, Some(1), 1, 128)
                .unwrap(),
            NotebookWriteOutcome::QuotaExceeded
        );
        assert_eq!(
            store.get_notebook_raw("one").unwrap().as_deref(),
            Some(&first[..])
        );

        let next = br#"{"revision":2,"trashed":false}"#;
        assert_eq!(
            store
                .save_notebook_raw("one", next, Some(1), 1, 128)
                .unwrap(),
            NotebookWriteOutcome::Stored
        );
        assert_eq!(
            store.get_notebook_raw("one").unwrap().as_deref(),
            Some(&next[..])
        );
    }

    #[test]
    fn notebook_records_survive_reopening_the_database() {
        use crate::notebook::{NotebookItem, NotebookKind, NotebookTask};
        use chrono::Utc;

        let root = isolated_root();
        let item = NotebookItem {
            id: uuid::Uuid::new_v4().to_string(),
            kind: NotebookKind::Todo,
            title: "持久化检查".into(),
            markdown: String::new(),
            tasks: vec![NotebookTask {
                id: uuid::Uuid::new_v4().to_string(),
                text: "本机保存".into(),
                done: true,
            }],
            pinned: false,
            trashed: false,
            revision: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            version_id: None,
            conflict_count: 0,
        };
        let encoded = serde_json::to_vec(&item).unwrap();
        {
            let store = isolated_store_at(&root);
            assert_eq!(
                store
                    .save_notebook_raw(&item.id, &encoded, None, 1_000, 32 * 1024 * 1024)
                    .unwrap(),
                NotebookWriteOutcome::Stored
            );
        }

        let reopened = isolated_store_at(&root);
        let bytes = reopened.get_notebook_raw(&item.id).unwrap().unwrap();
        let persisted: NotebookItem = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(persisted, item);
    }
}
