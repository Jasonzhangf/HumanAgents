use super::*;
use registry::{
    effective_self_source_repo_path, load_runtime_settings_doc, make_project,
    read_runtime_settings_doc_strict, reconcile_self_source_projects, save_runtime_settings,
    RuntimeSettingsSaveValues,
    save_workspaces, try_save_queued_prompts, update_runtime_settings_doc,
};
use std::sync::Arc;
use pipeline_runtime::operators::parse_gate;


#[derive(Debug, Clone, Copy, Default)]
pub struct ProjectAutomationPatch<'a> {
    pub name: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub auto_audit_enabled: Option<bool>,
    pub auto_audit_bug_threshold: Option<usize>,
    pub auto_dispatch_bugs_enabled: Option<bool>,
    pub auto_dispatch_idle_threshold: Option<usize>,
    pub auto_dispatch_cooldown_secs: Option<u64>,
    pub high_concurrency: Option<bool>,
    pub max_concurrency: Option<usize>,
    pub berserk_mode: Option<bool>,
}

pub struct EnqueuePromptRequest<'a> {
    pub agent_key: &'a str,
    pub session_id: Option<&'a str>,
    pub text: &'a str,
    pub images: Vec<ha_types::ImageAttachment>,
    pub provider_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub selected_mcp_servers: Vec<String>,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
}

/// Inputs for resolving the effective agent permission view.
pub struct EffectivePermissionInput<'a> {
    pub agent_key: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub workspace_cwd_override: Option<&'a std::path::Path>,
    pub subagent_role: Option<ha_types::SubagentRole>,
    pub is_design_agent: bool,
    pub write_scope: &'a [String],
    pub approved_extra_paths: &'a [String],
}

impl KernelRuntime {
    pub fn create_project(&self, ws_id: &str, name: &str) -> Result<ProjectNode, KernelError> {
        let proj_id = format!("proj-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let trimmed = name.trim();
        let (final_name, locked) = if trimmed.is_empty() || trimmed == "新项目" {
            ("新项目", false)
        } else {
            (trimmed, true)
        };
        let mut st = self.write_workspaces();
        if ws_id == "global" {
            let mut p = make_project(
                &proj_id,
                final_name,
                &self.config.data_root.display().to_string(),
                true,
            );
            p.name_locked = true;
            st.workspaces.global_projects.push(p.clone());
            let ws_snap = st.workspaces.clone();
            drop(st);
            save_workspaces(&self.config.data_root, &ws_snap);
            return Ok(p);
        }
        let ws = st
            .workspaces
            .workspaces
            .iter_mut()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let mut p = make_project(&proj_id, final_name, &ws.cwd, false);
        p.name_locked = locked;
        ws.projects.push(p.clone());
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        Ok(p)
    }

    pub fn update_workspace(
        &self,
        ws_id: &str,
        name: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<WorkspaceNode, KernelError> {
        let configured_self_source = cwd
            .is_some()
            .then(|| self.read_config().self_source_repo_path.clone())
            .flatten();
        let self_source_repo_path = cwd
            .is_some()
            .then(|| effective_self_source_repo_path(configured_self_source.as_deref()))
            .flatten();
        let mut st = self.write_workspaces();
        let ws = st
            .workspaces
            .workspaces
            .iter_mut()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let old_cwd = ws.cwd.clone();
        if let Some(n) = parse_gate::first_non_empty(&[name.as_deref()]) {
            ws.name = n.to_string();
        }
        if let Some(c) = parse_gate::first_non_empty(&[cwd.as_deref()]) {
            ws.cwd = c.to_string();
            for p in &mut ws.projects {
                if p.cwd == old_cwd {
                    p.cwd = c.to_string();
                }
            }
        }
        if cwd.is_some() {
            reconcile_self_source_projects(
                &mut st.workspaces,
                self_source_repo_path.as_deref(),
                configured_self_source.is_none(),
            );
        }
        let updated = st
            .workspaces
            .workspaces
            .iter()
            .find(|w| w.id == ws_id)
            .cloned()
            .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        if cwd.is_some() {
            for p in &updated.projects {
                if let Err(err) = self.rebind_project_session_task_cwds(&p.id, &p.cwd) {
                    eprintln!("[workspace] rebind session tasks for {} failed: {err}", p.id);
                }
            }
        }
        Ok(updated)
    }

    /// Appends a durable `task.workspace_rebound` event to project-scoped session tasks whose
    /// frozen `workspaceCwd` still points at an old project root after a workspace/project cwd
    /// update or daemon boot. Dedicated worktree tasks (explicit `workspaceCwd`, no sessionId)
    /// are intentionally untouched.
    pub fn rebind_project_session_task_cwds(
        &self,
        proj_id: &str,
        new_cwd: &str,
    ) -> Result<usize, KernelError> {
        let clean_pid = proj_id.trim();
        let clean_cwd = new_cwd.trim();
        if clean_pid.is_empty() || clean_cwd.is_empty() {
            return Ok(0);
        }
        let candidates: Vec<(String, Option<String>)> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.project_id.as_deref() == Some(clean_pid)
                        && t.session_id.as_deref().is_some_and(|s| !s.trim().is_empty())
                        && t.subagent_role.is_none()
                        && t.parent_task_id.is_none()
                        && t.workspace_cwd.as_deref() != Some(clean_cwd)
                })
                .map(|t| (t.task_id.clone(), t.workspace_cwd.clone()))
                .collect()
        };
        let mut changed = 0usize;
        for (tid, old_cwd) in candidates {
            let mut data = std::collections::BTreeMap::new();
            data.insert("workspaceCwd".into(), serde_json::Value::String(clean_cwd.to_string()));
            if let Some(old) = old_cwd {
                data.insert("previousWorkspaceCwd".into(), serde_json::Value::String(old));
            }
            data.insert("reason".into(), serde_json::Value::String("project_cwd_updated".into()));
            self.store
                .append(&self.store.journal_path(&tid), "task.workspace_rebound", data)?;
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                self.write_scheduler()
                    .tasks
                    .insert(tid.clone(), std::sync::Arc::new(rebuilt));
                changed += 1;
            }
        }
        if changed > 0 {
            self.bump_tasks_version();
            self.broadcast_update(
                "task.workspace_rebound",
                serde_json::json!({
                    "projectId": clean_pid,
                    "workspaceCwd": clean_cwd,
                    "count": changed,
                }),
            );
        }
        Ok(changed)
    }

    pub async fn delete_workspace_with_force(
        self: &Arc<Self>,
        ws_id: &str,
        force: bool,
    ) -> Result<(), KernelError> {
        let live_task_ids: Vec<String> = {
            let proj_ids: Vec<String> = self
                .read_workspaces()
                .workspaces
                .workspaces
                .iter()
                .find(|w| w.id == ws_id)
                .map(|w| w.projects.iter().map(|p| p.id.clone()).collect())
                .ok_or_else(|| KernelError::Invalid(format!("unknown workspace: {ws_id}")))?;
            self.read_scheduler()
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.status.is_live()
                        && t.project_id
                            .as_deref()
                            .map(|pid| proj_ids.iter().any(|x| x == pid))
                            .unwrap_or(false)
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        if !live_task_ids.is_empty() && !force {
            return Err(KernelError::Invalid(format!(
                "工作区 {ws_id} 下仍有 {} 个活跃/等待中的任务，请先停止或选择强制移除",
                live_task_ids.len()
            )));
        }
        if force {
            for tid in live_task_ids {
                if let Err(err) = self.stop_task(&tid, "workspace_deleted").await {
                    eprintln!("force delete workspace {ws_id}: stop_task({tid}) failed: {err}");
                }
            }
        }
        let mut st = self.write_workspaces();
        let existed = st.workspaces.workspaces.iter().any(|w| w.id == ws_id);
        if !existed {
            return Err(KernelError::Invalid(format!("unknown workspace: {ws_id}")));
        }
        st.workspaces.workspaces.retain(|w| w.id != ws_id);
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        self.broadcast_update(
            "settings.updated",
            serde_json::json!({ "deletedWorkspaceId": ws_id, "forced": force }),
        );
        Ok(())
    }

    pub fn update_project(
        &self,
        proj_id: &str,
        name: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<ProjectNode, KernelError> {
        self.update_project_with_automation(
            proj_id,
            ProjectAutomationPatch {
                name,
                cwd,
                ..Default::default()
            },
        )
    }

    pub fn update_project_with_automation(
        &self,
        proj_id: &str,
        patch: ProjectAutomationPatch<'_>,
    ) -> Result<ProjectNode, KernelError> {
        let ProjectAutomationPatch {
            name,
            cwd,
            auto_audit_enabled,
            auto_audit_bug_threshold,
            auto_dispatch_bugs_enabled,
            auto_dispatch_idle_threshold,
            auto_dispatch_cooldown_secs,
            high_concurrency,
            max_concurrency,
            berserk_mode,
        } = patch;
        let mut cfg = self.write_config();
        let mut st = self.write_workspaces();
        let next_conc = if high_concurrency.is_some() || max_concurrency.is_some() || berserk_mode.is_some() {
            let mut cur = self.resolve_project_concurrency_in_state(&cfg, Some(proj_id));
            if let Some(h) = high_concurrency {
                cur.high_concurrency = h;
            }
            if let Some(m) = max_concurrency {
                cur.max_concurrency = m.clamp(1, self.config.max_concurrent_tasks.max(1));
                if high_concurrency.is_none() {
                    cur.high_concurrency = cur.max_concurrency >= 3;
                }
            }
            if let Some(b) = berserk_mode {
                cur.berserk_mode = b;
            }
            let canon = ha_types::canonical_project_id(proj_id).to_string();
            cfg.project_overrides.insert(proj_id.to_string(), cur.clone());
            if canon != proj_id {
                cfg.project_overrides.insert(canon, cur.clone());
            }
            Some(cur)
        } else {
            None
        };
        let settings_snap = next_conc.as_ref().map(|_| {
            (
                cfg.sandbox_mode,
                cfg.project_overrides.clone(),
                cfg.save_success_logs,
                cfg.busy_input_mode,
                cfg.stats_timezone.clone(),
                cfg.memory_audit_trigger_mode,
                cfg.self_source_repo_path.clone(),
            )
        });
        let configured_self_repo = cfg.self_source_repo_path.clone();
        drop(cfg);
        let mut found: Option<ProjectNode> = None;
        let apply_automation = |p: &mut ProjectNode| {
            if let Some(v) = auto_audit_enabled {
                p.auto_audit_enabled = v;
            }
            if let Some(v) = auto_audit_bug_threshold {
                p.auto_audit_bug_threshold = v.min(100);
            }
            if let Some(v) = auto_dispatch_bugs_enabled {
                p.auto_dispatch_bugs_enabled = v;
            }
            if let Some(v) = auto_dispatch_idle_threshold {
                p.auto_dispatch_idle_threshold = v.clamp(1, 50);
            }
            if let Some(v) = auto_dispatch_cooldown_secs {
                p.auto_dispatch_cooldown_secs = v.min(3600);
            }
            if let Some(ref conc) = next_conc {
                p.high_concurrency = conc.high_concurrency;
                p.max_concurrency = conc.max_concurrency;
                p.berserk_mode = conc.berserk_mode;
            }
        };
        for p in &mut st.workspaces.global_projects {
            if p.id == proj_id {
                if let Some(n) = parse_gate::first_non_empty(&[name.as_deref()]) {
                    p.name = n.to_string();
                }
                if let Some(c) = parse_gate::first_non_empty(&[cwd.as_deref()]) {
                    p.cwd = c.to_string();
                }
                apply_automation(p);
                found = Some(p.clone());
                break;
            }
        }
        if found.is_none() {
            'outer: for w in &mut st.workspaces.workspaces {
                for p in &mut w.projects {
                    if p.id == proj_id {
                        if let Some(n) = parse_gate::first_non_empty(&[name.as_deref()]) {
                            p.name = n.to_string();
                            p.name_locked = true;
                        }
                        if let Some(c) = parse_gate::first_non_empty(&[cwd.as_deref()]) {
                            p.cwd = c.to_string();
                        }
                        apply_automation(p);
                        found = Some(p.clone());
                        break 'outer;
                    }
                }
            }
        }
        let effective_repo = effective_self_source_repo_path(configured_self_repo.as_deref());
        let updated_id = found.as_ref().map(|p| p.id.clone());
        if cwd.is_some() {
            reconcile_self_source_projects(
                &mut st.workspaces,
                effective_repo.as_deref(),
                configured_self_repo.is_none(),
            );
        }
        let updated = if let Some(ref uid) = updated_id {
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .find(|p| &p.id == uid)
                .cloned()
        } else {
            found
        }
        .ok_or_else(|| KernelError::Invalid(format!("unknown project: {proj_id}")))?;
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        if let Some((mode, overrides, save_logs, busy_input_mode, stats_tz, mem_mode, self_repo)) = settings_snap {
            save_runtime_settings(
                &self.config.data_root,
                RuntimeSettingsSaveValues {
                    mode: mode,
                    overrides: &overrides,
                    save_success_logs: save_logs,
                    busy_input_mode,
                    stats_timezone: &stats_tz,
                    memory_audit_trigger_mode: mem_mode,
                    self_source_repo_path: self_repo.as_deref(),
                },
            )
            .map_err(|e| KernelError::Io(std::io::Error::other(e)))?;
        }
        self.broadcast_update("workspaces.updated", serde_json::json!({ "projectId": proj_id }));
        if (auto_audit_enabled.is_some() || auto_dispatch_bugs_enabled.is_some())
            && !updated.cwd.trim().is_empty()
        {
            let charter_path = std::path::Path::new(updated.cwd.trim())
                .join(".agents")
                .join("CHARTER.md");
            if charter_path.is_file() {
                if let Ok(raw_md) = std::fs::read_to_string(&charter_path) {
                    let mut doc = ha_operators::charter_op::parse_project_charter_md(
                        &raw_md,
                        &updated.id,
                        &updated.name,
                        updated.auto_audit_enabled,
                        updated.auto_dispatch_bugs_enabled,
                    );
                    doc.card.autonomy.auto_discover_bugs = updated.auto_audit_enabled;
                    doc.card.autonomy.auto_heal_bugs = updated.auto_dispatch_bugs_enabled;
                    let serialized = ha_operators::charter_op::serialize_project_charter_md(&doc);
                    if let Err(err) = ha_store::write_file_atomic(&charter_path, &serialized) {
                        eprintln!(
                            "[workspace][charter] failed to sync automation flags to {}: {err}",
                            charter_path.display()
                        );
                    }
                }
            }
        }
        if cwd.is_some() {
            if let Err(err) = self.rebind_project_session_task_cwds(&updated.id, &updated.cwd) {
                eprintln!("[workspace] rebind session tasks for {} failed: {err}", updated.id);
            }
        }
        Ok(updated)
    }

    pub fn update_project_and_reconcile_automation(
        self: &Arc<Self>,
        proj_id: &str,
        patch: ProjectAutomationPatch<'_>,
    ) -> Result<(ProjectNode, serde_json::Value), KernelError> {
        let ProjectAutomationPatch {
            high_concurrency,
            max_concurrency,
            berserk_mode,
            ..
        } = patch;
        let was_enabled = self
            .get_auto_dispatch_status_map()
            .get(proj_id)
            .and_then(|v| v.get("enabled"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let project = self.update_project_with_automation(proj_id, patch)?;
        if high_concurrency.is_some() || max_concurrency.is_some() || berserk_mode.is_some() {
            self.drain_queue();
        }
        if project.auto_dispatch_bugs_enabled {
            if !was_enabled {
                self.clear_auto_dispatch_cooldown(proj_id);
            }
            let rt_bg = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(err) =
                    tokio::task::spawn_blocking(move || rt_bg.evaluate_project_automations()).await
                {
                    eprintln!("[ha-runtime][workspace] evaluate_project_automations join error: {err}");
                }
            });
        }
        let auto_status = self
            .get_auto_dispatch_status_map()
            .get(proj_id)
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        Ok((project, auto_status))
    }

    pub fn resolve_doc_path_in_workspaces(
        &self,
        raw_path: &str,
        hint_cwd: Option<&str>,
    ) -> Option<std::path::PathBuf> {
        let trimmed = raw_path
            .trim()
            .trim_matches('`')
            .trim_matches('"')
            .trim_matches('\'');
        let trimmed = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        if trimmed.is_empty() {
            return None;
        }
        let without_hash = trimmed
            .split_once('#')
            .map(|(left, _)| left)
            .unwrap_or(trimmed);
        let clean = without_hash
            .split_once(':')
            .and_then(|(left, right)| {
                if !left.is_empty()
                    && right
                        .chars()
                        .all(|c| c.is_ascii_digit() || c == '-' || c == 'L' || c == '#')
                {
                    Some(left)
                } else {
                    None
                }
            })
            .unwrap_or(without_hash);
        let expanded = if let Some(rest) = clean.strip_prefix("~/") {
            ha_types::home_dir()
                .map(|h| h.join(rest))
                .unwrap_or_else(|| std::path::PathBuf::from(clean))
        } else {
            std::path::PathBuf::from(clean)
        };
        let boundary_base = parse_gate::first_non_empty(&[hint_cwd.as_deref()])
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| self.config.data_root.clone());
        let sandbox = ha_types::SandboxConfig {
            mode: ha_types::SandboxMode::WorkspaceWrite,
            ..Default::default()
        };
        let guard_read = |cand: std::path::PathBuf| -> Option<std::path::PathBuf> {
            ha_operators::tool_ops::check_read_path_boundary(
                &boundary_base,
                &cand.to_string_lossy(),
                &sandbox,
            )
            .ok()
        };
        if expanded.is_absolute() && expanded.is_file() {
            return guard_read(expanded);
        }
        if let Some(cwd) = parse_gate::first_non_empty(&[hint_cwd.as_deref()]) {
            let cand = std::path::PathBuf::from(cwd).join(&expanded);
            if cand.is_file() {
                return guard_read(cand);
            }
        }
        let ws_snap = self.list_workspaces();
        for w in &ws_snap.workspaces {
            if !w.cwd.trim().is_empty() {
                let cand = std::path::PathBuf::from(&w.cwd).join(&expanded);
                if cand.is_file() {
                    return guard_read(cand);
                }
            }
            for p in &w.projects {
                if !p.cwd.trim().is_empty() {
                    let cand = std::path::PathBuf::from(&p.cwd).join(&expanded);
                    if cand.is_file() {
                        return guard_read(cand);
                    }
                }
            }
        }
        for p in &ws_snap.global_projects {
            if !p.cwd.trim().is_empty() {
                let cand = std::path::PathBuf::from(&p.cwd).join(&expanded);
                if cand.is_file() {
                    return guard_read(cand);
                }
            }
        }
        if !expanded.is_absolute() {
            let img_cand = self.effective_image_output_dir().join(&expanded);
            if img_cand.is_file() {
                return guard_read(img_cand);
            }
        }
        None
    }

    /// Only human-origin non-Ticket `"main"` session tasks may automatically rename an unlocked
    /// project. Cross-project Ticket wakeups routed into `"main"` and sub-session tasks must
    /// never overwrite the target project's display name.
    pub fn can_auto_rename_project_from_task(snap: &ha_types::TaskSnapshot) -> bool {
        snap.last_input_is_human_origin
            && snap
                .ticket_id
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            && ha_types::is_main_session_id(&ha_types::normalize_session_id(
                snap.session_id.as_deref(),
            ))
    }

    /// Automatically updates an unlocked non-global project's display name from
    /// conversation / checkpoint titles. Once the user manually renames a project,
    /// `name_locked` becomes `true` and automatic renaming will not overwrite it.
    pub fn auto_rename_project_if_unlocked(&self, project_id: &str, candidate: &str) -> bool {
        if project_id.trim().is_empty() || ha_types::is_global_project(project_id) {
            return false;
        }
        let Some(clean) = ha_operators::intake_op::derive_auto_project_name(Some(candidate), None, "") else {
            return false;
        };
        let mut changed = false;
        {
            let mut st = self.write_workspaces();
            'outer: for w in &mut st.workspaces.workspaces {
                for p in &mut w.projects {
                    if p.id == project_id {
                        if !p.name_locked && p.name != clean {
                            p.name = clean.clone();
                            changed = true;
                        }
                        break 'outer;
                    }
                }
            }
            let ws_snap = if changed { Some(st.workspaces.clone()) } else { None };
            drop(st);
            if let Some(snap) = ws_snap {
                save_workspaces(&self.config.data_root, &snap);
            }
        }
        if changed {
            self.broadcast_update(
                "workspaces.updated",
                serde_json::json!({ "projectId": project_id, "name": clean, "autoRenamed": true }),
            );
        }
        changed
    }

    pub fn delete_project(&self, proj_id: &str) -> Result<(), KernelError> {
        let st = self.read_scheduler();
        let has_live = st.tasks.values().any(|t| {
            !t.archived && t.status.is_live() && t.project_id.as_deref() == Some(proj_id)
        });
        drop(st);
        if has_live {
            return Err(KernelError::Invalid(format!(
                "项目 {proj_id} 下仍有活跃/等待中的任务，请先停止或选择强制删除"
            )));
        }
        self.delete_project_unchecked(proj_id, false)
    }

    pub async fn delete_project_with_force(
        self: &Arc<Self>,
        proj_id: &str,
        force: bool,
    ) -> Result<(), KernelError> {
        let live_task_ids: Vec<String> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived && t.status.is_live() && t.project_id.as_deref() == Some(proj_id)
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        if !live_task_ids.is_empty() && !force {
            return Err(KernelError::Invalid(format!(
                "项目 {proj_id} 下仍有 {} 个活跃/等待中的任务，请先停止或选择强制删除",
                live_task_ids.len()
            )));
        }
        if force {
            for tid in live_task_ids {
                if let Err(err) = self.stop_task(&tid, "project_deleted").await {
                    eprintln!("force delete project {proj_id}: stop_task({tid}) failed: {err}");
                }
            }
        }
        self.delete_project_unchecked(proj_id, force)
    }

    fn delete_project_unchecked(&self, proj_id: &str, forced: bool) -> Result<(), KernelError> {
        let mut st = self.write_workspaces();
        let before_g = st.workspaces.global_projects.len();
        st.workspaces.global_projects.retain(|p| p.id != proj_id);
        let mut removed = st.workspaces.global_projects.len() != before_g;
        if !removed {
            for w in &mut st.workspaces.workspaces {
                let before = w.projects.len();
                w.projects.retain(|p| p.id != proj_id);
                if w.projects.len() != before {
                    removed = true;
                    break;
                }
            }
        }
        if !removed {
            return Err(KernelError::Invalid(format!("unknown project: {proj_id}")));
        }
        let ws_snap = st.workspaces.clone();
        drop(st);
        save_workspaces(&self.config.data_root, &ws_snap);
        self.broadcast_update(
            "workspaces.updated",
            serde_json::json!({ "projectId": proj_id, "deleted": true, "forced": forced }),
        );
        Ok(())
    }

    fn agent_safe_dir(&self, agent_key: &str) -> std::path::PathBuf {
        let safe: String = agent_key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        self.config.data_root.join("agents").join(safe)
    }

    pub fn send_agent_comm(
        &self,
        from_key: &str,
        to_key: &str,
        subject: &str,
        body: &str,
    ) -> Result<(), KernelError> {
        if to_key.trim().is_empty() || body.trim().is_empty() {
            return Err(KernelError::Invalid("toAgentKey and body are required".into()));
        }
        let inbox_path = self.agent_safe_dir(to_key).join("inbox.jsonl");
        let mut data = std::collections::BTreeMap::new();
        data.insert("from".into(), serde_json::Value::String(from_key.to_string()));
        data.insert("to".into(), serde_json::Value::String(to_key.to_string()));
        data.insert("subject".into(), serde_json::Value::String(subject.to_string()));
        data.insert("body".into(), serde_json::Value::String(body.to_string()));
        self.store.append(&inbox_path, "comm.message", data)?;
        self.broadcast_update("comm.message", serde_json::json!({ "from": from_key, "to": to_key }));
        Ok(())
    }

    pub(crate) fn send_timer_agent_comm(&self, to: &str, subject: &str, body: &str, timer_id: &str, wake_id: &str) -> Result<(), KernelError> {
        self.store.append(&self.agent_safe_dir(to).join("inbox.jsonl"), "comm.message", std::collections::BTreeMap::from([
            ("from".into(), serde_json::json!("timer-wakeup")),
            ("to".into(), serde_json::json!(to)),
            ("subject".into(), serde_json::json!(subject)),
            ("body".into(), serde_json::json!(body)),
            ("timerId".into(), serde_json::json!(timer_id)),
            ("timerWakeId".into(), serde_json::json!(wake_id)),
        ]))?;
        self.broadcast_update("comm.message", serde_json::json!({"from":"timer-wakeup", "to":to}));
        Ok(())
    }

    pub fn list_agent_inbox(&self, agent_key: &str) -> Vec<serde_json::Value> {
        let inbox_path = self.agent_safe_dir(agent_key).join("inbox.jsonl");
        let mut inbox_items: Vec<serde_json::Value> = self
            .store
            .replay_tail(&inbox_path, 120, 512 * 1024)
            .into_iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect();
        if inbox_items.len() > 120 {
            let drain_end = inbox_items.len() - 120;
            inbox_items.drain(..drain_end);
        }
        inbox_items
    }

    fn comm_inbox_cursor(path: &std::path::Path) -> u64 {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("lastSeq").and_then(|x| x.as_u64()))
            .unwrap_or(0)
    }

    pub(crate) fn comm_inbox_history(&self, agent_key: &str) -> Vec<ha_types::JournalEntry> {
        self.store.replay(&self.agent_safe_dir(agent_key).join("inbox.jsonl"))
    }

    /// Peek at the next unread subjects without acknowledging any messages.
    pub(crate) fn new_comm_titles(&self, agent_key: &str, seen: &mut u64, pending_wakes: &mut Vec<String>) -> Vec<String> {
        let dir = self.agent_safe_dir(agent_key);
        let after = (*seen).max(Self::comm_inbox_cursor(&dir.join("inbox-cursor.json")));
        let path = dir.join("inbox.jsonl");
        let limit = ha_operators::context_op::layers::INBOX_LIMIT;
        let tail = self.store.replay_tail(&path, limit, 512 * 1024);
        // Only scan older mail when the requested page starts before the tail.
        let earlier = tail.first().map_or_else(
            || path.metadata().is_ok_and(|m| m.len() > 512 * 1024),
            |e| e.seq > after.saturating_add(1),
        );
        let entries = if earlier { self.comm_inbox_history(agent_key) } else { tail };
        let mut wake_ids = std::collections::HashSet::new();
        entries.into_iter().filter(|e| e.seq > after)
            .filter(|e| self.timer_comm_deliverable(agent_key, e))
            .filter(|e| e.data.get("timerWakeId").and_then(serde_json::Value::as_str).is_none_or(|id| wake_ids.insert(id.to_owned())))
            .take(limit)
            .filter_map(|e| {
                let title = e.data.get("subject")?.as_str()?;
                let text = match e.data.get("timerWakeId").and_then(serde_json::Value::as_str) {
                    Some(id) => {
                        if pending_wakes.iter().any(|s| s == id) { return None; }
                        pending_wakes.push(id.to_owned());
                        format!("{} — {}", title, e.data.get("body")?.as_str()?)
                    }
                    None => title.to_owned(),
                };
                Some((e.seq, text))
            })
            .map(|(seq, title)| { *seen = seq; title })
            .collect()
    }

    /// Reads inbox entries for `agent_key`. When `advance_cursor` is true, advances the persistent
    /// unread cursor to the latest sequence number.
    pub fn read_agent_inbox_entries(
        &self,
        agent_key: &str,
        include_read: bool,
        advance_cursor: bool,
    ) -> Vec<ha_types::JournalEntry> {
        let dir = self.agent_safe_dir(agent_key);
        let cursor_path = dir.join("inbox-cursor.json");
        let last_read = Self::comm_inbox_cursor(&cursor_path);
        let entries = self.comm_inbox_history(agent_key);
        if advance_cursor {
            let max_seq = entries.last().map(|e| e.seq).unwrap_or(last_read);
            if max_seq > last_read {
                if let Err(e) = ha_store::write_json_document(
                    &cursor_path,
                    &serde_json::json!({ "lastSeq": max_seq }),
                ) {
                    eprintln!(
                        "[ha-runtime] persist inbox cursor failed ({}): {e}",
                        cursor_path.display()
                    );
                }
            }
        }
        let mut wake_ids = std::collections::HashSet::new();
        entries
            .into_iter()
            .filter(|e| self.timer_comm_deliverable(agent_key, e))
            .filter(|e| e.data.get("timerWakeId").and_then(serde_json::Value::as_str).is_none_or(|id| wake_ids.insert(id.to_owned())))
            .filter(|e| include_read || e.seq > last_read)
            .collect()
    }

    /// Reads unread inbox messages for `agent_key` and advances the persistent read cursor.
    pub fn read_agent_inbox_unread(&self, agent_key: &str, include_read: bool) -> Vec<serde_json::Value> {
        self.read_agent_inbox_entries(agent_key, include_read, true)
            .into_iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect()
    }

    fn canonical_path_owner_key(agent_key: &str) -> String {
        let pid = ha_types::project_id_from_agent_key(agent_key);
        if pid.is_empty() || ha_types::is_global_project(pid) {
            agent_key.to_string()
        } else {
            ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit)
        }
    }

    pub fn list_agent_allowed_paths(&self, agent_key: &str) -> Vec<String> {
        let owner = Self::canonical_path_owner_key(agent_key);
        let mut out = Vec::new();
        for key in [owner.as_str(), agent_key] {
            let p = self.agent_safe_dir(key).join("allowed-paths.json");
            if let Some(items) = std::fs::read_to_string(&p)
                .ok()
                .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            {
                for item in items {
                    if !item.trim().is_empty() && !out.iter().any(|x| x == &item) {
                        out.push(item);
                    }
                }
            }
        }
        out
    }

    pub fn list_project_allowed_paths(&self, project_id: Option<&str>) -> Vec<String> {
        let Some(pid) = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))
        else {
            return Vec::new();
        };
        let explicit_key =
            ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit);
        self.list_agent_allowed_paths(&explicit_key)
    }

    /// Single authoritative Read/Enforce permission resolver backed by `ROLE_SCOPE_AND_TOOL_TABLE`,
    /// `APPROVAL_AUTHORITY_TABLE`, ephemeral `RuntimePolicyTableOverride`, and live `sandbox_mode`.
    /// Consumed identically by `S5_TOOL_EXEC_GATE`, `policy.manage(inspect)`,
    /// `GET /api/agents/{key}/paths`, and `GET /api/agents/{key}/console`.
    pub fn resolve_effective_permission_view(
        &self,
        input: EffectivePermissionInput<'_>,
    ) -> EffectivePermissionView {
        let EffectivePermissionInput {
            agent_key,
            project_id,
            workspace_cwd_override,
            subagent_role,
            is_design_agent,
            write_scope,
            approved_extra_paths,
        } = input;
        let role = agent_key
            .map(ha_types::ConsoleAgentRole::from_agent_key)
            .unwrap_or(ha_types::ConsoleAgentRole::Implicit);
        let derived_pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s))
            .or_else(|| {
                agent_key
                    .map(ha_types::project_id_from_agent_key)
                    .filter(|p| !p.is_empty() && !ha_types::is_global_project(p))
            });
        let overrides = self.get_runtime_policy_overrides();
        let sandbox_mode = self.read_config().sandbox_mode;
        let safety_guard = self.get_safety_guard();
        let role_unrestricted = ha_operators::fsm::resolve_effective_role_sandbox_unrestricted_for_project(
            role,
            derived_pid,
            &overrides,
        );
        let write_scope_extends =
            ha_operators::fsm::resolve_effective_write_scope_extends_sandbox_for_project(
                role,
                subagent_role,
                is_design_agent,
                derived_pid,
                &overrides,
            );
        let primary_path = workspace_cwd_override
            .map(|p| p.to_string_lossy().to_string())
            .or_else(|| derived_pid.and_then(|pid| self.find_project_cwd(pid)));

        let mut registered_allowed_paths: Vec<String> = Vec::new();
        for p in self.list_project_allowed_paths(derived_pid) {
            if !registered_allowed_paths.iter().any(|x| x == &p) {
                registered_allowed_paths.push(p);
            }
        }
        if let Some(ak) = agent_key {
            for p in self.list_agent_allowed_paths(ak) {
                if !registered_allowed_paths.iter().any(|x| x == &p) {
                    registered_allowed_paths.push(p);
                }
            }
        }

        let linked_git_worktrees = primary_path
            .as_deref()
            .map(|cwd| {
                ha_operators::tool_ops::discover_linked_git_worktree_roots(std::path::Path::new(
                    cwd,
                ))
            })
            .unwrap_or_default();

        let mut effective_sandbox = self.config.sandbox.clone();
        effective_sandbox.mode = sandbox_mode;
        effective_sandbox.workspace_path_prompt_exempt = role_unrestricted;
        effective_sandbox.safety_guard = safety_guard;

        let push_unique = |target: &mut Vec<String>, raw: &str| {
            let clean = raw.trim();
            if !clean.is_empty() && !target.iter().any(|x| x == clean) {
                target.push(clean.to_string());
            }
        };
        if write_scope_extends {
            for p in write_scope {
                push_unique(&mut effective_sandbox.extra_allowed_paths, p);
            }
        }
        for p in &linked_git_worktrees {
            push_unique(&mut effective_sandbox.extra_allowed_paths, p);
        }
        for p in approved_extra_paths {
            push_unique(&mut effective_sandbox.extra_allowed_paths, p);
        }
        for p in &registered_allowed_paths {
            push_unique(&mut effective_sandbox.extra_allowed_paths, p);
        }
        if let Ok(Some(android_policy)) =
            ha_operators::tool_ops::load_android_storage_policy_if_active(&self.config.data_root)
        {
            for p in &android_policy.writable_allowlist {
                push_unique(&mut effective_sandbox.extra_allowed_paths, p);
            }
            for m in &android_policy.mounted_folders {
                if !m.read_only {
                    push_unique(&mut effective_sandbox.extra_allowed_paths, &m.host_path);
                }
            }
        }
        // Runtime state root is owned exclusively by daemon ops; agent shell/file tools must
        // never directly rewrite workspaces.json, journals, or policy/state files.
        // On Android, `data_root` also hosts user workspace/outputs so protect daemon metadata
        // subdirectories while allowing user workspace writes under WorkspaceWrite/ReAuto.
        if cfg!(target_os = "android") {
            for sub in [
                "agents",
                "logs",
                "checkpoints",
                "sessions",
                "evolution",
                "backups",
                "proot",
            ] {
                if let Some(sub_str) = self.config.data_root.join(sub).to_str() {
                    push_unique(&mut effective_sandbox.readonly_protected_dirs, sub_str);
                }
            }
        } else if let Some(root) = self.config.data_root.to_str() {
            push_unique(&mut effective_sandbox.readonly_protected_dirs, root);
        }
        // Auto-grant configured Playground directory so agents never hit permission prompts
        // when creating isolated worktrees, build caches, or temporary scratch files.
        let pg_dir = self.playground_dir();
        if let Some(pg_str) = pg_dir.to_str() {
            push_unique(&mut effective_sandbox.extra_allowed_paths, pg_str);
        }

        let mut effective_allowed_paths: Vec<String> = Vec::new();
        if let Some(ref primary) = primary_path {
            push_unique(&mut effective_allowed_paths, primary);
        }
        for p in &effective_sandbox.extra_allowed_paths {
            push_unique(&mut effective_allowed_paths, p);
        }

        let turbo_outside_workspace_write_allowed = ha_operators::fsm::lookup_sandbox_mode_policy(
            effective_sandbox.mode,
        )
        .non_critical_paths_writable;

        EffectivePermissionView {
            sandbox_mode,
            turbo_outside_workspace_write_allowed,
            role_sandbox_unrestricted: role_unrestricted,
            write_scope_extends_sandbox: write_scope_extends,
            primary_path,
            registered_allowed_paths,
            linked_git_worktrees,
            effective_allowed_paths,
            effective_sandbox,
        }
    }

    pub fn add_agent_allowed_path(
        &self,
        agent_key: &str,
        path_val: &str,
    ) -> Result<Vec<String>, KernelError> {
        let trimmed = path_val.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("path is required".into()));
        }
        let owner = Self::canonical_path_owner_key(agent_key);
        let p = self.agent_safe_dir(&owner).join("allowed-paths.json");
        let mut list = self.list_agent_allowed_paths(&owner);
        if !list.iter().any(|x| x == trimmed) {
            list.push(trimmed.to_string());
        }
        ha_store::write_json_document(&p, &list).map_err(KernelError::Io)?;
        Ok(list)
    }

    /// Structurally associates a worktree directory with a project's permission registry
    /// (`<projectId>:explicit` allowed paths) when a worktree is requested or bound to a task,
    /// eliminating fragile prose-parsing path grants.
    pub fn register_project_worktree_path(
        &self,
        project_id: &str,
        worktree_path: &str,
    ) -> Result<Vec<String>, KernelError> {
        let pid = project_id.trim();
        let trimmed = worktree_path.trim();
        if pid.is_empty() || ha_types::is_global_project(pid) || trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let p = std::path::Path::new(trimmed);
        if !p.is_absolute() {
            return Ok(Vec::new());
        }
        // Never register the runtime's own `~/.humanagent` data root as a project worktree.
        let data_root = self.store.root_dir();
        if p.starts_with(data_root) {
            return Ok(Vec::new());
        }
        let explicit_key =
            ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit);
        self.add_agent_allowed_path(&explicit_key, trimmed)
    }

    pub fn remove_agent_allowed_path(
        &self,
        agent_key: &str,
        path_val: &str,
    ) -> Result<Vec<String>, KernelError> {
        let trimmed = path_val.trim();
        let owner = Self::canonical_path_owner_key(agent_key);
        let p = self.agent_safe_dir(&owner).join("allowed-paths.json");
        let mut list = self.list_agent_allowed_paths(&owner);
        list.retain(|x| x != trimmed);
        ha_store::write_json_document(&p, &list).map_err(KernelError::Io)?;
        Ok(list)
    }

    pub fn set_agent_live(&self, agent_key: &str, live: bool) -> bool {
        let mut st = self.write_workspaces();
        let mut changed = false;
        {
            let ws = &mut st.workspaces;
            for p in ws
                .global_projects
                .iter_mut()
                .chain(ws.workspaces.iter_mut().flat_map(|w| w.projects.iter_mut()))
            {
                if let Some(a) = p.agents.iter_mut().find(|a| a.key == agent_key) {
                    // Local in-process agents never enter a synthetic offline state; they only transition
                    // between Idle and Busy. Keeping `live = true` avoids stuck persisted offline flags.
                    let _ignored = live;
                    a.live = true;
                    a.runtime_status = Some(AgentRuntimeStatus::Idle);
                    changed = true;
                    break;
                }
            }
        }
        let ws_snap = if changed { Some(st.workspaces.clone()) } else { None };
        drop(st);
        if let Some(snap) = ws_snap {
            save_workspaces(&self.config.data_root, &snap);
            self.broadcast_update(
                "workspace.updated",
                serde_json::json!({ "agentKey": agent_key, "live": live }),
            );
        }
        changed
    }

    pub fn set_sandbox_mode(&self, mode: SandboxMode) -> SandboxMode {
        let (overrides, save_logs, busy_input_mode, stats_tz, mem_mode, self_repo) = {
            let mut st = self.write_config();
            st.sandbox_mode = mode;
            (st.project_overrides.clone(), st.save_success_logs, st.busy_input_mode, st.stats_timezone.clone(), st.memory_audit_trigger_mode, st.self_source_repo_path.clone())
        };
        if let Err(err) = save_runtime_settings(
                &self.config.data_root,
                RuntimeSettingsSaveValues {
                    mode: mode,
                    overrides: &overrides,
                    save_success_logs: save_logs,
                    busy_input_mode,
                    stats_timezone: &stats_tz,
                    memory_audit_trigger_mode: mem_mode,
                    self_source_repo_path: self_repo.as_deref(),
                },
            ) {
            eprintln!("[ha-runtime] set_sandbox_mode persist failed: {err}");
        }
        mode
    }

    /// Returns whether normal/successful request-response debug logs should be persisted.
    /// Error logs/samples are ALWAYS persisted separately under `<data_root>/logs/errors/`.
    pub fn save_success_logs_enabled(&self) -> bool {
        self.read_config()
            .save_success_logs
    }

    pub fn busy_input_mode(&self) -> ha_types::BusyInputMode {
        self.read_config()
            .busy_input_mode
    }

    pub fn set_busy_input_mode(&self, busy_input_mode: ha_types::BusyInputMode) -> ha_types::BusyInputMode {
        let (mode, overrides, save_logs, stats_tz, mem_mode, self_repo) = {
            let mut st = self.write_config();
            st.busy_input_mode = busy_input_mode;
            (st.sandbox_mode, st.project_overrides.clone(), st.save_success_logs, st.stats_timezone.clone(), st.memory_audit_trigger_mode, st.self_source_repo_path.clone())
        };
        if let Err(err) = save_runtime_settings(
                &self.config.data_root,
                RuntimeSettingsSaveValues {
                    mode: mode,
                    overrides: &overrides,
                    save_success_logs: save_logs,
                    busy_input_mode,
                    stats_timezone: &stats_tz,
                    memory_audit_trigger_mode: mem_mode,
                    self_source_repo_path: self_repo.as_deref(),
                },
            ) {
            eprintln!("[ha-runtime] set_busy_input_mode persist failed: {err}");
        }
        busy_input_mode
    }

    pub fn memory_audit_trigger_mode(&self) -> ha_types::MemoryAuditTriggerMode {
        self.read_config()
            .memory_audit_trigger_mode
    }

    pub fn set_memory_audit_trigger_mode(
        &self,
        memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
    ) -> ha_types::MemoryAuditTriggerMode {
        let (mode, overrides, save_logs, busy_input_mode, stats_tz, self_repo) = {
            let mut st = self.write_config();
            st.memory_audit_trigger_mode = memory_audit_trigger_mode;
            (
                st.sandbox_mode,
                st.project_overrides.clone(),
                st.save_success_logs,
                st.busy_input_mode,
                st.stats_timezone.clone(),
                st.self_source_repo_path.clone(),
            )
        };
        if let Err(err) = save_runtime_settings(
                &self.config.data_root,
                RuntimeSettingsSaveValues {
                    mode: mode,
                    overrides: &overrides,
                    save_success_logs: save_logs,
                    busy_input_mode,
                    stats_timezone: &stats_tz,
                    memory_audit_trigger_mode: memory_audit_trigger_mode,
                    self_source_repo_path: self_repo.as_deref(),
                },
            ) {
            eprintln!("[ha-runtime] set_memory_audit_trigger_mode persist failed: {err}");
        }
        self.broadcast_update(
            "settings.updated",
            serde_json::json!({ "memoryAuditTriggerMode": memory_audit_trigger_mode }),
        );
        memory_audit_trigger_mode
    }

    pub fn stats_timezone(&self) -> String {
        self.read_config()
            .stats_timezone
            .clone()
    }

    pub fn set_stats_timezone(&self, tz: &str) -> Result<String, ha_types::KernelError> {
        let clean = tz.trim();
        let target = if clean.is_empty() {
            ha_operators::stats_op::DEFAULT_STATS_TIMEZONE
        } else {
            clean
        };
        ha_operators::patrol_op::resolve_timezone_offset(target, chrono::Utc::now())
            .map_err(ha_types::KernelError::Invalid)?;
        let (mode, overrides, save_logs, busy_input_mode, mem_mode, self_repo) = {
            let mut st = self.write_config();
            st.stats_timezone = target.to_string();
            (st.sandbox_mode, st.project_overrides.clone(), st.save_success_logs, st.busy_input_mode, st.memory_audit_trigger_mode, st.self_source_repo_path.clone())
        };
        save_runtime_settings(
                &self.config.data_root,
                RuntimeSettingsSaveValues {
                    mode: mode,
                    overrides: &overrides,
                    save_success_logs: save_logs,
                    busy_input_mode,
                    stats_timezone: target,
                    memory_audit_trigger_mode: mem_mode,
                    self_source_repo_path: self_repo.as_deref(),
                },
            )
        .map_err(|e| ha_types::KernelError::Io(std::io::Error::other(e)))?;
        self.broadcast_update("settings.updated", serde_json::json!({ "statsTimezone": target }));
        Ok(target.to_string())
    }

    pub fn configured_self_source_repo_path(&self) -> Option<String> {
        self.read_config().self_source_repo_path.clone()
    }

    pub fn self_source_repo_path(&self) -> Option<String> {
        let configured = self.read_config().self_source_repo_path.clone();
        effective_self_source_repo_path(configured.as_deref())
    }

    pub fn self_source_project_id(&self) -> Option<String> {
        let ws_st = self.read_workspaces();
        ws_st
            .workspaces
            .workspaces
            .iter()
            .flat_map(|w| w.projects.iter())
            .find(|p| p.is_self_source)
            .map(|p| p.id.clone())
    }

    pub fn self_source_tech_master_agent_key(&self) -> Option<String> {
        self.self_source_project_id()
            .map(|pid| format!("{pid}:tech_master"))
    }

    pub fn set_self_source_repo_path(
        &self,
        raw_path: Option<&str>,
    ) -> Result<Option<String>, KernelError> {
        let cleaned = raw_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Some(ref p) = cleaned {
            if !std::path::Path::new(p).is_absolute() {
                return Err(KernelError::Invalid(
                    "selfSourceRepoPath must be an absolute path".to_string(),
                ));
            }
        }
        let (mode, overrides, save_logs, busy_input_mode, stats_tz, mem_mode) = {
            let mut st = self.write_config();
            st.self_source_repo_path = cleaned.clone();
            (
                st.sandbox_mode,
                st.project_overrides.clone(),
                st.save_success_logs,
                st.busy_input_mode,
                st.stats_timezone.clone(),
                st.memory_audit_trigger_mode,
            )
        };
        save_runtime_settings(
                &self.config.data_root,
                RuntimeSettingsSaveValues {
                    mode: mode,
                    overrides: &overrides,
                    save_success_logs: save_logs,
                    busy_input_mode,
                    stats_timezone: &stats_tz,
                    memory_audit_trigger_mode: mem_mode,
                    self_source_repo_path: cleaned.as_deref(),
                },
            )
        .map_err(|e| KernelError::Io(std::io::Error::other(e)))?;
        let effective = effective_self_source_repo_path(cleaned.as_deref());
        let (changed, ws_snap) = {
            let mut st = self.write_workspaces();
            let changed = reconcile_self_source_projects(
                &mut st.workspaces,
                effective.as_deref(),
                cleaned.is_none(),
            );
            (changed, st.workspaces.clone())
        };
        if changed {
            save_workspaces(&self.config.data_root, &ws_snap);
            self.broadcast_update(
                "workspaces.updated",
                serde_json::json!({ "selfSourceRepoPath": effective }),
            );
        }
        self.broadcast_update(
            "settings.updated",
            serde_json::json!({ "selfSourceRepoPath": effective }),
        );
        Ok(effective)
    }

    /// Reads `rsiAutoEvolveEnabled` from the unified `RuntimeSettingsDocument` on disk.
    pub(crate) fn read_rsi_auto_evolve_setting(&self) -> bool {
        load_runtime_settings_doc(&self.config.data_root).rsi_auto_evolve_enabled
    }

    /// Atomically updates `rsiAutoEvolveEnabled` via the unified `RuntimeSettingsDocument` helper
    /// while preserving all other runtime settings including `bedrockTunables`.
    pub(crate) fn write_rsi_auto_evolve_setting(&self, enabled: bool) -> Result<bool, String> {
        update_runtime_settings_doc(&self.config.data_root, |doc| {
            doc.rsi_auto_evolve_enabled = enabled;
        })?;
        self.write_config().rsi_auto_evolve_enabled = enabled;
        self.broadcast_update(
            "settings.updated",
            serde_json::json!({ "rsiAutoEvolveEnabled": enabled }),
        );
        Ok(enabled)
    }

    /// Strictly validates, atomically persists, and hot-reloads `BedrockTunables` into L1 config,
    /// the shared handle, and `PluginHost` without restarting the daemon.
    pub fn set_bedrock_tunables(
        &self,
        next: ha_types::BedrockTunables,
    ) -> Result<ha_types::BedrockTunables, String> {
        ha_operators::bedrock_tunables_op::validate_bedrock_tunables_strict(&next).map_err(
            |errs| format!("invalid bedrockTunables: {}", errs.join("; ")),
        )?;
        update_runtime_settings_doc(&self.config.data_root, |doc| {
            doc.bedrock_tunables = next.clone();
        })?;
        {
            let mut st = self.write_config();
            st.bedrock_tunables = next.clone();
        }
        self.sync_bedrock_tunables_handle(&next);
        self.plugin_host.set_tunables(&next);
        self.broadcast_update(
            "settings.updated",
            serde_json::json!({ "bedrockTunables": next }),
        );
        Ok(next)
    }

    /// Re-reads `runtime-settings.json`, clamps `BedrockTunables`, and hot-reloads L1 config,
    /// the shared handle, and `PluginHost` without restarting the daemon.
    pub fn reload_runtime_settings_from_disk(
        &self,
    ) -> Result<ha_types::BedrockTunables, String> {
        let doc = read_runtime_settings_doc_strict(&self.config.data_root)?;
        let tunables =
            ha_operators::bedrock_tunables_op::clamp_bedrock_tunables(doc.bedrock_tunables);
        {
            let mut st = self.write_config();
            if let Some(mode) = doc.sandbox_mode {
                st.sandbox_mode = mode;
            }
            if !doc.project_overrides.is_empty() {
                st.project_overrides = doc.project_overrides;
            }
            st.save_success_logs = doc.save_success_logs;
            st.busy_input_mode = doc.busy_input_mode;
            st.stats_timezone = doc.stats_timezone;
            if let Some(mem_mode) = doc.memory_audit_trigger_mode {
                st.memory_audit_trigger_mode = mem_mode;
            }
            if doc.self_source_repo_path.is_some() {
                st.self_source_repo_path = doc.self_source_repo_path;
            }
            st.rsi_auto_evolve_enabled = doc.rsi_auto_evolve_enabled;
            st.model_context_windows = doc.model_context_windows.clone();
            st.bedrock_tunables = tunables.clone();
        }
        self.sync_bedrock_tunables_handle(&tunables);
        self.plugin_host.set_tunables(&tunables);
        self.broadcast_update(
            "settings.updated",
            serde_json::json!({
                "reloaded": true,
                "rsiAutoEvolveEnabled": doc.rsi_auto_evolve_enabled,
                "bedrockTunables": tunables,
            }),
        );
        Ok(tunables)
    }

    pub fn enqueue_user_prompt_with_session_and_mcp(
        &self,
        req: EnqueuePromptRequest<'_>,
    ) -> Result<ha_types::QueuedPromptItem, KernelError> {
        let EnqueuePromptRequest {
            agent_key,
            session_id,
            text,
            images,
            provider_id,
            task_id,
            selected_mcp_servers,
            interactive_mode,
        } = req;
        let now = chrono::Utc::now().to_rfc3339();
        let norm_sid = session_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| ha_types::normalize_session_id(Some(s)));
        let item = ha_types::QueuedPromptItem {
            id: format!("q-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            agent_key: agent_key.to_string(),
            text: text.to_string(),
            images,
            provider_id: provider_id.map(ToString::to_string),
            task_id: task_id.map(ToString::to_string),
            selected_mcp_servers: ha_operators::mcp_op::normalize_mcp_server_selection(&selected_mcp_servers),
            session_id: norm_sid.clone(),
            interactive_mode,
            created_at: now.clone(),
            updated_at: now,
        };
        {
            let mut st = self.write_mailbox();
            let mut next_prompts = st.queued_prompts.clone();
            next_prompts.push(item.clone());
            try_save_queued_prompts(&self.config.data_root, &next_prompts)?;
            st.queued_prompts = next_prompts;
        }
        self.broadcast_update(
            "chat.queue.updated",
            serde_json::json!({
                "agentKey": agent_key,
                "sessionId": norm_sid.unwrap_or_else(|| ha_types::DEFAULT_MAIN_SESSION_ID.to_string()),
            }),
        );
        Ok(item)
    }

    pub fn list_queued_prompts_for_session(
        &self,
        agent_key: Option<&str>,
        session_id: Option<&str>,
    ) -> Vec<ha_types::QueuedPromptItem> {
        let target_sid = session_id.map(|s| ha_types::normalize_session_id(Some(s)));
        let st = self.read_mailbox();
        st.queued_prompts
            .iter()
            .filter(|q| agent_key.is_none_or(|ak| q.agent_key == ak))
            .filter(|q| {
                target_sid.as_deref().is_none_or(|sid| {
                    ha_types::normalize_session_id(q.session_id.as_deref()) == sid
                })
            })
            .cloned()
            .collect()
    }

    pub fn edit_queued_prompt(
        &self,
        id: &str,
        new_text: &str,
    ) -> Result<ha_types::QueuedPromptItem, KernelError> {
        let trimmed = new_text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("queued prompt text cannot be empty".into()));
        }
        let (updated, agent_key) = {
            let mut st = self.write_mailbox();
            let mut next_prompts = st.queued_prompts.clone();
            let Some(it) = next_prompts.iter_mut().find(|q| q.id == id) else {
                return Err(KernelError::Invalid(format!("queued prompt not found: {id}")));
            };
            it.text = trimmed.to_string();
            it.updated_at = chrono::Utc::now().to_rfc3339();
            let u = it.clone();
            let ak = u.agent_key.clone();
            try_save_queued_prompts(&self.config.data_root, &next_prompts)?;
            st.queued_prompts = next_prompts;
            (u, ak)
        };
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": agent_key }));
        Ok(updated)
    }

    pub fn delete_queued_prompt(&self, id: &str) -> Result<bool, KernelError> {
        let removed_agent = {
            let mut st = self.write_mailbox();
            let Some(pos) = st.queued_prompts.iter().position(|q| q.id == id) else {
                return Ok(false);
            };
            let mut next_prompts = st.queued_prompts.clone();
            let ak = next_prompts.remove(pos).agent_key;
            try_save_queued_prompts(&self.config.data_root, &next_prompts)?;
            st.queued_prompts = next_prompts;
            ak
        };
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": removed_agent }));
        Ok(true)
    }

    pub fn merge_queued_prompts(
        &self,
        agent_key: &str,
        ids: &[String],
        custom_text: Option<&str>,
    ) -> Result<ha_types::QueuedPromptItem, KernelError> {
        let merged_item = {
            let mut st = self.write_mailbox();
            let targets: Vec<ha_types::QueuedPromptItem> = st
                .queued_prompts
                .iter()
                .filter(|q| {
                    q.agent_key == agent_key
                        && (ids.is_empty() || ids.iter().any(|id| id == &q.id))
                })
                .cloned()
                .collect();
            if targets.len() < 2 {
                return Err(KernelError::Invalid("至少需要 2 条排队消息才能合并".into()));
            }
            let first_pos = st
                .queued_prompts
                .iter()
                .position(|q| q.id == targets[0].id)
                .unwrap_or(0);
            let target_ids: std::collections::HashSet<&str> =
                targets.iter().map(|t| t.id.as_str()).collect();
            let merged_text = custom_text
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    targets
                        .iter()
                        .enumerate()
                        .map(|(idx, it)| format!("{}. {}", idx + 1, it.text.trim()))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
            let mut merged_images = Vec::new();
            let mut merged_mcp = Vec::new();
            let mut provider_id = None;
            let mut task_id = None;
            let mut interactive_mode = None;
            for it in &targets {
                merged_images.extend(it.images.clone());
                if it.provider_id.is_some() {
                    provider_id = it.provider_id.clone();
                }
                if it.task_id.is_some() {
                    task_id = it.task_id.clone();
                }
                interactive_mode = it.interactive_mode;
                merged_mcp.extend(it.selected_mcp_servers.iter().cloned());
            }
            let now = chrono::Utc::now().to_rfc3339();
            let item = ha_types::QueuedPromptItem {
                id: targets[0].id.clone(),
                agent_key: agent_key.to_string(),
                text: merged_text,
                images: merged_images,
                provider_id,
                task_id,
                selected_mcp_servers: ha_operators::mcp_op::normalize_mcp_server_selection(&merged_mcp),
                session_id: targets.iter().find_map(|t| t.session_id.clone()),
                interactive_mode,
                created_at: targets[0].created_at.clone(),
                updated_at: now,
            };
            let mut next_prompts = st.queued_prompts.clone();
            next_prompts.retain(|q| !target_ids.contains(q.id.as_str()));
            let insert_at = first_pos.min(next_prompts.len());
            next_prompts.insert(insert_at, item.clone());
            try_save_queued_prompts(&self.config.data_root, &next_prompts)?;
            st.queued_prompts = next_prompts;
            item
        };
        self.broadcast_update("chat.queue.updated", serde_json::json!({ "agentKey": agent_key }));
        Ok(merged_item)
    }

    pub(crate) fn peek_next_queued_prompt_for_agent(
        &self,
        agent_key: &str,
    ) -> Option<ha_types::QueuedPromptItem> {
        let st = self.read_mailbox();
        st.queued_prompts
            .iter()
            .find(|item| item.agent_key == agent_key)
            .cloned()
    }

    pub(crate) fn peek_queued_prompt_by_id(&self, id: &str) -> Option<ha_types::QueuedPromptItem> {
        let st = self.read_mailbox();
        st.queued_prompts.iter().find(|q| q.id == id).cloned()
    }

    /// Authoritative user FIFO write-off: persists removal to `queued-prompts.json` BEFORE
    /// mutating in-memory `st.queued_prompts`, propagating disk failures to callers.
    pub fn try_ack_queued_prompt_by_id(&self, id: &str) -> Result<bool, KernelError> {
        self.delete_queued_prompt(id)
    }

    pub(crate) fn clear_queued_prompts_for_session(
        &self,
        agent_key: &str,
        session_id: &str,
    ) -> Result<usize, KernelError> {
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        let removed = {
            let mut st = self.write_mailbox();
            let before = st.queued_prompts.len();
            let next_prompts: Vec<_> = st
                .queued_prompts
                .iter()
                .filter(|q| {
                    !(q.agent_key == agent_key
                        && ha_types::normalize_session_id(q.session_id.as_deref()) == target_sid)
                })
                .cloned()
                .collect();
            let diff = before.saturating_sub(next_prompts.len());
            if diff > 0 {
                try_save_queued_prompts(&self.config.data_root, &next_prompts)?;
                st.queued_prompts = next_prompts;
            }
            diff
        };
        if removed > 0 {
            self.broadcast_update(
                "chat.queue.updated",
                serde_json::json!({ "agentKey": agent_key, "sessionId": target_sid }),
            );
        }
        Ok(removed)
    }



    pub fn find_project_cwd(&self, project_id: &str) -> Option<String> {
        let st = self.read_workspaces();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .find(|p| p.id == project_id)
            .map(|p| p.cwd.clone())
    }

    pub fn find_project_name(&self, project_id: &str) -> Option<String> {
        let st = self.read_workspaces();
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .find(|p| p.id == project_id)
            .map(|p| p.name.clone())
    }

    pub fn add_project_board_item(&self, agent_key: &str, item: &str, is_ticket: bool) -> bool {
        let proj_id = agent_key
            .split(':')
            .next()
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let mut st = self.write_workspaces();
        let mut changed = false;
        {
            let ws = &mut st.workspaces;
            for p in ws
                .global_projects
                .iter_mut()
                .chain(ws.workspaces.iter_mut().flat_map(|w| w.projects.iter_mut()))
            {
                if p.id == proj_id {
                    if is_ticket {
                        p.tickets.push(item.to_string());
                    } else {
                        p.todos.push(item.to_string());
                    }
                    changed = true;
                    break;
                }
            }
        }
        let ws_snap = if changed { Some(st.workspaces.clone()) } else { None };
        drop(st);
        if let Some(snap) = ws_snap {
            save_workspaces(&self.config.data_root, &snap);
        }
        changed
    }

    pub(crate) fn resolve_project_concurrency_in_state(
        &self,
        st: &crate::RuntimeConfigState,
        project_id: Option<&str>,
    ) -> ProjectConcurrencyConfig {
        let global_max = self.config.max_concurrent_tasks.max(1);
        if let Some(pid) = project_id {
            let canon = ha_types::canonical_project_id(pid);
            if let Some(ov) = st
                .project_overrides
                .get(pid)
                .or_else(|| st.project_overrides.get(canon))
            {
                return ProjectConcurrencyConfig {
                    high_concurrency: ov.high_concurrency,
                    max_concurrency: ov.max_concurrency.clamp(1, global_max),
                    berserk_mode: ov.berserk_mode,
                };
            }
            if let Some(cfg) = self
                .config
                .project_concurrency
                .get(pid)
                .or_else(|| self.config.project_concurrency.get(canon))
            {
                return ProjectConcurrencyConfig {
                    high_concurrency: cfg.high_concurrency,
                    max_concurrency: cfg.max_concurrency.clamp(1, global_max),
                    berserk_mode: cfg.berserk_mode,
                };
            }
        }
        ProjectConcurrencyConfig { high_concurrency: self.config.default_project_high_concurrency, max_concurrency: self.config.default_project_max_concurrency.clamp(1, global_max), berserk_mode: self.config.default_project_berserk_mode, }
    }

    pub fn get_project_concurrency(&self, project_id: Option<&str>) -> ProjectConcurrencyConfig {
        let st = self.read_config();
        self.resolve_project_concurrency_in_state(&st, project_id)
    }

    pub fn project_swarm_concurrency_json(&self, project_id: Option<&str>) -> serde_json::Value {
        let cfg = self.get_project_concurrency(project_id);
        let policy = ha_operators::fsm::evaluate_project_swarm_concurrency_policy(&cfg);
        let global_max = self.config.max_concurrent_tasks.max(1);
        let mut out = serde_json::json!({
            "highConcurrency": policy.high_concurrency,
            "maxConcurrency": policy.max_concurrency,
            "globalMaxConcurrency": global_max,
            "mode": policy.mode.as_str(),
            "effectiveWorkerQueueCap": policy.effective_worker_queue_cap,
            "maxParallelFanout": policy.max_parallel_fanout,
            "allowMultiWorkerFanout": policy.allow_multi_worker_fanout,
            "berserkMode": policy.berserk_mode,
        });
        if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
            let (facts, online_task_ids) = self.compute_project_online_concurrency(pid);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("activeOnlineCount".into(), serde_json::json!(facts.total_online()));
                obj.insert("availableSlots".into(), serde_json::json!(facts.available_slots()));
                obj.insert("overCapacityBy".into(), serde_json::json!(facts.over_capacity_by()));
                obj.insert(
                    "breakdown".into(),
                    serde_json::json!({
                        "interactive": facts.interactive_online,
                        "lead": facts.lead_online,
                        "worker": facts.worker_online,
                    }),
                );
                obj.insert("onlineTaskIds".into(), serde_json::json!(online_task_ids));
            }
        }
        out
    }

}

#[cfg(test)]
mod doc_path_boundary_tests {
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn resolve_doc_path_in_workspaces_blocks_sensitive_credential_path() {
        let base = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("doc_path_cred_{}", uuid::Uuid::new_v4().simple()));
        let data_root = base.join("data");
        let evidence_dir = base.join("evidence");
        std::fs::create_dir_all(&data_root).expect("mkdir data");
        std::fs::create_dir_all(&evidence_dir).expect("mkdir evidence");
        let ok_file = evidence_dir.join("report.md");
        std::fs::write(&ok_file, "ok").expect("write ok_file");

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);
        let allowed = rt.resolve_doc_path_in_workspaces(
            ok_file.to_str().expect("ok_file str"),
            Some(evidence_dir.to_str().expect("evidence str")),
        );
        assert_eq!(allowed.as_deref(), Some(ok_file.as_path()));

        let denied_boundary = ha_operators::tool_ops::check_read_path_boundary(
            &evidence_dir,
            "~/.ssh/nonexistent_probe_id_rsa",
            &ha_types::SandboxConfig {
                mode: ha_types::SandboxMode::WorkspaceWrite,
                ..Default::default()
            },
        );
        assert!(denied_boundary.is_err(), "sensitive ~/.ssh path must be blocked by read boundary");

        let denied = rt.resolve_doc_path_in_workspaces(
            "~/.ssh/nonexistent_probe_id_rsa",
            Some(evidence_dir.to_str().expect("evidence str")),
        );
        assert!(denied.is_none(), "sensitive ~/.ssh path must be blocked, got: {denied:?}");
        let _ = std::fs::remove_dir_all(&base);
    }
}

