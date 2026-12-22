//! Menu bar / system tray application for peercarry.
//!
//! The app also runs the HTTP service, so starting it is all you need on
//! macOS and Windows.
//!
//! Threading: the GUI event loop owns the main thread (required by AppKit and
//! Win32). Every async operation runs on a Tokio runtime; when an entry is
//! pulled, the bytes are fetched on the runtime and only the final clipboard
//! write is handed back to the main thread.

// The tray owns its GUI event loop; Windows must not allocate a console for it.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod auto_update;
mod i18n;
mod menu;
mod quick_panel;
mod state;
#[cfg(test)]
mod tests;
mod update_install;
mod window;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tray_icon::menu::MenuEvent;
use tray_icon::{TrayIconBuilder, TrayIconEvent};

use peercarry_core::config::Config;
use peercarry_core::engine::Engine;
use peercarry_core::paths;
use peercarry_core::server;
use peercarry_core::store::Store;

pub(crate) use state::UserEvent;

use menu::{make_icon, render, render_or_retry};
use state::{parse_entry_action, truncate, AppState, Command, EntryAction, LAUNCH_PREFIX};
use window::{build_app_window, fill_window, open_folder, open_url, show_quick_panel};
use worker::command_loop;

fn main() -> Result<()> {
    if update_install::run_helper_if_requested()? {
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "peercarry_core=info,peercarry_tray=info".to_string()),
        )
        .with_target(false)
        .init();

    let config = Arc::new(Config::load()?);
    // Self-restart handoff (`POST /v1/actions/restart`): the fresh process
    // starts while the old one is still exiting; the saved config may select
    // another port, so wait for the old process before opening its store.
    if std::env::var_os("PEERCARRY_RESTART").is_some() {
        server::wait_for_restart_handoff(config.network.port, std::time::Duration::from_secs(10))?;
    }
    paths::ensure_layout()?;
    // Worth logging: the menu language surprises people otherwise.
    tracing::info!("desktop language: {}", i18n::Lang::current().code());

    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?,
    );

    // Resolve the bind address and origin before starting anything else, so
    // entries captured later carry a usable peer address.
    let (engine, srv_config, srv_store) = rt.block_on(async {
        let store = Arc::new(Store::open_default()?);
        let bind = server::bind_addr(&config).await;
        let origin = server::build_origin(&config, bind).await;
        let engine = Arc::new(Engine::new(config.clone(), store.clone(), origin)?);
        Ok::<_, anyhow::Error>((engine, config.clone(), store))
    })?;

    rt.spawn(async move {
        if let Err(e) = server::serve(srv_config, srv_store).await {
            tracing::error!("service stopped: {e}");
        }
    });

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        // Accessory keeps the app out of the Dock: it lives in the menu bar.
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_dock_visibility(false);
    }
    let proxy = event_loop.create_proxy();

    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event));
    }));

    let (tx, rx): (UnboundedSender<Command>, UnboundedReceiver<Command>) =
        mpsc::unbounded_channel();
    // Clicking the icon itself refreshes, so the menu is current without
    // reaching for the Refresh item. Platforms render the menu as a snapshot
    // taken when it opens, so fresh content lands on the next open.
    let click_tx = tx.clone();
    let last_click = Arc::new(std::sync::atomic::AtomicU64::new(0));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if !matches!(
            event,
            TrayIconEvent::Click { .. } | TrayIconEvent::DoubleClick { .. }
        ) {
            return;
        }
        // One gesture emits several events (down, up, double click); one
        // refresh per gesture is enough.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let previous = last_click.swap(now, std::sync::atomic::Ordering::Relaxed);
        if now.saturating_sub(previous) < 500 {
            return;
        }
        let _ = click_tx.send(Command::Refresh);
    }));
    // The event loop needs its own handles: engine goes to the command loop,
    // the runtime hosts the native file-dialog futures.
    let menu_engine = engine.clone();
    let ai_proxy = proxy.clone();
    let ai_config = config.clone();
    rt.spawn(async move {
        loop {
            if let Some(message) = peercarry_core::ai_monitor::take_alert(&ai_config) {
                let _ = ai_proxy.send_event(UserEvent::Status(message.clone()));
                rfd::AsyncMessageDialog::new()
                    .set_title("peercarry · AI")
                    .set_description(&message)
                    .show()
                    .await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
    rt.spawn(auto_update::run(proxy.clone()));
    let dialog_rt = rt.clone();
    rt.spawn(command_loop(engine, rx, proxy.clone()));

    let tray_builder = TrayIconBuilder::new()
        .with_icon(make_icon())
        .with_tooltip("peercarry");
    #[cfg(target_os = "macos")]
    let tray_builder = tray_builder.with_icon_as_template(true);
    let tray = tray_builder
        .build()
        .map_err(|e| anyhow!("cannot create tray icon: {e}"))?;

    let mut state = AppState::default();
    let _ = tx.send(Command::Refresh);

    let loop_tx = tx.clone();
    // The daemon's local port, for the timeline page link.
    let timeline_port = config.network.port;
    // The app window with the timeline + settings page; one instance, the
    // menu item focuses it when it is already open.
    let mut app_ui: Option<(tao::window::Window, wry::WebView)> = None;
    let mut quick_ui: Option<(tao::window::Window, wry::WebView)> = None;
    #[cfg(target_os = "macos")]
    let quick_hotkey = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::Space);
    #[cfg(not(target_os = "macos"))]
    let quick_hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space);
    // Conflicts and unsupported Linux Wayland sessions are non-fatal; the
    // tray menu and main-window button remain available.
    let hotkey_proxy = proxy.clone();
    let hotkeys = match GlobalHotKeyManager::new() {
        Ok(manager) => match manager.register(quick_hotkey) {
            Ok(()) => {
                GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                    if event.id == quick_hotkey.id() && event.state == HotKeyState::Pressed {
                        let _ = hotkey_proxy.send_event(UserEvent::OpenQuickPanel);
                    }
                }));
                Some(manager)
            }
            Err(error) => {
                tracing::warn!("quick panel shortcut unavailable: {error}");
                None
            }
        },
        Err(error) => {
            tracing::warn!("quick panel shortcut unavailable: {error}");
            None
        }
    };
    if hotkeys.is_none() {
        state.status = i18n::ui().quick_hotkey_unavailable.to_string();
    }
    render(&tray, &mut state)?;
    event_loop.run(move |event, target, control_flow| {
        let _ = &hotkeys;
        *control_flow = ControlFlow::Wait;

        match event {
            Event::NewEvents(StartCause::Init) => {
                let _ = loop_tx.send(Command::Refresh);
                // `PEERCARRY_WINDOW=1` opens the timeline window at startup -
                // a shortcut-friendly alternative to digging through the menu.
                if app_ui.is_none() && std::env::var_os("PEERCARRY_WINDOW").is_some() {
                    match build_app_window(target, timeline_port, proxy.clone()) {
                        Ok(ui) => app_ui = Some(ui),
                        Err(e) => tracing::error!("app window failed: {e}"),
                    }
                }
            }
            // A rebuild was postponed while the popup menu was up; the timer
            // armed by `render_or_retry` fires now and retries until the
            // menu is gone.
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) if state.dirty => {
                render_or_retry(&tray, &mut state, control_flow);
            }

            // Closing the app window just drops it; the tray keeps running.
            Event::WindowEvent {
                window_id,
                event: tao::event::WindowEvent::CloseRequested,
                ..
            } => {
                if app_ui.as_ref().is_some_and(|(w, _)| w.id() == window_id) {
                    app_ui = None;
                }
                if quick_ui.as_ref().is_some_and(|(w, _)| w.id() == window_id) {
                    quick_ui = None;
                }
            }
            // The embedded web view does not track the window by itself.
            Event::WindowEvent {
                window_id,
                event: tao::event::WindowEvent::Resized(_),
                ..
            } => {
                if let Some((window, webview)) = &app_ui {
                    if window.id() == window_id {
                        fill_window(window, webview);
                    }
                }
                if let Some((window, webview)) = &quick_ui {
                    if window.id() == window_id {
                        fill_window(window, webview);
                    }
                }
            }

            Event::UserEvent(UserEvent::Menu(menu_event)) => {
                let id = menu_event.id().0.clone();
                if state.update_busy && !matches!(id.as_str(), "timeline" | "status" | "empty") {
                    return;
                }
                match id.as_str() {
                    "check-update" | "install-update" => {
                        if !state.update_busy {
                            state.update_busy = true;
                            state.status =
                                i18n::choose("正在检查更新…", "Checking for updates…").into();
                            let _ = loop_tx.send(Command::Update(id == "install-update"));
                            render_or_retry(&tray, &mut state, control_flow);
                        }
                    }
                    "capture" => {
                        let _ = loop_tx.send(Command::Capture);
                    }
                    "broadcast" => {
                        let _ = loop_tx.send(Command::Broadcast);
                    }
                    "send-files" => {
                        let tx = loop_tx.clone();
                        dialog_rt.spawn(async move {
                            if let Some(files) = rfd::AsyncFileDialog::new().pick_files().await {
                                let paths: Vec<PathBuf> =
                                    files.iter().map(|f| f.path().to_path_buf()).collect();
                                let _ = tx.send(Command::SendFiles(paths));
                            }
                        });
                    }
                    "open-download" => {
                        let dir = menu_engine.download_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        open_folder(&dir);
                    }
                    "set-download" => {
                        let tx = loop_tx.clone();
                        dialog_rt.spawn(async move {
                            if let Some(folder) = rfd::AsyncFileDialog::new().pick_folder().await {
                                let _ =
                                    tx.send(Command::SetDownloadDir(folder.path().to_path_buf()));
                            }
                        });
                    }
                    // The app's own window with timeline + settings.
                    "timeline" => match &mut app_ui {
                        Some((window, _)) => window.set_focus(),
                        None => match build_app_window(target, timeline_port, proxy.clone()) {
                            Ok(ui) => app_ui = Some(ui),
                            Err(e) => {
                                tracing::error!("app window failed: {e}");
                                open_url(&format!("http://127.0.0.1:{timeline_port}/"));
                            }
                        },
                    },
                    "quick-panel" => {
                        show_quick_panel(&mut quick_ui, target, timeline_port, proxy.clone());
                    }
                    "refresh" => {
                        let _ = loop_tx.send(Command::Refresh);
                    }
                    "quit" => *control_flow = ControlFlow::Exit,
                    "status" | "empty" => {}
                    other => {
                        if let Some((action, entry_id)) = parse_entry_action(other) {
                            let command = match action {
                                EntryAction::Pull => Command::Apply(entry_id.to_string()),
                                EntryAction::Pin(pinned) => {
                                    Command::Pin(entry_id.to_string(), pinned)
                                }
                                EntryAction::Send => Command::Send(entry_id.to_string()),
                            };
                            let _ = loop_tx.send(command);
                        } else if let Some(rest) = other.strip_prefix(LAUNCH_PREFIX) {
                            if let Some((host, app)) = rest.split_once(':') {
                                let _ = loop_tx
                                    .send(Command::LaunchApp(host.to_string(), app.to_string()));
                            }
                        }
                    }
                }
            }

            Event::UserEvent(UserEvent::Entries(entries)) => {
                state.entries = entries;
                render_or_retry(&tray, &mut state, control_flow);
            }

            Event::UserEvent(UserEvent::LanguageChanged) => {
                render_or_retry(&tray, &mut state, control_flow);
                for ui in [&app_ui, &quick_ui].into_iter().flatten() {
                    let _ =
                        ui.1.evaluate_script("window.PeerCarryLocale?.checkForChange?.()");
                }
            }

            Event::UserEvent(UserEvent::UpdateFinished) => {
                state.update_busy = false;
                render_or_retry(&tray, &mut state, control_flow);
            }
            Event::UserEvent(UserEvent::ExitForUpdate) => *control_flow = ControlFlow::Exit,

            Event::UserEvent(UserEvent::Apps(apps)) => {
                state.peer_apps = apps;
                render_or_retry(&tray, &mut state, control_flow);
            }

            Event::UserEvent(UserEvent::Thumb(id, icon)) => {
                state.thumbs.insert(id, icon);
                render_or_retry(&tray, &mut state, control_flow);
            }

            Event::UserEvent(UserEvent::PickFiles(folder)) => {
                if state.update_busy {
                    return;
                }
                let tx = loop_tx.clone();
                dialog_rt.spawn(async move {
                    let paths = if folder {
                        rfd::AsyncFileDialog::new()
                            .pick_folder()
                            .await
                            .map(|f| vec![f.path().to_path_buf()])
                    } else {
                        rfd::AsyncFileDialog::new().pick_files().await.map(|files| {
                            files.into_iter().map(|f| f.path().to_path_buf()).collect()
                        })
                    };
                    if let Some(paths) = paths {
                        let _ = tx.send(Command::SendFiles(paths));
                    }
                });
            }
            Event::UserEvent(UserEvent::FilesDropped(paths)) => {
                if state.update_busy {
                    return;
                }
                let _ = loop_tx.send(Command::SendFiles(paths));
            }
            Event::UserEvent(UserEvent::Status(text)) => {
                if let Some((_, webview)) = &app_ui {
                    let message = serde_json::to_string(&text).unwrap_or_default();
                    let _ = webview
                        .evaluate_script(&format!("window.nativeFileStatus({message}, false)"));
                }
                state.status = text;
                render_or_retry(&tray, &mut state, control_flow);
            }

            Event::UserEvent(UserEvent::Error(text)) => {
                if let Some((_, webview)) = &app_ui {
                    let message = serde_json::to_string(&text).unwrap_or_default();
                    let _ = webview
                        .evaluate_script(&format!("window.nativeFileStatus({message}, true)"));
                }
                tracing::error!("{text}");
                state.status = i18n::fill(i18n::ui().err_prefix, &[&truncate(&text, 44)]);
                render_or_retry(&tray, &mut state, control_flow);
            }

            Event::UserEvent(UserEvent::Write(payload)) => {
                // Main thread: the only place we touch the clipboard.
                if let Err(e) = Engine::write(*payload) {
                    tracing::error!("clipboard write failed: {e}");
                    state.status = i18n::fill(i18n::ui().err_write, &[&e.to_string()]);
                    render_or_retry(&tray, &mut state, control_flow);
                }
            }
            Event::UserEvent(UserEvent::CloseQuickPanel) => {
                if let Some((window, _)) = &quick_ui {
                    window.set_visible(false);
                }
            }
            Event::UserEvent(UserEvent::OpenQuickPanel) => {
                show_quick_panel(&mut quick_ui, target, timeline_port, proxy.clone());
            }

            _ => {}
        }
    });
}
