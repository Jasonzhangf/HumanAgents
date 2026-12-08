use super::*;

impl KernelRuntime {
    pub fn task_belongs_to_project(&self, task: &TaskSnapshot, project_id: &str) -> bool {
        if let Some(pid) = task.project_id.as_deref() {
            return pid == project_id;
        }
        let prefix = format!("{project_id}:");
        if task
            .agent_key
            .as_deref()
            .map(|k| k.starts_with(&prefix))
            .unwrap_or(false)
            || task
                .current_owner
                .as_deref()
                .map(|k| k.starts_with(&prefix))
                .unwrap_or(false)
        {
            return true;
        }
        if let Some(proj_cwd) = self.find_project_cwd(project_id) {
            if !proj_cwd.is_empty() && task.workspace_cwd.as_deref() == Some(proj_cwd.as_str()) {
                return true;
            }
        }
        false
    }

    pub fn list_tasks(&self, project_id: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_raw(project_id, false)
    }

    /// Zero-clone ETag fingerprint for `GET /api/tasks`: hashes live task state directly
    /// under a single read lock without cloning any `TaskSnapshot` or `CheckpointData`.
    pub fn tasks_etag(&self, project_id: Option<&str>) -> String {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let st = self.read_state();
        let proj_cwd = project_id.and_then(|pid| {
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .find(|p| p.id == pid)
                .map(|p| p.cwd.as_str())
                .filter(|c| !c.is_empty())
        });
        let prefix = project_id.map(|pid| format!("{pid}:"));
        let mut refs: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| !t.archived)
            .filter(|t| match project_id {
                None => true,
                Some(pid) => {
                    if let Some(tp) = t.project_id.as_deref() {
                        tp == pid
                    } else if let Some(ref pfx) = prefix {
                        t.agent_key.as_deref().map(|k| k.starts_with(pfx)).unwrap_or(false)
                            || t.current_owner.as_deref().map(|k| k.starts_with(pfx)).unwrap_or(false)
                            || proj_cwd.map(|c| t.workspace_cwd.as_deref() == Some(c)).unwrap_or(false)
                    } else {
                        false
                    }
                }
            })
            .collect();
        refs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.task_id.cmp(&b.task_id)));
        let mut hasher = DefaultHasher::new();
        project_id.hash(&mut hasher);
        refs.len().hash(&mut hasher);
        for t in refs {
            t.task_id.hash(&mut hasher);
            let is_active = st.active.contains(&t.task_id) && t.status != TaskStatus::Waiting;
            let is_queued = !is_active && st.queue.iter().any(|q| q == &t.task_id);
            let eff_status = if is_active {
                TaskStatus::Running
            } else if is_queued {
                TaskStatus::Queued
            } else if t.status == TaskStatus::Running {
                TaskStatus::Stopped
            } else {
                t.status
            };
            std::mem::discriminant(&eff_status).hash(&mut hasher);
            t.updated_at.hash(&mut hasher);
            t.owner_epoch.hash(&mut hasher);
            t.turn_count.hash(&mut hasher);
            t.archived.hash(&mut hasher);
            if let Some(ap) = &t.pending_approval {
                ap.approval_id.hash(&mut hasher);
            }
            if let Some(q) = &t.waiting_question {
                q.len().hash(&mut hasher);
            }
            if let Some(ask) = &t.pending_ask {
                ask.options.len().hash(&mut hasher);
            }
        }
        format!("\"tasks-{:016x}\"", hasher.finish())
    }

    pub(crate) fn list_tasks_raw(
        &self,
        project_id: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let snaps: Vec<TaskSnapshot> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let proj_cwd = project_id.and_then(|pid| {
                st.workspaces
                    .global_projects
                    .iter()
                    .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                    .find(|p| p.id == pid)
                    .map(|p| p.cwd.as_str())
                    .filter(|c| !c.is_empty())
            });
            let prefix = project_id.map(|pid| format!("{pid}:"));
            st.tasks
                .values()
                .filter(|t| include_archived || !t.archived)
                .filter(|t| match project_id {
                    None => true,
                    Some(pid) => {
                        if let Some(tp) = t.project_id.as_deref() {
                            tp == pid
                        } else if let Some(ref pfx) = prefix {
                            t.agent_key.as_deref().map(|k| k.starts_with(pfx)).unwrap_or(false)
                                || t.current_owner.as_deref().map(|k| k.starts_with(pfx)).unwrap_or(false)
                                || proj_cwd.map(|c| t.workspace_cwd.as_deref() == Some(c)).unwrap_or(false)
                        } else {
                            false
                        }
                    }
                })
                .cloned()
                .collect()
        };
        let mut out: Vec<ProjectedTask> = snaps
            .into_iter()
            .map(|s| self.project_task_owned(s))
            .collect();
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    /// Agent-scoped task list (excludes archived tasks by default):
    /// - CEO (`<proj>:ceo`, e.g. `global:ceo`): strictly scoped to CEO's own global control center (`global`),
    ///   parallel to workspace projects (cross-project aggregation lives in Global Dashboard `/api/dashboard`).
    /// - Project Explicit parent agent (`<proj>:explicit`): all tasks strictly belonging to `<proj>`.
    /// - Project Implicit / Memory agent (`<proj>:implicit` / `<proj>:memory`): only tasks in `<proj>` owned by that agent.
    pub fn list_tasks_for_agent(&self, agent_key: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_for_agent_raw(agent_key, false)
    }

    pub(crate) fn list_tasks_for_agent_raw(
        &self,
        agent_key: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let Some(key) = agent_key.filter(|k| !k.trim().is_empty()) else {
            return self.list_tasks_raw(None, include_archived);
        };
        let role = ha_types::ConsoleAgentRole::from_agent_key(key);
        if matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
            return self.list_tasks_raw(
                Some(ha_types::project_id_from_agent_key(key)),
                include_archived,
            );
        }
        if let Some((proj_id, _role)) = key.split_once(':') {
            return self
                .list_tasks_raw(Some(proj_id), include_archived)
                .into_iter()
                .filter(|t| {
                    t.snapshot.agent_key.as_deref() == Some(key)
                        || t.snapshot.current_owner.as_deref() == Some(key)
                })
                .collect();
        }
        self.list_tasks_raw(None, include_archived)
            .into_iter()
            .filter(|t| {
                t.snapshot.agent_key.as_deref() == Some(key)
                    || t.snapshot.current_owner.as_deref() == Some(key)
            })
            .collect()
    }

    pub fn get_task(&self, task_id: &str) -> Option<ProjectedTask> {
        let snap = self.read_state().tasks.get(task_id).cloned()?;
        Some(self.project_task_owned(snap))
    }

    /// Full on-demand task projection for single-task detail endpoints (`GET /api/tasks/{id}`).
    /// For terminal/archived tasks whose in-memory snapshot was slimmed, rebuilds the complete
    /// `TaskSnapshot` (full checkpoints, detail, and output) directly from `journal.jsonl`.
    pub fn get_task_full(&self, task_id: &str) -> Option<ProjectedTask> {
        let cached = self.read_state().tasks.get(task_id).cloned()?;
        let is_cold = cached.archived
            || cached.stage == Some(TaskStage::Closed)
            || cached.status.is_terminal();
        let full_snap = if is_cold {
            self.store.rebuild_task_snapshot(task_id).unwrap_or(cached)
        } else {
            cached
        };
        Some(self.project_task_owned(full_snap))
    }

    /// Allows a ticket-holding non-explicit agent to cleanly pause inference until timer wakeup.
    /// Resolves the immutable root origin anchor (original user request or root Ticket)
    /// for any task in a hierarchy so Planner, Reviewer, and `task.update` always align
    /// against the original user intent without scope drift.
    pub fn resolve_origin_anchor_for_task(&self, task_id: &str) -> Option<String> {
        let (root_task_id, root_project_id, root_title, root_directive, ticket_id) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut cur_id = task_id.to_string();
            let mut seen = HashSet::new();
            let mut root_snap = st.tasks.get(&cur_id)?;
            for _ in 0..12 {
                if !seen.insert(cur_id.clone()) {
                    break;
                }
                let Some(parent_id) = root_snap.parent_task_id.as_deref() else {
                    break;
                };
                if let Some(parent_snap) = st.tasks.get(parent_id) {
                    // Stop walking across Ticket boundaries: if the current node has its own
                    // distinct ticket_id that differs from the parent's ticket_id, keep the
                    // current Ticket as the immutable Origin Anchor instead of bleeding an
                    // unrelated older Ticket (e.g. BUG-0001 into BUG-0006).
                    let cur_tkt = root_snap
                        .ticket_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let par_tkt = parent_snap
                        .ticket_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let (Some(ct), Some(pt)) = (cur_tkt, par_tkt) {
                        if ct != pt {
                            break;
                        }
                    }
                    cur_id = parent_id.to_string();
                    root_snap = parent_snap;
                } else {
                    break;
                }
            }
            let tid = root_snap
                .ticket_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            (
                root_snap.task_id.clone(),
                root_snap.project_id.clone(),
                root_snap.title.trim().to_string(),
                root_snap.directive.trim().to_string(),
                tid,
            )
        };
        let (anchor_title, anchor_body) = if let Some(ref tid) = ticket_id {
            if let Some(tkt) = self
                .list_structured_tickets(root_project_id.as_deref())
                .into_iter()
                .chain(self.list_structured_tickets(None))
                .find(|t| t.ticket_id == *tid)
            {
                (
                    tkt.title.trim().to_string(),
                    tkt.description.trim().to_string(),
                )
            } else {
                (root_title, root_directive)
            }
        } else {
            (root_title, root_directive)
        };
        if anchor_title.is_empty() && anchor_body.is_empty() {
            return None;
        }
        let body_clipped: String = anchor_body.chars().take(600).collect();
        Some(format!(
            "[原始需求锚点 · Origin Anchor | rootTask={} | ticket={}]\n原始标题：{}\n原始需求：{}",
            root_task_id,
            ticket_id.as_deref().unwrap_or("无"),
            anchor_title,
            body_clipped,
        ))
    }
    pub(crate) fn task_ancestor_depth(&self, snap: &TaskSnapshot) -> usize {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut depth = 0usize;
        let mut cur = snap.parent_task_id.as_deref();
        let mut guard = 0usize;
        while let Some(pid) = cur {
            depth += 1;
            guard += 1;
            if guard > 16 {
                break;
            }
            cur = st.tasks.get(pid).and_then(|t| t.parent_task_id.as_deref());
        }
        depth
    }

    pub(crate) fn find_live_task_by_title(
        &self,
        target_proj_id: &Option<String>,
        norm_title: &str,
    ) -> Option<(String, String)> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.tasks
            .values()
            .find(|t| {
                !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(
                        t.status,
                        ha_types::TaskStatus::Created
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Waiting
                            | ha_types::TaskStatus::Blocked
                    )
                    && &t.project_id == target_proj_id
                    && t.title.trim().to_lowercase() == norm_title
            })
            .map(|t| (t.task_id.clone(), t.title.clone()))
    }

    pub(crate) fn subagent_child_counts(
        &self,
        task_id: &str,
        sub_role: ha_types::SubagentRole,
    ) -> (bool, usize, usize) {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let lp = st.power_mode.enabled;
        let mut total = 0usize;
        let mut same = 0usize;
        for t in st.tasks.values() {
            if !t.archived
                && t.parent_task_id.as_deref() == Some(task_id)
                && t.subagent_role.is_some()
            {
                total += 1;
                if t.subagent_role == Some(sub_role) {
                    same += 1;
                }
            }
        }
        (lp, total, same)
    }

    pub(crate) fn planner_dispatch_evidence(
        &self,
        task_id: &str,
    ) -> (Option<(String, String, String)>, bool) {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let contract = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.as_deref() == Some(task_id)
                    && t.subagent_role == Some(ha_types::SubagentRole::Planner)
                    && matches!(
                        t.status,
                        ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::ReadyForReview
                    )
            })
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
            .and_then(|t| {
                t.checkpoint
                    .as_ref()
                    .map(|c| c.summary.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .map(|s| (t.task_id.clone(), t.title.clone(), s))
            });
        let exhausted = st.tasks.values().any(|t| {
            !t.archived
                && t.parent_task_id.as_deref() == Some(task_id)
                && t.subagent_role == Some(ha_types::SubagentRole::Planner)
                && t.status == ha_types::TaskStatus::Failed
                && t.error.is_some()
        });
        (contract, exhausted)
    }

    pub(crate) fn subagent_role_has_provider(&self, rk: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        ha_operators::provider_routing_op::resolve_role_default_config(rk, &st.subagent_defaults)
            .and_then(|c| c.provider.as_deref())
            .map(str::trim)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }
}
