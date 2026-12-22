//! Embedded desktop WebView pages, stylesheets, scripts, and locale endpoint.

use axum::http::header;
use axum::response::{Html, IntoResponse};
use axum::Json;

/// The built-in timeline page: search box over every machine's history.
/// Clipboard writes stay loopback-gated, so the page has full power only
/// in the browser of the machine running the daemon.
pub(super) async fn timeline_ui() -> Html<&'static str> {
    Html(include_str!("../../timeline.html"))
}

pub(super) async fn quick_ui() -> Html<&'static str> {
    Html(include_str!("../../quick.html"))
}

pub(super) async fn desktop_ui_style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../desktop-theme.css"),
    )
}

pub(super) async fn timeline_style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../../timeline.css"),
    )
}

pub(super) async fn timeline_script() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        concat!(
            include_str!("../../timeline/app.js"),
            "\n",
            include_str!("../../timeline/ai-alerts.js"),
            "\n",
            include_str!("../../timeline/phone-pairing.js"),
            "\n",
            include_str!("../../timeline/settings.js"),
            "\n",
            include_str!("../../timeline/workbench.js"),
        ),
    )
}

pub(super) async fn locale_ui_script() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!(
            "window.__PEERCARRY_LOCALE__ = {};\n{}\n{}",
            serde_json::to_string(&crate::locale::current_details())
                .expect("language metadata is serializable"),
            include_str!("../../ui-locale.js"),
            include_str!("../../device-preferences.js")
        ),
    )
}

pub(super) async fn desktop_language() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(crate::locale::current_details()),
    )
}

pub(super) async fn transfer_ui_script() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../../transfer-center.js"),
    )
}
