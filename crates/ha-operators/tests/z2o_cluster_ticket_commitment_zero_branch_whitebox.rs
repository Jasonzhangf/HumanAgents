use ha_operators::subjects::s3_cluster_ticket_sync::{
    build_remote_agent_comm_op_request_pure, plan_remote_ask_to_ceo_forward,
    s3_incoming_ticket_report_settlement_plan, s3_remote_ticket_recovery_plan,
    s9_provider_error_intake_plan,
};
use ha_operators::subjects::s3_commitment::{
    s3_ticket_create_admission, s3_ticket_dispatch, s3_ticket_settlement,
};
use pipeline_runtime::ontology::CompositeChip;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2o_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s3_cluster_ticket_sync.rs",
        "src/subjects/s4_execution/s4_swarm_spawn/classification_archive.rs",
        "src/subjects/s3_commitment.rs",
        "src/subjects/s11_projection/s11_runtime_projection_plan/read_model.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2o_remote_ask_and_comm_request_paths_preserved() {
    let plan = plan_remote_ask_to_ceo_forward(
        "node-a",
        "task-1",
        "巡检恢复",
        "proj:explicit",
        "是否继续？",
        &["继续".to_string(), "停止".to_string()],
    );
    assert_eq!(plan.remote_sender, "remote:node-a:proj:explicit");
    assert!(plan.body.contains("可选方案：继续 / 停止"));
    let (url, payload) =
        build_remote_agent_comm_op_request_pure("http://node-a:4444/", "a:b", "ceo", "s", "b");
    assert_eq!(url, "http://node-a:4444/api/op/agent/a%3Ab");
    assert_eq!(payload["toAgentKey"], "ceo");
}

#[test]
fn z2o_chip_topologies_preserved() {
    assert_eq!(s3_ticket_create_admission().inspect().graph.id, "S3TicketCreateAdmission");
    assert_eq!(s3_ticket_dispatch().inspect().graph.id, "S3TicketDispatch");
    assert_eq!(s3_ticket_settlement().inspect().graph.id, "S3TicketSettlement");
    assert_eq!(
        s3_remote_ticket_recovery_plan().inspect().graph.id,
        "S3RemoteTicketRecoveryPlan"
    );
    assert_eq!(
        s3_incoming_ticket_report_settlement_plan().inspect().graph.id,
        "S3IncomingTicketReportSettlementPlan"
    );
    assert_eq!(
        s9_provider_error_intake_plan().inspect().graph.id,
        "S9ProviderErrorIntakePlan"
    );
}
