use crate::acp::build_daemon_meta;
use crate::AppState;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::fs;
use std::path::PathBuf;

pub fn serve_static(ui_root: &PathBuf, file: &str, content_type: &'static str) -> Response {
    match fs::read(ui_root.join(file)) {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

pub async fn serve_index(State(st): State<AppState>) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    };
    if !ui_root.join("index.html").exists() {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    }
    serve_static(ui_root, "index.html", "text/html; charset=utf-8")
}

pub async fn serve_app_js(State(st): State<AppState>) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return (StatusCode::NOT_FOUND, "headless daemon: UI is decoupled").into_response();
    };
    serve_static(ui_root, "app.js", "application/javascript; charset=utf-8")
}

pub async fn serve_styles_css(State(st): State<AppState>) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return (StatusCode::NOT_FOUND, "headless daemon: UI is decoupled").into_response();
    };
    serve_static(ui_root, "styles.css", "text/css; charset=utf-8")
}

pub async fn serve_ui_fallback(State(st): State<AppState>, uri: axum::http::Uri) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let raw_path = uri.path().trim_start_matches('/');
    let is_static_ext = raw_path.ends_with(".js")
        || raw_path.ends_with(".mjs")
        || raw_path.ends_with(".css")
        || raw_path.ends_with(".html")
        || raw_path.ends_with(".json")
        || raw_path.ends_with(".svg")
        || raw_path.ends_with(".png");
    if raw_path.is_empty()
        || (!is_static_ext && raw_path.starts_with("api/"))
        || raw_path.contains("..")
    {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let content_type = if raw_path.ends_with(".js") || raw_path.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if raw_path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if raw_path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if raw_path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if raw_path.ends_with(".svg") {
        "image/svg+xml"
    } else if raw_path.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    };
    serve_static(ui_root, raw_path, content_type)
}

/// Serves Android / client OTA update artifacts (`latest.json`, `*.apk`) from `<data_root>/updates/`.
pub async fn serve_update_artifact(
    State(st): State<AppState>,
    Path(file): Path<String>,
) -> Response {
    if file.is_empty() || file.contains('/') || file.contains('\\') || file.contains("..") {
        return (StatusCode::BAD_REQUEST, "invalid update filename").into_response();
    }
    let updates_dir = st.runtime.config.data_root.join("updates");
    let content_type = if file.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if file.ends_with(".apk") {
        "application/vnd.android.package-archive"
    } else {
        "application/octet-stream"
    };
    serve_static(&updates_dir, &file, content_type)
}
