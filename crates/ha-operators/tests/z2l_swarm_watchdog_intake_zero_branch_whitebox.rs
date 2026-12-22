use ha_operators::subjects::s4_swarm_spawn::s4_swarm_task_spawn;
use ha_operators::subjects::s6_escalation_intake::{
    evaluate_chat_preemption_for_session_iter, s6_chat_intake_route,
};
use ha_operators::subjects::s7_watchdog_repair_plan::{
    s7_watchdog_anomaly_repair_plan, WatchdogRepairContext, WatchdogRepairPlanRequest,
};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project,
    ChatPreemptionDisposition, TaskSnapshot, TaskStatus, TicketStatus, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{HashMap, HashSet};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2l_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s4_swarm_spawn/admitted_plan.rs",
        "src/subjects/s7_watchdog_repair_plan/orphan_alerts.rs",
        "src/subjects/s7_watchdog_repair_plan/ticket_holders.rs",
        "src/subjects/s6_escalation_intake/chat_intake_route.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2l_watchdog_orphan_alert_and_ticket_holder_paths_preserved() {
    let exp = default_explicit_agent_for_project("proj-z2l");
    let imp = default_implicit_agent_for_project("proj-z2l");
    let mk_task = |id: &str, status: TaskStatus| -> TaskSnapshot {
        serde_json::from_value(json!({
            "taskId": id,
            "title": format!("Task {id}"),
            "directive": "run",
            "projectId": "proj-z2l",
            "creatorId": "user",
            "agentKey": imp.clone(),
            "currentOwner": imp.clone(),
            "ownerEpoch": 1,
            "status": status,
            "stage": "executing",
            "createdAt": "2026-12-21T00:00:00Z",
            "updatedAt": "2026-12-21T00:00:00Z"
        }))
        .unwrap()
    };
    let orphan = mk_task("t-orphan", TaskStatus::Running);
    let tasks: HashMap<String, TaskSnapshot> =
        [(orphan.task_id.clone(), orphan)].into_iter().collect();
    let active = HashSet::new();
    let queue = Vec::new();
    let woken = HashMap::new();
    let reg: HashSet<String> = [exp.clone(), imp.clone(), DEFAULT_CEO_AGENT_KEY.into()]
        .into_iter()
        .collect();
    let empty_set = HashSet::new();
    let tickets: Vec<ha_types::TicketRecord> = vec![serde_json::from_value(json!({
        "ticketId": "tkt-z2l",
        "projectId": "proj-z2l",
        "kind": "work",
        "title": "Unattended work",
        "description": "desc",
        "status": TicketStatus::Open,
        "assigneeAgentKey": exp,
        "fromAgentKey": DEFAULT_CEO_AGENT_KEY,
        "createdAt": "2026-12-20T23:00:00Z",
        "updatedAt": "2026-12-20T23:00:00Z"
    }))
    .unwrap()];
    let is_shared = |_: &TaskSnapshot| false;
    let fallback_hub = |_: &TaskSnapshot| exp.clone();
    let ctx = WatchdogRepairContext {
        tasks: &tasks,
        active: &active,
        queue: &queue,
        patrol_woken_parents: &woken,
        registered_agents: &reg,
        auto_dispatch_enabled_projects: &empty_set,
        startup_gate_paused: false,
        paused_agents: &empty_set,
        paused_projects: &empty_set,
        default_provider_id: None,
        default_provider_circuit_open: false,
        all_tickets: &tickets,
        is_shared_main_session: &is_shared,
        resolve_fallback_explicit_hub: &fallback_hub,
    };
    let out = s7_watchdog_anomaly_repair_plan()
        .run(
            &ctx,
            WatchdogRepairPlanRequest {
                now_epoch_secs: 1_797_870_000,
                include_ticket_holders: true,
            },
        )
        .expect("watchdog plan")
        .0;
    assert_eq!(out.orphan_anomalies.len(), 1);
    assert_eq!(out.orphan_anomalies[0].task_id, "t-orphan");
    assert_eq!(out.holder_wake_batches.len(), 1);
    assert_eq!(out.holder_wake_batches[0].holder, exp);
}

#[test]
fn z2l_chat_preemption_and_topology_preserved() {
    let exp = default_explicit_agent_for_project("proj-z2l");
    let mut bg = serde_json::from_value::<TaskSnapshot>(json!({
        "taskId": "t-bg",
        "title": "BG",
        "directive": "run",
        "projectId": "proj-z2l",
        "creatorId": "user",
        "agentKey": exp,
        "currentOwner": exp,
        "ownerEpoch": 1,
        "status": "running",
        "stage": "executing",
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z"
    }))
    .unwrap();
    bg.last_input_is_human_origin = false;
    assert_eq!(
        evaluate_chat_preemption_for_session_iter(&exp, None, &[bg]),
        ChatPreemptionDisposition::PreemptActiveBackground
    );
    assert_eq!(s7_watchdog_anomaly_repair_plan().inspect().graph.id, "S7WatchdogAnomalyRepairPlan");
    assert_eq!(s6_chat_intake_route().inspect().graph.id, "S6ChatIntakeRoute");
    assert_eq!(s4_swarm_task_spawn().inspect().graph.id, "S4SwarmTaskSpawn");
}
