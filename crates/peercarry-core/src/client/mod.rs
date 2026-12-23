//! HTTP client used to talk to other nodes.

mod download;
mod fs;
#[cfg(test)]
mod tests;

use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use reqwest::StatusCode;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::model::Entry;
use crate::protocol;

pub use fs::unique_path;

pub struct PeerClient {
    http: reqwest::Client,
    pub(super) transfer_http: reqwest::Client,
    pub(super) token: Option<String>,
    port: u16,
    concurrency: usize,
    pub(super) max_transfer_bytes: u64,
    pub(super) transfer_idle_timeout: Duration,
    pub(super) transfer_prepare_timeout_secs: u64,
}

impl PeerClient {
    pub fn new(config: &Config) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(config.network.connect_timeout_secs))
            .timeout(Duration::from_secs(config.network.request_timeout_secs))
            // Tailnet traffic is already encrypted end to end and proxied
            // connections cannot reach 100.x addresses anyway. Honouring
            // HTTP_PROXY here would break pulls on machines with a system
            // proxy, so dial peers directly.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::Network(format!("cannot build client: {e}")))?;
        let transfer_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(config.network.connect_timeout_secs))
            .no_proxy()
            .build()
            .map_err(|e| Error::Network(format!("cannot build transfer client: {e}")))?;

        Ok(Self {
            http,
            transfer_http,
            token: config.network.auth_token.clone(),
            port: config.network.port,
            concurrency: config.network.discovery_concurrency.max(1),
            max_transfer_bytes: config.limits.max_transfer_bytes,
            transfer_idle_timeout: Duration::from_secs(
                config.network.transfer_idle_timeout_secs.max(1),
            ),
            transfer_prepare_timeout_secs: config.network.transfer_prepare_timeout_secs.max(1),
        })
    }

    pub(super) fn build_request(
        &self,
        client: &reqwest::Client,
        method: reqwest::Method,
        url: &str,
    ) -> reqwest::RequestBuilder {
        let mut req = client.request(method, url);
        if let Some(token) = &self.token {
            if !token.is_empty() {
                req = req.header(protocol::TOKEN_HEADER, token);
            }
        }
        req
    }

    fn request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        self.build_request(&self.http, method, url)
    }

    pub async fn hello(&self, addr: &str) -> Result<protocol::HelloResponse> {
        let url = format!("{}/v1/hello", addr.trim_end_matches('/'));
        let resp = self.request(reqwest::Method::GET, &url).send().await?;
        if !resp.status().is_success() {
            if matches!(
                resp.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) {
                return Err(Error::Unauthorized);
            }
            if resp.status() == StatusCode::NOT_FOUND {
                return Err(Error::NotFound(format!("peer hello endpoint on {addr}")));
            }
            if resp.status().is_client_error() {
                return Err(Error::Network(format!(
                    "peer {addr} rejected hello: {}",
                    resp.status()
                )));
            }
            return Err(Error::PeerUnreachable {
                peer: addr.to_string(),
            });
        }
        let hello: protocol::HelloResponse = resp.json().await?;
        if hello.protocol != protocol::PROTOCOL_VERSION {
            return Err(Error::Network(format!(
                "unsupported peer protocol {}; expected {} (update both devices)",
                hello.protocol,
                protocol::PROTOCOL_VERSION
            )));
        }
        Ok(hello)
    }

    /// Explicitly request a fresh capture; never substitutes an old history item.
    pub async fn capture_remote(&self, addr: &str) -> Result<Entry> {
        let url = format!("{}/v1/actions/capture", addr.trim_end_matches('/'));
        let response = self.request(reqwest::Method::POST, &url).send().await?;
        if !response.status().is_success() {
            let reason = match response.status() {
                StatusCode::FORBIDDEN => "enable node.allow_remote_capture on the selected device",
                StatusCode::UNAUTHORIZED => "device authentication failed",
                StatusCode::NOT_FOUND => "update peercarry on the selected device",
                StatusCode::UNPROCESSABLE_ENTITY => "remote clipboard is empty or unavailable",
                _ => "remote clipboard capture failed",
            };
            return Err(Error::Network(format!("{}: {reason}", response.status())));
        }
        Ok(response.json().await?)
    }

    /// Probe a peer without parsing a body - cheaper than `hello`.
    pub async fn is_alive(&self, addr: &str) -> bool {
        match self.hello(addr).await {
            Ok(_) => true,
            Err(e) => {
                tracing::debug!("peer {addr} not responding: {e}");
                false
            }
        }
    }

    /// Names of the apps a peer offers for launching.
    pub async fn apps(&self, addr: &str) -> Result<Vec<String>> {
        let url = format!("{}/v1/apps", addr.trim_end_matches('/'));
        let resp = self.request(reqwest::Method::GET, &url).send().await?;
        if !resp.status().is_success() {
            return Err(Error::Network(format!(
                "app list failed: {}",
                resp.status()
            )));
        }
        Ok(resp.json().await?)
    }

    /// Ask a peer to launch one of its registered apps.
    pub async fn launch(&self, addr: &str, name: &str) -> Result<String> {
        let url = format!("{}/v1/actions/launch", addr.trim_end_matches('/'));
        let resp = self
            .request(reqwest::Method::POST, &url)
            .json(&protocol::LaunchRequest {
                name: name.to_string(),
            })
            .send()
            .await?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !resp.status().is_success() {
            return Err(Error::Network(format!(
                "launch rejected by {addr}: {} (is the app registered and \
                 node.allow_remote_launch enabled there?)",
                resp.status()
            )));
        }
        Ok(resp.json::<protocol::ActionResult>().await?.detail)
    }

    /// Launch a registered app on the online peer whose host or DNS name
    /// contains `host`.
    pub async fn launch_on(&self, host: &str, name: &str) -> Result<String> {
        let needle = host.to_lowercase();
        let peers = crate::tailscale::peers(self.port).await?;
        let peer = peers
            .into_iter()
            .find(|p| {
                p.online
                    && (p.host.to_lowercase().contains(&needle)
                        || p.dns_name.to_lowercase().contains(&needle))
            })
            .ok_or_else(|| Error::PeerUnreachable {
                peer: host.to_string(),
            })?;
        let addr = peer
            .addr_with_port(self.port)
            .ok_or_else(|| Error::PeerUnreachable {
                peer: peer.host.clone(),
            })?;
        self.launch(&addr, name).await
    }

    /// Launchable apps advertised by every online peer that registered at
    /// least one, sorted by host. Offline or unreachable peers are skipped.
    pub async fn remote_apps(&self) -> Vec<(String, Vec<String>)> {
        let peers = crate::tailscale::peers(self.port).await.unwrap_or_default();

        let futs = peers.into_iter().filter(|p| p.online).map(|peer| {
            let client = &self;
            async move {
                let addr = peer.addr_with_port(client.port)?;
                let apps = client.apps(&addr).await.ok()?;
                (!apps.is_empty()).then(|| (peer.host.clone(), apps))
            }
        });

        let mut buffered = stream::iter(futs).buffer_unordered(self.concurrency);
        let mut out = Vec::new();
        while let Some(item) = buffered.next().await {
            if let Some(item) = item {
                out.push(item);
            }
        }
        out.sort();
        out
    }

    pub async fn list(&self, addr: &str, limit: usize) -> Result<Vec<Entry>> {
        let url = protocol::list_url(addr, Some(limit));
        let resp = self.request(reqwest::Method::GET, &url).send().await?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !resp.status().is_success() {
            return Err(Error::Network(format!(
                "peer {} returned {}",
                addr,
                resp.status()
            )));
        }
        Ok(resp.json().await?)
    }

    /// Push an entry into a peer's history.
    pub async fn push(&self, addr: &str, entry: &Entry) -> Result<()> {
        let url = format!("{}/v1/entries", addr.trim_end_matches('/'));
        let resp = self
            .request(reqwest::Method::POST, &url)
            .json(entry)
            .send()
            .await?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !resp.status().is_success() {
            return Err(Error::Network(format!(
                "peer {} rejected push: {}",
                addr,
                resp.status()
            )));
        }
        Ok(())
    }

    /// Fetch an image blob.
    /// Image preview for one entry, served by whichever node knows it.
    pub async fn fetch_thumb(&self, addr: &str, id: &str) -> Result<Vec<u8>> {
        let url = format!("{}/v1/entries/{}/thumb", addr.trim_end_matches('/'), id);
        let resp = self.request(reqwest::Method::GET, &url).send().await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(Error::NotFound(format!("preview for {id} on {addr}")));
        }
        if !resp.status().is_success() {
            return Err(Error::Network(format!(
                "preview fetch failed: {}",
                resp.status()
            )));
        }
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn fetch_blob(&self, addr: &str, hash: &str) -> Result<Vec<u8>> {
        let url = format!("{}/v1/blobs/{}", addr.trim_end_matches('/'), hash);
        let resp = self.request(reqwest::Method::GET, &url).send().await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Err(Error::NotFound(format!("blob {hash} on {addr}")));
        }
        if !resp.status().is_success() {
            return Err(Error::Network(format!(
                "blob fetch failed: {}",
                resp.status()
            )));
        }
        Ok(resp.bytes().await?.to_vec())
    }

    /// Query every online peer in parallel and merge their histories.
    ///
    /// Offline or unreachable peers are skipped rather than failing the call -
    /// a laptop that is asleep should not break the list on every other node.
    pub async fn aggregate(&self, local: Vec<Entry>, limit_per_peer: usize) -> Result<Vec<Entry>> {
        let peers = crate::tailscale::peers(self.port).await.unwrap_or_default();
        let online: Vec<_> = peers.into_iter().filter(|p| p.online).collect();

        if online.is_empty() {
            return Ok(local);
        }

        let mut merged = local;
        let limit = limit_per_peer;
        let futs = online.into_iter().map(|peer| {
            let client = &self;
            async move {
                let Some(addr) = peer.addr_with_port(client.port) else {
                    return (
                        peer.host.clone(),
                        Err(Error::PeerUnreachable {
                            peer: peer.host.clone(),
                        }),
                    );
                };
                let result = client.list(&addr, limit).await;
                (peer.host.clone(), result)
            }
        });

        let mut buffered = stream::iter(futs).buffer_unordered(self.concurrency);
        while let Some((host, result)) = buffered.next().await {
            match result {
                Ok(entries) => merged.extend(entries.into_iter().map(|mut e| {
                    e.holder = Some(host.clone());
                    e
                })),
                Err(e) => tracing::debug!("skipping peer {host}: {e}"),
            }
        }

        merged.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        merged.dedup_by(|a, b| a.id == b.id);
        Ok(merged)
    }
}
