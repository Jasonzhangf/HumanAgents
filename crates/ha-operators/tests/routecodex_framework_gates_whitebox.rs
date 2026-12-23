//! Whitebox tests for BUG-2026-1223-ROUTECODEX-FRAMEWORK-GATES:
//! 1. `s6_approval_resolution_plan` merges `grant_write_scope` onto writable tasks and rejects
//!    read-only roles (`Reviewer`/`Auditor`/`Memory`) with `HA-ERR-PERM-003`.
//! 2. `evaluate_deadline_guard` keeps `ReadyForReviewParentBusy` waiting and escalates
//!    `RootInternalApprovalWait` to human on timeout instead of failing the root task.
//! 3. `authorize_turn_tool_calls` reports `HA-ERR-INPUT-002` with a suggested tool name when a
//!    tool name is unknown (e.g. `ledger.bug.search` -> `bug.search`), while keeping
//!    `HA-ERR-PERM-001` for known disallowed tools (e.g. Reviewer calling `write_file`).

use ha_operators::fsm::{
    authorize_turn_tool_calls, evaluate_deadline_guard, resolve_turn_tool_policy,
    DeadlineGuardAction, DeadlineGuardFacts, DeadlineGuardKind, TurnToolAuthDecision,
    TurnToolPolicyInput,
};
use ha_operators::subjects::s6_escalation_intake::{
    s6_approval_resolution_plan, AdmittedApprovalResolutionPlan, ApprovalResolutionRequest,
    ApprovalResolutionRequestBody, DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE,
};
use ha_types::{
    ApprovalChannel, ApprovalKind, ConsoleAgentRole, PendingApproval, SubagentRole, TaskSnapshot,
    TaskStage, TaskStatus, ToolCall,
};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::BTreeMap;

fn blocked_task(
    task_id: &str,
    agent_key: &str,
    subagent_role: Option<SubagentRole>,
    write_scope: Vec<String>,
) -> TaskSnapshot {
    let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": task_id,
        "title": "CI recovery",
        "directive": "fix workflow",
        "projectId": "proj-rc",
        "creatorId": "proj-rc:implicit",
        "agentKey": agent_key,
        "currentOwner": "proj-rc:explicit",
        "ownerEpoch": 1,
        "taskCategory": "standard",
        "taskKind": "dev",
        "status": TaskStatus::Blocked,
        "stage": TaskStage::Executing,
        "turnCount": 1,
        "createdAt": "2026-12-23T10:28:36Z",
        "updatedAt": "2026-12-23T10:28:36Z"
    }))
    .expect("construct TaskSnapshot");
    snap.subagent_role = subagent_role;
    snap.write_scope = write_scope;
    snap.pending_approval = Some(PendingApproval {
        approval_id: "apr-test-01".to_string(),
        kind: ApprovalKind::Permission,
        reason: "Need .github/workflows/test.yml".to_string(),
        requested_by: agent_key.to_string(),
        current_approver: "proj-rc:explicit".to_string(),
        origin_initiator: "proj-rc:explicit".to_string(),
        escalation_chain: vec!["proj-rc:explicit".to_string(), "human".to_string()],
        requires_human: false,
        blocked_capability: None,
        created_at: "2026-12-23T10:28:36Z".to_string(),
    });
    snap
}

#[test]
fn approval_resolution_merges_grant_write_scope_and_rejects_readonly_roles() {
    let worker = blocked_task(
        "task-worker",
        "proj-rc:implicit",
        Some(SubagentRole::Worker),
        vec![".ha-scratch/ci-recovery".to_string()],
    );
    let plan = s6_approval_resolution_plan()
        .run(
            &DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE,
            ApprovalResolutionRequest(Box::new(ApprovalResolutionRequestBody {
                snap: worker,
                raw_decision: "approve".to_string(),
                actor: "proj-rc:explicit".to_string(),
                note: Some("Expand single workflow file".to_string()),
                channel: ApprovalChannel::Agent,
                delivery_event_id: None,
                is_fake_provider: false,
                grant_write_scope: vec![
                    "  .github/workflows/test.yml  ".to_string(),
                    ".ha-scratch/ci-recovery".to_string(),
                    "   ".to_string(),
                ],
            })),
        )
        .expect("worker writeScope grant must succeed");
    match plan {
        AdmittedApprovalResolutionPlan::ApproveExecution {
            updated_write_scope,
            ..
        } => {
            assert_eq!(
                updated_write_scope,
                Some(vec![
                    ".ha-scratch/ci-recovery".to_string(),
                    ".github/workflows/test.yml".to_string(),
                ])
            );
        }
        other => panic!("expected ApproveExecution, got {other:?}"),
    }

    let reviewer = blocked_task(
        "task-reviewer",
        "proj-rc:implicit",
        Some(SubagentRole::Reviewer),
        Vec::new(),
    );
    let err = s6_approval_resolution_plan()
        .run(
            &DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE,
            ApprovalResolutionRequest(Box::new(ApprovalResolutionRequestBody {
                snap: reviewer,
                raw_decision: "approve".to_string(),
                actor: "proj-rc:explicit".to_string(),
                note: Some("Try granting writeScope to reviewer".to_string()),
                channel: ApprovalChannel::Agent,
                delivery_event_id: None,
                is_fake_provider: false,
                grant_write_scope: vec!["src/main.rs".to_string()],
            })),
        )
        .expect_err("reviewer must not receive code writeScope");
    assert!(
        err.contains("HA-ERR-PERM-003"),
        "expected HA-ERR-PERM-003, got: {err}"
    );
}

#[test]
fn deadline_guard_protects_rfr_with_busy_parent_and_escalates_root_internal_approval() {
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::ReadyForReviewParentBusy,
            threshold_reached: true,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::KeepWaiting
    );
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::RootInternalApprovalWait,
            threshold_reached: false,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::KeepWaiting
    );
    assert_eq!(
        evaluate_deadline_guard(DeadlineGuardFacts {
            kind: DeadlineGuardKind::RootInternalApprovalWait,
            threshold_reached: true,
            escalation_stage: 0,
        }),
        DeadlineGuardAction::EscalateInternalApprovalToHuman
    );
}

#[test]
fn unknown_prefixed_tool_returns_input_error_with_suggestion_not_perm_denied() {
    let policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Reviewer),
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
        project_has_inflight_execution: false,
    });
    let calls = vec![
        ToolCall {
            call_id: "c1".to_string(),
            name: "ledger.bug.search".to_string(),
            arguments: BTreeMap::new(),
        },
        ToolCall {
            call_id: "c2".to_string(),
            name: "write_file".to_string(),
            arguments: BTreeMap::new(),
        },
        ToolCall {
            call_id: "c3".to_string(),
            name: "totally.unknown_tool".to_string(),
            arguments: BTreeMap::new(),
        },
    ];
    let decisions = authorize_turn_tool_calls(&calls, &policy, &[]);
    match &decisions[0].1 {
        TurnToolAuthDecision::Denied(res) => {
            assert!(
                res.output.contains("HA-ERR-INPUT-002"),
                "ledger.bug.search must return HA-ERR-INPUT-002, got: {}",
                res.output
            );
            assert!(
                !res.output.contains("HA-ERR-PERM-001"),
                "unknown tool must not report HA-ERR-PERM-001, got: {}",
                res.output
            );
            assert!(
                res.output.contains("bug.search"),
                "must suggest canonical tool bug.search, got: {}",
                res.output
            );
        }
        TurnToolAuthDecision::Allowed(_) => panic!("ledger.bug.search should not execute directly"),
    }
    match &decisions[1].1 {
        TurnToolAuthDecision::Denied(res) => {
            assert!(
                res.output.contains("HA-ERR-PERM-001"),
                "known disallowed tool write_file must keep HA-ERR-PERM-001, got: {}",
                res.output
            );
        }
        TurnToolAuthDecision::Allowed(_) => panic!("reviewer must not call write_file"),
    }
    match &decisions[2].1 {
        TurnToolAuthDecision::Denied(res) => {
            assert!(
                res.output.contains("HA-ERR-INPUT-002"),
                "unknown tool must return HA-ERR-INPUT-002, got: {}",
                res.output
            );
            assert!(!res.output.contains("HA-ERR-PERM-001"));
        }
        TurnToolAuthDecision::Allowed(_) => panic!("unknown tool must be denied"),
    }
}
