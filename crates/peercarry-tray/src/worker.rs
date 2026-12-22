//! Background Tokio command worker, thumbnail decoding, and update installer trigger.

use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use chrono::{Duration, Utc};
use tao::event_loop::EventLoopProxy;
use tokio::sync::mpsc::UnboundedReceiver;
use tray_icon::menu::Icon as MenuIcon;

use peercarry_core::config::Config;
use peercarry_core::engine::Engine;
use peercarry_core::model::{Entry, EntryKind};
use peercarry_core::paths;

use crate::i18n;
use crate::state::{truncate, Command, UserEvent, DEVICE_WINDOW_H, FETCH_PER_PEER};
use crate::update_install;

/// Longest edge of the preview shown inside a menu.
const MENU_THUMB_PX: u32 = 32;

async fn refresh(engine: &Engine, proxy: &EventLoopProxy<UserEvent>, loaded: &mut HashSet<String>) {
    match engine.list_all(FETCH_PER_PEER).await {
        Ok(entries) => {
            let _ = proxy.send_event(UserEvent::Entries(entries.clone()));
            load_thumbs(engine, proxy, &entries, loaded).await;
        }
        Err(e) => {
            let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                i18n::ui().err_refresh,
                &[&e.to_string()],
            )));
        }
    }
    // Which apps online peers offer; an old daemon answers with an empty
    // list, which simply hides the menu section.
    let apps = engine.client.remote_apps().await;
    let _ = proxy.send_event(UserEvent::Apps(apps));
}

/// Fetch and decode previews for the image entries on screen.
///
/// `loaded` keeps us from asking for the same bytes on every refresh: the
/// menu is rebuilt often and a preview, once shown, does not change.
async fn load_thumbs(
    engine: &Engine,
    proxy: &EventLoopProxy<UserEvent>,
    entries: &[Entry],
    loaded: &mut HashSet<String>,
) {
    // Only what the menu can show: entries inside the device window.
    let now = Utc::now();
    for entry in entries
        .iter()
        .filter(|e| now.signed_duration_since(e.created_at) <= Duration::hours(DEVICE_WINDOW_H))
    {
        if entry.kind != EntryKind::Image || entry.thumb.is_none() {
            continue;
        }
        if loaded.contains(&entry.id) {
            continue;
        }
        match engine.thumbnail_bytes(entry).await {
            Ok(Some(bytes)) => {
                if let Some(icon) = decode_icon(&bytes) {
                    loaded.insert(entry.id.clone());
                    let _ = proxy.send_event(UserEvent::Thumb(entry.id.clone(), icon));
                }
            }
            Ok(None) => {}
            Err(e) => tracing::debug!("no preview for {}: {e}", entry.id),
        }
    }
}

/// Decode a PNG preview into a menu icon, downscaled to keep menus compact.
pub(crate) fn decode_icon(png: &[u8]) -> Option<MenuIcon> {
    let image = image::load_from_memory(png).ok()?;
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return None;
    }
    let scale = (MENU_THUMB_PX as f64 / width.max(height) as f64).min(1.0);
    let tw = ((width as f64 * scale).round() as u32).max(1);
    let th = ((height as f64 * scale).round() as u32).max(1);

    let small = image::imageops::thumbnail(&image, tw, th);
    let rgba = small.into_raw();
    MenuIcon::from_rgba(rgba, tw, th).ok()
}

async fn update_application(
    engine: &Engine,
    install: bool,
    proxy: &EventLoopProxy<UserEvent>,
) -> Result<bool> {
    // Re-read only update settings; running service credentials/port stay unchanged.
    let settings = Config::load()?.updates;
    let config = peercarry_updater::UpdateConfig {
        manifest_url: settings
            .manifest_url()
            .map_err(anyhow::Error::msg)?
            .to_string(),
        public_key: settings.public_key,
    };
    let Some(release) = peercarry_updater::check(&config, env!("CARGO_PKG_VERSION")).await? else {
        let message = i18n::choose(
            "当前已是最新稳定版本",
            "Already on the latest stable version",
        );
        rfd::AsyncMessageDialog::new()
            .set_title("peercarry")
            .set_description(message)
            .show()
            .await;
        let _ = proxy.send_event(UserEvent::Status(message.into()));
        return Ok(false);
    };
    let description = format!(
        "{} → {}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        release.version,
        truncate(&release.notes, 1500)
    );
    if !install {
        rfd::AsyncMessageDialog::new()
            .set_title(i18n::choose(
                "发现新版本：使用托盘的更新并重启",
                "New release: use Update and restart in the tray",
            ))
            .set_description(&description)
            .show()
            .await;
        let _ = proxy.send_event(UserEvent::Status(format!(
            "{} {}",
            i18n::choose("可更新至", "Update available:"),
            release.version
        )));
        return Ok(false);
    }
    let answer = rfd::AsyncMessageDialog::new()
        .set_title(i18n::choose(
            "下载更新并重启？",
            "Download update and restart?",
        ))
        .set_description(&description)
        .set_buttons(rfd::MessageButtons::OkCancel)
        .show()
        .await;
    if answer != rfd::MessageDialogResult::Ok {
        return Ok(false);
    }
    let _ = proxy.send_event(UserEvent::Status(
        i18n::choose("正在下载并验证更新…", "Downloading and verifying update…").into(),
    ));
    let staged =
        peercarry_updater::stage(&config, &release, &paths::data_dir().join("updates")).await?;
    if !peercarry_core::maintenance::try_quiesce() {
        let _ = std::fs::remove_file(&staged);
        return Err(anyhow!(
            "{}",
            i18n::choose(
                "当前有请求或传输正在进行，请完成后重试",
                "Requests or transfers are active; retry once they finish"
            )
        ));
    }
    let launch = update_install::launch(
        &staged,
        &release.version,
        engine.config.network.port,
        engine.config.network.auth_token.as_deref(),
    );
    if launch.is_err() {
        peercarry_core::maintenance::resume();
    }
    launch?;
    Ok(true)
}

pub(crate) async fn command_loop(
    engine: Arc<Engine>,
    mut rx: UnboundedReceiver<Command>,
    proxy: EventLoopProxy<UserEvent>,
) {
    // Entry ids whose preview has already been fetched.
    let mut loaded: HashSet<String> = HashSet::new();

    while let Some(command) = rx.recv().await {
        match command {
            Command::Update(install) => {
                let outcome = update_application(&engine, install, &proxy).await;
                match outcome {
                    Ok(true) => {
                        let _ = proxy.send_event(UserEvent::ExitForUpdate);
                        return;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        peercarry_core::maintenance::resume();
                        let message =
                            format!("{}: {error:#}", i18n::choose("更新失败", "Update failed"));
                        rfd::AsyncMessageDialog::new()
                            .set_title("peercarry")
                            .set_description(&message)
                            .show()
                            .await;
                        let _ = proxy.send_event(UserEvent::Error(message));
                    }
                }
                let _ = proxy.send_event(UserEvent::UpdateFinished);
            }
            Command::Refresh => refresh(&engine, &proxy, &mut loaded).await,

            Command::Capture => {
                match engine.capture().await {
                    Ok(entry) => {
                        let message = if entry.deduped {
                            i18n::fill(
                                i18n::ui().already_captured,
                                &[&truncate(&entry.entry.preview, 28)],
                            )
                        } else {
                            i18n::fill(
                                i18n::ui().captured,
                                &[
                                    entry.entry.kind.as_str(),
                                    &truncate(&entry.entry.preview, 28),
                                ],
                            )
                        };
                        let _ = proxy.send_event(UserEvent::Status(message));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_capture,
                            &[&e.to_string()],
                        )));
                    }
                }
                refresh(&engine, &proxy, &mut loaded).await;
            }

            Command::Broadcast => {
                match engine.capture().await {
                    Ok(outcome) => {
                        let results = engine.broadcast(&outcome.entry).await;
                        let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
                        let total = results.len().to_string();
                        let done = ok.to_string();
                        let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                            i18n::ui().sent,
                            &[&done, &total],
                        )));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_capture,
                            &[&e.to_string()],
                        )));
                    }
                }
                refresh(&engine, &proxy, &mut loaded).await;
            }

            Command::SendFiles(paths) => {
                match engine.capture_files(&paths) {
                    Ok(outcome) => {
                        let results = engine.broadcast(&outcome.entry).await;
                        let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
                        let total = results.len().to_string();
                        let done = ok.to_string();
                        let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                            i18n::ui().sent,
                            &[&done, &total],
                        )));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_send,
                            &[&e.to_string()],
                        )));
                    }
                }
                refresh(&engine, &proxy, &mut loaded).await;
            }

            Command::Pin(id, pinned) => {
                match engine.pin(&id, pinned).await {
                    Ok(Some(entry)) => {
                        let verb = if pinned {
                            i18n::ui().pinned_ok
                        } else {
                            i18n::ui().unpinned_ok
                        };
                        let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                            verb,
                            &[&truncate(&entry.preview, 30)],
                        )));
                    }
                    Ok(None) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::ui().gone.to_string()));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_pin,
                            &[&e.to_string()],
                        )));
                    }
                }
                refresh(&engine, &proxy, &mut loaded).await;
            }

            Command::Send(id) => {
                match engine.find(&id).await {
                    Ok(Some(entry)) => {
                        let results = engine.broadcast(&entry).await;
                        let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
                        let total = results.len().to_string();
                        let done = ok.to_string();
                        let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                            i18n::ui().sent,
                            &[&done, &total],
                        )));
                    }
                    Ok(None) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::ui().gone.to_string()));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_lookup,
                            &[&e.to_string()],
                        )));
                    }
                }
                refresh(&engine, &proxy, &mut loaded).await;
            }

            Command::SetDownloadDir(path) => {
                // Persist to the config file and point the running engine at
                // the new folder, so the next pull uses it without a restart.
                let mut config = (*engine.config).clone();
                config.storage.download_dir = Some(path.clone());
                match config.save() {
                    Ok(()) => {
                        engine.set_download_dir(path.clone());
                        let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                            i18n::ui().download_set,
                            &[&path.display().to_string()],
                        )));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_save,
                            &[&e.to_string()],
                        )));
                    }
                }
            }

            Command::LaunchApp(host, app) => match engine.client.launch_on(&host, &app).await {
                Ok(_) => {
                    let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                        i18n::ui().launched,
                        &[&app, &host],
                    )));
                }
                Err(e) => {
                    let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                        i18n::ui().err_launch,
                        &[&e.to_string()],
                    )));
                }
            },

            Command::Apply(id) => {
                match engine.find(&id).await {
                    Ok(Some(entry)) => match engine.prepare(&entry).await {
                        Ok((payload, result)) => {
                            // Bytes are ready; hand the write to the main thread.
                            let _ = proxy.send_event(UserEvent::Write(Box::new(payload)));
                            let _ = proxy.send_event(UserEvent::Status(i18n::fill(
                                i18n::ui().pulled,
                                &[result.kind.as_str(), &entry.origin.host],
                            )));
                        }
                        Err(e) => {
                            let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                                i18n::ui().err_pull,
                                &[&e.to_string()],
                            )));
                        }
                    },
                    Ok(None) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::ui().gone.to_string()));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(UserEvent::Error(i18n::fill(
                            i18n::ui().err_lookup,
                            &[&e.to_string()],
                        )));
                    }
                }
            }
        }
    }
}
