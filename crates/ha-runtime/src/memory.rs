use crate::KernelRuntime;
use ha_types::{
    MemoryApprovalStatus, MemoryEntry, MemoryTargetScope, TaskStatus, DEFAULT_CEO_AGENT_KEY,
    DEFAULT_GLOBAL_PROJECT_ID,
};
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
                let pid = project_id.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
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
        let proj = project_id.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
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
                ) && !t.snapshot.title.starts_with("[启动诊断")
                    && !t.snapshot.title.starts_with("[记忆审计")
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
                    t.snapshot.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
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
            Some(DEFAULT_GLOBAL_PROJECT_ID),
            None,
            &format!("每日全项目复盘总结 ({today_prefix})"),
            &body,
        );
        self.append_chat(
            "system",
            &format!("记忆 Agent 已完成每日 00:00 全项目复盘收敛（待审批：{}）", entry.id),
            Some(DEFAULT_CEO_AGENT_KEY),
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

    /// Activate the project's independent Memory Agent (`<projectId>:memory`) whenever a
    /// top-level task closes (succeeded/failed) so it actively scans semantics, architecture,
    /// project skills, and project memory — without blocking delivery or recursing on itself.
    pub fn activate_memory_agent_for_closed_task(
        self: &std::sync::Arc<Self>,
        closed: &ha_types::TaskSnapshot,
        outcome: &str,
    ) -> Option<String> {
        if !matches!(outcome, "succeeded" | "failed") {
            return None;
        }
        if closed.parent_task_id.is_some() {
            return None;
        }
        if let Some(akey) = closed.agent_key.as_deref() {
            if ha_types::ConsoleAgentRole::from_agent_key(akey) == ha_types::ConsoleAgentRole::Memory {
                return None;
            }
        }
        if closed.title.starts_with("[记忆审计") || closed.title.starts_with("[启动诊断") {
            return None;
        }
        let marker = format!("[记忆审计:{}]", closed.task_id);
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if st
                .tasks
                .values()
                .any(|t| !t.archived && t.title.starts_with(&marker))
            {
                return None;
            }
        }
        let proj_id = closed
            .project_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let memory_agent_key =
            ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Memory);
        let cwd = closed
            .workspace_cwd
            .clone()
            .or_else(|| self.find_project_cwd(&proj_id));
        let summary = closed
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(closed.output.as_str());
        let clipped_title: String = closed.title.chars().take(40).collect();
        let audit_directive = format!(
            "[任务结案触发 · 独立记忆与架构审计]\n已关闭任务：「{}」（{}，结果：{}）\n结案摘要：{}\n\n请作为独立只读的记忆审计 Agent（{}），严格遵循 `memory-curation` Skill 执行以下 4 项扫描：\n1. 语义与架构审计：调用 task.inspect / checkpoint.read / session.list / code.query / code.search / file.read，核对本次任务及全部子任务的改动是否符合项目架构、唯一 owner 与语义不变量；如发现代码与语义漂移，立即通过 comm.send 通知本项目显式与隐式 Agent 自动修复；\n2. 项目 Skill 补充检查与高价值缺失筛选（仅三类可调用 memory.propose_approval）：对照现有记忆与工作区 `.agents/skills/`，仅当发现**现有记忆中缺失且高价值**的以下三类内容时，才调用 `memory.propose_approval` 提交用户审批：\n   (a) Skills 补充建议（新沉淀的稳定流程、操作规范、工具边界或避坑守则）；\n   (b) 项目架构与流程的真实内容或新 Ontology（经代码核实的架构边界、主链路流程、新 Ontology 或语义冲突）；\n   (c) 重点错误记忆与痛苦记忆（返工/故障根因、踩坑教训、用户明确纠偏）。\n3. 零噪声禁令：严禁把常规执行过程流水账、启动诊断/自检、状态核对、常规交付摘要或已有重复事实提交审批。若本次未发现上述三类高价值缺失内容，不要调用 `memory.propose_approval`；\n4. 审计收口：完成后调用 turn.end 输出简洁审计结论（说明是否发现架构漂移、是否提交了高价值 Skill/Ontology/错误记忆审批项）。记忆 Agent 独立运行，不阻塞交付，也不替主任务宣称完成。",
            closed.title, closed.task_id, outcome, summary, memory_agent_key
        );
        let created = self
            .create_task(
                crate::TaskCreateInput {
                    title: format!("{marker} {clipped_title}"),
                    directive: audit_directive,
                    project_id: Some(proj_id),
                    parent_task_id: None,
                    creator_id: Some("framework-memory-auditor".into()),
                    initial_owner: Some(memory_agent_key.clone()),
                    agent_key: Some(memory_agent_key.clone()),
                    workspace_cwd: cwd,
                    ..Default::default()
                },
                true,
            )
            .ok()?;
        Some(created.snapshot.task_id)
    }

    /// Post-task Layer 1 stream memory recorder:
    /// Records completed task checkpoints into Layer 1 stream memory ONLY.
    /// Does NOT auto-enqueue routine task execution summaries into `pending.jsonl` —
    /// approval proposals must come exclusively from curated high-value Memory Agent
    /// proposals (`memory.propose_approval`: Skill supplements, missing real architecture /
    /// workflow / Ontology facts, and painful error memories).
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
            .unwrap_or_else(|| DEFAULT_GLOBAL_PROJECT_ID.to_string());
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

        // Layer 1: record into stream memory only (never auto-spam pending approval queue)
        self.record_checkpoint_to_stream_memory(
            &proj_id,
            task_id,
            &ckpt_id,
            &snap.title,
            summary_trimmed,
        );
        None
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
                .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn gate_memory_two_layer_approval() {
        let dir = std::env::temp_dir().join(format!("ha-mem-gate-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);

        // 1. Proposed memory defaults to [未审批] and is readable in prompt
        let e1 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t1"),
            "架构规则",
            "UI 与推理必须分层",
        );
        let prompt_before = rt.build_memory_context_prompt(Some("p1"));
        assert!(prompt_before.contains("[未审批]"), "Pending memory must be tagged [未审批]");
        assert!(prompt_before.contains("UI 与推理必须分层"));

        // 2. Approving turns it into [已审批]
        assert!(rt.resolve_pending_memory(&e1.id, true));
        let prompt_approved = rt.build_memory_context_prompt(Some("p1"));
        assert!(prompt_approved.contains("[已审批]"), "Approved memory must be tagged [已审批]");

        // 3. Proposing & removing removes it completely from memory context
        let e2 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t2"),
            "错误经验",
            "这条错误记忆应被移除",
        );
        assert!(rt.resolve_pending_memory(&e2.id, false));
        let prompt_after_remove = rt.build_memory_context_prompt(Some("p1"));
        assert!(!prompt_after_remove.contains("这条错误记忆应被移除"), "Removed memory must not remain in prompt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_completed_task_never_auto_enqueues_pending_approval() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-no-autospam-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);

        let created = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "[启动诊断] 状态自检与异常修复".into(),
                    directive: "启动自检".into(),
                    project_id: Some("p1".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let tid = created.snapshot.task_id.clone();
        {
            let mut st = rt.state.write().unwrap();
            if let Some(t) = st.tasks.get_mut(&tid) {
                t.status = TaskStatus::Succeeded;
                t.output = "启动诊断四步完成，本轮零派发。".into();
            }
        }

        // Routine / startup task scan writes stream memory only, zero pending approval items
        assert!(rt.scan_completed_task_for_memory(&tid).is_none());
        assert!(rt.is_task_memorized("p1", &tid));
        let grouped = rt.list_pending_memories_grouped(Some("p1"));
        assert_eq!(
            grouped
                .get("items")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(99),
            0,
            "routine task scan must never pollute pending approval queue"
        );
        // Midnight consolidation also excludes startup diagnostic tasks
        assert!(rt.run_daily_midnight_consolidation().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
