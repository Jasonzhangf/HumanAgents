use crate::acp::build_daemon_meta;
use crate::AppState;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Component, Path as StdPath, PathBuf};

/// Frontend-backend UI contract version. Must match `docs/ui/ui-version.json` (`uiVersion`).
pub const EXPECTED_UI_VERSION: &str = "2026.12.05.1";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UiBundleCheck {
    pub ok: bool,
    pub expected_ui_version: String,
    pub actual_ui_version: Option<String>,
    pub version_mismatch: bool,
    pub missing_files: Vec<String>,
    pub reason: Option<String>,
}

fn normalize_rel_path(base_dir: &StdPath, rel_spec: &str) -> Option<PathBuf> {
    let clean_spec = rel_spec.split('?').next().unwrap_or(rel_spec);
    let joined = base_dir.join(clean_spec);
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(p) => out.push(p),
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

fn extract_relative_es_imports(js_source: &str) -> Vec<String> {
    let mut specs = Vec::new();
    let bytes = js_source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Look for `from` keyword followed by quote or `import(` / `import "`
        let slice = &js_source[i..];
        let matched = if slice.starts_with("from ")
            || slice.starts_with("from\t")
            || slice.starts_with("from\n")
            || slice.starts_with("from'")
            || slice.starts_with("from\"")
        {
            Some(4usize)
        } else if slice.starts_with("import ") || slice.starts_with("import(") {
            Some(6usize)
        } else {
            None
        };
        if let Some(advance) = matched {
            let mut j = i + advance;
            while j < bytes.len()
                && matches!(bytes[j], b' ' | b'\t' | b'\r' | b'\n' | b'(')
            {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'\'' || bytes[j] == b'"') {
                let quote = bytes[j];
                let start = j + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != quote && bytes[end] != b'\n' {
                    end += 1;
                }
                if end < bytes.len() && bytes[end] == quote {
                    let spec = &js_source[start..end];
                    if (spec.starts_with("./") || spec.starts_with("../"))
                        && (spec.ends_with(".js") || spec.ends_with(".mjs"))
                    {
                        specs.push(spec.to_string());
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        // Advance to next char boundary safely
        i += js_source[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    specs
}

/// Verifies that `ui_root` matches `EXPECTED_UI_VERSION` and has no missing core assets or broken
/// relative ES module imports reachable from `app.js`.
pub fn verify_ui_bundle(ui_root: &StdPath) -> UiBundleCheck {
    let mut missing_files = Vec::new();
    for core in ["index.html", "app.js", "styles.css", "ui-version.json"] {
        if !ui_root.join(core).is_file() {
            missing_files.push(core.to_string());
        }
    }

    let actual_ui_version = fs::read_to_string(ui_root.join("ui-version.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| v.get("uiVersion").and_then(|s| s.as_str()).map(String::from));

    let version_mismatch = actual_ui_version.as_deref() != Some(EXPECTED_UI_VERSION);

    // Recursively check relative ES module imports starting from app.js
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    let entry = PathBuf::from("app.js");
    if ui_root.join(&entry).is_file() {
        visited.insert(entry.clone());
        queue.push_back(entry);
    }
    let mut missing_set: HashSet<String> = missing_files.iter().cloned().collect();
    while let Some(rel_file) = queue.pop_front() {
        let Ok(content) = fs::read_to_string(ui_root.join(&rel_file)) else {
            continue;
        };
        let parent = rel_file.parent().unwrap_or_else(|| StdPath::new(""));
        for spec in extract_relative_es_imports(&content) {
            let Some(target_rel) = normalize_rel_path(parent, &spec) else {
                continue;
            };
            if !ui_root.join(&target_rel).is_file() {
                let s = target_rel.to_string_lossy().replace('\\', "/");
                if missing_set.insert(s.clone()) {
                    missing_files.push(s);
                }
            } else if visited.insert(target_rel.clone()) {
                queue.push_back(target_rel);
            }
        }
    }

    let ok = !version_mismatch && missing_files.is_empty();
    let reason = if ok {
        None
    } else if version_mismatch && !missing_files.is_empty() {
        Some(format!(
            "前端版本不匹配（期望 {EXPECTED_UI_VERSION}，实际 {}）且缺失 {} 个资源文件",
            actual_ui_version.as_deref().unwrap_or("未声明"),
            missing_files.len()
        ))
    } else if version_mismatch {
        Some(format!(
            "前端版本不匹配（后端期望 {EXPECTED_UI_VERSION}，当前 UI 目录为 {}）",
            actual_ui_version.as_deref().unwrap_or("未声明")
        ))
    } else {
        Some(format!("前端资源缺失：{}", missing_files.join(", ")))
    };

    UiBundleCheck {
        ok,
        expected_ui_version: EXPECTED_UI_VERSION.to_string(),
        actual_ui_version,
        version_mismatch,
        missing_files,
        reason,
    }
}

fn render_ui_mismatch_html(check: &UiBundleCheck) -> String {
    let actual = check
        .actual_ui_version
        .as_deref()
        .unwrap_or("缺失 ui-version.json");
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
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>HumanAgent 前端版本校验未通过</title>
  <style>
    body {{ margin:0; background:#0f1117; color:#e6e9f2; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif; display:flex; align-items:center; justify-content:center; min-height:100vh; padding:20px; }}
    .card {{ max-width:560px; width:100%; background:#171a22; border:1px solid #2e3445; border-radius:12px; padding:24px; }}
    h2 {{ margin:0 0 10px; font-size:18px; color:#fbbf24; }}
    p {{ margin:6px 0; font-size:13.5px; line-height:1.6; color:#cbd5e1; }}
    code {{ background:#0d1016; padding:2px 6px; border-radius:4px; color:#93c5fd; }}
    ul {{ margin:8px 0 16px; padding-left:20px; font-size:13px; color:#fca5a5; }}
    button {{ background:#3b82f6; color:#fff; border:none; border-radius:6px; padding:8px 14px; font-size:13px; font-weight:600; cursor:pointer; }}
  </style>
</head>
<body>
  <div class="card">
    <h2>前端资源与后端版本不匹配，已阻止静默卡死</h2>
    <p>后端期望前端版本：<code>{}</code></p>
    <p>当前 UI 目录版本：<code>{}</code></p>
    <p>缺失的文件或模块：</p>
    <ul>{}</ul>
    <p>请将完整 <code>docs/ui/</code> 同步到运行时 UI 目录（<code>~/.humanagent/ui/</code>）后刷新。</p>
    <button onclick="location.reload()">重新检测并刷新</button>
  </div>
</body>
</html>"#,
        check.expected_ui_version, actual, missing_html
    )
}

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
    let check = verify_ui_bundle(ui_root);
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

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn verify_ui_bundle_accepts_matching_version_and_intact_imports() {
        let dir = std::env::temp_dir().join(format!("ha-ui-ok-{}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("components")).unwrap();
        fs::write(dir.join("index.html"), "<html></html>").unwrap();
        fs::write(dir.join("styles.css"), "body{}").unwrap();
        fs::write(
            dir.join("ui-version.json"),
            format!(r#"{{"uiVersion":"{EXPECTED_UI_VERSION}"}}"#),
        )
        .unwrap();
        fs::write(
            dir.join("app.js"),
            "import { x } from './components/vault-modal.js';\n",
        )
        .unwrap();
        fs::write(dir.join("components/vault-modal.js"), "export const x = 1;\n").unwrap();

        let check = verify_ui_bundle(&dir);
        assert!(check.ok, "expected ok bundle, got {:?}", check);
        assert!(!check.version_mismatch);
        assert!(check.missing_files.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_ui_bundle_catches_version_mismatch_and_missing_es_import() {
        let dir = std::env::temp_dir().join(format!("ha-ui-bad-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("index.html"), "<html></html>").unwrap();
        fs::write(dir.join("styles.css"), "body{}").unwrap();
        fs::write(dir.join("ui-version.json"), r#"{"uiVersion":"2025.01.01.0"}"#).unwrap();
        fs::write(
            dir.join("app.js"),
            "import { openVault } from './components/vault-modal.js';\n",
        )
        .unwrap();

        let check = verify_ui_bundle(&dir);
        assert!(!check.ok);
        assert!(check.version_mismatch);
        assert!(check
            .missing_files
            .contains(&"components/vault-modal.js".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }
}
