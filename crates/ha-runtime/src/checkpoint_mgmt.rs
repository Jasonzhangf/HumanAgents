use crate::KernelRuntime;
use ha_operators::context_op::build_history_window;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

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
        if !self.read_state().tasks.contains_key(task_id) {
            return Err(ha_types::KernelError::UnknownTask(task_id.to_string()));
        }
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
        self.store
            .append(&self.store.journal_path(task_id), "checkpoint.edited", m)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "checkpointId": checkpoint_id, "edited": true }),
        );
        Ok(self.get_task(task_id).unwrap())
    }

    /// Remove a single checkpoint by ID from a task's timeline & future model context.
    pub fn remove_checkpoint(
        &self,
        task_id: &str,
        checkpoint_id: &str,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        if !self.read_state().tasks.contains_key(task_id) {
            return Err(ha_types::KernelError::UnknownTask(task_id.to_string()));
        }
        let mut m = BTreeMap::new();
        m.insert("checkpointId".into(), Value::String(checkpoint_id.to_string()));
        self.store
            .append(&self.store.journal_path(task_id), "checkpoint.removed", m)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "checkpointId": checkpoint_id, "removed": true }),
        );
        Ok(self.get_task(task_id).unwrap())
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
        let kw = keyword
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty());
        let before_str = before.map(str::trim).filter(|s| !s.is_empty());
        let on_date_str = on_date.map(str::trim).filter(|s| !s.is_empty());
        let tasks = self.list_tasks_for_agent_raw(agent_key, true);
        let mut matches: Vec<(String, Value)> = Vec::new();
        for t in tasks {
            for c in &t.snapshot.checkpoints {
                let ts = if c.created_at.is_empty() {
                    t.snapshot.updated_at.as_str()
                } else {
                    c.created_at.as_str()
                };
                if let Some(b) = before_str {
                    let cmp_len = b.len().min(ts.len());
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
                        "{} {} {} {} {}",
                        t.snapshot.title, c.title, c.summary, c.detail, c.checkpoint_id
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
                        "checkpointId": c.checkpoint_id,
                        "title": c.title,
                        "summary": c.summary,
                        "createdAt": ts,
                        "outcome": c.outcome,
                        "branch": if c.outcome == "failed" { "error" } else { "main" },
                    }),
                ));
            }
        }
        if sort_asc {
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

    /// Local session error-slot index file under `<data_root>/sessions/error-slots/<safe_agent>.jsonl`.
    pub fn session_error_slot_path(&self, agent_key: &str) -> std::path::PathBuf {
        let safe: String = agent_key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
            .collect();
        self.config
            .data_root
            .join("sessions")
            .join("error-slots")
            .join(format!("{safe}.jsonl"))
    }

    /// Record a failed checkpoint's title-only reference into the session's local error slot
    /// so it stays searchable without polluting the clean main context.
    pub fn record_error_checkpoint_slot(
        &self,
        agent_key: &str,
        task_id: &str,
        checkpoint_id: &str,
        title: &str,
    ) {
        let mut m = BTreeMap::new();
        m.insert("agentKey".into(), Value::String(agent_key.to_string()));
        m.insert("taskId".into(), Value::String(task_id.to_string()));
        m.insert("checkpointId".into(), Value::String(checkpoint_id.to_string()));
        m.insert("title".into(), Value::String(title.chars().take(80).collect()));
        m.insert("branch".into(), Value::String("error".into()));
        if let Err(err) = self.store.append(
            &self.session_error_slot_path(agent_key),
            "checkpoint.error_slot",
            m,
        ) {
            eprintln!(
                "[ha-runtime][checkpoint] failed to append checkpoint.error_slot for {agent_key}/{task_id}/{checkpoint_id}: {err}"
            );
        }
    }

    /// Read all title-only error-branch checkpoint entries recorded in a session's error slot.
    pub fn list_session_error_slot(&self, agent_key: &str) -> Vec<Value> {
        self.store
            .replay(&self.session_error_slot_path(agent_key))
            .into_iter()
            .filter(|e| e.kind == "checkpoint.error_slot")
            .map(|e| {
                let mut obj = serde_json::Map::new();
                obj.insert("ts".into(), Value::String(e.ts));
                for (k, v) in e.data {
                    obj.insert(k, v);
                }
                Value::Object(obj)
            })
            .collect()
    }
}
