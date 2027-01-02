//! Authoritative `ha-ui` state projection, legacy `journal.jsonl` full-field folder,
//! and `{ globalProjects, workspaces }` enrichment helpers.

use crate::runtime::MiniRuntime;
use mini_config::entities::{JournalEntry, TaskSnapshot, TaskStage, TaskStatus};
use mini_config::TaskEvent;
use mini_config::tables_board_ticket::BoardLane;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

fn copy_str(data: &BTreeMap<String, Value>, key: &str, dst: &mut String) {
    if let Some(s) = data.get(key).and_then(Value::as_str) {
        if !s.is_empty() {
            *dst = s.to_string();
        }
    }
}

fn copy_opt_str(data: &BTreeMap<String, Value>, key: &str, dst: &mut Option<String>) {
    if let Some(s) = data.get(key).and_then(Value::as_str) {
        if !s.is_empty() {
            *dst = Some(s.to_string());
        }
    }
}

const HANDOFF_STAGE_STATUS: &[(&str, TaskStatus, TaskStage)] = &[
    ("closed", TaskStatus::Succeeded, TaskStage::Closed),
    ("ready_for_review", TaskStatus::ReadyForReview, TaskStage::ReadyForReview),
];

const CLOSED_OUTCOME_STATUS: &[(&str, TaskStatus)] = &[
    ("stopped", TaskStatus::Stopped),
    ("cancelled", TaskStatus::Stopped),
    ("aborted", TaskStatus::Stopped),
    ("failed", TaskStatus::Failed),
    ("error", TaskStatus::Failed),
];

/// Fold a legacy `~/.humanagent/tasks/<id>/journal.jsonl` event envelope into `TaskSnapshot`.
/// Delegates lifecycle status/stage/epoch transitions to `mini_operators::fold_journal_event_to_status`,
/// refines `task.closed` outcome and `task.handoff` stage (`closed`/`ready_for_review`),
/// and preserves all UI metadata fields.
pub fn fold_legacy_journal_entry(task: &mut TaskSnapshot, entry: &JournalEntry) {
    let was_terminal = matches!(
        task.status,
        TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
    );
    let effective_kind = if entry.kind == "task.queued"
        && (was_terminal || entry.data.get("op").and_then(Value::as_str) == Some("reopen"))
    {
        "task.reopened"
    } else {
        entry.kind.as_str()
    };
    if let Ok(folded) = mini_operators::fold_journal_event_to_status(
        &mini_operators::DEFAULT_JOURNAL_FOLD_POLICY,
        effective_kind,
        task.status,
        task.stage,
        task.owner_epoch,
    ) {
        task.status = folded.next_status;
        task.stage = folded.next_stage;
        task.owner_epoch = folded.next_epoch;
    }

    let d = &entry.data;
    if entry.kind == "task.closed" {
        task.stage = TaskStage::Closed;
        let outcome = d.get("outcome").and_then(Value::as_str).unwrap_or("succeeded");
        task.status = enum_wire_lookup(CLOSED_OUTCOME_STATUS, outcome, TaskStatus::Succeeded);
        task.pending_ask = None;
        task.pending_approval = None;
        task.extra.remove("pausedFreeze");
    } else if entry.kind == "task.waiting" {
        mini_operators::apply_task_event(&mut task.status, TaskEvent::YieldWait);
        task.stage = TaskStage::WaitingUser;
        if let Some(pa) = d.get("pendingAsk").and_then(|v| serde_json::from_value(v.clone()).ok()) {
            task.pending_ask = Some(pa);
        }
    } else if entry.kind == "tool.result"
        && d.get("name").and_then(Value::as_str) == Some("ask.user")
        && d.get("ok").and_then(Value::as_bool) == Some(true)
    {
        let parsed = d.get("output").and_then(|v| match v {
            Value::String(s) => serde_json::from_str::<Value>(s).ok(),
            Value::Object(_) => Some(v.clone()),
            _ => None,
        });
        if let Some(pa) = parsed
            .and_then(|v| v.get("pendingAsk").cloned())
            .and_then(|v| serde_json::from_value(v).ok())
        {
            task.pending_ask = Some(pa);
            mini_operators::apply_task_event(&mut task.status, TaskEvent::YieldWait);
            task.stage = TaskStage::WaitingUser;
        }
    } else if entry.kind == "checkpoint" {
        // Fold lifecycle metadata from compact `checkpoint` entries without regressing terminal tasks.
        if let Some(s) = d.get("status").and_then(Value::as_str) {
            if let Some((st, _)) = TASK_STATUS_WIRE.iter().find(|(_, w)| *w == s) {
                let next_is_terminal = matches!(
                    st,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                );
                if next_is_terminal || !was_terminal {
                    task.status = *st;
                }
            }
        }
        if let Some(outcome) = d.get("outcome").and_then(Value::as_str) {
            let mapped = enum_wire_lookup(CLOSED_OUTCOME_STATUS, outcome, TaskStatus::Succeeded);
            if matches!(
                outcome,
                "succeeded" | "completed" | "stopped" | "cancelled" | "aborted" | "failed" | "error"
            ) {
                task.status = mapped;
                task.stage = TaskStage::Closed;
            }
        }
        if let Some(s) = d.get("stage").and_then(Value::as_str) {
            if let Some((sg, _)) = TASK_STAGE_WIRE.iter().find(|(_, w)| *w == s) {
                if *sg == TaskStage::Closed || !was_terminal {
                    task.stage = *sg;
                }
            }
        }
        if let Some(arch) = d.get("archived").and_then(Value::as_bool) {
            task.extra.insert("archived".to_string(), Value::Bool(arch));
            if arch {
                task.stage = TaskStage::Closed;
            }
        }
    } else if entry.kind == "task.accepted" {
        mini_operators::apply_task_event(&mut task.status, TaskEvent::Complete);
        task.stage = TaskStage::Closed;
        task.pending_ask = None;
        task.pending_approval = None;
    } else if entry.kind == "task.stopped" {
        task.pending_ask = None;
        task.pending_approval = None;
        let is_paused = d.get("paused").and_then(Value::as_bool) == Some(true)
            || d.get("stage").and_then(Value::as_str) == Some("dispatching");
        mini_operators::apply_task_event(&mut task.status, TaskEvent::Stop);
        if is_paused {
            task.stage = TaskStage::Dispatching;
            task.extra.insert("pausedFreeze".to_string(), Value::Bool(true));
        } else {
            task.stage = TaskStage::Closed;
            task.extra.remove("pausedFreeze");
        }
    } else if matches!(entry.kind.as_str(), "task.queued" | "task.reopened" | "task.started") {
        task.pending_ask = None;
        task.pending_approval = None;
        task.extra.remove("pausedFreeze");
    } else if entry.kind == "task.steered" || entry.kind == "task.steer" {
        if task.directive.trim().is_empty() && !task.current_owner.trim().is_empty() {
            copy_str(d, "message", &mut task.directive);
        }
    } else if entry.kind == "task.handoff" {
        copy_str(d, "toOwner", &mut task.current_owner);
        if let Some(st) = d.get("stage").and_then(Value::as_str) {
            if let Some((_, next_status, next_stage)) =
                HANDOFF_STAGE_STATUS.iter().find(|(k, _, _)| *k == st)
            {
                task.status = *next_status;
                task.stage = *next_stage;
            }
        }
    } else if entry.kind == "task.snapshot" {
        if let Some(s) = d.get("status").and_then(Value::as_str) {
            if let Some((st, _)) = TASK_STATUS_WIRE.iter().find(|(_, w)| *w == s) {
                task.status = *st;
            }
        }
        if let Some(s) = d.get("stage").and_then(Value::as_str) {
            if let Some((sg, _)) = TASK_STAGE_WIRE.iter().find(|(_, w)| *w == s) {
                task.stage = *sg;
            }
        }
        if let Some(pa) = d.get("pendingAsk").and_then(|v| serde_json::from_value(v.clone()).ok()) {
            task.pending_ask = Some(pa);
        }
        if let Some(pap) = d.get("pendingApproval").and_then(|v| serde_json::from_value(v.clone()).ok()) {
            task.pending_approval = Some(pap);
        }
        if let Some(le) = d.get("lastError").and_then(|v| serde_json::from_value(v.clone()).ok()) {
            task.last_error = Some(le);
        }
        for (k, v) in d {
            if !matches!(k.as_str(), "title" | "directive" | "projectId" | "parentTaskId" | "currentOwner" | "creatorId" | "holder" | "ownerEpoch" | "turnCount" | "bugIds" | "status" | "stage" | "pendingAsk" | "pendingApproval" | "lastError") {
                task.extra.insert(k.clone(), v.clone());
            }
        }
    }

    copy_str(d, "title", &mut task.title);
    copy_str(d, "directive", &mut task.directive);
    copy_opt_str(d, "projectId", &mut task.project_id);
    copy_opt_str(d, "parentTaskId", &mut task.parent_task_id);
    copy_str(d, "currentOwner", &mut task.current_owner);
    copy_str(d, "creatorId", &mut task.creator_id);
    if task.current_owner.is_empty() {
        copy_str(d, "holder", &mut task.current_owner);
    }
    if let Some(ep) = d.get("ownerEpoch").and_then(Value::as_u64) {
        task.owner_epoch = task.owner_epoch.max(ep);
    }
    if let Some(tc) = d.get("turnCount").and_then(Value::as_u64) {
        task.turn_count = task.turn_count.max(tc);
    }
    if let Some(arr) = d.get("bugIds").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str() {
                if !task.bug_ids.iter().any(|b| b == s) {
                    task.bug_ids.push(s.to_string());
                }
            }
        }
    }
    if entry.kind == "turn.started" || entry.kind == "model.text" {
        task.turn_count = task.turn_count.max(1);
    }

    for k in [
        "agentKey",
        "sessionId",
        "workspaceCwd",
        "managerId",
        "originTaskId",
        "leaderAgentKey",
        "requiresCreatorClose",
        "writeScope",
        "closedBy",
        "outcome",
        "summary",
        "checkpointId",
        "subagentRole",
        "taskKind",
        "archived",
        "lastBoardSeq",
        "lastSeenBoardSeq",
        "progressNote",
        "verifyTargetTaskId",
        "assignedVerifier",
        "assignedVerifierTaskId",
        "workspaceMode",
        "awaitingVerifier",
    ] {
        if let Some(v) = d.get(k) {
            task.extra.insert(k.to_string(), v.clone());
        }
    }
    if entry.kind == "review.receipt" {
        if let (Some(rid), Some(verdict)) = (
            d.get("receiptId").and_then(Value::as_str),
            d.get("verdict").and_then(Value::as_str),
        ) {
            if !task.review_receipts.iter().any(|r| r.receipt_id == rid) {
                task.review_receipts.push(mini_config::ReviewReceipt {
                    receipt_id: rid.to_string(),
                    review_ticket_id: None,
                    reviewer_task_id: d.get("reviewerTaskId").and_then(Value::as_str).unwrap_or("").to_string(),
                    reviewed_task_id: d.get("reviewedTaskId").and_then(Value::as_str).map(ToOwned::to_owned),
                    reviewed_delivery_version: d.get("reviewedDeliveryVersion").and_then(Value::as_u64),
                    reviewer_agent_key: d.get("reviewerAgentKey").and_then(Value::as_str).unwrap_or("").to_string(),
                    verdict: verdict.to_string(),
                    summary: d.get("summary").and_then(Value::as_str).unwrap_or("").to_string(),
                    report_path: d.get("reportPath").and_then(Value::as_str).map(ToOwned::to_owned),
                    issued_at: d.get("issuedAt").and_then(Value::as_str).unwrap_or(&entry.ts).to_string(),
                    extra: BTreeMap::new(),
                });
            }
        }
    }
    if entry.kind == "task.archived" {
        task.extra.insert("archived".to_string(), Value::Bool(true));
        task.stage = TaskStage::Closed;
    } else if entry.kind == "task.unarchived" {
        task.extra.insert("archived".to_string(), Value::Bool(false));
    } else if entry.kind == "task.blocked" {
        let msg = d.get("reason").or_else(|| d.get("message")).and_then(Value::as_str).unwrap_or("blocked").to_string();
        let recovery_class = match d.get("recoveryClass").and_then(Value::as_str).unwrap_or("recoverable_infra") {
            "terminal_logic" => mini_config::ErrorRecoveryClass::TerminalLogic,
            "requires_user_decision" => mini_config::ErrorRecoveryClass::RequiresUserDecision,
            "recoverable_with_provider_switch" => mini_config::ErrorRecoveryClass::RecoverableWithProviderSwitch,
            _ => mini_config::ErrorRecoveryClass::RecoverableInfra,
        };
        let retryable = d.get("retryable").and_then(Value::as_bool).unwrap_or(!matches!(
            recovery_class,
            mini_config::ErrorRecoveryClass::TerminalLogic | mini_config::ErrorRecoveryClass::RequiresUserDecision
        ));
        task.last_error = Some(mini_config::TaskErrorInfo {
            code: d.get("code").and_then(Value::as_str).unwrap_or("task_blocked").to_string(),
            message: msg,
            retryable,
            recovery_class: Some(recovery_class),
            extra: BTreeMap::new(),
        });
    }
}

fn enum_wire_lookup<T: Copy>(table: &[(&str, T)], key: &str, fallback: T) -> T {
    table
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
        .unwrap_or(fallback)
}

fn enum_wire_str<T: PartialEq>(table: &[(T, &'static str)], key: &T, fallback: &'static str) -> &'static str {
    table
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, s)| *s)
        .unwrap_or(fallback)
}

const BOARD_LANE_WIRE: &[(BoardLane, &str)] = &[
    (BoardLane::Running, "running"),
    (BoardLane::Waiting, "waiting"),
    (BoardLane::ReadyForReview, "ready_for_review"),
    (BoardLane::Completed, "completed"),
    (BoardLane::Archived, "archived"),
];

const TASK_STATUS_WIRE: &[(TaskStatus, &str)] = &[
    (TaskStatus::Created, "created"),
    (TaskStatus::Queued, "queued"),
    (TaskStatus::Running, "running"),
    (TaskStatus::Waiting, "waiting"),
    (TaskStatus::Blocked, "blocked"),
    (TaskStatus::ReadyForReview, "ready_for_review"),
    (TaskStatus::Succeeded, "succeeded"),
    (TaskStatus::Stopped, "stopped"),
    (TaskStatus::Failed, "failed"),
];

const TASK_STAGE_WIRE: &[(TaskStage, &str)] = &[
    (TaskStage::Dispatching, "dispatching"),
    (TaskStage::Executing, "executing"),
    (TaskStage::WaitingUser, "waiting_user"),
    (TaskStage::BlockedEscalated, "blocked_escalated"),
    (TaskStage::ReadyForReview, "ready_for_review"),
    (TaskStage::Closed, "closed"),
];

fn lane_str(lane: BoardLane) -> &'static str {
    enum_wire_str(BOARD_LANE_WIRE, &lane, "waiting")
}

fn status_str(status: TaskStatus) -> &'static str {
    enum_wire_str(TASK_STATUS_WIRE, &status, "created")
}

fn stage_str(stage: TaskStage) -> &'static str {
    enum_wire_str(TASK_STAGE_WIRE, &stage, "dispatching")
}

/// Returns `true` when `task.archived` has been folded onto this snapshot.
pub fn is_task_archived(t: &TaskSnapshot) -> bool {
    task_archived(t)
}

fn task_archived(t: &TaskSnapshot) -> bool {
    t.extra
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn task_agent_key(t: &TaskSnapshot) -> String {
    if let Some(k) = t.extra.get("agentKey").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return k.to_string();
    }
    if !t.current_owner.is_empty() {
        return t.current_owner.clone();
    }
    let proj = t.project_id.as_deref().unwrap_or("global");
    format!("{proj}:explicit")
}

fn task_lane(t: &TaskSnapshot) -> BoardLane {
    mini_operators::classify_board_lane(t.status, task_archived(t))
        .unwrap_or(BoardLane::Waiting)
}

fn semantic_stage_label(status: TaskStatus, stage: TaskStage, archived: bool) -> &'static str {
    if archived {
        return "已归档";
    }
    match (status, stage) {
        (TaskStatus::Running, _) => "执行中",
        (TaskStatus::Queued, _) | (TaskStatus::Created, _) => "排队中",
        (TaskStatus::Waiting, _) | (TaskStatus::Blocked, _) => "等待处理",
        (TaskStatus::ReadyForReview, _) | (_, TaskStage::ReadyForReview) => "待验收",
        (TaskStatus::Succeeded, _) => "已完成",
        (TaskStatus::Stopped, _) => "已停止",
        (TaskStatus::Failed, _) => "已结束",
    }
}

fn canonical_subagent_role_wire(raw: Option<&str>) -> Option<&'static str> {
    match raw.map(str::trim).unwrap_or("") {
        "worker" | "planner" => Some("worker"),
        "reviewer" => Some("reviewer"),
        "auditor" => Some("auditor"),
        "tech_master" | "techmaster" => Some("tech_master"),
        _ => None,
    }
}

pub(crate) fn is_phantom_uncreated_task(t: &TaskSnapshot) -> bool {
    t.directive.trim().is_empty()
        && t.current_owner.trim().is_empty()
        && t.turn_count == 0
        && t.title == t.task_id
}

fn enrich_live_stats(t: &TaskSnapshot) -> Value {
    let raw = t.extra.get("liveStats").and_then(Value::as_object);
    let get_val = |k: &str, def: Value| raw.and_then(|m| m.get(k)).cloned().unwrap_or(def);
    let input_tok = get_val("inputTokens", json!(0));
    let output_tok = get_val("outputTokens", json!(0));
    let cached_tok = get_val("cachedInputTokens", json!(0));
    let total_tok = get_val(
        "totalTokens",
        json!(input_tok.as_u64().unwrap_or(0).saturating_add(output_tok.as_u64().unwrap_or(0))),
    );
    json!({
        "model": get_val("model", Value::Null),
        "providerId": get_val("providerId", Value::Null),
        "modelCalls": get_val("modelCalls", json!(0)),
        "toolCalls": get_val("toolCalls", json!(0)),
        "step": get_val("step", json!(t.turn_count)),
        "inputTokens": input_tok,
        "outputTokens": output_tok,
        "cachedInputTokens": cached_tok,
        "totalTokens": total_tok,
        "lastRequestInputTokens": get_val("lastRequestInputTokens", json!(0)),
        "lastRequestOutputTokens": get_val("lastRequestOutputTokens", json!(0)),
        "lastRequestCachedInputTokens": get_val("lastRequestCachedInputTokens", json!(0)),
        "lastRequestLatencyMs": get_val("lastRequestLatencyMs", json!(0)),
        "totalLatencyMs": get_val("totalLatencyMs", json!(0)),
        "lastStepLabel": get_val("lastStepLabel", Value::Null),
        "lastActivityAt": get_val("lastActivityAt", json!(t.updated_at)),
        "lastExecutionAt": get_val("lastExecutionAt", json!(t.updated_at)),
    })
}

/// Project one `TaskSnapshot` into the `ha-ui` `ProjectedTask` JSON shape.
pub fn project_task_for_ui(t: &TaskSnapshot) -> Value {
    let archived = task_archived(t);
    let lane = task_lane(t);
    let is_terminal = matches!(
        t.status,
        TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
    );
    let is_live = matches!(
        t.status,
        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::ReadyForReview
    ) && !archived;
    let runtime_status = if archived || is_terminal {
        "offline"
    } else if t.status == TaskStatus::Running {
        "busy"
    } else if is_live {
        "idle"
    } else {
        "offline"
    };
    let agent_key = task_agent_key(t);
    let proj_id = t.project_id.clone().unwrap_or_else(|| {
        agent_key.split(':').next().unwrap_or("global").to_string()
    });
    let owner_role = agent_key
        .rsplit(':')
        .next()
        .unwrap_or("worker")
        .to_string();
    let ops: Vec<Value> = if is_terminal {
        vec![json!({ "op": "reopen", "enabled": true }), json!({ "op": "archive", "enabled": !archived })]
    } else if t.pending_ask.is_some() || t.pending_approval.is_some() {
        vec![json!({ "op": "approve", "enabled": true }), json!({ "op": "reject", "enabled": true }), json!({ "op": "stop", "enabled": true })]
    } else {
        vec![json!({ "op": "stop", "enabled": true }), json!({ "op": "close", "enabled": true }), json!({ "op": "inspect_stall", "enabled": true })]
    };
    let output = t
        .extra
        .get("summary")
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    let review_receipts = t
        .extra
        .get("reviewReceipts")
        .cloned()
        .unwrap_or_else(|| serde_json::to_value(&t.review_receipts).unwrap_or_else(|_| json!([])));

    let mut obj = Map::new();
    let pairs: [(&str, Value); 64] = [
        ("taskId", json!(t.task_id)),
        ("parentTaskId", json!(t.parent_task_id)),
        ("rootTaskId", t.extra.get("rootTaskId").cloned().unwrap_or(Value::Null)),
        ("waitingReason", t.extra.get("waitingReason").cloned().unwrap_or(Value::Null)),
        ("title", json!(t.title)),
        ("directive", json!(t.directive)),
        ("status", json!(status_str(t.status))),
        ("stage", json!(stage_str(t.stage))),
        ("semanticStage", json!(semantic_stage_label(t.status, t.stage, archived))),
        ("executionPhase", json!(if t.status == TaskStatus::Running { "executing" } else if is_terminal { "closed" } else { "queued" })),
        ("runtimeStatus", json!(runtime_status)),
        ("boardLane", json!(lane_str(lane))),
        ("isLive", json!(is_live)),
        ("isTerminal", json!(is_terminal)),
        ("archived", json!(archived)),
        ("projectId", json!(proj_id)),
        ("attributedProjectId", json!(proj_id)),
        ("agentKey", json!(agent_key)),
        ("attributedAgentKey", json!(agent_key)),
        ("currentOwner", json!(t.current_owner)),
        ("ownerDisplayName", json!(if t.current_owner.is_empty() { agent_key.clone() } else { t.current_owner.clone() })),
        ("ownerRole", json!(owner_role)),
        ("creatorId", json!(t.creator_id)),
        ("managerId", t.extra.get("managerId").cloned().unwrap_or(Value::Null)),
        ("sessionId", t.extra.get("sessionId").cloned().unwrap_or(Value::String("main".to_string()))),
        ("workspaceCwd", t.extra.get("workspaceCwd").cloned().unwrap_or(Value::Null)),
        ("ownerEpoch", json!(t.owner_epoch)),
        ("branchEpoch", json!(0)),
        ("deliveryVersion", json!(1)),
        ("turnCount", json!(t.turn_count)),
        ("retryCount", json!(t.retry_count)),
        ("createdAt", json!(t.created_at)),
        ("updatedAt", json!(t.updated_at)),
        ("lastActivityAt", json!(t.updated_at)),
        ("lastExecutionAt", json!(t.updated_at)),
        ("availableOperations", json!(ops)),
        ("liveStats", enrich_live_stats(t)),
        ("treeDescendantCount", json!(0)),
        ("treeLiveDescendantCount", json!(0)),
        ("treeEffectiveStatus", json!(status_str(t.status))),
        ("waitingOnTimer", json!(false)),
        ("waitingOnManagedExec", json!(false)),
        ("runningManagedExecCount", json!(0)),
        ("output", output),
        ("progressNote", t.extra.get("progressNote").cloned().unwrap_or(Value::Null)),
        ("milestone", Value::Null),
        ("lastInputIsHumanOrigin", json!(false)),
        ("requiresCreatorClose", json!(t.extra.get("requiresCreatorClose").and_then(Value::as_bool).unwrap_or(false))),
        ("requiresManagerAcceptance", json!(false)),
        ("activeGoalPatchSeq", json!(0)),
        ("planSteps", t.extra.get("planSteps").cloned().unwrap_or_else(|| json!([]))),
        ("reviewReceipts", review_receipts),
        ("changedFiles", t.extra.get("changedFiles").cloned().unwrap_or_else(|| json!([]))),
        ("proseUpdates", t.extra.get("proseUpdates").cloned().unwrap_or_else(|| json!([]))),
        ("waitDetail", t.extra.get("waitDetail").cloned().unwrap_or(Value::Null)),
        ("taskKind", t.extra.get("taskKind").cloned().unwrap_or_else(|| json!(t.kind))),
        ("originTaskId", t.extra.get("originTaskId").cloned().unwrap_or(Value::Null)),
        ("leaderAgentKey", t.extra.get("leaderAgentKey").cloned().unwrap_or(Value::Null)),
        ("activeCheckpointId", t.extra.get("activeCheckpointId").cloned().unwrap_or(Value::Null)),
        ("resumeCheckpointId", t.extra.get("resumeCheckpointId").cloned().unwrap_or(Value::Null)),
        ("deliveryOutcome", t.extra.get("deliveryOutcome").cloned().unwrap_or(Value::Null)),
        ("lastBoardSeq", t.extra.get("lastBoardSeq").cloned().unwrap_or(Value::Null)),
        ("wakeOnBoard", t.extra.get("wakeOnBoard").cloned().unwrap_or(Value::Null)),
        ("lastError", json!(t.last_error)),
    ];
    for (k, v) in pairs {
        obj.insert(k.to_string(), v);
    }
    let subagent_role =
        canonical_subagent_role_wire(t.extra.get("subagentRole").and_then(Value::as_str));
    obj.insert("subagentRole".to_string(), json!(subagent_role));
    obj.insert("pendingAsk".to_string(), json!(t.pending_ask));
    obj.insert("pendingApproval".to_string(), json!(t.pending_approval));
    obj.insert("waitingQuestion".to_string(), json!(t.pending_ask.as_ref().map(|a| a.question.as_str())));
    Value::Object(obj)
}

pub fn canonical_chat_session_id(raw: Option<&str>) -> String {
    raw.map(str::trim).filter(|s| !s.is_empty() && !s.starts_with("task-")).unwrap_or("main").to_string()
}

pub fn project_task_for_ui_merged(t: &TaskSnapshot) -> Value {
    let mut task_val = project_task_for_ui(t);
    if let (Some(dst), Ok(Value::Object(raw_map))) = (task_val.as_object_mut(), serde_json::to_value(t)) {
        for (k, v) in raw_map { dst.entry(k).or_insert(v); }
    }
    task_val
}

/// Build the exact `ha-ui` `projection` object `{ tasksVersion, global, projects, agents }`
/// matching `ha_types::AuthoritativeStatusProjection` 1:1.
pub fn build_ui_projection(tasks: &[&TaskSnapshot], tasks_version: u64) -> Value {
    let supervising = crate::task_lifecycle::collect_ancestors_with_inflight_children(tasks);
    let mut projects_map: BTreeMap<String, (usize, usize, Vec<Value>)> = BTreeMap::new();
    let mut agents_map: BTreeMap<String, (usize, usize, usize, Vec<String>)> = BTreeMap::new();
    let mut active_projects = BTreeSet::new();
    let (mut global_live, mut global_waiting) = (0usize, 0usize);

    for t in tasks {
        if task_archived(t) || is_phantom_uncreated_task(t) { continue; }
        let lane = task_lane(t);
        if !matches!(lane, BoardLane::Running | BoardLane::Waiting | BoardLane::ReadyForReview) { continue; }
        let agent_key = task_agent_key(t);
        let proj_id = t.project_id.clone().unwrap_or_else(|| agent_key.split(':').next().unwrap_or("global").to_string());
        let subagent_role = canonical_subagent_role_wire(t.extra.get("subagentRole").and_then(Value::as_str));
        let is_running = lane == BoardLane::Running || supervising.contains(&t.task_id);
        let is_waiting = lane == BoardLane::Waiting;
        global_live += 1;
        if is_waiting { global_waiting += 1; }
        active_projects.insert(proj_id.clone());
        let p = projects_map.entry(proj_id).or_default();
        p.0 += 1;
        if is_waiting { p.1 += 1; }
        if is_running {
            p.2.push(json!({
                "agentKey": agent_key,
                "taskId": t.task_id,
                "title": if t.title.is_empty() { Value::Null } else { json!(t.title) },
                "subagentRole": subagent_role,
            }));
        }
        let a = agents_map.entry(agent_key).or_default();
        a.0 += 1;
        if is_running { a.1 += 1; }
        if is_waiting { a.2 += 1; }
        a.3.push(t.task_id.clone());
    }

    let mut projects_json = Map::new();
    for (id, (live, waiting, reasoning)) in projects_map {
        projects_json.insert(id, json!({ "isBusy": live > 0, "liveCount": live, "reasoningTasks": reasoning, "waitingCount": waiting }));
    }
    let mut agents_json = Map::new();
    for (key, (live, reasoning, waiting, ids)) in agents_map {
        let rt_status = if reasoning > 0 { "busy" } else if live > 0 { "idle" } else { "offline" };
        agents_json.insert(key, json!({ "activeTaskIds": ids, "liveCount": live, "reasoningCount": reasoning, "runtimeStatus": rt_status, "waitingCount": waiting }));
    }
    json!({
        "tasksVersion": tasks_version,
        "global": { "activeProjectCount": active_projects.len(), "liveCount": global_live, "waitingCount": global_waiting },
        "projects": Value::Object(projects_json),
        "agents": Value::Object(agents_json),
    })
}

/// Build the exact `ha-ui` `GET /api/state/snapshot` response respecting `activeLimit`.
pub fn build_ui_state_snapshot(rt: &MiniRuntime, active_limit: usize) -> Value {
    let snap = rt.store.snapshot();
    let tasks_version = rt.tasks_version.load(Ordering::SeqCst);
    let boot_ready = rt.boot_ready.load(Ordering::SeqCst);
    let all_tasks: Vec<&TaskSnapshot> = snap.tasks.values().collect();
    let projection = build_ui_projection(&all_tasks, tasks_version);

    let mut active_tasks: Vec<&TaskSnapshot> = all_tasks
        .into_iter()
        .filter(|t| {
            if task_archived(t) || is_phantom_uncreated_task(t) {
                return false;
            }
            let lane = task_lane(t);
            matches!(
                lane,
                BoardLane::Running | BoardLane::Waiting | BoardLane::ReadyForReview
            )
        })
        .collect();
    active_tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let projected_active: Vec<Value> = active_tasks
        .into_iter()
        .take(active_limit.clamp(1, 500))
        .map(project_task_for_ui)
        .collect();

    json!({
        "ok": true,
        "unchanged": false,
        "bootReady": boot_ready,
        "booting": !boot_ready,
        "tasksVersion": tasks_version,
        "projection": projection,
        "activeTasks": projected_active,
        "activeIntakes": [],
    })
}

/// Build the exact legacy `{ globalProjects, workspaces }` response enriched with live counts.
pub fn build_workspaces_response(rt: &MiniRuntime) -> Value {
    let snap = rt.store.snapshot();
    let mut reg = snap.workspaces_registry.clone();
    let mut live_by_proj: BTreeMap<String, usize> = BTreeMap::new();
    for t in snap.tasks.values() {
        if task_archived(t) {
            continue;
        }
        let lane = task_lane(t);
        if matches!(
            lane,
            BoardLane::Running | BoardLane::Waiting | BoardLane::ReadyForReview
        ) {
            if let Some(pid) = &t.project_id {
                *live_by_proj.entry(pid.clone()).or_default() += 1;
            }
        }
    }

    let enrich_list = |arr: Option<&mut Vec<Value>>| {
        let Some(items) = arr else { return };
        for proj in items {
            let Some(obj) = proj.as_object_mut() else { continue };
            let pid = obj.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let count = live_by_proj.get(&pid).copied().unwrap_or(0);
            obj.insert("liveTaskCount".to_string(), json!(count));
            obj.entry("bugs".to_string()).or_insert_with(|| json!([]));
            obj.entry("tickets".to_string()).or_insert_with(|| json!([]));
            obj.entry("todos".to_string()).or_insert_with(|| json!([]));
        }
    };

    if let Some(obj) = reg.as_object_mut() {
        enrich_list(obj.get_mut("globalProjects").and_then(Value::as_array_mut));
        if let Some(workspaces) = obj.get_mut("workspaces").and_then(Value::as_array_mut) {
            for ws in workspaces {
                if let Some(ws_obj) = ws.as_object_mut() {
                    enrich_list(ws_obj.get_mut("projects").and_then(Value::as_array_mut));
                }
            }
        }
    }
    reg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_task(id: &str) -> TaskSnapshot {
        serde_json::from_value(json!({
            "taskId": id,
            "title": id,
            "directive": "",
            "status": "running",
            "stage": "executing"
        }))
        .expect("blank task")
    }

    fn journal_ev(seq: u64, kind: &str, data: Value) -> JournalEntry {
        serde_json::from_value(json!({
            "seq": seq,
            "ts": "2027-01-01T00:00:00Z",
            "kind": kind,
            "data": data
        }))
        .expect("journal entry")
    }

    #[test]
    fn handoff_respects_stage_and_to_owner() {
        let mut closed = blank_task("task-closed");
        fold_legacy_journal_entry(
            &mut closed,
            &journal_ev(
                10,
                "task.handoff",
                json!({"stage": "closed", "toOwner": "p:explicit", "progressNote": "done"}),
            ),
        );
        assert_eq!(closed.status, TaskStatus::Succeeded);
        assert_eq!(closed.stage, TaskStage::Closed);
        assert_eq!(closed.current_owner, "p:explicit");
        assert_eq!(project_task_for_ui(&closed)["progressNote"], "done");
        // Subsequent metadata-only update must keep terminal status.
        fold_legacy_journal_entry(
            &mut closed,
            &journal_ev(11, "task.updated", json!({"lastBoardSeq": 4})),
        );
        assert_eq!(closed.status, TaskStatus::Succeeded);

        let mut review = blank_task("task-review");
        fold_legacy_journal_entry(
            &mut review,
            &journal_ev(
                10,
                "task.handoff",
                json!({"stage": "ready_for_review", "toOwner": "p:explicit"}),
            ),
        );
        assert_eq!(review.status, TaskStatus::ReadyForReview);
        assert_eq!(review.stage, TaskStage::ReadyForReview);
        assert_eq!(review.current_owner, "p:explicit");

        let mut exec = blank_task("task-exec");
        fold_legacy_journal_entry(
            &mut exec,
            &journal_ev(
                10,
                "task.handoff",
                json!({"stage": "executing", "toOwner": "p:implicit"}),
            ),
        );
        assert_eq!(exec.status, TaskStatus::Queued);
        assert_eq!(exec.stage, TaskStage::Dispatching);
        assert_eq!(exec.current_owner, "p:implicit");
    }

    #[test]
    fn closed_outcome_maps_terminal_status() {
        for (outcome, expected) in [
            ("stopped", TaskStatus::Stopped),
            ("cancelled", TaskStatus::Stopped),
            ("failed", TaskStatus::Failed),
            ("error", TaskStatus::Failed),
            ("succeeded", TaskStatus::Succeeded),
        ] {
            let mut t = blank_task("task-c");
            fold_legacy_journal_entry(
                &mut t,
                &journal_ev(2, "task.closed", json!({"outcome": outcome})),
            );
            assert_eq!(t.status, expected, "outcome={outcome}");
            assert_eq!(t.stage, TaskStage::Closed);
        }
    }

    #[test]
    fn archived_task_is_excluded_from_ui_projection() {
        let mut t = blank_task("task-arch");
        fold_legacy_journal_entry(
            &mut t,
            &journal_ev(1, "task.started", json!({"holder": "p:explicit"})),
        );
        fold_legacy_journal_entry(&mut t, &journal_ev(2, "task.archived", json!({})));
        assert!(is_task_archived(&t));
        assert_eq!(t.stage, TaskStage::Closed);
        assert_eq!(task_lane(&t), BoardLane::Archived);
        let proj = build_ui_projection(&[&t], 1);
        assert_eq!(proj["global"]["liveCount"], 0);
        assert_eq!(proj["global"]["waitingCount"], 0);
    }

    #[test]
    fn checkpoint_folds_terminal_status_and_projection_matches_ha_ui_schema() {
        let mut done = blank_task("task-done");
        fold_legacy_journal_entry(
            &mut done,
            &journal_ev(5, "checkpoint", json!({ "status": "succeeded", "stage": "closed", "turnCount": 7 })),
        );
        assert_eq!(done.status, TaskStatus::Succeeded);
        assert_eq!(done.stage, TaskStage::Closed);
        assert_eq!(done.turn_count, 7);
        // Non-terminal checkpoint after terminal MUST NOT regress status back to live.
        fold_legacy_journal_entry(
            &mut done,
            &journal_ev(6, "checkpoint", json!({ "status": "running", "stage": "executing" })),
        );
        assert_eq!(done.status, TaskStatus::Succeeded);
        let p_done = project_task_for_ui(&done);
        assert_eq!(p_done["runtimeStatus"], "offline");
        assert_eq!(p_done["semanticStage"], "已完成");
        assert!(p_done["availableOperations"][0].is_object());

        let mut running = blank_task("task-run");
        running.project_id = Some("proj-a".to_string());
        running.current_owner = "proj-a:worker".to_string();
        let mut waiting = blank_task("task-wait");
        waiting.status = TaskStatus::Queued;
        waiting.stage = TaskStage::Dispatching;
        waiting.project_id = Some("proj-b".to_string());
        waiting.current_owner = "proj-b:explicit".to_string();
        let proj = build_ui_projection(&[&running, &waiting], 42);
        let rt_arr = proj["projects"]["proj-a"]["reasoningTasks"]
            .as_array()
            .expect("reasoningTasks array");
        assert_eq!(rt_arr.len(), 1);
        assert_eq!(rt_arr[0]["agentKey"], "proj-a:worker");
        assert_eq!(rt_arr[0]["taskId"], "task-run");
        assert_eq!(proj["agents"]["proj-a:worker"]["runtimeStatus"], "busy");
        assert_eq!(proj["agents"]["proj-b:explicit"]["runtimeStatus"], "idle");
        let p_run = project_task_for_ui(&running);
        assert_eq!(p_run["runtimeStatus"], "busy");
        assert_eq!(p_run["semanticStage"], "执行中");
    }

    #[test]
    fn ui_projection_emits_only_canonical_subagent_roles_and_skips_phantom_tasks() {
        let mk_run = |id: &str, proj: &str, owner: &str, role: Option<&str>| {
            let mut t = blank_task(id);
            t.project_id = Some(proj.to_string());
            t.current_owner = owner.to_string();
            if let Some(r) = role {
                t.extra.insert("subagentRole".to_string(), json!(r));
            }
            t
        };
        let t_mem = mk_run("t-mem", "p1", "global:memory", None);
        let t_exp = mk_run("t-exp", "p1", "p1:explicit", None);
        let t_imp = mk_run("t-imp", "p1", "p1:implicit", None);
        let t_wrk = mk_run("t-wrk", "p1", "p1:w", Some("planner"));
        let t_rev = mk_run("t-rev", "p1", "p1:r", Some("reviewer"));
        let t_aud = mk_run("t-aud", "p1", "p1:a", Some("auditor"));
        let t_tm = mk_run("t-tm", "p1", "p1:t", Some("tech_master"));

        let mut phantom = blank_task("global:ceo");
        phantom.status = TaskStatus::Queued;
        phantom.stage = TaskStage::Dispatching;
        phantom.directive = String::new();
        phantom.current_owner = String::new();
        phantom.turn_count = 0;

        let all = [&t_mem, &t_exp, &t_imp, &t_wrk, &t_rev, &t_aud, &t_tm, &phantom];
        let proj = build_ui_projection(&all, 7);
        assert_eq!(proj["global"]["liveCount"], 7);
        assert!(proj["projects"].get("global").is_none());

        let rts = proj["projects"]["p1"]["reasoningTasks"]
            .as_array()
            .expect("reasoningTasks");
        let by_id: std::collections::BTreeMap<&str, &Value> = rts
            .iter()
            .map(|r| (r["taskId"].as_str().expect("taskId"), r))
            .collect();
        assert_eq!(by_id["t-mem"]["subagentRole"], Value::Null);
        assert_eq!(by_id["t-exp"]["subagentRole"], Value::Null);
        assert_eq!(by_id["t-imp"]["subagentRole"], Value::Null);
        assert_eq!(by_id["t-wrk"]["subagentRole"], "worker");
        assert_eq!(by_id["t-rev"]["subagentRole"], "reviewer");
        assert_eq!(by_id["t-aud"]["subagentRole"], "auditor");
        assert_eq!(by_id["t-tm"]["subagentRole"], "tech_master");
        assert_eq!(project_task_for_ui(&t_mem)["subagentRole"], Value::Null);
        assert_eq!(project_task_for_ui(&t_wrk)["subagentRole"], "worker");
    }

    #[test]
    fn task_accepted_closes_and_steered_backfills_directive_only_for_owned_tasks() {
        let mut t = blank_task("t-acc");
        t.status = TaskStatus::ReadyForReview;
        t.stage = TaskStage::ReadyForReview;
        t.pending_ask = Some(mini_config::PendingAsk {
            question: "ok?".to_string(),
            options: Vec::new(),
            asked_by: None,
            multi_select: false,
            extra: BTreeMap::new(),
        });
        let accepted = JournalEntry {
            seq: 2,
            ts: "2027-01-01T00:00:00Z".to_string(),
            kind: "task.accepted".to_string(),
            data: BTreeMap::new(),
            extra: BTreeMap::new(),
        };
        fold_legacy_journal_entry(&mut t, &accepted);
        assert_eq!(t.status, TaskStatus::Succeeded);
        assert_eq!(t.stage, TaskStage::Closed);
        assert!(t.pending_ask.is_none());

        let mut owned = blank_task("t-owned");
        owned.status = TaskStatus::Queued;
        owned.stage = TaskStage::Dispatching;
        owned.directive = String::new();
        owned.current_owner = "proj-x:explicit".to_string();
        let steered = JournalEntry {
            seq: 2,
            ts: "2027-01-01T00:00:00Z".to_string(),
            kind: "task.steered".to_string(),
            data: BTreeMap::from([("message".to_string(), json!("please reconcile"))]),
            extra: BTreeMap::new(),
        };
        fold_legacy_journal_entry(&mut owned, &steered);
        assert_eq!(owned.directive, "please reconcile");

        let mut phantom = blank_task("lead");
        phantom.status = TaskStatus::Queued;
        phantom.stage = TaskStage::Dispatching;
        phantom.directive = String::new();
        phantom.current_owner = String::new();
        fold_legacy_journal_entry(&mut phantom, &steered);
        assert!(phantom.directive.is_empty());
        assert!(is_phantom_uncreated_task(&phantom));
    }
}
