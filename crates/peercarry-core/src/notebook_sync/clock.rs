//! Pure vector-clock ordering, version hashing, conflict merging, and validation.

use std::collections::BTreeMap;

use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::notebook::{NotebookItem, NotebookKind};

use super::model::{
    ClockOrder, NoteSyncMetadata, StoredSyncHead, SyncContent, SyncVersion, MAX_CLOCK_REPLICAS,
    MAX_NOTE_BYTES, MAX_SYNC_HEADS, MAX_SYNC_VERSION_BYTES, MAX_TASKS, MAX_TASK_TEXT_BYTES,
    MAX_TITLE_CHARS, SYNC_PROTOCOL,
};

#[derive(Serialize)]
struct VersionDigest<'a> {
    protocol: u8,
    clock: &'a BTreeMap<String, u64>,
    author_replica_id: &'a str,
    content: &'a SyncContent,
}

pub(crate) fn content_from_item(item: &NotebookItem) -> SyncContent {
    SyncContent {
        id: item.id.clone(),
        kind: item.kind,
        title: item.title.clone(),
        markdown: item.markdown.clone(),
        tasks: item.tasks.clone(),
        pinned: item.pinned,
        trashed: item.trashed,
        created_at: item.created_at,
        updated_at: item.updated_at,
    }
}

pub(crate) fn item_from_content(content: &SyncContent, revision: u64) -> NotebookItem {
    NotebookItem {
        id: content.id.clone(),
        kind: content.kind,
        title: content.title.clone(),
        markdown: content.markdown.clone(),
        tasks: content.tasks.clone(),
        pinned: content.pinned,
        trashed: content.trashed,
        revision,
        created_at: content.created_at,
        updated_at: content.updated_at,
        version_id: None,
        conflict_count: 0,
    }
}

pub(crate) fn make_version(
    content: SyncContent,
    clock: BTreeMap<String, u64>,
    author_replica_id: String,
) -> crate::error::Result<SyncVersion> {
    validate_content(&content)?;
    validate_clock(&clock, &author_replica_id)?;
    let digest = VersionDigest {
        protocol: SYNC_PROTOCOL,
        clock: &clock,
        author_replica_id: &author_replica_id,
        content: &content,
    };
    let encoded = serde_json::to_vec(&digest)?;
    if encoded.len() > MAX_SYNC_VERSION_BYTES {
        return Err(crate::error::Error::TooLarge {
            size: encoded.len() as u64,
            limit: MAX_SYNC_VERSION_BYTES as u64,
        });
    }
    let version = SyncVersion {
        version_id: hex::encode(Sha256::digest(encoded)),
        clock,
        author_replica_id,
        content,
    };
    Ok(version)
}

pub(crate) fn initial_version(
    item: &NotebookItem,
    replica_id: &str,
) -> crate::error::Result<SyncVersion> {
    let clock = BTreeMap::from([(replica_id.to_owned(), 1)]);
    make_version(content_from_item(item), clock, replica_id.to_owned())
}

pub(crate) fn next_local_version(
    item: &NotebookItem,
    base: &BTreeMap<String, u64>,
    replica_id: &str,
) -> crate::error::Result<SyncVersion> {
    let mut clock = base.clone();
    increment_clock(&mut clock, replica_id)?;
    make_version(content_from_item(item), clock, replica_id.to_owned())
}

pub(crate) fn resolve_version(
    item_id: &str,
    heads: &[SyncVersion],
    version_id: &str,
    replica_id: &str,
    revision: u64,
) -> crate::error::Result<(NotebookItem, SyncVersion)> {
    let selected = heads
        .iter()
        .find(|version| version.version_id == version_id)
        .ok_or_else(invalid_sync_data)?;
    let mut item = item_from_content(&selected.content, revision);
    item.id = item_id.to_owned();
    let mut clock: BTreeMap<String, u64> = BTreeMap::new();
    for head in heads {
        validate_version(item_id, head)?;
        for (replica, counter) in &head.clock {
            clock
                .entry(replica.clone())
                .and_modify(|current| *current = (*current).max(*counter))
                .or_insert(*counter);
        }
    }
    increment_clock(&mut clock, replica_id)?;
    let version = make_version(content_from_item(&item), clock, replica_id.to_owned())?;
    Ok((item, version))
}

pub(crate) fn materialize_heads(
    item: &NotebookItem,
    metadata: &NoteSyncMetadata,
) -> crate::error::Result<Vec<SyncVersion>> {
    if metadata.heads.is_empty()
        || metadata.heads.len() > MAX_SYNC_HEADS
        || !metadata.heads.contains_key(&metadata.primary_version_id)
    {
        return Err(invalid_sync_data());
    }
    let visible_content = content_from_item(item);
    let mut versions = Vec::with_capacity(metadata.heads.len());
    for (version_id, stored) in &metadata.heads {
        if version_id != &stored.version_id {
            return Err(invalid_sync_data());
        }
        let content = match &stored.content {
            Some(content) => content.clone(),
            None if version_id == &metadata.primary_version_id => visible_content.clone(),
            None => return Err(invalid_sync_data()),
        };
        let version = SyncVersion {
            version_id: stored.version_id.clone(),
            clock: stored.clock.clone(),
            author_replica_id: stored.author_replica_id.clone(),
            content,
        };
        validate_version(&item.id, &version)?;
        versions.push(version);
    }
    let primary = versions
        .iter()
        .find(|version| version.version_id == metadata.primary_version_id)
        .ok_or_else(invalid_sync_data)?;
    if primary.content != visible_content
        || choose_primary(&versions).map(|version| version.version_id.as_str())
            != Some(metadata.primary_version_id.as_str())
    {
        return Err(invalid_sync_data());
    }
    Ok(versions)
}

pub(crate) fn metadata_from_heads(
    versions: &[SyncVersion],
) -> crate::error::Result<NoteSyncMetadata> {
    if versions.is_empty() || versions.len() > MAX_SYNC_HEADS {
        return Err(invalid_sync_data());
    }
    let primary = choose_primary(versions).ok_or_else(invalid_sync_data)?;
    let mut heads = BTreeMap::new();
    for version in versions {
        validate_version(&version.content.id, version)?;
        heads.insert(
            version.version_id.clone(),
            StoredSyncHead {
                version_id: version.version_id.clone(),
                clock: version.clock.clone(),
                author_replica_id: version.author_replica_id.clone(),
                content: (version.version_id != primary.version_id)
                    .then(|| version.content.clone()),
            },
        );
    }
    Ok(NoteSyncMetadata {
        primary_version_id: primary.version_id.clone(),
        heads,
    })
}

pub(crate) fn choose_primary(versions: &[SyncVersion]) -> Option<&SyncVersion> {
    versions
        .iter()
        .min_by_key(|version| (version.content.trashed, version.version_id.as_str()))
}

pub(crate) fn merge_version(
    note_id: &str,
    heads: &mut Vec<SyncVersion>,
    incoming: SyncVersion,
) -> crate::error::Result<bool> {
    validate_version(note_id, &incoming)?;
    if let Some(existing) = heads
        .iter()
        .find(|version| version.version_id == incoming.version_id)
    {
        if existing == &incoming {
            return Ok(false);
        }
        return Err(invalid_sync_data());
    }
    if heads
        .iter()
        .any(|existing| compare_clocks(&existing.clock, &incoming.clock) == ClockOrder::After)
    {
        return Ok(false);
    }
    heads.retain(|existing| compare_clocks(&incoming.clock, &existing.clock) != ClockOrder::After);
    if heads.len() >= MAX_SYNC_HEADS {
        return Err(crate::error::Error::TooLarge {
            size: (heads.len() + 1) as u64,
            limit: MAX_SYNC_HEADS as u64,
        });
    }
    heads.push(incoming);
    heads.sort_by(|left, right| left.version_id.cmp(&right.version_id));
    Ok(true)
}

pub(crate) fn increment_clock(
    clock: &mut BTreeMap<String, u64>,
    replica_id: &str,
) -> crate::error::Result<()> {
    if canonical_uuid(replica_id).as_deref() != Some(replica_id) {
        return Err(invalid_sync_data());
    }
    if !clock.contains_key(replica_id) && clock.len() >= MAX_CLOCK_REPLICAS {
        return Err(crate::error::Error::TooLarge {
            size: (clock.len() + 1) as u64,
            limit: MAX_CLOCK_REPLICAS as u64,
        });
    }
    let counter = clock.entry(replica_id.to_owned()).or_insert(0);
    *counter = counter.checked_add(1).ok_or_else(invalid_sync_data)?;
    Ok(())
}

pub(crate) fn validate_version(note_id: &str, version: &SyncVersion) -> crate::error::Result<()> {
    if canonical_uuid(note_id).as_deref() != Some(note_id)
        || version.content.id != note_id
        || !valid_sha256(&version.version_id)
    {
        return Err(invalid_sync_data());
    }
    validate_content(&version.content)?;
    validate_clock(&version.clock, &version.author_replica_id)?;
    let expected = make_version(
        version.content.clone(),
        version.clock.clone(),
        version.author_replica_id.clone(),
    )?;
    if expected.version_id != version.version_id {
        return Err(invalid_sync_data());
    }
    Ok(())
}

pub(crate) fn validate_content(content: &SyncContent) -> crate::error::Result<()> {
    if canonical_uuid(&content.id).as_deref() != Some(content.id.as_str())
        || content.title.chars().count() > MAX_TITLE_CHARS
        || content.tasks.len() > MAX_TASKS
        || (content.kind == NotebookKind::Markdown && !content.tasks.is_empty())
        || (content.kind == NotebookKind::Todo && !content.markdown.is_empty())
    {
        return Err(invalid_sync_data());
    }
    let mut task_ids = std::collections::HashSet::with_capacity(content.tasks.len());
    for task in &content.tasks {
        let Some(task_id) = canonical_uuid(&task.id) else {
            return Err(invalid_sync_data());
        };
        if task_id != task.id || task.text.len() > MAX_TASK_TEXT_BYTES || !task_ids.insert(task_id)
        {
            return Err(invalid_sync_data());
        }
    }
    let bytes = serde_json::to_vec(content)?;
    if bytes.len() > MAX_NOTE_BYTES {
        return Err(crate::error::Error::TooLarge {
            size: bytes.len() as u64,
            limit: MAX_NOTE_BYTES as u64,
        });
    }
    Ok(())
}

pub(crate) fn validate_clock(
    clock: &BTreeMap<String, u64>,
    author_replica_id: &str,
) -> crate::error::Result<()> {
    if clock.is_empty()
        || clock.len() > MAX_CLOCK_REPLICAS
        || canonical_uuid(author_replica_id).as_deref() != Some(author_replica_id)
        || !clock.contains_key(author_replica_id)
    {
        return Err(invalid_sync_data());
    }
    for (replica_id, counter) in clock {
        if canonical_uuid(replica_id).as_deref() != Some(replica_id) || *counter == 0 {
            return Err(invalid_sync_data());
        }
    }
    Ok(())
}

pub(crate) fn compare_clocks(
    left: &BTreeMap<String, u64>,
    right: &BTreeMap<String, u64>,
) -> ClockOrder {
    let mut greater = false;
    let mut less = false;
    for key in left.keys().chain(right.keys()) {
        let left_count = left.get(key).copied().unwrap_or(0);
        let right_count = right.get(key).copied().unwrap_or(0);
        greater |= left_count > right_count;
        less |= left_count < right_count;
        if greater && less {
            return ClockOrder::Concurrent;
        }
    }
    match (greater, less) {
        (true, false) => ClockOrder::After,
        (false, true) => ClockOrder::Before,
        (false, false) => ClockOrder::Equal,
        (true, true) => ClockOrder::Concurrent,
    }
}

pub(crate) fn cursor_for(note_id: &str, version_id: &str) -> String {
    format!("{note_id}:{version_id}")
}

pub(crate) fn parse_cursor(cursor: &str) -> Option<(String, String)> {
    let (note_id, version_id) = cursor.split_once(':')?;
    if canonical_uuid(note_id).as_deref() != Some(note_id) || !valid_sha256(version_id) {
        return None;
    }
    Some((note_id.to_owned(), version_id.to_owned()))
}

fn canonical_uuid(value: &str) -> Option<String> {
    Uuid::parse_str(value)
        .ok()
        .map(|uuid| uuid.hyphenated().to_string())
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn invalid_sync_data() -> crate::error::Error {
    crate::error::Error::Storage("invalid notebook sync data".into())
}
