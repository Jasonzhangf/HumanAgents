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
        mini_operators::replay_fold_task_event(&mut task.status, TaskEvent::YieldWait);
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
            mini_operators::replay_fold_task_event(&mut task.status, TaskEvent::YieldWait);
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
        mini_operators::replay_fold_task_event(&mut task.status, TaskEvent::Complete);
        task.stage = TaskStage::Closed;
        task.pending_ask = None;
        task.pending_approval = None;
    } else if entry.kind == "task.stopped" {
        task.pending_ask = None;
        task.pending_approval = None;
        let is_paused = d.get("paused").and_then(Value::as_bool) == Some(true)
            || d.get("stage").and_then(Value::as_str) == Some("dispatching");
        mini_operators::replay_fold_task_event(&mut task.status, TaskEvent::Stop);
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


pub use crate::projection_ui::*;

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
