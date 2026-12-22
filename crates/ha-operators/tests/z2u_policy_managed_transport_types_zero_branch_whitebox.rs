use ha_operators::fsm::managed_exec_fsm_op::ExecWaitMode;
use ha_operators::subjects::s10_provider_routing::{
    resolve_single_turn_transport, SingleTurnTransportRoute,
};
use ha_operators::subjects::s4_execution::{
    plan_managed_child_exit, plan_managed_spawn_failure, ManagedChildExitPlan,
    ManagedSpawnFailureAction,
};
use ha_operators::subjects::s5_tool_sandbox::s5_tool_sandbox_plan;
use ha_operators::subjects::s5_turn_verification::s5_tool_exec_gate;
use ha_types::ManagedExecStatus;
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2u_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_context_plan/policy.rs",
        "src/subjects/s4_execution/managed.rs",
        "src/subjects/s10_provider_routing/transport.rs",
        "src/subjects/s5_tool_sandbox/types.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2u_chip_topologies_preserved() {
    assert_eq!(
        s5_tool_sandbox_plan().inspect().graph.id,
        "S5ToolSandboxPlan"
    );
    assert_eq!(
        s5_tool_exec_gate().inspect().graph.id,
        "S5ToolExecGate"
    );
}

#[test]
fn z2u_policy_managed_transport_behaviors_preserved() {
    assert_eq!(
        resolve_single_turn_transport("https://example.com").unwrap(),
        SingleTurnTransportRoute::HttpCodec
    );
    let empty = resolve_single_turn_transport("   ").unwrap();
    assert_eq!(
        empty,
        SingleTurnTransportRoute::RejectInvalidEndpoint {
            reason: "Provider baseUrl 无效或缺少协议前缀: <empty>".to_string()
        }
    );
    let bad = resolve_single_turn_transport("ftp://host").unwrap();
    assert_eq!(
        bad,
        SingleTurnTransportRoute::RejectInvalidEndpoint {
            reason: "Provider baseUrl 无效或缺少协议前缀: ftp://host".to_string()
        }
    );

    assert_eq!(
        plan_managed_spawn_failure(ExecWaitMode::ImmediateAsyncDetach),
        ManagedSpawnFailureAction::RegisterFailedBackgroundJob
    );
    assert_eq!(
        plan_managed_spawn_failure(ExecWaitMode::BoundedSyncOnly),
        ManagedSpawnFailureAction::SurfaceError
    );
    assert_eq!(
        plan_managed_spawn_failure(ExecWaitMode::SyncGraceThenAutoDetach),
        ManagedSpawnFailureAction::SurfaceError
    );

    assert_eq!(
        plan_managed_child_exit(true, None),
        ManagedChildExitPlan {
            status: ManagedExecStatus::Succeeded,
            exit_code: None,
            failed: false,
        }
    );
    assert_eq!(
        plan_managed_child_exit(false, Some(2)),
        ManagedChildExitPlan {
            status: ManagedExecStatus::Failed,
            exit_code: Some(2),
            failed: true,
        }
    );
    assert_eq!(
        plan_managed_child_exit(false, None),
        ManagedChildExitPlan {
            status: ManagedExecStatus::Failed,
            exit_code: Some(-1),
            failed: true,
        }
    );
}
