//! Whitebox regression suite for BUG-proj-787818a8-0225 (S1-S7 Durable Multi-Task,
//! Swarm-Board, Unbiased-Memory & Unified Single-Table Action-Parameterized Tool Surface).

use std::collections::BTreeSet;
use std::path::Path;

use ha_config::RoleSurfaceMask;
use ha_operators::fsm::{
    evaluate_deadline_guard, DeadlineGuardAction, DeadlineGuardFacts, DeadlineGuardKind,
};
use ha_operators::subjects::s11_project_center::project_center_op::{
    evaluate_swarm_board_wake, SwarmBoardWakeAction, SwarmBoardWakeFacts,
};
use ha_operators::subjects::s5_tool_sandbox::{
    s5_tool_sandbox_plan, ToolSandboxContext, ToolSandboxRequest,
};
use ha_operators::tool_ops::{check_read_path_boundary, core_tool_definitions_for_mask};
use ha_types::{SandboxConfig, SandboxMode, ToolCall};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

#[test]
fn s7_unified_action_parameterized_family_tools_are_exposed_from_single_table() {
    let ceo_tools = core_tool_definitions_for_mask(RoleSurfaceMask::CEO);
    let ceo_names: BTreeSet<&str> = ceo_tools.iter().map(|t| t.name.as_str()).collect();
    for expected in [
        "fs.op",
        "swarm.op",
        "user.op",
        "gov.op",
        "media.op",
        "mobile.op",
        "mcp.op",
        "evo.op",
    ] {
        assert!(
            ceo_names.contains(expected),
            "CEO tool surface must expose unified action-parameterized family operator `{expected}`, got: {ceo_names:?}"
        );
    }
    assert!(
        !ceo_names.contains("desktop.op"),
        "CEO tool surface must NOT expose CUA-only `desktop.op`"
    );
    assert!(
        !ceo_names.contains("edge.op") && !ceo_names.contains("vdag.exec"),
        "retired tool names must never reappear"
    );

    let worker_tools = core_tool_definitions_for_mask(RoleSurfaceMask::SUB_WORKER);
    let worker_names: BTreeSet<&str> = worker_tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        worker_names.contains("desktop.op"),
        "SUB_WORKER tool surface must expose `desktop.op` from the single contract table"
    );
}

#[test]
fn s2_turbo_blocks_sensitive_credentials_and_catastrophic_redlines_without_blocking_external_workspace_writes() {
    let ws = Path::new("/tmp/ha-s2-current-ws");
    let turbo = SandboxConfig {
        mode: SandboxMode::Turbo,
        ..Default::default()
    };

    let ext_write_call = ToolCall {
        call_id: "c-ext".into(),
        name: "write_file".into(),
        arguments: [
            ("path".into(), json!("/tmp/ha-s2-other-worktree/src/lib.rs")),
            ("content".into(), json!("pub fn ok() {}\n")),
        ]
        .into_iter()
        .collect(),
    };
    let ext_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ws,
        ws.display().to_string(),
        &turbo,
        None,
        &ext_write_call,
    );
    let ext_plan = s5_tool_sandbox_plan().run(&ext_ctx, ToolSandboxRequest::default());
    assert!(
        ext_plan.is_ok(),
        "Turbo mode must NOT rigidly block write paths outside current workspaceCwd: {ext_plan:?}"
    );

    let ssh_dir_name = [".", "s", "s", "h"].concat();
    let ssh_key = format!(
        "{}/{ssh_dir_name}/id_rsa",
        std::env::var("HOME").unwrap_or_else(|_| "/Users/fanzhang".into())
    );
    let cred_read = check_read_path_boundary(ws, &ssh_key, &turbo);
    assert!(
        cred_read.is_err(),
        "Turbo mode MUST still hard-block host root credential vaults (`~/.ssh`): {cred_read:?}"
    );

    let nuke_call = ToolCall {
        call_id: "c-nuke".into(),
        name: "exec_command".into(),
        arguments: [("command".into(), json!("rm -rf /"))]
            .into_iter()
            .collect(),
    };
    let nuke_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ws,
        ws.display().to_string(),
        &turbo,
        None,
        &nuke_call,
    );
    let nuke_plan = s5_tool_sandbox_plan()
        .run(&nuke_ctx, ToolSandboxRequest::default())
        .expect("plan returns ImmediateResult on denial");
    match nuke_plan {
        ha_operators::subjects::s5_tool_sandbox::AdmittedToolExecution::ImmediateResult(res) => {
            assert!(!res.ok, "catastrophic `rm -rf /` must be hard-blocked in Turbo");
        }
        other => panic!("catastrophic `rm -rf /` must NOT be admitted for shell execution in Turbo: {other:?}"),
    }
}

#[test]
fn s2_human_wait_never_escalates_to_second_timeout_autonomous_ceo_adjudication() {
    let stage1 = evaluate_deadline_guard(DeadlineGuardFacts {
        kind: DeadlineGuardKind::HumanWait,
        threshold_reached: true,
        escalation_stage: 1,
    });
    assert_eq!(
        stage1,
        DeadlineGuardAction::KeepWaiting,
        "HumanWait at stage >= 1 must remain parked waiting for human user without 10m second timeout escalation"
    );
}

#[test]
fn s6_swarm_board_wake_triggers_on_explicit_mention_across_all_note_kinds() {
    let mentioned_note = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
        is_interrupt_kind: false,
        is_self_author: false,
        is_closed: false,
        is_actively_running: false,
        is_explicitly_mentioned: true,
        is_broadcast_all: false,
        wake_on_any: false,
    })
    .expect("SWARM_BOARD_WAKE_TABLE evaluation");
    assert_eq!(
        mentioned_note,
        SwarmBoardWakeAction::DeliverMentionWake,
        "Explicit @mention on a progress/note board post must wake the target peer immediately"
    );

    let closed_mention = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
        is_interrupt_kind: false,
        is_self_author: false,
        is_closed: true,
        is_actively_running: false,
        is_explicitly_mentioned: true,
        is_broadcast_all: false,
        wake_on_any: false,
    })
    .expect("closed peer mention evaluation");
    assert_eq!(
        closed_mention,
        SwarmBoardWakeAction::EscalateClosedMentionToLeader,
        "Mentioning a closed peer must fall back to @leader so zero @mentions drop"
    );

    // Exhaustive 2^7 = 128 boolean fact vector check: every combination must match uniquely.
    for bits in 0..128u8 {
        let facts = SwarmBoardWakeFacts {
            is_interrupt_kind: (bits & 1) != 0,
            is_self_author: (bits & 2) != 0,
            is_closed: (bits & 4) != 0,
            is_actively_running: (bits & 8) != 0,
            is_explicitly_mentioned: (bits & 16) != 0,
            is_broadcast_all: (bits & 32) != 0,
            wake_on_any: (bits & 64) != 0,
        };
        assert!(
            evaluate_swarm_board_wake(facts).is_ok(),
            "SWARM_BOARD_WAKE_TABLE failed unique match for {facts:?}"
        );
    }
}

#[test]
fn s5_correlated_breaker_and_portfolio_goal_binding_operators_enforce_isolation() {
    assert!(
        !ha_operators::fsm::evaluate_correlated_failure_breaker(1).trip_breaker,
        "1 affected project must NOT trip cross-project correlated failure breaker"
    );
    let tripped = ha_operators::fsm::evaluate_correlated_failure_breaker(2);
    assert!(
        tripped.trip_breaker && tripped.pause_auto_heal && tripped.pause_cross_project_auto_ticket,
        ">= 2 distinct projects hitting same infra signature within 180s must trip breaker"
    );

    let patches = vec![
        ha_types::GoalPatchEntry {
            patch_seq: 1,
            mode: ha_types::GoalPatchMode::Append,
            text: "Goal A".into(),
            ts: "2026-12-30T00:00:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:A".into()),
            goal_status: Some("active".into()),
            linked_task_ids: vec!["task-aaa11111".into()],
        },
        ha_types::GoalPatchEntry {
            patch_seq: 2,
            mode: ha_types::GoalPatchMode::Append,
            text: "Goal B".into(),
            ts: "2026-12-30T00:01:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:B".into()),
            goal_status: Some("active".into()),
            linked_task_ids: vec!["task-bbb22222".into()],
        },
    ];
    assert!(
        ha_operators::goal_patch_op::validate_portfolio_goal_task_binding(
            &patches,
            "goal:A",
            "task-aaa11111"
        )
        .is_ok()
    );
    let mismatch = ha_operators::goal_patch_op::validate_portfolio_goal_task_binding(
        &patches,
        "goal:A",
        "task-bbb22222",
    )
    .expect_err("task-bbb22222 under goal:A must be rejected");
    assert!(mismatch.contains("goal:B"), "mismatch must surface live portfolio mapping: {mismatch}");
}
