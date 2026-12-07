use super::*;

impl KernelRuntime {
    /// Maximum concurrent live Implicit Agent sessions allowed per project.
    pub const MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT: usize = 8;

    /// Helper to reopen (if closed/stopped) and deliver new input into an existing session.
    pub(crate) fn reuse_or_reopen_session(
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
        if auto_dispatch && input.subagent_role.is_none() {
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
}
