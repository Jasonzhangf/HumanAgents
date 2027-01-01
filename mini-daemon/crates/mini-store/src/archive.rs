//! Disk-compatible cold archive `.pack.jsonl` + `.pack.jsonl.idx` O(1) lookup and writer.
//!
//! Matches `~/.humanagent/archive/<YYYY-MM>/<project>.pack.jsonl` + `.pack.jsonl.idx`
//! (and also scans flat `<root>/archive/*.pack.jsonl.idx` and optional external `archiveRoot`
//! referenced by `<root>/archive/.last-compact.json`).

use crate::atomic::validate_safe_segment;
use crate::error::{StoreError, StoreResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DirMeta {
    modified: Option<SystemTime>,
    len: u64,
}

impl DirMeta {
    fn from_path(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|m| Self {
            modified: m.modified().ok(),
            len: m.len(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct ArchivePackSlice {
    pub pack_path: PathBuf,
    pub offset: u64,
    pub length: usize,
}

#[derive(Clone, Debug, Default)]
struct ArchiveIndex {
    archive_dir_meta: Option<DirMeta>,
    marker_meta: Option<DirMeta>,
    entries: HashMap<(String, String), ArchivePackSlice>,
}

#[derive(Debug, Default)]
pub struct ArchiveIndexCache {
    inner: Mutex<Option<ArchiveIndex>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdxLine {
    offset: u64,
    length: usize,
    #[serde(default)]
    task_id: Option<String>,
    path: String,
    pack: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        if let Ok(b) = u8::from_str_radix(&hex[idx..idx + 2], 16) {
            out.push(b);
        }
        idx += 2;
    }
    out
}

fn is_safe_pack_filename(pack: &str) -> bool {
    if pack.is_empty() {
        return false;
    }
    let mut comps = Path::new(pack).components();
    matches!((comps.next(), comps.next()), (Some(Component::Normal(_)), None))
}

fn scan_idx_dir(dir: &Path, entries: &mut HashMap<(String, String), ArchivePackSlice>) {
    let Ok(files) = fs::read_dir(dir) else {
        return;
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
            let parsed = match serde_json::from_str::<IdxLine>(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("[mini-store] skipping corrupt idx line in {}: {e}", idx_path.display());
                    continue;
                }
            };
            let Some(task_id) = parsed.task_id.filter(|s| !s.is_empty()) else {
                continue;
            };
            if parsed.length == 0 {
                continue;
            }
            if !is_safe_pack_filename(&parsed.pack) {
                eprintln!(
                    "[mini-store] ignoring unsafe archive pack path {:?} in {}",
                    parsed.pack,
                    idx_path.display()
                );
                continue;
            }
            let norm_rel = parsed.path.replace('\\', "/");
            entries.insert(
                (task_id, norm_rel),
                ArchivePackSlice {
                    pack_path: dir.join(&parsed.pack),
                    offset: parsed.offset,
                    length: parsed.length,
                },
            );
        }
    }
}

fn scan_archive_root(archive_root: &Path, entries: &mut HashMap<(String, String), ArchivePackSlice>) {
    // Support flat `<archive>/*.pack.jsonl.idx`
    scan_idx_dir(archive_root, entries);

    // Support monthly `<archive>/<YYYY-MM>/*.pack.jsonl.idx`
    let Ok(children) = fs::read_dir(archive_root) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = children
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .collect();
    subdirs.sort();
    for subdir in subdirs {
        scan_idx_dir(&subdir, entries);
    }
}

impl ArchiveIndexCache {
    pub fn invalidate(&self) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn lookup(&self, root_dir: &Path, task_id: &str, rel_path: &str) -> Option<ArchivePackSlice> {
        let archive_dir = root_dir.join("archive");
        let marker_path = archive_dir.join(".last-compact.json");
        let cur_dir_meta = DirMeta::from_path(&archive_dir);
        let cur_marker_meta = DirMeta::from_path(&marker_path);
        if cur_dir_meta.is_none() && cur_marker_meta.is_none() {
            return None;
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let valid = guard.as_ref().is_some_and(|cached| {
            cached.archive_dir_meta == cur_dir_meta && cached.marker_meta == cur_marker_meta
        });
        if !valid {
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
            *guard = Some(ArchiveIndex {
                archive_dir_meta: cur_dir_meta,
                marker_meta: cur_marker_meta,
                entries,
            });
        }
        guard
            .as_ref()
            .and_then(|idx| idx.entries.get(&(task_id.to_string(), rel_path.to_string())).cloned())
    }

    /// O(1) seek read-back of a packed task file (`tasks/<task_id>/<rel_path>`).
    pub fn read_archived_text(&self, root_dir: &Path, file_path: &Path) -> StoreResult<Option<String>> {
        let Some((task_id, rel_path)) = split_task_relative_path(root_dir, file_path) else {
            return Ok(None);
        };
        let Some(slice) = self.lookup(root_dir, &task_id, &rel_path) else {
            return Ok(None);
        };
        let mut file = File::open(&slice.pack_path).map_err(|e| StoreError::io(&slice.pack_path, e))?;
        file.seek(SeekFrom::Start(slice.offset))
            .map_err(|e| StoreError::io(&slice.pack_path, e))?;
        let mut buf = vec![0u8; slice.length];
        file.read_exact(&mut buf)
            .map_err(|e| StoreError::io(&slice.pack_path, e))?;
        let record: PackedFileRecord = serde_json::from_slice(&buf).map_err(|e| {
            StoreError::ArchiveCorrupt {
                path: slice.pack_path.clone(),
                reason: e.to_string(),
            }
        })?;
        if record.encoding == "hex" {
            let raw = decode_hex_lossy(&record.content);
            Ok(Some(String::from_utf8_lossy(&raw).into_owned()))
        } else {
            Ok(Some(record.content))
        }
    }
}

fn split_task_relative_path(root_dir: &Path, file_path: &Path) -> Option<(String, String)> {
    let tasks_root = root_dir.join("tasks");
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

/// Append a packed UTF-8 file entry into `<pack_dir>/<pack_stem>.pack.jsonl` and its exact
/// byte-offset record into `<pack_dir>/<pack_stem>.pack.jsonl.idx`.
pub fn append_archive_pack_entry(
    pack_dir: &Path,
    pack_stem: &str,
    task_id: &str,
    rel_path: &str,
    content: &str,
) -> StoreResult<ArchivePackSlice> {
    validate_safe_segment("pack_stem", pack_stem)?;
    validate_safe_segment("task_id", task_id)?;
    fs::create_dir_all(pack_dir).map_err(|e| StoreError::io(pack_dir, e))?;

    let pack_filename = format!("{pack_stem}.pack.jsonl");
    let pack_path = pack_dir.join(&pack_filename);
    let idx_path = pack_dir.join(format!("{pack_filename}.idx"));

    let record = PackedFileRecord {
        encoding: "utf8".to_string(),
        content: content.to_string(),
    };
    let encoded = serde_json::to_vec(&record).map_err(|e| StoreError::json(&pack_path, e))?;

    let mut pack_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&pack_path)
        .map_err(|e| StoreError::io(&pack_path, e))?;
    let offset = pack_file
        .seek(SeekFrom::End(0))
        .map_err(|e| StoreError::io(&pack_path, e))?;
    pack_file
        .write_all(&encoded)
        .map_err(|e| StoreError::io(&pack_path, e))?;
    pack_file
        .write_all(b"\n")
        .map_err(|e| StoreError::io(&pack_path, e))?;
    pack_file
        .sync_data()
        .map_err(|e| StoreError::io(&pack_path, e))?;

    let idx_line = IdxLine {
        offset,
        length: encoded.len(),
        task_id: Some(task_id.to_string()),
        path: rel_path.replace('\\', "/"),
        pack: pack_filename,
    };
    let mut idx_bytes = serde_json::to_vec(&idx_line).map_err(|e| StoreError::json(&idx_path, e))?;
    idx_bytes.push(b'\n');

    let mut idx_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&idx_path)
        .map_err(|e| StoreError::io(&idx_path, e))?;
    idx_file
        .write_all(&idx_bytes)
        .map_err(|e| StoreError::io(&idx_path, e))?;
    idx_file
        .sync_data()
        .map_err(|e| StoreError::io(&idx_path, e))?;

    Ok(ArchivePackSlice {
        pack_path,
        offset,
        length: encoded.len(),
    })
}
