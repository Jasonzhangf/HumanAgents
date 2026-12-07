//! Single authoritative atomic file & JSON document persistence for ha-store.
//! Eliminates dual-track raw JSON writes and silent error swallowing (BUG-proj-787818a8-0019).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

fn document_path_lock(path: &Path) -> Arc<Mutex<()>> {
    static DOC_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = DOC_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// Atomically writes UTF-8 text to `path` under a per-path mutex with `fsync` + atomic rename.
pub fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let lock = document_path_lock(path);
    let _write_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    let mut f = std::fs::File::create(&tmp)?;
    if let Err(e) = f.write_all(content.as_bytes()).and_then(|_| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Atomically serializes `value` as pretty JSON and writes it to `path` via `ha-store`.
pub fn write_json_document<T: serde::Serialize + ?Sized>(
    path: &Path,
    value: &T,
) -> std::io::Result<()> {
    let raw = serde_json::to_string_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_file_atomic(path, &raw)
}

/// Reads and deserializes a JSON document from `path`.
/// Returns `Ok(None)` when the file does not exist; surfaces I/O or JSON parse errors explicitly.
pub fn read_json_document<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> std::io::Result<Option<T>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<T>(&raw)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn write_and_read_json_document_roundtrip_and_surface_parse_errors() {
        let dir = std::env::temp_dir().join(format!(
            "ha-store-doc-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let doc_path = dir.join("state.json");
        assert!(read_json_document::<Value>(&doc_path).unwrap().is_none());
        write_json_document(&doc_path, &json!({ "epoch": 7, "ok": true })).unwrap();
        let loaded: Option<Value> = read_json_document(&doc_path).unwrap();
        assert_eq!(loaded.unwrap()["epoch"], 7);

        std::fs::write(&doc_path, "{corrupt json").unwrap();
        assert!(read_json_document::<Value>(&doc_path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
