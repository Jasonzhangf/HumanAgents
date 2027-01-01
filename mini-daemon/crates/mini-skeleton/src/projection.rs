//! Authoritative `ha-ui` state projection, legacy `journal.jsonl` full-field folder,
//! and `{ globalProjects, workspaces }` enrichment helpers.

use crate::runtime::MiniRuntime;
use mini_config::entities::{JournalEntry, TaskSnapshot, TaskStage, TaskStatus};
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
    if let Ok(folded) = mini_operators::fold_journal_event_to_status(
        &mini_operators::DEFAULT_JOURNAL_FOLD_POLICY,
        &entry.kind,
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
        for (k, v) in d {
            if !matches!(
                k.as_str(),
                "title" | "directive" | "projectId" | "parentTaskId" | "currentOwner" | "creatorId" | "holder" | "ownerEpoch" | "turnCount" | "bugIds" | "status" | "stage"
            ) {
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
        "progressNote",
    ] {
        if let Some(v) = d.get(k) {
            task.extra.insert(k.to_string(), v.clone());
        }
    }
    if entry.kind == "task.archived" {
        task.extra.insert("archived".to_string(), Value::Bool(true));
        task.stage = TaskStage::Closed;
    } else if entry.kind == "task.unarchived" {
        task.extra.insert("archived".to_string(), Value::Bool(false));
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

/// Project one `TaskSnapshot` into the 47-field `ha-ui` `ProjectedTask` JSON shape.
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
    let runtime_status = if t.status == TaskStatus::Running {
        "reasoning"
    } else if matches!(t.status, TaskStatus::Queued | TaskStatus::Waiting) {
        "waiting"
    } else if is_terminal {
        "released"
    } else {
        "not_started"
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
    let ops: Vec<&str> = if is_terminal {
        vec!["reopen", "archive"]
    } else {
        vec!["stop", "close", "inspect_stall"]
    };
    let output = t
        .extra
        .get("summary")
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));

    let mut obj = Map::new();
    let pairs: [(&str, Value); 47] = [
        ("taskId", json!(t.task_id)),
        ("title", json!(t.title)),
        ("directive", json!(t.directive)),
        ("status", json!(status_str(t.status))),
        ("stage", json!(stage_str(t.stage))),
        ("semanticStage", json!(stage_str(t.stage))),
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
        ("liveStats", t.extra.get("liveStats").cloned().unwrap_or_else(|| json!({}))),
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
    ];
    for (k, v) in pairs {
        obj.insert(k.to_string(), v);
    }
    Value::Object(obj)
}

/// Build the exact `ha-ui` `projection` object `{ tasksVersion, global, projects, agents }`.
pub fn build_ui_projection(tasks: &[&TaskSnapshot], tasks_version: u64) -> Value {
    let mut projects_map: BTreeMap<String, (usize, usize, Vec<String>)> = BTreeMap::new();
    let mut agents_map: BTreeMap<String, (usize, usize, usize, Vec<String>)> = BTreeMap::new();
    let mut active_projects = BTreeSet::new();
    let mut global_live = 0usize;
    let mut global_waiting = 0usize;

    for t in tasks {
        if task_archived(t) {
            continue;
        }
        let lane = task_lane(t);
        if !matches!(
            lane,
            BoardLane::Running | BoardLane::Waiting | BoardLane::ReadyForReview
        ) {
            continue;
        }
        let agent_key = task_agent_key(t);
        let proj_id = t.project_id.clone().unwrap_or_else(|| {
            agent_key.split(':').next().unwrap_or("global").to_string()
        });
        let is_running = lane == BoardLane::Running;
        let is_waiting = lane == BoardLane::Waiting;
        global_live += 1;
        if is_waiting {
            global_waiting += 1;
        }
        active_projects.insert(proj_id.clone());
        let p = projects_map.entry(proj_id).or_default();
        p.0 += 1;
        if is_waiting {
            p.1 += 1;
        }
        if is_running {
            p.2.push(t.task_id.clone());
        }
        let a = agents_map.entry(agent_key).or_default();
        a.0 += 1;
        if is_running {
            a.1 += 1;
        }
        if is_waiting {
            a.2 += 1;
        }
        a.3.push(t.task_id.clone());
    }

    let mut projects_json = Map::new();
    for (id, (live, waiting, reasoning)) in projects_map {
        projects_json.insert(
            id,
            json!({
                "isBusy": live > 0,
                "liveCount": live,
                "reasoningTasks": reasoning,
                "waitingCount": waiting,
            }),
        );
    }
    let mut agents_json = Map::new();
    for (key, (live, reasoning, waiting, ids)) in agents_map {
        let rt_status = if reasoning > 0 {
            "reasoning"
        } else if waiting > 0 {
            "waiting"
        } else {
            "idle"
        };
        agents_json.insert(
            key,
            json!({
                "activeTaskIds": ids,
                "liveCount": live,
                "reasoningCount": reasoning,
                "runtimeStatus": rt_status,
                "waitingCount": waiting,
            }),
        );
    }

    json!({
        "tasksVersion": tasks_version,
        "global": {
            "activeProjectCount": active_projects.len(),
            "liveCount": global_live,
            "waitingCount": global_waiting,
        },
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
            if task_archived(t) {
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
}
