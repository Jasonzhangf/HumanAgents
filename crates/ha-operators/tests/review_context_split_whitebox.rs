use ha_operators::context_op::{
    browser::LOCAL_BROWSER_PROBE_CANDIDATE_TABLE,
    compaction::build_compaction_resume_instruction,
    history::build_checkpoints_context_prompt,
    reference_messages::{build_memory_reference_message, clamp_prompt_cache_key},
    skills::classify_skill_scope_kind,
    static_prompt::DEFAULT_WORKSPACE_INSTRUCTION_POLICY_TABLE,
    telemetry::TelemetryRoleClass,
    workspace_instructions::ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
    workspace_models::WorkspaceInstructionsBreakdown,
};
use ha_operators::review_op::{
    acceptance_facts::{EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceFacts},
    acceptance_rules::EngineeringDeliveryAcceptanceVerdict,
    acceptance_types::{AcceptanceConsumer, ReviewTierFacts},
    child_scope::REVIEW_RECEIPT_GATE_SCOPE_TABLE,
    circuit_breaker::REVIEW_CIRCUIT_BREAKER_TABLE,
    gate::MIN_REVIEW_REPORT_BYTES,
    ownership_verdict::{resolve_review_verdict, OwnershipReturnDisposition},
    review_tier::{evaluate_review_tier, path_is_high_risk_review_surface},
};

#[test]
fn whitebox_review_and_context_op_are_split_into_owned_submodules() {
    assert_eq!(MIN_REVIEW_REPORT_BYTES, 1);
    assert!(!REVIEW_RECEIPT_GATE_SCOPE_TABLE.is_empty());
    assert!(!REVIEW_CIRCUIT_BREAKER_TABLE.is_empty());
    assert!(path_is_high_risk_review_surface("crates/ha-operators/src/subjects/mod.rs"));
    let tier = evaluate_review_tier(ReviewTierFacts {
        has_recorded_paths: true,
        touches_high_risk_surface: false,
        is_docs_or_config_only: true,
        changed_file_count_le_3: true,
        has_mechanical_verification: false,
    });
    assert!(tier.is_ok());
    assert_eq!(resolve_review_verdict(Some("pass"), "succeeded").unwrap(), Some("ok"));
    let _consumer = AcceptanceConsumer::TaskCloseSucceeded;
    let _kind = EngineeringAcceptanceFailureKind::MissingReceipt;
    let _facts_type: Option<&EngineeringDeliveryAcceptanceFacts<'_>> = None;
    let _verdict_type: Option<EngineeringDeliveryAcceptanceVerdict> = None;
    let _disp_type: Option<OwnershipReturnDisposition> = None;

    assert_eq!(build_checkpoints_context_prompt(&[]), "");
    let _breakdown = WorkspaceInstructionsBreakdown::default();
    assert!(!LOCAL_BROWSER_PROBE_CANDIDATE_TABLE.is_empty());
    assert!(classify_skill_scope_kind("workspace").is_ok());
    assert!(!ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE.is_empty());
    let _ = DEFAULT_WORKSPACE_INSTRUCTION_POLICY_TABLE;
    assert_eq!(clamp_prompt_cache_key("short"), "short");
    assert!(build_memory_reference_message("ref").is_some());
    assert_eq!(TelemetryRoleClass::Leaf, TelemetryRoleClass::Leaf);
    assert!(build_compaction_resume_instruction("cp-1", 3).contains("cp-1"));
}
