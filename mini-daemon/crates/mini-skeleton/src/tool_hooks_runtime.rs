//! `MiniRuntime` task/checkpoint/message helper methods extracted from `tool_hooks.rs`.

use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_rfc3339};
use mini_config::{EventScope, TaskEvent, TaskSnapshot, TaskStage, TaskStatus};
use mini_store::StoreError;
use serde_json::{json, Value};
use std::collections::BTreeMap;

impl MiniRuntime {
    /// Load a task from the hot snapshot, or lazily rebuild it from its WAL journal if cold.
    pub(crate) fn ensure_task_loaded(&self, task_id: &str) -> Result<Option<TaskSnapshot>, String> {
        if let Some(t) = self.store.snapshot().tasks.get(task_id).cloned() {
            return Ok(Some(t));
        }
        let rebuilt = self
            .store
            .rebuild_task_snapshot_from_journal(task_id, crate::projection::fold_legacy_journal_entry)
            .map_err(|e| e.to_string())?;
        if let Some(ref task) = rebuilt {
            self.store.merge_cold_tasks_in_memory(vec![task.clone()]);
        }
        Ok(rebuilt)
    }

    /// Perform `cas_update_task` with a single automatic retry on `LeaseConflict`.
    pub(crate) fn cas_update_task_with_retry<F>(
        &self,
        task_id: &str,
        expected_epoch: u64,
        mut mutate: F,
    ) -> Result<TaskSnapshot, String>
    where
        F: FnMut(&mut TaskSnapshot),
    {
        match self.store.cas_update_task(task_id, expected_epoch, &mut mutate) {
            Ok(updated) => Ok(updated),
            Err(StoreError::LeaseConflict { actual_epoch, .. }) => self
                .store
                .cas_update_task(task_id, actual_epoch, &mut mutate)
                .map_err(|e| e.to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Validate FSM transition and append WAL BEFORE updating in-memory snapshot.
    /// Aborts immediately on illegal transition or WAL write failure without mutating memory.
    pub(crate) fn try_apply_mem_durable<F>(
        store: &mini_store::JsonlStore,
        task: &TaskSnapshot,
        event: TaskEvent,
        journal_kind: &str,
        journal_data: BTreeMap<String, Value>,
        mutate: F,
    ) -> Result<TaskSnapshot, String>
    where
        F: FnOnce(&mut TaskSnapshot),
    {
        let mut next = task.clone();
        mini_operators::try_apply_task_event(&mut next.status, event)
            .map_err(|e| format!("FSM_TRANSITION_REJECTED:{}:{event:?}:{e}", task.task_id))?;
        mutate(&mut next);
        store
            .append_journal_entry(&task.task_id, journal_kind, journal_data)
            .map_err(|e| format!("WAL_APPEND_FAILED:{}:{journal_kind}:{e}", task.task_id))?;
        store.update_task_in_memory(next.clone());
        Ok(next)
    }

    /// Validate FSM transition and append WAL BEFORE updating `snapshot.json` and memory via CAS.
    /// Aborts immediately on illegal transition or WAL write failure without mutating stage, epoch, memory, or SSE.
    pub(crate) fn try_transition_task_cas_durable<F>(
        &self,
        task_id: &str,
        expected_epoch: u64,
        event: TaskEvent,
        journal_kind: &str,
        mut journal_data: BTreeMap<String, Value>,
        mutate: F,
    ) -> Result<TaskSnapshot, String>
    where
        F: Fn(&mut TaskSnapshot),
    {
        let existing = self
            .ensure_task_loaded(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let mut preview = existing.clone();
        mini_operators::try_apply_task_event(&mut preview.status, event)
            .map_err(|e| format!("FSM_TRANSITION_REJECTED:{task_id}:{event:?}:{e}"))?;
        mutate(&mut preview);
        journal_data
            .entry("status".to_string())
            .or_insert_with(|| json!(preview.status));
        self.store
            .append_journal_entry(task_id, journal_kind, journal_data)
            .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:{journal_kind}:{e}"))?;
        let mut fsm_err: Option<&'static str> = None;
        let updated = self.cas_update_task_with_retry(task_id, expected_epoch, |t| {
            match mini_operators::try_apply_task_event(&mut t.status, event) {
                Ok(_) => mutate(t),
                Err(err) => fsm_err = Some(err),
            }
        })?;
        if let Some(err) = fsm_err {
            return Err(format!("FSM_TRANSITION_REJECTED:{task_id}:{event:?}:{err}"));
        }
        Ok(updated)
    }

    /// Clamp a goal/session title to concise single-line text of at most 50 Unicode characters.
    pub(crate) fn clamp_goal_title_50(raw_title: &str) -> String {
        raw_title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(50)
            .collect()
    }

    /// Atomically update a task's goal/title (WAL-before-memory) and rename the owning
    /// interactive chat session in `chat-sessions.json` (`<= 50` chars), emitting
    /// `task.updated` and `session.updated` SSE frames.
    pub(crate) fn apply_task_goal_and_session_title(
        &self,
        task_id: &str,
        agent_key: &str,
        session_id: &str,
        goal: &str,
        raw_title: &str,
        update_session_title: bool,
    ) -> Result<TaskSnapshot, String> {
        let existing = self
            .ensure_task_loaded(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let clean_title = Self::clamp_goal_title_50(raw_title);
        if clean_title.is_empty() {
            return Err("UPDATE_GOAL_EMPTY_TITLE".to_string());
        }
        let clean_goal = goal.trim().to_string();
        let effective_agent = if agent_key.trim().is_empty() {
            existing.current_owner.as_str()
        } else {
            agent_key.trim()
        };
        let effective_sid = crate::projection::canonical_chat_session_id(
            (!session_id.trim().is_empty())
                .then_some(session_id.trim())
                .or_else(|| existing.extra.get("sessionId").and_then(Value::as_str)),
        );
        let stamp = now_rfc3339();
        let mut journal_data = BTreeMap::from([
            ("title".to_string(), json!(clean_title)),
            ("agentKey".to_string(), json!(effective_agent)),
            ("sessionId".to_string(), json!(effective_sid)),
            ("isNewRequirement".to_string(), json!(true)),
        ]);
        if !clean_goal.is_empty() {
            journal_data.insert("goal".to_string(), json!(clean_goal));
        }
        self.store
            .append_journal_entry(task_id, "task.goal_updated", journal_data)
            .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:task.goal_updated:{e}"))?;
        let updated = self.cas_update_task_with_retry(task_id, existing.owner_epoch, |t| {
            t.title = clean_title.clone();
            if !clean_goal.is_empty() {
                t.directive = clean_goal.clone();
                t.extra
                    .insert("currentGoal".to_string(), json!(clean_goal));
            }
            t.updated_at = stamp.clone();
        })?;
        self.publish_task_updated_inline(&updated);
        let should_rename_session =
            update_session_title && !effective_sid.is_empty() && !effective_sid.starts_with("task-");
        if should_rename_session {
            let project_id = updated.project_id.as_deref().unwrap_or("global");
            let role = effective_agent
                .rsplit(':')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("explicit");
            match self.store.upsert_chat_session_title_locked(
                effective_agent,
                &effective_sid,
                project_id,
                role,
                &clean_title,
                &stamp,
            ) {
                Ok(rec) => {
                    if let Err(err) = self.sse.publish(
                        "session.updated",
                        EventScope::from_project_agent(
                            updated.project_id.as_deref(),
                            Some(effective_agent),
                        ),
                        &json!({
                            "agentKey": effective_agent,
                            "sessionId": rec.session_id,
                            "title": rec.title,
                            "taskId": task_id,
                        }),
                    ) {
                        log_warn("publish session.updated sse", err);
                    }
                }
                Err(err) => {
                    log_warn("upsert chat session title", err);
                }
            }
        }
        Ok(updated)
    }

    /// Single shared task op handler used by both `POST /api/op/task/{id}` and `ToolRuntimeHooks::task_op`.
    pub(crate) fn apply_task_op(
        &self,
        task_id: &str,
        sub_op: &str,
        args: &Value,
    ) -> Result<TaskSnapshot, String> {
        let existing = self
            .ensure_task_loaded(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let advisory = crate::task_lifecycle::build_parent_op_advisory(
            &self.store.snapshot().tasks,
            task_id,
            sub_op,
        );
        let wt_advisory = crate::tools::build_worktree_cleanup_advisory(&existing, sub_op);
        if let Some(ref adv) = advisory {
            self.append_task_advisory(task_id, adv);
        }
        if let Some(ref wt_adv) = wt_advisory {
            self.append_task_advisory(task_id, wt_adv);
        }
        let advisory = match (advisory, wt_advisory) {
            (Some(a), Some(w)) => Some(json!({ "code": "LIFECYCLE_ADVISORIES", "nonBlocking": true, "advisories": [a, w] })),
            (Some(a), None) => Some(a),
            (None, Some(w)) => Some(w),
            (None, None) => None,
        };
        let sub_op_class = appsdk_table_engine::find_rule(
            crate::g15_tables::TASK_SUB_OP_CLASS_TABLE,
            |r| r.sub_op == sub_op,
        )
        .ok()
        .flatten()
        .map(|r| r.class);
        if sub_op_class == Some(crate::g15_tables::TaskSubOpClass::UpdateGoal) {
            let goal = args
                .get("goal")
                .or_else(|| args.get("directive"))
                .or_else(|| args.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(goal);
            let agent_key = args
                .get("agentKey")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| existing.extra.get("agentKey").and_then(Value::as_str))
                .unwrap_or(&existing.current_owner);
            let session_id = args
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let update_session_title = args
                .get("updateSessionTitle")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            return self.apply_task_goal_and_session_title(
                task_id,
                agent_key,
                session_id,
                goal,
                title,
                update_session_title,
            );
        }
        if sub_op_class == Some(crate::g15_tables::TaskSubOpClass::HumanApproval) {
            let decision = args
                .get("decision")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if sub_op == "reject" {
                        "reject".to_string()
                    } else {
                        "approve".to_string()
                    }
                });
            let note = args
                .get("note")
                .or_else(|| args.get("answer"))
                .or_else(|| args.get("text"))
                .or_else(|| args.get("message"))
                .or_else(|| args.get("choice"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let actor = args
                .get("actor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("human")
                .to_string();
            let note_lower = note.as_deref().unwrap_or("").to_ascii_lowercase();
            let is_reject_decision = appsdk_table_engine::find_rule(
                crate::g15_tables::HARD_REJECT_DECISIONS,
                |d| *d == decision.as_str(),
            )
            .ok()
            .flatten()
            .is_some();
            let is_hard_reject = is_reject_decision
                && (existing.pending_ask.is_none()
                    || note.is_none()
                    || note_lower.contains("终止")
                    || note_lower.contains("stop")
                    || note_lower.contains("cancel"));
            let stamp = now_rfc3339();
            let ev = if is_hard_reject {
                TaskEvent::Stop
            } else {
                TaskEvent::Resume
            };
            let mut preview_status = existing.status;
            mini_operators::try_apply_task_event(&mut preview_status, ev)
                .map_err(|e| format!("FSM_TRANSITION_REJECTED:{task_id}:{ev:?}:{e}"))?;
            if is_hard_reject {
                self.store
                    .append_journal_entry(
                        task_id,
                        "task.stopped",
                        BTreeMap::from([
                            ("op".to_string(), json!(sub_op)),
                            ("decision".to_string(), json!(decision)),
                            ("actor".to_string(), json!(actor)),
                            ("reason".to_string(), json!(note.clone().unwrap_or_else(|| "rejected by human".to_string()))),
                        ]),
                    )
                    .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:task.stopped:{e}"))?;
                let _signaled = self.scheduler.stop(task_id, note.as_deref().unwrap_or("rejected"));
            } else {
                let input_text = match note {
                    Some(ref n) => format!("[Human {decision}] {n}"),
                    None => format!("[Human {decision}] Proceed."),
                };
                self.store
                    .append_journal_entry(
                        task_id,
                        "task.input",
                        BTreeMap::from([
                            ("source".to_string(), json!("answer")),
                            ("isHumanOrigin".to_string(), json!(true)),
                            ("decision".to_string(), json!(decision)),
                            ("actor".to_string(), json!(actor)),
                            ("text".to_string(), json!(input_text)),
                        ]),
                    )
                    .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:task.input:{e}"))?;
                self.store
                    .append_journal_entry(
                        task_id,
                        "task.queued",
                        BTreeMap::from([
                            ("reason".to_string(), json!("human_approval")),
                            ("op".to_string(), json!(sub_op)),
                            ("decision".to_string(), json!(decision)),
                        ]),
                    )
                    .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:task.queued:{e}"))?;
                self.clear_task_from_pause_entries(task_id);
            }
            let mut fsm_err: Option<&'static str> = None;
            let updated = self.cas_update_task_with_retry(task_id, existing.owner_epoch, |t| {
                match mini_operators::try_apply_task_event(&mut t.status, ev) {
                    Ok(_) => {
                        t.pending_ask = None;
                        t.pending_approval = None;
                        t.extra.insert("lastHumanDecision".to_string(), json!(decision));
                        if let Some(ref n) = note {
                            t.extra.insert("lastHumanNote".to_string(), json!(n));
                        }
                        t.stage = if is_hard_reject {
                            TaskStage::Closed
                        } else {
                            TaskStage::Dispatching
                        };
                        t.updated_at = stamp.clone();
                    }
                    Err(err) => fsm_err = Some(err),
                }
            })?;
            if let Some(err) = fsm_err {
                return Err(format!("FSM_TRANSITION_REJECTED:{task_id}:{ev:?}:{err}"));
            }
            if !is_hard_reject {
                if let Ok(mut guard) = self.resumed_task_ids.lock() {
                    guard.insert(task_id.to_string());
                }
            }
            self.sync_active_tasks_index();
            self.publish_task_updated_inline(&updated);
            if !is_hard_reject {
                self.queue_notify.notify_one();
            }
            return Ok(updated);
        }
        let next_event = crate::g15_tables::parse_task_op_event(sub_op);
        let next_status = crate::tools::parse_task_status_hint(sub_op);
        let is_resume_like = sub_op_class == Some(crate::g15_tables::TaskSubOpClass::ResumeLike);
        let owner_override = args.get("owner").and_then(Value::as_str).map(ToOwned::to_owned);
        let model_override = args.get("model").and_then(Value::as_str).map(ToOwned::to_owned);
        let provider_override = args
            .get("providerId")
            .or_else(|| args.get("provider"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let stamp = now_rfc3339();
        let was_terminal = matches!(
            existing.status,
            TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
        );
        let projected_status = if let Some(ev) = next_event {
            let mut st = existing.status;
            mini_operators::try_apply_task_event(&mut st, ev)
                .map_err(|e| format!("FSM_TRANSITION_REJECTED:{task_id}:{ev:?}:{e}"))?;
            Some(st)
        } else {
            None
        };
        let journal_kind = if sub_op == "reopen"
            || (was_terminal && projected_status == Some(TaskStatus::Queued))
        {
            "task.reopened"
        } else {
            match projected_status {
                Some(TaskStatus::Queued) => "task.queued",
                Some(TaskStatus::Waiting) => "task.waiting",
                Some(TaskStatus::Succeeded) => "task.closed",
                Some(TaskStatus::Stopped) => "task.stopped",
                _ => "task.updated",
            }
        };
        // WAL-before-memory: append lifecycle entry BEFORE mutating snapshot/memory or signaling scheduler.
        self.store
            .append_journal_entry(
                task_id,
                journal_kind,
                BTreeMap::from([
                    ("op".to_string(), json!(sub_op)),
                    ("status".to_string(), json!(projected_status.unwrap_or(existing.status))),
                ]),
            )
            .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:{journal_kind}:{e}"))?;
        if sub_op_class == Some(crate::g15_tables::TaskSubOpClass::Stop) {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("human stop");
            let _signaled = self.scheduler.stop(task_id, reason);
        } else if is_resume_like {
            self.clear_task_from_pause_entries(task_id);
        }
        let mut fsm_err: Option<&'static str> = None;
        let updated = self.cas_update_task_with_retry(task_id, existing.owner_epoch, |t| {
            if let Some(ev) = next_event {
                match mini_operators::try_apply_task_event(&mut t.status, ev) {
                    Ok(st) => {
                        t.stage = match st {
                            TaskStatus::Queued => TaskStage::Dispatching,
                            TaskStatus::Waiting => TaskStage::WaitingUser,
                            TaskStatus::ReadyForReview => TaskStage::ReadyForReview,
                            TaskStatus::Succeeded | TaskStatus::Failed => TaskStage::Closed,
                            TaskStatus::Stopped => {
                                if sub_op == "close" {
                                    TaskStage::Closed
                                } else if t.stage == TaskStage::Closed {
                                    TaskStage::Dispatching
                                } else {
                                    t.stage
                                }
                            }
                            TaskStatus::Blocked => TaskStage::BlockedEscalated,
                            _ => t.stage,
                        };
                    }
                    Err(err) => {
                        fsm_err = Some(err);
                        return;
                    }
                }
            }
            match sub_op_class {
                Some(crate::g15_tables::TaskSubOpClass::Archive) => {
                    t.extra.insert("archived".to_string(), json!(true));
                    t.extra.insert("archivedAt".to_string(), json!(stamp));
                    t.stage = TaskStage::Closed;
                }
                Some(crate::g15_tables::TaskSubOpClass::Unarchive) => {
                    t.extra.remove("archived");
                    t.extra.remove("archivedAt");
                    if t.stage == TaskStage::Closed
                        && !matches!(t.status, TaskStatus::Succeeded | TaskStatus::Failed)
                    {
                        t.stage = TaskStage::Dispatching;
                    }
                }
                Some(crate::g15_tables::TaskSubOpClass::SwitchModel) => {
                    if let Some(ref m) = model_override {
                        t.extra.insert("model".to_string(), json!(m));
                    }
                    if let Some(ref p) = provider_override {
                        t.extra.insert("providerId".to_string(), json!(p));
                        t.extra.insert("provider".to_string(), json!(p));
                    }
                }
                _ => {}
            }
            if let Some(ref owner) = owner_override {
                t.current_owner = owner.clone();
            }
            if let Some(ref adv) = advisory {
                t.extra.insert("lastLifecycleAdvisory".to_string(), adv.clone());
            } else {
                t.extra.remove("lastLifecycleAdvisory");
            }
            t.updated_at = stamp.clone();
        })?;
        if let Some(err) = fsm_err {
            return Err(format!("FSM_TRANSITION_REJECTED:{task_id}:{err}"));
        }
        if is_resume_like || next_status == Some(TaskStatus::Queued) {
            if let Ok(mut guard) = self.resumed_task_ids.lock() {
                guard.insert(task_id.to_string());
            }
        }
        self.sync_active_tasks_index();
        self.publish_task_updated_inline(&updated);
        if matches!(
            next_status,
            Some(TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed)
        ) {
            self.offload_closed_task_best_effort(task_id);
        }
        if next_status == Some(TaskStatus::Succeeded) {
            let settled_children =
                crate::task_lifecycle::settle_ready_for_review_children_on_parent_close(
                    self, task_id,
                );
            if !settled_children.is_empty() {
                self.sync_active_tasks_index();
            }
        }
        if next_status == Some(TaskStatus::Queued) {
            self.queue_notify.notify_one();
        }
        Ok(updated)
    }

    /// Bump `tasks_version` and publish a `task.updated` SSE frame carrying inline `task` + `projection`.
    pub(crate) fn publish_task_updated_inline(&self, task: &TaskSnapshot) {
        let ver = self.bump_tasks_version();
        let snap = self.store.snapshot();
        let all_tasks: Vec<_> = snap.tasks.values().collect();
        let projection = crate::projection::build_ui_projection(&all_tasks, ver);
        if let Err(err) = self.sse.publish(
            "task.updated",
            EventScope::from_project_agent(task.project_id.as_deref(), Some(&task.current_owner)),
            &json!({
                "taskId": task.task_id,
                "status": task.status,
                "stage": task.stage,
                "ownerEpoch": task.owner_epoch,
                "turnCount": task.turn_count,
                "tasksVersion": ver,
                "task": crate::projection::project_task_for_ui(task),
                "projection": projection,
            }),
        ) {
            log_warn("publish task.updated inline sse", err);
        }
    }

    /// Steer/wake helper used by `swarm.send` and `task_lifecycle::handoff_completed_child_to_parent`.
    pub(crate) fn send_task_message_inner(
        &self,
        target_task_id: &str,
        message: &str,
        steer: bool,
        sender_agent_key: Option<&str>,
        auto_post_board: bool,
    ) -> Result<Value, String> {
        let existing = self
            .ensure_task_loaded(target_task_id)?
            .ok_or_else(|| format!("task not found: {target_task_id}"))?;
        let signaled = if steer {
            self.scheduler.steer(target_task_id, message)
        } else {
            false
        };
        let mut steer_data = BTreeMap::from([("message".to_string(), json!(message))]);
        if sender_agent_key.is_some_and(|k| k.eq_ignore_ascii_case("human")) {
            steer_data.insert("isHumanOrigin".to_string(), json!(true));
        }
        let entry = self.append_task_journal(target_task_id, "task.steered", steer_data)?;
        let mut woke = false;
        let is_active = self.scheduler.is_active(target_task_id);
        let is_archived = crate::projection::is_task_archived(&existing);
        let no_human_gate = existing.pending_ask.is_none() && existing.pending_approval.is_none();
        let wake_kind = if !is_active && !is_archived && no_human_gate {
            if matches!(
                existing.status,
                TaskStatus::Waiting
                    | TaskStatus::Created
                    | TaskStatus::ReadyForReview
                    | TaskStatus::Blocked
            ) {
                Some(("task.queued", "swarm.send_wake"))
            } else if existing.status == TaskStatus::Succeeded && steer {
                Some(("task.reopened", "swarm.send_reopen"))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((ev_kind, ev_reason)) = wake_kind {
            let msg_owned = message.to_string();
            let ev = if matches!(
                existing.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            ) {
                TaskEvent::Reopen
            } else {
                TaskEvent::Resume
            };
            let updated = self.try_transition_task_cas_durable(
                target_task_id,
                existing.owner_epoch,
                ev,
                ev_kind,
                BTreeMap::from([("reason".to_string(), json!(ev_reason))]),
                |t| {
                    t.stage = TaskStage::Dispatching;
                    t.last_error = None;
                    if t.directive.trim().is_empty() && !msg_owned.trim().is_empty() {
                        t.directive = msg_owned.clone();
                    }
                },
            )?;
            self.sync_active_tasks_index();
            self.publish_task_updated_inline(&updated);
            self.queue_notify.notify_one();
            woke = true;
        } else if existing.status == TaskStatus::Queued && !is_archived {
            self.queue_notify.notify_one();
            woke = true;
        }
        if auto_post_board {
            let msg_excerpt: String = message.chars().take(160).collect();
            let author_key = sender_agent_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("system");
            crate::board_ticket::auto_post_board_event_best_effort(
                self,
                crate::board_ticket::BoardLifecycleEvent {
                    project_id: existing.project_id.as_deref().unwrap_or("global"),
                    root_task_id: existing.parent_task_id.as_deref().unwrap_or(target_task_id),
                    from_task_id: Some(target_task_id),
                    author_key,
                    target_key: &existing.current_owner,
                    lifecycle_event: if steer { "send_steer" } else { "send_note" },
                    summary: &msg_excerpt,
                },
            );
        }
        Ok(json!({
            "taskId": target_task_id,
            "signaled": signaled,
            "woke": woke,
            "journal": entry,
        }))
    }
}

