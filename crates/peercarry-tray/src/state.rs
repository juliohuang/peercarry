//! Tray event types, command channel messages, shared UI state, and action ID parsing.

use std::collections::HashMap;
use std::path::PathBuf;

use tray_icon::menu::{Icon as MenuIcon, MenuEvent};

use peercarry_core::engine::ClipboardWrite;
use peercarry_core::model::Entry;

use crate::i18n;

/// How many entries the menu shows.
pub(crate) const MAX_MENU_ITEMS: usize = 15;
/// How many entries to fetch per machine (a few spare for grouped lists).
pub(crate) const FETCH_PER_PEER: usize = 12;
/// How recent an entry must be to appear in the flat click-to-paste list.
pub(crate) const RECENT_WINDOW_MIN: i64 = 10;
/// How long an entry stays listed under its device.
pub(crate) const DEVICE_WINDOW_H: i64 = 12;

// Menu ids are flat strings, so each action on an entry gets its own prefix.
pub(crate) const PULL_PREFIX: &str = "pull:";
pub(crate) const PIN_PREFIX: &str = "pin:";
pub(crate) const UNPIN_PREFIX: &str = "unpin:";
pub(crate) const SEND_PREFIX: &str = "send:";
/// Encodes both the target peer and the app: `launch:<host>:<app>`.
pub(crate) const LAUNCH_PREFIX: &str = "launch:";

pub(crate) enum UserEvent {
    UpdateFinished,
    ExitForUpdate,
    PickFiles(bool),
    FilesDropped(Vec<PathBuf>),
    /// A tray menu item was clicked.
    Menu(MenuEvent),
    /// Fresh aggregated history.
    Entries(Vec<Entry>),
    /// Launchable apps advertised by online peers: `(host, app names)`.
    Apps(Vec<(String, Vec<String>)>),
    /// A decoded image preview, ready to be shown for one entry.
    Thumb(String, MenuIcon),
    /// Transient status line.
    Status(String),
    /// Error to surface in the menu.
    Error(String),
    /// Resolved clipboard payload, to be written on the main thread.
    Write(Box<ClipboardWrite>),
    CloseQuickPanel,
    OpenQuickPanel,
    LanguageChanged,
}

pub(crate) enum Command {
    Update(bool),
    Capture,
    Broadcast,
    /// Files picked in the native dialog, captured and broadcast.
    SendFiles(Vec<PathBuf>),
    Refresh,
    Apply(String),
    /// Flip the pinned flag on an entry, copying it here first if it lives
    /// on another machine.
    Pin(String, bool),
    /// Re-send an existing entry to every online peer.
    Send(String),
    /// Folder picked in the native dialog becomes the download folder.
    SetDownloadDir(PathBuf),
    /// Launch a registered app on the peer with this host name.
    LaunchApp(String, String),
}

pub(crate) struct AppState {
    pub(crate) language: i18n::Lang,
    pub(crate) update_busy: bool,
    pub(crate) entries: Vec<Entry>,
    /// Launchable apps per online peer.
    pub(crate) peer_apps: Vec<(String, Vec<String>)>,
    /// Decoded image previews, keyed by entry id.
    pub(crate) thumbs: HashMap<String, MenuIcon>,
    pub(crate) status: String,
    /// Signature of the menu as it is on screen right now. Refreshes mostly
    /// return identical data; rebuilding then would replace the shown menu
    /// and dismiss it, so identical renders are skipped.
    pub(crate) rendered: Option<String>,
    /// A rebuild was postponed because the menu was open; a timer retries
    /// until the menu is gone.
    pub(crate) dirty: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            language: i18n::Lang::current(),
            update_busy: false,
            entries: Vec::new(),
            peer_apps: Vec::new(),
            thumbs: HashMap::new(),
            status: i18n::ui().ready.to_string(),
            rendered: None,
            dirty: false,
        }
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

/// What a click on an entry's menu item should do.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EntryAction {
    Pull,
    /// `true` pins, `false` unpins.
    Pin(bool),
    Send,
}

/// Split a menu id into the action and the entry id it applies to.
///
/// The pin item's id has to encode the direction of the flip: muda reports
/// only an id, never the check state it landed on.
pub(crate) fn parse_entry_action(id: &str) -> Option<(EntryAction, &str)> {
    // Checked after "pin:": an id starting with "unpin:" does not match
    // "pin:", but keeping the order obvious avoids a surprise later.
    let parsed = if let Some(entry_id) = id.strip_prefix(PULL_PREFIX) {
        (EntryAction::Pull, entry_id)
    } else if let Some(entry_id) = id.strip_prefix(PIN_PREFIX) {
        (EntryAction::Pin(true), entry_id)
    } else if let Some(entry_id) = id.strip_prefix(UNPIN_PREFIX) {
        (EntryAction::Pin(false), entry_id)
    } else {
        let entry_id = id.strip_prefix(SEND_PREFIX)?;
        (EntryAction::Send, entry_id)
    };

    // An action without an entry id would send the daemon chasing "".
    if parsed.1.is_empty() {
        return None;
    }
    Some(parsed)
}

/// Menu id for the pin item, encoding the flip this click will perform.
pub(crate) fn pin_item_id(entry: &Entry) -> String {
    let prefix = if entry.pinned {
        UNPIN_PREFIX
    } else {
        PIN_PREFIX
    };
    format!("{}{}", prefix, entry.id)
}
