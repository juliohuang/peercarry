//! Cross-peer lookup, remote clipboard fetch, app launching, pinning, and entry pushing.

#[cfg(unix)]
use std::os::unix::process::CommandExt;

use futures_util::stream::{self, StreamExt};

use crate::config::AppEntry;
use crate::error::{Error, Result};
use crate::model::{Entry, Peer};

use super::Engine;

impl Engine {
    /// Find an entry locally first, then across online peers.
    pub async fn find(&self, id: &str) -> Result<Option<Entry>> {
        if let Some(entry) = self.store.get(id)? {
            return Ok(Some(entry));
        }
        Ok(self.peer_with_entry(id).await.map(|(_, entry)| entry))
    }

    /// Ask every online peer whether its store holds `id`; the first match
    /// wins. Returns the peer's address together with the entry.
    async fn peer_with_entry(&self, id: &str) -> Option<(String, Entry)> {
        let peers = crate::tailscale::peers(self.config.network.port)
            .await
            .unwrap_or_default();

        // Ask every online peer at once: done serially, one slow or offline
        // node would stall the whole lookup behind its connect timeout.
        let port = self.config.network.port;
        let id = id.to_string();
        let futs = peers.into_iter().filter(|p| p.online).map(|peer| {
            let client = &self.client;
            let id = id.clone();
            async move {
                let addr = peer.addr_with_port(port)?;
                let entries = client.list(&addr, 200).await.ok()?;
                let entry = entries.into_iter().find(|e| e.id == id)?;
                Some((addr, entry))
            }
        });

        let mut buffered = stream::iter(futs).buffer_unordered(8);
        while let Some(found) = buffered.next().await {
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Address of an online peer whose store holds `id`. Download fallback
    /// for payloads whose recorded origin address no longer serves them.
    pub(super) async fn peer_holding(&self, id: &str) -> Option<String> {
        self.peer_with_entry(id).await.map(|(addr, _)| addr)
    }

    /// Local history merged with every online peer's history.
    pub async fn list_all(&self, limit_per_peer: usize) -> Result<Vec<Entry>> {
        let local = self.store.list(limit_per_peer, None)?;
        self.client.aggregate(local, limit_per_peer).await
    }

    pub async fn peers(&self) -> Vec<Peer> {
        crate::tailscale::peers(self.config.network.port)
            .await
            .unwrap_or_default()
    }

    /// Capture only the explicitly selected, currently discovered device.
    /// Payloads remain on demand; this never writes the local clipboard.
    pub async fn fetch_clipboard(&self, node_id: &str) -> Result<Entry> {
        let peers = crate::tailscale::peers(self.config.network.port).await?;
        let matches: Vec<_> = peers.iter().filter(|p| p.node_id == node_id).collect();
        if node_id.is_empty() || matches.len() != 1 {
            return Err(Error::NotFound(
                "selected device not found or ambiguous".into(),
            ));
        }
        let peer = matches[0];
        if !peer.online {
            return Err(Error::PeerUnreachable {
                peer: peer.host.clone(),
            });
        }
        let addr = peer
            .addr_with_port(self.config.network.port)
            .ok_or_else(|| Error::PeerUnreachable {
                peer: peer.host.clone(),
            })?;
        let mut entry = self.client.capture_remote(&addr).await?;
        // The response came from this selected peer, not an arbitrary supplied URL.
        entry.origin.addr = addr;
        entry.origin.node_id = peer.node_id.clone();
        entry.origin.host = peer.host.clone();
        entry.holder = None;
        self.store.insert(&entry)?;
        Ok(entry)
    }

    /// Launch an app registered in this machine's `[[apps]]` config.
    ///
    /// Resolved against the config this process holds; the HTTP handler
    /// re-reads the file per request so `peercarry apps add` lands without a
    /// daemon restart. No path or argument ever arrives from the network.
    pub fn launch_app(&self, name: &str) -> Result<String> {
        let app = self.config.find_app(name).ok_or_else(|| {
            Error::NotFound(format!(
                "app {name:?} is not registered here - add it with `peercarry apps add`"
            ))
        })?;
        Self::spawn_app(app)
    }

    /// Start a registered app.
    ///
    /// The child outlives this process: spawned detached from our process
    /// group (Unix), with stdin closed.
    pub fn spawn_app(app: &AppEntry) -> Result<String> {
        let mut cmd = std::process::Command::new(&app.path);
        cmd.args(&app.args);
        cmd.stdin(std::process::Stdio::null());
        #[cfg(unix)]
        cmd.process_group(0);

        let child = cmd.spawn().map_err(|e| {
            Error::Io(std::io::Error::new(
                e.kind(),
                format!("cannot launch {}: {e}", app.path.display()),
            ))
        })?;
        let detail = format!("launched {} (pid {})", app.path.display(), child.id());
        tracing::info!("{detail}");
        Ok(detail)
    }

    /// Pin (or unpin) an entry on this node.
    ///
    /// A pinned entry survives `clear` and history pruning. Remote entries
    /// are first copied into the local store - pinning is a promise that this
    /// machine keeps the payload, which only makes sense if the payload lives
    /// here.
    pub async fn pin(&self, id: &str, pinned: bool) -> Result<Option<Entry>> {
        if self.store.get(id)?.is_none() {
            match self.find(id).await? {
                Some(entry) => self.store.insert(&entry)?,
                None => return Ok(None),
            }
        }
        let updated = self.store.set_pinned(id, pinned)?;
        if let Some(entry) = &updated {
            tracing::info!(
                "{} entry {}",
                if pinned { "pinned" } else { "unpinned" },
                entry.id
            );
        }
        Ok(updated)
    }

    /// Push an entry into one peer's history.
    pub async fn send_to(&self, peer: &Peer, entry: &Entry) -> Result<()> {
        let Some(addr) = peer.addr_with_port(self.config.network.port) else {
            return Err(Error::PeerUnreachable {
                peer: peer.host.clone(),
            });
        };
        self.client.push(&addr, entry).await
    }

    /// Push an entry to every online peer. Returns per-peer outcomes.
    pub async fn broadcast(&self, entry: &Entry) -> Vec<(String, Result<()>)> {
        let peers = self.peers().await;
        let mut results = Vec::new();

        for peer in peers.into_iter().filter(|p| p.online) {
            let outcome = self.send_to(&peer, entry).await;
            results.push((peer.host.clone(), outcome));
        }
        results
    }
}
