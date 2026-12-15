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
                if let Some(tp) = t.project_id.as_deref() {
                    tp == pid
                } else if let Some(pfx) = prefix {
                    t.agent_key.as_deref().is_some_and(|k| k.starts_with(pfx))
                        || t.current_owner.as_deref().is_some_and(|k| k.starts_with(pfx))
                        || proj_cwd.is_some_and(|c| t.workspace_cwd.as_deref() == Some(c))
                } else {
                    false
                }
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
        use ha_operators::fsm::board_fsm_op::BoardLane;
        match group_lower {
            Some("active") => !matches!(
                Self::effective_board_lane(snap, eff),
                BoardLane::Completed | BoardLane::Archived
            ),
            Some("completed") => matches!(
                Self::effective_board_lane(snap, eff),
                BoardLane::Completed
            ),
            _ => true,
        }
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
                    && ha_operators::status_projection_op::is_live_task_status(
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
        let (snaps, completed_total, has_more_completed): (Vec<TaskSnapshot>, usize, bool) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let is_ctrl = key_opt.is_some_and(|key| {
                ha_operators::fsm::lookup_role_policy_for_key(
                    key,
                    None,
                    ha_types::is_design_agent_key(key),
                )
                .is_control_plane_slot
            });
            let scoped_pid: Option<String> = if let Some(key) = key_opt {
                if is_ctrl {
                    Some(ha_types::project_id_from_agent_key(key).to_string())
                } else {
                    key.split_once(':').map(|(p, _)| p.to_string())
                }
            } else {
                None
            };
            let proj_cwd = scoped_pid.as_deref().and_then(|pid| {
                st.workspaces
                    .global_projects
                    .iter()
                    .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                    .find(|p| p.id == pid)
                    .map(|p| p.cwd.as_str())
                    .filter(|c| !c.is_empty())
            });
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
                ) {
                    continue;
                }
                if let Some(key) = key_opt {
                    if is_ctrl {
                        if t.is_design_member() || t.is_memory_background() || t.is_system_diagnostic() {
                            continue;
                        }
                    } else if t.agent_key.as_deref() != Some(key) && t.current_owner.as_deref() != Some(key) {
                        continue;
                    }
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
        if ha_operators::fsm::lookup_role_policy_for_key(
            key,
            None,
            ha_types::is_design_agent_key(key),
        )
        .is_control_plane_slot
        {
            return self
                .list_tasks_raw(
                    Some(ha_types::project_id_from_agent_key(key)),
                    include_archived,
                )
                .into_iter()
                .filter(|t| {
                    !t.snapshot.is_design_member()
                        && !t.snapshot.is_memory_background()
                        && !t.snapshot.is_system_diagnostic()
                })
                .collect();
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
        let _ = root_project_id;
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

#[cfg(test)]
mod query_perf_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn sliced_and_count_queries_match_full_projection_and_paginate_newest_first() {
        let dir = std::env::temp_dir().join(format!(
            "ha-queries-sliced-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let proj = "proj-qperf";
        let explicit = format!("{proj}:explicit");

        let mk = |title: &str, status: TaskStatus, ts: &str| {
            let tid = rt
                .create_task(
                    TaskCreateInput {
                        title: title.into(),
                        directive: title.into(),
                        project_id: Some(proj.into()),
                        agent_key: Some(explicit.clone()),
                        initial_owner: Some(explicit.clone()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot
                .task_id;
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&tid) {
                s.status = status;
                s.updated_at = ts.into();
                if status == TaskStatus::Running {
                    st.active.insert(tid.clone());
                }
            }
            tid
        };

        let _t_run = mk("running task", TaskStatus::Running, "2026-12-14T10:00:05Z");
        let _t_done1 = mk("done old", TaskStatus::Succeeded, "2026-12-14T10:00:01Z");
        let t_done2 = mk("done mid", TaskStatus::Succeeded, "2026-12-14T10:00:02Z");
        let t_done3 = mk("done new", TaskStatus::Succeeded, "2026-12-14T10:00:03Z");

        assert_eq!(rt.non_archived_task_count(), 4);
        assert_eq!(rt.live_task_count(), 1);

        let (active_page, active_total, active_more) =
            rt.list_tasks_sliced(Some(proj), Some("active"), 0, Some(10));
        assert_eq!(active_total, 1);
        assert!(!active_more);
        assert_eq!(active_page.len(), 1);
        assert_eq!(active_page[0].snapshot.title, "running task");

        let (done_p1, done_total, done_more1) =
            rt.list_tasks_sliced(Some(proj), Some("completed"), 0, Some(2));
        assert_eq!(done_total, 3);
        assert!(done_more1);
        assert_eq!(done_p1.len(), 2);
        assert_eq!(done_p1[0].snapshot.task_id, t_done3);
        assert_eq!(done_p1[1].snapshot.task_id, t_done2);

        let (done_p2, _, done_more2) =
            rt.list_tasks_sliced(Some(proj), Some("completed"), 2, Some(2));
        assert!(!done_more2);
        assert_eq!(done_p2.len(), 1);
        assert_eq!(done_p2[0].snapshot.title, "done old");

        let (agent_slice, agent_comp_total, agent_has_more) =
            rt.list_tasks_for_agent_sliced(Some(&explicit), false, Some(1), None);
        assert_eq!(agent_comp_total, 3);
        assert!(agent_has_more);
        assert_eq!(agent_slice.len(), 2);
        assert_eq!(agent_slice[1].snapshot.task_id, t_done3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
