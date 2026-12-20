use ha_operators::subjects::s7_boot_recovery_plan::{
    s7_boot_recovery_plan, BootRecoveryContext, BootRecoveryPlanRequest,
};
use ha_operators::subjects::s9_edge_channels::{
    s9_browser_op_plan, s9_browser_takeover_plan, BrowserControlPlanMode, BrowserOpPlanRequest,
    BrowserSessionBackend, BrowserTakeoverPlanAction, BrowserTakeoverPlanRequest,
    DEFAULT_S9_BROWSER_OP_POLICY_TABLE, DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE,
};
use ha_types::{ConsoleAgentRole, TaskSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use std::collections::HashSet;

#[test]
fn browser_op_and_takeover_chips_cover_backend_and_fresh_snapshot_plans() {
    let with_cdp = s9_browser_op_plan()
        .run(
            &DEFAULT_S9_BROWSER_OP_POLICY_TABLE,
            BrowserOpPlanRequest { cdp_port: Some(9222), ego_browser_available: true, session_exists: false },
        )
        .unwrap();
    assert_eq!(with_cdp.backend, BrowserSessionBackend::ChromeCdp);
    assert!(with_cdp.was_new_session);

    let zero_port = s9_browser_op_plan()
        .run(
            &DEFAULT_S9_BROWSER_OP_POLICY_TABLE,
            BrowserOpPlanRequest { cdp_port: Some(0), ego_browser_available: true, session_exists: true },
        )
        .unwrap();
    assert_eq!(zero_port.normalized_cdp_port, None);
    assert_eq!(zero_port.backend, BrowserSessionBackend::EgoBrowser);
    assert!(zero_port.uses_ego_browser);

    let pending = s9_browser_takeover_plan()
        .run(
            &DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE,
            BrowserTakeoverPlanRequest {
                action: BrowserTakeoverPlanAction::RequestTakeover,
                in_flight_op: true,
                current_mode: BrowserControlPlanMode::AgentActive,
            },
        )
        .unwrap();
    assert_eq!(pending.next_mode, BrowserControlPlanMode::TakeoverPending);
    assert!(!pending.requires_fresh_snapshot);

    let release = s9_browser_takeover_plan()
        .run(
            &DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE,
            BrowserTakeoverPlanRequest {
                action: BrowserTakeoverPlanAction::ReleaseToAgent,
                in_flight_op: false,
                current_mode: BrowserControlPlanMode::HumanControl,
            },
        )
        .unwrap();
    assert_eq!(release.next_mode, BrowserControlPlanMode::AgentActive);
    assert!(release.requires_fresh_snapshot);
}

#[test]
fn boot_recovery_chip_plans_interrupted_running_task_resume() {
    let task: TaskSnapshot = serde_json::from_value(serde_json::json!({
        "taskId": "t1",
        "title": "Fix bug",
        "directive": "do work",
        "projectId": "proj-a",
        "creatorId": "global:ceo",
        "currentOwner": "global:implicit",
        "agentKey": "global:implicit",
        "ownerEpoch": 1,
        "stage": "executing",
        "status": "running",
        "createdAt": "2026-12-09T00:00:00Z",
        "updatedAt": "2026-12-09T00:00:00Z"
    }))
    .unwrap();
    let tasks = vec![task];
    let ctx = BootRecoveryContext {
        tasks: &tasks,
        tickets: &[],
        shared_main_with_unfinished_turn: &HashSet::new(),
        pending_timer_task_ids: &HashSet::new(),
        paused_projects: &HashSet::new(),
        paused_agents: &HashSet::new(),
        paused_task_ids: &HashSet::new(),
    };
    let plan = s7_boot_recovery_plan()
        .run(&ctx, BootRecoveryPlanRequest { recovery_enabled: true })
        .unwrap()
        .0
        .unwrap();
    assert_eq!(plan.resume_tasks.len(), 1);
    assert_eq!(plan.resume_tasks[0].task_id, "t1");
    assert!(ConsoleAgentRole::from_agent_key("global:implicit") == ConsoleAgentRole::Implicit);
}
