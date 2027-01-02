//! `impl ToolRuntimeHooks for MiniRuntime` extracted from `runtime.rs`.
//! Fixes Bugs 1, 2, 4, 5, and 8a from the `mini-0.1.7` forensic runtime soak:
//! - Bug 1: `deliver_user_reply` targets real `sessionId` (default `"main"`) + `chat.message` SSE
//! - Bug 2: `task_op` never sets `Running` directly, lazily loads cold tasks, wakes `queue_notify`
//! - Bug 4: `send_task_message` wakes non-active `Waiting`/`Created`/`ReadyForReview`/`Queued` tasks
//! - Bug 5: `stop_task` lazily loads cold tasks & retries CAS once on concurrent epoch bump
//! - Bug 8a: `spawn_child_task_with_meta` rejects empty directive, persists full metadata, wakes pump

use crate::runtime::MiniRuntime;
use crate::tools::{build_bug_record, SpawnChildRequest, ToolRuntimeHooks};
use crate::util::{log_warn, now_rfc3339};
use mini_config::{
    BugStatus, CheckpointData, EventScope, PendingAsk, TaskCategory, TaskKind, TaskSnapshot,
    TaskStage, TaskStatus,
};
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
        if matches!(sub_op, "approve" | "reject" | "answer" | "resolve_approval") {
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
            let is_hard_reject = matches!(decision.as_str(), "reject" | "deny" | "stop" | "cancel")
                && (existing.pending_ask.is_none()
                    || note.is_none()
                    || note_lower.contains("终止")
                    || note_lower.contains("stop")
                    || note_lower.contains("cancel"));
            let stamp = now_rfc3339();
            if is_hard_reject {
                let _signaled = self.scheduler.stop(task_id, note.as_deref().unwrap_or("rejected"));
            } else {
                self.clear_task_from_pause_entries(task_id);
            }
            let updated = self.cas_update_task_with_retry(task_id, existing.owner_epoch, |t| {
                t.pending_ask = None;
                t.pending_approval = None;
                t.extra.insert("lastHumanDecision".to_string(), json!(decision));
                if let Some(ref n) = note {
                    t.extra.insert("lastHumanNote".to_string(), json!(n));
                }
                if is_hard_reject {
                    t.status = TaskStatus::Stopped;
                    t.stage = TaskStage::Closed;
                } else {
                    t.status = TaskStatus::Queued;
                    t.stage = TaskStage::Dispatching;
                }
                t.updated_at = stamp.clone();
            })?;
            if is_hard_reject {
                if let Err(err) = self.store.append_journal_entry(
                    task_id,
                    "task.stopped",
                    BTreeMap::from([
                        ("op".to_string(), json!(sub_op)),
                        ("decision".to_string(), json!(decision)),
                        ("actor".to_string(), json!(actor)),
                        ("reason".to_string(), json!(note.unwrap_or_else(|| "rejected by human".to_string()))),
                    ]),
                ) {
                    log_warn("append approval task.stopped journal", err);
                }
            } else {
                let input_text = match note {
                    Some(ref n) => format!("[Human {decision}] {n}"),
                    None => format!("[Human {decision}] Proceed."),
                };
                if let Err(err) = self.store.append_journal_entry(
                    task_id,
                    "task.input",
                    BTreeMap::from([
                        ("source".to_string(), json!("answer")),
                        ("isHumanOrigin".to_string(), json!(true)),
                        ("decision".to_string(), json!(decision)),
                        ("actor".to_string(), json!(actor)),
                        ("text".to_string(), json!(input_text)),
                    ]),
                ) {
                    log_warn("append approval task.input journal", err);
                }
                if let Err(err) = self.store.append_journal_entry(
                    task_id,
                    "task.queued",
                    BTreeMap::from([
                        ("reason".to_string(), json!("human_approval")),
                        ("op".to_string(), json!(sub_op)),
                        ("decision".to_string(), json!(decision)),
                    ]),
                ) {
                    log_warn("append approval task.queued journal", err);
                }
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
        let next_status = crate::tools::parse_task_status_hint(sub_op);
        let is_resume_like = matches!(sub_op, "resume" | "reopen" | "enqueue" | "start" | "dispatch");
        if sub_op == "stop" {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("human stop");
            let _signaled = self.scheduler.stop(task_id, reason);
        } else if is_resume_like {
            self.clear_task_from_pause_entries(task_id);
        }
        let owner_override = args.get("owner").and_then(Value::as_str).map(ToOwned::to_owned);
        let model_override = args.get("model").and_then(Value::as_str).map(ToOwned::to_owned);
        let provider_override = args
            .get("providerId")
            .or_else(|| args.get("provider"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let stamp = now_rfc3339();
        let updated = self.cas_update_task_with_retry(task_id, existing.owner_epoch, |t| {
            if sub_op == "archive" {
                t.extra.insert("archived".to_string(), json!(true));
                t.extra.insert("archivedAt".to_string(), json!(stamp));
                t.stage = TaskStage::Closed;
            } else if sub_op == "unarchive" {
                t.extra.remove("archived");
                t.extra.remove("archivedAt");
                if t.stage == TaskStage::Closed
                    && !matches!(t.status, TaskStatus::Succeeded | TaskStatus::Failed)
                {
                    t.stage = TaskStage::Dispatching;
                }
            } else if sub_op == "switch_model" {
                if let Some(ref m) = model_override {
                    t.extra.insert("model".to_string(), json!(m));
                }
                if let Some(ref p) = provider_override {
                    t.extra.insert("providerId".to_string(), json!(p));
                    t.extra.insert("provider".to_string(), json!(p));
                }
            }
            if let Some(st) = next_status {
                t.status = st;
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
            if let Some(ref owner) = owner_override {
                t.current_owner = owner.clone();
            }
            t.updated_at = stamp.clone();
        })?;
        let was_terminal = matches!(
            existing.status,
            TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
        );
        let journal_kind = if sub_op == "reopen"
            || (was_terminal && next_status == Some(TaskStatus::Queued))
        {
            "task.reopened"
        } else {
            match next_status {
                Some(TaskStatus::Queued) => "task.queued",
                Some(TaskStatus::Waiting) => "task.waiting",
                Some(TaskStatus::Succeeded) => "task.closed",
                Some(TaskStatus::Stopped) => "task.stopped",
                _ => "task.updated",
            }
        };
        if let Err(err) = self.store.append_journal_entry(
            task_id,
            journal_kind,
            BTreeMap::from([
                ("op".to_string(), json!(sub_op)),
                ("status".to_string(), json!(updated.status)),
            ]),
        ) {
            log_warn(&format!("append {journal_kind} journal"), err);
        }
        if is_resume_like || next_status == Some(TaskStatus::Queued) {
            if let Ok(mut guard) = self.resumed_task_ids.lock() {
                guard.insert(task_id.to_string());
            }
        }
        self.sync_active_tasks_index();
        self.publish_task_updated_inline(&updated);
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

    /// Record `task.handoff` on a completed child task and steer/wake its parent task.
    pub(crate) fn handoff_completed_child_to_parent(
        &self,
        child: &TaskSnapshot,
        outcome: &str,
        summary: &str,
    ) {
        let Some(parent_id) = child
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != child.task_id)
        else {
            return;
        };
        let short_summary = crate::turn_telemetry::truncate_chars(summary.trim(), 2_000);
        if let Err(err) = self.store.append_journal_entry(
            &child.task_id,
            "task.handoff",
            BTreeMap::from([
                ("fromTaskId".to_string(), json!(child.task_id)),
                ("toTaskId".to_string(), json!(parent_id)),
                ("outcome".to_string(), json!(outcome)),
                ("title".to_string(), json!(child.title)),
                ("summary".to_string(), json!(short_summary)),
            ]),
        ) {
            log_warn(&format!("append task.handoff for {}", child.task_id), err);
        }
        let handoff_msg = format!(
            "[Child Task Handoff] taskId={} title=\"{}\" outcome={}\n{}",
            child.task_id, child.title, outcome, short_summary
        );
        if let Err(err) = self.send_task_message(parent_id, &handoff_msg, true) {
            log_warn(
                &format!("handoff child {} -> parent {parent_id}", child.task_id),
                err,
            );
        }
    }
}

impl ToolRuntimeHooks for MiniRuntime {
    fn spawn_child_task(
        &self,
        parent_task_id: &str,
        title: String,
        directive: String,
        project_id: Option<String>,
        owner: Option<String>,
    ) -> Result<Value, String> {
        self.spawn_child_task_with_meta(SpawnChildRequest {
            parent_task_id: parent_task_id.to_string(),
            title,
            directive,
            project_id,
            owner,
            subagent_role: None,
            task_kind: None,
            bug_ids: Vec::new(),
            workspace_cwd: None,
            session_id: None,
        })
    }

    fn spawn_child_task_with_meta(&self, req: SpawnChildRequest) -> Result<Value, String> {
        if req.directive.trim().is_empty() {
            return Err("swarm.spawn requires a non-empty `directive`".to_string());
        }
        let ts = now_rfc3339();
        let task_id = format!("task-{}", uuid::Uuid::new_v4().simple());
        let owner_key = req
            .owner
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                req.project_id
                    .as_deref()
                    .map(|p| format!("{p}:explicit"))
                    .unwrap_or_else(|| "global:ceo".to_string())
            });
        let mut extra = BTreeMap::new();
        extra.insert("agentKey".to_string(), json!(owner_key));
        let leader_key = self
            .store
            .snapshot()
            .tasks
            .get(&req.parent_task_id)
            .and_then(|p| {
                let owner = p.current_owner.trim();
                (!owner.is_empty()).then(|| owner.to_string()).or_else(|| {
                    p.extra.get("agentKey").and_then(Value::as_str)
                        .map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
                })
            })
            .unwrap_or_else(|| {
                req.project_id.as_deref().filter(|p| !p.trim().is_empty() && *p != "global")
                    .map(|p| format!("{p}:explicit"))
                    .unwrap_or_else(|| "global:ceo".to_string())
            });
        extra.insert("leaderAgentKey".to_string(), json!(leader_key));
        if let Some(ref role) = req.subagent_role.filter(|s| !s.trim().is_empty()) {
            extra.insert("subagentRole".to_string(), json!(role));
        }
        if let Some(ref kind) = req.task_kind.filter(|s| !s.trim().is_empty()) {
            extra.insert("taskKind".to_string(), json!(kind));
        }
        let inherited_cwd = req
            .workspace_cwd
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.store
                    .snapshot()
                    .tasks
                    .get(&req.parent_task_id)
                    .and_then(|p| p.extra.get("workspaceCwd"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(ToOwned::to_owned)
            });
        if let Some(ref cwd) = inherited_cwd {
            extra.insert("workspaceCwd".to_string(), json!(cwd));
        }
        if let Some(ref sid) = req.session_id.filter(|s| !s.trim().is_empty()) {
            extra.insert("sessionId".to_string(), json!(sid));
        }
        let task = TaskSnapshot {
            task_id: task_id.clone(),
            title: req.title,
            directive: req.directive,
            project_id: req.project_id,
            parent_task_id: Some(req.parent_task_id),
            ticket_id: None,
            bug_ids: req.bug_ids,
            status: TaskStatus::Queued,
            stage: TaskStage::Dispatching,
            category: TaskCategory::Standard,
            kind: TaskKind::Work,
            current_owner: owner_key,
            creator_id: "agent".to_string(),
            owner_epoch: 1,
            turn_count: 0,
            crash_count: 0,
            retry_count: 0,
            quarantined: false,
            pending_ask: None,
            pending_approval: None,
            last_error: None,
            checkpoints: Vec::new(),
            review_receipts: Vec::new(),
            created_at: ts.clone(),
            updated_at: ts,
            extra,
        };
        self.store.save_task(&task).map_err(|e| e.to_string())?;
        let mut created_data = BTreeMap::from([
            ("title".to_string(), json!(task.title)),
            ("directive".to_string(), json!(task.directive)),
            ("status".to_string(), json!(task.status)),
            ("stage".to_string(), json!(task.stage)),
            ("currentOwner".to_string(), json!(task.current_owner)),
            ("ownerEpoch".to_string(), json!(task.owner_epoch)),
        ]);
        if let Some(ref pid) = task.project_id {
            created_data.insert("projectId".to_string(), json!(pid));
        }
        if let Some(ref parent) = task.parent_task_id {
            created_data.insert("parentTaskId".to_string(), json!(parent));
        }
        if let Some(ref cwd) = inherited_cwd {
            created_data.insert("workspaceCwd".to_string(), json!(cwd));
        }
        if let Err(err) = self.store.append_journal_entry(&task_id, "task.created", created_data) {
            log_warn("append task.created journal", err);
        }
        if let Err(err) = self.store.append_journal_entry(
            &task_id,
            "task.queued",
            BTreeMap::from([("reason".to_string(), json!("swarm.spawn"))]),
        ) {
            log_warn("append task.queued journal", err);
        }
        self.sync_active_tasks_index();
        self.publish_task_updated_inline(&task);
        self.queue_notify.notify_one();
        Ok(json!({ "task": task }))
    }

    fn send_task_message(
        &self,
        target_task_id: &str,
        message: &str,
        steer: bool,
    ) -> Result<Value, String> {
        let existing = self
            .ensure_task_loaded(target_task_id)?
            .ok_or_else(|| format!("task not found: {target_task_id}"))?;
        let signaled = if steer {
            self.scheduler.steer(target_task_id, message)
        } else {
            false
        };
        let entry = self.append_task_journal(
            target_task_id,
            "task.steered",
            BTreeMap::from([("message".to_string(), json!(message))]),
        )?;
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
            let updated = self.cas_update_task_with_retry(
                target_task_id,
                existing.owner_epoch,
                |t| {
                    t.status = TaskStatus::Queued;
                    t.stage = TaskStage::Dispatching;
                    t.last_error = None;
                    if t.directive.trim().is_empty() && !msg_owned.trim().is_empty() {
                        t.directive = msg_owned.clone();
                    }
                },
            )?;
            if let Err(err) = self.store.append_journal_entry(
                target_task_id,
                ev_kind,
                BTreeMap::from([("reason".to_string(), json!(ev_reason))]),
            ) {
                log_warn(&format!("append swarm.send {ev_kind}"), err);
            }
            self.sync_active_tasks_index();
            self.publish_task_updated_inline(&updated);
            self.queue_notify.notify_one();
            woke = true;
        } else if existing.status == TaskStatus::Queued && !is_archived {
            self.queue_notify.notify_one();
            woke = true;
        }
        Ok(json!({
            "taskId": target_task_id,
            "signaled": signaled,
            "woke": woke,
            "journal": entry,
        }))
    }

    fn stop_task(&self, target_task_id: &str, reason: &str) -> Result<Value, String> {
        let signaled = self.scheduler.stop(target_task_id, reason);
        let existing = self
            .ensure_task_loaded(target_task_id)?
            .ok_or_else(|| format!("task not found: {target_task_id}"))?;
        let updated = self.cas_update_task_with_retry(target_task_id, existing.owner_epoch, |t| {
            t.status = TaskStatus::Stopped;
            t.stage = TaskStage::Closed;
        })?;
        if let Err(err) = self.store.append_journal_entry(
            target_task_id,
            "task.stopped",
            BTreeMap::from([("reason".to_string(), json!(reason))]),
        ) {
            log_warn("append task.stopped journal", err);
        }
        self.sync_active_tasks_index();
        self.publish_task_updated_inline(&updated);
        Ok(json!({ "taskId": target_task_id, "signaled": signaled, "status": updated.status }))
    }

    fn query_children(&self, parent_task_id: &str) -> Value {
        let children: Vec<_> = self
            .store
            .snapshot()
            .tasks
            .values()
            .filter(|t| t.parent_task_id.as_deref() == Some(parent_task_id))
            .cloned()
            .collect();
        json!({ "parentTaskId": parent_task_id, "children": children })
    }

    fn task_op(&self, task_id: &str, op: &str, args: &Value) -> Result<Value, String> {
        if op == "inspect_stall" {
            return Ok(self.scheduler.inspect_stall(task_id));
        }
        let updated = self.apply_task_op(task_id, op, args)?;
        Ok(json!({ "task": updated }))
    }

    fn persist_pending_ask(&self, task_id: &str, ask: PendingAsk) -> Result<Value, String> {
        let existing = self.ensure_task_loaded(task_id)?;
        if let Some(t) = existing {
            let updated = self.cas_update_task_with_retry(task_id, t.owner_epoch, |task| {
                task.status = TaskStatus::Waiting;
                task.stage = TaskStage::WaitingUser;
                task.pending_ask = Some(ask.clone());
            })?;
            if let Err(err) = self.store.append_journal_entry(
                task_id,
                "task.waiting",
                BTreeMap::from([
                    ("reason".to_string(), json!("ask.user")),
                    ("pendingAsk".to_string(), serde_json::to_value(&ask).unwrap_or(Value::Null)),
                ]),
            ) {
                log_warn("append ask.user task.waiting journal", err);
            }
            if let Err(err) = self.sse.publish(
                "task.waiting_user",
                EventScope::from_project_agent(
                    updated.project_id.as_deref(),
                    Some(&updated.current_owner),
                ),
                &json!({ "taskId": task_id, "question": ask.question }),
            ) {
                log_warn("publish task.waiting_user", err);
            }
            self.sync_active_tasks_index();
            self.publish_task_updated_inline(&updated);
            Ok(json!({ "requiresHuman": true, "taskId": task_id, "pendingAsk": ask }))
        } else {
            Ok(json!({ "requiresHuman": true, "taskId": task_id, "pendingAsk": ask }))
        }
    }

    fn deliver_user_reply(
        &self,
        task_id: &str,
        agent_key: &str,
        text: &str,
        present: bool,
        title: Option<&str>,
    ) -> Result<Value, String> {
        let session_id = crate::projection::canonical_chat_session_id(
            self.store
                .snapshot()
                .tasks
                .get(task_id)
                .and_then(|t| t.extra.get("sessionId").and_then(Value::as_str)),
        );
        if let Err(err) = self.store.append_chat_message_envelope(
            agent_key,
            &session_id,
            "assistant",
            text,
            Some(task_id),
        ) {
            log_warn("append assistant chat message envelope", err);
        }
        let scope = EventScope::from_project_agent(None, Some(agent_key));
        if let Err(err) = self.sse.publish(
            "chat.message",
            scope.clone(),
            &json!({
                "agentKey": agent_key,
                "sessionId": session_id,
                "taskId": task_id,
                "role": "assistant",
                "content": text,
                "present": present,
                "title": title,
            }),
        ) {
            log_warn("publish chat.message sse", err);
        }
        if let Err(err) = self.sse.publish(
            if present { "user.present" } else { "user.reply" },
            scope,
            &json!({ "taskId": task_id, "sessionId": session_id, "text": text, "title": title }),
        ) {
            log_warn("publish user reply sse", err);
        }
        Ok(json!({
            "delivered": true,
            "sessionId": session_id,
            "present": present,
            "title": title,
            "text": text,
        }))
    }

    fn save_checkpoint(&self, task_id: &str, cp: CheckpointData) -> Result<Value, String> {
        self.store
            .save_checkpoint(task_id, &cp)
            .map_err(|e| e.to_string())?;
        crate::context_assembly::record_saved_checkpoint_journal(self, task_id, &cp);
        Ok(json!({ "saved": true, "checkpoint": cp }))
    }

    fn list_checkpoints(&self, task_id: &str) -> Value {
        let cps = self.store.list_checkpoints(task_id).unwrap_or_default();
        json!({ "taskId": task_id, "checkpoints": cps })
    }

    fn ledger_op(&self, op: &str, args: &Value) -> Result<Value, String> {
        match op {
            "bug.list" => Ok(json!({ "bugs": self.store.snapshot().bugs.values().cloned().collect::<Vec<_>>() })),
            "bug.create" => {
                let id = args
                    .get("bugId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("BUG-{}", uuid::Uuid::new_v4().simple()));
                let saved = self.append_bug(build_bug_record(id, args))?;
                Ok(json!({ "bug": saved }))
            }
            "bug.update" => {
                let id = args.get("bugId").and_then(Value::as_str).ok_or("missing `bugId`")?;
                let mut bug = self
                    .store
                    .snapshot()
                    .bugs
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| build_bug_record(id.to_string(), args));
                if args.get("status").and_then(Value::as_str) == Some("resolved") {
                    bug.status = BugStatus::Resolved;
                }
                if args.get("status").and_then(Value::as_str) == Some("closed") {
                    bug.status = BugStatus::Closed;
                }
                bug.updated_at = now_rfc3339();
                Ok(json!({ "bug": self.append_bug(bug)? }))
            }
            "memory.list" => Ok(json!({ "memories": self.store.snapshot().memory.values().cloned().collect::<Vec<_>>() })),
            "workspace.list" => Ok(json!({ "workspaces": self.store.snapshot().workspaces.values().cloned().collect::<Vec<_>>() })),
            "design.list" => Ok(json!({ "designs": self.store.snapshot().designs.values().cloned().collect::<Vec<_>>() })),
            "board.list" => {
                let scope = args.get("projectId").and_then(Value::as_str).unwrap_or("global");
                let msgs = self.store.read_scoped_board(scope).map_err(|e| e.to_string())?;
                Ok(json!({ "scope": scope, "messages": msgs }))
            }
            "board.post" => {
                let project_id = args.get("projectId").and_then(Value::as_str).unwrap_or("global");
                let raw_scope = args.get("scope").and_then(Value::as_str).unwrap_or("project");
                let entry = mini_config::BoardEntry {
                    root_task_id: args.get("rootTaskId").and_then(Value::as_str).unwrap_or(project_id).to_string(),
                    author_agent_key: args.get("author").and_then(Value::as_str).unwrap_or("worker").to_string(),
                    kind: args.get("kind").and_then(Value::as_str).unwrap_or("post").to_string(),
                    body: args.get("body").and_then(Value::as_str).unwrap_or("").to_string(),
                    ..mini_config::BoardEntry::default()
                };
                let (saved, woken) = crate::board_ticket::post_scoped_board_message(self, raw_scope, project_id, entry)?;
                Ok(json!({ "entry": saved, "woken": woken }))
            }
            "ticket.list" => {
                let items = self.store.list_tickets().map_err(|e| e.to_string())?;
                Ok(json!({ "tickets": items }))
            }
            "ticket.get" => {
                let id = args.get("ticketId").and_then(Value::as_str).ok_or("missing `ticketId`")?;
                let item = self.store.get_ticket(id).map_err(|e| e.to_string())?;
                Ok(json!({ "ticket": item }))
            }
            "ticket.op" => {
                let id = args.get("ticketId").and_then(Value::as_str).ok_or("missing `ticketId`")?;
                let sub = args.get("ticketOp").and_then(Value::as_str).unwrap_or("ticket.update");
                crate::board_ticket::apply_ticket_op(self, id, sub, args)
            }
            op @ ("ticket.create" | "ticket_create" | "ticket.update" | "ticket_update" | "ticket.resolve" | "ticket.reject" | "ticket.close" | "ticket.reopen" | "ticket.triage" | "ticket.start" | "ticket.audit") => {
                let is_create = matches!(op, "ticket.create" | "ticket_create");
                let id = args
                    .get("ticketId")
                    .or_else(|| args.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string)
                    .or_else(|| is_create.then(|| format!("tkt-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])))
                    .ok_or("missing `ticketId`")?;
                let normalized = match op {
                    "ticket.create" | "ticket_create" | "ticket_update" => "ticket.update",
                    other => other,
                };
                crate::board_ticket::apply_ticket_op(self, &id, normalized, args)
            }
            "bug.dispatch_ticket" => {
                let id = args.get("bugId").and_then(Value::as_str).ok_or("missing `bugId`")?;
                crate::board_ticket::dispatch_bug_to_ticket(self, id, args)
            }
            other => Err(format!("unsupported ledger.op `{other}`")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;
    use crate::util::now_ms;
    use mini_config::SseReplayOutcome;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    async fn test_rt(tag: &str) -> (Arc<MiniRuntime>, PathBuf) {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-skeleton-hooks-{tag}-{}", now_ms()));
        if dir.exists() {
            if let Err(e) = fs::remove_dir_all(&dir) {
                panic!("cleanup old test dir failed: {e}");
            }
        }
        fs::create_dir_all(&dir).expect("create test dir");
        let mut cfg = MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = ProviderMode::FakeEcho;
        cfg.auto_load_plugins = false;
        cfg.watch_declarative = false;
        let rt = MiniRuntime::boot(cfg).await.expect("boot rt");
        (rt, dir)
    }

    #[tokio::test]
    async fn deliver_user_reply_uses_main_session_and_emits_chat_message_sse() {
        let (rt, dir) = test_rt("reply").await;
        let task = rt
            .create_task("Reply".into(), "hi".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create task");
        let res = rt
            .deliver_user_reply(&task.task_id, "p1:explicit", "Hello user!", false, None)
            .expect("deliver reply");
        assert_eq!(res["sessionId"], "main");
        let chat_path = rt
            .store
            .chat_history_path("p1:explicit", "main")
            .expect("chat history path");
        let raw = fs::read_to_string(&chat_path).expect("read main chat jsonl");
        let line = raw.lines().last().expect("chat line");
        let env: Value = serde_json::from_str(line).expect("parse envelope");
        assert_eq!(env["kind"], "chat.message");
        assert_eq!(env["data"]["role"], "assistant");
        assert_eq!(env["data"]["content"], "Hello user!");
        assert_eq!(env["data"]["taskId"], task.task_id);
        let bad_path = rt
            .store
            .chat_history_path("p1:explicit", &task.task_id)
            .expect("bad path");
        assert!(!bad_path.exists(), "must never write chat under task_id as sessionId");

        let frames = match rt.sse.replay_since(0) {
            SseReplayOutcome::Replay { frames, .. } => frames,
            SseReplayOutcome::Gap(g) => panic!("unexpected gap: {g:?}"),
        };
        let saw_chat = frames.iter().any(|f| {
            serde_json::from_slice::<Value>(&f.json_bytes)
                .ok()
                .is_some_and(|v| v["kind"] == "chat.message" && v["data"]["content"] == "Hello user!")
        });
        assert!(saw_chat, "expected chat.message SSE frame");
        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn task_op_start_queues_instead_of_zombie_running() {
        let (rt, dir) = test_rt("task-op").await;
        let task = rt
            .create_task("Op".into(), "go".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create task");
        let out = rt
            .task_op(&task.task_id, "start", &json!({}))
            .expect("task_op start");
        assert_eq!(out["task"]["status"], "queued");
        assert_ne!(out["task"]["status"], "running");
        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn swarm_send_wakes_waiting_task_without_pending_ask() {
        let (rt, dir) = test_rt("send-wake").await;
        let task = rt
            .create_task("Waiter".into(), "wait".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create task");
        rt.store
            .cas_update_task(&task.task_id, task.owner_epoch, |t| {
                t.status = TaskStatus::Waiting;
                t.stage = TaskStage::WaitingUser;
                t.pending_ask = None;
            })
            .expect("set waiting");
        let out = rt
            .send_task_message(&task.task_id, "resume now", true)
            .expect("send message");
        assert_eq!(out["woke"], true);
        let refreshed = rt.store.snapshot().tasks.get(&task.task_id).cloned().expect("task");
        assert_eq!(refreshed.status, TaskStatus::Queued);
        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn swarm_stop_handles_cold_task_rebuilt_from_journal_epoch_2() {
        let (rt, dir) = test_rt("stop-cold").await;
        let tid = "task-cold-epoch2";
        rt.store
            .append_journal_entry(
                tid,
                "task.snapshot",
                BTreeMap::from([
                    ("title".to_string(), json!("Cold Task")),
                    ("directive".to_string(), json!("run")),
                    ("status".to_string(), json!("running")),
                    ("ownerEpoch".to_string(), json!(2)),
                    ("currentOwner".to_string(), json!("p1:worker")),
                    ("projectId".to_string(), json!("p1")),
                ]),
            )
            .expect("seed cold journal");
        assert!(!rt.store.snapshot().tasks.contains_key(tid));
        let stopped = rt.stop_task(tid, "user stop").expect("stop cold task");
        assert_eq!(stopped["status"], "stopped");
        let after = rt.store.snapshot().tasks.get(tid).cloned().expect("rebuilt task");
        assert_eq!(after.status, TaskStatus::Stopped);
        assert_eq!(after.stage, TaskStage::Closed);
        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn swarm_spawn_rejects_empty_directive_and_persists_full_metadata() {
        let (rt, dir) = test_rt("spawn-meta").await;
        let parent = rt
            .create_task("Parent".into(), "plan".into(), Some("p1".into()), Some("p1:explicit".into()))
            .expect("create parent");
        let err = rt
            .spawn_child_task_with_meta(SpawnChildRequest {
                parent_task_id: parent.task_id.clone(),
                title: "Empty".into(),
                directive: "   ".into(),
                project_id: Some("p1".into()),
                owner: None,
                subagent_role: None,
                task_kind: None,
                bug_ids: Vec::new(),
                workspace_cwd: None,
                session_id: None,
            })
            .expect_err("empty directive must fail");
        assert!(err.contains("directive"));

        let out = rt
            .spawn_child_task_with_meta(SpawnChildRequest {
                parent_task_id: parent.task_id.clone(),
                title: "Fix Bug".into(),
                directive: "Apply patch".into(),
                project_id: Some("p1".into()),
                owner: Some("p1:worker".into()),
                subagent_role: Some("worker".into()),
                task_kind: Some("bugfix".into()),
                bug_ids: vec!["BUG-1".into(), "BUG-2".into()],
                workspace_cwd: Some("/Volumes/extension/code/demo".into()),
                session_id: Some("sess-42".into()),
            })
            .expect("spawn child");
        let t = &out["task"];
        assert_eq!(t["status"], "queued");
        assert_eq!(t["currentOwner"], "p1:worker");
        assert_eq!(t["bugIds"], json!(["BUG-1", "BUG-2"]));
        assert_eq!(t["taskKind"], "bugfix");
        assert_eq!(t["agentKey"], "p1:worker");
        assert_eq!(t["subagentRole"], "worker");
        assert_eq!(t["workspaceCwd"], "/Volumes/extension/code/demo");
        assert_eq!(t["sessionId"], "sess-42");
        if let Err(e) = fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }
}
