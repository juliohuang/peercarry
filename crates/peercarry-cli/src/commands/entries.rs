//! Clipboard history and transfer CLI commands.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use peercarry_core::config::Config;
use peercarry_core::protocol::{ActionResult, ApplyRequest, SendRequest, SendResult};

use crate::backend::Backend;
use crate::format::{human_size, print_table, select};

pub(crate) async fn cmd_push(backend: &Backend, json: bool) -> Result<()> {
    let outcome = match backend {
        Backend::Daemon(daemon) => daemon.capture().await?,
        Backend::Direct(engine) => engine.capture().await?,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&outcome.entry)?);
    } else if outcome.deduped {
        println!(
            "already in history: {}  [{}]",
            &outcome.entry.id[..8.min(outcome.entry.id.len())],
            outcome.entry.preview
        );
    } else {
        println!(
            "captured {} entry {}  {}  [{}]",
            outcome.entry.kind.as_str(),
            &outcome.entry.id[..8.min(outcome.entry.id.len())],
            human_size(outcome.entry.size),
            outcome.entry.preview
        );
    }
    Ok(())
}

/// Drop older copies of the same content, keeping the newest of each.
pub(crate) async fn cmd_dedupe(backend: &Backend) -> Result<()> {
    let removed = backend.dedupe().await?;
    if removed == 0 {
        println!("no duplicates");
    } else {
        println!("removed {removed} duplicate entries (pinned entries are kept)");
    }
    Ok(())
}

pub(crate) async fn cmd_list(
    backend: &Backend,
    config: &Config,
    limit: usize,
    local_only: bool,
    kind: Option<&str>,
    json: bool,
) -> Result<()> {
    let (mut entries, local_ids) = if local_only {
        let entries = match backend {
            Backend::Daemon(daemon) => daemon.list(limit).await?,
            Backend::Direct(engine) => engine.store.list(limit, None)?,
        };
        (entries, None)
    } else {
        // The aggregate view merges peer histories, so keep the local ids
        // around to tell the two apart when printing.
        let local = match backend {
            Backend::Daemon(daemon) => daemon.list(limit).await?,
            Backend::Direct(engine) => engine.store.list(limit, None)?,
        };
        let ids: HashSet<String> = local.iter().map(|e| e.id.clone()).collect();
        (backend.list(config, limit).await?, Some(ids))
    };

    entries.sort_by_key(|a| std::cmp::Reverse(a.created_at));

    if let Some(kind) = kind {
        let wanted = kind.to_lowercase();
        entries.retain(|e| e.kind.as_str() == wanted);
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        print_table(&entries, local_ids.as_ref());
    }
    Ok(())
}

pub(crate) async fn cmd_search(
    backend: &Backend,
    config: &Config,
    words: &[String],
    limit: usize,
    json: bool,
) -> Result<()> {
    let mut entries = backend.list(config, limit).await?;
    entries.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    // Every word must match somewhere; the words themselves can land in
    // different fields.
    entries.retain(|e| words.iter().all(|w| e.matches(w)));

    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else if entries.is_empty() {
        println!("(no entry matches {})", words.join(" "));
    } else {
        println!("{} match(es) for '{}':", entries.len(), words.join(" "));
        print_table(&entries, None);
    }
    Ok(())
}

pub(crate) async fn cmd_pull(
    backend: &Backend,
    config: &Config,
    selector: Option<String>,
) -> Result<()> {
    let entries = backend.list(config, 50).await?;
    let entry = select(&entries, selector.as_deref())?.clone();

    let result = match backend {
        Backend::Daemon(daemon) => {
            daemon
                .apply(&ApplyRequest {
                    id: Some(entry.id.clone()),
                    entry: Some(entry.clone()),
                })
                .await?
        }
        Backend::Direct(engine) => {
            let applied = engine.apply(&entry).await?;
            ActionResult {
                ok: true,
                kind: applied.kind.as_str().to_string(),
                detail: applied.detail,
            }
        }
    };

    println!(
        "pulled {} from {}: {}",
        result.kind, entry.origin.host, result.detail
    );
    Ok(())
}

pub(crate) async fn cmd_send(
    backend: &Backend,
    config: &Config,
    host: Option<String>,
    id: Option<String>,
    files: &[PathBuf],
    json: bool,
) -> Result<()> {
    if !files.is_empty() && id.is_some() {
        return Err(anyhow!("--id and --file are mutually exclusive"));
    }
    let mut request = SendRequest { id, host };

    let result = match backend {
        Backend::Daemon(daemon) => {
            // The entry has to live in the daemon's store: it is the one
            // serving the file bytes to peers later.
            if !files.is_empty() {
                let outcome = daemon.capture_files(files).await?;
                request.id = Some(outcome.entry.id);
            }
            daemon.send(&request).await?
        }
        Backend::Direct(engine) => {
            let entry = if !files.is_empty() {
                engine.capture_files(files)?.entry
            } else {
                match request.id.as_deref() {
                    Some(id) => engine
                        .find(id)
                        .await?
                        .ok_or_else(|| anyhow!("no entry {id}"))?,
                    None => engine.capture().await?.entry,
                }
            };

            let outcomes = match request.host.as_deref() {
                Some(host) => {
                    let needle = host.to_lowercase();
                    let peers = engine.peers().await;
                    let peer = peers
                        .into_iter()
                        .find(|p| {
                            p.host.to_lowercase().contains(&needle)
                                || p.dns_name.to_lowercase().contains(&needle)
                        })
                        .ok_or_else(|| anyhow!("no peer matching {host}"))?;
                    let outcome = engine.send_to(&peer, &entry).await;
                    vec![(peer.host.clone(), outcome)]
                }
                None => engine.broadcast(&entry).await,
            };

            SendResult {
                id: entry.id.clone(),
                targets: outcomes
                    .into_iter()
                    .map(|(host, outcome)| {
                        if let Err(e) = &outcome {
                            tracing::warn!("send to {host} failed: {e}");
                        }
                        (host, outcome.is_ok())
                    })
                    .collect(),
            }
        }
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        let ok = result.targets.iter().filter(|(_, ok)| *ok).count();
        println!(
            "pushed {} to {}/{} peers",
            &result.id[..8.min(result.id.len())],
            ok,
            result.targets.len()
        );
        for (host, accepted) in &result.targets {
            println!("  {} {}", if *accepted { "ok  " } else { "FAIL" }, host);
        }
    }
    let _ = config;
    Ok(())
}

pub(crate) async fn cmd_delete(backend: &Backend, config: &Config, selector: &str) -> Result<()> {
    let entries = match backend {
        Backend::Daemon(d) => d.list(usize::MAX).await?,
        Backend::Direct(e) => e.store.list(usize::MAX, None)?,
    };
    let entry = match select(&entries, Some(selector)) {
        Ok(entry) => entry.clone(),
        Err(_) => {
            // The default list is the merged tailnet view, so a number can
            // point at a peer's copy. Say so instead of a bare "no entry".
            let merged = backend.list(config, 200).await.unwrap_or_default();
            if let Ok(remote) = select(&merged, Some(selector)) {
                let holder = remote
                    .holder
                    .clone()
                    .unwrap_or_else(|| "another machine".to_string());
                return Err(anyhow!(
                    "entry #{selector} is stored on {holder}, not here - delete affects this \
                     machine's history; use `peercarry pin {selector}` to keep a local copy, or \
                     `peercarry list --local` to see only local entries"
                ));
            }
            return Err(anyhow!("no entry #{selector} in the local history"));
        }
    };

    let removed = match backend {
        Backend::Daemon(d) => d.delete(&entry.id).await?,
        Backend::Direct(e) => e.store.delete(&entry.id)?,
    };
    if removed {
        println!("deleted {}", entry.id);
    } else {
        println!("entry {} was not in the local history", entry.id);
    }
    Ok(())
}

pub(crate) async fn cmd_thumb(
    backend: &Backend,
    config: &Config,
    selector: &str,
    out: Option<&Path>,
) -> Result<()> {
    let entries = backend.list(config, 200).await?;
    let entry = select(&entries, Some(selector))?.clone();
    if entry.kind != peercarry_core::model::EntryKind::Image {
        return Err(anyhow!(
            "entry {} is {}, not an image - only images have a preview",
            &entry.id[..8.min(entry.id.len())],
            entry.kind.as_str()
        ));
    }

    let bytes = match backend {
        Backend::Daemon(d) => d.thumb(&entry.id).await?,
        Backend::Direct(e) => e.thumbnail_for(&entry.id).await?,
    };

    let path = match out {
        Some(path) => path.to_path_buf(),
        None => config
            .download_dir()
            .join("thumbs")
            .join(format!("{}.png", entry.id)),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &bytes)?;
    println!("{}", path.display());
    Ok(())
}

pub(crate) async fn cmd_clear(backend: &Backend, yes: bool) -> Result<()> {
    if !yes {
        return Err(anyhow!("this drops the local history; re-run with --yes"));
    }
    let removed = match backend {
        Backend::Daemon(d) => d.clear().await?,
        Backend::Direct(e) => e.store.clear()?,
    };
    let kept = match backend {
        Backend::Daemon(d) => d.list(usize::MAX).await.map(|e| e.len()).unwrap_or(0),
        Backend::Direct(e) => e.store.list(usize::MAX, None).map(|e| e.len()).unwrap_or(0),
    };
    if kept > 0 {
        println!("removed {removed} entries, kept {kept} pinned (local history only)");
    } else {
        println!("removed {removed} entries (local history only)");
    }
    Ok(())
}

pub(crate) async fn cmd_pin(
    backend: &Backend,
    config: &Config,
    selector: &str,
    off: bool,
) -> Result<()> {
    let entries = backend.list(config, 200).await?;
    let entry = select(&entries, Some(selector))?.clone();

    let updated = match backend {
        Backend::Daemon(d) => d.pin(&entry.id, !off).await?,
        Backend::Direct(e) => e
            .pin(&entry.id, !off)
            .await?
            .ok_or_else(|| anyhow!("entry not found"))?,
    };

    println!(
        "{} {}  [{}]",
        if off { "unpinned" } else { "pinned" },
        &updated.id[..8.min(updated.id.len())],
        updated.preview
    );
    Ok(())
}
