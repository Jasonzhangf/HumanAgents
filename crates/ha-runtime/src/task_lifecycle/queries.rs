// @evolution:slow-bedrock
use super::*;
use pipeline_runtime::operators::parse_gate;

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

    fn find_project_cwd_in_state<'a>(
        st: &'a WorkspaceRegistryState,
        project_id: Option<&str>,
    ) -> Option<&'a str> {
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
        let scoped_pid = key_opt
            .zip(mode)
            .and_then(|(key, mode)| {
                ha_operators::runtime_policy_tables::resolve_agent_task_scoped_project(key, mode)
            });
        (mode, scoped_pid)
    }

    /// Walks `parent_task_id` / `task-` `creator_id` (bounded depth 16, cycle-safe) and returns
    /// the owning `:tech_master` agent key if `t` belongs to an isolated direct TechMaster session.
    /// Note: `SubagentRole::TechMaster` subworkers under `<project>:implicit` have role `Implicit`
    /// and return `None` unless an ancestor is a direct `<project>:tech_master` session task.
    pub(crate) fn resolve_isolated_direct_session_owner_in_state(
        st: &TaskSchedulerState,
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
            cur = next_id.and_then(|id| st.tasks.get(id).map(|v| v.as_ref()));
        }
        None
    }

    fn task_has_ancestor_owned_by_in_state(
        st: &TaskSchedulerState,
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
        st: &TaskSchedulerState,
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
        self.read_scheduler()
            .tasks
            .values()
            .filter(|t| !t.archived)
            .count()
    }

    /// O(1)-clone count of active/live tasks (`GET /api/daemon/update/status`).
    pub fn live_task_count(&self) -> usize {
        let st = self.read_scheduler();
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
            let ws_st = self.read_workspaces();
            let st = self.read_scheduler();
            let proj_cwd = Self::find_project_cwd_in_state(&ws_st, project_id);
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
                .map(|v| v.as_ref())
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
            let ws_st = self.read_workspaces();
            let st = self.read_scheduler();
            let proj_cwd = Self::find_project_cwd_in_state(&ws_st, scoped_pid.as_deref());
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
            let ws_st = self.read_workspaces();
            let st = self.read_scheduler();
            let proj_cwd = Self::find_project_cwd_in_state(&ws_st, project_id);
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
                .map(|v| v.as_ref())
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
            let ws_st = self.read_workspaces();
            let st = self.read_scheduler();
            let proj_cwd = Self::find_project_cwd_in_state(&ws_st, scoped_pid.as_deref());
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
                .map(|v| v.as_ref())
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
        let snap = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .map(|s| s.as_ref().clone())
            .or_else(|| self.store.rebuild_task_snapshot(task_id))?;
        Some(self.project_task_owned(snap))
    }

    /// Full on-demand task projection for single-task detail endpoints (`GET /api/tasks/{id}`).
    /// For terminal/archived tasks whose in-memory snapshot was slimmed (or packed into cold
    /// monthly `.pack.jsonl` archives), rebuilds the complete `TaskSnapshot` directly from `ha-store`.
    pub fn get_task_full(&self, task_id: &str) -> Option<ProjectedTask> {
        let Some(cached) = self.read_scheduler().tasks.get(task_id).cloned() else {
            let cold = self.store.rebuild_task_snapshot(task_id)?;
            return Some(self.project_task_owned(cold));
        };
        let is_cold = cached.archived
            || cached.stage == Some(TaskStage::Closed)
            || cached.status.is_terminal();
        let full_snap = if is_cold {
            self.store.rebuild_task_snapshot(task_id).unwrap_or_else(|| cached.as_ref().clone())
        } else {
            cached.as_ref().clone()
        };
        Some(self.project_task_owned(full_snap))
    }

    /// Share the same ticket-bounded ancestry walk for task updates and child references.
    fn with_origin<T>(&self, task_id: &str, project: impl FnOnce(&TaskSnapshot) -> T) -> Option<T> {
        let state = self.read_scheduler();
        let mut root = state.tasks.get(task_id)?;
        let mut seen = HashSet::new();
        while seen.insert(root.task_id.as_str()) {
            let Some(parent) = root.parent_task_id.as_ref().and_then(|id| state.tasks.get(id)) else {
                break;
            };
            // A distinct ticket owns its own request, even when an older task spawned it.
            let current_ticket = parse_gate::first_non_empty(&[root.ticket_id.as_deref()]);
            let parent_ticket = parse_gate::first_non_empty(&[parent.ticket_id.as_deref()]);
            if matches!((current_ticket, parent_ticket), (Some(ct), Some(pt)) if ct != pt) {
                break;
            }
            root = parent;
        }
        Some(project(root))
    }

    pub(crate) fn origin_reference(&self, task_id: &str) -> Option<String> {
        self.with_origin(task_id, |root| format_origin_reference(&root.task_id))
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
        let st = self.read_provider();
        ha_operators::provider_routing_op::resolve_role_default_config(rk, &st.subagent_defaults)
            .and_then(|c| c.provider.as_deref())
            .map(str::trim)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }

    pub fn collect_project_inflight_tasks(
        &self,
        caller_task_id: &str,
        project_id: &str,
    ) -> Vec<ha_operators::fsm::InflightProjectTaskSummary> {
        let pid = project_id.trim();
        if pid.is_empty() {
            return Vec::new();
        }
        let prefix = format!("{pid}:");
        let proj_cwd = self.find_project_cwd(pid);
        let st = self.read_scheduler();
        let mut portfolio_items: Vec<ha_operators::goal_patch_op::PortfolioGoalItem> = Vec::new();
        if let Some(caller) = st.tasks.get(caller_task_id) {
            let (_, _, items) =
                ha_operators::goal_patch_op::fold_portfolio_goals(&caller.goal_patches, None);
            portfolio_items.extend(items);
        }
        for t in st.tasks.values() {
            if t.archived
                || t.task_id == caller_task_id
                || !Self::is_shared_main_session_task(t)
                || !Self::task_matches_project_in_state(
                    t,
                    Some(pid),
                    Some(prefix.as_str()),
                    proj_cwd.as_deref().filter(|c| !c.is_empty()),
                )
            {
                continue;
            }
            let (_, _, items) =
                ha_operators::goal_patch_op::fold_portfolio_goals(&t.goal_patches, None);
            for item in items {
                if !portfolio_items
                    .iter()
                    .any(|ex| ex.goal_id.eq_ignore_ascii_case(&item.goal_id))
                {
                    portfolio_items.push(item);
                }
            }
        }
        let mut ranked: Vec<(u8, String, ha_operators::fsm::InflightProjectTaskSummary)> = Vec::new();
        for task in st.tasks.values() {
            if !Self::task_matches_project_in_state(
                task,
                Some(pid),
                Some(prefix.as_str()),
                proj_cwd.as_deref().filter(|c| !c.is_empty()),
            ) {
                continue;
            }
            if task.is_design_member() || task.is_memory_background() {
                continue;
            }
            let eff_status = Self::effective_task_status_in_state(&st, task);
            let ak = task.agent_key.as_deref().unwrap_or("");
            let is_implicit_root = ha_types::ConsoleAgentRole::from_agent_key(ak)
                == ha_types::ConsoleAgentRole::Implicit
                && task.parent_task_id.is_none()
                && task.subagent_role.is_none();
            let is_subagent = task.subagent_role.is_some() || task.parent_task_id.is_some();
            let class = ha_operators::fsm::evaluate_project_inflight_task_class(
                task.task_id == caller_task_id,
                eff_status.is_in_flight(),
                is_implicit_root,
                is_subagent,
            );
            let (rank, role_label) = match class {
                ha_operators::fsm::ProjectInflightTaskClass::Ignore => continue,
                ha_operators::fsm::ProjectInflightTaskClass::ActiveImplicitRoot => {
                    (0u8, "implicit".to_string())
                }
                ha_operators::fsm::ProjectInflightTaskClass::ActiveSubagent => {
                    let lbl = task
                        .subagent_role
                        .as_ref()
                        .map(|r| format!("{r:?}").to_ascii_lowercase())
                        .unwrap_or_else(|| "subagent".to_string());
                    (1u8, lbl)
                }
                ha_operators::fsm::ProjectInflightTaskClass::ActiveOtherTask => {
                    let lbl = format!("{:?}", ha_types::ConsoleAgentRole::from_agent_key(ak))
                        .to_ascii_lowercase();
                    (2u8, lbl)
                }
            };
            let matched_portfolio = portfolio_items.iter().rev().find(|it| {
                it.linked_task_ids.iter().any(|lid| {
                    lid == &task.task_id
                        || task.parent_task_id.as_deref() == Some(lid.as_str())
                        || task.ticket_id.as_deref() == Some(lid.as_str())
                })
            });
            let ckpt_goal_id = task
                .checkpoints
                .iter()
                .rev()
                .flat_map(|ck| ck.tags.iter())
                .find(|tg| tg.starts_with("goal:"))
                .cloned();
            let goal_id = matched_portfolio
                .map(|it| it.goal_id.clone())
                .or(ckpt_goal_id);
            let mut tags = matched_portfolio
                .map(|it| extract_tags_prefix_from_goal_text(&it.primary_text))
                .unwrap_or_default();
            if let Some(last_ckpt) = task.checkpoints.last() {
                for raw_tag in &last_ckpt.tags {
                    let tg = raw_tag.trim();
                    let is_system_tag = tg.is_empty()
                        || tg.starts_with("proj:")
                        || tg.starts_with("task:")
                        || tg.starts_with("ticket:")
                        || tg.starts_with("status:")
                        || tg.starts_with("goal:")
                        || tg.starts_with("role:");
                    if !is_system_tag
                        && tags.len() < 4
                        && !tags.iter().any(|x| x.eq_ignore_ascii_case(tg))
                    {
                        tags.push(tg.to_string());
                    }
                }
            }
            let ticket_id = task
                .ticket_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            ranked.push((
                rank,
                task.updated_at.clone(),
                ha_operators::fsm::InflightProjectTaskSummary {
                    task_id: task.task_id.clone(),
                    agent_key: ak.to_string(),
                    role_label,
                    status: format!("{eff_status:?}").to_ascii_lowercase(),
                    title: task.title.clone(),
                    parent_task_id: task.parent_task_id.clone(),
                    is_implicit_root,
                    goal_id,
                    tags,
                    ticket_id,
                    bug_ids: task.bug_ids.clone(),
                },
            ));
        }
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        ranked.into_iter().map(|(_, _, s)| s).collect()
    }

    pub(crate) fn find_active_implicit_root_task_id(&self, target_agent_key: &str) -> Option<String> {
        let key = target_agent_key.trim();
        if key.is_empty()
            || ha_types::ConsoleAgentRole::from_agent_key(key) != ha_types::ConsoleAgentRole::Implicit
        {
            return None;
        }
        let st = self.read_scheduler();
        let mut candidates: Vec<(u8, String, String)> = Vec::new();
        for task in st.tasks.values() {
            if task.agent_key.as_deref() != Some(key)
                || task.parent_task_id.is_some()
                || task.subagent_role.is_some()
                || task.is_design_member()
                || task.archived
            {
                continue;
            }
            let eff = Self::effective_task_status_in_state(&st, task);
            let prio = match eff {
                ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting => 0u8,
                ha_types::TaskStatus::Queued | ha_types::TaskStatus::Blocked => 1u8,
                ha_types::TaskStatus::Created => 2u8,
                _ => continue,
            };
            candidates.push((prio, task.updated_at.clone(), task.task_id.clone()));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        candidates.into_iter().next().map(|(_, _, tid)| tid)
    }

    pub(crate) fn collect_project_active_resources(
        &self,
        inflight_task_ids: &[String],
        caller_task_id: &str,
    ) -> (
        Vec<ha_operators::fsm::ActiveManagedExecSummary>,
        Vec<ha_operators::fsm::ActiveBrowserSessionSummary>,
    ) {
        let scope: HashSet<&str> = inflight_task_ids
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(caller_task_id))
            .collect();
        let mut exec_jobs: Vec<ha_operators::fsm::ActiveManagedExecSummary> = {
            let st = self.read_exec_pool();
            st.managed_exec_jobs
                .values()
                .filter(|j| Self::is_managed_exec_pending(j) && scope.contains(j.task_id.as_str()))
                .map(|j| ha_operators::fsm::ActiveManagedExecSummary {
                    job_id: j.job_id.clone(),
                    task_id: j.task_id.clone(),
                    command_preview: j.command.clone(),
                    status: format!("{:?}", j.status).to_ascii_lowercase(),
                })
                .collect()
        };
        exec_jobs.sort_by(|a, b| a.job_id.cmp(&b.job_id));

        let mut browser_sessions: Vec<ha_operators::fsm::ActiveBrowserSessionSummary> = self
            .browser_list_local_sessions()
            .get("sessions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|s| ha_operators::fsm::ActiveBrowserSessionSummary {
                        session_id: s.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string(),
                        title: s.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                        url: s.get("url").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                    .filter(|b| !b.session_id.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        browser_sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));

        (exec_jobs, browser_sessions)
    }
}

fn extract_tags_prefix_from_goal_text(text: &str) -> Vec<String> {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("[tags:") else {
        return Vec::new();
    };
    let Some((raw_tags, _)) = rest.split_once(']') else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in raw_tags.split(',') {
        let clean = part.trim();
        if !clean.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(clean)) {
            out.push(clean.to_string());
        }
    }
    out
}

fn format_origin_reference(root_task_id: &str) -> String {
    format!(
        "Origin rootTaskId={root_task_id} (reference only; brief above is self-contained — call swarm.read only if required details are missing)"
    )
}

#[cfg(test)]
mod tests {
    use super::format_origin_reference;

    #[test]
    fn origin_reference_is_non_imperative() {
        let out = format_origin_reference("task-root-1");
        assert!(out.contains("Origin rootTaskId=task-root-1"), "got: {out}");
        assert!(
            !out.contains("Original request: swarm.read("),
            "must not inject imperative swarm.read call: {out}"
        );
    }
}

