//! Notebook replication data models, limits, and peer sync progress state.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::notebook::{NotebookItem, NotebookKind, NotebookTask};

pub(crate) const SYNC_PROTOCOL: u8 = 1;
pub(crate) const MAX_SYNC_PEERS: usize = 16;
pub(crate) const MAX_CLOCK_REPLICAS: usize = 64;
pub(crate) const MAX_SYNC_HEADS: usize = 16;
pub(crate) const MAX_SYNC_VERSION_BYTES: usize = 320 * 1024;
pub(crate) const MAX_SYNC_CONTENT_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_SYNC_PERSISTED_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_SYNC_PAGE_ITEMS: usize = 16;
pub(crate) const MAX_SYNC_PAGE_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_SYNC_PAGES_PER_RUN: usize = 32;

pub(super) const MAX_TITLE_CHARS: usize = 200;
pub(super) const MAX_TASK_TEXT_BYTES: usize = 4_096;
pub(super) const MAX_TASKS: usize = 500;
pub(super) const MAX_NOTE_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncContent {
    pub id: String,
    pub kind: NotebookKind,
    pub title: String,
    pub markdown: String,
    pub tasks: Vec<NotebookTask>,
    pub pinned: bool,
    pub trashed: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncVersion {
    pub version_id: String,
    pub clock: BTreeMap<String, u64>,
    pub author_replica_id: String,
    pub content: SyncContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredSyncHead {
    pub version_id: String,
    pub clock: BTreeMap<String, u64>,
    pub author_replica_id: String,
    /// The selected display head is stored by reference to the visible note.
    /// Other concurrent heads keep their complete content here.
    pub content: Option<SyncContent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NoteSyncMetadata {
    pub primary_version_id: String,
    pub heads: BTreeMap<String, StoredSyncHead>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncSettings {
    pub enabled: bool,
    pub peer_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PeerSyncState {
    Disabled,
    Offline,
    Checking,
    Checked,
    Pending,
    Unsupported,
    Denied,
    Error,
    QuotaExceeded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PeerProgress {
    pub cursor: Option<String>,
    pub state: PeerSyncState,
    pub last_success_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub failures: u8,
    pub retry_after: Option<DateTime<Utc>>,
    pub host: Option<String>,
}

impl Default for PeerProgress {
    fn default() -> Self {
        Self {
            cursor: None,
            state: PeerSyncState::Offline,
            last_success_at: None,
            error: None,
            failures: 0,
            retry_after: None,
            host: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PersistedSyncState {
    pub replica_id: String,
    #[serde(default)]
    pub settings_generation: u64,
    pub settings: SyncSettings,
    pub peers: BTreeMap<String, PeerProgress>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncFeedResponse {
    pub(super) protocol: u8,
    pub(super) items: Vec<SyncFeedItem>,
    pub(super) next_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncFeedItem {
    pub(super) note_id: String,
    pub(super) versions: Vec<SyncVersion>,
}

#[derive(Debug, Clone)]
pub(super) struct DiscoveredPeer {
    pub(super) node_id: String,
    pub(super) host: String,
    pub(super) online: bool,
    pub(super) ipv4: Option<Ipv4Addr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotebookSnapshot {
    pub item: NotebookItem,
    pub version_id: String,
    /// Number of non-primary branches retained for explicit resolution.
    pub conflict_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClockOrder {
    Before,
    Equal,
    After,
    Concurrent,
}
