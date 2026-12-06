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

    /// Resolve the authoritative `(scope, project_id)` for a memory approval proposal:
    /// even when a task originates from CEO (`gp-mvp`), any memory targeting or dispatched to
    /// a single concrete project MUST be classified as `ProjectMemory` for that project rather
    /// than leaking into `GlobalMemory`.
    pub fn resolve_memory_scope_and_project(
        &self,
        requested_scope: MemoryTargetScope,
        requested_project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> (MemoryTargetScope, String) {
        let req_pid = requested_project_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if requested_scope == MemoryTargetScope::UserPreference {
            return (
                MemoryTargetScope::UserPreference,
                req_pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID).to_string(),
            );
        }
        // 1) Explicit non-global projectId always routes to that project's ProjectMemory.
        if let Some(pid) = req_pid {
            if pid != DEFAULT_GLOBAL_PROJECT_ID && self.project_exists(pid) {
                return (MemoryTargetScope::ProjectMemory, pid.to_string());
            }
        }
        // 2) Dispatch lineage: if this task (or the audited closed task) dispatched tickets or
        //    child tasks to a single concrete non-global project, attribute to that project.
        if let Some(tid) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
            let mut probe_tids = vec![tid.to_string()];
            if let Some(snap) = self.read_state().tasks.get(tid).cloned() {
                if let Some(rest) = snap.title.strip_prefix("[记忆审计:") {
                    if let Some(end) = rest.find(']') {
                        let audited = rest[..end].trim();
                        if !audited.is_empty() && audited != tid {
                            probe_tids.push(audited.to_string());
                        }
                    }
                }
            }
            let mut lineage_projects: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let tickets = self.list_structured_tickets(None);
            for tkt in &tickets {
                if let Some(ftid) = tkt.from_task_id.as_deref() {
                    if probe_tids.iter().any(|p| p == ftid)
                        && !tkt.project_id.trim().is_empty()
                        && tkt.project_id != DEFAULT_GLOBAL_PROJECT_ID
                    {
                        lineage_projects.insert(tkt.project_id.clone());
                    }
                }
            }
            {
                let st = self.read_state();
                for t in st.tasks.values() {
                    if let Some(ptid) = t.parent_task_id.as_deref() {
                        if probe_tids.iter().any(|p| p == ptid) {
                            if let Some(pid) = t.project_id.as_deref() {
                                if !pid.trim().is_empty() && pid != DEFAULT_GLOBAL_PROJECT_ID {
                                    lineage_projects.insert(pid.to_string());
                                }
                            }
                        }
                    }
                }
            }
            if lineage_projects.len() == 1 {
                let only_proj = lineage_projects.into_iter().next().unwrap();
                return (MemoryTargetScope::ProjectMemory, only_proj);
            }
        }
        // 3) Unique registered-project match in title/content (only when exactly one concrete
        //    project matches; multi-project proposals stay GlobalMemory).
        let hay = format!("{title}\n{content}").to_ascii_lowercase();
        let mut matched_projects: Vec<String> = Vec::new();
        {
            let st = self.read_state();
            for ws in &st.workspaces.workspaces {
                let ws_base = std::path::Path::new(&ws.cwd)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                for proj in &ws.projects {
                    if proj.id == DEFAULT_GLOBAL_PROJECT_ID {
                        continue;
                    }
                    let mut needles: Vec<String> = vec![proj.id.to_ascii_lowercase()];
                    if ws_base.len() >= 4 {
                        needles.push(ws_base.clone());
                    }
                    let ws_name = ws.name.trim().to_ascii_lowercase();
                    if ws_name.len() >= 4 {
                        needles.push(ws_name);
                    }
                    if !ws.cwd.trim().is_empty() {
                        needles.push(ws.cwd.trim().to_ascii_lowercase());
                    }
                    if needles.iter().any(|n| !n.is_empty() && hay.contains(n.as_str())) {
                        if !matched_projects.contains(&proj.id) {
                            matched_projects.push(proj.id.clone());
                        }
                    }
                }
            }
        }
        if matched_projects.len() == 1 {
            return (MemoryTargetScope::ProjectMemory, matched_projects.remove(0));
        }
        (
            requested_scope,
            req_pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID).to_string(),
        )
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
        let (effective_scope, effective_proj) =
            self.resolve_memory_scope_and_project(scope, project_id, task_id, title, content);
        let target_path = self.memory_target_file(&effective_scope, Some(&effective_proj));
        let is_meta_reflection = task_id
            .and_then(|tid| self.get_task(tid))
            .map(|t| t.snapshot.creator_id.as_deref() == Some("framework-memory-auditor"))
            .unwrap_or(false)
            || title.starts_with("用户对记忆 Agent")
            || title.starts_with("用户记忆筛选偏好");
        let entry = MemoryEntry {
            id: format!("mem-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            scope: effective_scope,
            project_id: Some(effective_proj),
            task_id: task_id.map(ToString::to_string),
            checkpoint_id: None,
            title: title.to_string(),
            content: content.trim().to_string(),
            target_file: target_path.display().to_string(),
            status: MemoryApprovalStatus::Pending,
            approved: false,
            created_at: chrono::Utc::now().to_rfc3339(),
            review_advice: None,
            is_meta_reflection,
        };
        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        if let Ok(Value::Object(map)) = serde_json::to_value(&entry) {
            let mut m = BTreeMap::new();
            for (k, v) in map {
                m.insert(k, v);
            }
            if let Err(e) = self.store.append(&pending_path, "memory.pending", m) {
                eprintln!("[ha-runtime] failed to persist memory.pending {}: {e}", entry.id);
            }
        }
        entry
    }

    /// Daily midnight consolidation: NEVER auto-dump raw 15-task event logs into Memory Approval.
    /// Routine "what happened today" summaries have no durable value; only genuine project-level
    /// abstractions, reusable methods, and architecture rules proposed by the Memory Agent belong
    /// in the approval queue.
    pub fn run_daily_midnight_consolidation(&self) -> Option<MemoryEntry> {
        let _ = self.record_periodic_host_resource_summary("midnight_consolidation");
        None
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
                let _ = rt.run_daily_backup();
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
        if outcome != "succeeded" {
            return None;
        }
        if closed.parent_task_id.is_some() {
            return None;
        }
        if closed.creator_id.as_deref() != Some("user") {
            return None;
        }
        if let Some(akey) = closed.agent_key.as_deref() {
            if ha_types::ConsoleAgentRole::from_agent_key(akey) == ha_types::ConsoleAgentRole::Memory {
                return None;
            }
        }
        if closed.title.starts_with("[记忆审计")
            || closed.title.starts_with("[启动诊断")
            || closed.title.starts_with("[记忆偏好复盘")
            || closed.title.starts_with("Ticket [")
            || closed.title.starts_with("[实例取证")
            || closed.title.starts_with("[只读")
            || closed.title.starts_with("[生命周期守护")
            || closed.title.starts_with("[收到消息唤醒")
        {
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
        let user_signals = self.recent_user_conversation_signals(Some(&proj_id), 8);
        let user_signal_block = if user_signals.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n[本项目近期用户会话信号（观察用户关注点、不关注点与高频纠偏）]\n{}",
                user_signals.join("\n")
            )
        };
        let host_resource_block = self
            .record_periodic_host_resource_summary("memory_agent_patrol")
            .map(|summary_text| {
                format!(
                    "\n\n[本机资源状态与任务期 Agent 占用变化估算（已自动归档至 ~/.humanagent/memory/host-resource-summary.md）]\n{summary_text}"
                )
            })
            .unwrap_or_default();
        let freshness_check_clause = if ha_types::is_global_project(&proj_id) {
            "2. 全局总控处理中心记忆更新核查：对照现有 `global_memory` 与 `user_preference`，逐项检查「全局总控处理中心节点」的定位与职责、跨项目协作规范、工作区/多机环境拓扑及用户长期偏好是否有新增、变更或过时条目需要更新；仅当确有真实增量或纠偏时调用 `memory.propose_approval`（并写明更新/替代点），无变化则不重复提交；"
        } else {
            "2. 项目记忆与全局总控记忆更新核查：对照现有 `project_memory`（本项目定位、唯一 owner、架构边界与核心流程）以及 `global_memory` / `user_preference`（跨项目通用原则、用户长期偏好与全局协作/拓扑变化），检查是否有需要新增、更新或替代过时条目的内容；仅当确有真实增量或纠偏时调用 `memory.propose_approval`，无变化则不重复提交；"
        };
        let audit_directive = format!(
            "[任务结案触发 · 独立记忆与架构审计]\n已关闭任务：「{}」（{}，结果：{}）\n结案摘要：{}{}{}\n\n请作为独立只读的记忆审计 Agent（{}），严格遵循 `memory-curation` Skill 与已审批用户偏好执行以下 6 项扫描：\n1. 语义与架构审计：调用 task.inspect / checkpoint.read / session.list / code.query / code.search / file.read，核对本次任务及全部子任务的改动是否符合项目架构、唯一 owner 与语义不变量；如发现代码与语义漂移，立即通过 comm.send 通知本项目显式与隐式 Agent 自动修复；\n{freshness_check_clause}\n3. 第一宝贵资产优先筛选与项目 Skill 补充检查（Ontology + 用户记忆习惯画像 + Skill 补充）：对照现有记忆、工作区 `.agents/skills/` 与上方用户会话信号，仅当发现**现有记忆中缺失且高价值**的内容时，才将其**抽象为“在什么情况下做什么/禁做什么”的共有行为规则**并调用 `memory.propose_approval` 提交用户审批：\n   (a) 项目 Ontology、架构边界与流程真实规律（第一优先，经代码核实）；\n   (b) 用户在该项目中的关注点/不关注点、高频纠偏规律与筛选习惯（第一优先，结合会话对话）；\n   (c) Skills 补充建议与重点错误/痛苦记忆的抽象防复发规则。\n   (d) 项目记忆与全局记忆归属红线：即使任务由 CEO 发起，只要该记忆对应某个具体项目（或由 CEO 派发给具体项目执行的工单/子任务），必须使用 `scope=\"project_memory\"` 并填具体项目的 `projectId`，严禁归入 `global_memory`；只有跨所有项目通用的原则、全局总控协作规范与多机/工作区拓扑才归入 `global_memory`。\n4. 本机资源占用变化巡检：结合上方「本机资源状态与任务期 Agent 占用变化估算」，简明总结任务运行期间本机 CPU、GPU 与内存（Agent RSS / 整机内存）的占用变化与是否存在异常峰值/限流；常规数值仅写入巡检结论与 `host-resource-summary.md`，不要作为日常流水提交到 `memory.propose_approval`，仅当发现持续性资源瓶颈或需要调整低功耗/并发策略的长期规律时再提议；\n5. 零过程流水账禁令：严禁提交单次任务、票号、PR、分支或 commit 的具体执行过程描述，严禁提交启动诊断/自检、状态核对、常规交付摘要或已有重复事实。若无法抽象为长期可复用的共有行为规则或真实记忆更新，不要调用 `memory.propose_approval`；\n6. 审计收口：完成后调用 turn.end 输出简洁审计结论（说明是否发现架构漂移、本机 CPU/GPU/内存占用变化估算、是否检查了记忆更新以及是否提交了高价值审批项）。记忆 Agent 独立运行，不阻塞交付，也不替主任务宣称完成。",
            closed.title, closed.task_id, outcome, summary, user_signal_block, host_resource_block, memory_agent_key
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
        let snap = self.read_state().tasks.get(task_id).cloned()?;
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
        let mut review_by_id: std::collections::HashMap<String, ha_types::MemoryReviewAdvice> =
            std::collections::HashMap::new();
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
                "memory.reviewed" => {
                    if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                        if let Some(advice_val) = e.data.get("reviewAdvice") {
                            if let Ok(advice) =
                                serde_json::from_value::<ha_types::MemoryReviewAdvice>(
                                    advice_val.clone(),
                                )
                            {
                                review_by_id.insert(id.to_string(), advice);
                            }
                        }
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
                if let Some(advice) = review_by_id.get(&m.id) {
                    m.review_advice = Some(advice.clone());
                }
                m
            })
            .collect()
    }

    /// Build prompt section of active memories:
    /// Canonical global memory index path (`~/.humanagent/memory/memory.md`).
    pub fn global_memory_index_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("memory.md")
    }

    /// Canonical `SOUL.md` path (`~/.humanagent/memory/SOUL.md`).
    pub fn soul_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("SOUL.md")
    }

    /// Canonical `USER.md` path (`~/.humanagent/memory/USER.md`).
    pub fn user_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("USER.md")
    }

    fn read_capped_md(path: &std::path::Path, max_chars: usize) -> Option<String> {
        let raw = std::fs::read_to_string(path).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let clipped: String = trimmed.chars().take(max_chars).collect();
        Some(if trimmed.chars().count() > max_chars {
            format!("{clipped}\n...(truncated)")
        } else {
            clipped
        })
    }

    /// Cache-friendly scoped core memory loader for `turn_loop`:
    /// - CEO (or global scope): loads ONLY global `memory.md` (first 1000 bytes + progressive TOC).
    /// - Project roles (Explicit/Implicit/Subagents): loads ONLY that project's `memory.md`
    ///   (prefers `memory/projects/<pid>/memory.md`, falls back to `memory/projects/<pid>.md`).
    /// - Missing or empty files are silently skipped (no placeholder file or empty block created).
    /// - Excludes volatile reversed Layer-1 stream / pending items so KV cache prefix stays frozen.
    pub fn build_scoped_core_memory_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
    ) -> String {
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID);
        if role == ha_types::ConsoleAgentRole::Ceo || pid.is_none() {
            let candidates = [
                self.global_memory_index_path(),
                self.config.data_root.join("memory").join("global").join("memory.md"),
            ];
            for path in candidates {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Some(rendered) =
                        format_two_tier_memory_doc(&raw, &path, "全局核心记忆 (memory.md)", 1000)
                    {
                        return rendered;
                    }
                }
            }
            return String::new();
        }
        let pid = pid.unwrap();
        let proj_dir_doc = self
            .config
            .data_root
            .join("memory")
            .join("projects")
            .join(pid)
            .join("memory.md");
        let legacy_proj_doc = self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
        for path in [proj_dir_doc, legacy_proj_doc] {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Some(rendered) =
                    format_two_tier_memory_doc(&raw, &path, &format!("项目核心记忆 ({pid})"), 1000)
                {
                    return rendered;
                }
            }
        }
        String::new()
    }

    /// Loads `SOUL.md` + `USER.md` (fallback `user-preferences.md`) ONLY for user-facing roles
    /// (`Ceo` and `Explicit`). Returns `None` for `Implicit` / `Memory` / subagents, or when
    /// neither file exists / has content.
    pub fn build_explicit_persona_and_user_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
    ) -> Option<String> {
        if !matches!(
            role,
            ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
        ) {
            return None;
        }
        let soul = Self::read_capped_md(&self.soul_md_path(), 4000);
        let user = Self::read_capped_md(&self.user_md_path(), 4000).or_else(|| {
            let legacy = self.memory_target_file(&MemoryTargetScope::UserPreference, None);
            Self::read_capped_md(&legacy, 4000)
        });
        ha_operators::context_op::build_persona_and_user_reference_message(
            soul.as_deref(),
            user.as_deref(),
        )
    }

    /// Build context prompt from:
    /// 1) Two-tier `memory.md` index (first 1000 bytes verbatim + progressive heading/link directory of remainder)
    ///    for global `memory.md` and (when scoped) `memory/projects/<projectId>.md`.
    /// 2) Active curated & stream memory entries:
    ///    - Approved memories are tagged `[已审批]`.
    ///    - Unapproved pending memories are STILL read by default, explicitly tagged `[未审批]`.
    ///    - Removed memories are completely excluded.
    pub fn build_memory_context_prompt(&self, project_id: Option<&str>) -> String {
        let mut sections = Vec::<String>::new();

        let global_idx = self.global_memory_index_path();
        if let Ok(raw) = std::fs::read_to_string(&global_idx) {
            if let Some(rendered) = format_two_tier_memory_doc(&raw, &global_idx, "全局核心记忆 (memory.md)", 1000) {
                sections.push(rendered);
            }
        }

        if let Some(pid) = project_id.filter(|s| !s.trim().is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID) {
            let proj_doc = self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
            if let Ok(raw) = std::fs::read_to_string(&proj_doc) {
                if let Some(rendered) = format_two_tier_memory_doc(&raw, &proj_doc, &format!("项目核心记忆 ({pid})"), 1000) {
                    sections.push(rendered);
                }
            }
        }

        let memories = self.list_active_memories(project_id);
        if !memories.is_empty() {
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
            sections.push(lines.join("\n"));
        }

        sections.join("\n\n")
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

    /// Sends a user revision comment back to the Memory Agent so it re-organizes and
    /// re-submits an improved, cleanly formatted Markdown memory proposal.
    pub fn revise_pending_memory(
        self: &std::sync::Arc<Self>,
        id: &str,
        comment: &str,
    ) -> Result<Option<String>, crate::KernelError> {
        let trimmed = comment.trim();
        if trimmed.is_empty() {
            return Err(crate::KernelError::Invalid("修改意见不能为空".into()));
        }
        let target = self
            .list_pending_memories()
            .into_iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id));
        let Some(entry) = target else {
            return Ok(None);
        };
        let _ = self.resolve_pending_memory(id, false);
        let pid = entry
            .get("projectId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let mem_agent = ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Memory);
        let scope_str = entry
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("project_memory");
        let orig_title = entry
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("未命名记忆提案");
        let orig_content = entry
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let directive = format!(
            "[记忆修订 · 按用户意见重新整理]\n用户对原待审批记忆提案给出了修改意见，请你按意见重新提炼并再次调用 `memory.propose_approval(scope=\"{scope_str}\", projectId=\"{pid}\", title=\"...\", content=\"...\")` 提交新版提案，完成后立即 `turn.end`。\n\n【原标题】{}\n【原内容】\n{}\n\n【用户修改意见】\n{}\n\n要求：\n1. 严格遵循用户修改意见；\n2. 只保留项目级抽象、有价值的方法或高价值规则，去除日常流水账；\n3. 使用清晰易读的 Markdown 结构（如 `### 适用场景`、`### 核心方法或抽象规则`、`### 价值与边界`）。",
            orig_title, orig_content, trimmed
        );
        let cwd = self.find_project_cwd(&pid);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: format!("[记忆修订] {orig_title}"),
                directive,
                workspace_cwd: cwd,
                project_id: Some(pid),
                agent_key: Some(mem_agent.clone()),
                initial_owner: Some(mem_agent),
                creator_id: Some("user".to_string()),
                ..Default::default()
            },
            true,
        )?;
        Ok(Some(created.snapshot.task_id))
    }

    pub fn record_memory_review_advice(
        &self,
        id: &str,
        advice: ha_types::MemoryReviewAdvice,
    ) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        m.insert("reviewAdvice".into(), json!(advice));
        self.store.append(&path, "memory.reviewed", m).is_ok()
    }

    /// Spawn a read-only independent `SubagentRole::Reviewer` task inside the proposal's
    /// target project to audit facts, scope, and durability against the codebase & existing memory.
    /// Auto policy: when `auto_reject == true` and Reviewer returns `REJECT`, the proposal is
    /// automatically rejected; `APPROVE` NEVER auto-approves and always waits for human confirmation.
    pub fn request_memory_independent_review(
        self: &std::sync::Arc<Self>,
        id: &str,
        auto_reject: bool,
    ) -> Result<Option<Value>, crate::KernelError> {
        let entry_opt = self
            .list_active_memories(None)
            .into_iter()
            .find(|m| m.id == id && !m.approved && m.status == MemoryApprovalStatus::Pending);
        let Some(entry) = entry_opt else {
            return Ok(None);
        };
        let pid = entry
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        let cwd = self.find_project_cwd(&pid);
        let implicit_key = ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Implicit);
        let scope_label = match entry.scope {
            MemoryTargetScope::UserPreference => "用户偏好 (user_preference)",
            MemoryTargetScope::GlobalMemory => "全局记忆 (global_memory)",
            MemoryTargetScope::ProjectMemory => "项目记忆 (project_memory)",
        };
        let auto_flag = if auto_reject { "auto" } else { "manual" };
        let creator_tag = format!("framework-memory-reviewer:{id}:{auto_flag}");
        let directive = format!(
            "[记忆提案独立审计 · 只读 Reviewer]\n\
            你是当前项目（{pid}）的独立只读 Reviewer。请核查下面这条待审批记忆提案是否值得入库：\n\
            - 提案 ID：{id}\n\
            - 归属：{scope_label}\n\
            - 标题：{}\n\
            - 内容：\n{}\n\n\
            请执行只读核查：\n\
            1. 核对提案中的文件路径、符号、架构约束或规则是否与当前代码库事实一致，有无虚构或过时信息；\n\
            2. 核对是否属于高价值、可复用的项目级规则/方法/抽象（而非单次任务流水账、状态播报或与现有记忆重复的冗余条目）；\n\
            3. 核对归属范围是否正确（特定项目细节不得混入全局记忆）；\n\
            4. 不要修改任何文件，不要调用 ask.user / permission.request；核查完成后立即调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`。\n\
            5. `summary` 第一行必须严格以 `VERDICT: APPROVE` 或 `VERDICT: REJECT` 开头，随后换行给出 2–4 句简洁、带代码/记忆证据的审计建议。",
            entry.title, entry.content
        );
        let created = self.create_task(
            crate::TaskCreateInput {
                title: format!("[记忆独立审计] {}", entry.title),
                directive,
                workspace_cwd: cwd,
                project_id: Some(pid.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key),
                creator_id: Some(creator_tag),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                write_scope: Vec::new(),
                ..Default::default()
            },
            true,
        )?;
        let reviewer_tid = created.snapshot.task_id.clone();
        let advice = ha_types::MemoryReviewAdvice {
            status: "running".to_string(),
            verdict: "pending".to_string(),
            reason: format!(
                "已派发项目 {pid} 独立 Reviewer 审计{}...",
                if auto_reject { "（开启自动拒绝）" } else { "" }
            ),
            auto_rejected: false,
            reviewer_task_id: Some(reviewer_tid.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(id, advice.clone());
        Ok(Some(json!({
            "ok": true,
            "id": id,
            "projectId": pid,
            "autoReject": auto_reject,
            "reviewerTaskId": reviewer_tid,
            "reviewAdvice": advice,
        })))
    }

    /// Callback invoked when a `framework-memory-reviewer:<mem_id>:<auto|manual>` Reviewer task finishes.
    /// Returns `true` if `snap` was a memory independent review task (handled & self-closed).
    pub(crate) fn complete_memory_independent_review(
        &self,
        snap: &ha_types::TaskSnapshot,
        outcome: &str,
        summary_note: &str,
    ) -> bool {
        let Some(creator) = snap.creator_id.as_deref() else {
            return false;
        };
        let Some(rest) = creator.strip_prefix("framework-memory-reviewer:") else {
            return false;
        };
        let mut parts = rest.splitn(2, ':');
        let mem_id = parts.next().unwrap_or("").trim();
        let auto_reject = parts.next().unwrap_or("manual").trim() == "auto";
        if mem_id.is_empty() {
            return false;
        }

        let trimmed = summary_note.trim();
        let upper = trimmed.to_ascii_uppercase();
        let first_line = trimmed.lines().next().unwrap_or("").trim().to_ascii_uppercase();
        let is_reject = outcome.eq_ignore_ascii_case("failed")
            || first_line.contains("VERDICT: REJECT")
            || first_line.starts_with("REJECT")
            || (upper.contains("VERDICT: REJECT") && !upper.contains("VERDICT: APPROVE"));

        let verdict = if is_reject { "reject" } else { "approve" };
        let status = if is_reject {
            if auto_reject {
                "auto_rejected"
            } else {
                "recommend_reject"
            }
        } else {
            // APPROVE NEVER auto-approves — always requires human confirmation.
            "recommend_approve"
        };
        let reason = if trimmed.is_empty() {
            if is_reject {
                "独立审计建议拒绝该提案。".to_string()
            } else {
                "独立审计建议通过，待人工确认入库。".to_string()
            }
        } else {
            trimmed.to_string()
        };

        let auto_rejected = is_reject && auto_reject && self.resolve_pending_memory(mem_id, false);
        let advice = ha_types::MemoryReviewAdvice {
            status: status.to_string(),
            verdict: verdict.to_string(),
            reason,
            auto_rejected,
            reviewer_task_id: Some(snap.task_id.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(mem_id, advice);

        let mut close_map = BTreeMap::new();
        close_map.insert("outcome".into(), Value::String(outcome.to_string()));
        close_map.insert("summary".into(), Value::String(trimmed.to_string()));
        close_map.insert("closedBy".into(), Value::String("framework-memory-reviewer".into()));
        let _ = self
            .store
            .append(&self.store.journal_path(&snap.task_id), "task.closed", close_map);
        true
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
            let is_meta_reflection = entry_opt
                .as_ref()
                .map(|e| {
                    e.is_meta_reflection
                        || e.title.starts_with("用户对记忆 Agent")
                        || e.title.starts_with("用户记忆筛选偏好")
                })
                .unwrap_or(false);
            if !is_meta_reflection {
                m.insert("trackReflection".into(), Value::Bool(true));
            }
            "memory.removed"
        };
        let mut ok = match self.store.append(&path, kind, m) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("[ha-runtime] resolve_pending_memory append failed for {id}: {e}");
                false
            }
        };
        if let Some(entry) = entry_opt {
            let target = PathBuf::from(&entry.target_file);
            if approved {
                let marker = format!("<!-- mem:{} -->", entry.id);
                let existing = std::fs::read_to_string(&target).unwrap_or_default();
                if !existing.contains(&marker) {
                    let block = format!(
                        "\n{marker}\n- [已审批] {}: {}\n<!-- /mem:{} -->\n",
                        entry.title, entry.content, entry.id
                    );
                    if let Err(e) = crate::workspace::write_file_atomic(&target, &format!("{existing}{block}")) {
                        eprintln!("[ha-runtime] failed to write approved memory {}: {e}", target.display());
                        ok = false;
                    }
                }
            } else if let Ok(existing) = std::fs::read_to_string(&target) {
                let start_tag = format!("<!-- mem:{} -->", entry.id);
                let end_tag = format!("<!-- /mem:{} -->", entry.id);
                if let (Some(s), Some(e)) = (existing.find(&start_tag), existing.find(&end_tag)) {
                    let mut cleaned = String::new();
                    cleaned.push_str(&existing[..s]);
                    cleaned.push_str(&existing[e + end_tag.len()..]);
                    if let Err(err) = crate::workspace::write_file_atomic(&target, &cleaned) {
                        eprintln!("[ha-runtime] failed to clean removed memory {}: {err}", target.display());
                        ok = false;
                    }
                }
            }
        }
        ok
    }

    /// Schedule a debounced post-rejection habit reflection so that once the user finishes
    /// rejecting a batch of memory proposals (and stops clicking / leaves), the Memory Agent
    /// analyzes WHY they were rejected and proposes an abstracted `user_preference` rule.
    pub fn schedule_rejection_habit_reflection(self: &std::sync::Arc<Self>, debounce_secs: u64) {
        use std::sync::atomic::Ordering;
        let gen = self.rejection_reflection_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(debounce_secs)).await;
            if rt.rejection_reflection_gen.load(Ordering::SeqCst) == gen {
                let _ = rt.trigger_rejection_habit_reflection();
            }
        });
    }

    /// Read recent user conversation messages from the explicit/CEO chat journal so the
    /// Memory Agent can observe what the user focuses on, ignores, and repeatedly corrects.
    pub fn recent_user_conversation_signals(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> Vec<String> {
        let agent_key = match project_id {
            Some(pid) if !pid.trim().is_empty() && !ha_types::is_global_project(pid) => {
                ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit)
            }
            _ => DEFAULT_CEO_AGENT_KEY.to_string(),
        };
        let entries = self.read_chat_history(Some(&agent_key));
        let mut msgs: Vec<String> = entries
            .into_iter()
            .filter(|e| e.kind == "chat.message")
            .filter(|e| e.data.get("role").and_then(|v| v.as_str()) == Some("user"))
            .filter_map(|e| {
                let text = e.data.get("content").and_then(|v| v.as_str())?.trim();
                if text.is_empty() {
                    return None;
                }
                let clipped: String = text.chars().take(180).collect();
                Some(format!("- {}", clipped.replace('\n', " ")))
            })
            .collect();
        if msgs.len() > limit {
            msgs = msgs.split_off(msgs.len() - limit);
        }
        msgs
    }

    /// Immediately scan all un-reflected user-rejected memory proposals, mark them reflected
    /// (idempotent watermark), and dispatch a `[记忆偏好复盘]` task to the Memory Agent to
    /// abstract the user's rejection/approval features and conversation focus into a
    /// `user_preference` proposal ("memory about the Memory Agent").
    pub fn trigger_rejection_habit_reflection(self: &std::sync::Arc<Self>) -> Option<String> {
        use std::sync::atomic::Ordering;
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let entries = self.store.replay(&path);
        let mut by_id: std::collections::HashMap<String, MemoryEntry> =
            std::collections::HashMap::new();
        let mut approved_ids: Vec<String> = Vec::new();
        let mut seen_approved: HashSet<String> = HashSet::new();
        let mut reflected_ids: HashSet<String> = HashSet::new();
        let mut unreflected_removed_ids: Vec<String> = Vec::new();
        let mut seen_removed: HashSet<String> = HashSet::new();

        for e in entries {
            match e.kind.as_str() {
                "memory.pending" => {
                    if let Ok(entry) = serde_json::from_value::<MemoryEntry>(Value::Object(
                        e.data.into_iter().collect(),
                    )) {
                        by_id.insert(entry.id.clone(), entry);
                    }
                }
                "memory.approved" => {
                    if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                        if seen_approved.insert(id.to_string()) {
                            approved_ids.push(id.to_string());
                        }
                    }
                }
                "memory.rejection_reflected" => {
                    if let Some(arr) = e.data.get("ids").and_then(|v| v.as_array()) {
                        for id in arr.iter().filter_map(|v| v.as_str()) {
                            reflected_ids.insert(id.to_string());
                        }
                    }
                }
                "memory.removed" => {
                    let tracked = e
                        .data
                        .get("trackReflection")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if tracked {
                        if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                            if seen_removed.insert(id.to_string()) {
                                unreflected_removed_ids.push(id.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let approved_samples: Vec<String> = approved_ids
            .into_iter()
            .rev()
            .filter_map(|id| by_id.get(&id))
            .take(8)
            .enumerate()
            .map(|(idx, e)| {
                let snippet: String = e.content.chars().take(180).collect();
                format!(
                    "{}. [{} | {:?} | 项目:{}] 标题：{}\n   内容摘要：{}",
                    idx + 1,
                    e.id,
                    e.scope,
                    e.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                    e.title,
                    snippet.replace('\n', " ")
                )
            })
            .collect();

        let batch: Vec<MemoryEntry> = unreflected_removed_ids
            .into_iter()
            .filter(|id| !reflected_ids.contains(id))
            .filter_map(|id| by_id.remove(&id))
            .filter(|e| {
                !e.title.starts_with("用户对记忆 Agent")
                    && !e.title.starts_with("用户记忆筛选偏好")
            })
            .collect();

        if batch.is_empty() {
            return None;
        }

        // Cancel any pending debounce timer and persist watermark BEFORE dispatching
        self.rejection_reflection_gen.fetch_add(1, Ordering::SeqCst);
        let batch_ids: Vec<String> = batch.iter().map(|e| e.id.clone()).collect();
        let mut wm = BTreeMap::new();
        wm.insert("ids".into(), json!(batch_ids));
        let _ = self.store.append(&path, "memory.rejection_reflected", wm);

        let rejected_samples = batch
            .iter()
            .take(15)
            .enumerate()
            .map(|(idx, e)| {
                let snippet: String = e.content.chars().take(240).collect();
                format!(
                    "{}. [{} | {:?} | 项目:{}] 标题：{}\n   内容摘要：{}",
                    idx + 1,
                    e.id,
                    e.scope,
                    e.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                    e.title,
                    snippet.replace('\n', " ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let approved_block = if approved_samples.is_empty() {
            "（暂无近期已批准样本）".to_string()
        } else {
            approved_samples.join("\n")
        };

        let mut chat_signals = self.recent_user_conversation_signals(None, 6);
        let first_proj = batch
            .iter()
            .filter_map(|e| e.project_id.as_deref())
            .find(|p| !ha_types::is_global_project(p));
        if let Some(pid) = first_proj {
            chat_signals.extend(self.recent_user_conversation_signals(Some(pid), 6));
        }
        let chat_block = if chat_signals.is_empty() {
            "（暂无近期用户会话样本）".to_string()
        } else {
            chat_signals.join("\n")
        };

        let memory_agent_key = ha_types::agent_key_for_project(
            DEFAULT_GLOBAL_PROJECT_ID,
            ha_types::ConsoleAgentRole::Memory,
        );
        let directive = format!(
            "[记忆偏好复盘 · 用户批准/拒绝特征与会话习惯抽象]\n\n一、本批被用户拒绝的提案（{} 条）：\n{}\n\n二、近期被用户批准的提案对照：\n{}\n\n三、近期用户会话对话信号（观察用户关注什么、不关注什么、经常纠正什么）：\n{}\n\n请作为独立只读的记忆审计 Agent（{}），执行用户习惯复盘：\n1. 对比「被拒绝提案」「已批准提案」与「用户会话高频关注/纠偏」，归纳用户拒绝与批准内容的共同特征、用户在不同项目中重点关注与不关注的内容；\n2. 将这些规律抽象为一条简洁、可执行的「用户对记忆 Agent 的筛选习惯规则」（按“触发场景 + 应当/禁止行为 + 原因”表达），作为用户对记忆 Agent 的长期偏好记忆；\n3. 调用 `memory.propose_approval(scope=\"user_preference\", title=\"用户对记忆 Agent 的筛选习惯：...\", content=\"...\")` 提交给用户审批（若已有完全一致的已审批偏好规则则不重复提交）；\n4. 完成后调用 `turn.end` 输出简洁复盘结论。",
            batch.len(),
            rejected_samples,
            approved_block,
            chat_block,
            memory_agent_key
        );

        let created = self
            .create_task(
                crate::TaskCreateInput {
                    title: format!("[记忆偏好复盘] 复盘 {} 条被拒提案并抽象用户习惯", batch.len()),
                    directive,
                    project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                    parent_task_id: None,
                    creator_id: Some("framework-memory-auditor".into()),
                    initial_owner: Some(memory_agent_key.clone()),
                    agent_key: Some(memory_agent_key),
                    workspace_cwd: self.find_project_cwd(DEFAULT_GLOBAL_PROJECT_ID),
                    ..Default::default()
                },
                true,
            )
            .ok()?;
        Some(created.snapshot.task_id)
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

/// Formats a `memory.md` file into two progressive context tiers:
/// - Tier 1: the first `head_byte_limit` bytes (default 1000, UTF-8 char-boundary safe) verbatim,
///   holding the description and the most critical facts.
/// - Tier 2: a compact directory/TOC of headings and linked memory files in the remainder, with
///   1-based line numbers so agents can progressively expand sections via `read_file`.
pub(crate) fn format_two_tier_memory_doc(
    raw: &str,
    path: &std::path::Path,
    label: &str,
    head_byte_limit: usize,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_str = path.display().to_string();
    if trimmed.len() <= head_byte_limit {
        return Some(format!("# {label}\n来源：`{path_str}`\n\n{trimmed}"));
    }

    // Find the largest valid UTF-8 char boundary <= head_byte_limit
    let mut split_at = head_byte_limit.min(trimmed.len());
    while split_at > 0 && !trimmed.is_char_boundary(split_at) {
        split_at -= 1;
    }
    let head = trimmed[..split_at].trim_end();
    let rest = &trimmed[split_at..];
    let head_lines = head.lines().count();

    let mut toc = Vec::<String>::new();
    for (idx, line) in rest.lines().enumerate() {
        let ltrim = line.trim();
        let line_no = head_lines + idx + 1;
        if ltrim.starts_with('#') {
            toc.push(format!("- L{line_no}: {ltrim}"));
        } else if ltrim.contains("](") && (ltrim.starts_with('-') || ltrim.starts_with('*')) {
            toc.push(format!("- L{line_no}: {ltrim}"));
        }
        if toc.len() >= 40 {
            toc.push("- ... (更多目录项请通过 read_file 展开)".to_string());
            break;
        }
    }

    let mut out = format!(
        "# {label}\n来源：`{path_str}`（首 {split_at} 字节核心摘要 + 目录索引，全文 {} 字节）\n\n{head}",
        trimmed.len()
    );
    if !toc.is_empty() {
        out.push_str("\n\n## 目录索引（按需使用 read_file 逐级展开）\n");
        out.push_str(&toc.join("\n"));
    } else {
        out.push_str(&format!(
            "\n\n[其余 {} 字节未展开，按需使用 read_file 读取 `{path_str}` L{} 起内容]",
            trimmed.len().saturating_sub(split_at),
            head_lines + 1
        ));
    }
    Some(out)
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
            let mut st = rt.write_state();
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

    #[tokio::test]
    async fn post_rejection_habit_reflection_batches_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-reject-reflect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let e1 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t1"),
            "tkt-101 收尾状态播报",
            "PR #101 已合并，核对了 3 个文件，未抽象为通用规则。",
        );
        let e2 = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("p1"),
            Some("t2"),
            "tkt-102 执行过程记录",
            "本轮派发了 2 个只读 worker 并跑了 cargo check。",
        );

        assert!(rt.resolve_pending_memory(&e1.id, false));
        assert!(rt.resolve_pending_memory(&e2.id, false));

        // 1. Trigger reflection after user finishes rejecting & leaves
        let reflect_tid = rt
            .trigger_rejection_habit_reflection()
            .expect("must dispatch [记忆偏好复盘] task for rejected batch");
        let reflect_task = rt.get_task(&reflect_tid).unwrap();
        assert!(reflect_task.snapshot.title.starts_with("[记忆偏好复盘]"));
        assert!(reflect_task.snapshot.directive.contains("tkt-101 收尾状态播报"));
        assert!(reflect_task.snapshot.directive.contains("tkt-102 执行过程记录"));
        assert!(reflect_task.snapshot.directive.contains("user_preference"));

        // 2. Idempotent watermark: calling again does not double-dispatch
        assert!(
            rt.trigger_rejection_habit_reflection().is_none(),
            "already reflected rejections must not re-trigger"
        );

        // 3. Rejecting a meta-reflection proposal itself does not recurse
        let meta = rt.propose_memory_for_approval(
            MemoryTargetScope::UserPreference,
            Some(DEFAULT_GLOBAL_PROJECT_ID),
            Some(&reflect_tid),
            "用户对记忆 Agent 的筛选习惯：禁止提交单次过程流水账",
            "仅提交抽象的共有行为规则。",
        );
        assert!(rt.resolve_pending_memory(&meta.id, false));
        assert!(
            rt.trigger_rejection_habit_reflection().is_none(),
            "rejecting a meta-reflection proposal must not recurse"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_tier_memory_md_loads_1000_byte_head_and_progressive_toc() {
        let dir = std::env::temp_dir().join(format!("ha-mem-idx-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("memory")).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let head_desc = "# 项目核心事实\nDescription: HumanAgent 是分布式长程自主 Agent 运行时。\n";
        let filler = "核心架构原则：骨架 + 算子 + 配置，状态由唯一真源驱动。\n".repeat(16);
        let tail = "\n## 部署与多机互联\n详细部署步骤正文不应该在首屏全量注入（SECRET_TAIL_BODY_MARKER）。\n- [网络拓扑](memory/network.md)\n\n## 故障排查手册\n更多排障细节。\n";
        let full_doc = format!("{head_desc}{filler}{tail}");
        assert!(full_doc.len() > 1000);
        std::fs::write(rt.global_memory_index_path(), &full_doc).unwrap();

        let ctx = rt.build_memory_context_prompt(None);
        assert!(ctx.contains("Description: HumanAgent 是分布式长程自主 Agent 运行时。"));
        assert!(ctx.contains("## 目录索引"));
        assert!(ctx.contains("## 部署与多机互联"));
        assert!(ctx.contains("## 故障排查手册"));
        assert!(ctx.contains("[网络拓扑](memory/network.md)"));
        assert!(
            !ctx.contains("SECRET_TAIL_BODY_MARKER"),
            "remainder body beyond 1000 bytes must not be eagerly dumped into context"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ceo_project_dispatched_memory_routes_to_project_memory_without_truncation() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-scope-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("routecodex");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("routecodex", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) CEO task dispatches a ticket to `proj_id`; proposing GlobalMemory on that CEO task
        //    MUST be reclassified to ProjectMemory for `proj_id` and preserve >800-char content.
        let ceo_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "CEO 派发 RouteCodex 任务".into(),
                    directive: "处理 routecodex 架构修复".into(),
                    project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.into()),
                    initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let _ = rt
            .create_structured_ticket(
                &proj_id,
                "task",
                "U2-A 封口收敛",
                "仅单层封口",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                Some(&ceo_task.snapshot.task_id),
            )
            .unwrap();

        let long_content = format!("{}END_MARKER_1200", "架构不变量说明。".repeat(120));
        assert!(long_content.chars().count() > 800);
        let entry = rt.propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            Some(DEFAULT_GLOBAL_PROJECT_ID),
            Some(&ceo_task.snapshot.task_id),
            "单帧投影两阶段单一封口不变量",
            &long_content,
        );
        assert_eq!(entry.scope, MemoryTargetScope::ProjectMemory);
        assert_eq!(entry.project_id.as_deref(), Some(proj_id.as_str()));
        assert!(
            entry.target_file.contains(&proj_id),
            "target_file should route to project memory, got: {}",
            entry.target_file
        );
        assert!(
            entry.content.ends_with("END_MARKER_1200"),
            "approval proposal content must not be truncated at 800 chars"
        );

        // 2) Truly cross-project proposal (no dispatched project & no unique project name) stays GlobalMemory.
        let global_entry = rt.propose_memory_for_approval(
            MemoryTargetScope::GlobalMemory,
            None,
            None,
            "通用代码审查原则",
            "任何项目都应遵守骨架 + 算子 + 配置与唯一真源。",
        );
        assert_eq!(global_entry.scope, MemoryTargetScope::GlobalMemory);
        assert_eq!(
            global_entry.project_id.as_deref(),
            Some(DEFAULT_GLOBAL_PROJECT_ID)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_independent_review_auto_rejects_reject_and_holds_approve_for_human() {
        let dir = std::env::temp_dir().join(format!(
            "ha-mem-ind-review-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("routecodex");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("routecodex", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Auto-reject mode + REJECT verdict => automatically rejected & removed from pending queue
        let bad = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some(&proj_id),
            None,
            "单次测试日志流水账",
            "今天跑了 cargo test 通过了。",
        );
        let res_bad = rt
            .request_memory_independent_review(&bad.id, true)
            .unwrap()
            .expect("should spawn reviewer task");
        let bad_tid = res_bad["reviewerTaskId"].as_str().unwrap().to_string();
        let bad_snap = rt.get_task(&bad_tid).unwrap().snapshot;
        assert_eq!(bad_snap.subagent_role, Some(ha_types::SubagentRole::Reviewer));
        assert_eq!(bad_snap.project_id.as_deref(), Some(proj_id.as_str()));
        assert!(rt.complete_memory_independent_review(
            &bad_snap,
            "succeeded",
            "VERDICT: REJECT\n属于单次过程流水账，无长期复用价值。"
        ));
        assert!(
            rt.list_pending_memories()
                .iter()
                .all(|m| m.get("id").and_then(|v| v.as_str()) != Some(bad.id.as_str())),
            "auto_reject=true with REJECT verdict must auto-reject and remove from pending"
        );

        // 2) Auto-reject mode + APPROVE verdict => NEVER auto-approves; stays Pending with recommend_approve
        let good = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some(&proj_id),
            None,
            "唯一真源状态机规则",
            "状态迁移仅通过 Organ Journal 追加事件驱动。",
        );
        let res_good = rt
            .request_memory_independent_review(&good.id, true)
            .unwrap()
            .expect("should spawn reviewer task");
        let good_tid = res_good["reviewerTaskId"].as_str().unwrap().to_string();
        let good_snap = rt.get_task(&good_tid).unwrap().snapshot;
        assert!(rt.complete_memory_independent_review(
            &good_snap,
            "succeeded",
            "VERDICT: APPROVE\n与代码库架构一致，建议人工确认后入库。"
        ));
        let pending_good = rt
            .list_active_memories(Some(&proj_id))
            .into_iter()
            .find(|m| m.id == good.id)
            .expect("APPROVE verdict must stay pending for human confirmation");
        assert!(!pending_good.approved);
        assert_eq!(pending_good.status, MemoryApprovalStatus::Pending);
        let advice = pending_good.review_advice.expect("reviewAdvice should be recorded");
        assert_eq!(advice.status, "recommend_approve");
        assert_eq!(advice.verdict, "approve");
        assert!(!advice.auto_rejected);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scoped_core_memory_and_persona_isolation_handles_missing_md_files() {
        let dir = std::env::temp_dir().join(format!(
            "ha-scoped-mem-persona-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1. When NO MD files exist: silently return empty/None without creating placeholder files
        assert!(rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Ceo, None).is_empty());
        assert!(rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Explicit, Some("proj-a")).is_empty());
        assert!(rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a")).is_empty());
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Ceo).is_none());
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Explicit).is_none());
        assert!(!rt.soul_md_path().exists());
        assert!(!rt.user_md_path().exists());

        // 2. Write global memory.md, proj-a memory.md, SOUL.md, USER.md
        let _ = std::fs::create_dir_all(dir.join("memory").join("projects").join("proj-a"));
        let _ = std::fs::write(rt.global_memory_index_path(), "# CEO Core\nGLOBAL_CEO_FACT");
        let _ = std::fs::write(
            dir.join("memory").join("projects").join("proj-a").join("memory.md"),
            "# Proj A Core\nPROJ_A_ONLY_FACT",
        );
        let _ = std::fs::write(rt.soul_md_path(), "SOUL_PERSONALITY_RULE");
        let _ = std::fs::write(rt.user_md_path(), "USER_HABIT_PREF");

        // CEO loads ONLY global memory.md + SOUL/USER
        let ceo_mem = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Ceo, Some("proj-a"));
        assert!(ceo_mem.contains("GLOBAL_CEO_FACT"));
        assert!(!ceo_mem.contains("PROJ_A_ONLY_FACT"));
        let ceo_pu = rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Ceo).unwrap();
        assert!(ceo_pu.contains("SOUL_PERSONALITY_RULE"));
        assert!(ceo_pu.contains("USER_HABIT_PREF"));

        // Project Explicit loads ONLY project memory.md + SOUL/USER
        let exp_mem = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Explicit, Some("proj-a"));
        assert!(exp_mem.contains("PROJ_A_ONLY_FACT"));
        assert!(!exp_mem.contains("GLOBAL_CEO_FACT"));
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Explicit).is_some());

        // Project Implicit loads ONLY project memory.md, NEVER SOUL/USER
        let imp_mem = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a"));
        assert!(imp_mem.contains("PROJ_A_ONLY_FACT"));
        assert!(!imp_mem.contains("GLOBAL_CEO_FACT"));
        assert!(rt.build_explicit_persona_and_user_prompt(ha_types::ConsoleAgentRole::Implicit).is_none());

        // 3. Adding volatile pending memory must NOT mutate scoped core memory prefix
        let before = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a"));
        let _ = rt.propose_memory_for_approval(
            MemoryTargetScope::ProjectMemory,
            Some("proj-a"),
            Some("t-volatile"),
            "Volatile stream note",
            "SHOULD_NOT_BREAK_CACHE_PREFIX",
        );
        let after = rt.build_scoped_core_memory_prompt(ha_types::ConsoleAgentRole::Implicit, Some("proj-a"));
        assert_eq!(before, after, "unapproved/stream memory must never mutate cached core memory prefix");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
