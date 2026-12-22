//! Background transfer queue scheduler and send/download execution.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use tokio_util::sync::CancellationToken;

use crate::model::{Entry, EntryKind};

use super::{disable_storage, storage, storage_error, JobStatus, Operation, Service, TransferJob};

type JobError = (bool, String);

pub(super) async fn worker(s: Service) {
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if storage_error(&s).is_some() {
            continue;
        }
        let selected = {
            let mut st = match s.state.lock() {
                Ok(v) => v,
                Err(_) => continue,
            };
            let now = Utc::now();
            let mut changed = false;
            for j in &mut st.jobs {
                if !matches!(
                    j.status,
                    JobStatus::Completed
                        | JobStatus::Failed
                        | JobStatus::Cancelled
                        | JobStatus::Expired
                ) && j.expires_at <= now
                {
                    j.status = JobStatus::Expired;
                    j.updated_at = now;
                    j.error = Some("transfer expired".into());
                    changed = true;
                }
            }
            if changed {
                if let Err(e) = storage::persist(&s.root, &st) {
                    disable_storage(&s, &e);
                    continue;
                }
            }
            let pick = st.jobs.iter().position(|j| {
                j.status == JobStatus::Queued
                    || (j.status == JobStatus::WaitingForPeer
                        && j.retry_at.is_none_or(|t| t <= now))
            });
            pick.and_then(|i| {
                let old = st.jobs[i].clone();
                let j = &mut st.jobs[i];
                j.status = JobStatus::Running;
                j.updated_at = now;
                j.attempts = j.attempts.saturating_add(1);
                j.generation = j.generation.saturating_add(1);
                let copy = j.clone();
                let task_id = j.id.clone();
                let _ = j;
                let e = st.entries.get(&task_id).cloned();
                if let Err(err) = storage::persist(&s.root, &st) {
                    if let Some(current) = st.jobs.get_mut(i) {
                        *current = old;
                    }
                    disable_storage(&s, &err);
                    return None;
                }
                Some((copy, e))
            })
        };
        let Some((job, entry)) = selected else {
            continue;
        };
        let Some(_activity) = crate::maintenance::enter() else {
            if let Ok(mut st) = s.state.lock() {
                if let Some(j) = st.jobs.iter_mut().find(|x| x.id == job.id) {
                    if j.status == JobStatus::Running {
                        j.status = JobStatus::Queued;
                        j.updated_at = Utc::now();
                        if let Err(e) = storage::persist(&s.root, &st) {
                            disable_storage(&s, &e);
                        }
                    }
                }
            }
            continue;
        };
        let token = CancellationToken::new();
        if let Ok(mut c) = s.cancels.lock() {
            c.insert(job.id.clone(), token.clone());
        }
        let stale = if let Ok(st) = s.state.lock() {
            st.jobs
                .iter()
                .find(|x| x.id == job.id)
                .is_none_or(|x| x.status != JobStatus::Running || x.generation != job.generation)
        } else {
            true
        };
        if stale {
            token.cancel();
        }
        let deadline = tokio::time::Instant::now()
            + job
                .expires_at
                .signed_duration_since(Utc::now())
                .to_std()
                .unwrap_or_default();
        let expiry_cancel = token.clone();
        let expiry_task = tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            expiry_cancel.cancel();
        });
        let result = if let Some(entry) = entry {
            execute(&s, &job, &entry, &token).await
        } else {
            Err((false, "captured transfer snapshot missing".into()))
        };
        expiry_task.abort();
        if let Ok(mut c) = s.cancels.lock() {
            c.remove(&job.id);
        }
        let mut st = match s.state.lock() {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(j) = st.jobs.iter_mut().find(|j| j.id == job.id) {
            if j.status != JobStatus::Running || j.generation != job.generation {
                continue;
            }
            j.updated_at = Utc::now();
            if j.expires_at <= Utc::now() {
                j.status = JobStatus::Expired;
                j.error = Some("transfer expired".into());
            } else {
                match result {
                    Ok(()) => {
                        j.status = JobStatus::Completed;
                        j.error = None
                    }
                    Err((retryable, msg)) => {
                        j.error = Some(msg);
                        if retryable && j.expires_at > Utc::now() {
                            j.status = JobStatus::WaitingForPeer;
                            let delay = 2u64.saturating_pow(j.attempts.min(10)).min(1800);
                            j.retry_at = Some(Utc::now() + chrono::Duration::seconds(delay as i64));
                        } else {
                            j.status = JobStatus::Failed;
                        }
                    }
                }
            }
        }
        if let Err(e) = storage::persist(&s.root, &st) {
            disable_storage(&s, &e);
        }
    }
}

fn retryable_peer_error(error: &crate::error::Error) -> bool {
    match error {
        crate::error::Error::PeerUnreachable { .. } => true,
        crate::error::Error::Network(message) => {
            let message = message.to_ascii_lowercase();
            [
                "connect",
                "connection refused",
                "connection reset",
                "timed out",
                "timeout",
                "temporarily unavailable",
            ]
            .iter()
            .any(|needle| message.contains(needle))
        }
        _ => false,
    }
}

async fn execute(
    s: &Service,
    j: &TransferJob,
    e: &Entry,
    cancel: &CancellationToken,
) -> Result<(), JobError> {
    match j.operation {
        Operation::Send => {
            if cancel.is_cancelled() {
                return Err((false, "cancelled".into()));
            }
            let peers = tokio::time::timeout(
                Duration::from_secs(12),
                crate::tailscale::peers(s.app.config.network.port),
            )
            .await
            .map_err(|_| (true, "device discovery timeout".into()))?
            .map_err(|e| (true, e.to_string()))?;
            let id = j.node_id.as_deref().unwrap_or("");
            let mut found = peers.iter().filter(|p| p.node_id == id);
            let Some(peer) = found.next() else {
                return Err((true, "selected device is not currently discovered".into()));
            };
            if found.next().is_some() {
                return Err((false, "selected device id is ambiguous".into()));
            }
            if !peer.online {
                return Err((true, "selected device is offline".into()));
            }
            let addr = peer
                .addr_with_port(s.app.config.network.port)
                .ok_or((true, "selected device address unavailable".into()))?;
            if cancel.is_cancelled() {
                return Err((false, "cancelled".into()));
            }
            let hello =
                tokio::time::timeout(Duration::from_secs(8), s.app.engine.client.hello(&addr))
                    .await
                    .map_err(|_| (true, "target identity check timeout".into()))?
                    .map_err(|x| (retryable_peer_error(&x), x.to_string()))?;
            if hello.node_id != peer.node_id {
                return Err((false, "target identity mismatch".into()));
            }
            if let Ok(mut st) = s.state.lock() {
                if let Some(current) = st.jobs.iter_mut().find(|x| x.id == j.id) {
                    current.target_name = Some(peer.host.clone());
                    current.updated_at = Utc::now();
                }
            }
            if cancel.is_cancelled() {
                return Err((false, "cancelled".into()));
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err((false, "cancelled".into())),
                outcome = tokio::time::timeout(Duration::from_secs(30), s.app.engine.client.push(&addr, e)) => {
                    outcome.map_err(|_| (true, "send timeout".into()))?
                }
            }
            .map_err(|err| (retryable_peer_error(&err), err.to_string()))
        }
        Operation::Download => download(s, j, e, cancel).await,
    }
}

async fn download(
    s: &Service,
    j: &TransferJob,
    e: &Entry,
    cancel: &CancellationToken,
) -> Result<(), JobError> {
    if cancel.is_cancelled() {
        return Err((false, "cancelled".into()));
    }
    let dir = s.app.engine.download_dir();
    let files = e
        .files
        .as_deref()
        .ok_or((false, "files metadata missing".into()))?;
    // Stored file paths are never opened. Only a currently discovered remote
    // source with a verified node identity can provide the indexed payload.
    if e.origin.node_id.is_empty() || e.origin.node_id == s.app.origin.node_id {
        return Err((
            false,
            "this file entry has no verifiable remote source".into(),
        ));
    }
    let source = {
        let id = e.origin.node_id.as_str();
        let peers = tokio::time::timeout(
            Duration::from_secs(12),
            crate::tailscale::peers(s.app.config.network.port),
        )
        .await
        .map_err(|_| (true, "device discovery timeout".into()))?
        .map_err(|x| (true, x.to_string()))?;
        let mut matches = peers.iter().filter(|p| p.node_id == id);
        let Some(p) = matches.next() else {
            return Err((true, "source device is not currently discovered".into()));
        };
        if matches.next().is_some() {
            return Err((false, "source device id is ambiguous".into()));
        };
        if !p.online {
            return Err((true, "source device is offline".into()));
        };
        p.clone()
    };
    for (index, _f) in files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err((false, "cancelled".into()));
        }
        let prior = j.files.get(index);
        if prior.is_some_and(|x| x.status == "completed")
            && prior
                .and_then(|x| x.path.as_deref())
                .is_some_and(|p| Path::new(p).exists())
        {
            continue;
        }
        {
            let p = &source;
            let hello = tokio::time::timeout(
                Duration::from_secs(8),
                s.app.engine.client.hello(
                    p.addr_with_port(s.app.config.network.port)
                        .as_deref()
                        .unwrap_or(""),
                ),
            )
            .await
            .map_err(|_| (true, "source identity check timeout".into()))?
            .map_err(|x| (retryable_peer_error(&x), x.to_string()))?;
            if hello.node_id != p.node_id {
                return Err((false, "source identity mismatch".into()));
            }
            let addr = p
                .addr_with_port(s.app.config.network.port)
                .ok_or((true, "source address unavailable".into()))?;
            let source_entries = tokio::time::timeout(
                Duration::from_secs(12),
                s.app.engine.client.list(&addr, 200),
            )
            .await
            .map_err(|_| (true, "source entry verification timeout".into()))?
            .map_err(|x| (retryable_peer_error(&x), x.to_string()))?;
            let Some(source_entry) = source_entries.iter().find(|x| x.id == e.id) else {
                return Err((false, "selected source does not hold this entry".into()));
            };
            if source_entry.origin.node_id != p.node_id
                || source_entry.kind != EntryKind::Files
                || source_entry
                    .files
                    .as_ref()
                    .is_none_or(|xs| xs.len() != files.len())
            {
                return Err((
                    false,
                    "source entry identity or file metadata mismatch".into(),
                ));
            }
            if cancel.is_cancelled() {
                return Err((false, "cancelled".into()));
            }
            let svc = s.clone();
            let job_id = j.id.clone();
            let cb = move |bytes, total| update_progress(&svc, &job_id, index, bytes, total);
            let path = tokio::time::timeout(
                Duration::from_secs(3600),
                s.app.engine.client.download_file_observed(
                    &addr,
                    &e.id,
                    index,
                    &dir,
                    Some(&cb),
                    Some(cancel),
                ),
            )
            .await
            .map_err(|_| (false, "file download timed out; retry manually".into()))?
            .map_err(|x| (retryable_peer_error(&x), x.to_string()))?;
            if !path.exists() {
                return Err((false, "download output disappeared".into()));
            }
            if !update_file_result(s, &j.id, index, Some(path), "completed", None) {
                return Err((false, "cannot persist completed file result".into()));
            }
            if cancel.is_cancelled() {
                return Err((false, "cancelled; completed files were retained".into()));
            }
        }
    }
    Ok(())
}

fn update_progress(s: &Service, id: &str, index: usize, bytes: u64, total: Option<u64>) {
    if let Ok(mut state) = s.state.lock() {
        if let Some(job) = state.jobs.iter_mut().find(|j| j.id == id) {
            if let Some(file) = job.files.get_mut(index) {
                file.status = "downloading".into();
                file.bytes = bytes;
                file.total_bytes = total;
                job.updated_at = Utc::now();
            }
        }
    }
}

fn update_file_result(
    s: &Service,
    id: &str,
    index: usize,
    path: Option<PathBuf>,
    status: &str,
    error: Option<String>,
) -> bool {
    if let Ok(mut state) = s.state.lock() {
        if let Some(job) = state.jobs.iter_mut().find(|j| j.id == id) {
            if let Some(file) = job.files.get_mut(index) {
                file.status = status.into();
                file.path = path.map(|p| p.to_string_lossy().into_owned());
                file.error = error;
                job.updated_at = Utc::now();
                if let Err(e) = storage::persist(&s.root, &state) {
                    disable_storage(s, &e);
                    return false;
                }
                return true;
            }
        }
    }
    false
}
