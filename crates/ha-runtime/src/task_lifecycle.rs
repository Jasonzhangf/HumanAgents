use super::*;

struct ActiveTaskGuard {
    rt: Arc<KernelRuntime>,
    task_id: String,
    done: Arc<Notify>,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        let (requeued, idle_agent_with_queue) = {
            let mut st = self.rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(&self.task_id);
            st.abort_txs.remove(&self.task_id);
            st.done_notifies.remove(&self.task_id);
            let agent_key_opt = st
                .tasks
                .get(&self.task_id)
                .and_then(|t| t.agent_key.clone());
            let requeued = if st.pending_requeue.remove(&self.task_id) {
                if !st.queue.iter().any(|id| id == &self.task_id) {
                    st.queue.push_back(self.task_id.clone());
                }
                true
            } else {
                false
            };
            let idle_agent = if let Some(ak) = agent_key_opt {
                let role = ha_types::ConsoleAgentRole::from_agent_key(&ak);
                let is_user_facing = matches!(
                    role,
                    ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                );
                let still_active = st.active.iter().any(|aid| {
                    st.tasks.get(aid).and_then(|t| t.agent_key.as_deref()) == Some(ak.as_str())
                });
                let has_queued = st.queued_prompts.iter().any(|q| q.agent_key == ak);
                if is_user_facing && !still_active && has_queued && !requeued {
                    Some(ak)
                } else {
                    None
                }
            } else {
                None
            };
            (requeued, idle_agent)
        };
        self.done.notify_waiters();
        if requeued {
            self.rt.drain_queue();
        }
        if let Some(ak) = idle_agent_with_queue {
            if tokio::runtime::Handle::try_current().is_ok() {
                let rt = Arc::clone(&self.rt);
                tokio::spawn(async move {
                    rt.flush_queued_prompts_if_agent_idle(&ak).await;
                });
            }
        }
    }
}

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

    pub(crate) fn list_tasks_raw(
        &self,
        project_id: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let snaps: Vec<TaskSnapshot> = self.state.read().unwrap().tasks.values().cloned().collect();
        let mut out: Vec<ProjectedTask> = snaps
            .iter()
            .filter(|t| include_archived || !t.archived)
            .filter(|t| match project_id {
                None => true,
                Some(pid) => self.task_belongs_to_project(t, pid),
            })
            .map(|s| self.project_task(s))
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
        Some(self.project_task(&snap))
    }

    /// Maximum concurrent live Implicit Agent sessions allowed per project.
    pub const MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT: usize = 8;

    /// Helper to reopen (if closed/stopped) and deliver new input into an existing session.
    pub(super) fn reuse_or_reopen_session(
        self: &Arc<Self>,
        existing_tid: &str,
        existing_status: TaskStatus,
        existing_closed: bool,
        title: &str,
        directive: &str,
        ticket_id: Option<&str>,
        images: &[ImageAttachment],
        banner_tag: &str,
    ) -> Result<ProjectedTask, KernelError> {
        if existing_closed
            || matches!(
                existing_status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            )
        {
            let mut reopen_data = BTreeMap::new();
            reopen_data.insert("reason".into(), Value::String(banner_tag.to_string()));
            let _ = self.store.append(
                &self.store.journal_path(existing_tid),
                "task.reopened",
                reopen_data,
            );
        }
        let coalesced_note = format!("[{banner_tag} · {title}]\n{directive}");
        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(coalesced_note));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(images) {
                inp.insert("images".into(), v);
            }
        }
        let _ = self
            .store
            .append(&self.store.journal_path(existing_tid), "task.input", inp);
        if let Some(incoming_tkt) = ticket_id.filter(|s| !s.trim().is_empty()) {
            // Preserve any existing active ticket_id on the reused Main Session so concurrent
            // tickets do not clobber earlier ticket lineage.
            let already_has_tkt = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .get(existing_tid)
                .and_then(|t| t.ticket_id.as_deref())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if !already_has_tkt {
                let mut upd = BTreeMap::new();
                upd.insert("ticketId".into(), Value::String(incoming_tkt.to_string()));
                let _ =
                    self.store
                        .append(&self.store.journal_path(existing_tid), "task.updated", upd);
            }
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(existing_tid) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(existing_tid.to_string(), rebuilt);
        }
        if !matches!(existing_status, TaskStatus::Waiting | TaskStatus::Blocked) {
            let is_active = {
                let mut st = self.write_state();
                if st.active.contains(existing_tid) {
                    st.pending_requeue.insert(existing_tid.to_string());
                    true
                } else {
                    false
                }
            };
            if !is_active {
                let _ = self.enqueue(existing_tid);
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": existing_tid, "reused": true }),
        );
        self.get_task(existing_tid)
            .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()))
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<ProjectedTask, KernelError> {
        // 1) Explicit / CEO Single Persistent Main Session Law:
        //    Every Explicit Agent and CEO has ONE canonical Main Session. Unless explicitly
        //    creating a side topic, ALL new user requests, tickets, and restarts reuse/reopen
        //    that single Main Session instead of spawning a new session each time.
        // 2) Implicit Agent 3-Step Session Routing & Reuse Law (max 8 live sessions/project):
        //    Step 1: Route to live session holding the ticket (or matching topic).
        //    Step 2: Wake/reopen a same-day historical session (or closed session bound to an
        //            unresolved ticket).
        //    Step 3: Only open a new Implicit session if Steps 1 & 2 miss.
        if auto_dispatch {
            let raw_target_key = input
                .agent_key
                .as_deref()
                .or(input.initial_owner.as_deref())
                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
            let canonical_target_owned = if raw_target_key.starts_with("remote:") {
                input
                    .project_id
                    .as_deref()
                    .filter(|p| !p.trim().is_empty() && *p != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                    .map(|pid| ha_types::default_explicit_agent_for_project(pid))
                    .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
            } else {
                raw_target_key.to_string()
            };
            let target_key = canonical_target_owned.as_str();
            let target_role = ConsoleAgentRole::from_agent_key(target_key);
            if matches!(
                target_role,
                ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
            ) {
                let existing_main = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let is_for_target = |t: &&TaskSnapshot| {
                        !t.archived && t.agent_key.as_deref() == Some(target_key)
                    };
                    // Prefer currently live main session; otherwise reuse/reopen the latest main session
                    st.tasks
                        .values()
                        .filter(|t| {
                            is_for_target(t)
                                && t.stage != Some(TaskStage::Closed)
                                && matches!(
                                    t.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                )
                        })
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                        .or_else(|| {
                            st.tasks
                                .values()
                                .filter(|t| is_for_target(t))
                                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                        })
                        .map(|t| {
                            (
                                t.task_id.clone(),
                                t.status,
                                t.stage == Some(TaskStage::Closed),
                            )
                        })
                };
                if let Some((existing_tid, existing_status, existing_closed)) = existing_main {
                    return self.reuse_or_reopen_session(
                        &existing_tid,
                        existing_status,
                        existing_closed,
                        &input.title,
                        &input.directive,
                        input.ticket_id.as_deref(),
                        &input.images,
                        "复用唯一显式主 Session",
                    );
                }
            } else if target_role == ConsoleAgentRole::Implicit && input.subagent_role.is_none() {
                let today_prefix = chrono::Utc::now().format("%Y-%m-%d").to_string();
                let norm_title = input.title.trim().to_lowercase();
                let target_proj = input.project_id.as_deref().or_else(|| {
                    let p = ha_types::project_id_from_agent_key(target_key);
                    if p.is_empty() {
                        None
                    } else {
                        Some(p)
                    }
                });
                let reusable = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let same_implicit = |t: &&TaskSnapshot| {
                        !t.archived
                            && t.subagent_role.is_none()
                            && t.agent_key.as_deref() == Some(target_key)
                            && target_proj
                                .map(|p| t.project_id.as_deref() == Some(p))
                                .unwrap_or(true)
                    };
                    // Step 1: Match by exact ticketId (live OR closed unresolved ticket -> wake it!)
                    let by_ticket = input.ticket_id.as_deref().and_then(|tkt| {
                        st.tasks
                            .values()
                            .filter(|t| same_implicit(t) && t.ticket_id.as_deref() == Some(tkt))
                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    });
                    // Step 2: Match live or same-day historical session with same normalized title
                    let by_today = if by_ticket.is_none() && !norm_title.is_empty() {
                        st.tasks
                            .values()
                            .filter(|t| {
                                same_implicit(t)
                                    && t.title.trim().to_lowercase() == norm_title
                                    && (t.stage != Some(TaskStage::Closed)
                                        || t.updated_at.starts_with(&today_prefix)
                                        || t.created_at.starts_with(&today_prefix))
                            })
                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    } else {
                        None
                    };
                    by_ticket.or(by_today).map(|t| {
                        (
                            t.task_id.clone(),
                            t.status,
                            t.stage == Some(TaskStage::Closed),
                        )
                    })
                };
                if let Some((existing_tid, existing_status, existing_closed)) = reusable {
                    return self.reuse_or_reopen_session(
                        &existing_tid,
                        existing_status,
                        existing_closed,
                        &input.title,
                        &input.directive,
                        input.ticket_id.as_deref(),
                        &input.images,
                        "复用/唤醒隐式 Session",
                    );
                }
            }
        }
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if !input.depends_on.is_empty() {
                ha_operators::dag_sched_op::validate_dag_dependencies(
                    None,
                    &input.depends_on,
                    &st.tasks,
                )
                .map_err(KernelError::Invalid)?;
            }
            if let Some(ref pid) = input.parent_task_id {
                // Depth guard (<= 5) and per-parent fan-out guard (<= 32)
                let mut depth = 1usize;
                let mut cur = Some(pid.as_str());
                let mut seen = HashSet::new();
                while let Some(c) = cur {
                    if !seen.insert(c) {
                        break;
                    }
                    if let Some(p) = st.tasks.get(c) {
                        if let Some(ref pp) = p.parent_task_id {
                            depth += 1;
                            cur = Some(pp.as_str());
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                if depth > 5 {
                    return Err(KernelError::Invalid(format!(
                        "任务派生深度超限（depth={depth} > 5），拒绝递归派发以防死循环"
                    )));
                }
                let child_count = st
                    .tasks
                    .values()
                    .filter(|t| !t.archived && t.parent_task_id.as_deref() == Some(pid.as_str()))
                    .count();
                if child_count >= 32 {
                    return Err(KernelError::Invalid(format!(
                        "父任务 {pid} 子任务数已达上限（32），请先收口已有波次后再派发"
                    )));
                }
            }
        }
        let snap = task_create_op(&self.store, input)?;
        let tid = snap.task_id.clone();
        self.write_state().tasks.insert(tid.clone(), snap.clone());
        if let Some(target_key) = snap.agent_key.as_deref() {
            if ConsoleAgentRole::from_agent_key(target_key) == ConsoleAgentRole::Implicit {
                let caller_label = snap
                    .creator_id
                    .as_deref()
                    .map(ha_types::display_name_for_agent_key)
                    .unwrap_or_else(|| "上游调用方".to_string());
                let incoming = format!("[来自 {caller_label}] {}", snap.directive);
                self.append_chat("user", &incoming, Some(target_key), Some(&tid), &[]);
            }
        }
        self.broadcast_update("task.created", json!({ "taskId": tid }));
        if auto_dispatch {
            self.enqueue(&tid)?;
        }
        Ok(self.get_task(&tid).unwrap())
    }

    pub fn enqueue(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        {
            let mut st = self.write_state();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if st.active.contains(task_id) || st.queue.iter().any(|id| id == task_id) {
                return Ok(());
            }
            let _ = self.store.append(
                &self.store.journal_path(task_id),
                "task.queued",
                BTreeMap::new(),
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                st.tasks.insert(task_id.to_string(), rebuilt);
            }
            st.queue.push_back(task_id.to_string());
        }
        self.drain_queue();
        Ok(())
    }

    fn collect_live_descendants(&self, root_ids: &[String]) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut seen: HashSet<String> = root_ids.iter().cloned().collect();
        let mut bfs: VecDeque<String> = root_ids.iter().cloned().collect();
        let mut descendants = Vec::new();
        while let Some(pid) = bfs.pop_front() {
            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) {
                    continue;
                }
                if t.parent_task_id.as_deref() == Some(pid.as_str())
                    && seen.insert(t.task_id.clone())
                {
                    let is_live = st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Running
                                | TaskStatus::Queued
                                | TaskStatus::Created
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                        );
                    if is_live {
                        descendants.push(t.task_id.clone());
                    }
                    bfs.push_back(t.task_id.clone());
                }
            }
        }
        descendants
    }

    async fn stop_task_set_internal(
        self: &Arc<Self>,
        task_ids: &[String],
        reason: &str,
        reconcile_plan: bool,
    ) -> Vec<String> {
        let mut unique_ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in task_ids {
            if seen.insert(id.clone()) {
                unique_ids.push(id.clone());
            }
        }
        if unique_ids.is_empty() {
            return Vec::new();
        }
        let id_set: HashSet<String> = unique_ids.iter().cloned().collect();
        let (txs, notifies) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queue.retain(|id| !id_set.contains(id));
            for id in &unique_ids {
                st.pending_requeue.remove(id);
            }
            let mut txs = Vec::new();
            let mut notifies = Vec::new();
            for id in &unique_ids {
                if let Some(tx) = st.abort_txs.remove(id) {
                    txs.push(tx);
                }
                if let Some(n) = st.done_notifies.get(id).cloned() {
                    notifies.push(n);
                }
            }
            (txs, notifies)
        };
        for tx in txs {
            let _ = tx.send(true);
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        for done in notifies {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(rem, done.notified()).await;
        }
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            for id in &unique_ids {
                st.active.remove(id);
                st.done_notifies.remove(id);
                st.pending_requeue.remove(id);
            }
        }
        let mut stopped = Vec::new();
        for tid in &unique_ids {
            let snap_before = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .get(tid)
                .cloned();
            let Some(snap_b) = snap_before else {
                continue;
            };
            let stop_summary = format!("任务「{}」已停止：{reason}", snap_b.title);
            let _ = commit_checkpoint(
                &self.store,
                tid,
                CommitCheckpointInput {
                    outcome: "stopped".into(),
                    summary: stop_summary.clone(),
                    turn_count: snap_b.turn_count + 1,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: stop_summary.clone(),
                        purpose: Some(snap_b.title.clone()),
                        process: Some("停止本轮执行并写入收口 checkpoint".into()),
                        result: Some(stop_summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(tid.clone(), rebuilt);
            }
            if reconcile_plan {
                self.reconcile_plan_steps_on_terminal(tid, "stopped");
            }
            self.emit_explicit_session_summary_if_top_level(tid, &stop_summary);
            self.broadcast_update("task.stopped", json!({ "taskId": tid, "reason": reason }));
            stopped.push(tid.clone());
        }
        stopped
    }

    pub async fn stop_task(
        self: &Arc<Self>,
        task_id: &str,
        reason: &str,
    ) -> Result<ProjectedTask, KernelError> {
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
        }
        let mut to_stop = vec![task_id.to_string()];
        if reason != "steered" {
            to_stop.extend(self.collect_live_descendants(&[task_id.to_string()]));
        }
        let _ = self
            .stop_task_set_internal(&to_stop, reason, reason != "steered")
            .await;
        if reason != "steered" {
            self.notify_dag_reevaluation(task_id, "task_stopped");
            self.drain_queue();
        }
        Ok(self.get_task(task_id).unwrap())
    }

    /// Stop all live/queued tasks belonging to a specific agent (CEO, explicit, or implicit)
    /// AND automatically cascade-stop all of their descendant sub-agent tasks.
    pub async fn stop_agent_cascade(self: &Arc<Self>, agent_key: &str, reason: &str) -> Value {
        let root_ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key)
                })
                .filter(|t| {
                    st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                        )
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        let mut all_ids = root_ids.clone();
        all_ids.extend(self.collect_live_descendants(&root_ids));
        let stopped = self.stop_task_set_internal(&all_ids, reason, true).await;
        self.broadcast_update(
            "runtime.agent_stopped",
            json!({ "agentKey": agent_key, "stoppedTaskIds": stopped, "reason": reason }),
        );
        json!({
            "ok": true,
            "agentKey": agent_key,
            "stoppedTaskIds": stopped,
            "count": stopped.len(),
        })
    }

    /// Global emergency brake: immediately halt ALL reasoning from CEO down through every
    /// project explicit agent, implicit agent, and sub-agent without re-triggering the queue.
    pub async fn stop_all_reasoning(self: &Arc<Self>, reason: &str) -> Value {
        let all_live_ids: Vec<String> = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queue.clear();
            st.pending_requeue.clear();
            let mut ids: HashSet<String> = st.active.iter().cloned().collect();
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(
                        t.status,
                        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                    )
                {
                    ids.insert(t.task_id.clone());
                }
            }
            ids.into_iter().collect()
        };
        let stopped = self
            .stop_task_set_internal(&all_live_ids, reason, true)
            .await;
        if !stopped.is_empty() {
            let p = self.paused_tasks_path();
            if let Ok(raw) = serde_json::to_string_pretty(&stopped) {
                let tmp = p.with_extension("json.tmp");
                if std::fs::write(&tmp, raw).is_ok() {
                    let _ = std::fs::rename(&tmp, &p);
                }
            }
        }
        self.broadcast_update(
            "runtime.emergency_stop",
            json!({ "stoppedTaskIds": stopped, "reason": reason }),
        );
        json!({
            "ok": true,
            "stoppedTaskIds": stopped,
            "count": stopped.len(),
        })
    }

    pub(crate) fn paused_tasks_path(&self) -> std::path::PathBuf {
        self.config.data_root.join("paused-tasks.json")
    }

    pub(crate) fn live_turn_context_path(&self, task_id: &str) -> std::path::PathBuf {
        self.config
            .data_root
            .join("tasks")
            .join(task_id)
            .join("live-turn-context.json")
    }

    /// Persists a task's live turn message history both in memory and atomically on disk
    /// (`~/.humanagent/tasks/<task_id>/live-turn-context.json`) so pause/stop/restart all
    /// resume in-place without rebuilding a fresh live turn or invalidating KV cache.
    pub(crate) fn save_live_turn_context(&self, task_id: &str, mut ctx: LiveTurnContext) {
        while ctx
            .messages
            .last()
            .map(|m| m.role == ha_types::MessageRole::Assistant && !m.tool_calls.is_empty())
            .unwrap_or(false)
        {
            ctx.messages.pop();
        }
        if ctx.messages.is_empty() {
            return;
        }
        let path = self.live_turn_context_path(task_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string(&ctx) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, raw).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
        self.write_state()
            .live_turn_contexts
            .insert(task_id.to_string(), ctx);
    }

    /// Loads a saved live turn context from memory first, falling back to disk after a daemon restart.
    pub(crate) fn take_live_turn_context(&self, task_id: &str) -> Option<LiveTurnContext> {
        if let Some(ctx) = self.write_state().live_turn_contexts.remove(task_id) {
            return Some(ctx);
        }
        let path = self.live_turn_context_path(task_id);
        let raw = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str::<LiveTurnContext>(&raw).ok()
    }

    /// Clears persisted live turn context (called ONLY when a task ends terminally: Closed/Succeeded/Failed).
    pub(crate) fn clear_live_turn_context(&self, task_id: &str) {
        self.write_state().live_turn_contexts.remove(task_id);
        let _ = std::fs::remove_file(self.live_turn_context_path(task_id));
    }

    /// Global resume: restarts all tasks frozen by `stop_all_reasoning` (or any remaining
    /// non-archived, non-closed `Stopped` tasks) in-place using their persisted `LiveTurnContext`.
    pub async fn resume_all_reasoning(self: &Arc<Self>) -> Value {
        let p = self.paused_tasks_path();
        let saved_ids: Vec<String> = std::fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        let mut target_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        {
            let st = self.read_state();
            for tid in saved_ids {
                if let Some(t) = st.tasks.get(&tid) {
                    if !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(
                            t.status,
                            TaskStatus::Stopped | TaskStatus::Waiting | TaskStatus::Queued
                        )
                        && seen.insert(tid.clone())
                    {
                        target_ids.push(tid);
                    }
                }
            }
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && t.status == TaskStatus::Stopped
                    && seen.insert(t.task_id.clone())
                {
                    target_ids.push(t.task_id.clone());
                }
            }
        }
        let _ = std::fs::remove_file(&p);
        let mut resumed: Vec<String> = Vec::new();
        for tid in target_ids {
            if self.enqueue(&tid).is_ok() {
                resumed.push(tid);
            }
        }
        self.broadcast_update("runtime.resumed_all", json!({ "resumedTaskIds": resumed }));
        json!({
            "ok": true,
            "resumedTaskIds": resumed,
            "count": resumed.len(),
        })
    }

    /// Steers a running or stopped task to a corrected goal and immediately resumes execution.
    pub async fn steer_task(
        self: &Arc<Self>,
        task_id: &str,
        corrected_directive: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<ProjectedTask, KernelError> {
        let _ = self.stop_task(task_id, "steered").await?;
        let mut upd = BTreeMap::new();
        upd.insert(
            "directive".into(),
            Value::String(corrected_directive.to_string()),
        );
        upd.insert(
            "progressNote".into(),
            Value::String(format!(
                "Steer 纠偏：{}",
                corrected_directive.chars().take(120).collect::<String>()
            )),
        );
        upd.insert("stage".into(), Value::String("executing".into()));
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", upd)?;

        let steer_directive = format!(
            "[用户 Steer 转向指令 · 立即生效]\n用户在任务执行中途发来新的纠偏/转向要求：\n{corrected_directive}\n\n你必须立即：\n1. 停止此前与新要求冲突的探索、工具调用或执行路径（严禁忽略本次用户输入继续跑旧步骤）；\n2. 优先调用 `plan.update` 按新要求重写或调整后续执行计划；\n3. 按更新后的计划重新推理并执行。"
        );
        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(steer_directive));
        inp.insert(
            "rawUserText".into(),
            Value::String(corrected_directive.to_string()),
        );
        inp.insert("isSteer".into(), Value::Bool(true));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(&images) {
                inp.insert("images".into(), v);
            }
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.input", inp)?;

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let epoch = rebuilt.owner_epoch;
            let owner = rebuilt
                .agent_key
                .clone()
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.into());
            let _ = task_handoff_op(
                &self.store,
                task_id,
                "explicit",
                &owner,
                epoch,
                TaskStage::Executing,
                Some("steered"),
                Some(corrected_directive),
            );
            if let Some(r2) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state().tasks.insert(task_id.to_string(), r2);
            }
        }
        let _ = self.waive_failed_depends_on(task_id, corrected_directive);
        self.enqueue(task_id)?;
        Ok(self.get_task(task_id).unwrap())
    }

    /// DAG `depends_on` + `writeScope` mutex + bottleneck-first two-level concurrency scheduler.
    pub(crate) fn drain_queue(self: &Arc<Self>) {
        if self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .startup_inference_gate
            .paused
        {
            return;
        }
        loop {
            let effective_max = self.effective_max_concurrency();
            let (next_task_id, failed_dep_blocks) = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if effective_max == 0 || st.active.len() >= effective_max || st.queue.is_empty() {
                    (None, Vec::new())
                } else {
                    let active_scopes: Vec<(Option<String>, Vec<String>)> = st
                        .active
                        .iter()
                        .filter_map(|aid| {
                            st.tasks
                                .get(aid)
                                .map(|t| (t.workspace_cwd.clone(), t.write_scope.clone()))
                        })
                        .collect();
                    let mut failed_dep_blocks: Vec<(String, Vec<String>, String)> = Vec::new();
                    let mut best: Option<(usize, usize)> = None; // (queue_idx, bottleneck_score)
                    for (idx, tid) in st.queue.iter().enumerate() {
                        let Some(snap) = st.tasks.get(tid) else {
                            continue;
                        };
                        let failed_deps: Vec<String> = snap
                            .depends_on
                            .iter()
                            .filter(|dep_id| {
                                st.tasks
                                    .get(*dep_id)
                                    .map(|d| {
                                        matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped)
                                    })
                                    .unwrap_or(true)
                            })
                            .cloned()
                            .collect();
                        if !failed_deps.is_empty() {
                            let owner = snap
                                .current_owner
                                .clone()
                                .or_else(|| snap.agent_key.clone())
                                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                            failed_dep_blocks.push((tid.clone(), failed_deps, owner));
                            continue;
                        }
                        let deps_ok = snap.depends_on.iter().all(|dep_id| {
                            st.tasks
                                .get(dep_id)
                                .map(|d| {
                                    matches!(
                                        d.status,
                                        TaskStatus::Succeeded | TaskStatus::ReadyForReview
                                    )
                                })
                                .unwrap_or(false)
                        });
                        if !deps_ok {
                            continue;
                        }
                        if active_scopes.iter().any(|(acwd, s)| {
                            ha_operators::dag_sched_op::write_scopes_conflict_in_workspaces(
                                snap.workspace_cwd.as_deref(),
                                &snap.write_scope,
                                acwd.as_deref(),
                                s,
                            )
                        }) {
                            continue;
                        }
                        // Strict Single-Runtime Law: CEO, Project Explicit, and Memory agents MUST
                        // run at most 1 active runtime at a time (FIFO serialized). ONLY Implicit
                        // orchestration agents (`:implicit`) may run concurrent runtimes.
                        // If a queued Executing task has `agent_key = :implicit` and no pending
                        // approval, treat it as an Implicit executor even if a stale approval
                        // handoff left `current_owner = :explicit`.
                        let is_resumed_implicit_exec = snap.stage != Some(TaskStage::Closed)
                            && snap.pending_approval.is_none()
                            && snap
                                .agent_key
                                .as_deref()
                                .map(|ak| {
                                    ha_types::ConsoleAgentRole::from_agent_key(ak)
                                        == ha_types::ConsoleAgentRole::Implicit
                                })
                                .unwrap_or(false);
                        let eff_holder = if is_resumed_implicit_exec {
                            snap.agent_key
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                        } else {
                            snap.current_owner
                                .as_deref()
                                .filter(|o| !o.trim().is_empty() && *o != "user")
                                .or(snap.agent_key.as_deref())
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                        };
                        let eff_role = ha_types::ConsoleAgentRole::from_agent_key(eff_holder);
                        if !matches!(eff_role, ha_types::ConsoleAgentRole::Implicit) {
                            let same_agent_busy = st.active.iter().any(|aid| {
                                st.tasks
                                    .get(aid)
                                    .map(|at| {
                                        let a_holder = at
                                            .current_owner
                                            .as_deref()
                                            .filter(|o| !o.trim().is_empty() && *o != "user")
                                            .or(at.agent_key.as_deref())
                                            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                                        a_holder == eff_holder
                                    })
                                    .unwrap_or(false)
                            });
                            if same_agent_busy {
                                continue;
                            }
                        }
                        if let Some(pid) = snap.project_id.as_deref() {
                            // Separate the 8-slot Implicit Main Session cap (`subagent_role.is_none()`)
                            // from parallel Sub-Agent execution (`subagent_role.is_some()`):
                            // an Implicit Agent holds at most 8 live main orchestration sessions per
                            // project, while each session may freely fan out concurrent Sub-Agents!
                            if eff_role == ha_types::ConsoleAgentRole::Implicit
                                && snap.subagent_role.is_none()
                            {
                                let implicit_main_busy = st
                                    .active
                                    .iter()
                                    .filter(|aid| {
                                        st.tasks
                                            .get(*aid)
                                            .map(|t| {
                                                t.project_id.as_deref() == Some(pid)
                                                    && t.subagent_role.is_none()
                                                    && t.agent_key.as_deref().map(
                                                        ha_types::ConsoleAgentRole::from_agent_key,
                                                    ) == Some(
                                                        ha_types::ConsoleAgentRole::Implicit,
                                                    )
                                            })
                                            .unwrap_or(false)
                                    })
                                    .count();
                                if implicit_main_busy
                                    >= Self::MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT
                                {
                                    continue;
                                }
                            } else if snap.subagent_role.is_some() {
                                let proj_cfg = st
                                    .project_overrides
                                    .get(pid)
                                    .or_else(|| self.config.project_concurrency.get(pid));
                                let high_c = proj_cfg
                                    .map(|c| c.high_concurrency)
                                    .unwrap_or(self.config.default_project_high_concurrency);
                                let max_c = proj_cfg
                                    .map(|c| c.max_concurrency)
                                    .unwrap_or(self.config.default_project_max_concurrency)
                                    .clamp(1, self.config.max_concurrent_tasks);
                                let proj_limit = if high_c { max_c } else { 1 };
                                let proj_sub_busy = st
                                    .active
                                    .iter()
                                    .filter(|aid| {
                                        st.tasks
                                            .get(*aid)
                                            .map(|t| {
                                                t.project_id.as_deref() == Some(pid)
                                                    && t.subagent_role.is_some()
                                            })
                                            .unwrap_or(false)
                                    })
                                    .count();
                                if proj_sub_busy >= proj_limit {
                                    continue;
                                }
                            }
                        }
                        let score = ha_operators::dag_sched_op::bottleneck_score(tid, &st.tasks);
                        if best.map(|(_, s)| score > s).unwrap_or(true) {
                            best = Some((idx, score));
                        }
                    }
                    let picked = best.and_then(|(i, _)| {
                        let tid = st.queue.remove(i)?;
                        st.active.insert(tid.clone());
                        Some(tid)
                    });
                    (picked, failed_dep_blocks)
                }
            };
            for (blocked_tid, failed_deps, owner) in failed_dep_blocks {
                let reason = format!(
                    "上游依赖任务已失败或停止（{}），当前下游任务自动阻塞待派发者决定重试、跳过或关闭",
                    failed_deps.join(", ")
                );
                let _ = self.escalate_task_blocked(
                    &blocked_tid,
                    ha_types::ApprovalKind::Feedback,
                    &reason,
                    &owner,
                );
                self.notify_dag_reevaluation(&blocked_tid, "upstream_dep_failed");
            }
            let Some(tid) = next_task_id else { break };
            let done_notify = Arc::new(Notify::new());
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.done_notifies
                    .insert(tid.clone(), Arc::clone(&done_notify));
            }
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                let guard = ActiveTaskGuard {
                    rt: Arc::clone(&rt),
                    task_id: tid.clone(),
                    done: done_notify,
                };
                rt.run_task(&tid).await;
                drop(guard);
                rt.notify_dag_reevaluation(&tid, "task_completed");
                let _ = rt.inspect_task_anomalies();
                rt.drain_queue();
            });
        }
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
}

impl KernelRuntime {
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
        st.subagent_defaults
            .get(rk)
            .and_then(|c| c.provider.as_deref())
            .map(str::trim)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }
}

impl KernelRuntime {
    pub(crate) fn cache_task_snapshot(&self, task_id: &str, snapshot: TaskSnapshot) {
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .insert(task_id.to_string(), snapshot);
    }

    pub(crate) fn persist_task_update(
        &self,
        task_id: &str,
        update: BTreeMap<String, Value>,
    ) -> Result<(), KernelError> {
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", update)?;
        if let Some(snapshot) = self.store.rebuild_task_snapshot(task_id) {
            self.cache_task_snapshot(task_id, snapshot);
        }
        Ok(())
    }

    pub(crate) fn defer_requeue_if_active(&self, task_id: &str) -> bool {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        if st.active.contains(task_id) {
            st.pending_requeue.insert(task_id.to_string());
            true
        } else {
            false
        }
    }

    pub(crate) fn apply_closed_task(
        &self,
        task_id: &str,
        snapshot: TaskSnapshot,
        abort_active: bool,
    ) {
        let abort_tx = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.tasks.insert(task_id.to_string(), snapshot);
            st.queue.retain(|id| id != task_id);
            if abort_active {
                st.active.remove(task_id);
                st.abort_txs.remove(task_id)
            } else {
                None
            }
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
    }

    pub(crate) fn cache_task_snapshot_and_dequeue(&self, task_id: &str, snapshot: TaskSnapshot) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.tasks.insert(task_id.to_string(), snapshot);
        st.queue.retain(|id| id != task_id);
    }

    pub(crate) fn dequeue_task(&self, task_id: &str) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.queue.retain(|id| id != task_id);
    }
}
