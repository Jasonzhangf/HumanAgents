use super::*;
use ha_operators::memory_lifecycle_op::{
    decide_memory_scope_and_project, fold_pending_memory_journal, resolve_memory_target_file_path,
    sanitize_project_memory_stem,
};
use pipeline_runtime::operators::parse_gate;

impl KernelRuntime {
    pub(super) fn memory_target_file(&self, scope: &MemoryTargetScope, project_id: Option<&str>) -> PathBuf {
        resolve_memory_target_file_path(&self.config.data_root, scope.clone(), project_id)
    }

    pub(super) fn stream_memory_path(&self, project_id: &str) -> PathBuf {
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
    /// via `MEMORY_SCOPE_RESOLUTION_TABLE` using explicit project or dispatch lineage only
    /// (free-text content matching is intentionally disallowed).
    ///
    /// Inference (dispatch lineage) is only valid for `project_memory`.
    /// Global/user-preference proposals never drift into a project bucket, and a project
    /// proposal that cannot be mapped to a registered project is rejected instead of
    /// creating an invisible `projects/<invalid>.md` / `projects/global.md` orphan.
    pub fn resolve_memory_scope_and_project(
        &self,
        requested_scope: MemoryTargetScope,
        requested_project_id: Option<&str>,
        task_id: Option<&str>,
        _title: &str,
        _content: &str,
    ) -> Result<(MemoryTargetScope, String), String> {
        let req_pid = parse_gate::first_non_empty(&[requested_project_id.as_deref()]);
        let explicit_exists = req_pid
            .filter(|pid| *pid != DEFAULT_GLOBAL_PROJECT_ID)
            .is_some_and(|pid| self.project_exists(pid));

        let project_scope = requested_scope == MemoryTargetScope::ProjectMemory;
        if project_scope && req_pid.is_some() && !explicit_exists {
            return Err(format!(
                "项目记忆提案的 projectId={:?} 不是已注册项目；请传入当前项目有效 ID，拒绝自动猜测归属。",
                requested_project_id
            ));
        }
        let single_lineage_proj = if project_scope && req_pid.is_none() {
            task_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|tid| self.infer_single_dispatch_lineage_project(tid))
        } else {
            None
        };
        let (effective_scope, effective_proj) = decide_memory_scope_and_project(
            requested_scope,
            req_pid,
            explicit_exists,
            single_lineage_proj.as_deref(),
            None,
        );
        if effective_scope == MemoryTargetScope::ProjectMemory {
            let valid_project = effective_proj != DEFAULT_GLOBAL_PROJECT_ID
                && !effective_proj.trim().is_empty()
                && self.project_exists(&effective_proj);
            if !valid_project {
                return Err(format!(
                    "项目记忆提案无法归属到已注册项目（requestedProjectId={:?}, resolvedProjectId={:?}）；请显式传入有效的 projectId，拒绝写入孤儿项目记忆文件。",
                    requested_project_id, effective_proj
                ));
            }
            return Ok((effective_scope, effective_proj));
        }
        Ok((effective_scope, DEFAULT_GLOBAL_PROJECT_ID.to_string()))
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn prose_mentioning_another_project_does_not_hijack_memory_scope() {
        let tmp = tempfile::Builder::new()
            .prefix("ha-mem-scope-no-content-guess-")
            .tempdir_in(ha_types::test_tmp_root())
            .expect("create memory scope test tempdir");
        let dir = tmp.path().to_path_buf();
        let proj_dir = dir.join("AlphaLedger");
        std::fs::create_dir_all(&proj_dir).expect("create project dir");

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine(
            "AlphaLedger",
            &proj_dir.display().to_string(),
            None,
            None,
        );
        let alpha_id = ws.projects[0].id.clone();

        let title = format!("Mentioned {alpha_id} and AlphaLedger in notes");
        let content = format!(
            "Completed task referenced workspace AlphaLedger ({}) and project id {alpha_id}.",
            proj_dir.display()
        );
        let (scope, project_id) = rt
            .resolve_memory_scope_and_project(
                MemoryTargetScope::GlobalMemory,
                None,
                None,
                &title,
                &content,
            )
            .expect("resolve global memory scope");
        assert_eq!(scope, MemoryTargetScope::GlobalMemory);
        assert_eq!(project_id, DEFAULT_GLOBAL_PROJECT_ID);
    }
}
