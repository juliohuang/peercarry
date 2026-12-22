//! Request parsing, item validation, summary formatting, and API error responses.

use std::collections::HashSet;

use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path as AxumPath, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;

use crate::notebook_sync::NotebookSnapshot;

use super::{
    NotebookItem, NotebookKind, NotebookSummary, MAX_PREVIEW_CHARS, MAX_REQUEST_BYTES, MAX_TASKS,
    MAX_TASK_TEXT_BYTES, MAX_TITLE_CHARS,
};

#[derive(Serialize)]
struct ErrorBody {
    error: &'static str,
    message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_revision: Option<u64>,
}

pub(crate) enum ApiError {
    Invalid(&'static str, &'static str),
    PayloadTooLarge(&'static str, &'static str),
    NotFound,
    Conflict {
        error: &'static str,
        message: &'static str,
        current_revision: Option<u64>,
    },
    QuotaExceeded,
    Storage,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, error, message, current_revision) = match self {
            Self::Invalid(error, message) => (StatusCode::BAD_REQUEST, error, message, None),
            Self::PayloadTooLarge(error, message) => {
                (StatusCode::PAYLOAD_TOO_LARGE, error, message, None)
            }
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found", "笔记不存在", None),
            Self::Conflict {
                error,
                message,
                current_revision,
            } => (StatusCode::CONFLICT, error, message, current_revision),
            Self::QuotaExceeded => (
                StatusCode::CONFLICT,
                "quota_exceeded",
                "笔记空间已满，请整理后重试",
                None,
            ),
            Self::Storage => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                "本机存储失败",
                None,
            ),
        };
        (
            status,
            Json(ErrorBody {
                error,
                message,
                current_revision,
            }),
        )
            .into_response()
    }
}

pub(crate) fn parse_path_id(
    path: std::result::Result<AxumPath<String>, PathRejection>,
) -> std::result::Result<String, ApiError> {
    let AxumPath(id) = path.map_err(|_| ApiError::Invalid("invalid_id", "笔记编号无效"))?;
    Uuid::parse_str(&id)
        .map(|uuid| uuid.hyphenated().to_string())
        .map_err(|_| ApiError::Invalid("invalid_id", "笔记编号无效"))
}

pub(crate) async fn parse_json<T: DeserializeOwned>(
    request: Request,
) -> std::result::Result<T, ApiError> {
    let bytes = to_bytes(request.into_body(), MAX_REQUEST_BYTES)
        .await
        .map_err(|error| {
            if error.to_string().contains("length limit exceeded") {
                ApiError::PayloadTooLarge("request_too_large", "请求超过大小限制")
            } else {
                ApiError::Invalid("invalid_request", "请求格式无效")
            }
        })?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(ApiError::PayloadTooLarge(
            "request_too_large",
            "请求超过大小限制",
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| ApiError::Invalid("invalid_request", "请求格式无效"))
}

pub(super) fn validate_item(item: &NotebookItem) -> std::result::Result<(), ApiError> {
    if item.title.chars().count() > MAX_TITLE_CHARS {
        return Err(ApiError::Invalid("title_too_long", "标题最多 200 个字符"));
    }
    match item.kind {
        NotebookKind::Markdown if !item.tasks.is_empty() => {
            return Err(ApiError::Invalid(
                "invalid_kind_fields",
                "Markdown 笔记不能包含 Todo 项",
            ));
        }
        NotebookKind::Todo if !item.markdown.is_empty() => {
            return Err(ApiError::Invalid(
                "invalid_kind_fields",
                "Todo 清单不能包含 Markdown 正文",
            ));
        }
        _ => {}
    }
    if item.tasks.len() > MAX_TASKS {
        return Err(ApiError::Invalid("too_many_tasks", "Todo 项最多 500 条"));
    }
    let mut ids = HashSet::with_capacity(item.tasks.len());
    for task in &item.tasks {
        if task.text.len() > MAX_TASK_TEXT_BYTES {
            return Err(ApiError::Invalid(
                "task_text_too_long",
                "单项任务文本最多 4096 字节",
            ));
        }
        let id = Uuid::parse_str(&task.id)
            .map_err(|_| ApiError::Invalid("invalid_task_id", "任务编号必须是 UUID"))?;
        if !ids.insert(id) {
            return Err(ApiError::Invalid("duplicate_task_id", "任务编号不能重复"));
        }
    }
    Ok(())
}

pub(super) fn item_matches(item: &NotebookItem, query: &str) -> bool {
    item.title.to_lowercase().contains(query)
        || item.markdown.to_lowercase().contains(query)
        || item
            .tasks
            .iter()
            .any(|task| task.text.to_lowercase().contains(query))
}

pub(super) fn summary(snapshot: &NotebookSnapshot) -> NotebookSummary {
    let item = &snapshot.item;
    let preview_source = match item.kind {
        NotebookKind::Markdown => item.markdown.as_str(),
        NotebookKind::Todo => "",
    };
    let preview_source = if preview_source.is_empty() {
        item.tasks
            .iter()
            .map(|task| task.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        preview_source.to_owned()
    };
    let flat = preview_source
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    NotebookSummary {
        id: item.id.clone(),
        kind: item.kind,
        title: item.title.clone(),
        preview: flat.chars().take(MAX_PREVIEW_CHARS).collect(),
        pinned: item.pinned,
        trashed: item.trashed,
        revision: item.revision,
        created_at: item.created_at,
        updated_at: item.updated_at,
        task_count: item.tasks.len(),
        completed_count: item.tasks.iter().filter(|task| task.done).count(),
        version_id: snapshot.version_id.clone(),
        conflict_count: snapshot.conflict_count,
    }
}

pub(crate) fn sync_conflict(current_revision: u64, conflict_count: usize) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": "sync_conflict",
            "message": "笔记存在并发版本，请先选择要保留的版本",
            "current_revision": current_revision,
            "conflict_count": conflict_count,
        })),
    )
        .into_response()
}

pub(super) fn publish_text(item: &NotebookItem) -> String {
    let title = if item.title.is_empty() {
        String::new()
    } else {
        format!("# {}\n\n", item.title)
    };
    match item.kind {
        NotebookKind::Markdown => format!("{title}{}", item.markdown),
        NotebookKind::Todo => {
            let tasks = item
                .tasks
                .iter()
                .map(|task| {
                    let state = if task.done { "x" } else { " " };
                    let text = task.text.replace(['\r', '\n'], " ");
                    format!("- [{state}] {text}")
                })
                .collect::<Vec<_>>()
                .join("\n");
            if tasks.is_empty() {
                title.trim_end().to_owned()
            } else {
                format!("{title}{tasks}")
            }
        }
    }
}

pub(super) fn revision_conflict(current_revision: u64) -> Response {
    ApiError::Conflict {
        error: "revision_conflict",
        message: "笔记版本冲突，请重新加载",
        current_revision: Some(current_revision),
    }
    .into_response()
}

pub(crate) fn storage_failure() -> Response {
    tracing::error!("notebook storage operation failed");
    ApiError::Storage.into_response()
}
