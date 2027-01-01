use super::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn registered_project_ids(rt: &KernelRuntime) -> BTreeSet<String> {
    let reg = rt.list_workspaces();
    let mut ids = BTreeSet::new();
    for p in &reg.global_projects {
        if !p.id.trim().is_empty() {
            ids.insert(p.id.clone());
        }
    }
    for ws in &reg.workspaces {
        for p in &ws.projects {
            if !p.id.trim().is_empty() {
                ids.insert(p.id.clone());
            }
        }
    }
    ids
}

fn unique_legacy_parent_project(registered: &BTreeSet<String>, stem: &str) -> Option<String> {
    if !stem.starts_with("proj-") || registered.contains(stem) {
        return None;
    }
    let mut candidates: Vec<&String> = registered
        .iter()
        .filter(|rid| rid.starts_with("proj-") && stem.starts_with(&format!("{rid}-")))
        .collect();
    candidates.sort_by_key(|rid| std::cmp::Reverse(rid.len()));
    candidates.first().map(|rid| (*rid).clone())
}

fn legacy_archive_path(data_root: &Path, kind: &str, file_name: &str) -> PathBuf {
    data_root
        .join("memory")
        .join("archive")
        .join("legacy-project-memory-migration")
        .join(kind)
        .join(file_name)
}

fn archive_legacy_file(src: &Path, archive: &Path) -> Result<(), String> {
    if let Some(parent) = archive.parent() {
        ha_store::ensure_dir_exists(parent)
            .map_err(|e| format!("创建归档目录 {} 失败: {e}", parent.display()))?;
    }
    let content = std::fs::read_to_string(src)
        .map_err(|e| format!("读取 {} 失败: {e}", src.display()))?;
    ha_store::write_file_atomic(archive, &content)
        .map_err(|e| format!("写入归档 {} 失败: {e}", archive.display()))?;
    ha_store::remove_file_if_exists(src)
        .map_err(|e| format!("移除已归档 {} 失败: {e}", src.display()))
}

impl KernelRuntime {
    /// One-way, idempotent migration of historical orphan project memory/stream files.
    ///
    /// - `proj-<registeredId>-<legacySuffix>` files are merged into the registered
    ///   canonical project memory/stream and the legacy source is archived.
    /// - Unmappable `proj-*` orphans are moved to the legacy archive (bytes preserved)
    ///   so they are no longer exposed as ghost project memory.
    /// - Registered project IDs and non-project streams are left untouched.
    pub fn migrate_legacy_project_memory_artifacts(&self) -> Vec<String> {
        let data_root = &self.config.data_root;
        let mem_dir = data_root.join("memory");
        if !mem_dir.is_dir() {
            return Vec::new();
        }
        let registered = registered_project_ids(self);
        let mut actions = Vec::new();

        let projects_dir = mem_dir.join("projects");
        if let Ok(rd) = std::fs::read_dir(&projects_dir) {
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            paths.sort();
            for path in paths {
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string)
                else {
                    continue;
                };
                if registered.contains(&stem) || !stem.starts_with("proj-") {
                    continue;
                }
                let file_name = format!("{stem}.md");
                let legacy = match std::fs::read_to_string(&path) {
                    Ok(v) => v,
                    Err(err) => {
                        eprintln!("[memory][migration] 读取 {} 失败: {err}", path.display());
                        continue;
                    }
                };
                if let Some(parent) = unique_legacy_parent_project(&registered, &stem) {
                    let target = projects_dir.join(format!("{parent}.md"));
                    let marker = format!("<!-- migrated-legacy-project-memory:{stem} -->");
                    let existing = std::fs::read_to_string(&target).unwrap_or_default();
                    if !existing.contains(&marker) {
                        let mut merged = existing;
                        if !merged.trim().is_empty() && !merged.ends_with('\n') {
                            merged.push('\n');
                        }
                        if !merged.trim().is_empty() {
                            merged.push('\n');
                        }
                        merged.push_str(&format!(
                            "## 迁移自历史项目记忆 `{stem}`\n{marker}\n\n{}\n",
                            legacy.trim()
                        ));
                        if let Err(err) = ha_store::write_file_atomic(&target, &merged) {
                            eprintln!(
                                "[memory][migration] 合并 {} -> {} 失败: {err}",
                                path.display(),
                                target.display()
                            );
                            continue;
                        }
                    }
                    let archive = legacy_archive_path(data_root, "merged-projects", &file_name);
                    if let Err(err) = archive_legacy_file(&path, &archive) {
                        eprintln!("[memory][migration] 归档 {} 失败: {err}", path.display());
                        continue;
                    }
                    actions.push(format!("merged project memory {stem} -> {parent}"));
                } else {
                    let archive = legacy_archive_path(data_root, "orphan-projects", &file_name);
                    if let Err(err) = archive_legacy_file(&path, &archive) {
                        eprintln!("[memory][migration] 隔离孤儿记忆 {} 失败: {err}", path.display());
                        continue;
                    }
                    actions.push(format!("archived orphan project memory {stem}"));
                }
            }
        }

        let stream_dir = mem_dir.join("stream");
        if let Ok(rd) = std::fs::read_dir(&stream_dir) {
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
                .collect();
            paths.sort();
            for path in paths {
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string)
                else {
                    continue;
                };
                if registered.contains(&stem) || !stem.starts_with("proj-") {
                    continue;
                }
                let file_name = format!("{stem}.jsonl");
                let legacy_lines: Vec<String> = match std::fs::read_to_string(&path) {
                    Ok(v) => v
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string)
                        .collect(),
                    Err(err) => {
                        eprintln!("[memory][migration] 读取 {} 失败: {err}", path.display());
                        continue;
                    }
                };
                if let Some(parent) = unique_legacy_parent_project(&registered, &stem) {
                    let target = stream_dir.join(format!("{parent}.jsonl"));
                    let target_raw = std::fs::read_to_string(&target).unwrap_or_default();
                    let mut target_lines: Vec<String> = target_raw
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string)
                        .collect();
                    let existing_set: BTreeSet<String> = target_lines.iter().cloned().collect();
                    let mut next_seq = target_lines
                        .iter()
                        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                        .filter_map(|v| v.get("seq").and_then(Value::as_u64))
                        .max()
                        .unwrap_or(0)
                        + 1;
                    let mut appended = 0usize;
                    for line in legacy_lines {
                        if existing_set.contains(&line) {
                            continue;
                        }
                        let mut val = match serde_json::from_str::<Value>(&line) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("seq".into(), Value::from(next_seq));
                            next_seq += 1;
                        }
                        target_lines.push(val.to_string());
                        appended += 1;
                    }
                    if appended > 0 {
                        let mut out = target_lines.join("\n");
                        out.push('\n');
                        if let Err(err) = ha_store::write_file_atomic(&target, &out) {
                            eprintln!(
                                "[memory][migration] 合并流 {} -> {} 失败: {err}",
                                path.display(),
                                target.display()
                            );
                            continue;
                        }
                    }
                    let archive = legacy_archive_path(data_root, "merged-streams", &file_name);
                    if let Err(err) = archive_legacy_file(&path, &archive) {
                        eprintln!("[memory][migration] 归档流 {} 失败: {err}", path.display());
                        continue;
                    }
                    actions.push(format!(
                        "merged stream memory {stem} -> {parent} (+{appended} entries)"
                    ));
                } else {
                    let archive = legacy_archive_path(data_root, "orphan-streams", &file_name);
                    if let Err(err) = archive_legacy_file(&path, &archive) {
                        eprintln!("[memory][migration] 隔离孤儿流 {} 失败: {err}", path.display());
                        continue;
                    }
                    actions.push(format!("archived orphan stream memory {stem}"));
                }
            }
        }

        if !actions.is_empty() {
            eprintln!(
                "[memory][migration] migrated {} legacy project memory artifact(s)",
                actions.len()
            );
        }
        actions
    }
}
