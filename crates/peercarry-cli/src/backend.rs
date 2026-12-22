//! Local daemon HTTP client and direct-store fallback backend.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use peercarry_core::client::PeerClient;
use peercarry_core::config::Config;
use peercarry_core::engine::{CaptureOutcome, Engine};
use peercarry_core::model::Entry;
use peercarry_core::protocol::{ActionResult, ApplyRequest, PinRequest, SendRequest, SendResult};
use peercarry_core::store::Store;

/// A daemon reachable on loopback.
pub(crate) struct LocalDaemon {
    base: String,
    http: reqwest::Client,
    token: Option<String>,
}

impl LocalDaemon {
    pub(crate) async fn discover(port: u16, token: Option<String>) -> Option<Self> {
        let base = format!("http://127.0.0.1:{port}");

        // Discovery has to be quick: when no daemon is running we fall back to
        // opening the store directly, and a slow probe would delay every
        // command. Loopback: never route through a system proxy.
        let probe = reqwest::Client::builder()
            .timeout(Duration::from_millis(700))
            .no_proxy()
            .build()
            .ok()?;
        let resp = probe.get(format!("{base}/v1/hello")).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }

        // Real requests get a generous timeout: actions such as `pin` or
        // `apply` may have to fan out to peers across the tailnet first.
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .no_proxy()
            .build()
            .ok()?;
        Some(Self { base, http, token })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut req = self.http.request(method, format!("{}{}", self.base, path));
        if let Some(token) = &self.token {
            if !token.is_empty() {
                req = req.header(peercarry_core::protocol::TOKEN_HEADER, token);
            }
        }
        req
    }

    pub(crate) async fn capture(&self) -> Result<CaptureOutcome> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/capture")
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("capture failed: {body}"));
        }
        // The dedup flag is in a header so the body shape stays the same for
        // older clients that do not know about it.
        let deduped = resp
            .headers()
            .get(peercarry_core::protocol::DEDUPED_HEADER)
            .is_some();
        let entry: Entry = resp.json().await?;
        Ok(CaptureOutcome { entry, deduped })
    }

    /// Capture explicit files (not the clipboard) into the daemon's history.
    pub(crate) async fn capture_files(&self, paths: &[PathBuf]) -> Result<CaptureOutcome> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/capture-files")
            .json(&peercarry_core::protocol::CaptureFilesRequest {
                paths: paths
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect(),
            })
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("capture-files failed: {body}"));
        }
        let deduped = resp
            .headers()
            .get(peercarry_core::protocol::DEDUPED_HEADER)
            .is_some();
        let entry: Entry = resp.json().await?;
        Ok(CaptureOutcome { entry, deduped })
    }

    pub(crate) async fn apply(&self, request: &ApplyRequest) -> Result<ActionResult> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/apply")
            .json(request)
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("apply failed: {body}"));
        }
        Ok(resp.json().await?)
    }

    pub(crate) async fn send(&self, request: &SendRequest) -> Result<SendResult> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/send")
            .json(request)
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("send failed: {body}"));
        }
        Ok(resp.json().await?)
    }

    pub(crate) async fn list(&self, limit: usize) -> Result<Vec<Entry>> {
        let resp = self
            .request(reqwest::Method::GET, &format!("/v1/entries?limit={limit}"))
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            return Err(anyhow!("list failed: {}", resp.status()));
        }
        Ok(resp.json().await?)
    }

    pub(crate) async fn delete(&self, id: &str) -> Result<bool> {
        let resp = self
            .request(reqwest::Method::DELETE, &format!("/v1/entries/{id}"))
            .send()
            .await
            .context("cannot reach the local daemon")?;
        Ok(resp.status().is_success())
    }

    /// Image preview bytes, or an error when the entry has none.
    pub(crate) async fn thumb(&self, id: &str) -> Result<Vec<u8>> {
        let resp = self
            .request(reqwest::Method::GET, &format!("/v1/entries/{id}/thumb"))
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            return Err(anyhow!(
                "no preview for {}: {}",
                &id[..8.min(id.len())],
                resp.status()
            ));
        }
        Ok(resp.bytes().await?.to_vec())
    }

    pub(crate) async fn clear(&self) -> Result<usize> {
        let entries = self.list(usize::MAX).await?;
        let mut removed = 0;
        for entry in entries.into_iter().filter(|e| !e.pinned) {
            if self.delete(&entry.id).await.unwrap_or(false) {
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub(crate) async fn dedupe(&self) -> Result<usize> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/dedupe")
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("dedupe failed: {body}"));
        }
        let value: serde_json::Value = resp.json().await?;
        Ok(value.get("removed").and_then(|v| v.as_u64()).unwrap_or(0) as usize)
    }

    /// Launch a locally registered app through the daemon, so the process
    /// lands in the daemon's desktop session rather than this terminal's.
    pub(crate) async fn launch(&self, name: &str) -> Result<String> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/launch")
            .json(&peercarry_core::protocol::LaunchRequest {
                name: name.to_string(),
            })
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("launch failed: {body}"));
        }
        Ok(resp.json::<ActionResult>().await?.detail)
    }

    pub(crate) async fn pin(&self, id: &str, pinned: bool) -> Result<Entry> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/actions/pin")
            .json(&PinRequest {
                id: id.to_string(),
                pinned,
            })
            .send()
            .await
            .context("cannot reach the local daemon")?;
        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("pin failed: {body}"));
        }
        Ok(resp.json().await?)
    }
}

pub(crate) enum Backend {
    Daemon(LocalDaemon),
    Direct(Arc<Engine>),
}

impl Backend {
    pub(crate) async fn connect(config: &Config) -> Result<Self> {
        if let Some(daemon) =
            LocalDaemon::discover(config.network.port, config.network.auth_token.clone()).await
        {
            return Ok(Backend::Daemon(daemon));
        }

        // No daemon: take the store ourselves. This fails while a daemon holds
        // the lock, which is exactly the case handled above.
        match Store::open_default() {
            Ok(store) => {
                let origin = Engine::local_origin(config).await;
                let engine = Engine::new(Arc::new(config.clone()), Arc::new(store), origin)?;
                Ok(Backend::Direct(Arc::new(engine)))
            }
            Err(e) => Err(anyhow!(
                "no local daemon on port {} and the store could not be opened ({e}). \
                 Start `peercarry serve` in another terminal.",
                config.network.port
            )),
        }
    }

    /// Local history merged with every online peer's history.
    pub(crate) async fn list(&self, config: &Config, limit: usize) -> Result<Vec<Entry>> {
        let local = match self {
            Backend::Daemon(daemon) => daemon.list(limit).await?,
            Backend::Direct(engine) => engine.store.list(limit, None)?,
        };
        let client = PeerClient::new(config)?;
        Ok(client.aggregate(local, limit).await?)
    }

    pub(crate) async fn dedupe(&self) -> Result<usize> {
        match self {
            Backend::Daemon(daemon) => daemon.dedupe().await,
            Backend::Direct(engine) => engine.dedupe().map_err(Into::into),
        }
    }
}
