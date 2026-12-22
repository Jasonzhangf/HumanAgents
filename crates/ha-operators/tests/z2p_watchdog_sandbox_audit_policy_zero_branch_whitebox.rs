use ha_operators::fsm::evaluate_project_swarm_concurrency_policy;
use ha_operators::subjects::s4_execution::s4_dead_upstream_audit_dispatch;
use ha_operators::subjects::s4_swarm_spawn::{
    expand_swarm_spawn_shards_with_policy, s4_swarm_task_spawn, swarm_role_label_for,
};
use ha_operators::subjects::s5_tool_sandbox::s5_tool_sandbox_plan;
use ha_operators::subjects::s7_watchdog_repair_plan::s7_watchdog_anomaly_repair_plan;
use ha_types::{SubagentRole, ToolCall};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2p_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s7_watchdog_repair_plan/review_wakes.rs",
        "src/subjects/s5_tool_sandbox/boundary.rs",
        "src/subjects/s4_execution/dead_upstream_audit.rs",
        "src/subjects/s4_swarm_spawn/policy.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2p_chip_topologies_preserved() {
    assert_eq!(
        s4_dead_upstream_audit_dispatch().inspect().graph.id,
        "S4DeadUpstreamAuditDispatch"
    );
    assert_eq!(
        s4_swarm_task_spawn::<'static>().inspect().graph.id,
        "S4SwarmTaskSpawn"
    );
    assert_eq!(s5_tool_sandbox_plan().inspect().graph.id, "S5ToolSandboxPlan");
    assert_eq!(
        s7_watchdog_anomaly_repair_plan::<'static>()
            .inspect()
            .graph
            .id,
        "S7WatchdogAnomalyRepairPlan"
    );
}

#[test]
fn z2p_swarm_policy_shards_and_roles_preserved() {
    assert_eq!(swarm_role_label_for(Some(SubagentRole::Reviewer)), "reviewer");
    assert_eq!(swarm_role_label_for(None), "lead");
    let mut arguments = BTreeMap::new();
    arguments.insert(
        "shards".to_string(),
        json!([
            {"title": "a"},
            {"title": "b"}
        ]),
    );
    let call = ToolCall {
        call_id: "c1".into(),
        name: "task.create".into(),
        arguments,
    };
    let default_policy = evaluate_project_swarm_concurrency_policy(
        &ha_types::ProjectConcurrencyConfig {
            high_concurrency: true,
            max_concurrency: 17,
            berserk_mode: false,
        },
    );
    let expanded = expand_swarm_spawn_shards_with_policy(&call, &default_policy)
        .unwrap()
        .unwrap();
    assert_eq!(expanded.len(), 2);
    assert_eq!(expanded[1].call_id, "c1:shard:1");
    assert_eq!(expanded[1].arguments.get("title"), Some(&Value::String("b".into())));
}