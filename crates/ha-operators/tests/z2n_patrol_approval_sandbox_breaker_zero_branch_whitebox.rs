use ha_operators::subjects::s6_escalation_intake::s6_approval_resolution_plan;
use ha_operators::subjects::s7_patrol_telemetry::{
    plan_patrol_runner_key, s7_patrol_ingest, s7_watchdog_sweep, WatchdogSweepRequest,
    DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2n_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_tool_sandbox/surface.rs",
        "src/subjects/s4_execution/s4_swarm_spawn/breaker_lineage.rs",
        "src/subjects/s7_patrol_telemetry.rs",
        "src/subjects/s6_escalation_intake/approval_resolution.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2n_patrol_and_runner_paths_preserved() {
    assert_eq!(
        plan_patrol_runner_key("proj-alpha:patrol").expect("normalize patrol key"),
        "global:patrol"
    );
    assert_eq!(
        plan_patrol_runner_key("proj-alpha:explicit").expect("explicit runner"),
        "proj-alpha:explicit"
    );
    assert!(plan_patrol_runner_key("   ").is_err());
}

#[test]
fn z2n_chip_topologies_and_sweep_plan_preserved() {
    assert_eq!(s7_watchdog_sweep().inspect().graph.id, "S7WatchdogSweep");
    assert_eq!(s7_patrol_ingest().inspect().graph.id, "S7PatrolIngest");
    assert_eq!(
        s6_approval_resolution_plan().inspect().graph.id,
        "S6ApprovalResolutionPlan"
    );
    let admitted = s7_watchdog_sweep()
        .run(&DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE, WatchdogSweepRequest::default())
        .expect("watchdog sweep plan");
    assert!(!admitted.phase_plan.phases().is_empty());
}
