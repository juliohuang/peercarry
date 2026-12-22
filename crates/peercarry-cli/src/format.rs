//! Terminal formatting and entry selection helpers.

use std::collections::HashSet;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use peercarry_core::model::Entry;

pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let mut size = bytes as f64;
    let mut unit = 0usize;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{:.1}{}", size, UNITS[unit])
}

pub(crate) fn human_age(created: DateTime<Utc>) -> String {
    let secs = (Utc::now() - created).num_seconds().max(0);
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

pub(crate) fn truncate(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!(
            "{}…",
            flat.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

/// Render the entry table.
///
/// `local_ids` is supplied for the aggregate view: an entry missing from it
/// lives on another machine only, so commands that touch local history
/// (`delete`, `clear`) cannot act on it. Such rows are marked to keep the
/// numbering from looking like something you can address.
pub(crate) fn print_table(entries: &[Entry], local_ids: Option<&HashSet<String>>) {
    println!(
        "{:<4} {:<8} {:>8}  {:<7} {:<16} PREVIEW",
        "#", "KIND", "SIZE", "AGE", "SOURCE"
    );
    for (index, entry) in entries.iter().enumerate() {
        let on_peer_only = local_ids.is_some_and(|ids| !ids.contains(&entry.id));
        // Two independent flags, so a pinned entry that lives on another
        // machine still shows both facts.
        let pinned = if entry.pinned { "*" } else { " " };
        let at = if on_peer_only { "^" } else { " " };
        println!(
            "{:<4} {}{}{:<6} {:>8}  {:<7} {:<16} {}",
            index + 1,
            pinned,
            at,
            entry.kind.as_str(),
            human_size(entry.size),
            human_age(entry.created_at),
            truncate(&entry.origin.host, 16),
            truncate(&entry.preview, 58)
        );
    }
    if entries.is_empty() {
        println!("(empty - try `peercarry push` on this or another machine)");
    }
    if local_ids.is_some() {
        println!("(* pinned  ^ only on a peer - `delete`/`clear` act on this machine only)");
    }
}

/// Resolve `1`, an id prefix, or nothing (newest).
pub(crate) fn select<'a>(entries: &'a [Entry], selector: Option<&str>) -> Result<&'a Entry> {
    let Some(selector) = selector else {
        return entries.first().ok_or_else(|| anyhow!("nothing to pull"));
    };
    if let Ok(index) = selector.parse::<usize>() {
        return entries
            .get(index.saturating_sub(1))
            .ok_or_else(|| anyhow!("no entry #{index}"));
    }
    entries
        .iter()
        .find(|e| e.id.starts_with(selector))
        .ok_or_else(|| anyhow!("no entry matching {selector:?}"))
}
