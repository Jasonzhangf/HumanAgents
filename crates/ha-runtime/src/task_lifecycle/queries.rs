use super::*;

impl KernelRuntime {
    pub fn task_belongs_to_project(&self, task: &TaskSnapshot, project_id: &str) -> bool {
        let prefix = format!("{project_id}:");
        if Self::task_matches_project_in_state(task, Some(project_id), Some(prefix.as_str()), None) {
            return true;
        }
        if task.project_id.is_some() {
            return false;
        }
        let proj_cwd = self.find_project_cwd(project_id);
        Self::task_matches_project_in_state(
            task,
            Some(project_id),
            Some(prefix.as_str()),
            proj_cwd.as_deref().filter(|c| !c.is_empty()),
        )
    }

    pub fn list_tasks(&self, project_id: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_raw(project_id, false)
    }

    fn find_project_cwd_in_state<'a>(st: &'a RuntimeState, project_id: Option<&str>) -> Option<&'a str> {
        project_id.and_then(|pid| {
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .find(|p| p.id == pid)
                .map(|p| p.cwd.as_str())
                .filter(|c| !c.is_empty())
        })
    }

    fn resolve_agent_task_scope(
        key_opt: Option<&str>,
    ) -> (Option<ha_operators::fsm::AgentSessionTaskScopeMode>, Option<String>) {
        let mode = key_opt.map(ha_operators::fsm::resolve_agent_session_task_scope);
        let is_hub = matches!(
            mode,
            Some(ha_operators::fsm::AgentSessionTaskScopeMode::ProjectHub)
        );
        let scoped_pid = key_opt.and_then(|key| {
            let role = ha_types::ConsoleAgentRole::from_agent_key(key);
            if role == ha_types::ConsoleAgentRole::Ceo {
                return Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
            }
            let is_global_singleton = ha_types::is_global_singleton_role(role);
            let is_global_memory = role == ha_types::ConsoleAgentRole::Memory
                && ha_types::is_global_project(ha_types::project_id_from_agent_key(key));
            if is_global_singleton || is_global_memory {
                None
            } else if is_hub {
                Some(ha_types::project_id_from_agent_key(key).to_string())
            } else {
                key.split_once(':').map(|(p, _)| p.to_string())
            }
        });
        (mode, scoped_pid)
    }

    /// Walks `parent_task_id` / `task-` `creator_id` (bounded depth 16, cycle-safe) and returns
    /// the owning `:tech_master` agent key if `t` belongs to an isolated direct TechMaster session.
    /// Note: `SubagentRole::TechMaster` subworkers under `<project>:implicit` have role `Implicit`
    /// and return `None` unless an ancestor is a direct `<project>:tech_master` session task.
    pub(crate) fn resolve_isolated_direct_session_owner_in_state(
        st: &RuntimeState,
        t: &TaskSnapshot,
    ) -> Option<String> {
        let mut cur = Some(t);
        let mut visited: HashSet<&str> = HashSet::new();
        for _ in 0..16 {
            let Some(node) = cur else {
                break;
            };
            if !visited.insert(node.task_id.as_str()) {
                break;
            }
            for cand in [
                node.agent_key.as_deref(),
                node.current_owner.as_deref(),
                node.creator_id.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                let trimmed = cand.trim();
                if ha_types::ConsoleAgentRole::from_agent_key(trimmed)
                    == ha_types::ConsoleAgentRole::TechMaster
                {
                    return Some(trimmed.to_string());
                }
            }
            let next_id = node
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    node.creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| s.starts_with("task-"))
                });
            cur = next_id.and_then(|id| st.tasks.get(id));
        }
        None
    }

    fn task_has_ancestor_owned_by_in_state(
        st: &RuntimeState,
        t: &TaskSnapshot,
        viewer_key: &str,
    ) -> bool {
        if t.creator_id.as_deref().map(str::trim) == Some(viewer_key) {
            return true;
        }
        let mut cur_id = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                t.creator_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| s.starts_with("task-"))
            });
        let mut visited: HashSet<&str> = HashSet::new();
        visited.insert(t.task_id.as_str());
        for _ in 0..16 {
            let Some(id) = cur_id else {
                break;
            };
            if !visited.insert(id) {
                break;
            }
            let Some(anc) = st.tasks.get(id) else {
                break;
            };
            if anc.agent_key.as_deref() == Some(viewer_key)
                || anc.current_owner.as_deref() == Some(viewer_key)
                || anc.creator_id.as_deref().map(str::trim) == Some(viewer_key)
            {
                return true;
            }
            cur_id = anc
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    anc.creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| s.starts_with("task-"))
                });
        }
        false
    }

    fn task_matches_agent_filter_in_state(
        st: &RuntimeState,
        t: &TaskSnapshot,
        key_opt: Option<&str>,
        scope_mode: Option<ha_operators::fsm::AgentSessionTaskScopeMode>,
    ) -> bool {
        let (Some(key), Some(mode)) = (key_opt, scope_mode) else {
            return true;
        };
        let is_direct_actor_match =
            t.agent_key.as_deref() == Some(key) || t.current_owner.as_deref() == Some(key);
        let is_direct_creator_or_descendant_of_viewer =
            Self::task_has_ancestor_owned_by_in_state(st, t, key);
        let is_isolated_direct_session_task =
            Self::resolve_isolated_direct_session_owner_in_state(st, t).is_some();
        let owned_by_global_patrol = t.agent_key.as_deref().is_some_and(|ak| {
            ha_types::ConsoleAgentRole::from_agent_key(ak) == ha_types::ConsoleAgentRole::Patrol
        });
        let owned_by_auditor = t.agent_key.as_deref().is_some_and(|ak| {
            ha_types::ConsoleAgentRole::from_agent_key(ak) == ha_types::ConsoleAgentRole::Auditor
        });
        let is_excluded_background_or_design = t.is_design_member()
            || t.is_memory_background()
            || t.is_system_diagnostic()
            || owned_by_global_patrol
            || (owned_by_auditor && !is_direct_creator_or_descendant_of_viewer);
        ha_operators::fsm::evaluate_session_task_visibility(
            ha_operators::fsm::SessionTaskVisibilityFacts {
                scope_mode: mode,
                is_direct_actor_match,
                is_direct_creator_or_descendant_of_viewer,
                is_isolated_direct_session_task,
                is_excluded_background_or_design,
            },
        )
    }

    /// Zero-clone ETag fingerprint for `GET /api/tasks`: hashes live task state directly
    /// under a single read lock without cloning any `TaskSnapshot` or `CheckpointData`.
    pub fn tasks_etag(&self, project_id: Option<&str>) -> String {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let st = self.read_state();
        let proj_cwd = Self::find_project_cwd_in_state(&st, project_id);
        let prefix = project_id.map(|pid| format!("{pid}:"));
        let mut refs: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| !t.archived)
            .filter(|t| {
                Self::task_matches_project_in_state(
                    t,
                    project_id,
                    prefix.as_deref(),
                    proj_cwd,
                )
            })
            .collect();
        refs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.task_id.cmp(&b.task_id)));
        let mut hasher = DefaultHasher::new();
        project_id.hash(&mut hasher);
        refs.len().hash(&mut hasher);
        for t in refs {
            t.task_id.hash(&mut hasher);
            let eff_status = Self::effective_task_status_in_state(&st, t);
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

    pub(crate) fn task_matches_project_in_state(
        t: &TaskSnapshot,
        project_id: Option<&str>,
        prefix: Option<&str>,
        proj_cwd: Option<&str>,
    ) -> bool {
        match project_id {
            None => true,
            Some(pid) => {
                ha_types::evaluate_task_project_scope(
                    pid,
                    t.project_id.as_deref(),
                    &[t.agent_key.as_deref(), t.current_owner.as_deref()],
                )
                .matches_target
                    || (t.project_id.is_none()
                        && prefix.is_some()
                        && proj_cwd.is_some_and(|c| t.workspace_cwd.as_deref() == Some(c)))
            }
        }
    }

    fn effective_board_lane(snap: &TaskSnapshot, eff: TaskStatus) -> ha_operators::fsm::board_fsm_op::BoardLane {
        if eff == snap.status {
            ha_operators::fsm::board_fsm_op::classify_board_lane(snap)
        } else {
            let mut tmp = snap.clone();
            tmp.status = eff;
            ha_operators::fsm::board_fsm_op::classify_board_lane(&tmp)
        }
    }

    fn status_group_matches_effective(
        snap: &TaskSnapshot,
        eff: TaskStatus,
        group_lower: Option<&str>,
    ) -> bool {
        ha_operators::fsm::board_fsm_op::lane_matches_status_group(
            Self::effective_board_lane(snap, eff),
            group_lower,
        )
    }

    /// O(1)-clone count of non-archived tasks (`GET /api/health`).
    pub fn non_archived_task_count(&self) -> usize {
        self.read_state()
            .tasks
            .values()
            .filter(|t| !t.archived)
            .count()
    }

    /// O(1)-clone count of active/live tasks (`GET /api/daemon/update/status`).
    pub fn live_task_count(&self) -> usize {
        let st = self.read_state();
        st.tasks
            .values()
            .filter(|t| {
                !t.archived
                    && ha_operators::status_projection_op::is_execution_active_task_status(
                        Self::effective_task_status_in_state(&st, t),
                    )
            })
            .count()
    }

    /// Filters, sorts, and slices tasks under one read lock and projects ONLY the matched page.
    pub fn list_tasks_sliced(
        &self,
        project_id: Option<&str>,
        status_group: Option<&str>,
        offset: usize,
        limit: Option<usize>,
    ) -> (Vec<ProjectedTask>, usize, bool) {
        let group_lower = status_group
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let (snaps, total, has_more): (Vec<TaskSnapshot>, usize, bool) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let proj_cwd = Self::find_project_cwd_in_state(&st, project_id);
            let prefix = project_id.map(|pid| format!("{pid}:"));
            let mut matched: Vec<&TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| !t.archived)
                .filter(|t| {
                    Self::task_matches_project_in_state(
                        t,
                        project_id,
                        prefix.as_deref(),
                        proj_cwd,
                    )
                })
                .filter(|t| {
                    let eff = Self::effective_task_status_in_state(&st, t);
                    Self::status_group_matches_effective(t, eff, group_lower.as_deref())
                })
                .collect();
            matched.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            let total = matched.len();
            let iter = matched.into_iter().skip(offset);
            let page: Vec<TaskSnapshot> = match limit {
                Some(lim) => iter.take(lim).cloned().collect(),
                None => iter.cloned().collect(),
            };
            let has_more = offset.saturating_add(page.len()) < total;
            (page, total, has_more)
        };
        (self.project_tasks_batch(snaps), total, has_more)
    }

    /// Slices agent-scoped tasks under one read lock (separating active vs. bounded completed)
    /// and projects ONLY the selected tasks (`GET /api/agents/{key}/state`, `GET /api/chat/history`).
    pub fn list_tasks_for_agent_sliced(
        &self,
        agent_key: Option<&str>,
        active_only: bool,
        completed_limit: Option<usize>,
        task_limit: Option<usize>,
    ) -> (Vec<ProjectedTask>, usize, bool) {
        let key_opt = agent_key.map(str::trim).filter(|k| !k.is_empty());
        let (scope_mode, scoped_pid) = Self::resolve_agent_task_scope(key_opt);
        let (snaps, completed_total, has_more_completed): (Vec<TaskSnapshot>, usize, bool) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let proj_cwd = Self::find_project_cwd_in_state(&st, scoped_pid.as_deref());
            let prefix = scoped_pid.as_deref().map(|pid| format!("{pid}:"));
            let mut active_refs: Vec<&TaskSnapshot> = Vec::new();
            let mut completed_refs: Vec<&TaskSnapshot> = Vec::new();
            for t in st.tasks.values() {
                if t.archived {
                    continue;
                }
                if !Self::task_matches_project_in_state(
                    t,
                    scoped_pid.as_deref(),
                    prefix.as_deref(),
                    proj_cwd,
                ) || !Self::task_matches_agent_filter_in_state(&st, t, key_opt, scope_mode)
                {
                    continue;
                }
                let eff = Self::effective_task_status_in_state(&st, t);
                if Self::status_group_matches_effective(t, eff, Some("completed")) {
                    completed_refs.push(t);
                } else {
                    active_refs.push(t);
                }
            }
            active_refs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            completed_refs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            let completed_total = completed_refs.len();
            let mut selected: Vec<TaskSnapshot> = active_refs.into_iter().cloned().collect();
            let has_more_completed = if active_only {
                completed_total > 0
            } else {
                let take_completed = match completed_limit {
                    Some(lim) => lim.min(completed_total),
                    None => completed_total,
                };
                selected.extend(completed_refs.into_iter().take(take_completed).cloned());
                take_completed < completed_total
            };
            if let Some(lim) = task_limit {
                selected.truncate(lim);
            }
            (selected, completed_total, has_more_completed)
        };
        (self.project_tasks_batch(snaps), completed_total, has_more_completed)
    }

    pub(crate) fn list_tasks_raw(
        &self,
        project_id: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let snaps: Vec<TaskSnapshot> = {
            let st = self.read_state();
            let proj_cwd = Self::find_project_cwd_in_state(&st, project_id);
            let prefix = project_id.map(|pid| format!("{pid}:"));
            let mut refs: Vec<&TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| include_archived || !t.archived)
                .filter(|t| {
                    Self::task_matches_project_in_state(
                        t,
                        project_id,
                        prefix.as_deref(),
                        proj_cwd,
                    )
                })
                .collect();
            refs.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            refs.into_iter().cloned().collect()
        };
        let mut out = self.project_tasks_batch(snaps);
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    pub fn list_tasks_for_agent(&self, agent_key: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_for_agent_raw(agent_key, false)
    }

    pub(crate) fn list_tasks_for_agent_raw(
        &self,
        agent_key: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let key_opt = agent_key.map(str::trim).filter(|k| !k.is_empty());
        let (scope_mode, scoped_pid) = Self::resolve_agent_task_scope(key_opt);
        let snaps: Vec<TaskSnapshot> = {
            let st = self.read_state();
            let proj_cwd = Self::find_project_cwd_in_state(&st, scoped_pid.as_deref());
            let prefix = scoped_pid.as_deref().map(|pid| format!("{pid}:"));
            let mut refs: Vec<&TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| include_archived || !t.archived)
                .filter(|t| {
                    Self::task_matches_project_in_state(
                        t,
                        scoped_pid.as_deref(),
                        prefix.as_deref(),
                        proj_cwd,
                    ) && Self::task_matches_agent_filter_in_state(&st, t, key_opt, scope_mode)
                })
                .collect();
            refs.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            refs.into_iter().cloned().collect()
        };
        let mut out = self.project_tasks_batch(snaps);
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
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

    /// Share the same ticket-bounded ancestry walk for task updates and child references.
    fn with_origin<T>(&self, task_id: &str, project: impl FnOnce(&TaskSnapshot) -> T) -> Option<T> {
        let state = self.read_state();
        let mut root = state.tasks.get(task_id)?;
        let mut seen = HashSet::new();
        while seen.insert(root.task_id.as_str()) {
            let Some(parent) = root.parent_task_id.as_ref().and_then(|id| state.tasks.get(id)) else {
                break;
            };
            // A distinct ticket owns its own request, even when an older task spawned it.
            let current_ticket = root.ticket_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let parent_ticket = parent.ticket_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if matches!((current_ticket, parent_ticket), (Some(ct), Some(pt)) if ct != pt) {
                break;
            }
            root = parent;
        }
        Some(project(root))
    }

    pub(crate) fn origin_reference(&self, task_id: &str) -> Option<String> {
        self.with_origin(task_id, |root| {
            format!("Original request: swarm.read(taskId=\"{}\", includeTranscript=false)", root.task_id)
        })
    }

    pub fn resolve_origin_anchor_for_task(&self, task_id: &str) -> Option<String> {
        let (root_task_id, root_title, root_directive, ticket_id) = self.with_origin(task_id, |root| {
            (
                root.task_id.clone(),
                root.title.trim().to_owned(),
                root.directive.trim().to_owned(),
                root.ticket_id.clone().filter(|s| !s.trim().is_empty()),
            )
        })?;
        let (anchor_title, anchor_body) = if let Some(ref tid) = ticket_id {
            if let Some(tkt) = self.get_structured_ticket(tid) {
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

    pub(crate) fn subagent_role_has_provider(&self, rk: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        ha_operators::provider_routing_op::resolve_role_default_config(rk, &st.subagent_defaults)
            .and_then(|c| c.provider.as_deref())
            .map(str::trim)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }
}

