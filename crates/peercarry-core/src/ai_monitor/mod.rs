//! Bounded peer polling and explicitly enabled local AI alerts. No model calls.

mod http;
mod poll;
mod state;
#[cfg(test)]
mod tests;

use axum::http::StatusCode;
use axum::response::IntoResponse;

pub use http::{bind_tool, overview, receiver, tools};
pub use poll::run;
pub(crate) use state::published_selection;
pub use state::take_alert;

pub async fn local_gate(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let local = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|c| c.0.ip().is_loopback());
    let host = request
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let authority = host.parse::<axum::http::uri::Authority>().ok();
    let allowed = authority.as_ref().is_some_and(|a| {
        a.host() == "localhost"
            || a.host()
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    let origin_ok = request
        .headers()
        .get("origin")
        .map(|v| v.to_str().ok() == Some(format!("http://{host}").as_str()))
        .unwrap_or(true);
    if !local || !allowed || !origin_ok {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}
