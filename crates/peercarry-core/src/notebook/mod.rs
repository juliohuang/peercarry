//! Local-only Markdown notes and Todo lists, separate from clipboard history.

mod http;
mod validation;

use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::server::AppState;

pub(crate) use validation::{parse_json, parse_path_id, ApiError};

pub(super) const MAX_REQUEST_BYTES: usize = 512 * 1024;
pub(crate) const MAX_RECORD_BYTES: usize = 256 * 1024;
pub(crate) const MAX_NOTEBOOK_ITEMS: usize = 1_000;
pub(crate) const MAX_NOTEBOOK_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_TITLE_CHARS: usize = 200;
pub(super) const MAX_TASK_TEXT_BYTES: usize = 4_096;
pub(super) const MAX_TASKS: usize = 500;
pub(super) const MAX_SUMMARY_ITEMS: usize = 1_000;
pub(super) const MAX_PREVIEW_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotebookKind {
    Markdown,
    Todo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotebookTask {
    pub id: String,
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotebookItem {
    pub id: String,
    pub kind: NotebookKind,
    pub title: String,
    pub markdown: String,
    pub tasks: Vec<NotebookTask>,
    pub pinned: bool,
    pub trashed: bool,
    pub revision: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Response-only sync metadata; the durable causal graph is in its own
    /// redb table and these fields are never accepted in write requests.
    #[serde(skip)]
    pub(crate) version_id: Option<String>,
    #[serde(skip)]
    pub(crate) conflict_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotebookSummary {
    pub id: String,
    pub kind: NotebookKind,
    pub title: String,
    pub preview: String,
    pub pinned: bool,
    pub trashed: bool,
    pub revision: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub task_count: usize,
    pub completed_count: usize,
    pub version_id: String,
    pub conflict_count: usize,
}

/// Routes and assets for the desktop notebook UI. The caller supplies AppState
/// through the shared server router so all writes use the existing Store.
pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/notebook",
            get(http::list_items).post(http::create_item),
        )
        .route(
            "/v1/notebook/{id}",
            get(http::get_item)
                .put(http::update_item)
                .delete(http::trash_item),
        )
        .route("/v1/notebook/{id}/restore", post(http::restore_item))
        .route("/v1/notebook/{id}/publish", post(http::publish_item))
        .route("/assets/notebook.js", get(notebook_script))
        .route("/assets/notebook.css", get(notebook_style))
        .layer(middleware::from_fn(notebook_gate))
        .layer(middleware::from_fn(no_store))
}

pub(crate) async fn notebook_gate(request: Request, next: Next) -> Response {
    if crate::server::trusted_desktop_request(&request) {
        next.run(request).await
    } else {
        (
            StatusCode::FORBIDDEN,
            "notebook is available only to the local desktop",
        )
            .into_response()
    }
}

pub(crate) async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn notebook_script() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        concat!(
            include_str!("../../notebook/markdown.js"),
            "\n",
            include_str!("../../notebook/sync.js"),
            "\n",
            include_str!("../../notebook/conflicts.js"),
            "\n",
            include_str!("../../notebook/clipboard.js"),
            "\n",
            include_str!("../../notebook/editor.js"),
            "\n",
            include_str!("../../notebook.js"),
        ),
    )
}

async fn notebook_style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../notebook.css"),
    )
}
