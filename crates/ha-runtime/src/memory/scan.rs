use super::*;
impl KernelRuntime {
    pub fn sanitize_erp_skill_slug(raw: &str) -> Result<String, String> {
        let slug = raw.trim().to_ascii_lowercase();
        if slug.is_empty() || slug.len() > 64 {
            return Err("scope=\"erp_skill\" 必须填写合法的 targetSkill（1–64 字符，仅允许小写字母、数字、连字符 `-` 或下划线 `_`，例如 `internal-collaboration-ticket`、`ceo-explicit-routing`、`concurrent-dag-scheduling`、`internal-tools`）。".to_string());
        }
        if !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
        {
            return Err(format!(
                "非法的 targetSkill `{raw}`：仅允许小写字母、数字、`-` 与 `_`，严禁包含路径分隔符或 `..`。"
            ));
        }
        Ok(slug)
    }

    /// Resolves all Skill `SKILL.md` files to update when a user approves an `erp_skill` proposal:
    /// always updates `<data_root>/skills/<slug>/SKILL.md`; mirrors to `~/.agents/skills/<slug>/SKILL.md`
    /// when running against the user's real `~/.humanagent`; and mirrors to `<project_cwd>/.agents/skills/<slug>/SKILL.md`
    /// if that project mirror already exists.
    pub(super) fn erp_skill_target_files(
        &self,
        skill_slug: &str,
        project_id: Option<&str>,
    ) -> Vec<PathBuf> {
        let mut out = vec![self
            .config
            .data_root
            .join("skills")
            .join(skill_slug)
            .join("SKILL.md")];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            if self.config.data_root == home.join(".humanagent") {
                let home_skill = home
                    .join(".agents")
                    .join("skills")
                    .join(skill_slug)
                    .join("SKILL.md");
                if !out.contains(&home_skill) {
                    out.push(home_skill);
                }
            }
        }
        if let Some(pid) = project_id.filter(|s| !s.trim().is_empty() && !ha_types::is_global_project(s)) {
            if let Some(cwd) = self.find_project_cwd(pid) {
                let proj_skill = PathBuf::from(cwd)
                    .join(".agents")
                    .join("skills")
                    .join(skill_slug)
                    .join("SKILL.md");
                if proj_skill.is_file() && !out.contains(&proj_skill) {
                    out.push(proj_skill);
                }
            }
        }
        out
    }

    pub(super) fn memory_target_file(&self, scope: &MemoryTargetScope, project_id: Option<&str>) -> PathBuf {
        let root = self.config.data_root.join("memory");
        match scope {
            MemoryTargetScope::UserPreference => root.join("user-preferences.md"),
            MemoryTargetScope::GlobalMemory => root.join("global-memory.md"),
            MemoryTargetScope::ErpSkill => root.join("erp-improvements.md"),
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
        if requested_scope == MemoryTargetScope::ErpSkill {
            return (
                MemoryTargetScope::ErpSkill,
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
                    if let Ok(next_status) = ha_operators::fsm::evaluate_memory_approval_transition(
                        &m,
                        ha_operators::fsm::MemoryApprovalOp::HumanApprove,
                        true,
                    ) {
                        m.approved = true;
                        m.status = next_status;
                    }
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
