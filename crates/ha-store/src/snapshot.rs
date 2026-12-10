use crate::JsonlStore;
use ha_types::{
    CheckpointData, ImageAttachment, SubagentRole, TaskAuthorityRole, TaskErrorInfo,
    TaskLease, TaskParticipant, TaskSnapshot, TaskStage, TaskStatus,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

impl JsonlStore {
    /// Rebuilds authoritative TaskSnapshot from append-only journal.jsonl (100% compatible with TS kernel format).
    pub fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        self.rebuild_task_snapshot_with_wakeups(task_id)
            .map(|(snap, _, _)| snap)
    }

    /// Single-pass streaming rebuild of `TaskSnapshot` plus the latest `patrol_wakeup` and
    /// `review_wakeup` signatures (eliminates double full-file `replay()` on startup).
    pub fn rebuild_task_snapshot_with_wakeups(
        &self,
        task_id: &str,
    ) -> Option<(TaskSnapshot, Option<String>, Option<String>)> {
        let mut has_any = false;
        let mut created_at = String::new();
        let mut updated_at = String::new();
        let mut last_patrol_wakeup: Option<String> = None;
        let mut last_review_wakeup: Option<String> = None;
        let mut title = task_id.to_string();
        let mut directive = String::new();
        let mut status = TaskStatus::Created;
        let mut stage: Option<TaskStage> = None;
        let mut output = String::new();
        let mut turn_count: u64 = 0;
        let mut retry_count: u64 = 0;
        let mut checkpoint: Option<CheckpointData> = None;
        let mut checkpoints: Vec<CheckpointData> = Vec::new();
        let mut failed_attempts: Vec<ha_types::FailedAttempt> = Vec::new();
        let mut project_id: Option<String> = None;
        let mut parent_task_id: Option<String> = None;
        let mut ticket_id: Option<String> = None;
        let mut creator_id: Option<String> = None;
        let mut manager_id: Option<String> = None;
        let mut current_owner: Option<String> = None;
        let mut proxy_agent: Option<String> = None;
        let mut owner_epoch: u64 = 0;
        let mut resume_checkpoint_id: Option<String> = None;
        let mut active_lease: Option<TaskLease> = None;
        let mut participant_map: BTreeMap<String, TaskParticipant> = BTreeMap::new();
        let mut progress_note: Option<String> = None;
        let mut closed_by: Option<String> = None;
        let mut closed_at: Option<String> = None;
        let mut requires_creator_close = false;
        let mut subagent_role: Option<SubagentRole> = None;
        let mut task_kind: Option<ha_types::TaskKind> = None;
        let mut task_category: ha_types::TaskCategory = ha_types::TaskCategory::Standard;
        let mut dispatch_purpose: Option<ha_types::DispatchPurpose> = None;
        let mut provider_id: Option<String> = None;
        let mut model_override: Option<String> = None;
        let mut depends_on: Vec<String> = Vec::new();
        let mut write_scope: Vec<String> = Vec::new();
        let mut images: Vec<ImageAttachment> = Vec::new();
        let mut agent_key: Option<String> = None;
        let mut workspace_cwd: Option<String> = None;
        let mut error: Option<TaskErrorInfo> = None;
        let mut waiting_question: Option<String> = None;
        let mut executor_notice: Option<String> = None;
        let mut pending_ask: Option<ha_types::PendingAsk> = None;
        let mut pending_approval: Option<ha_types::PendingApproval> = None;
        let mut archived = false;
        let mut plan_steps: Vec<ha_types::PlanStep> = Vec::new();
        let mut review_receipts: Vec<ha_types::ReviewReceipt> = Vec::new();
        let mut approved_extra_paths: Vec<String> = Vec::new();

        let str_field = |d: &BTreeMap<String, Value>, k: &str| -> Option<String> {
            d.get(k)
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
        };
        let parse_stage = |s: &str| -> Option<TaskStage> {
            serde_json::from_value(Value::String(s.to_string())).ok()
        };

        self.replay_fold(&self.journal_path(task_id), (), |_, entry| {
            if !has_any {
                has_any = true;
                created_at = entry.ts.clone();
            }
            updated_at = entry.ts.clone();
            let d = &entry.data;
            if entry.kind == "task.patrol_wakeup" {
                if let Some(sig) = d.get("signature").and_then(|v| v.as_str()) {
                    last_patrol_wakeup = Some(sig.to_string());
                }
            } else if entry.kind == "task.review_wakeup" {
                if let Some(sig) = d.get("signature").and_then(|v| v.as_str()) {
                    last_review_wakeup = Some(sig.to_string());
                }
            }
            if let Some(ep) = d.get("ownerEpoch").and_then(|v| v.as_u64()) {
                if ep >= owner_epoch {
                    owner_epoch = ep;
                }
            }
            if let Some(rcid) = str_field(d, "resumeCheckpointId").filter(|s| !s.is_empty()) {
                resume_checkpoint_id = Some(rcid);
            }

            match entry.kind.as_str() {
                "task.created" => {
                    if let Some(v) = str_field(d, "title") { title = v; }
                    if let Some(v) = str_field(d, "directive") { directive = v; }
                    if let Some(v) = str_field(d, "agentKey") { agent_key = Some(v); }
                    if let Some(v) = str_field(d, "workspaceCwd") { workspace_cwd = Some(v); }
                    if let Some(v) = str_field(d, "projectId") { project_id = Some(v); }
                    if let Some(v) = str_field(d, "parentTaskId") { parent_task_id = Some(v); }
                    if let Some(v) = str_field(d, "ticketId") { ticket_id = Some(v); }
                    if let Some(v) = str_field(d, "creatorId") { creator_id = Some(v); }
                    if let Some(v) = str_field(d, "managerId") { manager_id = Some(v); }
                    if let Some(v) = str_field(d, "currentOwner") {
                        current_owner = Some(v);
                    } else if current_owner.is_none() {
                        current_owner = agent_key.clone();
                    }
                    if let Some(b) = d.get("requiresCreatorClose").and_then(|v| v.as_bool()) {
                        requires_creator_close = b;
                    }
                    if let Some(v) = d.get("subagentRole").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                        subagent_role = Some(v);
                    }
                    if let Some(tk) = d
                        .get("taskKind")
                        .and_then(|v| v.as_str())
                        .and_then(ha_types::TaskKind::parse_loose)
                    {
                        task_kind = Some(tk);
                    }
                    if let Some(tc) = d
                        .get("taskCategory")
                        .and_then(|v| v.as_str())
                        .and_then(ha_types::TaskCategory::parse_loose)
                    {
                        task_category = tc;
                    } else if agent_key.as_deref().is_some_and(ha_types::is_design_agent_key)
                        || manager_id.as_deref().is_some_and(ha_types::is_design_agent_key)
                    {
                        task_category = ha_types::TaskCategory::DesignMember;
                    }
                    if let Some(dp) = d
                        .get("dispatchPurpose")
                        .and_then(|v| serde_json::from_value::<ha_types::DispatchPurpose>(v.clone()).ok())
                    {
                        dispatch_purpose = Some(dp);
                    }
                    if let Some(v) = str_field(d, "providerId").filter(|s| !s.trim().is_empty()) {
                        provider_id = Some(v);
                    }
                    if let Some(v) = str_field(d, "modelOverride").filter(|s| !s.trim().is_empty()) {
                        model_override = Some(v);
                    }
                    if let Some(arr) = d.get("dependsOn").and_then(|v| v.as_array()) {
                        depends_on = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
                    }
                    if let Some(arr) = d.get("writeScope").and_then(|v| v.as_array()) {
                        write_scope = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
                    }
                    if let Some(v) = d.get("images") {
                        if let Ok(parsed) = serde_json::from_value::<Vec<ImageAttachment>>(v.clone()) {
                            images = parsed;
                        }
                    }
                    if owner_epoch == 0 {
                        owner_epoch = 1;
                    }
                    stage = str_field(d, "stage").and_then(|s| parse_stage(&s)).or(Some(TaskStage::Dispatching));
                    status = TaskStatus::Created;
                    if let Some(arr) = d.get("participants").and_then(|v| v.as_array()) {
                        for p in arr {
                            if let Ok(parsed) = serde_json::from_value::<TaskParticipant>(p.clone()) {
                                participant_map.insert(parsed.actor_id.clone(), parsed);
                            }
                        }
                    }
                }
                "task.reopened" => {
                    stage = Some(TaskStage::Executing);
                    status = TaskStatus::Queued;
                    closed_by = None;
                    closed_at = None;
                    proxy_agent = None;
                    error = None;
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                    if agent_key.is_some() {
                        current_owner = agent_key.clone();
                    }
                }
                "task.resumed" => {
                    stage = Some(TaskStage::Executing);
                    status = TaskStatus::Queued;
                    proxy_agent = None;
                    error = None;
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                    if agent_key.is_some() {
                        current_owner = agent_key.clone();
                    }
                }
                "task.updated" => {
                    if let Some(v) = str_field(d, "progressNote") { progress_note = Some(v); }
                    if let Some(s) = str_field(d, "stage").and_then(|s| parse_stage(&s)) {
                        if s != TaskStage::Closed {
                            stage = Some(s);
                        }
                    }
                    if let Some(v) = str_field(d, "directive").filter(|s| !s.trim().is_empty()) {
                        directive = v;
                    }
                    if let Some(v) = str_field(d, "ticketId").filter(|s| !s.trim().is_empty()) {
                        ticket_id = Some(v);
                    }
                    if let Some(arr) = d.get("dependsOn").and_then(|v| v.as_array()) {
                        depends_on = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect();
                    }
                }
                "task.handoff" => {
                    if let Some(to) = str_field(d, "toOwner") {
                        current_owner = Some(to.clone());
                        if to != "user" {
                            if matches!(str_field(d, "stage").as_deref(), Some("executing" | "dispatching")) {
                                agent_key = Some(to.clone());
                            }
                            participant_map.entry(to.clone()).or_insert_with(|| TaskParticipant {
                                actor_id: to,
                                role: TaskAuthorityRole::Executor,
                                joined_at: entry.ts.clone(),
                            });
                        }
                    }
                    proxy_agent = str_field(d, "proxyAgent");
                    if let Some(s) = str_field(d, "stage").and_then(|s| parse_stage(&s)) {
                        stage = Some(s);
                    }
                    if let Some(v) = str_field(d, "progressNote") { progress_note = Some(v); }
                    active_lease = None;
                    match stage {
                        Some(TaskStage::ReadyForReview) => {
                            status = TaskStatus::ReadyForReview;
                            waiting_question = None;
                            pending_ask = None;
                        }
                        Some(TaskStage::BlockedEscalated) => status = TaskStatus::Blocked,
                        Some(TaskStage::WaitingUser) => status = TaskStatus::Waiting,
                        Some(TaskStage::Executing | TaskStage::Dispatching) => {
                            waiting_question = None;
                            pending_ask = None;
                            if matches!(
                                status,
                                TaskStatus::Stopped | TaskStatus::Failed | TaskStatus::Succeeded | TaskStatus::Waiting | TaskStatus::Blocked
                            ) {
                                status = TaskStatus::Queued;
                            }
                        }
                        _ => {}
                    }
                }
                "task.lease_acquired" | "task.lease_recovered" => {
                    if let Some(h) = str_field(d, "holder") {
                        current_owner = Some(h.clone());
                    }
                    proxy_agent = None;
                    stage = Some(TaskStage::Executing);
                    status = TaskStatus::Running;
                    active_lease = Some(TaskLease {
                        run_id: str_field(d, "runId").unwrap_or_else(|| format!("run-{}", entry.seq)),
                        holder: str_field(d, "holder")
                            .or_else(|| current_owner.clone())
                            .unwrap_or_else(|| "kernel".to_string()),
                        pid: d.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                        acquired_at: entry.ts.clone(),
                        turn_count_at_start: turn_count,
                    });
                }
                "task.lease_released" => {
                    active_lease = None;
                }
                "task.queued" => {
                    if status != TaskStatus::Succeeded && stage != Some(TaskStage::Closed) {
                        status = TaskStatus::Queued;
                        if stage.is_none() || stage == Some(TaskStage::Dispatching) {
                            stage = Some(TaskStage::Dispatching);
                        }
                    }
                }
                "task.started" => {
                    status = TaskStatus::Running;
                    stage = Some(TaskStage::Executing);
                    error = None;
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                }
                "model.text" => {
                    if let Some(t) = str_field(d, "text") {
                        output.push_str(&t);
                    }
                    turn_count += 1;
                }
                "task.retry" => {
                    retry_count = d.get("attempt").and_then(|v| v.as_u64()).unwrap_or(retry_count + 1);
                }
                "task.blocked" | "task.approval_requested" => {
                    status = TaskStatus::Blocked;
                    stage = Some(TaskStage::BlockedEscalated);
                    // BUG-0033: a refused capability approval hands the executor a directive in the
                    // SAME event as the handover. One event, therefore one commit: an interruption can
                    // never leave the directive on the journal without the pending approval (which
                    // `task.input` would clear), i.e. a task told to wait for a human nobody can find.
                    //
                    // `executorDirective` feeds `waiting_question`, what approval/observation readers
                    // surface first, AND `executor_notice`, the one slot `turn_loop/context.rs`
                    // injects into the executor's next turn. It must NOT touch `directive`: that slot
                    // is the task's ORIGINAL instruction (written only by `task.created` /
                    // `task.updated`, guarded by `is_empty()` on `task.input`, and restored by
                    // nothing else), so overwriting it would permanently replace the requirement
                    // with a notice.
                    //
                    // The notice is projected HERE, not scanned out of the journal by the reader:
                    // a refusal is appended by the approver while the task has no live turn, so the
                    // live context persisted afterwards (`tool_exec` per tool round, `finalize` for
                    // a non-terminal task) already holds a `seen_journal_len` that brackets the
                    // event, and a journal-window reader would start one entry too late and drop the
                    // notice silently. Snapshot state has no such window.
                    // `reason` keeps the original tool refusal as the recorded cause.
                    match str_field(d, "executorDirective").filter(|s| !s.trim().is_empty()) {
                        Some(executor_directive) => {
                            waiting_question = Some(executor_directive.clone());
                            executor_notice = Some(executor_directive);
                        }
                        None => {
                            let reason = str_field(d, "reason")
                                .or_else(|| str_field(d, "question"))
                                .unwrap_or_else(|| "任务受阻，等待权限或发起人审批".to_string());
                            waiting_question = Some(reason);
                        }
                    }
                    if let Some(ap_val) = d.get("approval") {
                        if let Ok(ap) = serde_json::from_value::<ha_types::PendingApproval>(ap_val.clone()) {
                            pending_approval = Some(ap);
                        }
                    }
                    proxy_agent = str_field(d, "proxyAgent").or_else(|| creator_id.clone());
                    if let Some(ref pa) = proxy_agent {
                        if !pa.trim().is_empty() {
                            current_owner = Some(pa.clone());
                        }
                    }
                    active_lease = None;
                }
                "task.waiting" => {
                    let q_text = str_field(d, "question").unwrap_or_default();
                    waiting_question = if q_text.is_empty() { None } else { Some(q_text.clone()) };
                    let opts: Vec<ha_types::AskOption> = d
                        .get("options")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    if let Some(s) = item.as_str() {
                                        let trimmed = s.trim();
                                        if !trimmed.is_empty() {
                                            return Some(ha_types::AskOption { label: trimmed.to_string() });
                                        }
                                    } else if let Some(s) = item.get("label").and_then(|v| v.as_str()) {
                                        let trimmed = s.trim();
                                        if !trimmed.is_empty() {
                                            return Some(ha_types::AskOption { label: trimmed.to_string() });
                                        }
                                    }
                                    None
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(ap_val) = d.get("approval") {
                        if let Ok(ap) = serde_json::from_value::<ha_types::PendingApproval>(ap_val.clone()) {
                            pending_approval = Some(ap);
                        }
                    }
                    let asked_by = str_field(d, "askedBy").or_else(|| str_field(d, "proxyAgent"));
                    proxy_agent = str_field(d, "proxyAgent").or_else(|| creator_id.clone());
                    // Hard Invariant: ONLY Explicit Agent or CEO may wait on the human user (`WaitingUser` / `owner="user"`).
                    // Non-explicit agents (`implicit` / `memory`) may ONLY wait on subagents or their upstream Explicit/CEO agent.
                    let caller_can_wait_user = asked_by
                        .as_deref()
                        .map(|k| {
                            matches!(
                                ha_types::ConsoleAgentRole::from_agent_key(k),
                                ha_types::ConsoleAgentRole::Explicit
                                    | ha_types::ConsoleAgentRole::Ceo
                                    | ha_types::ConsoleAgentRole::Patrol
                                    | ha_types::ConsoleAgentRole::Auditor
                            )
                        })
                        .unwrap_or(false)
                        && pending_approval
                            .as_ref()
                            .map(|ap| ap.requires_human)
                            .unwrap_or(true);
                    if caller_can_wait_user {
                        status = TaskStatus::Waiting;
                        stage = Some(TaskStage::WaitingUser);
                        let multi_select = d
                            .get("multiSelect")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        pending_ask = Some(ha_types::PendingAsk {
                            question: q_text,
                            options: opts,
                            asked_by,
                            multi_select,
                        });
                        current_owner = Some("user".to_string());
                    } else {
                        status = TaskStatus::Blocked;
                        stage = Some(TaskStage::BlockedEscalated);
                        pending_ask = None;
                        if let Some(ref pa) = proxy_agent {
                            if !pa.trim().is_empty() && pa != "user" {
                                current_owner = Some(pa.clone());
                            }
                        }
                    }
                    active_lease = None;
                }
                "task.approval_resolved" => {
                    waiting_question = None;
                    executor_notice = None;
                    pending_ask = None;
                    pending_approval = None;
                    let dec = str_field(d, "decision").unwrap_or_default();
                    if dec == "rejected" || dec == "reject" {
                        status = TaskStatus::Failed;
                        stage = Some(TaskStage::Closed);
                        active_lease = None;
                        error = Some(TaskErrorInfo {
                            code: "approval_rejected".to_string(),
                            message: str_field(d, "note")
                                .or_else(|| str_field(d, "reason"))
                                .unwrap_or_else(|| "审批被明确拒绝，任务已失败并关闭".to_string()),
                            retryable: false,
                        });
                    } else if dec == "approved" || dec == "approve" {
                        status = TaskStatus::Queued;
                        stage = Some(TaskStage::Executing);
                        proxy_agent = None;
                        error = None;
                        if agent_key.is_some() {
                            current_owner = agent_key.clone();
                        }
                        if let Some(arr) = d.get("grantedPaths").and_then(|v| v.as_array()) {
                            for item in arr.iter().filter_map(|v| v.as_str()) {
                                let p = item.trim();
                                if !p.is_empty() && !approved_extra_paths.iter().any(|x| x == p) {
                                    approved_extra_paths.push(p.to_string());
                                }
                            }
                        }
                    }
                }
                "task.archived" => {
                    archived = true;
                }
                "task.unarchived" => {
                    archived = false;
                }
                "task.plan_updated" => {
                    if let Some(steps_val) = d.get("steps") {
                        if let Ok(parsed) = serde_json::from_value::<Vec<ha_types::PlanStep>>(steps_val.clone()) {
                            plan_steps = parsed;
                        }
                    }
                }
                "task.input" => {
                    waiting_question = None;
                    executor_notice = None;
                    pending_ask = None;
                    pending_approval = None;
                    if directive.trim().is_empty() {
                        if let Some(txt) = str_field(d, "text").filter(|s| !s.trim().is_empty()) {
                            directive = txt;
                        }
                    }
                    if current_owner.as_deref() == Some("user") {
                        current_owner = agent_key.clone().or_else(|| proxy_agent.clone()).or_else(|| creator_id.clone());
                        proxy_agent = None;
                    }
                }
                "task.error" | "task.failed" => {
                    status = TaskStatus::Failed;
                    active_lease = None;
                    error = Some(TaskErrorInfo {
                        code: str_field(d, "code").unwrap_or_else(|| entry.kind.clone()),
                        message: str_field(d, "message")
                            .or_else(|| str_field(d, "error"))
                            .unwrap_or_else(|| "unknown error".to_string()),
                        retryable: d.get("retryable").and_then(|v| v.as_bool()).unwrap_or(false),
                    });
                }
                "checkpoint" => {
                    active_lease = None;
                    let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>());
                    if let Ok(mut ckpt) = serde_json::from_value::<CheckpointData>(obj) {
                        if ckpt.created_at.trim().is_empty() {
                            ckpt.created_at = entry.ts.clone();
                        }
                        if ckpt.title.trim().is_empty() {
                            let src = ckpt
                                .compressed
                                .as_ref()
                                .and_then(|c| c.purpose.as_deref())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(&ckpt.summary)
                                .replace('\n', " ");
                            let t = src.trim();
                            ckpt.title = if t.chars().count() <= 50 {
                                t.to_string()
                            } else {
                                let mut s: String = t.chars().take(49).collect();
                                s.push('…');
                                s
                            };
                        }
                        if ckpt.detail.trim().is_empty() {
                            ckpt.detail = ckpt
                                .compressed
                                .as_ref()
                                .and_then(|c| c.result.as_deref())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(&ckpt.summary)
                                .to_string();
                        }
                        if ckpt.outcome == "rollback" {
                            checkpoint = checkpoints.last().cloned();
                        } else {
                            resume_checkpoint_id = Some(ckpt.checkpoint_id.clone());
                            checkpoints.push(ckpt.clone());
                            checkpoint = Some(ckpt.clone());
                            match ckpt.outcome.as_str() {
                                "succeeded" => status = TaskStatus::Succeeded,
                                "stopped" => status = TaskStatus::Stopped,
                                "failed" => status = TaskStatus::Failed,
                                "ready_for_review" => {
                                    status = TaskStatus::ReadyForReview;
                                    stage = Some(TaskStage::ReadyForReview);
                                }
                                "review.receipt" => {
                    if let Ok(rec) = serde_json::from_value::<ha_types::ReviewReceipt>(
                        Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                    ) {
                        review_receipts.push(rec);
                    }
                }
                _ => {}
                            }
                        }
                    }
                }
                "checkpoint.edited" => {
                    if let Some(cid) = str_field(d, "checkpointId") {
                        let new_title = str_field(d, "title");
                        let new_summary = str_field(d, "summary");
                        let new_detail = str_field(d, "detail");
                        for ckpt in &mut checkpoints {
                            if ckpt.checkpoint_id == cid {
                                if let Some(ref t) = new_title {
                                    ckpt.title = t.chars().take(50).collect();
                                }
                                if let Some(ref s) = new_summary {
                                    ckpt.summary = s.clone();
                                    if let Some(ref mut comp) = ckpt.compressed {
                                        comp.summary = s.clone();
                                    }
                                }
                                if let Some(ref det) = new_detail {
                                    ckpt.detail = det.clone();
                                    if let Some(ref mut comp) = ckpt.compressed {
                                        comp.result = Some(det.clone());
                                    }
                                }
                            }
                        }
                        if let Some(ref mut cur) = checkpoint {
                            if cur.checkpoint_id == cid {
                                if let Some(updated) = checkpoints.iter().find(|c| c.checkpoint_id == cid) {
                                    *cur = updated.clone();
                                }
                            }
                        }
                    }
                }
                "checkpoint.rollback" => {
                    let cid = str_field(d, "checkpointId")
                        .unwrap_or_else(|| format!("rollback-{}", entry.seq));
                    failed_attempts.push(ha_types::FailedAttempt {
                        checkpoint_id: cid,
                        parent_checkpoint_id: str_field(d, "parentCheckpointId"),
                        reason: str_field(d, "reason").unwrap_or_else(|| "探索回退".into()),
                        purpose: str_field(d, "purpose"),
                        summary: str_field(d, "summary").unwrap_or_default(),
                        created_at: entry.ts.clone(),
                    });
                }
                "checkpoint.removed" => {
                    if let Some(cid) = str_field(d, "checkpointId") {
                        checkpoints.retain(|c| c.checkpoint_id != cid);
                        if checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()) == Some(cid.as_str()) {
                            checkpoint = checkpoints.last().cloned();
                            resume_checkpoint_id = checkpoint.as_ref().map(|c| c.checkpoint_id.clone());
                        }
                    }
                }
                "task.closed" => {
                    status = match str_field(d, "outcome").as_deref() {
                        Some("failed") => TaskStatus::Failed,
                        Some("stopped") => TaskStatus::Stopped,
                        _ => TaskStatus::Succeeded,
                    };
                    stage = Some(TaskStage::Closed);
                    closed_by = str_field(d, "closedBy").or_else(|| creator_id.clone());
                    closed_at = Some(entry.ts.clone());
                    if let Some(cb) = &closed_by {
                        current_owner = Some(cb.clone());
                    }
                    proxy_agent = None;
                    active_lease = None;
                    waiting_question = None;
                    pending_ask = None;
                }
                "review.receipt" => {
                    if let Ok(rec) = serde_json::from_value::<ha_types::ReviewReceipt>(
                        Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                    ) {
                        review_receipts.push(rec);
                    }
                }
                _ => {}
            }
        });

        if !has_any {
            return None;
        }

        Some((TaskSnapshot {
            task_id: task_id.to_string(),
            title,
            directive,
            project_id,
            parent_task_id,
            ticket_id,
            creator_id,
            manager_id,
            current_owner,
            proxy_agent,
            owner_epoch,
            stage,
            resume_checkpoint_id,
            active_lease,
            participants: participant_map.into_values().collect(),
            progress_note,
            closed_by,
            closed_at,
            requires_creator_close,
            subagent_role,
            task_kind,
            task_category,
            dispatch_purpose,
            provider_id,
            model_override,
            depends_on,
            write_scope,
            images,
            agent_key,
            workspace_cwd,
            status,
            output,
            turn_count,
            retry_count,
            created_at,
            updated_at,
            checkpoint,
            checkpoints,
            failed_attempts,
            error,
            waiting_question,
            executor_notice,
            pending_ask,
            pending_approval,
            archived,
            plan_steps,
            review_receipts,
            approved_extra_paths,
        }, last_patrol_wakeup, last_review_wakeup))
    }

}
