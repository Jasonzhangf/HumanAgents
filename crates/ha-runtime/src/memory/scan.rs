use super::*;
use ha_operators::memory_lifecycle_op::{
    decide_memory_scope_and_project, fold_pending_memory_journal, resolve_memory_target_file_path,
    sanitize_project_memory_stem,
};
use pipeline_runtime::operators::parse_gate;

impl KernelRuntime {
    pub fn sanitize_erp_skill_slug(raw: &str) -> Result<String, String> {
        let slug = raw.trim().to_ascii_lowercase();
        if slug.is_empty() || slug.len() > 64 {
            return Err("scope=\"erp_skill\" 必须填写合法的 targetSkill（1–64 字符，仅允许小写字母、数字、连字符 `-` 或下划线 `_`，例如 `internal-collaboration-ticket`、`internal-tools`、`patrol-sentinel-scripts`、`web-search`）。".to_string());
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
        if let Some(home) = ha_types::home_dir() {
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
        resolve_memory_target_file_path(&self.config.data_root, scope.clone(), project_id)
    }

    fn stream_memory_path(&self, project_id: &str) -> PathBuf {
        let safe = sanitize_project_memory_stem(project_id);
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
        if let Err(err) = self
            .store
            .append(&self.stream_memory_path(project_id), "memory.stream", m)
        {
            eprintln!(
                "[ha-runtime][memory] failed to append memory.stream for {project_id}/{task_id}/{checkpoint_id}: {err}"
            );
        }
    }

    /// Resolve the authoritative `(scope, project_id)` for a memory approval proposal
    /// via `MEMORY_SCOPE_RESOLUTION_TABLE`.
    pub fn resolve_memory_scope_and_project(
        &self,
        requested_scope: MemoryTargetScope,
        requested_project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> (MemoryTargetScope, String) {
        let req_pid = parse_gate::first_non_empty(&[requested_project_id.as_deref()]);
        let explicit_exists = req_pid
            .filter(|pid| *pid != DEFAULT_GLOBAL_PROJECT_ID)
            .is_some_and(|pid| self.project_exists(pid));

        let needs_inference = !matches!(
            requested_scope,
            MemoryTargetScope::UserPreference | MemoryTargetScope::ErpSkill
        ) && !explicit_exists;

        let single_lineage_proj = if needs_inference {
            task_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|tid| self.infer_single_dispatch_lineage_project(tid))
        } else {
            None
        };

        let single_content_proj = if needs_inference && single_lineage_proj.is_none() {
            self.infer_single_content_matched_project(title, content)
        } else {
            None
        };

        decide_memory_scope_and_project(
            requested_scope,
            req_pid,
            explicit_exists,
            single_lineage_proj.as_deref(),
            single_content_proj.as_deref(),
        )
    }

    fn infer_single_dispatch_lineage_project(&self, tid: &str) -> Option<String> {
        let mut probe_tids = vec![tid.to_string()];
        if let Some(snap) = self.read_scheduler().tasks.get(tid).cloned() {
            if let Some(rest) = snap.title.strip_prefix("[记忆审计:") {
                if let Some(end) = rest.find(']') {
                    let audited = rest[..end].trim();
                    if !audited.is_empty() && audited != tid {
                        probe_tids.push(audited.to_string());
                    }
                }
            }
        }
        let mut lineage_projects: HashSet<String> = HashSet::new();
        for tkt in self.list_structured_tickets(None) {
            if let Some(ftid) = tkt.from_task_id.as_deref() {
                if probe_tids.iter().any(|p| p == ftid)
                    && !tkt.project_id.trim().is_empty()
                    && tkt.project_id != DEFAULT_GLOBAL_PROJECT_ID
                {
                    lineage_projects.insert(tkt.project_id);
                }
            }
        }
        {
            let st = self.read_scheduler();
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
        (lineage_projects.len() == 1).then(|| lineage_projects.into_iter().next().unwrap())
    }

    fn infer_single_content_matched_project(&self, title: &str, content: &str) -> Option<String> {
        let hay = format!("{title}\n{content}").to_ascii_lowercase();
        let mut matched_projects: Vec<String> = Vec::new();
        let st = self.read_workspaces();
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
                if needles.iter().any(|n| !n.is_empty() && hay.contains(n.as_str()))
                    && !matched_projects.contains(&proj.id)
                {
                    matched_projects.push(proj.id.clone());
                }
            }
        }
        (matched_projects.len() == 1).then(|| matched_projects.remove(0))
    }

    /// Explicitly enqueue a curated memory or ontology-conflict proposal for user approval.
    pub fn scan_completed_task_for_memory(&self, task_id: &str) -> Option<MemoryEntry> {
        let snap = self.read_scheduler().tasks.get(task_id).cloned()?;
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

    /// Reconstruct all non-removed memory entries via `PENDING_MEMORY_JOURNAL_EVENT_TABLE`.
    pub fn list_active_memories(&self, project_id: Option<&str>) -> Vec<MemoryEntry> {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        fold_pending_memory_journal(self.store.replay(&path)).into_active_memories(project_id)
    }

    pub fn is_task_memorized(&self, project_id: &str, task_id: &str) -> bool {
        let entries = self
            .store
            .replay_tail(&self.stream_memory_path(project_id), 200, 512 * 1024);
        entries
            .iter()
            .any(|e| e.data.get("taskId").and_then(|v| v.as_str()) == Some(task_id))
    }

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
            if !related && self.set_task_archived(&task.snapshot.task_id, true).is_ok() {
                evicted_ids.push(task.snapshot.task_id.clone());
            }
        }
        if !evicted_ids.is_empty() {
            let mut m = BTreeMap::new();
            m.insert("agentKey".into(), Value::String(agent_key.to_string()));
            m.insert("evictedTaskIds".into(), json!(evicted_ids));
            if let Err(err) = self
                .store
                .append(&self.chat_path(Some(agent_key)), "session.checkpoints_evicted", m)
            {
                eprintln!(
                    "[ha-runtime][memory] failed to append session.checkpoints_evicted for {agent_key}: {err}"
                );
            }
        }
        evicted_ids
    }
}
