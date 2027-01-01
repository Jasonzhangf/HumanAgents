//! Small shared utilities delegating atomic file/pointer I/O to `mini-store`.

use chrono::Utc;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Current wall-clock timestamp in epoch milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Current wall-clock timestamp formatted as RFC-3339 UTC.
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

/// Reject empty IDs or path traversal segments for filesystem-backed identifiers.
pub fn validate_safe_id(raw: &str, label: &'static str) -> Result<String, String> {
    let trimmed = raw.trim();
    mini_store::validate_safe_segment(label, trimmed).map_err(|e| e.to_string())?;
    Ok(trimmed.to_string())
}

/// Atomically write `bytes` to `target` via `mini_store::atomic_write_bytes`.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    mini_store::atomic_write_bytes(target, bytes).map_err(|e| e.to_string())
}

/// Atomically write a trimmed pointer file value via `mini_rollback::atomic_write_ptr`.
pub fn atomic_write_ptr(path: &Path, value: &str) -> Result<(), String> {
    mini_rollback::atomic_write_ptr(path, value.trim())
}

/// Read a trimmed pointer file if present via `mini_rollback::read_ptr`.
pub fn read_ptr(path: &Path) -> Result<Option<String>, String> {
    mini_rollback::read_ptr(path)
}

/// List direct child directory names sorted lexicographically.
pub fn list_subdirs_sorted(dir: &Path) -> Result<Vec<String>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("read_dir {} failed: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("read_dir entry {} failed: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                out.push(name.to_string());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Recursively compute the max modification time (epoch millis) across a directory tree.
pub fn max_tree_mtime_ms(root: &Path) -> u64 {
    let mut best = 0u64;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if let Ok(modified) = meta.modified() {
                    if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
                        let ms = dur.as_millis() as u64;
                        if ms > best {
                            best = ms;
                        }
                    }
                }
            }
        }
    }
    best
}

/// Unified MIME type lookup for static UI assets and image primitives.
pub fn guess_mime(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "application/octet-stream",
    }
}

/// Log a non-fatal cleanup error without silently discarding it.
pub fn log_warn(context: &str, err: impl std::fmt::Display) {
    eprintln!("[mini-daemon][warn] {}: {}", context, err);
}
