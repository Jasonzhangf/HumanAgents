use crate::acp::build_daemon_meta;
use crate::ui_bundle::{audit_bundle_assets, bundle_assets_from_manifest};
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


/// Parses a single RFC 7233 byte range (`bytes=START-`, `bytes=START-END`, `bytes=-SUFFIX`).
/// Returns `None` when no valid single range syntax applies (serve full 200),
/// `Some(Ok((start, end_inclusive)))` for a satisfiable range, or `Some(Err(()))` for 416.
pub fn parse_single_byte_range(header_val: &str, total_len: u64) -> Option<Result<(u64, u64), ()>> {
    let trimmed = header_val.trim();
    let spec = trimmed.strip_prefix("bytes=")?.trim();
    if spec.is_empty() || spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if total_len == 0 {
        return Some(Err(()));
    }
    if start_s.is_empty() {
        let suffix = end_s.parse::<u64>().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total_len.saturating_sub(suffix);
        return Some(Ok((start, total_len - 1)));
    }
    let start = start_s.parse::<u64>().ok()?;
    if start >= total_len {
        return Some(Err(()));
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        let parsed = end_s.parse::<u64>().ok()?;
        if parsed < start {
            return Some(Err(()));
        }
        parsed.min(total_len - 1)
    };
    Some(Ok((start, end)))
}

fn build_range_not_satisfiable(total_len: u64) -> Response {
    (
        StatusCode::RANGE_NOT_SATISFIABLE,
        [
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (header::CONTENT_RANGE, format!("bytes */{total_len}")),
            (header::CONTENT_LENGTH, "0".to_string()),
        ],
    )
        .into_response()
}

pub fn serve_static_with_cache(
    ui_root: &StdPath,
    file: &str,
    content_type: &'static str,
    req_headers: Option<&HeaderMap>,
    allow_etag_cache: bool,
) -> Response {
    use std::io::{Read, Seek, SeekFrom};
    let full = ui_root.join(file);
    let Ok(meta) = fs::metadata(&full) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    if !meta.is_file() {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let total_len = meta.len();
    let etag = if allow_etag_cache {
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some(format!("W/\"{total_len:x}-{mtime:x}\""))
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
    let cache_control = if allow_etag_cache {
        "no-cache, must-revalidate"
    } else {
        "no-cache, no-store, must-revalidate"
    };
    if let Some(range_hdr) = req_headers
        .and_then(|h| h.get(header::RANGE))
        .and_then(|v| v.to_str().ok())
    {
        if let Some(parsed) = parse_single_byte_range(range_hdr, total_len) {
            let (start, end) = match parsed {
                Ok(pair) => pair,
                Err(()) => return build_range_not_satisfiable(total_len),
            };
            let chunk_len = end - start + 1;
            let Ok(mut f) = fs::File::open(&full) else {
                return (StatusCode::NOT_FOUND, "not found").into_response();
            };
            if f.seek(SeekFrom::Start(start)).is_err() {
                return build_range_not_satisfiable(total_len);
            }
            let mut buf = Vec::with_capacity(chunk_len as usize);
            if f.take(chunk_len).read_to_end(&mut buf).is_err() {
                return (StatusCode::INTERNAL_SERVER_ERROR, "range read failed").into_response();
            }
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(header::CONTENT_TYPE, content_type.parse().unwrap());
            resp_headers.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
            resp_headers.insert(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total_len}").parse().unwrap());
            resp_headers.insert(header::CONTENT_LENGTH, buf.len().to_string().parse().unwrap());
            resp_headers.insert(header::CACHE_CONTROL, cache_control.parse().unwrap());
            if let Some(tag) = etag {
                if let Ok(v) = tag.parse() {
                    resp_headers.insert(header::ETAG, v);
                }
            }
            return (StatusCode::PARTIAL_CONTENT, resp_headers, buf).into_response();
        }
    }
    match fs::read(&full) {
        Ok(bytes) => {
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(header::CONTENT_TYPE, content_type.parse().unwrap());
            resp_headers.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
            resp_headers.insert(header::CONTENT_LENGTH, bytes.len().to_string().parse().unwrap());
            resp_headers.insert(header::CACHE_CONTROL, cache_control.parse().unwrap());
            if let Some(tag) = etag {
                if let Ok(v) = tag.parse() {
                    resp_headers.insert(header::ETAG, v);
                }
            }
            (StatusCode::OK, resp_headers, bytes).into_response()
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
        let total_len = asset.bytes.len() as u64;
        let cache_control = if allow_etag_cache {
            "no-cache, must-revalidate"
        } else {
            "no-cache, no-store, must-revalidate"
        };
        if let Some(range_hdr) = req_headers
            .and_then(|h| h.get(header::RANGE))
            .and_then(|v| v.to_str().ok())
        {
            if let Some(parsed) = parse_single_byte_range(range_hdr, total_len) {
                let (start, end) = match parsed {
                    Ok(pair) => pair,
                    Err(()) => return build_range_not_satisfiable(total_len),
                };
                let slice = asset.bytes.slice((start as usize)..=(end as usize));
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(header::CONTENT_TYPE, content_type.parse().unwrap());
                resp_headers.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
                resp_headers.insert(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total_len}").parse().unwrap());
                resp_headers.insert(header::CONTENT_LENGTH, slice.len().to_string().parse().unwrap());
                resp_headers.insert(header::CACHE_CONTROL, cache_control.parse().unwrap());
                if allow_etag_cache {
                    if let Ok(v) = asset.etag.parse() {
                        resp_headers.insert(header::ETAG, v);
                    }
                }
                return (StatusCode::PARTIAL_CONTENT, resp_headers, slice).into_response();
            }
        }
        if allow_etag_cache {
            (
                [
                    (header::CONTENT_TYPE, content_type.to_string()),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    (header::CONTENT_LENGTH, total_len.to_string()),
                    (header::ETAG, asset.etag),
                    (header::CACHE_CONTROL, cache_control.to_string()),
                ],
                asset.bytes,
            )
                .into_response()
        } else {
            (
                [
                    (header::CONTENT_TYPE, content_type.to_string()),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    (header::CONTENT_LENGTH, total_len.to_string()),
                    (header::CACHE_CONTROL, cache_control.to_string()),
                ],
                asset.bytes,
            )
                .into_response()
        }
    }
}

pub async fn serve_index(State(st): State<AppState>, uri: axum::http::Uri) -> Response {
    let Some(ref ui_root) = st.ui_root else {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    };
    if !ui_root.join("v2/index.html").exists() {
        return Json(build_daemon_meta(&st.runtime, st.auth.as_ref(), true)).into_response();
    }
    let target = uri
        .query()
        .filter(|q| !q.is_empty())
        .map(|q| format!("/v2/?{q}"))
        .unwrap_or_else(|| "/v2/".to_string());
    axum::response::Redirect::temporary(&target).into_response()
}

/// Whether `/v3/` preview routes are served. Preview bundles only exist in development builds;
/// release binaries never serve `/v3/` and OTA UI bundles never include it.
pub fn ui_preview_routes_enabled() -> bool {
    cfg!(debug_assertions)
}

/// Resolution of a raw request path against the UI root before content-type / cache handling.
#[derive(Debug, PartialEq, Eq)]
pub enum UiStaticResolution {
    Serve(String),
    Redirect(&'static str),
    NotFound,
}

/// Maps `/v2/` (always) and `/v3/` (preview-enabled builds only) entry paths to their index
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
    let resolved_path = match resolve_ui_static_path(raw_path, ui_preview_routes_enabled()) {
        UiStaticResolution::Serve(path) => path,
        UiStaticResolution::Redirect(location) => {
            return axum::response::Redirect::permanent(location).into_response();
        }
        UiStaticResolution::NotFound => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };
    let content_type = ui_static_content_type(&resolved_path);
    let cache_immutable = !resolved_path.ends_with(".html") && !resolved_path.ends_with("ui-version.json");
    st.ui_cache
        .serve_static_cached(ui_root, &resolved_path, content_type, Some(&headers), cache_immutable)
}

/// Serves Android / client OTA update artifacts (`latest.json`, `*.apk`) from `<data_root>/updates/`.
pub async fn serve_update_artifact(
    State(st): State<AppState>,
    headers: HeaderMap,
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
    serve_static_with_cache(&updates_dir, &file, content_type, Some(&headers), false)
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

    #[tokio::test]
    async fn serve_static_supports_rfc7233_single_byte_range_resume() {
        use axum::body::to_bytes;
        let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
            "ha-ui-range-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        fs::write(dir.join("test.apk"), payload).unwrap();

        let full = serve_static_with_cache(&dir, "test.apk", "application/octet-stream", None, false);
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        assert_eq!(full.headers().get(header::CONTENT_LENGTH).unwrap(), "36");
        let full_body = to_bytes(full.into_body(), 1024).await.unwrap();
        assert_eq!(&full_body[..], payload);

        let mut h = HeaderMap::new();
        h.insert(header::RANGE, "bytes=0-9".parse().unwrap());
        let part = serve_static_with_cache(&dir, "test.apk", "application/octet-stream", Some(&h), false);
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 0-9/36");
        assert_eq!(part.headers().get(header::CONTENT_LENGTH).unwrap(), "10");
        assert_eq!(&to_bytes(part.into_body(), 1024).await.unwrap()[..], b"0123456789");

        let mut h2 = HeaderMap::new();
        h2.insert(header::RANGE, "bytes=10-".parse().unwrap());
        let tail = serve_static_with_cache(&dir, "test.apk", "application/octet-stream", Some(&h2), false);
        assert_eq!(tail.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(tail.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 10-35/36");
        assert_eq!(&to_bytes(tail.into_body(), 1024).await.unwrap()[..], b"ABCDEFGHIJKLMNOPQRSTUVWXYZ");

        let mut h3 = HeaderMap::new();
        h3.insert(header::RANGE, "bytes=99999-".parse().unwrap());
        let bad = serve_static_with_cache(&dir, "test.apk", "application/octet-stream", Some(&h3), false);
        assert_eq!(bad.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(bad.headers().get(header::CONTENT_RANGE).unwrap(), "bytes */36");

        let cache = UiStaticCache::default();
        let cached_part = cache.serve_static_cached(&dir, "test.apk", "application/octet-stream", Some(&h), true);
        assert_eq!(cached_part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(cached_part.headers().get(header::CONTENT_RANGE).unwrap(), "bytes 0-9/36");
        assert_eq!(&to_bytes(cached_part.into_body(), 1024).await.unwrap()[..], b"0123456789");

        fs::remove_dir_all(&dir).unwrap();
    }
}
