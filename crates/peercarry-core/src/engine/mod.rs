//! High level operations shared by the CLI and the tray app.
//!
//! Nothing in this module touches the clipboard unless you call it: peercarry
//! is strictly pull/push on demand.

mod apply;
mod capture;
mod peers;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use sha2::{Digest, Sha256};

use crate::client::PeerClient;
use crate::config::Config;
use crate::error::Result;
use crate::model::{Entry, EntryKind, Origin};
use crate::store::Store;

pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Outcome of applying an entry to the local clipboard.
#[derive(Debug, Clone)]
pub struct ApplyResult {
    pub kind: EntryKind,
    /// Human readable summary, e.g. `3 files -> ~/Downloads/peercarry`.
    pub detail: String,
    /// Local paths involved (downloaded files).
    pub paths: Vec<PathBuf>,
}

/// Content resolved and ready to be written to the clipboard.
///
/// Splitting this from the write itself lets a UI do all the async work on a
/// background task and apply the result on the main thread, which is what
/// macOS wants for pasteboard access.
#[derive(Debug, Clone)]
pub enum ClipboardWrite {
    Text(String),
    Image {
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    Files(Vec<PathBuf>),
}

/// What a capture produced.
#[derive(Debug, Clone)]
pub struct CaptureOutcome {
    /// The entry in the history: newly created, or the one already holding
    /// this content.
    pub entry: Entry,
    /// `true` when the content was already held by a pinned entry, so the
    /// existing record was kept instead of writing a fresh one.
    pub deduped: bool,
}

pub struct Engine {
    pub config: Arc<Config>,
    pub store: Arc<Store>,
    pub client: PeerClient,
    /// Identity stamped on entries captured here. Filled by the daemon; the
    /// CLI falls back to a locally built one.
    pub origin: Origin,
    /// Runtime override of `storage.download_dir`, so a folder picked in the
    /// tray takes effect on the next pull instead of after a restart.
    download_dir: RwLock<Option<PathBuf>>,
}

impl Engine {
    pub fn new(config: Arc<Config>, store: Arc<Store>, origin: Origin) -> Result<Self> {
        let client = PeerClient::new(&config)?;
        Ok(Self {
            config,
            store,
            client,
            origin,
            download_dir: RwLock::new(None),
        })
    }

    /// Override where pulled files land; see [`Engine::download_dir`].
    pub fn set_download_dir(&self, dir: PathBuf) {
        if let Some(parent) = dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::create_dir_all(&dir);
        *self.download_dir.write().expect("download_dir lock") = Some(dir);
    }

    /// Drop the runtime override so `storage.download_dir` from the config
    /// applies again (the settings page clears it when the field is empty).
    pub fn clear_download_dir(&self) {
        *self.download_dir.write().expect("download_dir lock") = None;
    }

    /// Directory receiving pulled files: the runtime override if one was set,
    /// otherwise the config value, otherwise the platform default.
    pub fn download_dir(&self) -> PathBuf {
        self.download_dir
            .read()
            .expect("download_dir lock")
            .clone()
            .unwrap_or_else(|| self.config.download_dir())
    }

    /// Origin for CLI invocations that run without a daemon.
    ///
    /// The address must be the Tailscale IP, not loopback: it is what peers
    /// later use to fetch blobs for entries captured here.
    pub async fn local_origin(config: &Config) -> Origin {
        let ip = crate::tailscale::self_ipv4().await.ok().flatten();
        let addr = match ip {
            Some(ip) => format!("http://{ip}:{}", config.network.port),
            None => {
                tracing::warn!(
                    "no Tailscale IPv4 found; entries captured now may not be pullable by peers"
                );
                format!("http://127.0.0.1:{}", config.network.port)
            }
        };
        let node = crate::tailscale::self_node().await.ok().flatten();

        Origin {
            host: config.display_name(),
            node_id: node.and_then(|n| n.id).unwrap_or_default(),
            addr,
            os: crate::server::os_label().to_string(),
        }
    }
}

/// Decode a PNG buffer into clipboard-ready RGBA.
pub fn decode_png(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let img = image::load_from_memory(bytes)?.to_rgba8();
    let (width, height) = (img.width() as usize, img.height() as usize);
    Ok((width, height, img.into_raw()))
}
