//! Local-first notebook replication over the authenticated Tailscale peer mesh.

mod clock;
mod http;
mod model;
#[cfg(test)]
mod tests;
mod worker;

pub(crate) use clock::{
    choose_primary, cursor_for, initial_version, item_from_content, materialize_heads,
    merge_version, metadata_from_heads, next_local_version, parse_cursor, resolve_version,
    validate_version,
};
pub(crate) use http::{local_router, network_router};
pub(crate) use model::{
    NoteSyncMetadata, NotebookSnapshot, PeerProgress, PeerSyncState, PersistedSyncState,
    SyncSettings, SyncVersion, MAX_SYNC_CONTENT_BYTES, MAX_SYNC_PEERS, MAX_SYNC_PERSISTED_BYTES,
};
pub(crate) use worker::run_worker;
