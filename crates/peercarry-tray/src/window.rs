//! Desktop WebView windows (main timeline/settings window, quick panel) and OS opener helpers.

use std::path::Path;

use anyhow::{anyhow, Result};
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};

use crate::i18n;
use crate::quick_panel;
use crate::state::UserEvent;

/// Show a folder in the platform file manager. Fire-and-forget: Explorer
/// returns a non-zero status even on success, so the exit status is ignored.
pub(crate) fn open_folder(path: &Path) {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(target_os = "windows")]
    let program = "explorer";

    if let Err(e) = std::process::Command::new(program).arg(path).spawn() {
        tracing::error!("cannot open {}: {e}", path.display());
    }
}

/// Open a URL in the system browser. `explorer` on Windows avoids the
/// console window `cmd /c start` would flash. Fallback for when the native
/// app window cannot be created.
pub(crate) fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(target_os = "windows")]
    let program = "explorer";

    if let Err(e) = std::process::Command::new(program).arg(url).spawn() {
        tracing::error!("cannot open {url}: {e}");
    }
}

/// The tray app's own window: timeline search and settings rendered by an
/// embedded web view against the local daemon - an app window, not a
/// browser tab.
///
/// A child web view does not track the window on its own: `fill_window`
/// must run at creation and on every resize.
pub(crate) fn fill_window(window: &tao::window::Window, webview: &wry::WebView) {
    let size = window.inner_size();
    let _ = webview.set_bounds(wry::Rect {
        position: wry::dpi::Position::Physical(wry::dpi::PhysicalPosition::new(0, 0)),
        size: wry::dpi::Size::Physical(wry::dpi::PhysicalSize::new(size.width, size.height)),
    });
}

pub(crate) fn show_quick_panel(
    quick_ui: &mut Option<(tao::window::Window, wry::WebView)>,
    target: &EventLoopWindowTarget<UserEvent>,
    port: u16,
    proxy: EventLoopProxy<UserEvent>,
) {
    match quick_ui {
        Some((window, webview)) => {
            window.set_visible(true);
            window.set_focus();
            let _ = webview.evaluate_script(
                "window.PeerCarryLocale?.checkForChange?.(); window.quickPanelRefresh?.()",
            );
        }
        None => match quick_panel::build(target, port, proxy) {
            Ok(ui) => *quick_ui = Some(ui),
            Err(error) => tracing::error!("quick panel failed: {error}"),
        },
    }
}

pub(crate) fn build_app_window(
    target: &EventLoopWindowTarget<UserEvent>,
    port: u16,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<(tao::window::Window, wry::WebView)> {
    let window = tao::window::WindowBuilder::new()
        .with_title("peercarry")
        .with_inner_size(tao::dpi::LogicalSize::new(940.0, 680.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(560.0, 420.0))
        .build(target)
        .map_err(|e| anyhow!("window: {e}"))?;
    let url = format!("http://127.0.0.1:{port}/");
    let ipc_url = url.clone();
    let navigation_url = url.clone();
    let drop_proxy = proxy.clone();
    let webview = wry::WebViewBuilder::new()
        .with_initialization_script(i18n::initialization_script())
        .with_url(url)
        .with_navigation_handler(move |url| url == navigation_url)
        .with_ipc_handler(move |request| {
            if request.uri().to_string() != ipc_url {
                return;
            }
            match request.body().as_str() {
                "language-changed" => {
                    let _ = proxy.send_event(UserEvent::LanguageChanged);
                }
                "pick-files" => {
                    let _ = proxy.send_event(UserEvent::PickFiles(false));
                }
                "pick-folder" => {
                    let _ = proxy.send_event(UserEvent::PickFiles(true));
                }
                json if serde_json::from_str::<serde_json::Value>(json)
                    .ok()
                    .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
                    .as_deref()
                    == Some("quick-panel") =>
                {
                    let _ = proxy.send_event(UserEvent::OpenQuickPanel);
                }
                _ => {}
            }
        })
        .with_drag_drop_handler(move |event| {
            if let wry::DragDropEvent::Drop { paths, .. } = event {
                if !paths.is_empty() {
                    let _ = drop_proxy.send_event(UserEvent::FilesDropped(paths));
                }
            }
            true
        })
        .build_as_child(&window)
        .map_err(|e| anyhow!("webview: {e}"))?;
    fill_window(&window, &webview);
    Ok((window, webview))
}
