//! `impl ToolRuntimeHooks for MiniRuntime` extracted from `runtime.rs`.
//! Fixes Bugs 1, 2, 4, 5, and 8a from the `mini-0.1.7` forensic runtime soak:
//! - Bug 1: `deliver_user_reply` targets real `sessionId` (default `"main"`) + `chat.message` SSE
//! - Bug 2: `task_op` never sets `Running` directly, lazily loads cold tasks, wakes `queue_notify`
//! - Bug 4: `send_task_message` wakes non-active `Waiting`/`Created`/`ReadyForReview`/`Queued` tasks
//! - Bug 5: `stop_task` lazily loads cold tasks & retries CAS once on concurrent epoch bump
//! - Bug 8a: `spawn_child_task_with_meta` rejects empty directive, persists full metadata, wakes pump

use crate::runtime::MiniRuntime;
use crate::tools::{SpawnChildRequest, ToolRuntimeHooks};
use crate::util::{log_warn, now_rfc3339};
use mini_config::{
    CheckpointData, EventScope, PendingAsk, TaskCategory, TaskEvent, TaskKind, TaskSnapshot,
    TaskStage, TaskStatus,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn has_inflight_child_tasks(rt: &MiniRuntime, parent_task_id: &str) -> bool {
    rt.store.snapshot().tasks.values().any(|t| {
        t.parent_task_id.as_deref() == Some(parent_task_id)
            && !crate::projection::is_task_archived(t)
            && crate::task_lifecycle::child_lifecycle_policy(t.status)
                .is_some_and(|r| r.is_inflight_child)
    })
}

fn verify_agent_task_control(
    rt: &MiniRuntime,
    caller_task_id: &str,
    caller_agent_key: &str,
    target: &TaskSnapshot,
) -> Result<(), String> {
    if target.task_id == caller_task_id || target.current_owner == caller_agent_key {
        return Ok(());
    }
    let caller_norm = caller_agent_key.trim();
    if crate::g15_tables::is_leader_agent_key(caller_norm) {
        if caller_norm == "global:ceo" {
            return Ok(());
        }
        if let (Some(prefix), Some(target_proj)) = (
            caller_norm.split(':').next(),
            target.project_id.as_deref(),
        ) {
            if prefix == target_proj {
                return Ok(());
            }
        }
    }
    let snap = rt.store.snapshot();
    let mut cur = target.parent_task_id.as_deref();
    let mut hops = 0usize;
    while let Some(pid) = cur {
        if pid == caller_task_id {
            return Ok(());
        }
        hops += 1;
        if hops >= 32 {
            break;
        }
        cur = snap
            .tasks
            .get(pid)
            .and_then(|t| t.parent_task_id.as_deref());
    }
    Err(format!(
        "TASK_OP_FORBIDDEN_NOT_OWNER_OR_LEADER:caller={caller_agent_key},target={}",
        target.task_id
    ))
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
            verify_target_task_id: None,
            assigned_verifier: None,
            workspace_mode: None,
        })
    }

    fn spawn_child_task_with_meta(&self, req: SpawnChildRequest) -> Result<Value, String> {
        if req.directive.trim().is_empty() {
            return Err("swarm.spawn requires a non-empty `directive`".to_string());
        }
        let ts = now_rfc3339();
        let task_id = format!("task-{}", uuid::Uuid::new_v4().simple());
        let pre_snap = self.store.snapshot();
        let parent_snap = pre_snap.tasks.get(&req.parent_task_id);
        let owner_key = req.owner.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
            req.project_id.as_deref().map(|p| format!("{p}:explicit")).unwrap_or_else(|| "global:ceo".to_string())
        });
        let mut extra = BTreeMap::new();
        extra.insert("agentKey".to_string(), json!(owner_key));
        let leader_key = parent_snap
            .and_then(|p| {
                let owner = p.current_owner.trim();
                (!owner.is_empty()).then(|| owner.to_string()).or_else(|| {
                    p.extra.get("agentKey").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
                })
            })
            .unwrap_or_else(|| {
                req.project_id.as_deref().filter(|p| !p.trim().is_empty() && *p != "global")
                    .map(|p| format!("{p}:explicit")).unwrap_or_else(|| "global:ceo".to_string())
            });
        extra.insert("leaderAgentKey".to_string(), json!(leader_key));
        for (k, v) in [
            ("subagentRole", req.subagent_role.as_deref()),
            ("taskKind", req.task_kind.as_deref()),
            ("sessionId", req.session_id.as_deref()),
            ("verifyTargetTaskId", req.verify_target_task_id.as_deref()),
            ("assignedVerifier", req.assigned_verifier.as_deref()),
            ("workspaceMode", req.workspace_mode.as_deref()),
        ] {
            if let Some(s) = v.map(str::trim).filter(|s| !s.is_empty()) {
                extra.insert(k.to_string(), json!(s));
            }
        }
        let inherited_cwd = req.workspace_cwd.filter(|s| !s.trim().is_empty()).or_else(|| {
            parent_snap.and_then(|p| p.extra.get("workspaceCwd")).and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty()).map(ToOwned::to_owned)
        });
        if let Some(ref cwd) = inherited_cwd {
            extra.insert("workspaceCwd".to_string(), json!(cwd));
        }
        let advisories = crate::tools::build_spawn_advisories(
            &pre_snap.tasks, req.project_id.as_deref(), &owner_key,
            req.workspace_mode.as_deref(), inherited_cwd.as_deref(), &req.parent_task_id,
        );
        let mut task = TaskSnapshot {
            task_id: task_id.clone(),
            title: req.title,
            directive: req.directive,
            project_id: req.project_id,
            parent_task_id: Some(req.parent_task_id),
            ticket_id: None,
            bug_ids: req.bug_ids,
            status: TaskStatus::Created,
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
        mini_operators::try_apply_task_event(&mut task.status, TaskEvent::Enqueue)
            .map_err(|e| format!("FSM_TRANSITION_REJECTED:{task_id}:Enqueue:{e}"))?;
        let mut created_data = BTreeMap::from([
            ("title".to_string(), json!(task.title)),
            ("directive".to_string(), json!(task.directive)),
            ("status".to_string(), json!(task.status)),
            ("stage".to_string(), json!(task.stage)),
            ("currentOwner".to_string(), json!(task.current_owner)),
            ("ownerEpoch".to_string(), json!(task.owner_epoch)),
        ]);
        for k in ["verifyTargetTaskId", "assignedVerifier", "workspaceMode"] {
            if let Some(v) = task.extra.get(k) {
                created_data.insert(k.to_string(), v.clone());
            }
        }
        if let Some(ref pid) = task.project_id {
            created_data.insert("projectId".to_string(), json!(pid));
        }
        if let Some(ref parent) = task.parent_task_id {
            created_data.insert("parentTaskId".to_string(), json!(parent));
        }
        if let Some(ref cwd) = inherited_cwd {
            created_data.insert("workspaceCwd".to_string(), json!(cwd));
        }
        // WAL-before-memory: persist task.created + task.queued BEFORE saving snapshot/memory.
        self.store
            .append_journal_entry(&task_id, "task.created", created_data)
            .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:task.created:{e}"))?;
        self.store
            .append_journal_entry(
                &task_id,
                "task.queued",
                BTreeMap::from([("reason".to_string(), json!("swarm.spawn"))]),
            )
            .map_err(|e| format!("WAL_APPEND_FAILED:{task_id}:task.queued:{e}"))?;
        self.store.save_task(&task).map_err(|e| e.to_string())?;
        if let Some(target_id) = req.verify_target_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(mut target) = self.store.snapshot().tasks.get(target_id).cloned() {
                target.extra.insert("assignedVerifier".to_string(), json!(task.current_owner));
                target.extra.insert("assignedVerifierTaskId".to_string(), json!(task.task_id));
                if let Err(err) = self.store.append_journal_entry(target_id, "task.updated", BTreeMap::from([("assignedVerifier".to_string(), json!(task.current_owner)), ("assignedVerifierTaskId".to_string(), json!(task.task_id))])) {
                    log_warn("append assignedVerifier task.updated journal", err);
                } else {
                    self.store.update_task_in_memory(target.clone());
                    self.publish_task_updated_inline(&target);
                }
            }
        }
        self.sync_active_tasks_index();
        self.publish_task_updated_inline(&task);
        let author_key = self
            .store
            .snapshot()
            .tasks
            .get(task.parent_task_id.as_deref().unwrap_or(""))
            .map(|p| p.current_owner.clone())
            .unwrap_or_else(|| "explicit".to_string());
        let excerpt: String = task.directive.chars().take(160).collect();
        let summary = format!("{}: {excerpt}", task.title);
        crate::board_ticket::auto_post_board_event_best_effort(
            self,
            crate::board_ticket::BoardLifecycleEvent {
                project_id: task.project_id.as_deref().unwrap_or("global"),
                root_task_id: task.parent_task_id.as_deref().unwrap_or(&task.task_id),
                from_task_id: task.parent_task_id.as_deref(),
                author_key: &author_key,
                target_key: &task.current_owner,
                lifecycle_event: "spawn",
                summary: &summary,
            },
        );
        self.queue_notify.notify_one();
        if advisories.is_empty() {
            Ok(json!({ "task": task }))
        } else {
            Ok(json!({ "task": task, "advisory": advisories }))
        }
    }

    fn send_task_message(
        &self,
        target_task_id: &str,
        message: &str,
        steer: bool,
        sender_agent_key: Option<&str>,
    ) -> Result<Value, String> {
        self.send_task_message_inner(target_task_id, message, steer, sender_agent_key, true)
    }

    fn stop_task(&self, target_task_id: &str, reason: &str) -> Result<Value, String> {
        let existing = self
            .ensure_task_loaded(target_task_id)?
            .ok_or_else(|| format!("task not found: {target_task_id}"))?;
        let updated = self.try_transition_task_cas_durable(
            target_task_id,
            existing.owner_epoch,
            TaskEvent::Stop,
            "task.stopped",
            BTreeMap::from([("reason".to_string(), json!(reason))]),
            |t| {
                t.stage = TaskStage::Closed;
            },
        )?;
        let signaled = self.scheduler.stop(target_task_id, reason);
        self.sync_active_tasks_index();
        self.publish_task_updated_inline(&updated);
        self.offload_closed_task_best_effort(target_task_id);
        Ok(json!({ "taskId": target_task_id, "signaled": signaled, "status": updated.status }))
    }

    fn stop_task_as(
        &self,
        caller_task_id: &str,
        caller_agent_key: &str,
        target_task_id: &str,
        reason: &str,
    ) -> Result<Value, String> {
        let target = self
            .ensure_task_loaded(target_task_id)?
            .ok_or_else(|| format!("task not found: {target_task_id}"))?;
        verify_agent_task_control(self, caller_task_id, caller_agent_key, &target)?;
        if target.task_id == caller_task_id && has_inflight_child_tasks(self, target_task_id) {
            return Err(format!("PARENT_STOP_BLOCKED_INFLIGHT_CHILDREN:{target_task_id}"));
        }
        self.stop_task(target_task_id, reason)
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
        if op == "inspect_stall" { return Ok(self.scheduler.inspect_stall(task_id)); }
        let updated = self.apply_task_op(task_id, op, args)?;
        match updated.extra.get("lastLifecycleAdvisory").cloned() {
            Some(adv) => Ok(json!({ "task": updated, "advisory": adv })),
            None => Ok(json!({ "task": updated })),
        }
    }

    fn task_op_as(
        &self,
        caller_task_id: &str,
        caller_agent_key: &str,
        task_id: &str,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        if crate::g15_tables::is_readonly_task_op(op) {
            return self.task_op(task_id, op, args);
        }
        let target = self
            .ensure_task_loaded(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        verify_agent_task_control(self, caller_task_id, caller_agent_key, &target)?;
        if crate::g15_tables::is_parent_closing_task_op(op)
            && has_inflight_child_tasks(self, task_id)
        {
            return Err(format!("PARENT_CLOSE_BLOCKED_INFLIGHT_CHILDREN:{task_id}"));
        }
        self.task_op(task_id, op, args)
    }

    fn persist_pending_ask(&self, task_id: &str, ask: PendingAsk) -> Result<Value, String> {
        let existing = self.ensure_task_loaded(task_id)?;
        if let Some(t) = existing {
            let ask_clone = ask.clone();
            let updated = self.try_transition_task_cas_durable(
                task_id,
                t.owner_epoch,
                TaskEvent::YieldWait,
                "task.waiting",
                BTreeMap::from([
                    ("reason".to_string(), json!("ask.user")),
                    ("pendingAsk".to_string(), serde_json::to_value(&ask).unwrap_or(Value::Null)),
                ]),
                move |task| {
                    task.stage = TaskStage::WaitingUser;
                    task.pending_ask = Some(ask_clone.clone());
                },
            )?;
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
        let clean_text = mini_config::sanitize_user_visible_text(text);
        let text = clean_text.as_str();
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
        let safe_id = crate::task_lifecycle::validate_safe_task_id_segment(task_id)?;
        if self.ensure_task_loaded(safe_id)?.is_none() {
            return Err(format!("CHECKPOINT_UNKNOWN_TASK: `{safe_id}`"));
        }
        self.store.save_checkpoint(safe_id, &cp).map_err(|e| e.to_string())?;
        crate::context_assembly::record_saved_checkpoint_journal(self, safe_id, &cp);
        Ok(json!({ "saved": true, "checkpoint": cp }))
    }

    fn list_checkpoints(&self, task_id: &str) -> Value {
        let cps = self.store.list_checkpoints(task_id).unwrap_or_default();
        json!({ "taskId": task_id, "checkpoints": cps })
    }

    fn ledger_op(&self, op: &str, args: &Value) -> Result<Value, String> {
        crate::memory_ops::exec_ledger_op(self, op, args)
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
            .send_task_message(&task.task_id, "resume now", true, Some("p1:explicit"))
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
                verify_target_task_id: None,
                assigned_verifier: None,
                workspace_mode: None,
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
                verify_target_task_id: None,
                assigned_verifier: None,
                workspace_mode: None,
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
