use crate::acp::build_daemon_meta;
use crate::AppState;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use std::fs;
use std::path::{Path as StdPath, PathBuf};

/// Backend HTTP/API semantic version exposed to clients and UI bundles.
pub const BACKEND_API_SEMVER: &str = "1.1.0";
/// Range of UI `apiVersion` values compatible with this backend binary.
pub const BACKEND_COMPATIBLE_UI_API_RANGE: &str = ">=1.0.0 <2.0.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer { major, minor, patch })
}

/// Evaluates whitespace-separated semver clauses (`>=`, `>`, `<=`, `<`, `=`, `^`), e.g. `>=1.0.0 <2.0.0`.
pub fn semver_satisfies_range(version: &str, range: &str) -> bool {
    let Some(v) = parse_semver(version) else {
        return false;
    };
    let clauses: Vec<&str> = range.split_whitespace().collect();
    if clauses.is_empty() {
        return false;
    }
    for clause in clauses {
        if let Some(rest) = clause.strip_prefix(">=") {
            let Some(rhs) = parse_semver(rest) else { return false; };
            if v < rhs { return false; }
        } else if let Some(rest) = clause.strip_prefix("<=") {
            let Some(rhs) = parse_semver(rest) else { return false; };
            if v > rhs { return false; }
        } else if let Some(rest) = clause.strip_prefix('>') {
            let Some(rhs) = parse_semver(rest) else { return false; };
            if v <= rhs { return false; }
        } else if let Some(rest) = clause.strip_prefix('<') {
            let Some(rhs) = parse_semver(rest) else { return false; };
            if v >= rhs { return false; }
        } else if let Some(rest) = clause.strip_prefix('^') {
            let Some(rhs) = parse_semver(rest) else { return false; };
            let upper = if rhs.major > 0 {
                SemVer { major: rhs.major + 1, minor: 0, patch: 0 }
            } else {
                SemVer { major: 0, minor: rhs.minor + 1, patch: 0 }
            };
            if v < rhs || v >= upper { return false; }
        } else {
            let rest = clause.strip_prefix('=').unwrap_or(clause);
            let Some(rhs) = parse_semver(rest) else { return false; };
            if v != rhs { return false; }
        }
    }
    true
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UiBundleCheck {
    pub ok: bool,
    pub backend_api_version: String,
    pub backend_compatible_range: String,
    pub ui_version: Option<String>,
    pub ui_api_version: Option<String>,
    pub ui_compatible_api_range: Option<String>,
    pub api_incompatible: bool,
    pub missing_files: Vec<String>,
    pub reason: Option<String>,
}

/// Verifies that `ui_root` has bidirectional API version range compatibility with this backend
/// AND ships the complete pure-Rust WebAssembly UI V2 bundle (`index.html`, `ha_ui.wasm`,
/// `styles.css`, `ui-version.json`).
pub fn verify_ui_bundle(ui_root: &StdPath) -> UiBundleCheck {
    let mut missing_files = Vec::new();
    for core in ["index.html", "ha_ui.wasm", "styles.css", "ui-version.json"] {
        if !ui_root.join(core).is_file() {
            missing_files.push(core.to_string());
        }
    }

    let manifest = fs::read_to_string(ui_root.join("ui-version.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());

    let ui_version = manifest
        .as_ref()
        .and_then(|v| v.get("uiVersion").and_then(|s| s.as_str()).map(String::from));
    let ui_api_version = manifest
        .as_ref()
        .and_then(|v| v.get("apiVersion").and_then(|s| s.as_str()).map(String::from));
    let ui_compatible_api_range = manifest.as_ref().and_then(|v| {
        v.get("compatibleApiRange")
            .and_then(|s| s.as_str())
            .map(String::from)
    });

    let backend_accepts_ui = ui_api_version
        .as_deref()
        .map(|v| semver_satisfies_range(v, BACKEND_COMPATIBLE_UI_API_RANGE))
        .unwrap_or(false);
    let ui_accepts_backend = ui_compatible_api_range
        .as_deref()
        .map(|r| semver_satisfies_range(BACKEND_API_SEMVER, r))
        .unwrap_or(false);
    let api_incompatible = !(backend_accepts_ui && ui_accepts_backend);

    let ok = !api_incompatible && missing_files.is_empty();
    let reason = if ok {
        None
    } else if api_incompatible && !missing_files.is_empty() {
        Some(format!(
            "API 版本不兼容（后端 {} [兼容 {}]，前端 API {} [兼容 {}]）且缺失 {} 个资源文件",
            BACKEND_API_SEMVER,
            BACKEND_COMPATIBLE_UI_API_RANGE,
            ui_api_version.as_deref().unwrap_or("未声明"),
            ui_compatible_api_range.as_deref().unwrap_or("未声明"),
            missing_files.len()
        ))
    } else if api_incompatible {
        Some(format!(
            "API 版本不兼容（后端 {} [兼容 {}]，前端 API {} [兼容 {}]）",
            BACKEND_API_SEMVER,
            BACKEND_COMPATIBLE_UI_API_RANGE,
            ui_api_version.as_deref().unwrap_or("未声明"),
            ui_compatible_api_range.as_deref().unwrap_or("未声明"),
        ))
    } else {
        Some(format!("前端 WASM 资源缺失：{}", missing_files.join(", ")))
    };

    UiBundleCheck {
        ok,
        backend_api_version: BACKEND_API_SEMVER.to_string(),
        backend_compatible_range: BACKEND_COMPATIBLE_UI_API_RANGE.to_string(),
        ui_version,
        ui_api_version,
        ui_compatible_api_range,
        api_incompatible,
        missing_files,
        reason,
    }
}

fn render_ui_mismatch_html(check: &UiBundleCheck) -> String {
    let ui_api = check
        .ui_api_version
        .as_deref()
        .unwrap_or("缺失 ui-version.json");
    let ui_range = check
        .ui_compatible_api_range
        .as_deref()
        .unwrap_or("未声明");
    let missing_html = if check.missing_files.is_empty() {
        "<li>无</li>".to_string()
    } else {
        check
            .missing_files
            .iter()
            .map(|f| format!("<li><code>{}</code></li>", f.replace('<', "&lt;")))
            .collect::<Vec<_>>()
            .join("")
    };
    format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>HumanAgent API 兼容性与 WASM 资源校验未通过</title>
  <style>
    body {{ margin:0; background:#000000; color:#ffffff; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif; display:flex; align-items:center; justify-content:center; min-height:100vh; padding:20px; }}
    .card {{ max-width:580px; width:100%; background:#161616; border:1px solid rgba(255,255,255,0.12); border-radius:14px; padding:24px; }}
    h2 {{ margin:0 0 10px; font-size:18px; color:#ffffff; display:flex; align-items:center; gap:8px; }}
    .dot {{ width:8px; height:8px; border-radius:50%; background:#ef4444; display:inline-block; }}
    p {{ margin:6px 0; font-size:13.5px; line-height:1.6; color:#cfcfcf; }}
    code {{ background:#0a0a0a; padding:2px 6px; border-radius:4px; color:#ffffff; }}
    ul {{ margin:8px 0 16px; padding-left:20px; font-size:13px; color:#d6d6d6; }}
    button {{ background:#ffffff; color:#000000; border:none; border-radius:999px; padding:8px 16px; font-size:13px; font-weight:650; cursor:pointer; }}
  </style>
</head>
<body>
  <div class="card">
    <h2><span class="dot"></span>前端 API 兼容范围或 WASM 资源校验未通过</h2>
    <p>后端 API 版本：<code>{}</code>（兼容范围：<code>{}</code>）</p>
    <p>前端 API 版本：<code>{}</code>（兼容范围：<code>{}</code>）</p>
    <p>缺失的文件：</p>
    <ul>{}</ul>
    <p>请将完整兼容版本的 <code>docs/ui/</code>（含 <code>ha_ui.wasm</code>）同步到 <code>~/.humanagent/ui/</code> 后刷新。</p>
    <button onclick="location.reload()">重新检测并刷新</button>
  </div>
</body>
</html>"##,
        check.backend_api_version,
        check.backend_compatible_range,
        ui_api,
        ui_range,
        missing_html
    )
}

pub fn serve_static_with_cache(
    ui_root: &StdPath,
    file: &str,
    content_type: &'static str,
    req_headers: Option<&HeaderMap>,
    allow_etag_cache: bool,
) -> Response {
    let full = ui_root.join(file);
    let etag = if allow_etag_cache {
        fs::metadata(&full).ok().map(|meta| {
            let len = meta.len();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("W/\"{len:x}-{mtime:x}\"")
        })
    } else {
        None
    };
    if let (Some(ref tag), Some(hdrs)) = (&etag, req_headers) {
        if let Some(inm) = hdrs.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
            if inm.trim() == tag.as_str() {
                return (
                    StatusCode::NOT_MODIFIED,
                    [
                        (header::ETAG, tag.clone()),
                        (header::CACHE_CONTROL, "no-cache, must-revalidate".to_string()),
                    ],
                )
                    .into_response();
            }
        }
    }
    match fs::read(&full) {
        Ok(bytes) => {
            if let Some(tag) = etag {
                (
                    [
                        (header::CONTENT_TYPE, content_type.to_string()),
                        (header::ETAG, tag),
                        (header::CACHE_CONTROL, "no-cache, must-revalidate".to_string()),
                    ],
                    bytes,
                )
                    .into_response()
            } else {
                (
                    [
                        (header::CONTENT_TYPE, content_type),
                        (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
                    ],
                    bytes,
                )
                    .into_response()
            }
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[derive(Clone)]
struct CachedStaticAsset {
    stamp: (u64, u128),
    etag: String,
    bytes: axum::body::Bytes,
}

#[derive(Clone)]
struct CachedBundleCheck {
    checked_at: std::time::Instant,
    ui_root: PathBuf,
    manifest_stamp: Option<(u64, u128)>,
    wasm_stamp: Option<(u64, u128)>,
    result: UiBundleCheck,
}

/// AppState-owned static asset & bundle integrity cache (zero process-global static state).
#[derive(Default)]
pub struct UiStaticCache {
    assets: std::sync::RwLock<std::collections::HashMap<PathBuf, CachedStaticAsset>>,
    bundle_check: std::sync::RwLock<Option<CachedBundleCheck>>,
}

fn local_file_stamp(path: &std::path::Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), nanos))
}

impl UiStaticCache {
    pub fn verify_ui_bundle_cached(&self, ui_root: &std::path::Path) -> UiBundleCheck {
        const BUNDLE_VERIFY_TTL: std::time::Duration = std::time::Duration::from_secs(3);
        let manifest_stamp = local_file_stamp(&ui_root.join("ui-version.json"));
        let wasm_stamp = local_file_stamp(&ui_root.join("ha_ui.wasm"));
        {
            let guard = self.bundle_check.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard {
                if cached.ui_root == ui_root
                    && cached.manifest_stamp == manifest_stamp
                    && cached.wasm_stamp == wasm_stamp
                    && cached.result.ok
                    && cached.checked_at.elapsed() < BUNDLE_VERIFY_TTL
                {
                    return cached.result.clone();
                }
            }
        }
        let check = verify_ui_bundle(ui_root);
        if check.ok {
            let mut guard = self.bundle_check.write().unwrap_or_else(|e| e.into_inner());
            *guard = Some(CachedBundleCheck {
                checked_at: std::time::Instant::now(),
                ui_root: ui_root.to_path_buf(),
                manifest_stamp,
                wasm_stamp,
                result: check.clone(),
            });
        }
        check
    }

    pub fn serve_static_cached(
        &self,
        ui_root: &std::path::Path,
        file: &str,
        content_type: &'static str,
        req_headers: Option<&HeaderMap>,
        allow_etag_cache: bool,
    ) -> Response {
        const MAX_IN_MEM_ASSET_BYTES: u64 = 4 * 1024 * 1024;
        let full = ui_root.join(file);
        let Some(stamp) = local_file_stamp(&full) else {
            return (StatusCode::NOT_FOUND, "not found").into_response();
        };
        if stamp.0 > MAX_IN_MEM_ASSET_BYTES {
            let root_buf = ui_root.to_path_buf();
            return serve_static_with_cache(&root_buf, file, content_type, req_headers, allow_etag_cache);
        }
        let mtime_secs = (stamp.1 / 1_000_000_000) as u64;
        let computed_etag = format!("W/\"{:x}-{:x}\"", stamp.0, mtime_secs);
        if allow_etag_cache {
            if let Some(hdrs) = req_headers {
                if let Some(inm) = hdrs.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
                    if inm.trim() == computed_etag.as_str() {
                        return (
                            StatusCode::NOT_MODIFIED,
                            [
                                (header::ETAG, computed_etag),
                                (header::CACHE_CONTROL, "no-cache, must-revalidate".to_string()),
                            ],
                        )
                            .into_response();
                    }
                }
            }
        }
        let asset = {
            let guard = self.assets.read().unwrap_or_else(|e| e.into_inner());
            guard
                .get(&full)
                .filter(|a| a.stamp == stamp)
                .cloned()
        };
        let asset = match asset {
            Some(hit) => hit,
            None => {
                let Ok(raw) = fs::read(&full) else {
                    return (StatusCode::NOT_FOUND, "not found").into_response();
                };
                let built = CachedStaticAsset {
                    stamp,
                    etag: computed_etag,
                    bytes: axum::body::Bytes::from(raw),
                };
                let mut guard = self.assets.write().unwrap_or_else(|e| e.into_inner());
                if guard.len() >= 256 && !guard.contains_key(&full) {
                    guard.clear();
                }
                guard.insert(full, built.clone());
                built
            }
        };
        if allow_etag_cache {
            (
                [
                    (header::CONTENT_TYPE, content_type.to_string()),
                    (header::ETAG, asset.etag),
                    (header::CACHE_CONTROL, "no-cache, must-revalidate".to_string()),
                ],
                asset.bytes,
            )
                .into_response()
        } else {
            (
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
                ],
                asset.bytes,
            )
                .into_response()
        }
    }
}

pub async fn serve_index(State(st): State<AppState>, headers: HeaderMap) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    };
    if !ui_root.join("index.html").exists() {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    }
    let check = st.ui_cache.verify_ui_bundle_cached(ui_root);
    if !check.ok {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            render_ui_mismatch_html(&check),
        )
            .into_response();
    }
    st.ui_cache.serve_static_cached(ui_root, "index.html", "text/html; charset=utf-8", Some(&headers), false)
}

pub async fn serve_app_js(State(st): State<AppState>, headers: HeaderMap) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return (StatusCode::NOT_FOUND, "headless daemon: UI is decoupled").into_response();
    };
    if ui_root.join("app.js").is_file() {
        return st.ui_cache.serve_static_cached(
            ui_root,
            "app.js",
            "application/javascript; charset=utf-8",
            Some(&headers),
            true,
        );
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        "/* HumanAgent UI V2 runs purely on Rust WebAssembly (ha_ui.wasm) */",
    )
        .into_response()
}

pub async fn serve_styles_css(State(st): State<AppState>, headers: HeaderMap) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return (StatusCode::NOT_FOUND, "headless daemon: UI is decoupled").into_response();
    };
    st.ui_cache.serve_static_cached(ui_root, "styles.css", "text/css; charset=utf-8", Some(&headers), true)
}

pub async fn serve_ui_fallback(
    State(st): State<AppState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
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
        || raw_path.ends_with(".png")
        || raw_path.ends_with(".wasm");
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
    } else if raw_path.ends_with(".wasm") {
        "application/wasm"
    } else {
        "application/octet-stream"
    };
    st.ui_cache.serve_static_cached(ui_root, raw_path, content_type, Some(&headers), true)
}

/// Serves Android / client OTA update artifacts (`latest.json`, `*.apk`) from `<data_root>/updates/`.
pub async fn serve_update_artifact(
    State(st): State<AppState>,
    Path(file): Path<String>,
) -> Response {
    if file.is_empty() || file.contains('/') || file.contains('\\') || file.contains("..") {
        return (StatusCode::BAD_REQUEST, "invalid update filename").into_response();
    }
    let updates_dir = st.runtime.data_root().join("updates");
    let content_type = if file.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if file.ends_with(".apk") {
        "application/vnd.android.package-archive"
    } else {
        "application/octet-stream"
    };
    serve_static_with_cache(&updates_dir, &file, content_type, None, false)
}
