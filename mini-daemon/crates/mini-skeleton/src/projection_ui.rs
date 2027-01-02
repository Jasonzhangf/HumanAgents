//! UI projection DTO builders and wire-format helpers extracted from `projection.rs`.

use crate::runtime::MiniRuntime;
use mini_config::entities::{TaskSnapshot, TaskStage, TaskStatus};
use mini_config::tables_board_ticket::BoardLane;
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn enum_wire_lookup<T: Copy>(table: &[(&str, T)], key: &str, fallback: T) -> T {
    table
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
        .unwrap_or(fallback)
}

pub(crate) fn enum_wire_str<T: PartialEq>(table: &[(T, &'static str)], key: &T, fallback: &'static str) -> &'static str {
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

pub(crate) const TASK_STATUS_WIRE: &[(TaskStatus, &str)] = &[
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

pub(crate) const TASK_STAGE_WIRE: &[(TaskStage, &str)] = &[
    (TaskStage::Dispatching, "dispatching"),
    (TaskStage::Executing, "executing"),
    (TaskStage::WaitingUser, "waiting_user"),
    (TaskStage::BlockedEscalated, "blocked_escalated"),
    (TaskStage::ReadyForReview, "ready_for_review"),
    (TaskStage::Closed, "closed"),
];

pub(crate) fn lane_str(lane: BoardLane) -> &'static str {
    enum_wire_str(BOARD_LANE_WIRE, &lane, "waiting")
}

pub(crate) fn status_str(status: TaskStatus) -> &'static str {
    enum_wire_str(TASK_STATUS_WIRE, &status, "created")
}

pub(crate) fn stage_str(stage: TaskStage) -> &'static str {
    enum_wire_str(TASK_STAGE_WIRE, &stage, "dispatching")
}

/// Returns `true` when `task.archived` has been folded onto this snapshot.
pub fn is_task_archived(t: &TaskSnapshot) -> bool {
    task_archived(t)
}

pub(crate) fn task_archived(t: &TaskSnapshot) -> bool {
    t.extra
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(crate) fn task_agent_key(t: &TaskSnapshot) -> String {
    if let Some(k) = t.extra.get("agentKey").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return k.to_string();
    }
    if !t.current_owner.is_empty() {
        return t.current_owner.clone();
    }
    let proj = t.project_id.as_deref().unwrap_or("global");
    format!("{proj}:explicit")
}

pub(crate) fn task_lane(t: &TaskSnapshot) -> BoardLane {
    mini_operators::classify_board_lane(t.status, task_archived(t))
        .unwrap_or(BoardLane::Waiting)
}

pub(crate) fn semantic_stage_label(status: TaskStatus, stage: TaskStage, archived: bool) -> &'static str {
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

pub(crate) fn canonical_subagent_role_wire(raw: Option<&str>) -> Option<&'static str> {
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

pub(crate) fn enrich_live_stats(t: &TaskSnapshot) -> Value {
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

