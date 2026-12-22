//! Tray icon creation, menu building, grouping, and diff-aware rendering.

use anyhow::Result;
use chrono::{Duration, Utc};
use tao::event_loop::ControlFlow;
use tray_icon::menu::{CheckMenuItem, IconMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon};

use peercarry_core::model::Entry;

use crate::i18n;
use crate::state::{
    pin_item_id, truncate, AppState, DEVICE_WINDOW_H, FETCH_PER_PEER, LAUNCH_PREFIX,
    MAX_MENU_ITEMS, PULL_PREFIX, RECENT_WINDOW_MIN, SEND_PREFIX,
};

/// A 32x32 clipboard glyph drawn at runtime, so the binary needs no assets.
///
/// On macOS the icon is registered as a template, meaning the alpha channel
/// decides the shape and the system colours it for light/dark menu bars.
#[cfg(target_os = "macos")]
pub(crate) fn make_icon() -> Icon {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    let mut put = |x: u32, y: u32| {
        if x >= SIZE || y >= SIZE {
            return;
        }
        let idx = ((y * SIZE + x) * 4) as usize;
        rgba[idx] = 0;
        rgba[idx + 1] = 0;
        rgba[idx + 2] = 0;
        rgba[idx + 3] = 0xFF;
    };

    // Clip body outline.
    for x in 7..25 {
        put(x, 5);
        put(x, 28);
    }
    for y in 5..29 {
        put(7, y);
        put(24, y);
    }
    // Clip head.
    for x in 11..21 {
        for y in 2..6 {
            put(x, y);
        }
    }
    // Two content lines.
    for x in 11..21 {
        put(x, 13);
        put(x, 19);
    }

    Icon::from_rgba(rgba, SIZE, SIZE).expect("32x32 rgba is a valid icon")
}

/// GPT-generated color badge, embedded so installation needs only the binary.
#[cfg(not(target_os = "macos"))]
pub(crate) fn make_icon() -> Icon {
    let image = image::load_from_memory(include_bytes!("../assets/tray-icon.png"))
        .expect("embedded tray icon must be a valid PNG")
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Icon::from_rgba(image.into_raw(), 32, 32).expect("32x32 rgba is a valid icon")
}

/// The label of an entry's submenu: pinned marker, source, preview.
pub(crate) fn entry_label(entry: &Entry) -> String {
    let pin = if entry.pinned { "📌 " } else { "" };
    format!(
        "{}{} · {}",
        pin,
        truncate(&entry.origin.host, 14),
        truncate(&entry.preview, 34)
    )
}

/// Row label inside a device submenu: the host is already the submenu's
/// title, so only the pin marker and the preview remain.
fn entry_row_label(entry: &Entry) -> String {
    let pin = if entry.pinned { "📌 " } else { "" };
    format!("{}{}", pin, truncate(&entry.preview, 40))
}

/// Group entries by origin host, keeping the input's newest-first order:
/// devices appear by their most recent entry, entries newest-first inside.
pub(crate) fn group_by_device<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
) -> Vec<(String, Vec<&'a Entry>)> {
    let mut devices: Vec<(String, Vec<&'a Entry>)> = Vec::new();
    for entry in entries {
        match devices
            .iter_mut()
            .find(|(host, _)| host == &entry.origin.host)
        {
            Some((_, list)) => list.push(entry),
            None => devices.push((entry.origin.host.clone(), vec![entry])),
        }
    }
    devices
}

/// One entry as a submenu for the device lists: preview thumbnail on top,
/// then pull / pin / send. The flat recent list does without it.
fn entry_submenu(state: &AppState, entry: &Entry) -> Result<Submenu> {
    let pull = MenuItem::with_id(
        format!("{PULL_PREFIX}{}", entry.id),
        i18n::ui().pull,
        true,
        None,
    );
    let pin_item = CheckMenuItem::with_id(
        pin_item_id(entry),
        i18n::ui().pinned,
        true,
        entry.pinned,
        None,
    );
    let send = MenuItem::with_id(
        format!("{SEND_PREFIX}{}", entry.id),
        i18n::ui().send,
        true,
        None,
    );

    // The preview, when one has been decoded, sits above the actions. It is
    // not clickable, so it needs no prefix anyone dispatches on.
    let preview = state.thumbs.get(&entry.id).map(|icon| {
        IconMenuItem::with_id(
            format!("preview:{}", entry.id),
            "",
            true,
            Some(icon.clone()),
            None,
        )
    });

    let mut items: Vec<&dyn tray_icon::menu::IsMenuItem> = Vec::with_capacity(4);
    if let Some(preview) = &preview {
        items.push(preview);
    }
    items.push(&pull);
    items.push(&pin_item);
    items.push(&send);

    Ok(Submenu::with_items(entry_row_label(entry), true, &items)?)
}

/// Everything the rendered menu shows, flattened to one string. A refresh
/// that changes nothing produces the same signature, and the rebuild - which
/// would dismiss an open menu - is skipped.
pub(crate) fn render_signature(state: &AppState) -> String {
    use std::fmt::Write as _;
    let mut sig = String::with_capacity(512);
    let _ = write!(sig, "l:{}|s:{}", state.language.code(), state.status);
    let _ = write!(sig, "|updating:{}", state.update_busy);
    for e in &state.entries {
        let _ = write!(
            sig,
            "|e:{}{}{}{}",
            e.id, e.pinned as u8, e.origin.host, e.preview
        );
    }
    sig.push_str("|a");
    for (host, apps) in &state.peer_apps {
        let _ = write!(sig, "|a:{},{}", host, apps.join("+"));
    }
    let mut thumbs: Vec<&str> = state.thumbs.keys().map(String::as_str).collect();
    thumbs.sort_unstable();
    let _ = write!(sig, "|t:{}", thumbs.join(","));
    sig
}

/// True while a Win32 popup menu (window class `#32768`) is on screen. The
/// tray menu shows through `TrackPopupMenu`, whose modal loop keeps
/// dispatching posted messages - a rebuild during that window would destroy
/// the HMENU being displayed and slam the menu shut.
#[cfg(windows)]
fn popup_menu_open() -> bool {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    unsafe {
        FindWindowW(w!("#32768"), None)
            .map(|h| !h.is_invalid())
            .unwrap_or(false)
    }
}

#[cfg(not(windows))]
fn popup_menu_open() -> bool {
    // macOS tracks the menu modally on the main thread, so a re-entrant
    // render cannot happen in the first place.
    false
}

pub(crate) fn render(tray: &TrayIcon, state: &mut AppState) -> Result<()> {
    let language = i18n::Lang::current();
    if state.language != language {
        state.language = language;
        state.status = i18n::ui().ready.to_string();
    }
    let signature = render_signature(state);
    if state.rendered.as_deref() == Some(signature.as_str()) {
        state.dirty = false;
        return Ok(());
    }
    if popup_menu_open() {
        // Menu is up; leave it alone. The event-loop timer re-runs render
        // until the menu closes, then this change lands.
        state.dirty = true;
        return Ok(());
    }

    let menu = Menu::new();

    menu.append(&MenuItem::with_id("status", &state.status, false, None))?;
    menu.append(&MenuItem::with_id(
        "version",
        format!("peercarry {}", env!("CARGO_PKG_VERSION")),
        false,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "check-update",
        i18n::choose("检查更新", "Check for updates"),
        !state.update_busy,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "install-update",
        i18n::choose("更新并重启", "Update and restart"),
        !state.update_busy,
        None,
    ))?;
    menu.append(&PredefinedMenuItem::separator())?;

    menu.append(&MenuItem::with_id(
        "capture",
        i18n::ui().capture,
        true,
        "CmdOrCtrl+Shift+C".parse().ok(),
    ))?;
    menu.append(&MenuItem::with_id(
        "broadcast",
        i18n::ui().broadcast,
        true,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "send-files",
        i18n::ui().send_files,
        true,
        None,
    ))?;
    menu.append(&PredefinedMenuItem::separator())?;

    // Two lists, two jobs: the recent one trades context for speed (one
    // click pastes), the device one keeps 12 hours of context per machine.
    let now = Utc::now();

    let recent: Vec<&Entry> = state
        .entries
        .iter()
        .filter(|e| now.signed_duration_since(e.created_at) <= Duration::minutes(RECENT_WINDOW_MIN))
        .take(MAX_MENU_ITEMS)
        .collect();
    if !recent.is_empty() {
        menu.append(&MenuItem::with_id(
            "recent-header",
            i18n::ui().recent_header,
            false,
            None,
        ))?;
        for entry in recent {
            // Flat row: the click itself pulls, no detour through a submenu.
            menu.append(&MenuItem::with_id(
                format!("{PULL_PREFIX}{}", entry.id),
                entry_label(entry),
                true,
                None,
            ))?;
        }
        menu.append(&PredefinedMenuItem::separator())?;
    }

    let devices =
        group_by_device(state.entries.iter().filter(|e| {
            now.signed_duration_since(e.created_at) <= Duration::hours(DEVICE_WINDOW_H)
        }));
    menu.append(&MenuItem::with_id(
        "devices-header",
        i18n::ui().devices_header,
        false,
        None,
    ))?;
    if devices.is_empty() {
        menu.append(&MenuItem::with_id("empty", i18n::ui().empty, false, None))?;
    } else {
        for (host, entries) in &devices {
            let device_menu =
                Submenu::new(format!("{} ({})", truncate(host, 16), entries.len()), true);
            for entry in entries.iter().take(FETCH_PER_PEER) {
                device_menu.append(&entry_submenu(state, entry)?)?;
            }
            menu.append(&device_menu)?;
        }
    }

    // Peers that registered launchable apps get one flat row per app:
    // faster than drilling through peer submenus for the handful of
    // shortcuts people actually keep.
    if !state.peer_apps.is_empty() {
        let apps_menu = Submenu::new(i18n::ui().open_apps, true);
        let mut rows = 0usize;
        for (host, apps) in &state.peer_apps {
            for app in apps {
                if rows >= MAX_MENU_ITEMS {
                    break;
                }
                apps_menu.append(&MenuItem::with_id(
                    format!("{LAUNCH_PREFIX}{host}:{app}"),
                    format!("{host} · {app}"),
                    true,
                    None,
                ))?;
                rows += 1;
            }
        }
        menu.append(&apps_menu)?;
    }

    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(
        "open-download",
        i18n::ui().open_download,
        true,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "set-download",
        i18n::ui().set_download,
        true,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "timeline",
        i18n::ui().timeline,
        true,
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "quick-panel",
        i18n::quick_panel_label(),
        true,
        None,
    ))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(
        "refresh",
        i18n::ui().refresh,
        true,
        None,
    ))?;
    menu.append(&MenuItem::with_id("quit", i18n::ui().quit, true, None))?;

    tray.set_menu(Some(Box::new(menu)));
    state.rendered = Some(signature);
    state.dirty = false;
    Ok(())
}

/// Render, and if the open popup menu forced a postponement, arm the event
/// loop to retry until the menu is gone. Every state-changing event goes
/// through this instead of calling `render` directly.
pub(crate) fn render_or_retry(
    tray: &TrayIcon,
    state: &mut AppState,
    control_flow: &mut ControlFlow,
) {
    if let Err(e) = render(tray, state) {
        tracing::error!("menu rebuild failed: {e}");
    }
    if state.dirty {
        *control_flow = ControlFlow::WaitUntil(
            std::time::Instant::now() + std::time::Duration::from_millis(250),
        );
    }
}
