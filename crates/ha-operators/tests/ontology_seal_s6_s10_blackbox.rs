use ha_operators::subjects::{
    s10_provider_routing::{
        s10_provider_failover, s10_provider_select,
    },
    s6_escalation_intake::{s6_inbox_intake, InboxIntakeRequest, DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE},
    s7_patrol_telemetry::{
        s7_patrol_ingest, PatrolEventIngestRequest, DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
    },
    s8_knowledge_design::{
        s8_design_admission, s8_memory_settlement, DesignAdmissionRequest,
        MemorySettlementRequest, DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
        DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
    },
    s9_edge_channels::{
        s9_cluster_route, ClusterRouteRequest, DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
    },
};
use ha_operators::fsm::DesignOp;
use ha_operators::patrol_pool_op::{PatrolEventIngestPayload, PatrolSourceConfig};
use ha_types::{
    DesignSessionStatus, InboxCategory, InboxPriority, ProviderFailoverMode,
    ProviderFailoverRequest, ProviderRoutingContext, ProviderSelectMode, ProviderSelectRequest,
};
use pipeline_runtime::ontology::CompositeChip;
use std::fs;
use std::path::Path;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

#[test]
fn s6_s10_producer_chips_emit_sealed_proofs_and_all_build_gates_wire_g13c() {
    // 1. All 6 build.rs gates must wire G13c mint-seal protection.
    for crate_name in [
        "ha-operators",
        "ha-runtime",
        "ha-server",
        "ha-plugins",
        "ha-store",
        "ha-ui",
    ] {
        let build_path = repo_root().join(format!("crates/{crate_name}/build.rs"));
        let src = fs::read_to_string(&build_path).unwrap();
        assert!(
            src.contains("check_forbidden_mint_seal_usage"),
            "{crate_name}/build.rs must invoke check_forbidden_mint_seal_usage"
        );
    }
    let ops_build =
        fs::read_to_string(repo_root().join("crates/ha-operators/build.rs")).unwrap();
    assert!(
        ops_build.contains("!in_subjects")
            || ops_build.contains("!rel.starts_with(\"subjects/\")")
            || (ops_build.contains("if in_subjects {")
                && ops_build.contains("else {\n                violations.extend(check_forbidden_proof_struct_literals")),
        "ha-operators/build.rs must exempt only subjects/ from G13c"
    );

    // 2. S6 inbox intake chip produces valid proof.
    let inbox = s6_inbox_intake()
        .run(
            &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
            InboxIntakeRequest {
                target_agent_key: Box::new("proj-demo:explicit".into()),
                project_id: Some(Box::new("proj-demo".into())),
                category: InboxCategory::Task,
                priority: InboxPriority::P1,
                title: Box::new("Verify seal".into()),
                summary: Box::new("Check sealed output".into()),
                source: Box::new("test".into()),
                dedupe_key: None,
                ref_task_id: None,
                ref_ticket_id: None,
                existing_active_match: None,
            },
        )
        .expect("s6_inbox_intake");
    assert!(format!("{inbox:?}").contains("proj-demo:explicit"));

    // 3. S7 patrol ingest chip produces valid proof.
    let patrol = s7_patrol_ingest()
        .run(
            &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
            PatrolEventIngestRequest {
                source: Some(Box::new(PatrolSourceConfig {
                    source_id: "src-1".into(),
                    project_id: "proj-demo".into(),
                    target_agent_key: "proj-demo:explicit".into(),
                    token: "tok".into(),
                    silence_secs: 60,
                    min_priority_when_busy: InboxPriority::P0,
                    min_priority_when_idle: InboxPriority::P1,
                    enabled: true,
                    description: String::new(),
                    updated_at: "2026-12-30T00:00:00Z".into(),
                })),
                provided_token: Some("tok".into()),
                payload: Box::new(PatrolEventIngestPayload {
                    source_id: "src-1".into(),
                    dedup_key: Some("k1".into()),
                    status: Some("alert".into()),
                    severity: Some("p1".into()),
                    summary: Some("Disk high".into()),
                    fingerprint: None,
                    metrics: None,
                }),
                existing_event: None,
                silenced_until_epoch: None,
                now_epoch: 100,
            },
        )
        .expect("s7_patrol_ingest");
    assert!(format!("{patrol:?}").contains("src-1"));

    // 4. S8 memory settlement & design admission chips produce valid proofs.
    let mem = s8_memory_settlement()
        .run(
            &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
            MemorySettlementRequest {
                memory_id: "mem-seal".into(),
                approved: false,
                is_human_actor: true,
                is_ceo_delegated: false,
                entry: None,
            },
        )
        .expect("s8_memory_settlement");
    assert!(format!("{mem:?}").contains("SkipMissing"));

    let design = s8_design_admission()
        .run(
            &DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE,
            DesignAdmissionRequest {
                design_id: "dsg-seal".into(),
                project_id: "proj-demo".into(),
                current_status: DesignSessionStatus::Ready,
                op: DesignOp::Start,
                has_draft: false,
            },
        )
        .expect("s8_design_admission");
    assert!(format!("{design:?}").contains("design.updated"));

    // 5. S9 cluster route chip produces valid proof.
    let cluster = s9_cluster_route()
        .run(
            &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
            ClusterRouteRequest {
                local_node_id: "node-a".into(),
                target_node_id: "node-b".into(),
                topic: "qqbot.inbound".into(),
                endpoint_url: Some("https://100.77.0.2:18790".into()),
                peer_known: true,
                peer_online: true,
                require_known_peer: true,
                durable_outbox_on_offline: false,
            },
        )
        .expect("s9_cluster_route");
    assert!(format!("{cluster:?}").contains("DirectHttpWithZtermFallback"));

    // 6. S10 provider select & failover chips produce valid proofs.
    let mut ctx = ProviderRoutingContext::default();
    ctx.provider_mode = "fake".into();
    ctx.task_role_key = Some("explicit".into());
    let selected = s10_provider_select()
        .run(
            &ctx,
            ProviderSelectRequest {
                mode: ProviderSelectMode::TaskTurn,
                is_subagent: false,
                allow_default_fallback: true,
                require_enabled: false,
                require_auth_and_circuit: false,
                provider_id: None,
                model_override: None,
                agent_key: None,
            },
        )
        .expect("s10_provider_select");
    assert!(format!("{selected:?}").contains("DefaultEndpointFallback"));

    let failover = s10_provider_failover()
        .run(
            &ctx,
            ProviderFailoverRequest {
                mode: ProviderFailoverMode::TaskRoleFallback,
                design_member_blocked: true,
                agent_key: None,
                exclude_providers: &[],
            },
        )
        .expect("s10_provider_failover");
    assert!(format!("{failover:?}").contains("design_member_blocked: true"));
}
