//! Local-only HTTP endpoints for creating, inspecting, cancelling, and retrying transfer jobs.

use std::time::Duration;

use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::model::EntryKind;

use super::{
    disable_storage, snapshot, storage, storage_error, FileResult, JobStatus, Operation, Service,
    TransferJob, DEFAULT_TTL, MAX_JOBS, MAX_TTL, MIN_TTL,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateRequest {
    operation: Operation,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    entry_id: Option<String>,
    #[serde(default)]
    expires_in_secs: Option<u64>,
}

fn storage_failed(s: &Service) -> Option<Response> {
    let error = storage_error(s);
    error.map(|e| {
        fail(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("transfer storage unavailable: {e}"),
        )
    })
}

fn fail<T: Into<String>>(status: StatusCode, message: T) -> Response {
    (status, Json(json!({"error":message.into()}))).into_response()
}

pub(super) async fn list(State(s): State<Service>) -> Response {
    if let Some(r) = storage_failed(&s) {
        return r;
    }
    match s.state.lock() {
        Ok(state) => Json(state.jobs.iter().map(snapshot).collect::<Vec<_>>()).into_response(),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "queue lock unavailable"),
    }
}

pub(super) async fn detail(State(s): State<Service>, AxumPath(id): AxumPath<String>) -> Response {
    if let Some(r) = storage_failed(&s) {
        return r;
    }
    match s.state.lock() {
        Ok(state) => state
            .jobs
            .iter()
            .find(|j| j.id == id)
            .map(|j| Json(snapshot(j)).into_response())
            .unwrap_or_else(|| fail(StatusCode::NOT_FOUND, "transfer not found")),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "queue lock unavailable"),
    }
}

pub(super) async fn create(State(s): State<Service>, Json(req): Json<CreateRequest>) -> Response {
    if let Some(r) = storage_failed(&s) {
        return r;
    }
    let ttl = req.expires_in_secs.unwrap_or(DEFAULT_TTL);
    if !(MIN_TTL..=MAX_TTL).contains(&ttl) {
        return fail(
            StatusCode::BAD_REQUEST,
            "expires_in_secs must be 60..604800",
        );
    }
    let mut discovered_target = None;
    let entry = match req.operation {
        Operation::Send => {
            if req.node_id.as_deref().is_none_or(str::is_empty) {
                return fail(StatusCode::BAD_REQUEST, "send requires node_id");
            }
            let discovered = match tokio::time::timeout(
                Duration::from_secs(12),
                crate::tailscale::peers(s.app.config.network.port),
            )
            .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => return fail(StatusCode::BAD_GATEWAY, e.to_string()),
                Err(_) => return fail(StatusCode::GATEWAY_TIMEOUT, "device discovery timeout"),
            };
            let mut matches = discovered
                .iter()
                .filter(|p| Some(p.node_id.as_str()) == req.node_id.as_deref());
            let Some(selected) = matches.next() else {
                return fail(
                    StatusCode::NOT_FOUND,
                    "node_id must exactly match one discovered device",
                );
            };
            if matches.next().is_some() {
                return fail(
                    StatusCode::NOT_FOUND,
                    "node_id must exactly match one discovered device",
                );
            }
            discovered_target = Some(selected.host.clone());
            if let Some(id) = req.entry_id.as_deref() {
                match s.app.engine.find(id).await {
                    Ok(Some(e)) => e,
                    Ok(None) => return fail(StatusCode::NOT_FOUND, "entry not found"),
                    Err(e) => return fail(StatusCode::BAD_GATEWAY, e.to_string()),
                }
            } else {
                match s.app.engine.capture().await {
                    Ok(c) => c.entry,
                    Err(e) => return fail(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()),
                }
            }
        }
        Operation::Download => {
            if req.node_id.is_some() {
                return fail(StatusCode::BAD_REQUEST, "download does not accept node_id");
            }
            let Some(id) = req.entry_id.as_deref() else {
                return fail(StatusCode::BAD_REQUEST, "download requires entry_id");
            };
            match s.app.engine.find(id).await {
                Ok(Some(e))
                    if e.kind == EntryKind::Files
                        && !e.origin.node_id.is_empty()
                        && e.origin.node_id != s.app.origin.node_id =>
                {
                    e
                }
                Ok(Some(e)) if e.kind == EntryKind::Files => {
                    return fail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "this file entry has no verifiable remote source; use the original file on this device",
                    )
                }
                Ok(Some(_)) => {
                    return fail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "entry is not a Files entry",
                    )
                }
                Ok(None) => return fail(StatusCode::NOT_FOUND, "entry not found"),
                Err(e) => return fail(StatusCode::BAD_GATEWAY, e.to_string()),
            }
        }
    };
    let now = Utc::now();
    let id = Uuid::new_v4().to_string();
    let target_name = if req.operation == Operation::Send {
        discovered_target.or_else(|| req.node_id.clone())
    } else {
        Some(entry.origin.host.clone())
    };
    let job = TransferJob {
        id: id.clone(),
        operation: req.operation,
        entry_id: entry.id.clone(),
        node_id: req.node_id,
        target_name,
        entry_kind: entry.kind,
        status: JobStatus::Queued,
        created_at: now,
        updated_at: now,
        expires_at: now + chrono::Duration::seconds(ttl as i64),
        error: None,
        files: entry
            .files
            .as_deref()
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(index, f)| FileResult {
                index,
                name: f.name.clone(),
                status: "pending".into(),
                bytes: 0,
                total_bytes: Some(f.size),
                path: None,
                error: None,
            })
            .collect(),
        entry: Some(entry.clone()),
        retry_at: None,
        attempts: 0,
        generation: 0,
    };
    let mut state = match s.state.lock() {
        Ok(v) => v,
        Err(_) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "queue lock unavailable"),
    };
    if state.jobs.len() >= MAX_JOBS {
        return fail(StatusCode::TOO_MANY_REQUESTS, "transfer queue is full");
    }
    state.entries.insert(id.clone(), entry);
    state.jobs.push(job.clone());
    if let Err(e) = storage::persist(&s.root, &state) {
        disable_storage(&s, &e);
        state.jobs.pop();
        state.entries.remove(&id);
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("cannot persist transfer: {e}"),
        );
    }
    drop(state);
    (StatusCode::ACCEPTED, Json(snapshot(&job))).into_response()
}

pub(super) async fn remove(State(s): State<Service>, AxumPath(id): AxumPath<String>) -> Response {
    if let Some(r) = storage_failed(&s) {
        return r;
    }
    let mut state = match s.state.lock() {
        Ok(v) => v,
        Err(_) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "queue lock unavailable"),
    };
    let Some(i) = state.jobs.iter().position(|j| j.id == id) else {
        return fail(StatusCode::NOT_FOUND, "transfer not found");
    };
    if !matches!(
        state.jobs[i].status,
        JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled | JobStatus::Expired
    ) {
        return fail(
            StatusCode::CONFLICT,
            "only terminal transfers can be deleted",
        );
    }
    if s.cancels.lock().is_ok_and(|c| c.contains_key(&id)) {
        return fail(StatusCode::CONFLICT, "transfer is still stopping");
    }
    let old = state.jobs.remove(i);
    let old_entry = state.entries.remove(&id);
    if let Err(e) = storage::persist(&s.root, &state) {
        disable_storage(&s, &e);
        state.jobs.insert(i, old);
        if let Some(e) = old_entry {
            state.entries.insert(id, e);
        }
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    StatusCode::NO_CONTENT.into_response()
}

pub(super) async fn cancel(State(s): State<Service>, AxumPath(id): AxumPath<String>) -> Response {
    if let Some(r) = storage_failed(&s) {
        return r;
    }
    let mut state = match s.state.lock() {
        Ok(v) => v,
        Err(_) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "queue lock unavailable"),
    };
    let Some(i) = state.jobs.iter().position(|j| j.id == id) else {
        return fail(StatusCode::NOT_FOUND, "transfer not found");
    };
    if matches!(
        state.jobs[i].status,
        JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled | JobStatus::Expired
    ) {
        return fail(StatusCode::CONFLICT, "transfer is terminal");
    }
    let old = state.jobs[i].clone();
    let j = &mut state.jobs[i];
    j.status = JobStatus::Cancelled;
    j.updated_at = Utc::now();
    j.generation = j.generation.saturating_add(1);
    j.error = Some("cancelled by user".into());
    if let Err(e) = storage::persist(&s.root, &state) {
        disable_storage(&s, &e);
        state.jobs[i] = old;
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let result = snapshot(&state.jobs[i]);
    drop(state);
    if let Ok(c) = s.cancels.lock() {
        if let Some(t) = c.get(&id) {
            t.cancel();
        }
    }
    Json(result).into_response()
}

pub(super) async fn retry(State(s): State<Service>, AxumPath(id): AxumPath<String>) -> Response {
    if let Some(r) = storage_failed(&s) {
        return r;
    }
    let mut state = match s.state.lock() {
        Ok(v) => v,
        Err(_) => return fail(StatusCode::INTERNAL_SERVER_ERROR, "queue lock unavailable"),
    };
    let Some(i) = state.jobs.iter().position(|j| j.id == id) else {
        return fail(StatusCode::NOT_FOUND, "transfer not found");
    };
    if s.cancels.lock().is_ok_and(|c| c.contains_key(&id)) {
        return fail(StatusCode::CONFLICT, "previous attempt is still stopping");
    }
    let j = &mut state.jobs[i];
    if j.status == JobStatus::Completed {
        return fail(StatusCode::CONFLICT, "completed transfer cannot be retried");
    }
    if !matches!(
        j.status,
        JobStatus::Failed | JobStatus::Cancelled | JobStatus::Paused | JobStatus::WaitingForPeer
    ) {
        return Json(snapshot(j)).into_response();
    }
    if j.expires_at <= Utc::now() {
        return fail(StatusCode::GONE, "transfer expired");
    }
    let old = j.clone();
    j.status = JobStatus::Queued;
    j.error = None;
    j.retry_at = None;
    j.updated_at = Utc::now();
    j.generation = j.generation.saturating_add(1);
    for f in &mut j.files {
        if f.status != "completed" {
            f.status = "pending".into();
            f.error = None;
        }
    }
    if let Err(e) = storage::persist(&s.root, &state) {
        disable_storage(&s, &e);
        state.jobs[i] = old;
        return fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    Json(snapshot(&state.jobs[i])).into_response()
}
