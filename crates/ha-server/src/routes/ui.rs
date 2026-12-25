use crate::acp::build_daemon_meta;
use crate::ui_bundle::{audit_bundle_assets, bundle_assets_from_manifest};
use crate::ui_mode::{read_ui_mode, ui_variants, write_ui_mode, UiVariant, UiVariants};
use crate::AppState;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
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

/// Verifies that `ui_root/v2` has bidirectional API version range compatibility with this backend
/// and contains every asset declared by `v2/ui-version.json` (`bundleAssets`, legacy flat WASM
/// bundle when the map is absent).
pub fn verify_ui_bundle(ui_root: &StdPath) -> UiBundleCheck {
    let manifest_path = ui_root.join("v2/ui-version.json");
    let manifest = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());

    let mut missing_files = Vec::new();
    match &manifest {
        Some(value) => match bundle_assets_from_manifest(value) {
            Ok(assets) => {
                missing_files.extend(audit_bundle_assets(&ui_root.join("v2"), &assets));
            }
            Err(err) => missing_files.push(format!("v2/ui-version.json: {err}")),
        },
        None if !manifest_path.is_file() => missing_files.push("v2/ui-version.json".to_string()),
        None => missing_files.push("v2/ui-version.json: invalid JSON".to_string()),
    }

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
        Some(format!("前端资源缺失：{}", missing_files.join(", ")))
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

/// AppState-owned static asset & bundle integrity cache (zero process-global static state).
#[derive(Default)]
pub struct UiStaticCache {
    assets: std::sync::RwLock<std::collections::HashMap<PathBuf, CachedStaticAsset>>,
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

/// Redirect base picked for `/`: the persisted UI selection when that bundle exists, the
/// remaining bundle as fallback, or `None` when no UI bundle is installed.
pub fn entry_ui_base(ui_root: &StdPath, mode: UiVariant) -> Option<&'static str> {
    let variants = ui_variants(ui_root);
    let preferred = match mode {
        UiVariant::Next => variants.next.then_some("/v3/"),
        UiVariant::Legacy => variants.legacy.then_some("/v2/"),
    };
    preferred.or_else(|| {
        if variants.legacy {
            Some("/v2/")
        } else if variants.next {
            Some("/v3/")
        } else {
            None
        }
    })
}

pub async fn serve_index(State(st): State<AppState>, uri: axum::http::Uri) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    };
    let mode = read_ui_mode(st.runtime.data_root());
    let Some(base) = entry_ui_base(ui_root, mode) else {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    };
    let target = uri
        .query()
        .filter(|q| !q.is_empty())
        .map(|q| format!("{base}?{q}"))
        .unwrap_or_else(|| base.to_string());
    axum::response::Redirect::temporary(&target).into_response()
}

/// The React `/v3/` bundle is served whenever it is installed under the UI root, independent of
/// debug/release build profile; OTA UI bundles only ever carry `v2/` and never include `v3/`.
pub fn ui_next_bundle_available(ui_root: &StdPath) -> bool {
    ui_root.join("v3/index.html").is_file()
}

/// Resolution of a raw request path against the UI root before content-type / cache handling.
#[derive(Debug, PartialEq, Eq)]
pub enum UiStaticResolution {
    Serve(String),
    Redirect(&'static str),
    NotFound,
}

/// Maps `/v2/` and (when the `/v3/` bundle is installed) `/v3/` entry paths to their index
/// documents, and rejects anything that is neither an allowed static asset nor an API path.
pub fn resolve_ui_static_path(raw_path: &str, preview_enabled: bool) -> UiStaticResolution {
    if raw_path == "v2" {
        return UiStaticResolution::Redirect("/v2/");
    }
    if raw_path == "v3" {
        return if preview_enabled {
            UiStaticResolution::Redirect("/v3/")
        } else {
            UiStaticResolution::NotFound
        };
    }
    if !preview_enabled && raw_path.starts_with("v3/") {
        return UiStaticResolution::NotFound;
    }
    let resolved_path = match raw_path {
        "v2/" => "v2/index.html".to_string(),
        "v3/" => "v3/index.html".to_string(),
        other => other.to_string(),
    };
    let is_static_ext = resolved_path.ends_with(".js")
        || resolved_path.ends_with(".mjs")
        || resolved_path.ends_with(".css")
        || resolved_path.ends_with(".html")
        || resolved_path.ends_with(".json")
        || resolved_path.ends_with(".svg")
        || resolved_path.ends_with(".png")
        || resolved_path.ends_with(".wasm");
    if resolved_path.is_empty()
        || (!is_static_ext && resolved_path.starts_with("api/"))
        || resolved_path.contains("..")
    {
        return UiStaticResolution::NotFound;
    }
    UiStaticResolution::Serve(resolved_path)
}

fn ui_static_content_type(resolved_path: &str) -> &'static str {
    if resolved_path.ends_with(".js") || resolved_path.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if resolved_path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if resolved_path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if resolved_path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if resolved_path.ends_with(".svg") {
        "image/svg+xml"
    } else if resolved_path.ends_with(".png") {
        "image/png"
    } else if resolved_path.ends_with(".wasm") {
        "application/wasm"
    } else {
        "application/octet-stream"
    }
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
    let next_available = ui_next_bundle_available(ui_root);
    let resolved_path = match resolve_ui_static_path(raw_path, next_available) {
        UiStaticResolution::Serve(path) => path,
        UiStaticResolution::Redirect(location) => {
            return axum::response::Redirect::permanent(location).into_response();
        }
        UiStaticResolution::NotFound => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };
    let browser_navigation = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));
    if resolved_path == "v2/index.html" && next_available && browser_navigation {
        return match fs::read_to_string(ui_root.join("v2/index.html")) {
            Ok(html) => (
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
                    (
                        header::CACHE_CONTROL,
                        "no-cache, no-store, must-revalidate".to_string(),
                    ),
                ],
                inject_legacy_ui_switcher(&html),
            )
                .into_response(),
            Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
        };
    }
    let content_type = ui_static_content_type(&resolved_path);
    let cache_immutable = !resolved_path.ends_with(".html") && !resolved_path.ends_with("ui-version.json");
    st.ui_cache
        .serve_static_cached(ui_root, &resolved_path, content_type, Some(&headers), cache_immutable)
}

/// Marker id of the floating variant switcher injected into the legacy `/v2/` document while a
/// `/v3/` bundle coexists.
pub const LEGACY_UI_SWITCHER_ID: &str = "ha-ui-variant-switcher";

/// Injects the "switch to the new UI" pill into the legacy UI document. The pill persists the
/// selection through `PUT /api/ui/mode` and then navigates to `/v3/`.
pub fn inject_legacy_ui_switcher(html: &str) -> String {
    if html.contains(LEGACY_UI_SWITCHER_ID) {
        return html.to_string();
    }
    let snippet = format!(
        r#"<script id="{LEGACY_UI_SWITCHER_ID}-script">(function(){{if(document.getElementById('{LEGACY_UI_SWITCHER_ID}'))return;function mount(){{if(document.getElementById('{LEGACY_UI_SWITCHER_ID}'))return;var b=document.createElement('button');b.type='button';b.id='{LEGACY_UI_SWITCHER_ID}';b.textContent='切换到新版 UI';b.title='切到 React 新版界面（可随时切回）';b.style.cssText='position:fixed;right:16px;bottom:16px;z-index:2147483000;padding:8px 14px;border-radius:999px;border:1px solid rgba(127,168,204,.55);background:#14171a;color:#eceef0;font:500 13px/1.2 -apple-system,BlinkMacSystemFont,"PingFang SC",sans-serif;box-shadow:0 6px 20px rgba(0,0,0,.35);cursor:pointer;opacity:.92';b.onmouseenter=function(){{b.style.opacity='1'}};b.onmouseleave=function(){{b.style.opacity='.92'}};b.onclick=function(){{b.disabled=true;b.textContent='切换中…';fetch('/api/ui/mode',{{method:'PUT',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{mode:'next'}})}}).then(function(r){{if(!r.ok)throw new Error('HTTP '+r.status);location.assign('/v3/')}}).catch(function(e){{b.disabled=false;b.textContent='切换到新版 UI';b.title='切换失败：'+e.message}})}};document.body.appendChild(b);}}if(document.body)mount();else document.addEventListener('DOMContentLoaded',mount);}})();</script>"#
    );
    match html.rfind("</body>") {
        Some(idx) => format!("{}{}{}", &html[..idx], snippet, &html[idx..]),
        None => format!("{html}{snippet}"),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiModeView {
    pub ok: bool,
    pub mode: UiVariant,
    pub active: &'static str,
    pub available: UiVariants,
}

fn ui_mode_view(data_root: &StdPath, ui_root: Option<&StdPath>) -> UiModeView {
    let mode = read_ui_mode(data_root);
    let available = ui_root.map(ui_variants).unwrap_or(UiVariants { legacy: false, next: false });
    let active = match mode {
        UiVariant::Next if available.next => "next",
        UiVariant::Legacy if available.legacy => "legacy",
        UiVariant::Next if available.legacy => "legacy",
        UiVariant::Legacy if available.next => "next",
        _ => "none",
    };
    UiModeView { ok: true, mode, active, available }
}

pub async fn get_ui_mode(State(st): State<AppState>) -> Json<UiModeView> {
    Json(ui_mode_view(
        st.runtime.data_root(),
        st.ui_root.as_deref(),
    ))
}

#[derive(Debug, Deserialize)]
pub struct SetUiModeBody {
    pub mode: String,
}

pub async fn put_ui_mode(State(st): State<AppState>, Json(body): Json<SetUiModeBody>) -> Response {
    let Some(target) = UiVariant::parse(&body.mode) else {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({
            "ok": false,
            "error": "mode must be `legacy` or `next`",
        })))
            .into_response();
    };
    let next_available = st
        .ui_root
        .as_deref()
        .is_some_and(ui_next_bundle_available);
    if target == UiVariant::Next && !next_available {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({
            "ok": false,
            "error": "new UI bundle (/v3/) is not installed on this daemon",
        })))
            .into_response();
    }
    if let Err(err) = write_ui_mode(st.runtime.data_root(), target) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({
            "ok": false,
            "error": err,
        })))
            .into_response();
    }
    Json(ui_mode_view(
        st.runtime.data_root(),
        st.ui_root.as_deref(),
    ))
    .into_response()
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_entry_and_nested_vite_assets_resolve_to_static_paths() {
        assert_eq!(
            resolve_ui_static_path("v2", true),
            UiStaticResolution::Redirect("/v2/")
        );
        assert_eq!(
            resolve_ui_static_path("v2/", true),
            UiStaticResolution::Serve("v2/index.html".to_string())
        );
        assert_eq!(
            resolve_ui_static_path("v2/assets/index-abc123.js", true),
            UiStaticResolution::Serve("v2/assets/index-abc123.js".to_string())
        );
        assert_eq!(
            resolve_ui_static_path("v2/ui-version.json", true),
            UiStaticResolution::Serve("v2/ui-version.json".to_string())
        );
        assert_eq!(
            resolve_ui_static_path("v2/../../etc/passwd", true),
            UiStaticResolution::NotFound
        );
    }

    #[test]
    fn v3_preview_routes_only_resolve_when_preview_is_enabled() {
        assert_eq!(
            resolve_ui_static_path("v3", true),
            UiStaticResolution::Redirect("/v3/")
        );
        assert_eq!(
            resolve_ui_static_path("v3/", true),
            UiStaticResolution::Serve("v3/index.html".to_string())
        );
        assert_eq!(
            resolve_ui_static_path("v3/assets/index-abc123.js", true),
            UiStaticResolution::Serve("v3/assets/index-abc123.js".to_string())
        );
        assert_eq!(resolve_ui_static_path("v3", false), UiStaticResolution::NotFound);
        assert_eq!(resolve_ui_static_path("v3/", false), UiStaticResolution::NotFound);
        assert_eq!(
            resolve_ui_static_path("v3/assets/index-abc123.js", false),
            UiStaticResolution::NotFound
        );
        assert_ne!(
            ui_static_content_type("v3/assets/index-abc123.js"),
            "application/octet-stream"
        );
    }

    #[test]
    fn entry_ui_base_prefers_selected_bundle_and_falls_back_to_installed_one() {
        let dir = std::env::temp_dir().join(format!(
            "ha-ui-entry-{}",
            uuid::Uuid::new_v4().simple()
        ));
        assert_eq!(entry_ui_base(&dir, UiVariant::Legacy), None);
        assert_eq!(entry_ui_base(&dir, UiVariant::Next), None);

        fs::create_dir_all(dir.join("v2")).expect("create v2");
        fs::write(dir.join("v2/index.html"), "<html>legacy</html>").expect("write legacy");
        assert_eq!(entry_ui_base(&dir, UiVariant::Legacy), Some("/v2/"));
        assert_eq!(entry_ui_base(&dir, UiVariant::Next), Some("/v2/"));

        fs::create_dir_all(dir.join("v3")).expect("create v3");
        fs::write(dir.join("v3/index.html"), "<html>next</html>").expect("write next");
        assert_eq!(entry_ui_base(&dir, UiVariant::Legacy), Some("/v2/"));
        assert_eq!(entry_ui_base(&dir, UiVariant::Next), Some("/v3/"));

        fs::remove_dir_all(dir.join("v2")).expect("remove v2");
        assert_eq!(entry_ui_base(&dir, UiVariant::Legacy), Some("/v3/"));
        assert_eq!(entry_ui_base(&dir, UiVariant::Next), Some("/v3/"));
        fs::remove_dir_all(&dir).expect("cleanup entry dir");
    }

    #[test]
    fn legacy_switcher_injection_is_idempotent_and_inserted_before_body_close() {
        let html = "<!doctype html><html><body><div id=\"legacy\"></div></body></html>";
        let once = inject_legacy_ui_switcher(html);
        assert!(once.contains(&format!("<script id=\"{LEGACY_UI_SWITCHER_ID}-script\">")));
        assert!(once.contains(&format!("b.id='{LEGACY_UI_SWITCHER_ID}'")));
        assert!(once.find(LEGACY_UI_SWITCHER_ID).unwrap() < once.find("</body>").unwrap());
        assert!(once.ends_with("</body></html>"));
        assert_eq!(
            inject_legacy_ui_switcher(&once),
            once,
            "re-injecting an already instrumented document must be a no-op"
        );
        let fragment = inject_legacy_ui_switcher("<div>x</div>");
        assert!(fragment.starts_with("<div>x</div>"));
        assert!(fragment.contains(LEGACY_UI_SWITCHER_ID));
    }

    #[test]
    fn verify_ui_bundle_accepts_nested_manifest_and_rejects_mismatched_or_escaping_assets() {
        let dir = std::env::temp_dir().join(format!(
            "ha-ui-verify-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let v2 = dir.join("v2");
        fs::create_dir_all(v2.join("assets")).expect("create v2 dir");
        fs::write(v2.join("index.html"), "<html>react</html>").expect("write index");
        fs::write(v2.join("assets/index-abc.js"), "console.log(1)").expect("write js");
        let manifest = serde_json::json!({
            "uiVersion": "2.1.0-react",
            "apiVersion": "1.1.0",
            "compatibleApiRange": ">=1.0.0 <2.0.0",
            "buildId": "0123456789abcdef",
            "bundleAssets": {
                "index.html": { "bytes": 18 },
                "assets/index-abc.js": { "bytes": 14 }
            }
        });
        fs::write(
            v2.join("ui-version.json"),
            serde_json::to_string_pretty(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");
        let ok = verify_ui_bundle(&dir);
        assert!(ok.ok, "nested manifest bundle must verify: {ok:?}");
        assert!(ok.missing_files.is_empty(), "{:?}", ok.missing_files);

        fs::write(v2.join("assets/index-abc.js"), "console.log(12345)").expect("grow js");
        let drifted = verify_ui_bundle(&dir);
        assert!(!drifted.ok);
        assert!(
            drifted
                .missing_files
                .iter()
                .any(|row| row.contains("assets/index-abc.js") && row.contains("!= manifest 14")),
            "{:?}",
            drifted.missing_files
        );

        let traversal = serde_json::json!({
            "uiVersion": "2.1.0-react",
            "apiVersion": "1.1.0",
            "compatibleApiRange": ">=1.0.0 <2.0.0",
            "bundleAssets": {
                "index.html": { "bytes": 18 },
                "../escape.js": { "bytes": 1 }
            }
        });
        fs::write(
            v2.join("ui-version.json"),
            serde_json::to_string_pretty(&traversal).expect("serialize traversal manifest"),
        )
        .expect("write traversal manifest");
        let rejected = verify_ui_bundle(&dir);
        assert!(!rejected.ok);
        assert!(
            rejected
                .missing_files
                .iter()
                .any(|row| row.contains("ui-version.json") && row.contains("non-canonical")),
            "{:?}",
            rejected.missing_files
        );

        fs::remove_dir_all(&dir).expect("cleanup temp bundle dir");
    }
}
