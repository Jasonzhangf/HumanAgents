// @evolution:slow-bedrock
use std::sync::Arc;
use crate::KernelRuntime;
use ha_operators::context_op::build_history_window;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Default)]
pub struct CheckpointSearchOptions<'a> {
    pub keyword: Option<&'a str>,
    pub tags: &'a [String],
    pub match_all: bool,
    pub before: Option<&'a str>,
    pub on_date: Option<&'a str>,
    pub sort_asc: bool,
    pub only_completed: bool,
    pub include_all_milestones: bool,
}

impl KernelRuntime {
    /// Manually edit a checkpoint's title (<=50 chars), summary, or detail.
    pub fn edit_checkpoint(
        &self,
        task_id: &str,
        checkpoint_id: &str,
        title: Option<&str>,
        summary: Option<&str>,
        detail: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        self.edit_checkpoint_with_tags(task_id, checkpoint_id, title, summary, detail, None)
    }

    /// Manually edit a checkpoint's title (<=50 chars), summary, detail, or tags.
    pub fn edit_checkpoint_with_tags(
        &self,
        task_id: &str,
        checkpoint_id: &str,
        title: Option<&str>,
        summary: Option<&str>,
        detail: Option<&str>,
        tags: Option<&[String]>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let snap_opt = self.read_scheduler().tasks.get(task_id).cloned();
        let Some(snap) = snap_opt else {
            return Err(ha_types::KernelError::UnknownTask(task_id.to_string()));
        };
        let mut m = BTreeMap::new();
        m.insert("checkpointId".into(), Value::String(checkpoint_id.to_string()));
        if let Some(t) = title {
            m.insert("title".into(), Value::String(t.chars().take(50).collect()));
        }
        if let Some(s) = summary {
            m.insert("summary".into(), Value::String(s.to_string()));
        }
        if let Some(d) = detail {
            m.insert("detail".into(), Value::String(d.to_string()));
        }
        if let Some(raw_tags) = tags {
            let enriched = ha_operators::checkpoint_op::enrich_checkpoint_tags(
                raw_tags,
                None,
                Some(snap.as_ref()),
            );
            m.insert("tags".into(), json!(enriched));
        }
        self.store
            .append(&self.store.journal_path(task_id), "checkpoint.edited", m)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "checkpointId": checkpoint_id, "edited": true }),
        );
        self.get_task(task_id)
            .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))
    }

    /// Remove a single checkpoint by ID from a task's timeline & future model context.
    pub fn remove_checkpoint(
        &self,
        task_id: &str,
        checkpoint_id: &str,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        if !self.read_scheduler().tasks.contains_key(task_id) {
            return Err(ha_types::KernelError::UnknownTask(task_id.to_string()));
        }
        let mut m = BTreeMap::new();
        m.insert("checkpointId".into(), Value::String(checkpoint_id.to_string()));
        self.store
            .append(&self.store.journal_path(task_id), "checkpoint.removed", m)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "checkpointId": checkpoint_id, "removed": true }),
        );
        self.get_task(task_id)
            .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))
    }

    /// Search checkpoints across tasks by keyword, date (`before` / `onDate`), and timeline sort order.
    pub fn search_checkpoints(
        &self,
        agent_key: Option<&str>,
        keyword: Option<&str>,
        before: Option<&str>,
        on_date: Option<&str>,
        sort_asc: bool,
    ) -> Vec<Value> {
        self.search_checkpoints_with_tags(
            agent_key,
            keyword,
            (&[], false),
            before,
            on_date,
            sort_asc,
        )
    }

    /// Search checkpoints across tasks by task/semantic tags (`tags`, `match_all`), keyword, date, and timeline sort order.
    pub fn search_checkpoints_with_tags(
        &self,
        agent_key: Option<&str>,
        keyword: Option<&str>,
        (tags, match_all): (&[String], bool),
        before: Option<&str>,
        on_date: Option<&str>,
        sort_asc: bool,
    ) -> Vec<Value> {
        self.search_checkpoints_filtered(
            agent_key,
            &CheckpointSearchOptions {
                keyword,
                tags,
                match_all,
                before,
                on_date,
                sort_asc,
                only_completed: false,
                include_all_milestones: false,
            },
        )
    }

    /// Cold-aware checkpoint & completed-task search:
    /// - Warm tasks inspect `snapshot.checkpoints` directly in RAM.
    /// - Slimmed completed/archived tasks (`snapshot.checkpoints.is_empty()`) inspect the retained
    ///   terminal `snapshot.checkpoint` in RAM with zero disk I/O (or rebuild full milestones from
    ///   `ha-store` on demand when `include_all_milestones = true` or `snapshot.checkpoint.is_none()`).
    pub fn search_checkpoints_filtered(
        &self,
        agent_key: Option<&str>,
        opts: &CheckpointSearchOptions<'_>,
    ) -> Vec<Value> {
        let kw = opts
            .keyword
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty());
        let before_str = parse_gate::first_non_empty(&[opts.before]);
        let on_date_str = parse_gate::first_non_empty(&[opts.on_date]);
        let tasks = self.list_tasks_for_agent_raw(agent_key, true);
        let mut matches: Vec<(String, Value)> = Vec::new();
        for t in tasks {
            let is_completed = t.snapshot.stage == Some(ha_types::TaskStage::Closed)
                || t.snapshot.status == ha_types::TaskStatus::Succeeded;
            if opts.only_completed && !is_completed {
                continue;
            }
            let disk_rebuilt: Option<Vec<ha_types::CheckpointData>> =
                if t.snapshot.checkpoints.is_empty()
                    && (opts.include_all_milestones || t.snapshot.checkpoint.is_none())
                {
                    self.store
                        .rebuild_task_snapshot(&t.snapshot.task_id)
                        .map(|full| full.checkpoints)
                } else {
                    None
                };
            let single_terminal: [ha_types::CheckpointData; 1];
            let candidates: &[ha_types::CheckpointData] = if !t.snapshot.checkpoints.is_empty() {
                &t.snapshot.checkpoints
            } else if let Some(ref full_ckpts) = disk_rebuilt {
                full_ckpts.as_slice()
            } else if let Some(ref term) = t.snapshot.checkpoint {
                single_terminal = [term.clone()];
                &single_terminal
            } else {
                &[]
            };
            let task_status_str = format!("{:?}", t.snapshot.status).to_ascii_lowercase();
            for c in candidates {
                if !ha_operators::checkpoint_op::checkpoint_matches_tag_filter(
                    &c.tags,
                    opts.tags,
                    opts.match_all,
                ) {
                    continue;
                }
                let ts = if c.created_at.is_empty() {
                    t.snapshot.updated_at.as_str()
                } else {
                    c.created_at.as_str()
                };
                if let Some(b) = before_str {
                    let mut cmp_len = b.len().min(ts.len());
                    while cmp_len > 0 && !ts.is_char_boundary(cmp_len) {
                        cmp_len -= 1;
                    }
                    if &ts[..cmp_len] >= b {
                        continue;
                    }
                }
                if let Some(od) = on_date_str {
                    if !ts.starts_with(od) {
                        continue;
                    }
                }
                if let Some(ref k) = kw {
                    let hay = format!(
                        "{} {} {} {} {} {} {} {}",
                        t.snapshot.title,
                        c.title,
                        c.summary,
                        c.detail,
                        c.checkpoint_id,
                        c.learned.as_deref().unwrap_or(""),
                        c.note.as_deref().unwrap_or(""),
                        c.tags.join(" "),
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(k.as_str()) {
                        continue;
                    }
                }
                matches.push((
                    ts.to_string(),
                    json!({
                        "taskId": t.snapshot.task_id,
                        "taskTitle": t.snapshot.title,
                        "taskStatus": task_status_str,
                        "isTaskCompleted": is_completed,
                        "checkpointId": c.checkpoint_id,
                        "title": c.title,
                        "summary": c.summary,
                        "tags": c.tags,
                        "learned": c.learned,
                        "note": c.note,
                        "createdAt": ts,
                        "outcome": c.outcome,
                        "branch": if c.outcome == "failed" { "error" } else { "main" },
                    }),
                ));
            }
        }
        if opts.sort_asc {
            matches.sort_by(|a, b| a.0.cmp(&b.0));
        } else {
            matches.sort_by(|a, b| b.0.cmp(&a.0));
        }
        matches.into_iter().map(|(_, v)| v).collect()
    }

    /// Prune checkpoints matching explicit IDs or search filters (supports `dry_run: true` preview before deletion).
    pub fn prune_checkpoints(
        &self,
        agent_key: Option<&str>,
        checkpoint_ids: &[String],
        keyword: Option<&str>,
        before: Option<&str>,
        on_date: Option<&str>,
        dry_run: bool,
    ) -> Value {
        let id_filter: HashSet<&str> = checkpoint_ids.iter().map(String::as_str).collect();
        let candidates = if !id_filter.is_empty() {
            self.search_checkpoints(agent_key, None, None, None, false)
                .into_iter()
                .filter(|v| {
                    v.get("checkpointId")
                        .and_then(|x| x.as_str())
                        .map(|cid| id_filter.contains(cid))
                        .unwrap_or(false)
                })
                .collect::<Vec<_>>()
        } else {
            self.search_checkpoints(agent_key, keyword, before, on_date, false)
        };
        if dry_run {
            return json!({
                "dryRun": true,
                "matchedCount": candidates.len(),
                "matches": candidates,
            });
        }
        let mut removed = 0usize;
        let mut affected_tasks = HashSet::new();
        for item in &candidates {
            if let (Some(tid), Some(cid)) = (
                item.get("taskId").and_then(|v| v.as_str()),
                item.get("checkpointId").and_then(|v| v.as_str()),
            ) {
                if self.remove_checkpoint(tid, cid).is_ok() {
                    removed += 1;
                    affected_tasks.insert(tid.to_string());
                }
            }
        }
        json!({
            "dryRun": false,
            "removedCount": removed,
            "affectedTasks": affected_tasks.into_iter().collect::<Vec<_>>(),
            "removed": candidates,
        })
    }

    /// Build compact 3-layer checkpoint context for model prompts (reflecting all edits and removals).
    pub fn build_task_checkpoints_context(&self, snap: &ha_types::TaskSnapshot) -> String {
        let entries = self.store.replay(&self.store.journal_path(&snap.task_id));
        build_history_window(&snap.checkpoints, &entries)
    }

    pub(crate) fn take_pending_context_reset(
        &self,
        task_id: &str,
    ) -> Option<crate::PendingContextReset> {
        self.write_scheduler().pending_context_resets.remove(task_id)
    }

    pub(crate) fn peek_pending_atomic_checkpoint_save(
        &self,
        task_id: &str,
    ) -> Option<std::sync::Arc<crate::PendingAtomicCheckpointSave>> {
        self.read_scheduler()
            .pending_atomic_checkpoint_saves
            .get(task_id)
            .cloned()
    }

    /// A published rotation may only settle its own request, not a later identical save.
    pub(crate) fn ack_pending_atomic_checkpoint_save(
        &self,
        task_id: &str,
        published: &std::sync::Arc<crate::PendingAtomicCheckpointSave>,
    ) {
        let mut scheduler = self.write_scheduler();
        let pending = &mut scheduler.pending_atomic_checkpoint_saves;
        if pending
            .get(task_id)
            .is_some_and(|p| std::sync::Arc::ptr_eq(p, published))
        {
            pending.remove(task_id);
        }
    }

    pub(crate) fn has_pending_atomic_checkpoint_save(&self, task_id: &str) -> bool {
        self.read_scheduler()
            .pending_atomic_checkpoint_saves
            .contains_key(task_id)
    }

    /// Captures a lightweight workspace fingerprint (Git HEAD + dirty file hashes, or
    /// bounded directory walk for non-Git directories) for checkpoint branch diffing.
    pub(crate) fn capture_workspace_fingerprint(
        &self,
        cwd: &std::path::Path,
    ) -> ha_types::WorkspaceFingerprint {
        if let Some(fp) = capture_git_workspace_fingerprint(cwd) {
            return fp;
        }
        let mut dirty_files = BTreeMap::new();
        walk_non_git_workspace_fingerprint(cwd, cwd, 0, &mut dirty_files);
        ha_types::WorkspaceFingerprint {
            git_head: None,
            is_git_repo: false,
            dirty_files,
        }
    }

    pub(crate) fn git_diff_numstat_between(
        &self,
        cwd: &std::path::Path,
        old_head: Option<&str>,
    ) -> Option<String> {
        let cwd_str = cwd.to_string_lossy().into_owned();
        let is_git = std::process::Command::new("git")
            .args([
                "-C",
                &cwd_str,
                "rev-parse",
                "--is-inside-work-tree",
            ])
            .output()
            .ok()
            .is_some_and(|o| o.status.success());
        if !is_git {
            return None;
        }
        let target_rev = old_head
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("HEAD");
        let out = std::process::Command::new("git")
            .args([
                "-C",
                &cwd_str,
                "-c",
                "core.fsmonitor=false",
                "diff",
                "--stat",
                target_rev,
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if txt.is_empty() {
            None
        } else {
            Some(txt.chars().take(2000).collect())
        }
    }
}

fn file_metadata_fingerprint(path: &std::path::Path) -> (u64, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            (mtime_ns, meta.len())
        }
        Err(_) => (0, 0),
    }
}

fn walk_non_git_workspace_fingerprint(
    root: &std::path::Path,
    dir: &std::path::Path,
    depth: usize,
    out: &mut BTreeMap<String, ha_types::WorkspaceFileFingerprint>,
) {
    if depth > 6 || out.len() >= 2000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 2000 {
            break;
        }
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if matches!(name, ".git" | "node_modules" | "target" | ".next" | "dist") {
                continue;
            }
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_non_git_workspace_fingerprint(root, &path, depth + 1, out);
        } else if ft.is_file() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let (mtime_ns, size_bytes) = file_metadata_fingerprint(&path);
            out.insert(
                ha_types::normalize_review_path(&rel.to_string_lossy()),
                ha_types::WorkspaceFileFingerprint {
                    status: "present".into(),
                    mtime_ns,
                    size_bytes,
                },
            );
        }
    }
}

fn capture_git_workspace_fingerprint(
    cwd: &std::path::Path,
) -> Option<ha_types::WorkspaceFingerprint> {
    let cwd_str = cwd.to_string_lossy().into_owned();
    let head_out = std::process::Command::new("git")
        .args([
            "-C",
            &cwd_str,
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "rev-parse",
            "HEAD",
        ])
        .output()
        .ok()?;
    let git_head = if head_out.status.success() {
        Some(String::from_utf8_lossy(&head_out.stdout).trim().to_string())
    } else {
        let wt_out = std::process::Command::new("git")
            .args(["-C", &cwd_str, "rev-parse", "--is-inside-work-tree"])
            .output()
            .ok()?;
        if !wt_out.status.success() {
            return None;
        }
        None
    };

    let status_out = std::process::Command::new("git")
        .args([
            "-C",
            &cwd_str,
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v1",
            "-z",
        ])
        .output()
        .ok()?;
    if !status_out.status.success() {
        return None;
    }

    let mut dirty_files = BTreeMap::new();
    let raw = status_out.stdout;
    let mut chunks = raw.split(|b| *b == 0);
    while let Some(entry_bytes) = chunks.next() {
        if entry_bytes.len() < 4 {
            continue;
        }
        let status_code = String::from_utf8_lossy(&entry_bytes[..2]).trim().to_string();
        let rel_raw = String::from_utf8_lossy(&entry_bytes[3..]).to_string();
        if entry_bytes[0] == b'R' || entry_bytes[1] == b'R' || entry_bytes[0] == b'C' {
            chunks.next();
        }
        if rel_raw.is_empty() {
            continue;
        }
        let abs = cwd.join(&rel_raw);
        let (mtime_ns, size_bytes) = if status_code.contains('D') {
            (0, 0)
        } else if abs.is_file() {
            file_metadata_fingerprint(&abs)
        } else {
            (0, 0)
        };
        dirty_files.insert(
            ha_types::normalize_review_path(&rel_raw),
            ha_types::WorkspaceFileFingerprint {
                status: if status_code.is_empty() { "M".into() } else { status_code },
                mtime_ns,
                size_bytes,
            },
        );
    }

    Some(ha_types::WorkspaceFingerprint {
        git_head,
        is_git_repo: true,
        dirty_files,
    })
}
