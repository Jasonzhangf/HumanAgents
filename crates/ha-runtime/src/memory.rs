use crate::KernelRuntime;
use ha_types::{MemoryApprovalStatus, MemoryEntry, MemoryTargetScope, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

impl KernelRuntime {
    fn memory_target_file(&self, scope: &MemoryTargetScope, project_id: Option<&str>) -> PathBuf {
        let root = self.config.data_root.join("memory");
        match scope {
            MemoryTargetScope::UserPreference => root.join("user-preferences.md"),
            MemoryTargetScope::GlobalMemory => root.join("global-memory.md"),
            MemoryTargetScope::ProjectMemory => {
                let pid = project_id.unwrap_or("gp-mvp");
                let safe: String = pid
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
                    .collect();
                root.join("projects").join(format!("{safe}.md"))
            }
        }
    }

    fn stream_memory_path(&self, project_id: &str) -> PathBuf {
        let safe: String = project_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
            .collect();
        self.config
            .data_root
            .join("memory")
            .join("stream")
            .join(format!("{safe}.jsonl"))
    }

    /// Layer 1: Record a committed checkpoint into the project's stream memory (unapproved by default).
    pub fn record_checkpoint_to_stream_memory(
        &self,
        project_id: &str,
        task_id: &str,
        checkpoint_id: &str,
        title: &str,
        summary: &str,
    ) {
        let mut m = BTreeMap::new();
        m.insert("projectId".into(), Value::String(project_id.to_string()));
        m.insert("taskId".into(), Value::String(task_id.to_string()));
        m.insert("checkpointId".into(), Value::String(checkpoint_id.to_string()));
        m.insert("title".into(), Value::String(title.to_string()));
        m.insert("summary".into(), Value::String(summary.chars().take(600).collect()));
        m.insert("approved".into(), Value::Bool(false));
        let _ = self
            .store
            .append(&self.stream_memory_path(project_id), "memory.stream", m);
    }

    /// Explicitly enqueue a curated memory or ontology-conflict proposal for user approval.
    pub fn propose_memory_for_approval(
        &self,
        scope: MemoryTargetScope,
        project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> MemoryEntry {
        let proj = project_id.unwrap_or("gp-mvp");
        let target_path = self.memory_target_file(&scope, Some(proj));
        let entry = MemoryEntry {
            id: format!("mem-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            scope,
            project_id: Some(proj.to_string()),
            task_id: task_id.map(ToString::to_string),
            checkpoint_id: None,
            title: title.to_string(),
            content: content.chars().take(800).collect(),
            target_file: target_path.display().to_string(),
            status: MemoryApprovalStatus::Pending,
            approved: false,
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        if let Ok(Value::Object(map)) = serde_json::to_value(&entry) {
            let mut m = BTreeMap::new();
            for (k, v) in map {
                m.insert(k, v);
            }
            let _ = self.store.append(&pending_path, "memory.pending", m);
        }
        entry
    }

    /// Run a daily cross-project consolidation summary (triggered after 00:00 midnight for CEO).
    pub fn run_daily_midnight_consolidation(&self) -> Option<MemoryEntry> {
        let today_prefix = chrono::Local::now().format("%Y-%m-%d").to_string();
        let tasks = self.list_tasks_raw(None, true);
        let summaries: Vec<String> = tasks
            .iter()
            .filter(|t| {
                matches!(
                    t.snapshot.status,
                    TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
                )
            })
            .take(15)
            .map(|t| {
                let sum = t
                    .snapshot
                    .checkpoint
                    .as_ref()
                    .map(|c| c.summary.as_str())
                    .unwrap_or(&t.snapshot.title);
                format!(
                    "[{}] {} ({:?}): {}",
                    t.snapshot.project_id.as_deref().unwrap_or("gp-mvp"),
                    t.snapshot.title,
                    t.snapshot.status,
                    sum.chars().take(120).collect::<String>()
                )
            })
            .collect();
        if summaries.is_empty() {
            return None;
        }
        let body = format!(
            "每日 00:00 跨项目收敛总结（{today_prefix}，共 {} 项）：\n{}",
            summaries.len(),
            summaries.join("\n")
        );
        let entry = self.propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            Some("gp-mvp"),
            None,
            &format!("每日全项目复盘总结 ({today_prefix})"),
            &body,
        );
        self.append_chat(
            "system",
            &format!("记忆 Agent 已完成每日 00:00 全项目复盘收敛（待审批：{}）", entry.id),
            Some("gp-mvp:ceo"),
            None,
            &[],
        );
        Some(entry)
    }

    /// Spawn a zero-polling background timer that wakes once per day at local 00:00:05
    /// to run CEO's cross-project daily memory consolidation.
    pub(crate) fn spawn_midnight_memory_consolidator(self: &std::sync::Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let now = chrono::Local::now();
                let next_midnight = (now + chrono::Duration::days(1))
                    .date_naive()
                    .and_hms_opt(0, 0, 5)
                    .and_then(|dt| dt.and_local_timezone(chrono::Local).single());
                let wait_secs = next_midnight
                    .map(|target| (target - now).num_seconds().max(60) as u64)
                    .unwrap_or(86_400);
                tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
                let _ = rt.run_daily_midnight_consolidation();
            }
        });
    }

    /// Memory Agent post-task scan:
    /// 1. Writes completed checkpoint into Layer 1 stream memory.
    /// 2. Classifies lessons/facts/preferences into user_preference / global_memory / project_memory
    ///    and enqueues a pending approval item (read by default as [未审批] until approved or removed).
    pub fn scan_completed_task_for_memory(&self, task_id: &str) -> Option<MemoryEntry> {
        let snap = self.state.read().unwrap().tasks.get(task_id).cloned()?;
        if !matches!(
            snap.status,
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
        ) {
            return None;
        }
        let proj_id = snap
            .project_id
            .clone()
            .unwrap_or_else(|| "gp-mvp".to_string());
        let ckpt_id = snap
            .checkpoint
            .as_ref()
            .map(|c| c.checkpoint_id.clone())
            .unwrap_or_else(|| format!("ckpt-{}", snap.task_id));
        let summary = snap
            .checkpoint
            .as_ref()
            .and_then(|c| c.compressed.as_ref().and_then(|cp| cp.result.clone()))
            .or_else(|| snap.checkpoint.as_ref().map(|c| c.summary.clone()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| snap.output.clone());
        let summary_trimmed = summary.trim();
        if summary_trimmed.is_empty() {
            return None;
        }

        // Layer 1: always enter stream memory first
        self.record_checkpoint_to_stream_memory(
            &proj_id,
            task_id,
            &ckpt_id,
            &snap.title,
            summary_trimmed,
        );

        let combined = format!("{} {} {}", snap.title, snap.directive, summary_trimmed);
        let lower = combined.to_ascii_lowercase();
        let scope = if combined.contains("偏好")
            || combined.contains("喜好")
            || combined.contains("习惯")
            || lower.contains("preference")
            || lower.contains("user style")
        {
            MemoryTargetScope::UserPreference
        } else if proj_id == "gp-mvp"
            || combined.contains("全局")
            || combined.contains("AGENTS.md")
        {
            MemoryTargetScope::GlobalMemory
        } else {
            MemoryTargetScope::ProjectMemory
        };

        let target_path = self.memory_target_file(&scope, Some(&proj_id));
        let entry = MemoryEntry {
            id: format!("mem-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            scope,
            project_id: Some(proj_id),
            task_id: Some(task_id.to_string()),
            checkpoint_id: Some(ckpt_id),
            title: snap.title.clone(),
            content: summary_trimmed.chars().take(400).collect(),
            target_file: target_path.display().to_string(),
            status: MemoryApprovalStatus::Pending,
            approved: false,
            created_at: chrono::Utc::now().to_rfc3339(),
        };

        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        if let Ok(Value::Object(map)) = serde_json::to_value(&entry) {
            let mut m = BTreeMap::new();
            for (k, v) in map {
                m.insert(k, v);
            }
            let _ = self.store.append(&pending_path, "memory.pending", m);
        }
        Some(entry)
    }

    /// Reconstruct all non-removed memory entries (both approved and unapproved/pending).
    pub fn list_active_memories(&self, project_id: Option<&str>) -> Vec<MemoryEntry> {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let entries = self.store.replay(&path);
        let mut approved_ids = HashSet::new();
        let mut removed_ids = HashSet::new();
        let mut raw_entries: Vec<MemoryEntry> = Vec::new();
        for e in entries {
            match e.kind.as_str() {
                "memory.approved" => {
                    if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                        approved_ids.insert(id.to_string());
                    }
                }
                "memory.removed" => {
                    if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                        removed_ids.insert(id.to_string());
                    }
                }
                "memory.pending" => {
                    if let Ok(item) = serde_json::from_value::<MemoryEntry>(json!(e.data)) {
                        raw_entries.push(item);
                    }
                }
                _ => {}
            }
        }
        raw_entries
            .into_iter()
            .filter(|m| !removed_ids.contains(&m.id))
            .filter(|m| {
                project_id.is_none()
                    || m.scope != MemoryTargetScope::ProjectMemory
                    || m.project_id.as_deref() == project_id
            })
            .map(|mut m| {
                if approved_ids.contains(&m.id) {
                    m.approved = true;
                    m.status = MemoryApprovalStatus::Approved;
                }
                m
            })
            .collect()
    }

    /// Build prompt section of active memories:
    /// - Approved memories are tagged `[已审批]`.
    /// - Unapproved pending memories are STILL read by default, explicitly tagged `[未审批]`.
    /// - Removed memories are completely excluded.
    pub fn build_memory_context_prompt(&self, project_id: Option<&str>) -> String {
        let memories = self.list_active_memories(project_id);
        if memories.is_empty() {
            return String::new();
        }
        let mut lines = vec!["# Memory Context (Layer 1 Stream + Curated Memories)".to_string()];
        for m in memories.iter().rev().take(24) {
            let tag = if m.approved { "[已审批]" } else { "[未审批]" };
            let scope_label = match m.scope {
                MemoryTargetScope::UserPreference => "用户偏好",
                MemoryTargetScope::GlobalMemory => "全局记忆",
                MemoryTargetScope::ProjectMemory => "项目记忆",
            };
            lines.push(format!("- {tag}[{scope_label}] {}: {}", m.title, m.content));
        }
        lines.join("\n")
    }

    pub fn list_pending_memories(&self) -> Vec<Value> {
        self.list_active_memories(None)
            .into_iter()
            .filter(|m| !m.approved && m.status == MemoryApprovalStatus::Pending)
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect()
    }

    pub fn list_pending_memories_grouped(&self, project_id: Option<&str>) -> Value {
        let items: Vec<MemoryEntry> = self
            .list_active_memories(project_id)
            .into_iter()
            .filter(|m| !m.approved && m.status == MemoryApprovalStatus::Pending)
            .collect();
        let mut by_scope: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
        for item in &items {
            let key = match item.scope {
                MemoryTargetScope::UserPreference => "用户喜好与偏好",
                MemoryTargetScope::GlobalMemory => "全局记忆",
                MemoryTargetScope::ProjectMemory => "项目记忆",
            };
            if let Ok(v) = serde_json::to_value(item) {
                by_scope.entry(key).or_default().push(v);
            }
        }
        let grouped: Vec<Value> = by_scope
            .into_iter()
            .map(|(group, entries)| json!({ "group": group, "items": entries }))
            .collect();
        let items_json: Vec<Value> = items
            .into_iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
        json!({ "items": items_json, "grouped": grouped })
    }

    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        let entry_opt = self
            .list_active_memories(None)
            .into_iter()
            .find(|m| m.id == id);
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        let kind = if approved {
            "memory.approved"
        } else {
            "memory.removed"
        };
        let ok = self.store.append(&path, kind, m).is_ok();
        if let Some(entry) = entry_opt {
            let target = PathBuf::from(&entry.target_file);
            if approved {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let marker = format!("<!-- mem:{} -->", entry.id);
                let existing = std::fs::read_to_string(&target).unwrap_or_default();
                if !existing.contains(&marker) {
                    let block = format!(
                        "\n{marker}\n- [已审批] {}: {}\n<!-- /mem:{} -->\n",
                        entry.title, entry.content, entry.id
                    );
                    let _ = std::fs::write(&target, format!("{existing}{block}"));
                }
            } else if let Ok(existing) = std::fs::read_to_string(&target) {
                let start_tag = format!("<!-- mem:{} -->", entry.id);
                let end_tag = format!("<!-- /mem:{} -->", entry.id);
                if let (Some(s), Some(e)) = (existing.find(&start_tag), existing.find(&end_tag)) {
                    let mut cleaned = String::new();
                    cleaned.push_str(&existing[..s]);
                    cleaned.push_str(&existing[e + end_tag.len()..]);
                    let _ = std::fs::write(&target, cleaned);
                }
            }
        }
        ok
    }

    /// Returns whether a task's checkpoint has already been written to Layer 1 stream memory.
    pub fn is_task_memorized(&self, project_id: &str, task_id: &str) -> bool {
        let entries = self
            .store
            .replay_tail(&self.stream_memory_path(project_id), 200, 512 * 1024);
        entries
            .iter()
            .any(|e| e.data.get("taskId").and_then(|v| v.as_str()) == Some(task_id))
    }

    /// When the user starts a new request unrelated to completed tasks whose checkpoints
    /// have already entered memory, evict those stale checkpoints from active session context.
    pub fn evict_memorized_checkpoints_if_unrelated(
        &self,
        agent_key: &str,
        new_request_text: &str,
    ) -> Vec<String> {
        let req_lower = new_request_text.to_ascii_lowercase();
        let req_tokens: HashSet<String> = req_lower
            .split(|c: char| !c.is_alphanumeric() && !('\u{4e00}'..='\u{9fff}').contains(&c))
            .filter(|w| w.chars().count() >= 2)
            .map(ToString::to_string)
            .collect();

        let completed = self
            .list_tasks_for_agent(Some(agent_key))
            .into_iter()
            .filter(|t| {
                matches!(
                    t.snapshot.status,
                    TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
                ) && !t.snapshot.archived
            })
            .collect::<Vec<_>>();

        let mut evicted_ids = Vec::new();
        for task in completed {
            let pid = task
                .snapshot
                .project_id
                .as_deref()
                .unwrap_or("gp-mvp");
            if !self.is_task_memorized(pid, &task.snapshot.task_id) {
                continue;
            }
            let title_lower = task.snapshot.title.to_ascii_lowercase();
            let related = !req_tokens.is_empty()
                && req_tokens.iter().any(|tok| title_lower.contains(tok.as_str()));
            if !related {
                if self.set_task_archived(&task.snapshot.task_id, true).is_ok() {
                    evicted_ids.push(task.snapshot.task_id.clone());
                }
            }
        }
        if !evicted_ids.is_empty() {
            let mut m = BTreeMap::new();
            m.insert("agentKey".into(), Value::String(agent_key.to_string()));
            m.insert("evictedTaskIds".into(), json!(evicted_ids));
            let _ = self
                .store
                .append(&self.chat_path(Some(agent_key)), "session.checkpoints_evicted", m);
        }
        evicted_ids
    }

    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let mut st = self.state.write().unwrap();
        st.queue.retain(|id| id != task_id);
        st.active.remove(task_id);
        let existed = st.tasks.remove(task_id).is_some();
        let _ = std::fs::remove_dir_all(self.store.task_dir(task_id));
        existed
    }

    /// Persist archive/unarchive state into the task's Organ Journal.
    pub fn set_task_archived(
        &self,
        task_id: &str,
        archived: bool,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        if !self.state.read().unwrap().tasks.contains_key(task_id) {
            return Err(ha_types::KernelError::UnknownTask(task_id.to_string()));
        }
        let kind = if archived {
            "task.archived"
        } else {
            "task.unarchived"
        };
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), kind, BTreeMap::new())?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state
                .write()
                .unwrap()
                .tasks
                .insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "archived": archived }),
        );
        Ok(self.get_task(task_id).unwrap())
    }

    /// Search archived tasks by keyword (case-insensitive match on title, taskId, directive, or summary).
    pub fn search_archived_tasks(
        &self,
        query: &str,
        agent_key: Option<&str>,
    ) -> Vec<crate::ProjectedTask> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.list_tasks_for_agent_raw(agent_key, true)
            .into_iter()
            .filter(|t| t.snapshot.archived)
            .filter(|t| {
                t.snapshot.task_id.to_ascii_lowercase().contains(&q)
                    || t.snapshot.title.to_ascii_lowercase().contains(&q)
                    || t.snapshot.directive.to_ascii_lowercase().contains(&q)
                    || t.snapshot
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.to_ascii_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .collect()
    }

    /// Update live task checklist steps, preserving edited history (`previous_title`)
    /// and keeping dropped steps visibly marked as `removed`.
    pub fn update_task_plan_steps(
        &self,
        task_id: &str,
        incoming: Vec<ha_types::PlanStep>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let prev_steps = {
            let st = self.state.read().unwrap();
            let snap = st
                .tasks
                .get(task_id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))?;
            snap.plan_steps.clone()
        };

        let mut merged: Vec<ha_types::PlanStep> = Vec::with_capacity(incoming.len() + prev_steps.len());
        let mut seen_ids = HashSet::new();

        for (idx, mut step) in incoming.into_iter().enumerate() {
            if step.id.trim().is_empty() {
                step.id = format!("step-{}", idx + 1);
            }
            seen_ids.insert(step.id.clone());
            if let Some(old) = prev_steps.iter().find(|p| p.id == step.id) {
                if old.title != step.title && step.previous_title.is_none() {
                    step.previous_title = Some(old.title.clone());
                    if step.status == ha_types::PlanStepStatus::Pending {
                        step.status = ha_types::PlanStepStatus::Edited;
                    }
                } else if step.previous_title.is_none() {
                    step.previous_title = old.previous_title.clone();
                }
            }
            merged.push(step);
        }

        for old in prev_steps {
            if !seen_ids.contains(&old.id) {
                merged.push(ha_types::PlanStep {
                    id: old.id,
                    title: old.title,
                    status: ha_types::PlanStepStatus::Removed,
                    previous_title: old.previous_title,
                });
            }
        }

        let mut data = BTreeMap::new();
        if let Ok(v) = serde_json::to_value(&merged) {
            data.insert("steps".into(), v);
        }
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.plan_updated", data)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.state
                .write()
                .unwrap()
                .tasks
                .insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id, "planUpdated": true }));
        Ok(self.get_task(task_id).unwrap())
    }
}
