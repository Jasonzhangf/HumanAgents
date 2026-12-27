// @evolution:slow-bedrock
//! Cold archive `.pack.jsonl` + `.pack.jsonl.idx` O(1) lookup and cache invalidation for `JsonlStore`.
//!
//! When `ha_runtime::compactor` packs closed historical task directories (`tasks/<task_id>/...`)
//! into `<archive_root>/<YYYY-MM>/<project>.pack.jsonl` with byte-offset `.pack.jsonl.idx`
//! sidecars and removes the hot directory, `JsonlStore` transparently falls back to seeking the
//! exact byte slice from the monthly pack file on `ErrorKind::NotFound`.

use crate::{FileMeta, JsonlStore};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct ArchivePackSlice {
    pub pack_path: PathBuf,
    pub offset: u64,
    pub length: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ArchivePackIndex {
    pub marker_meta: Option<FileMeta>,
    pub archive_dir_meta: Option<FileMeta>,
    pub entries: HashMap<(String, String), ArchivePackSlice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdxLine {
    offset: u64,
    length: usize,
    #[serde(default)]
    task_id: Option<String>,
    path: String,
    pack: String,
}

#[derive(Deserialize)]
struct PackedFileRecord {
    encoding: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastCompactMarker {
    #[serde(default)]
    report: Option<LastCompactReportRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastCompactReportRef {
    #[serde(default)]
    archive_root: Option<String>,
}

fn decode_hex_lossy(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut idx = 0usize;
    while idx + 1 < bytes.len() {
        let pair = &hex[idx..idx + 2];
        if let Ok(b) = u8::from_str_radix(pair, 16) {
            out.push(b);
        }
        idx += 2;
    }
    out
}

fn scan_archive_root(archive_root: &Path, entries: &mut HashMap<(String, String), ArchivePackSlice>) {
    let Ok(months) = fs::read_dir(archive_root) else {
        return;
    };
    let mut month_dirs: Vec<PathBuf> = months
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .collect();
    month_dirs.sort();
    for month_dir in month_dirs {
        let Ok(files) = fs::read_dir(&month_dir) else {
            continue;
        };
        let mut idx_files: Vec<PathBuf> = files
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.ends_with(".pack.jsonl.idx"))
            })
            .collect();
        idx_files.sort();
        for idx_path in idx_files {
            let Ok(file) = File::open(&idx_path) else {
                continue;
            };
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(parsed) = serde_json::from_str::<IdxLine>(trimmed) else {
                    continue;
                };
                let Some(task_id) = parsed.task_id.filter(|s| !s.is_empty()) else {
                    continue;
                };
                if parsed.pack.is_empty() || parsed.length == 0 {
                    continue;
                }
                let mut pack_comps = Path::new(&parsed.pack).components();
                let is_safe_pack = matches!(
                    (pack_comps.next(), pack_comps.next()),
                    (Some(Component::Normal(_)), None)
                );
                if !is_safe_pack {
                    eprintln!(
                        "[ha-store] ignoring unsafe archive pack path {:?} in {}",
                        parsed.pack,
                        idx_path.display()
                    );
                    continue;
                }
                let norm_rel = parsed.path.replace('\\', "/");
                entries.insert(
                    (task_id, norm_rel),
                    ArchivePackSlice { pack_path: month_dir.join(&parsed.pack), offset: parsed.offset, length: parsed.length, },
                );
            }
        }
    }
}

impl JsonlStore {
    /// Invalidates cached `seq_cache`, `file_meta_cache`, `snapshot_cache`, and
    /// `input_scan_cache` entries for a ledger or journal path that was rewritten/folded
    /// atomically by maintenance compaction.
    pub fn invalidate_path_caches(&self, file_path: &Path) {
        self.with_path_lock(file_path, || {
            self.seq_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(file_path);
            self.file_meta_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(file_path);
            self.snapshot_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(file_path);
            self.input_scan_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(file_path);
        });
    }

    /// Clears the in-memory `.pack.jsonl.idx` lookup table so subsequent cold task reads reload
    /// newly written monthly archive sidecars.
    pub fn invalidate_archive_index(&self) {
        *self
            .archive_index_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn split_task_relative_path(&self, file_path: &Path) -> Option<(String, String)> {
        let tasks_root = self.root_dir.join("tasks");
        let rel = file_path.strip_prefix(&tasks_root).ok()?;
        let mut comps = rel.components();
        let Component::Normal(task_os) = comps.next()? else {
            return None;
        };
        let task_id = task_os.to_str()?.trim();
        if task_id.is_empty() {
            return None;
        }
        let mut sub_parts = Vec::new();
        for comp in comps {
            match comp {
                Component::Normal(seg) => sub_parts.push(seg.to_string_lossy().into_owned()),
                _ => return None,
            }
        }
        if sub_parts.is_empty() {
            return None;
        }
        Some((task_id.to_string(), sub_parts.join("/")))
    }

    fn lookup_archive_pack_slice(&self, task_id: &str, rel_path: &str) -> Option<ArchivePackSlice> {
        let archive_dir = self.root_dir.join("archive");
        let marker_path = archive_dir.join(".last-compact.json");
        let cur_marker_meta = fs::metadata(&marker_path)
            .ok()
            .map(|m| FileMeta::from_metadata(&m));
        let cur_dir_meta = fs::metadata(&archive_dir)
            .ok()
            .map(|m| FileMeta::from_metadata(&m));
        if cur_marker_meta.is_none() && cur_dir_meta.is_none() {
            return None;
        }

        let mut guard = self
            .archive_index_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let cache_valid = guard.as_ref().is_some_and(|cached| {
            cached.marker_meta == cur_marker_meta && cached.archive_dir_meta == cur_dir_meta
        });
        if !cache_valid {
            let mut entries = HashMap::new();
            scan_archive_root(&archive_dir, &mut entries);
            if let Ok(raw_marker) = fs::read_to_string(&marker_path) {
                if let Ok(parsed) = serde_json::from_str::<LastCompactMarker>(&raw_marker) {
                    if let Some(ext_root) = parsed
                        .report
                        .and_then(|r| r.archive_root)
                        .map(PathBuf::from)
                        .filter(|p| p != &archive_dir)
                    {
                        scan_archive_root(&ext_root, &mut entries);
                    }
                }
            }
            *guard = Some(ArchivePackIndex {
                marker_meta: cur_marker_meta,
                archive_dir_meta: cur_dir_meta,
                entries,
            });
        }
        guard
            .as_ref()
            .and_then(|idx| idx.entries.get(&(task_id.to_string(), rel_path.to_string())).cloned())
    }

    /// Reads the original UTF-8 text of a packed task file (`tasks/<task_id>/<rel_path>`) via O(1)
    /// byte-offset seek into `<archive_root>/<YYYY-MM>/<project>.pack.jsonl`.
    pub(crate) fn read_archived_task_file_text(&self, file_path: &Path) -> Option<String> {
        let (task_id, rel_path) = self.split_task_relative_path(file_path)?;
        let slice = self.lookup_archive_pack_slice(&task_id, &rel_path)?;
        let mut file = File::open(&slice.pack_path).ok()?;
        file.seek(SeekFrom::Start(slice.offset)).ok()?;
        let mut buf = vec![0u8; slice.length];
        file.read_exact(&mut buf).ok()?;
        let record: PackedFileRecord = serde_json::from_slice(&buf).ok()?;
        if record.encoding == "hex" {
            let raw = decode_hex_lossy(&record.content);
            Some(String::from_utf8_lossy(&raw).into_owned())
        } else {
            Some(record.content)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn invalidate_path_caches_clears_input_scan_cache() {
        let dir = std::env::temp_dir().join(format!(
            "ha-archive-inv-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let store = JsonlStore::new(&dir);
        let tid = "task-cache-inv";
        let jpath = store.journal_path(tid);
        let mut data = BTreeMap::new();
        data.insert("source".into(), serde_json::json!("user"));
        data.insert("deliveryEventId".into(), serde_json::json!("evt-1"));
        store.append(&jpath, "task.input", data).unwrap();

        let scan = store.journal_input_scan(tid);
        assert_eq!(scan.inbound.len(), 1);
        #[cfg(unix)]
        assert!(store
            .input_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&jpath));

        store.invalidate_path_caches(&jpath);
        assert!(!store
            .input_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&jpath));

        if let Err(err) = fs::remove_dir_all(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }

    #[test]
    fn scan_archive_root_rejects_traversal_pack_paths() {
        let dir = std::env::temp_dir().join(format!(
            "ha-archive-trav-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let month_dir = dir.join("2026-12");
        fs::create_dir_all(&month_dir).unwrap();
        let idx = [
            r#"{"offset":0,"length":10,"taskId":"t1","path":"journal.jsonl","pack":"../escape.pack.jsonl"}"#,
            r#"{"offset":0,"length":10,"taskId":"t2","path":"journal.jsonl","pack":"/abs/escape.pack.jsonl"}"#,
            r#"{"offset":0,"length":10,"taskId":"t3","path":"journal.jsonl","pack":"sub/nested.pack.jsonl"}"#,
            r#"{"offset":0,"length":10,"taskId":"t4","path":"journal.jsonl","pack":"safe.pack.jsonl"}"#,
        ]
        .join("\n");
        fs::write(month_dir.join("proj.pack.jsonl.idx"), idx).unwrap();

        let mut entries = HashMap::new();
        scan_archive_root(&dir, &mut entries);
        assert!(!entries.contains_key(&("t1".into(), "journal.jsonl".into())));
        assert!(!entries.contains_key(&("t2".into(), "journal.jsonl".into())));
        assert!(!entries.contains_key(&("t3".into(), "journal.jsonl".into())));
        assert!(entries.contains_key(&("t4".into(), "journal.jsonl".into())));

        if let Err(err) = fs::remove_dir_all(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }
}
