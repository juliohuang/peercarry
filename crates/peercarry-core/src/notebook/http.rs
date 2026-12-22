//! Local-only HTTP CRUD and explicit clipboard publish handlers for notebook items.

use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::Error;
use crate::model::{Entry, EntryKind};
use crate::notebook_sync::NotebookSnapshot;
use crate::server::AppState;
use crate::store::{NotebookPublishOutcome, NotebookWriteOutcome};

use super::validation::{
    item_matches, parse_json, parse_path_id, publish_text, revision_conflict, storage_failure,
    summary, sync_conflict, validate_item, ApiError,
};
use super::{
    NotebookItem, NotebookKind, NotebookTask, MAX_NOTEBOOK_ITEMS, MAX_NOTEBOOK_TOTAL_BYTES,
    MAX_RECORD_BYTES, MAX_SUMMARY_ITEMS,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    kind: NotebookKind,
    #[serde(default)]
    title: String,
    #[serde(default)]
    markdown: String,
    #[serde(default)]
    tasks: Vec<NotebookTask>,
    #[serde(default)]
    pinned: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRequest {
    kind: NotebookKind,
    title: String,
    markdown: String,
    tasks: Vec<NotebookTask>,
    pinned: bool,
    expected_revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionRequest {
    expected_revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ListQuery {
    kind: Option<String>,
    q: Option<String>,
    trash: Option<bool>,
}

#[derive(Serialize)]
struct NotebookItemResponse<'a> {
    #[serde(flatten)]
    item: &'a NotebookItem,
    version_id: &'a str,
    conflict_count: usize,
}

pub(super) async fn list_items(
    State(state): State<AppState>,
    query: std::result::Result<Query<ListQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(_) => return ApiError::Invalid("invalid_query", "查询参数无效").into_response(),
    };
    let kind = match query.kind.as_deref() {
        None => None,
        Some("markdown") => Some(NotebookKind::Markdown),
        Some("todo") => Some(NotebookKind::Todo),
        Some(_) => return ApiError::Invalid("invalid_kind", "笔记类型无效").into_response(),
    };
    let trash = query.trash.unwrap_or(false);
    let query_text = query.q.unwrap_or_default().trim().to_lowercase();

    let records = match state.store.list_notebook_snapshots() {
        Ok(records) => records,
        Err(_) => return storage_failure(),
    };
    let mut summaries = Vec::with_capacity(records.len().min(MAX_SUMMARY_ITEMS));
    for snapshot in records {
        let item = &snapshot.item;
        if item.trashed != trash || kind.is_some_and(|kind| item.kind != kind) {
            continue;
        }
        if !query_text.is_empty() && !item_matches(item, &query_text) {
            continue;
        }
        summaries.push(summary(&snapshot));
    }
    summaries.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    summaries.truncate(MAX_SUMMARY_ITEMS);
    Json(serde_json::json!({ "items": summaries })).into_response()
}

pub(super) async fn create_item(State(state): State<AppState>, request: Request) -> Response {
    let request: CreateRequest = match parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    let now = Utc::now();
    let item = NotebookItem {
        id: Uuid::new_v4().to_string(),
        kind: request.kind,
        title: request.title,
        markdown: request.markdown,
        tasks: request.tasks,
        pinned: request.pinned,
        trashed: false,
        revision: 1,
        created_at: now,
        updated_at: now,
        version_id: None,
        conflict_count: 0,
    };
    if let Err(error) = validate_item(&item) {
        return error.into_response();
    }
    let _bytes = match serde_json::to_vec(&item) {
        Ok(bytes) if bytes.len() <= MAX_RECORD_BYTES => bytes,
        Ok(_) => {
            return ApiError::PayloadTooLarge("record_too_large", "笔记内容超过单条记录限制")
                .into_response()
        }
        Err(_) => return storage_failure(),
    };
    match state
        .store
        .create_notebook_local(&item, MAX_NOTEBOOK_ITEMS, MAX_NOTEBOOK_TOTAL_BYTES)
    {
        Ok(NotebookWriteOutcome::Stored) => match state.store.get_notebook_snapshot(&item.id) {
            Ok(Some(snapshot)) => snapshot_response(snapshot, StatusCode::CREATED),
            _ => storage_failure(),
        },
        Ok(NotebookWriteOutcome::Conflict { current_revision }) => ApiError::Conflict {
            error: "revision_conflict",
            message: "笔记版本冲突，请重新加载",
            current_revision: Some(current_revision),
        }
        .into_response(),
        Ok(NotebookWriteOutcome::SyncConflict {
            current_revision,
            conflict_count,
        }) => sync_conflict(current_revision, conflict_count),
        Ok(NotebookWriteOutcome::QuotaExceeded) => ApiError::QuotaExceeded.into_response(),
        Err(Error::TooLarge { .. }) => ApiError::QuotaExceeded.into_response(),
        Ok(NotebookWriteOutcome::NotFound) | Err(_) => storage_failure(),
    }
}

pub(super) async fn get_item(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, PathRejection>,
) -> Response {
    let id = match parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    match state.store.get_notebook_snapshot(&id) {
        Ok(Some(snapshot)) => snapshot_response(snapshot, StatusCode::OK),
        Ok(None) => ApiError::NotFound.into_response(),
        Err(_) => storage_failure(),
    }
}

pub(super) async fn update_item(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, PathRejection>,
    request: Request,
) -> Response {
    let id = match parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request: UpdateRequest = match parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    let snapshot = match state.store.get_notebook_snapshot(&id) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return ApiError::NotFound.into_response(),
        Err(_) => return storage_failure(),
    };
    if snapshot.conflict_count > 0 {
        return sync_conflict(snapshot.item.revision, snapshot.conflict_count);
    }
    let mut item = snapshot.item;
    if item.revision != request.expected_revision {
        return revision_conflict(item.revision);
    }
    if item.trashed {
        return ApiError::Conflict {
            error: "item_trashed",
            message: "回收站中的笔记不能编辑",
            current_revision: Some(item.revision),
        }
        .into_response();
    }
    if item.kind != request.kind {
        return ApiError::Invalid("kind_immutable", "笔记类型创建后不能更改").into_response();
    }
    let Some(next_revision) = item.revision.checked_add(1) else {
        return ApiError::Conflict {
            error: "revision_exhausted",
            message: "笔记版本号已达到上限",
            current_revision: Some(item.revision),
        }
        .into_response();
    };
    item.title = request.title;
    item.markdown = request.markdown;
    item.tasks = request.tasks;
    item.pinned = request.pinned;
    item.revision = next_revision;
    item.updated_at = Utc::now();
    if let Err(error) = validate_item(&item) {
        return error.into_response();
    }
    save_updated_item(&state, &item, request.expected_revision)
}

pub(super) async fn trash_item(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, PathRejection>,
    request: Request,
) -> Response {
    let id = match parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request: RevisionRequest = match parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    let snapshot = match state.store.get_notebook_snapshot(&id) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return ApiError::NotFound.into_response(),
        Err(_) => return storage_failure(),
    };
    if snapshot.conflict_count > 0 {
        return sync_conflict(snapshot.item.revision, snapshot.conflict_count);
    }
    let mut item = snapshot.item;
    if item.revision != request.expected_revision {
        return revision_conflict(item.revision);
    }
    if item.trashed {
        return ApiError::Conflict {
            error: "already_trashed",
            message: "笔记已在回收站中",
            current_revision: Some(item.revision),
        }
        .into_response();
    }
    let Some(next_revision) = item.revision.checked_add(1) else {
        return ApiError::Conflict {
            error: "revision_exhausted",
            message: "笔记版本号已达到上限",
            current_revision: Some(item.revision),
        }
        .into_response();
    };
    item.trashed = true;
    item.revision = next_revision;
    item.updated_at = Utc::now();
    save_updated_item(&state, &item, request.expected_revision)
}

pub(super) async fn restore_item(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, PathRejection>,
    request: Request,
) -> Response {
    let id = match parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request: RevisionRequest = match parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    let snapshot = match state.store.get_notebook_snapshot(&id) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return ApiError::NotFound.into_response(),
        Err(_) => return storage_failure(),
    };
    if snapshot.conflict_count > 0 {
        return sync_conflict(snapshot.item.revision, snapshot.conflict_count);
    }
    let mut item = snapshot.item;
    if item.revision != request.expected_revision {
        return revision_conflict(item.revision);
    }
    if !item.trashed {
        return ApiError::Conflict {
            error: "not_trashed",
            message: "笔记不在回收站中",
            current_revision: Some(item.revision),
        }
        .into_response();
    }
    let Some(next_revision) = item.revision.checked_add(1) else {
        return ApiError::Conflict {
            error: "revision_exhausted",
            message: "笔记版本号已达到上限",
            current_revision: Some(item.revision),
        }
        .into_response();
    };
    item.trashed = false;
    item.revision = next_revision;
    item.updated_at = Utc::now();
    save_updated_item(&state, &item, request.expected_revision)
}

pub(super) async fn publish_item(
    State(state): State<AppState>,
    path: std::result::Result<AxumPath<String>, PathRejection>,
    request: Request,
) -> Response {
    let id = match parse_path_id(path) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request: RevisionRequest = match parse_json(request).await {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    let origin = state.origin.clone();
    let max_transfer_bytes = state.config.limits.max_transfer_bytes;
    match state
        .store
        .publish_notebook_entry(&id, request.expected_revision, |bytes| {
            let item: NotebookItem = serde_json::from_slice(bytes)
                .map_err(|_| Error::Storage("invalid notebook record".into()))?;
            if item.id != id {
                return Err(Error::Storage("invalid notebook key".into()));
            }
            let text = publish_text(&item);
            if text.len() as u64 > max_transfer_bytes {
                return Err(Error::TooLarge {
                    size: text.len() as u64,
                    limit: max_transfer_bytes,
                });
            }
            let mut entry = Entry {
                id: Uuid::new_v4().to_string(),
                kind: EntryKind::Text,
                origin: origin.clone(),
                created_at: Utc::now(),
                text: Some(text),
                blob: None,
                thumb: None,
                files: None,
                preview: String::new(),
                pinned: false,
                size: 0,
                holder: None,
            };
            entry.size = entry.text.as_ref().map_or(0, |text| text.len() as u64);
            entry.preview = entry.build_preview();
            Ok(entry)
        }) {
        Ok(NotebookPublishOutcome::Published { entry_id }) => {
            // The normal clipboard-history cap still applies. Notebook rows
            // live in a different table and are not affected by this prune.
            if state
                .store
                .prune(state.config.storage.history_limit)
                .is_err()
            {
                tracing::warn!("notebook publish history prune failed");
            }
            Json(serde_json::json!({ "entry_id": entry_id })).into_response()
        }
        Ok(NotebookPublishOutcome::NotFound) => ApiError::NotFound.into_response(),
        Ok(NotebookPublishOutcome::Trashed) => ApiError::Conflict {
            error: "item_trashed",
            message: "回收站中的笔记不能发布",
            current_revision: Some(request.expected_revision),
        }
        .into_response(),
        Ok(NotebookPublishOutcome::Conflict { current_revision }) => {
            revision_conflict(current_revision)
        }
        Err(Error::TooLarge { .. }) => {
            ApiError::PayloadTooLarge("entry_too_large", "发布内容超过本机传输限制").into_response()
        }
        Err(_) => storage_failure(),
    }
}

fn save_updated_item(state: &AppState, item: &NotebookItem, expected_revision: u64) -> Response {
    let _bytes = match serde_json::to_vec(item) {
        Ok(bytes) if bytes.len() <= MAX_RECORD_BYTES => bytes,
        Ok(_) => {
            return ApiError::PayloadTooLarge("record_too_large", "笔记内容超过单条记录限制")
                .into_response()
        }
        Err(_) => return storage_failure(),
    };
    match state.store.update_notebook_local(
        item,
        expected_revision,
        MAX_NOTEBOOK_ITEMS,
        MAX_NOTEBOOK_TOTAL_BYTES,
    ) {
        Ok(NotebookWriteOutcome::Stored) => match state.store.get_notebook_snapshot(&item.id) {
            Ok(Some(snapshot)) => snapshot_response(snapshot, StatusCode::OK),
            _ => storage_failure(),
        },
        Ok(NotebookWriteOutcome::NotFound) => ApiError::NotFound.into_response(),
        Ok(NotebookWriteOutcome::Conflict { current_revision }) => {
            revision_conflict(current_revision)
        }
        Ok(NotebookWriteOutcome::SyncConflict {
            current_revision,
            conflict_count,
        }) => sync_conflict(current_revision, conflict_count),
        Ok(NotebookWriteOutcome::QuotaExceeded) => ApiError::QuotaExceeded.into_response(),
        Err(Error::TooLarge { .. }) => ApiError::QuotaExceeded.into_response(),
        Err(_) => storage_failure(),
    }
}

fn snapshot_response(snapshot: NotebookSnapshot, status: StatusCode) -> Response {
    let body = NotebookItemResponse {
        item: &snapshot.item,
        version_id: &snapshot.version_id,
        conflict_count: snapshot.conflict_count,
    };
    (status, Json(body)).into_response()
}
