use ha_compile_gate::{
    check_handwritten_string_match, check_ontology_egress_unwrap_leakage,
    check_ontology_proof_struct_fields, check_ontology_serde_entry_bypass, collect_rs_files,
    contains_fn_decl, contains_manual_table_scan, strip_comments_and_cfg_test,
};
use std::fs;
use std::path::Path;

// One-way ratchet allowlists for existing legacy ontology boundary debt.
// Every new violation is blocked at compile time; burn these lists down to empty.

/// G12 ratchet: sealed ontology structs currently deriving `Deserialize` + `#[serde(transparent)]`.
const ALLOWED_G12_TRANSPARENT_ONTOLOGY_STRUCTS: &[&str] = &["ProjectScopeId"];

/// G13a ratchet: legacy proof/stage structs currently exposing `pub` fields pending Wave 2 sealing.
const ALLOWED_G13_PUB_PROOF_STRUCTS: &[&str] = &[
    "AdmittedBoardProjection",
    "AdmittedBugCreate",
    "AdmittedBugDispatch",
    "AdmittedBugTransition",
    "AdmittedBugViewProjection",
    "AdmittedChatIntakeRoute",
    "AdmittedCloseTurn",
    "AdmittedClusterRoute",
    "AdmittedDesignTransition",
    "AdmittedEscalationTriage",
    "AdmittedInboxIntake",
    "AdmittedMemorySettlement",
    "AdmittedPatrolEvent",
    "AdmittedProviderFailover",
    "AdmittedProviderSelect",
    "AdmittedQqbotInbound",
    "AdmittedReviewAcceptance",
    "AdmittedStreamStepRoute",
    "AdmittedTaskCreate",
    "AdmittedTaskMutation",
    "AdmittedTaskWakeup",
    "AdmittedTicketDispatch",
    "AdmittedTicketSettlement",
    "AdmittedToolBatch",
    "AdmittedWorkspaceCreate",
    "AuthoritativeStatusProjection",
    "AuthorizedPolicyPlan",
    "AuthorizedPolicyScope",
    "ValidatedBoardProjectionScope",
    "ValidatedBugViewInputs",
    "ValidatedChatIntake",
    "ValidatedCloseTurnOwnership",
    "ValidatedPolicyScope",
    "ValidatedProviderFailover",
    "ValidatedProviderSelect",
    "ValidatedWorkspaceRole",
];

/// G14 ratchet: legacy ontology types exposing `Deref` / `DerefMut` / `From<T> for String`.
const ALLOWED_G14_DEREF_TYPES: &[&str] = &[
    "ProjectScopeId",
    "CloseTurnRequest",
    "DeadUpstreamAuditProjection",
];

/// G14 ratchet: legacy ontology ID types wired via `impl_ontology_str_ref!`.
const ALLOWED_G14_STR_REF_MACRO_TYPES: &[&str] = &[
    "TaskExecutionRef",
    "DesignSessionRef",
    "MemorySettlementRef",
    "EscalationTargetRef",
    "PatrolSweepRef",
    "BugArchiveRef",
    "TicketCommitmentRef",
];

/// G15 ratchet: exact legacy function keys in `ha-types/src/` containing handwritten string-literal `match`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "identity.rs::InboxPriority::from_str_loose",
    "identity.rs::InboxCategory::from_str_loose",
    "mcp.rs::McpEventDeliveryMode::from_wire_str",
    "ontology/mod.rs::CloseStopReason::parse_str",
    "plugin.rs::UpgradeInboxStatus::parse_wire",
    "task.rs::TaskCategory::parse_loose",
    "task.rs::InteractiveMode::parse_wire",
    "task.rs::InteractiveMode::parse_loose",
    "task.rs::TaskKind::parse_loose",
    "task.rs::DispatchPurpose::parse_loose",
    "task.rs::DeliveryOutcome::parse_loose",
    "task.rs::ReviewVerdict::parse_loose",
    "ticket_bug.rs::BugStatus::parse_loose",
    "ticket_bug.rs::TicketStatus::parse_loose",
    "ticket_bug.rs::normalize_bug_severity",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    if let Err(violations) = check_crate_dir(Path::new(&manifest_dir)) {
        panic!(
            "COMPILE_GATE_VIOLATION ha-types: {} violation(s) detected:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let src_dir = crate_dir.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    files.sort();
    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src_dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(content) = fs::read_to_string(&file) else { continue };
        let prod = strip_comments_and_cfg_test(&content);
        let lines: Vec<&str> = prod.lines().collect();
        for (idx, line) in lines.iter().copied().enumerate() {
            if contains_manual_table_scan(&lines, idx)
                || contains_fn_decl(line, "table_rows")
                || contains_fn_decl(line, "table_select")
            {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{}:{}: manual table scan or table_rows/table_select helper is forbidden; use appsdk_table_engine.",
                    rel,
                    idx + 1
                ));
            }
        }
        // G12/G13a/G14: AST ontology boundary mediation checks (ontology/ only).
        if rel.starts_with("ontology/") {
            violations.extend(check_ontology_serde_entry_bypass(
                &rel,
                &content,
                ALLOWED_G12_TRANSPARENT_ONTOLOGY_STRUCTS,
            ));
            violations.extend(check_ontology_proof_struct_fields(
                &rel,
                &content,
                ALLOWED_G13_PUB_PROOF_STRUCTS,
            ));
            violations.extend(check_ontology_egress_unwrap_leakage(
                &rel,
                &content,
                ALLOWED_G14_DEREF_TYPES,
                ALLOWED_G14_STR_REF_MACRO_TYPES,
            ));
        }
        // G15: AST check forbidding new handwritten string-literal `match` in ha-types.
        violations.extend(check_handwritten_string_match(
            &rel,
            &content,
            ALLOWED_G15_LEGACY_STRING_MATCH_FNS,
        ));
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}
