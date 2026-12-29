// @chip:circuit-pure
use super::*;
use crate::store::{NodeRegistryRow, StoragePoolUiState};
use pipeline_runtime::operators::mux;
use ha_types::circuit_ops::{when, on_some, mux2_lazy, mux_opt_lazy};

pub(crate) fn str_or<'a>(v: &'a Value, k1: &str, k2: &str) -> Option<&'a str> {
    v.get(k1)
        .or_else(|| v.get(k2))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

const PLAN_STEP_STATUS_PARSE_TABLE: &[(&str, ha_types::PlanStepStatus)] = &[
    ("pending", ha_types::PlanStepStatus::Pending),
    ("in_progress", ha_types::PlanStepStatus::InProgress),
    ("inprogress", ha_types::PlanStepStatus::InProgress),
    ("done", ha_types::PlanStepStatus::Done),
    ("completed", ha_types::PlanStepStatus::Done),
    ("edited", ha_types::PlanStepStatus::Edited),
    ("removed", ha_types::PlanStepStatus::Removed),
    ("failed", ha_types::PlanStepStatus::Failed),
    ("skipped", ha_types::PlanStepStatus::Skipped),
];

pub(crate) fn plan_step_status_str(status: ha_types::PlanStepStatus) -> &'static str {
    appsdk_table_engine::find_rule(
        &[
            (ha_types::PlanStepStatus::Pending, "pending"),
            (ha_types::PlanStepStatus::InProgress, "in_progress"),
            (ha_types::PlanStepStatus::Done, "done"),
            (ha_types::PlanStepStatus::Edited, "edited"),
            (ha_types::PlanStepStatus::Removed, "removed"),
            (ha_types::PlanStepStatus::Failed, "failed"),
            (ha_types::PlanStepStatus::Skipped, "skipped"),
        ],
        |(k, _)| *k == status,
    )
    .expect("unique plan step status label")
    .map(|(_, v)| *v)
    .unwrap_or("pending")
}

pub(crate) fn parse_plan_steps_value(v: &Value) -> Vec<ha_types::PlanStep> {
    v.get("planSteps")
        .or_else(|| v.get("plan_steps"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(idx, item)| {
                    let title = str_or(item, "title", "step")?.to_string();
                    let id = str_or(item, "id", "id")
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("step-{}", idx + 1));
                    let raw_status = str_or(item, "status", "state")
                        .unwrap_or("pending")
                        .to_ascii_lowercase();
                    let status = appsdk_table_engine::find_rule(
                        PLAN_STEP_STATUS_PARSE_TABLE,
                        |(k, _)| *k == raw_status.as_str(),
                    )
                    .expect("unique PLAN_STEP_STATUS_PARSE_TABLE rule")
                    .map(|(_, s)| *s)
                    .unwrap_or(ha_types::PlanStepStatus::Pending);
                    let previous_title =
                        str_or(item, "previousTitle", "previous_title").map(str::to_string);
                    Some(ha_types::PlanStep {
                        id,
                        title,
                        status,
                        previous_title,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_task_status_str(raw: &str) -> TaskStatus {
    let key = raw.trim().to_ascii_lowercase();
    let keys = [
        "created",
        "queued",
        "running",
        "waiting",
        "ready_for_review",
        "readyforreview",
        "blocked",
        "succeeded",
        "failed",
        "stopped",
    ];
    let values = [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::ReadyForReview,
        TaskStatus::ReadyForReview,
        TaskStatus::Blocked,
        TaskStatus::Succeeded,
        TaskStatus::Failed,
        TaskStatus::Stopped,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
        .unwrap_or(TaskStatus::Queued)
}

pub(crate) fn parse_subagent_role_str(raw: &str) -> Option<SubagentRole> {
    let key = raw.trim().to_ascii_lowercase();
    let keys = ["worker", "planner", "reviewer", "auditor", "tech_master", "techmaster"];
    let values = [
        SubagentRole::Worker,
        SubagentRole::Worker,
        SubagentRole::Reviewer,
        SubagentRole::Auditor,
        SubagentRole::TechMaster,
        SubagentRole::TechMaster,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
}

pub(crate) fn parse_task_stage_str(raw: &str) -> Option<ha_types::TaskStage> {
    let key = raw.trim().to_ascii_lowercase();
    let keys = [
        "dispatching",
        "executing",
        "in_progress",
        "waiting_user",
        "waitinguser",
        "blocked_escalated",
        "blockedescalated",
        "ready_for_review",
        "readyforreview",
        "closed",
    ];
    let values = [
        ha_types::TaskStage::Dispatching,
        ha_types::TaskStage::Executing,
        ha_types::TaskStage::Executing,
        ha_types::TaskStage::WaitingUser,
        ha_types::TaskStage::WaitingUser,
        ha_types::TaskStage::BlockedEscalated,
        ha_types::TaskStage::BlockedEscalated,
        ha_types::TaskStage::ReadyForReview,
        ha_types::TaskStage::ReadyForReview,
        ha_types::TaskStage::Closed,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
}

pub(crate) fn parse_pending_ask_value(v: &Value) -> Option<ha_types::PendingAsk> {
    let pa = v.get("pendingAsk").or_else(|| v.get("pending_ask"))?;
    let question = str_or(pa, "question", "title")?.to_string();
    let asked_by = str_or(pa, "askedBy", "asked_by").map(str::to_string);
    let multi_select = pa
        .get("multiSelect")
        .or_else(|| pa.get("multi_select"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let options = pa
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| {
                    opt.as_str()
                        .or_else(|| str_or(opt, "label", "value"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| ha_types::AskOption {
                            label: s.to_string(),
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ha_types::PendingAsk {
        question,
        options,
        asked_by,
        multi_select,
    })
}

pub(crate) fn parse_pending_approval_value(v: &Value) -> Option<ha_types::PendingApproval> {
    let ap = v
        .get("pendingApproval")
        .or_else(|| v.get("pending_approval"))?;
    let approval_id = str_or(ap, "approvalId", "approval_id")
        .unwrap_or("ap")
        .to_string();
    let kind_raw = str_or(ap, "kind", "approvalKind")
        .unwrap_or("permission")
        .to_ascii_lowercase();
    let kind = mux2_lazy(
        kind_raw == "feedback",
        || ha_types::ApprovalKind::Feedback,
        || ha_types::ApprovalKind::Permission,
    );
    let reason = str_or(ap, "reason", "title").unwrap_or("").to_string();
    let requested_by = str_or(ap, "requestedBy", "requested_by")
        .unwrap_or("")
        .to_string();
    let origin_initiator = str_or(ap, "originInitiator", "origin_initiator")
        .unwrap_or(&requested_by)
        .to_string();
    let current_approver = str_or(ap, "currentApprover", "current_approver")
        .unwrap_or("")
        .to_string();
    let escalation_chain = ap
        .get("escalationChain")
        .or_else(|| ap.get("escalation_chain"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let requires_human = ap
        .get("requiresHuman")
        .or_else(|| ap.get("requires_human"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| current_approver == "human");
    let created_at = str_or(ap, "createdAt", "created_at")
        .unwrap_or("")
        .to_string();
    Some(ha_types::PendingApproval {
        approval_id,
        kind,
        reason,
        requested_by,
        origin_initiator,
        current_approver,
        escalation_chain,
        requires_human,
        blocked_capability: None,
        created_at,
    })
}

pub(crate) fn project_task_snapshot_value(outer: &Value) -> Option<TaskSnapshot> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let task_id = str_or(v, "taskId", "task_id")?.to_string();
    let title = str_or(v, "title", "directive")
        .unwrap_or(&task_id)
        .to_string();
    let directive = str_or(v, "directive", "title")
        .unwrap_or(&title)
        .to_string();
    let status = str_or(outer, "treeEffectiveStatus", "status")
        .or_else(|| str_or(v, "status", "status"))
        .map(parse_task_status_str)
        .unwrap_or(TaskStatus::Queued);
    let subagent_role =
        str_or(v, "subagentRole", "subagent_role").and_then(parse_subagent_role_str);
    let interactive_mode = str_or(v, "interactiveMode", "interactive_mode")
        .and_then(ha_types::InteractiveMode::parse_loose);
    let owner_epoch = v
        .get("ownerEpoch")
        .or_else(|| v.get("owner_epoch"))
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let turn_count = v
        .get("turnCount")
        .or_else(|| v.get("turn_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let archived = v.get("archived").and_then(Value::as_bool).unwrap_or(false);
    let requires_manager_acceptance = v
        .get("requiresManagerAcceptance")
        .or_else(|| v.get("requires_manager_acceptance"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let waiting_question = str_or(v, "waitingQuestion", "waiting_question")
        .or_else(|| {
            v.get("pendingAsk")
                .or_else(|| v.get("pending_ask"))
                .and_then(|pa| pa.get("question"))
                .and_then(Value::as_str)
        })
        .map(str::to_string);

    let mut review_receipts = Vec::new();
    on_some(v
        .get("reviewReceipts")
        .or_else(|| v.get("review_receipts"))
        .and_then(Value::as_array), |arr| { for r in arr {
            review_receipts.push(ReviewReceipt {
                receipt_id: str_or(r, "receiptId", "receipt_id")
                    .unwrap_or("rcpt")
                    .to_string(),
                review_ticket_id: str_or(r, "reviewTicketId", "review_ticket_id")
                    .map(str::to_string),
                reviewer_task_id: str_or(r, "reviewerTaskId", "reviewer_task_id")
                    .unwrap_or(&task_id)
                    .to_string(),
                reviewed_task_id: str_or(r, "reviewedTaskId", "reviewed_task_id")
                    .map(str::to_string),
                reviewed_delivery_version: None,
                reviewer_agent_key: str_or(r, "reviewerAgentKey", "reviewer_agent_key")
                    .unwrap_or("reviewer")
                    .to_string(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: str_or(r, "verdict", "verdict").unwrap_or("pass").to_string(),
                summary: str_or(r, "summary", "summary").unwrap_or("").to_string(),
                report_path: None,
                issued_at: str_or(r, "issuedAt", "issued_at").unwrap_or("").to_string(),
            });
        } });

    let project_id = str_or(outer, "attributedProjectId", "projectId")
        .or_else(|| str_or(v, "projectId", "project_id"))
        .map(str::to_string);
    let agent_key = str_or(v, "agentKey", "agent_key")
        .or_else(|| str_or(outer, "agentKey", "attributedAgentKey"))
        .map(str::to_string);

    Some(TaskSnapshot {
        task_id,
        title,
        directive,
        goal_patches: Vec::new(),
        active_goal_patch_seq: 0,
        project_id,
        parent_task_id: str_or(v, "parentTaskId", "parent_task_id").map(str::to_string),
        ticket_id: str_or(v, "ticketId", "ticket_id").map(str::to_string),
        bug_ids: Vec::new(),
        canonical_dispatch_kind: None,
        delivery_outcome: None,
        delivery_version: 1,
        requires_manager_acceptance,
        accounted_delivery_sources: Vec::new(),
        consumed_delivery_ids: Vec::new(),
        creator_id: str_or(v, "creatorId", "creator_id").map(str::to_string),
        manager_id: str_or(v, "managerId", "manager_id").map(str::to_string),
        leader_agent_key: str_or(v, "leaderAgentKey", "leader_agent_key").map(str::to_string),
        current_owner: str_or(v, "currentOwner", "current_owner").map(str::to_string),
        proxy_agent: None,
        owner_epoch,
        stage: str_or(v, "stage", "stage").and_then(parse_task_stage_str),
        resume_checkpoint_id: None,
        participants: Vec::new(),
        progress_note: str_or(v, "progressNote", "progress_note").map(str::to_string),
        closed_by: None,
        closed_at: str_or(v, "closedAt", "closed_at").map(str::to_string),
        requires_creator_close: false,
        subagent_role,
        interactive_mode,
        task_kind: None,
        task_category: TaskCategory::Standard,
        dispatch_purpose: None,
        provider_id: None,
        model_override: None,
        provider_override_pinned: false,
        depends_on: v
            .get("dependsOn")
            .or_else(|| v.get("depends_on"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        parent_wake_policy: None,
        dependency_requirements: BTreeMap::new(),
        accepted_delivery_event_id: None,
        accepted_delivery_version: None,
        manager_rejection_reason: None,
        write_scope: Vec::new(),
        enabled_mcp_servers: Vec::new(),
        images: Vec::new(),
        agent_key,
        session_id: str_or(v, "sessionId", "session_id").map(str::to_string),
        workspace_cwd: str_or(v, "workspaceCwd", "workspace_cwd").map(str::to_string),
        status,
        output: str_or(v, "output", "output").unwrap_or("").to_string(),
        turn_count,
        retry_count: 0,
        created_at: str_or(v, "createdAt", "created_at")
            .unwrap_or("")
            .to_string(),
        updated_at: str_or(v, "updatedAt", "updated_at")
            .unwrap_or("")
            .to_string(),
        checkpoint: None,
        checkpoints: Vec::new(),
        active_checkpoint_id: None,
        branch_epoch: 0,
        parent_branch_epoch: None,
        memory_scanned_at: None,
        memory_audit_source_task_ids: Vec::new(),
        error: v.get("error").and_then(|ev| {
            str_or(ev, "message", "code").map(|msg| ha_types::TaskErrorInfo {
                code: str_or(ev, "code", "code").unwrap_or("ERR").to_string(),
                message: msg.to_string(),
                retryable: ev.get("retryable").and_then(Value::as_bool).unwrap_or(false),
                recovery_class: ev
                    .get("recoveryClass")
                    .or_else(|| ev.get("recovery_class"))
                    .and_then(ha_types::parse_error_recovery_class),
            })
        }),
        waiting_question,
        executor_notice: None,
        pending_ask: parse_pending_ask_value(v),
        pending_approval: parse_pending_approval_value(v),
        archived,
        plan_steps: parse_plan_steps_value(v),
        review_receipts,
        approved_extra_paths: Vec::new(),
        last_input_is_human_origin: false,
        last_board_seq: None,
        wake_on_board: None,
        changed_files: Vec::new(),
        latest_verification: None,
        prose_updates: Vec::new(),
    })
}



pub(crate) fn extract_task_live_telemetry(outer: &Value) -> Option<(String, TaskLiveTelemetry)> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let task_id = str_or(v, "taskId", "task_id")?.to_string();
    let ls = outer.get("liveStats").or_else(|| v.get("liveStats"));
    let semantic_stage = str_or(outer, "semanticStage", "semantic_stage")
        .or_else(|| str_or(v, "semanticStage", "semantic_stage"))
        .unwrap_or("")
        .to_string();
    let progress_note = str_or(v, "progressNote", "progress_note")
        .or_else(|| ls.and_then(|s| str_or(s, "lastStepLabel", "last_step_label")))
        .unwrap_or("")
        .to_string();
    let started_at = str_or(v, "createdAt", "created_at")
        .or_else(|| str_or(outer, "startedAt", "createdAt"))
        .or_else(|| ls.and_then(|s| str_or(s, "firstCallAt", "first_call_at")))
        .unwrap_or("")
        .to_string();
    let last_activity_at = str_or(outer, "lastExecutionAt", "lastActivityAt")
        .or_else(|| str_or(v, "lastExecutionAt", "lastActivityAt"))
        .or_else(|| ls.and_then(|s| str_or(s, "lastExecutionAt", "lastActivityAt")))
        .or_else(|| str_or(v, "updatedAt", "updated_at"))
        .unwrap_or("")
        .to_string();
    let model = ls
        .and_then(|s| str_or(s, "model", "modelId"))
        .or_else(|| str_or(v, "modelOverride", "model_override"))
        .unwrap_or("")
        .to_string();
    let provider_id = ls
        .and_then(|s| str_or(s, "providerId", "provider_id"))
        .or_else(|| str_or(v, "providerId", "provider_id"))
        .unwrap_or("")
        .to_string();
    let model_calls = ls
        .and_then(|s| s.get("modelCalls").or_else(|| s.get("model_calls")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let tool_calls = ls
        .and_then(|s| s.get("toolCalls").or_else(|| s.get("tool_calls")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let turn_count = v
        .get("turnCount")
        .or_else(|| v.get("turn_count"))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let input_tokens = ls
        .and_then(|s| s.get("inputTokens").or_else(|| s.get("input_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let output_tokens = ls
        .and_then(|s| s.get("outputTokens").or_else(|| s.get("output_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let cached_input_tokens = ls
        .and_then(|s| s.get("cachedInputTokens").or_else(|| s.get("cached_input_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let total_tokens = ls
        .and_then(|s| s.get("totalTokens").or_else(|| s.get("total_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
    let last_request_input_tokens = ls
        .and_then(|s| s.get("lastRequestInputTokens").or_else(|| s.get("last_request_input_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let last_request_output_tokens = ls
        .and_then(|s| s.get("lastRequestOutputTokens").or_else(|| s.get("last_request_output_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let last_request_cached_input_tokens = ls
        .and_then(|s| s.get("lastRequestCachedInputTokens").or_else(|| s.get("last_request_cached_input_tokens")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let last_request_latency_ms = ls
        .and_then(|s| s.get("lastRequestLatencyMs").or_else(|| s.get("last_request_latency_ms")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let total_latency_ms = ls
        .and_then(|s| s.get("totalLatencyMs").or_else(|| s.get("total_latency_ms")))
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let step_count = tool_calls.saturating_add(model_calls).max(turn_count);
    Some((
        task_id,
        TaskLiveTelemetry {
            semantic_stage,
            progress_note,
            started_at,
            last_activity_at,
            model,
            provider_id,
            step_count,
            model_calls: model_calls.max(turn_count),
            tool_calls,
            input_tokens,
            output_tokens,
            cached_input_tokens,
            total_tokens,
            last_request_input_tokens,
            last_request_output_tokens,
            last_request_cached_input_tokens,
            last_request_latency_ms,
            total_latency_ms,
        },
    ))
}

pub(crate) fn merge_task_live_telemetry(
    store: &mut UiV2AppStore,
    task_id: String,
    tele: TaskLiveTelemetry,
) {
    let entry = store.task_live_telemetry.entry(task_id).or_default();
    when(!tele.semantic_stage.is_empty(), || { entry.semantic_stage = tele.semantic_stage; });
    when(!tele.progress_note.is_empty(), || { entry.progress_note = tele.progress_note; });
    when(!tele.started_at.is_empty(), || { entry.started_at = tele.started_at; });
    when(!tele.last_activity_at.is_empty(), || { entry.last_activity_at = tele.last_activity_at; });
    when(!tele.model.is_empty(), || { entry.model = tele.model; });
    when(!tele.provider_id.is_empty(), || { entry.provider_id = tele.provider_id; });
    entry.step_count = entry.step_count.max(tele.step_count);
    entry.model_calls = entry.model_calls.max(tele.model_calls);
    entry.tool_calls = entry.tool_calls.max(tele.tool_calls);
    entry.input_tokens = entry.input_tokens.max(tele.input_tokens);
    entry.output_tokens = entry.output_tokens.max(tele.output_tokens);
    entry.cached_input_tokens = entry.cached_input_tokens.max(tele.cached_input_tokens);
    when(tele.last_request_input_tokens > 0, || {
        entry.last_request_input_tokens = tele.last_request_input_tokens;
        entry.last_request_output_tokens = tele.last_request_output_tokens;
        entry.last_request_cached_input_tokens = tele.last_request_cached_input_tokens;
    });
    when(tele.last_request_latency_ms > 0, || {
        entry.last_request_latency_ms = tele.last_request_latency_ms;
    });
    entry.total_latency_ms = entry.total_latency_ms.max(tele.total_latency_ms);
    entry.total_tokens = entry.total_tokens.max(tele.total_tokens);
}

pub(crate) fn hydrate_active_intakes(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("activeIntakes").and_then(Value::as_array) else {
        return;
    };
    let mut next = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(request_id) = str_or(item, "requestId", "request_id") else {
            continue;
        };
        let stage = str_or(item, "stage", "status")
            .unwrap_or("routing")
            .to_string();
        let Some(()) = (!matches!(stage.as_str(), "completed" | "failed" | "stopped"))
            .then_some(())
        else {
            continue;
        };
        let agent_key = str_or(item, "agentKey", "agent_key")
            .unwrap_or("")
            .to_string();
        let project_id = str_or(item, "projectId", "project_id").map(str::to_string);
        let attempt = item
            .get("attempt")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1);
        let task_id = str_or(item, "taskId", "task_id").map(str::to_string);
        let preview_text = str_or(item, "previewText", "text")
            .or_else(|| str_or(item, "input", "directive"))
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        let started_at = str_or(item, "startedAt", "started_at")
            .or_else(|| str_or(item, "createdAt", "updatedAt"))
            .unwrap_or("")
            .to_string();
        let session_id = ha_types::normalize_session_id(str_or(item, "sessionId", "session_id"));
        let error = str_or(item, "error", "errorMessage").map(str::to_string);
        next.push(ActiveIntakeEntry {
            request_id: request_id.to_string(),
            agent_key,
            session_id,
            project_id,
            stage,
            attempt,
            task_id,
            preview_text,
            started_at,
            error,
        });
    }
    store.active_intakes = next;
}

pub(crate) fn parse_agent_runtime_status(raw: &str) -> Option<ha_types::AgentRuntimeStatus> {
    let key = raw.trim().to_ascii_lowercase();
    let keys = ["busy", "idle", "offline"];
    let values = [
        ha_types::AgentRuntimeStatus::Busy,
        ha_types::AgentRuntimeStatus::Idle,
        ha_types::AgentRuntimeStatus::Offline,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
}

pub(crate) fn extract_task_runtime_status(outer: &Value) -> Option<(String, ha_types::AgentRuntimeStatus)> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let task_id = str_or(v, "taskId", "task_id")?.to_string();
    let rt_raw = str_or(outer, "runtimeStatus", "runtime_status")
        .or_else(|| str_or(v, "runtimeStatus", "runtime_status"))?;
    let rt = parse_agent_runtime_status(rt_raw)?;
    Some((task_id, rt))
}

pub(crate) fn hydrate_projection_runtime_statuses(store: &mut UiV2AppStore, val: &Value) {
    let Some(agents_obj) = val
        .get("projection")
        .and_then(|p| p.get("agents"))
        .and_then(Value::as_object)
    else {
        return;
    };
    let mut next = BTreeMap::new();
    for (ak, info) in agents_obj {
        on_some(str_or(info, "runtimeStatus", "runtime_status"), |rt_raw| { on_some(parse_agent_runtime_status(rt_raw), |rt| { next.insert(ak.clone(), rt); }); });
    }
    store.agent_runtime_status = next;
}

pub(crate) fn recompute_project_task_counts(store: &mut UiV2AppStore) {
    let tasks: Vec<ha_types::TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| !t.archived)
        .cloned()
        .collect();
    let task_rt = store.task_runtime_status.clone();
    let all_approvals = store.synthesized_and_inbox_approvals();
    for proj in &mut store.projects {
        let mut running = 0u32;
        let mut alert_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for t in &tasks {
            let Some(()) = ha_types::shared_task_in_project_scope(t, &proj.id)
                .then_some(())
            else {
                continue;
            };
            when(crate::ops::is_task_runtime_actively_working(
                t,
                task_rt.get(&t.task_id).copied(),
            ), || { running = running.saturating_add(1); });
            when(
                crate::ops::ui_task_needs_human_attention(t),
                || { alert_ids.insert(t.task_id.clone()); },
            );
        }
        for ap in &all_approvals {
            when(ap.project_id == proj.id
                || (!proj.name.is_empty()
                    && (ap.project_name == proj.name || ap.project_id == proj.name)), || { alert_ids.insert(ap.id.clone()); });
        }
        proj.running_count = running;
        proj.alert_count = alert_ids.len() as u32;
    }
    store.sync_session_completion_watermarks();
}

pub(crate) fn hydrate_meta(store: &mut UiV2AppStore, val: &Value) {
    on_some(str_or(val, "version", "daemonVersion"), |ver| { store.remote_flags.active_daemon_version = ver.to_string(); });
    on_some(str_or(val, "nodeId", "selfNodeId"), |nid| { when(store.conn.connected_host_id == "local" || store.conn.connected_host_id.is_empty(), || { store.conn.connected_host_id = nid.to_string(); });
        when(store.conn.account_handle == "本机守护进程", || { store.conn.account_handle = nid.to_string(); }); });
    on_some(str_or(val, "selfSourceRepoPath", "self_source_repo_path"), |path| {
        store.self_source_repo_path = Some(path.to_string());
    });
}

pub(crate) fn hydrate_startup_gate(store: &mut UiV2AppStore, val: &Value) {
    let gate = val.get("gate").unwrap_or(val);
    let paused = gate.get("paused").and_then(Value::as_bool).unwrap_or(false);
    when(paused, || {
        let reason = str_or(gate, "reason", "message")
            .unwrap_or("检测到频繁重启风暴，守护进程已临时暂停自动推理，请确认是否继续推理。")
            .to_string();
        store.startup_gate_reason = Some(reason);
    });
    when(!paused, || { store.startup_gate_reason = None; });
}

pub(crate) fn parse_agent_entries(
    proj_id: &str,
    agents_val: Option<&Value>,
) -> Vec<AgentSessionEntry> {
    let mut out = Vec::new();
    let Some(arr) = agents_val.and_then(Value::as_array) else {
        return out;
    };
    for a in arr {
        let Some(key) = a.get("key").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(()) = (!key.is_empty()).then_some(()) else { continue; };
        let role = a
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("explicit")
            .to_string();
        let name = a
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(key)
            .to_string();
        out.push(AgentSessionEntry {
            key: key.to_string(),
            role,
            name,
            project_id: proj_id.to_string(),
        });
    }
    out
}

pub(crate) fn hydrate_workspaces(store: &mut UiV2AppStore, val: &Value) {
    on_some(val.get("globalProjects").and_then(Value::as_array), |gp_arr| { let mut global_agents = Vec::new();
        for gp in gp_arr {
            let gid = gp.get("id").and_then(Value::as_str).unwrap_or("global");
            let parsed = parse_agent_entries(gid, gp.get("agents"));
            for a in parsed {
                when(a.role == "ceo", || { store.ceo_agent_key = a.key.clone(); });
                global_agents.push(a);
            }
        }
        when(!global_agents.is_empty(), || { store.global_agents = global_agents; }); });

    let Some(ws_arr) = val.get("workspaces").and_then(Value::as_array) else {
        return;
    };
    let mut next_workspaces = Vec::new();
    let mut next_projects = Vec::new();
    for ws in ws_arr {
        let ws_id = ws
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("ws")
            .to_string();
        let ws_name = ws
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let host_id = ws
            .get("machineId")
            .or_else(|| ws.get("machineName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("local")
            .to_string();
        let ws_cwd = ws.get("cwd").and_then(Value::as_str).unwrap_or("");
        let ws_cwd_base = ws_cwd
            .rsplit(|c| c == '/' || c == '\\')
            .find(|seg| !seg.is_empty())
            .unwrap_or("");
        let ws_group_name = mux2_lazy(
            !ws_name.is_empty(),
            || ws_name.clone(),
            || {
                mux2_lazy(
                    !ws_cwd_base.is_empty(),
                    || ws_cwd_base.to_string(),
                    || ws_id.clone(),
                )
            },
        );
        next_workspaces.push(WorkspaceEntryRow {
            id: ws_id.clone(),
            name: ws_group_name.clone(),
            cwd: ws_cwd.to_string(),
        });
        on_some(ws.get("projects").and_then(Value::as_array), |projs| {
            for (idx, p) in projs.iter().enumerate() {
                let id = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let Some(()) = (!id.is_empty()).then_some(()) else { continue; };
                let raw_proj_name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let name_locked = p
                    .get("nameLocked")
                    .or_else(|| p.get("name_locked"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let clean_proj_name = mux2_lazy(
                    name_locked,
                    || raw_proj_name.to_string(),
                    || raw_proj_name.strip_suffix("项目").map(str::trim).unwrap_or(raw_proj_name).to_string(),
                );
                let cwd = p
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(ws_cwd)
                    .to_string();
                let cwd_basename = cwd
                    .rsplit(|c| c == '/' || c == '\\')
                    .find(|seg| !seg.is_empty())
                    .unwrap_or("");
                let first_label = mux2_lazy(
                    !ws_name.is_empty(),
                    || ws_name.clone(),
                    || {
                        mux2_lazy(
                            !clean_proj_name.is_empty(),
                            || clean_proj_name.to_string(),
                            || {
                                mux2_lazy(
                                    !cwd_basename.is_empty(),
                                    || cwd_basename.to_string(),
                                    || id.to_string(),
                                )
                            },
                        )
                    },
                );
                let rest_label = mux2_lazy(
                    !clean_proj_name.is_empty(),
                    || clean_proj_name.clone(),
                    || {
                        mux2_lazy(
                            !ws_name.is_empty(),
                            || ws_name.clone(),
                            || {
                                mux2_lazy(
                                    !cwd_basename.is_empty(),
                                    || cwd_basename.to_string(),
                                    || id.to_string(),
                                )
                            },
                        )
                    },
                );
                let name = mux2_lazy(idx == 0 && !name_locked, || first_label, || rest_label);
                let paused = p.get("paused").and_then(Value::as_bool).unwrap_or(false);
                let high_concurrency = p
                    .get("highConcurrency")
                    .or_else(|| p.get("high_concurrency"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let max_concurrency = p
                    .get("maxConcurrency")
                    .or_else(|| p.get("max_concurrency"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(4);
                let berserk_mode = p
                    .get("berserkMode")
                    .or_else(|| p.get("berserk_mode"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let auto_dispatch_bugs_enabled = p
                    .get("autoDispatchBugsEnabled")
                    .or_else(|| p.get("auto_dispatch_bugs_enabled"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let auto_dispatch_idle_threshold = p
                    .get("autoDispatchIdleThreshold")
                    .or_else(|| p.get("auto_dispatch_idle_threshold"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(10);
                let auto_dispatch_cooldown_secs = p
                    .get("autoDispatchCooldownSecs")
                    .or_else(|| p.get("auto_dispatch_cooldown_secs"))
                    .and_then(Value::as_u64)
                    .unwrap_or(300);
                let mut agents = parse_agent_entries(id, p.get("agents"));
                let explicit_agent_key = agents
                    .iter()
                    .find(|a| a.role == "explicit")
                    .map(|a| a.key.clone())
                    .unwrap_or_else(|| format!("{id}:explicit"));
                when(agents.is_empty(), || { agents.push(AgentSessionEntry {
                        key: explicit_agent_key.clone(),
                        role: "explicit".to_string(),
                        name: "交互主 Agent".to_string(),
                        project_id: id.to_string(),
                    }); });
                let is_self_source = p
                    .get("isSelfSource")
                    .or_else(|| p.get("is_self_source"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let is_local = host_id == "local" || host_id == store.conn.connected_host_id;
                next_projects.push(WorkspaceProjectEntry {
                    id: id.to_string(),
                    name,
                    raw_name: raw_proj_name.to_string(),
                    workspace_id: ws_id.clone(),
                    workspace_group: ws_group_name.clone(),
                    host_id: host_id.clone(),
                    cwd,
                    pinned: is_local,
                    paused,
                    high_concurrency,
                    max_concurrency,
                    berserk_mode,
                    auto_dispatch_bugs_enabled,
                    auto_dispatch_idle_threshold,
                    auto_dispatch_cooldown_secs,
                    running_count: 0,
                    alert_count: 0,
                    explicit_agent_key,
                    is_self_source,
                    agents,
                });
            }
        });
    }

    on_some(val.get("projects").and_then(Value::as_array), |top_projs| {
        for p in top_projs {
            let id = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
            let already = id.is_empty() || next_projects.iter().any(|existing| existing.id == id);
            let Some(()) = (!already).then_some(()) else { continue; };
            let ws_id_ref = str_or(p, "workspaceId", "workspace_id").unwrap_or("");
            let matched_ws = next_workspaces.iter().find(|w| w.id == ws_id_ref);
            let ws_group_name = matched_ws
                .map(|w| w.name.clone())
                .unwrap_or_else(|| "默认工作区".to_string());
            let fallback_cwd = matched_ws.map(|w| w.cwd.as_str()).unwrap_or("");
            let raw_proj_name = p
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let name_locked = p
                .get("nameLocked")
                .or_else(|| p.get("name_locked"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let clean_proj_name = mux2_lazy(
                name_locked,
                || raw_proj_name.to_string(),
                || raw_proj_name.strip_suffix("项目").map(str::trim).unwrap_or(raw_proj_name).to_string(),
            );
            let cwd = p
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback_cwd)
                .to_string();
            let cwd_basename = cwd
                .rsplit(|c| c == '/' || c == '\\')
                .find(|seg| !seg.is_empty())
                .unwrap_or("");
            let name = mux2_lazy(
                !clean_proj_name.is_empty(),
                || clean_proj_name.clone(),
                || {
                    mux2_lazy(
                        !cwd_basename.is_empty(),
                        || cwd_basename.to_string(),
                        || id.to_string(),
                    )
                },
            );
            let paused = p.get("paused").and_then(Value::as_bool).unwrap_or(false);
            let high_concurrency = p
                .get("highConcurrency")
                .or_else(|| p.get("high_concurrency"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let max_concurrency = p
                .get("maxConcurrency")
                .or_else(|| p.get("max_concurrency"))
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(4);
            let berserk_mode = p
                .get("berserkMode")
                .or_else(|| p.get("berserk_mode"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let auto_dispatch_bugs_enabled = p
                .get("autoDispatchBugsEnabled")
                .or_else(|| p.get("auto_dispatch_bugs_enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let auto_dispatch_idle_threshold = p
                .get("autoDispatchIdleThreshold")
                .or_else(|| p.get("auto_dispatch_idle_threshold"))
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(10);
            let auto_dispatch_cooldown_secs = p
                .get("autoDispatchCooldownSecs")
                .or_else(|| p.get("auto_dispatch_cooldown_secs"))
                .and_then(Value::as_u64)
                .unwrap_or(300);
            let mut agents = parse_agent_entries(id, p.get("agents"));
            let explicit_agent_key = agents
                .iter()
                .find(|a| a.role == "explicit")
                .map(|a| a.key.clone())
                .unwrap_or_else(|| format!("{id}:explicit"));
            when(agents.is_empty(), || {
                agents.push(AgentSessionEntry {
                    key: explicit_agent_key.clone(),
                    role: "explicit".to_string(),
                    name: "交互主 Agent".to_string(),
                    project_id: id.to_string(),
                });
            });
            let host_id = str_or(p, "machineId", "machineName")
                .unwrap_or("local")
                .to_string();
            let is_self_source = p
                .get("isSelfSource")
                .or_else(|| p.get("is_self_source"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_local = host_id == "local" || host_id == store.conn.connected_host_id;
            next_projects.push(WorkspaceProjectEntry {
                id: id.to_string(),
                name,
                raw_name: raw_proj_name.to_string(),
                workspace_id: matched_ws.map(|w| w.id.clone()).unwrap_or_else(|| ws_id_ref.to_string()),
                workspace_group: ws_group_name,
                host_id,
                cwd,
                pinned: is_local,
                paused,
                high_concurrency,
                max_concurrency,
                berserk_mode,
                auto_dispatch_bugs_enabled,
                auto_dispatch_idle_threshold,
                auto_dispatch_cooldown_secs,
                running_count: 0,
                alert_count: 0,
                explicit_agent_key,
                is_self_source,
                agents,
            });
        }
    });

    on_some(str_or(val, "selfSourceRepoPath", "self_source_repo_path"), |path| {
        store.self_source_repo_path = Some(path.to_string());
    });
    store.workspaces = next_workspaces;
    store.projects = next_projects;
    let keep_global_ceo =
        store.active_project_id == "global" && store.scene == crate::PrimaryScene::CeoOriginHome;
    when(
        !store.projects.is_empty()
            && !keep_global_ceo
            && !store
                .projects
                .iter()
                .any(|p| p.id == store.active_project_id),
        || {
            let first_pid = store.projects[0].id.clone();
            let first_ak = store.projects[0].explicit_agent_key.clone();
            store.active_project_id = first_pid;
            when(store.scene == crate::PrimaryScene::ProjectExplicitSession, || {
                store.active_agent_key = first_ak.clone();
                queue_session_hydration(store, &first_ak);
            });
            store.sync_active_provider_model_from_scope_preserving_picker();
        },
    );
    recompute_project_task_counts(store);
}

pub(crate) fn hydrate_ui_state(store: &mut UiV2AppStore, val: &Value) {
    let state_val = val.get("state").unwrap_or(val);
    let restore_nav = !store.ui_state_user_navigated && !store.ui_state_url_pinned;
    let restore_prefs = !store.ui_state_user_mutated_prefs;
    store.ui_state_hydrated = true;

    let prev_ak = store.active_agent_key.clone();
    when(restore_nav, || {
        on_some(str_or(state_val, "activeProjectId", "active_project_id"), |pid| {
            let trimmed = pid.trim();
            when(!trimmed.is_empty(), || {
                store.active_project_id = trimmed.to_string();
            });
        });
        on_some(str_or(state_val, "activeAgentKey", "active_agent_key"), |ak| {
            let trimmed = ak.trim();
            when(!trimmed.is_empty(), || {
                store.active_agent_key = trimmed.to_string();
            });
        });
        on_some(str_or(state_val, "activeSessionId", "active_session_id"), |sid| {
            let trimmed = sid.trim();
            when(!trimmed.is_empty(), || {
                store.active_session_id = trimmed.to_string();
            });
        });
        on_some(
            state_val
                .get("activeSessionByAgent")
                .or_else(|| state_val.get("active_session_by_agent"))
                .and_then(Value::as_object),
            |obj| {
                let map: BTreeMap<String, String> = obj
                    .iter()
                    .filter_map(|(k, v)| {
                        let val_s = v.as_str()?.trim();
                        let key_s = k.trim();
                        (!key_s.is_empty() && !val_s.is_empty())
                            .then(|| (key_s.to_string(), val_s.to_string()))
                    })
                    .collect();
                store.active_session_by_agent = map;
            },
        );
        on_some(str_or(state_val, "activeCenterTab", "active_center_tab"), |tab| {
            let trimmed = tab.trim();
            when(!trimmed.is_empty(), || {
                store.active_center_tab = trimmed.to_string();
            });
        });
        let is_ceo = store.active_agent_key == store.ceo_agent_key
            || store.active_agent_key.eq_ignore_ascii_case("global:ceo");
        store.scene = mux2_lazy(
            is_ceo,
            || crate::PrimaryScene::CeoOriginHome,
            || crate::PrimaryScene::ProjectExplicitSession,
        );
        when(is_ceo, || {
            store.active_project_id = "global".to_string();
        });
    });
    when(restore_prefs, || {
        on_some(
            state_val
                .get("techMasterModeAgents")
                .or_else(|| state_val.get("tech_master_mode_agents"))
                .and_then(Value::as_array),
            |arr| {
                store.tech_master_mode_agents = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(UiV2AppStore::canonical_interactive_mode_key)
                    .collect();
            },
        );
        on_some(
            state_val
                .get("expandedHistoryProjects")
                .or_else(|| state_val.get("expanded_history_projects"))
                .and_then(Value::as_array),
            |arr| {
                store.expanded_history_projects = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
            },
        );
        let expanded_opt = state_val
            .get("expandedFolds")
            .or_else(|| state_val.get("expanded_folds"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "composer_more" && !s.starts_with("proj_menu:"))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            });
        let collapsed_opt = state_val
            .get("collapsedFolds")
            .or_else(|| state_val.get("collapsed_folds"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "composer_more" && !s.starts_with("proj_menu:"))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            });
        when(expanded_opt.is_some() || collapsed_opt.is_some(), || {
            store.folds.restore_keys(
                expanded_opt.unwrap_or_default(),
                collapsed_opt.unwrap_or_default(),
            );
        });
        on_some(
            state_val
                .get("leftSidebarCollapsed")
                .or_else(|| state_val.get("left_sidebar_collapsed"))
                .and_then(Value::as_bool),
            |collapsed| {
                store.drawer.left_sidebar_collapsed = collapsed;
            },
        );
    });
    store.sync_active_provider_model_from_scope_preserving_picker();
    when(restore_nav, || {
        let tab = store.active_center_tab.clone();
        when(tab != "session" && tab != "approvals" && !tab.is_empty(), || {
            store.drawer.active_panel_tab = tab.clone();
            store.drawer.drawer_kind = crate::ops::DrawerKind::ProjectOrGlobalPanel;
            on_panel_opened(store, &tab);
        });
        let ak_changed = store.active_agent_key != prev_ak;
        when(ak_changed, || {
            let next_ak = store.active_agent_key.clone();
            queue_session_hydration(store, &next_ak);
        });
    });
}

pub(crate) fn display_cluster_role_label(raw: &str) -> &'static str {
    mux::mux2(raw == "active_ceo", "Active CEO", "Node Master")
}

pub(crate) fn hydrate_nodes_and_metrics(store: &mut UiV2AppStore, val: &Value) {
    let Some(nodes_arr) = val.get("nodes").and_then(Value::as_array) else {
        return;
    };
    let is_full_registry = val.get("storagePool").is_some()
        || nodes_arr.iter().any(|n| n.get("nodeType").is_some());
    mux::mux2_lazy(
        is_full_registry,
        (store, val, nodes_arr),
        |(store, val, nodes_arr)| hydrate_full_node_registry(store, val, nodes_arr),
        |(store, _val, nodes_arr)| hydrate_legacy_node_metrics(store, nodes_arr),
    );
}

fn hydrate_full_node_registry(store: &mut UiV2AppStore, val: &Value, nodes_arr: &[Value]) {

        store.active_ceo_node_id = val
            .get("activeCeoNodeId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        store.has_active_ceo = val
            .get("hasActiveCeo")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| store.active_ceo_node_id.is_some());
        store.can_mutate_global_registry = val
            .get("canMutateGlobalRegistry")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        on_some(val.get("storagePool"), |sp| {
            let mut proj_ov = Vec::new();
            on_some(sp.get("projectOverrides").and_then(Value::as_object), |map| {
                for (k, v) in map {
                    on_some(v.as_str(), |nid| {
                        proj_ov.push((k.clone(), nid.to_string()));
                    });
                }
            });
            let resolved = sp.get("resolvedDefault").filter(|v| !v.is_null());
            let alert = sp.get("failClosedAlert").filter(|v| !v.is_null());
            store.storage_pool = StoragePoolUiState {
                global_default_node_id: sp
                    .get("globalDefaultNodeId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                project_overrides: proj_ov,
                resolved_default_node_id: resolved
                    .and_then(|r| r.get("nodeId"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                resolved_default_name: resolved
                    .and_then(|r| r.get("displayName"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                resolved_scope: resolved
                    .and_then(|r| r.get("scope"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                fail_closed_node_id: alert
                    .and_then(|a| a.get("nodeId"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                fail_closed_scope: alert
                    .and_then(|a| a.get("scope"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            };
        });

        let prev_metrics: std::collections::BTreeMap<String, (String, String)> = store
            .node_metrics
            .iter()
            .map(|m| (m.host_id.clone(), (m.cpu_mem_label.clone(), m.status_label.clone())))
            .collect();
        let mut reg_rows = Vec::with_capacity(nodes_arr.len());
        for n in nodes_arr {
            let node_id = n.get("nodeId").and_then(Value::as_str).unwrap_or("").trim();
            let Some(()) = (!node_id.is_empty()).then_some(()) else {
                continue;
            };
            let is_self = n.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
            let raw_role = n
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or(mux::mux2(is_self, "active_ceo", "node_master"));
            let display_name = n
                .get("displayName")
                .or_else(|| n.get("nickname"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(node_id)
                .to_string();
            let online = n.get("online").and_then(Value::as_bool).unwrap_or(false);
            let services: Vec<String> = n
                .get("services")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let storage_spec = n.get("storageSpec").filter(|v| !v.is_null());
            let storage_protocols: Vec<String> = storage_spec
                .and_then(|s| s.get("protocols"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let (prev_cpu, prev_status) = prev_metrics
                .get(node_id)
                .cloned()
                .unwrap_or_else(|| {
                    (
                        mux::mux2_owned(online, "在线就绪".to_string(), "离线".to_string()),
                        mux::mux2_owned(online, "正常".to_string(), "离线".to_string()),
                    )
                });
            reg_rows.push(NodeRegistryRow {
                node_id: node_id.to_string(),
                display_name,
                role: raw_role.to_string(),
                role_label: display_cluster_role_label(raw_role).to_string(),
                is_self,
                online,
                has_human_agent: n.get("hasHumanAgent").and_then(Value::as_bool).unwrap_or(false),
                is_manual: n.get("isManual").and_then(Value::as_bool).unwrap_or(false),
                has_override: n.get("hasOverride").and_then(Value::as_bool).unwrap_or(false),
                archived: n.get("archived").and_then(Value::as_bool).unwrap_or(false),
                node_type: n.get("nodeType").and_then(Value::as_str).unwrap_or("host").to_string(),
                platform: n.get("platform").and_then(Value::as_str).unwrap_or("unknown").to_string(),
                services,
                agent_tier: n
                    .get("agentTier")
                    .and_then(Value::as_str)
                    .unwrap_or("tier0_remote_exec_only")
                    .to_string(),
                note: n.get("note").and_then(Value::as_str).unwrap_or("").to_string(),
                has_storage: storage_spec.is_some(),
                storage_protocols,
                storage_mount_hint: storage_spec
                    .and_then(|s| s.get("mountHint"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                storage_priority: storage_spec
                    .and_then(|s| s.get("priority"))
                    .and_then(Value::as_u64)
                    .unwrap_or(100) as u32,
                is_global_default_storage: n
                    .get("isGlobalDefaultStorage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                probe_latency_ms: n.get("probeLatencyMs").and_then(Value::as_u64),
                probe_host: n.get("probeHost").and_then(Value::as_str).unwrap_or("").to_string(),
                probe_port: n.get("probePort").and_then(Value::as_u64).map(|p| p as u16),
                endpoint_url: n.get("endpointUrl").and_then(Value::as_str).unwrap_or("").to_string(),
                cpu_mem_label: prev_cpu,
                status_label: prev_status,
            });
        }
        store.node_registry = reg_rows;
        let sel_valid = store
            .selected_node_id
            .as_deref()
            .is_some_and(|sid| store.node_registry.iter().any(|r| r.node_id == sid));
        let previous_selected = store.selected_node_id.take();
        store.selected_node_id = mux::mux2_owned(
            sel_valid,
            previous_selected,
            store
                .node_registry
                .iter()
                .find(|r| !r.archived)
                .map(|r| r.node_id.clone()),
        );
}

fn hydrate_legacy_node_metrics(store: &mut UiV2AppStore, nodes_arr: &[Value]) {
    let mut hosts = Vec::new();
    let mut metric_rows = Vec::new();

    for n in nodes_arr {
        let node_id = n
            .get("nodeId")
            .and_then(Value::as_str)
            .unwrap_or("local")
            .trim();
        let Some(()) = (!node_id.is_empty()).then_some(()) else { continue; };
        let is_self = n.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
        let role = n
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or(mux2_lazy(is_self, || { "active_ceo" }, || { "node" }));
        let name = n
            .get("nickname")
            .or_else(|| n.get("displayName"))
            .or_else(|| n.get("machineName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(node_id)
            .to_string();
        let strip_host = |raw: &str| -> String {
            let clean = raw
                .split("://")
                .nth(1)
                .unwrap_or(raw)
                .split('/')
                .next()
                .unwrap_or(raw)
                .split(':')
                .next()
                .unwrap_or("")
                .trim();
            pipeline_runtime::operators::mux::mux2_owned(
                crate::micro_chips::endpoint_account::is_loopback_or_empty_host(clean),
                String::new(),
                clean.to_string(),
            )
        };
        let mut tailscale_host = n
            .get("tailscaleUrl")
            .or_else(|| n.get("tailscaleIp"))
            .and_then(Value::as_str)
            .map(strip_host)
            .unwrap_or_default();
        let mut lan_host = n
            .get("lanUrl")
            .or_else(|| n.get("lanIp"))
            .and_then(Value::as_str)
            .map(strip_host)
            .unwrap_or_default();
        let fallback_host = (tailscale_host.is_empty() && lan_host.is_empty())
            .then(|| {
                n.get("endpointUrl")
                    .and_then(Value::as_str)
                    .map(strip_host)
            })
            .flatten()
            .unwrap_or_default();
        let fallback_is_tailscale = fallback_host.starts_with("100.");
        let fallback_is_lan = !fallback_is_tailscale && !fallback_host.is_empty();
        tailscale_host = pipeline_runtime::operators::mux::mux2_owned(
            fallback_is_tailscale,
            fallback_host.clone(),
            tailscale_host,
        );
        lan_host = pipeline_runtime::operators::mux::mux2_owned(
            fallback_is_lan,
            fallback_host,
            lan_host,
        );
        let online = n.get("online").and_then(Value::as_bool).unwrap_or(true);

        when(is_self, || { on_some(n
                .get("powerMode")
                .and_then(|pm| pm.get("enabled"))
                .and_then(Value::as_bool), |pm_en| { store.remote_flags.low_power_mode = pm_en; });
            store.conn.connected_host_id = node_id.to_string();
            when(store.conn.account_handle == "本机守护进程" || store.conn.account_handle == "local", || { store.conn.account_handle = name.clone(); }); });

        let cpu_mem_label = mux_opt_lazy(
            n.get("metrics"),
            |m| {
                let cpu_pct = m
                    .get("cpuUsagePct")
                    .or_else(|| m.get("cpuPercent"))
                    .and_then(value_as_u64_rounded);
                let cores = m.get("cpuCores").and_then(Value::as_u64).unwrap_or(0);
                let mem_used = m
                    .get("memory")
                    .and_then(|mm| mm.get("usedBytes"))
                    .or_else(|| m.get("memoryUsedBytes"))
                    .and_then(Value::as_u64);
                let mem_total = m
                    .get("memory")
                    .and_then(|mm| mm.get("totalBytes"))
                    .or_else(|| m.get("memoryTotalBytes"))
                    .and_then(Value::as_u64);
                let cpu_part = mux_opt_lazy(
                    cpu_pct,
                    |pct| format!("CPU {pct}%"),
                    || {
                        mux2_lazy(
                            cores > 0,
                            || format!("{cores} 核"),
                            || "CPU 在线".to_string(),
                        )
                    },
                );
                let mem_pair = mem_used.zip(mem_total).filter(|(_, t)| *t > 0);
                mux_opt_lazy(
                    mem_pair,
                    |(u, t)| {
                        format!(
                            "{cpu_part} · {} / {} GB",
                            fmt_bytes_gb_int(u),
                            fmt_bytes_gb_int(t)
                        )
                    },
                    || cpu_part.clone(),
                )
            },
            || {
                mux2_lazy(
                    online,
                    || "在线就绪".to_string(),
                    || "离线".to_string(),
                )
            },
        );

        let pwr_on = n
            .get("powerMode")
            .and_then(|pm| pm.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let status_label = mux2_lazy(
            !online,
            || "离线".to_string(),
            || {
                mux2_lazy(
                    pwr_on,
                    || "低功耗节流".to_string(),
                    || "正常".to_string(),
                )
            },
        );

        let role_label = display_cluster_role_label(role);
        metric_rows.push(NodeMetricRow {
            host_id: node_id.to_string(),
            display_name: name.clone(),
            role_label: role_label.to_string(),
            cpu_mem_label: cpu_mem_label.clone(),
            status_label: status_label.clone(),
            online,
        });

        hosts.push(DiscoveredHostNode {
            host_id: node_id.to_string(),
            display_name: name,
            lease_role_label: role_label.to_string(),
            tailscale_host,
            lan_host,
            online,
            is_self,
        });

        on_some(
            store.node_registry.iter_mut().find(|r| r.node_id == node_id),
            |reg| {
                reg.cpu_mem_label = cpu_mem_label;
                reg.status_label = status_label;
                reg.online = online;
                reg.role_label = role_label.to_string();
            },
        );
    }

    store.hosts = hosts;
    store.node_metrics = metric_rows;
}

fn parse_provider_pool_entry(p: &Value) -> Option<ProviderPoolOption> {
    let id = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
    let Some(()) = (!(id.is_empty())).then_some(()) else { return None; };
    let label = p
        .get("label")
        .or_else(|| p.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(id)
        .to_string();
    let mut models = Vec::new();
    on_some(p
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty()), |m| { models.push(m.to_string()); });
    on_some(p.get("models").and_then(Value::as_array), |marr| { for mv in marr {
            on_some(mv
                .as_str()
                .or_else(|| mv.get("id").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty()), |ms| { when(!models.iter().any(|x| x == ms), || { models.push(ms.to_string()); }); });
        } });
    let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let authorized = p
        .get("authorized")
        .and_then(Value::as_bool)
        .unwrap_or(enabled);
    let healthy = enabled && authorized;
    let kind = p
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("http")
        .to_string();
    let protocol = p
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("responses")
        .to_string();
    let base_url = p
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let max_tokens = p
        .get("maxTokens")
        .and_then(Value::as_u64)
        .unwrap_or(32_768);
    let effort = p
        .get("effort")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let max_k = max_tokens / 1024;
    let quota_note = mux2_lazy(
        !enabled,
        || format!("{kind} · 已停用 · {max_k}K"),
        || {
            mux2_lazy(
                authorized,
                || format!("{kind} · 在线可用 · max {max_k}K"),
                || format!("{kind} · 待 OAuth 授权 · max {max_k}K"),
            )
        },
    );
    Some(ProviderPoolOption {
        id: id.to_string(),
        label,
        kind,
        protocol,
        base_url,
        enabled,
        max_tokens,
        models,
        effort,
        healthy,
        quota_note,
    })
}

fn parse_role_routing_map(val: Option<&Value>) -> BTreeMap<String, RoleRoutingSlot> {
    let mut map = BTreeMap::new();
    let Some(obj) = val.and_then(Value::as_object) else {
        return map;
    };
    for (role, slot_val) in obj {
        let provider = str_or(slot_val, "provider", "providerId")
            .unwrap_or("")
            .to_string();
        let model = str_or(slot_val, "model", "modelId")
            .unwrap_or("")
            .to_string();
        let effort = str_or(slot_val, "effort", "reasoningEffort")
            .unwrap_or("")
            .to_string();
        let failover_strategy = str_or(slot_val, "failoverStrategy", "failover_strategy")
            .unwrap_or("on_failure")
            .to_string();
        let fallback_provider = str_or(slot_val, "fallbackProvider", "fallback_provider")
            .unwrap_or("")
            .to_string();
        let fallback_model = str_or(slot_val, "fallbackModel", "fallback_model")
            .unwrap_or("")
            .to_string();
        map.insert(
            role.clone(),
            RoleRoutingSlot {
                provider,
                model,
                effort,
                failover_strategy,
                fallback_provider,
                fallback_model,
            },
        );
    }
    map
}

pub(crate) fn hydrate_providers_config(store: &mut UiV2AppStore, val: &Value) {
    let apply_routing = store.provider_config_writes_in_flight == 0;
    on_some(
        val.get("pool")
            .or_else(|| val.get("providers"))
            .and_then(Value::as_array),
        |arr| {
            let mut pool = Vec::with_capacity(arr.len());
            for p in arr {
                on_some(parse_provider_pool_entry(p), |opt| {
                    pool.push(opt);
                });
            }
            store.provider_pool = pool;
        },
    );
    when(apply_routing, || {
        let def_prov = str_or(val, "defaultProvider", "defaultProviderId").unwrap_or("");
        let def_model = str_or(val, "defaultModel", "defaultModelId").unwrap_or("");
        when(!def_prov.is_empty(), || {
            store.default_provider_id = def_prov.to_string();
        });
        when(!def_model.is_empty(), || {
            store.default_model_id = def_model.to_string();
        });
        on_some(
            str_or(val, "defaultFallbackProvider", "default_fallback_provider"),
            |fbp| {
                store.default_fallback_provider = fbp.trim().to_string();
            },
        );
        on_some(
            str_or(val, "defaultFallbackModel", "default_fallback_model"),
            |fbm| {
                store.default_fallback_model = fbm.trim().to_string();
            },
        );
        when(val.get("subagentDefaults").is_some(), || {
            store.role_routing = parse_role_routing_map(val.get("subagentDefaults"));
        });
        on_some(
            val.get("projectOverrides").and_then(Value::as_object),
            |po_obj| {
                let mut overrides = BTreeMap::new();
                for (pid, pval) in po_obj {
                    let dp = str_or(pval, "defaultProvider", "default_provider")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let dm = str_or(pval, "defaultModel", "default_model")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let dfp = str_or(pval, "defaultFallbackProvider", "default_fallback_provider")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let dfm = str_or(pval, "defaultFallbackModel", "default_fallback_model")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let dfs = str_or(pval, "defaultFailoverStrategy", "default_failover_strategy")
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let sub = parse_role_routing_map(pval.get("subagentDefaults"));
                    overrides.insert(
                        pid.clone(),
                        crate::store::ProjectProviderOverrideState {
                            default_provider: dp,
                            default_model: dm,
                            default_fallback_provider: dfp,
                            default_fallback_model: dfm,
                            default_failover_strategy: dfs,
                            subagent_defaults: sub,
                        },
                    );
                }
                store.project_provider_overrides = overrides;
            },
        );
    });
    store.sync_active_provider_model_from_scope_preserving_picker();
}

pub(crate) fn hydrate_runtime_and_tasks(store: &mut UiV2AppStore, val: &Value) {
    on_some(val.get("contextWindowTokens").and_then(Value::as_u64), |win| { store.provider_model.context_limit_tokens = u32::try_from(win).unwrap_or(262_144); });
    on_some(val.get("busyInputMode").and_then(Value::as_str), |bm| { store.busy_input_mode = bm.to_string(); });
    on_some(str_or(val, "sandboxMode", "mode"), |mode| { store.provider_model.turbo_enabled = mode.eq_ignore_ascii_case("turbo"); });
    on_some(val
        .get("pauseState")
        .and_then(|ps| ps.get("paused").or_else(|| ps.get("globalPaused")))
        .and_then(Value::as_bool), |paused| { store.remote_flags.global_paused = paused; });

    let def_prov = val
        .get("defaultProvider")
        .and_then(Value::as_str)
        .unwrap_or("");
    let def_model = val
        .get("defaultModel")
        .and_then(Value::as_str)
        .unwrap_or("");
    when(store.provider_config_writes_in_flight == 0, || {
        when(!def_prov.is_empty(), || { store.default_provider_id = def_prov.to_string(); });
        when(!def_model.is_empty(), || { store.default_model_id = def_model.to_string(); });
    });

    on_some(val.get("providers").and_then(Value::as_array), |provs| { let mut pool = Vec::new();
        for p in provs {
            on_some(parse_provider_pool_entry(p), |opt| { pool.push(opt); });
        }
        when(!pool.is_empty() && store.provider_pool.is_empty(), || { store.provider_pool = pool; }); });
    store.sync_active_provider_model_from_scope_preserving_picker();

    on_some(val.get("patrolJobs").and_then(Value::as_array), |pjobs| { hydrate_patrol_array(store, pjobs); });
    on_some(val.get("pendingTimers").and_then(Value::as_array), |timers| { hydrate_pending_timers(store, timers); });

    hydrate_active_intakes(store, val);
    hydrate_projection_runtime_statuses(store, val);

    let is_active_slice = val.get("tasks").is_none() && val.get("activeTasks").is_some();
    let arr_opt = val
        .get("tasks")
        .or_else(|| val.get("activeTasks"))
        .and_then(Value::as_array);
    let Some(arr) = arr_opt else {
        recompute_project_task_counts(store);
        return;
    };
    let seq = val.get("tasksVersion").and_then(Value::as_u64);
    let applied = hydrate_task_slice(store, val, arr, is_active_slice, seq);
    when(applied, || { recompute_project_task_counts(store); });
    store.reconcile_interactive_mode_from_live_tasks();
    let pending_agent = store.pending_submission.as_ref().map(|p| p.agent_key.clone());
    on_some(pending_agent, |pending_ak| {
        let has_live_for_ak = store
            .active_intakes
            .iter()
            .any(|i| i.agent_key == pending_ak)
            || store.sse_store.tasks().values().any(|t| {
                !t.archived
                    && t.status.is_live()
                    && (t.agent_key.as_deref() == Some(pending_ak.as_str())
                        || t.current_owner.as_deref() == Some(pending_ak.as_str()))
            });
        when(has_live_for_ak, || { store.pending_submission = None; });
    });
    queue_active_session_live_journal(store);
}

/// Applies a task slice from an HTTP snapshot/status response to the authoritative store.
/// Returns `false` (and mutates nothing) when the response carries a stale `tasksVersion`.
fn hydrate_task_slice(
    store: &mut UiV2AppStore,
    val: &Value,
    arr: &[Value],
    is_active_slice: bool,
    seq: Option<u64>,
) -> bool {
    // Stale HTTP watermarks (a slow-polled older snapshot landing after a newer SSE/HTTP update)
    // must never roll back task state or runtime telemetry.
    let stale = seq.is_some_and(|v| v < store.sse_store.last_tasks_version());
    pipeline_runtime::operators::mux::mux2_lazy(
        stale,
        (store, val, arr, is_active_slice, seq),
        |_| false,
        |(store, val, arr, is_active_slice, seq)| {
            let mut parsed = Vec::new();
            let mut next_task_rt = BTreeMap::new();
            for item in arr {
                on_some(extract_task_live_telemetry(item), |(tid, tele)| { merge_task_live_telemetry(store, tid, tele); });
                on_some(extract_task_runtime_status(item), |(tid, rt)| { next_task_rt.insert(tid, rt); });
                on_some(project_task_snapshot_value(item), |snap| { parsed.push(snap); });
            }
            store.live_tasks_hydrated = true;
            let truncated_task_page = val
                .get("tasksHasMore")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || val
                    .get("tasksTotal")
                    .and_then(Value::as_u64)
                    .is_some_and(|total| total > parsed.len() as u64);
            // A truncated page only carries runtime status for the tasks on that page; wiping the
            // whole map drops Idle/Offline markers for tasks beyond the page and flips them to busy.
            pipeline_runtime::operators::mux::mux2_lazy(
                truncated_task_page,
                (&mut *store, next_task_rt),
                |(st, task_rt)| {
                    for (tid, rt) in task_rt {
                        st.task_runtime_status.insert(tid, rt);
                    }
                },
                |(st, task_rt)| {
                    st.task_runtime_status = task_rt;
                },
            );
            pipeline_runtime::operators::mux::mux2_lazy(
                is_active_slice,
                (&mut *store, parsed),
                |(st, tasks)| st.sse_store.reconcile_active_tasks(seq, tasks),
                |(st, tasks)| {
                    pipeline_runtime::operators::mux::mux2_lazy(
                        truncated_task_page,
                        (st, tasks),
                        // `/api/runtime/status?includeTasks=true&limit=150` returns only the latest page.
                        // Wiping absent tasks drops older waiting tasks and makes pending-approval UI flicker
                        // between present and empty as concurrent snapshot/runtime responses land.
                        |(st, tasks)| st.sse_store.merge_tasks(seq, tasks),
                        |(st, tasks)| st.sse_store.replace_all_tasks(seq, tasks),
                    )
                },
            );
            true
        },
    )
}

pub(crate) fn hydrate_patrol_array(store: &mut UiV2AppStore, pjobs: &[Value]) {
    let mut rows = Vec::new();
    let mut patrol_counts: BTreeMap<String, usize> = BTreeMap::new();
    for j in pjobs {
        let jid = str_or(j, "jobId", "id").map(str::to_string);
        let name = str_or(j, "name", "id").unwrap_or("定时巡检");
        let status = str_or(j, "status", "lastOutcome").unwrap_or("active");
        let enabled = j.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let pid = str_or(j, "projectId", "project_id").unwrap_or("global");
        when(enabled, || {
            let entry = patrol_counts.entry(pid.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
        });
        let interval = j
            .get("intervalSecs")
            .and_then(Value::as_u64)
            .map(|s| format!("{s}s"))
            .unwrap_or_else(|| "周期".to_string());
        let healthy = status != "failed" && status != "error";
        rows.push(PatrolStatusRow {
            job_id: jid,
            title: format!("{name} ({interval})"),
            subtitle: status.to_string(),
            dot: mux2_lazy(healthy, || { DotSemantic::Normal }, || { DotSemantic::Abnormal }),
        });
    }
    store.scheduled_patrol_counts_by_project = patrol_counts;
    rows.extend(
        store
            .patrol_items
            .drain(..)
            .filter(|r| r.job_id.is_none()),
    );
    store.patrol_items = rows;
}

pub(crate) fn hydrate_pending_timers(store: &mut UiV2AppStore, timers: &[Value]) {
    let mut timer_counts: BTreeMap<String, usize> = BTreeMap::new();
    for t in timers {
        let holder = str_or(t, "holderAgent", "holder_agent").unwrap_or("");
        let pid = str_or(t, "projectId", "project_id")
            .unwrap_or_else(|| ha_types::project_id_from_agent_key(holder));
        let clean_pid = mux2_lazy(pid.trim().is_empty(), || "global", || pid.trim());
        let entry = timer_counts.entry(clean_pid.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    store.scheduled_timer_counts_by_project = timer_counts;
}

pub(crate) fn hydrate_patrol_jobs(store: &mut UiV2AppStore, val: &Value) {
    on_some(val
        .get("jobs")
        .and_then(Value::as_array)
        .or_else(|| val.as_array()), |arr| { hydrate_patrol_array(store, arr); });
    when(val.get("events").is_some(), || { super::hydrate_extras::hydrate_patrol_events(store, val); });
}

fn ingest_single_approval_item(
    store: &mut UiV2AppStore,
    items: &mut Vec<ApprovalInboxItem>,
    it: &Value,
    default_ticket_id: &str,
    default_proj_id: &str,
    default_proj_name: &str,
    default_issued_by: &str,
    default_origin: &str,
) {
    let task_id = str_or(it, "taskId", "task_id").unwrap_or("");
    let snap_needs_human = store
        .sse_store
        .get_task(task_id)
        .map(|snap| !snap.archived && crate::ops::is_human_decision_required(snap));
    // TaskSnapshot (TASK_ATTENTION_CLASS_TABLE) is authoritative whenever it is loaded;
    // only fall back to the inbox item's own `requiresHuman` JSON when no snapshot exists.
    let needs_human = snap_needs_human.unwrap_or_else(|| {
        !(it.get("requiresHuman").and_then(Value::as_bool) == Some(false)
            && str_or(it, "currentApprover", "current_approver").is_some_and(|ca| ca != "human"))
    });
    let skip = task_id.is_empty()
        || !needs_human
        || items.iter().any(|existing| existing.id == task_id);
    when(!skip, || {
        let ticket_id = str_or(it, "ticketKey", "ticketId")
            .unwrap_or(default_ticket_id)
            .to_string();
        let proj_id = str_or(it, "projectId", "project_id")
            .unwrap_or(default_proj_id)
            .to_string();
        let proj_name = str_or(it, "projectName", "project_name")
            .map(str::to_string)
            .unwrap_or_else(|| {
                mux2_lazy(
                    !default_proj_name.is_empty() && default_proj_name != default_proj_id,
                    || default_proj_name.to_string(),
                    || store.project_display_name(Some(&proj_id), str_or(it, "agentKey", "requestedBy")),
                )
            });
        let issued_by = str_or(it, "issuedBy", "requestedBy")
            .or_else(|| str_or(it, "agentKey", "agent_key"))
            .unwrap_or(default_issued_by)
            .to_string();
        let origin_initiator = str_or(it, "originInitiator", "origin_initiator")
            .unwrap_or_else(|| mux2_lazy(!default_origin.is_empty(), || default_origin, || issued_by.as_str()))
            .to_string();
        let is_ceo_initiated = ha_types::is_global_project(&proj_id);
        let raw_kind = str_or(it, "kind", "approvalKind").unwrap_or("");
        let kind_lbl = str_or(it, "kindLabel", "kind_label").unwrap_or_else(|| {
            mux2_lazy(
                raw_kind.eq_ignore_ascii_case("permission"),
                || "权限审批",
                || "待审批",
            )
        });
        let reason = str_or(it, "reason", "question")
            .or_else(|| str_or(it, "title", "directive"))
            .unwrap_or(task_id)
            .to_string();
        let title = str_or(it, "title", "directive")
            .map(str::to_string)
            .unwrap_or_else(|| reason.clone());
        let options: Vec<String> = it
            .get("options")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| {
                        v.as_str()
                            .or_else(|| str_or(v, "label", "value"))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let hint = str_or(it, "requestedByLabel", "requested_by_label")
            .map(str::to_string)
            .unwrap_or_else(|| {
                mux2_lazy(
                    !issued_by.is_empty(),
                    || store.session_display_label(&issued_by),
                    || "待人工裁决".to_string(),
                )
            });
        let multi_select = it
            .get("multiSelect")
            .or_else(|| it.get("multi_select"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let workspace_cwd = str_or(it, "workspaceCwd", "workspace_cwd")
            .unwrap_or("")
            .to_string();
        store.approval_extra_meta.insert(
            task_id.to_string(),
            crate::store::ApprovalExtraMeta {
                multi_select,
                workspace_cwd,
            },
        );
        on_some(
            it.get("auditAdvice").or_else(|| it.get("audit_advice")),
            |adv| {
                let status = str_or(adv, "status", "state").unwrap_or("done").to_string();
                let verdict = str_or(adv, "verdict", "decision").unwrap_or("").to_string();
                let advice = str_or(adv, "advice", "summary")
                    .or_else(|| str_or(adv, "reason", "message"))
                    .unwrap_or("")
                    .to_string();
                when(!advice.is_empty() || status == "running", || {
                    store.approval_audit_advice.insert(
                        task_id.to_string(),
                        crate::store::ApprovalAuditAdvice {
                            status,
                            verdict,
                            advice,
                        },
                    );
                });
            },
        );
        items.push(ApprovalInboxItem {
            id: task_id.to_string(),
            ticket_id,
            project_id: proj_id,
            project_name: proj_name,
            issued_by,
            origin_initiator,
            is_ceo_initiated,
            kind_tag: format!("[{kind_lbl}]"),
            title,
            reason,
            options,
            reviewer_hint: hint,
        });
    });
}

pub(crate) fn hydrate_approvals_inbox(store: &mut UiV2AppStore, val: &Value) {
    let mut items = Vec::new();
    on_some(val.get("tickets").and_then(Value::as_array), |tickets| {
        for tkt in tickets {
            let ticket_id = str_or(tkt, "ticketKey", "ticketId").unwrap_or("TKT");
            let tkt_proj_id = str_or(tkt, "projectId", "project_id").unwrap_or("global");
            let tkt_proj_name = str_or(tkt, "projectName", "project_name").unwrap_or(tkt_proj_id);
            let tkt_issued_by = str_or(tkt, "issuedBy", "requestedBy").unwrap_or("");
            let tkt_origin = str_or(tkt, "originInitiator", "origin_initiator").unwrap_or("");
            on_some(tkt.get("items").and_then(Value::as_array), |sub_items| {
                for it in sub_items {
                    ingest_single_approval_item(
                        store,
                        &mut items,
                        it,
                        ticket_id,
                        tkt_proj_id,
                        tkt_proj_name,
                        tkt_issued_by,
                        tkt_origin,
                    );
                }
            });
        }
    });
    on_some(
        val.get("items")
            .and_then(Value::as_array)
            .or_else(|| val.as_array()),
        |flat_items| {
            for it in flat_items {
                ingest_single_approval_item(
                    store,
                    &mut items,
                    it,
                    "LIVE",
                    "global",
                    "",
                    "",
                    "",
                );
            }
        },
    );
    let prev_ids: std::collections::HashSet<String> =
        store.approval_items.iter().map(|it| it.id.clone()).collect();
    let prev_selected: std::collections::HashSet<String> =
        store.approval_selection.selected_ids().into_iter().collect();
    store.approval_selection.clear();
    for it in &items {
        let should_select = mux2_lazy(prev_ids.contains(&it.id), || { prev_selected.contains(&it.id) }, || { true });
        when(should_select, || { store.approval_selection.toggle(&it.id); });
    }
    store.approval_items = items;
    recompute_project_task_counts(store);
}
