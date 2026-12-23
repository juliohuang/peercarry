//! Bounded, persistent user initiated transfer queue.

mod http;
mod storage;
mod worker;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    middleware,
    routing::{get, post},
    Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    model::{Entry, EntryKind},
    paths,
    server::AppState,
};

pub(super) const MAX_JOBS: usize = 128;
pub(super) const MAX_QUEUE_BYTES: u64 = 16 * 1024 * 1024;
pub(super) const DEFAULT_TTL: u64 = 86_400;
pub(super) const MIN_TTL: u64 = 60;
pub(super) const MAX_TTL: u64 = 7 * 86_400;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Send,
    Download,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    WaitingForPeer,
    Paused,
    Completed,
    Failed,
    Cancelled,
    Expired,
}

impl JobStatus {
    pub(super) fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Expired
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResult {
    pub index: usize,
    pub name: String,
    pub status: String,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferJob {
    pub id: String,
    pub operation: Operation,
    pub entry_id: String,
    pub node_id: Option<String>,
    pub target_name: Option<String>,
    pub entry_kind: EntryKind,
    pub status: JobStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub files: Vec<FileResult>,
    #[serde(skip)]
    pub entry: Option<Entry>,
    #[serde(default)]
    pub retry_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub generation: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct DiskState {
    pub(super) jobs: Vec<TransferJob>,
    pub(super) entries: HashMap<String, Entry>,
}

#[derive(Clone)]
pub(super) struct Service {
    pub(super) app: AppState,
    pub(super) root: PathBuf,
    pub(super) state: Arc<Mutex<DiskState>>,
    pub(super) cancels: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pub(super) recovery_error: Option<String>,
    pub(super) storage_error: Arc<Mutex<Option<String>>>,
}

pub fn router(app: AppState) -> Router<AppState> {
    let root = app
        .config
        .storage
        .data_dir
        .clone()
        .unwrap_or_else(paths::data_dir)
        .join("transfer-jobs");
    router_with_dir(app, root)
}

/// Explicit storage-root variant for isolated tests and embedding.
pub fn router_with_dir(app: AppState, root: PathBuf) -> Router<AppState> {
    let (disk, recovery_error) = match storage::load(&root) {
        Ok(mut disk) => {
            for j in &mut disk.jobs {
                if j.status == JobStatus::Running {
                    j.status = if j.operation == Operation::Download {
                        JobStatus::Paused
                    } else {
                        JobStatus::Queued
                    };
                }
            }
            if let Err(e) = storage::persist(&root, &disk) {
                (disk, Some(format!("cannot persist recovered queue: {e}")))
            } else {
                (disk, None)
            }
        }
        Err(e) => {
            tracing::error!("transfer queue recovery failed: {e}");
            (
                DiskState {
                    jobs: vec![],
                    entries: HashMap::new(),
                },
                Some(e.to_string()),
            )
        }
    };
    let svc = Service {
        app,
        root,
        state: Arc::new(Mutex::new(disk)),
        cancels: Arc::new(Mutex::new(HashMap::new())),
        recovery_error,
        storage_error: Arc::new(Mutex::new(None)),
    };
    tokio::spawn(worker::worker(svc.clone()));
    Router::new()
        .route("/v1/transfers", get(http::list).post(http::create))
        .route("/v1/transfers/{id}", get(http::detail).delete(http::remove))
        .route("/v1/transfers/{id}/cancel", post(http::cancel))
        .route("/v1/transfers/{id}/retry", post(http::retry))
        .with_state(svc)
        .layer(middleware::from_fn(crate::ai_monitor::local_gate))
}

pub(super) fn snapshot(j: &TransferJob) -> TransferJob {
    let mut j = j.clone();
    j.entry = None;
    j
}

pub(super) fn storage_error(s: &Service) -> Option<String> {
    s.recovery_error
        .clone()
        .or_else(|| s.storage_error.lock().ok().and_then(|x| x.clone()))
}

pub(super) fn disable_storage(s: &Service, e: &std::io::Error) {
    if let Ok(mut state) = s.storage_error.lock() {
        *state = Some(e.to_string());
    }
}
