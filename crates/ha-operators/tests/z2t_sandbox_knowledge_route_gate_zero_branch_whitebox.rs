use ha_operators::subjects::s5_tool_sandbox::s5_tool_sandbox_plan;
use ha_operators::subjects::s5_turn_verification::s5_tool_exec_gate;
use ha_operators::subjects::s8_knowledge_design::{
    s8_design_admission, s8_memory_settlement, DesignAdmissionRequest,
    DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
};
use ha_types::{DesignSessionStatus, MemorySettlementTarget};
use pipeline_runtime::ontology::CompositeChip;
use ha_operators::fsm::DesignOp;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2t_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s8_knowledge_design/mod.rs",
        "src/subjects/s4_execution/s4_swarm_spawn/route_replay.rs",
        "src/subjects/s5_turn_verification/tool_exec_gate.rs",
        "src/subjects/s5_tool_sandbox/chip.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2t_chip_topologies_preserved() {
    assert_eq!(
        s8_memory_settlement().inspect().graph.id,
        "S8MemorySettlement"
    );
    assert_eq!(
        s8_design_admission().inspect().graph.id,
        "S8DesignAdmission"
    );
    assert_eq!(
        s5_tool_exec_gate().inspect().graph.id,
        "S5ToolExecGate"
    );
    assert_eq!(
        s5_tool_sandbox_plan().inspect().graph.id,
        "S5ToolSandboxPlan"
    );
}

#[test]
fn z2t_design_admission_and_memory_target_behavior_preserved() {
    let admitted = s8_design_admission()
        .run(
            &DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
            DesignAdmissionRequest {
                design_id: "design-1".into(),
                project_id: "proj-s8".into(),
                current_status: DesignSessionStatus::Ready,
                op: DesignOp::Start,
                has_draft: false,
            },
        )
        .unwrap();
    assert_eq!(admitted.to, DesignSessionStatus::Running);
    assert_eq!(admitted.event_type, "design.updated");

    let missing = s8_memory_settlement()
        .run(
            &ha_operators::subjects::s8_knowledge_design::DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
            ha_operators::subjects::s8_knowledge_design::MemorySettlementRequest {
                memory_id: "mem-missing".into(),
                approved: false,
                is_human_actor: true,
                entry: None,
            },
        )
        .unwrap();
    assert_eq!(missing.target, MemorySettlementTarget::SkipMissing);
}
