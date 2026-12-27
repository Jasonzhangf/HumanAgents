// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure zero-IO ontology-bound FSM and decision tables for the human-gated
//! `UpgradeInbox` lifecycle, exclusive self-source `TechMaster` authority verdicts,
//! deterministic deduplication keys (no SHA-256), and target risk categorization.

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    ontology_is_op_enabled, TransitionRule,
};
use super::EnabledOp;
use appsdk_table_engine::{decide, Mode};
use ha_types::UpgradeInboxStatus;
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, IS, NOT};
use pipeline_runtime::operators::lut;
use serde::{Deserialize, Serialize};

pub const UPGRADE_CATEGORY_LOW_RISK: &str = "low_risk_plugin";
pub const UPGRADE_CATEGORY_HIGH_RISK: &str = "high_risk_plugin";
pub const UPGRADE_CATEGORY_KERNEL_OTA: &str = "kernel_ota";

/// Discrete lifecycle operations admitted by `UPGRADE_INBOX_TRANSITIONS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpgradeInboxOp {
    Approve,
    Reject,
    StartWork,
    MarkRehearsalPassed,
    Complete,
    AttachTriage,
}

pub const ALL_UPGRADE_INBOX_OPS: &[UpgradeInboxOp] = &[
    UpgradeInboxOp::Approve,
    UpgradeInboxOp::Reject,
    UpgradeInboxOp::StartWork,
    UpgradeInboxOp::MarkRehearsalPassed,
    UpgradeInboxOp::Complete,
    UpgradeInboxOp::AttachTriage,
];

/// Fail-Closed authority verdicts emitted by `UPGRADE_AUTHORITY_DECISION_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeAuthorityVerdict {
    pub plugin_write: bool,
    pub ota_write: bool,
    pub upgrade_triage: bool,
    pub upgrade_gate1_decide: bool,
}

// @table:transitions object=UpgradeInbox module=upgrade_inbox_fsm_op initial=PendingApproval
pub(crate) const UPGRADE_INBOX_TRANSITIONS: &[TransitionRule<UpgradeInboxStatus, UpgradeInboxOp>] =
    &[
        TransitionRule::new(
            UpgradeInboxStatus::PendingApproval,
            UpgradeInboxOp::AttachTriage,
            UpgradeInboxStatus::PendingApproval,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::PendingApproval,
            UpgradeInboxOp::Approve,
            UpgradeInboxStatus::Approved,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::PendingApproval,
            UpgradeInboxOp::Reject,
            UpgradeInboxStatus::Rejected,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::Approved,
            UpgradeInboxOp::StartWork,
            UpgradeInboxStatus::InProgress,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::Approved,
            UpgradeInboxOp::Complete,
            UpgradeInboxStatus::Completed,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::InProgress,
            UpgradeInboxOp::MarkRehearsalPassed,
            UpgradeInboxStatus::RehearsalPassed,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::InProgress,
            UpgradeInboxOp::Complete,
            UpgradeInboxStatus::Completed,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::InProgress,
            UpgradeInboxOp::Reject,
            UpgradeInboxStatus::PendingApproval,
        ),
        TransitionRule::new(
            UpgradeInboxStatus::RehearsalPassed,
            UpgradeInboxOp::Complete,
            UpgradeInboxStatus::Completed,
        ),
    ];

declare_ontology_transitions!(
    pub(crate) fn upgrade_inbox_transitions(
        "UpgradeInbox",
        UPGRADE_INBOX_TRANSITIONS: TransitionRule<UpgradeInboxStatus, UpgradeInboxOp>
    )
);

pub fn evaluate_upgrade_inbox_transition(
    status: UpgradeInboxStatus,
    op: UpgradeInboxOp,
) -> Result<UpgradeInboxStatus, String> {
    ontology_evaluate_transition(
        upgrade_inbox_transitions(),
        status,
        op,
        &(),
        |_, _| "invalid UpgradeInbox transition",
    )
}

pub fn enabled_upgrade_inbox_operations(
    status: UpgradeInboxStatus,
) -> Vec<EnabledOp<UpgradeInboxOp>> {
    ontology_enabled_operations(
        upgrade_inbox_transitions(),
        status,
        ALL_UPGRADE_INBOX_OPS,
        &(),
        |_, _| "operation not enabled in current UpgradeInbox state",
    )
}

pub fn is_upgrade_inbox_op_enabled(status: UpgradeInboxStatus, op: UpgradeInboxOp) -> bool {
    ontology_is_op_enabled(upgrade_inbox_transitions(), status, op, &())
}

// @table:decisions id=upgrade_inbox_fsm_op.authority object=UpgradeInbox hit=unique
// Fact vector: [is_self_source_tech_master, is_human_ui]
pub const UPGRADE_AUTHORITY_DECISION_TABLE: &[FlagRow<UpgradeAuthorityVerdict, 2>] = &[
    FlagRow {
        when: [NOT, NOT],
        out: UpgradeAuthorityVerdict {
            plugin_write: false,
            ota_write: false,
            upgrade_triage: false,
            upgrade_gate1_decide: false,
        },
    },
    FlagRow {
        when: [IS, NOT],
        out: UpgradeAuthorityVerdict {
            plugin_write: true,
            ota_write: true,
            upgrade_triage: true,
            upgrade_gate1_decide: false,
        },
    },
    FlagRow {
        when: [NOT, IS],
        out: UpgradeAuthorityVerdict {
            plugin_write: false,
            ota_write: false,
            upgrade_triage: false,
            upgrade_gate1_decide: true,
        },
    },
    FlagRow {
        when: [IS, IS],
        out: UpgradeAuthorityVerdict {
            plugin_write: true,
            ota_write: true,
            upgrade_triage: true,
            upgrade_gate1_decide: true,
        },
    },
];

pub fn evaluate_upgrade_authority(
    is_self_source_tech_master: bool,
    is_human_ui: bool,
) -> UpgradeAuthorityVerdict {
    FlagRowPolicy {
        rules: UPGRADE_AUTHORITY_DECISION_TABLE,
    }
    .decide([is_self_source_tech_master, is_human_ui])
    .expect("exhaustive unique UPGRADE_AUTHORITY_DECISION_TABLE")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetMatchKind {
    Exact,
    Prefix,
    Contains,
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpgradeCategoryRule {
    pub kind: TargetMatchKind,
    pub pattern: &'static str,
    pub category: &'static str,
}

// @table:decisions id=upgrade_inbox_fsm_op.target_category object=UpgradeInbox hit=first
pub const UPGRADE_TARGET_CATEGORY_TABLE: &[UpgradeCategoryRule] = &[
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "kernel", category: UPGRADE_CATEGORY_KERNEL_OTA },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "kernel-ota", category: UPGRADE_CATEGORY_KERNEL_OTA },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "daemon", category: UPGRADE_CATEGORY_KERNEL_OTA },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "humanagent-rs", category: UPGRADE_CATEGORY_KERNEL_OTA },
    UpgradeCategoryRule { kind: TargetMatchKind::Prefix, pattern: "kernel-", category: UPGRADE_CATEGORY_KERNEL_OTA },
    UpgradeCategoryRule { kind: TargetMatchKind::Prefix, pattern: "ha-plugin-", category: UPGRADE_CATEGORY_HIGH_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "cua", category: UPGRADE_CATEGORY_HIGH_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "mcp", category: UPGRADE_CATEGORY_HIGH_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "qqbot", category: UPGRADE_CATEGORY_HIGH_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "ha-ui", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "ui", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "prompt", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "prompts", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "skill", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "skills", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Exact, pattern: "wasm", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Contains, pattern: "wasm", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Contains, pattern: "prompt", category: UPGRADE_CATEGORY_LOW_RISK },
    UpgradeCategoryRule { kind: TargetMatchKind::Contains, pattern: "skill", category: UPGRADE_CATEGORY_LOW_RISK },
    // Conservative Fail-Closed default for unknown targets.
    UpgradeCategoryRule { kind: TargetMatchKind::Fallback, pattern: "", category: UPGRADE_CATEGORY_HIGH_RISK },
];

const TARGET_MATCH_EVALUATORS: &[(TargetMatchKind, fn(&str, &str) -> bool)] = &[
    (TargetMatchKind::Exact, |norm, pat| norm == pat),
    (TargetMatchKind::Prefix, |norm, pat| norm.starts_with(pat)),
    (TargetMatchKind::Contains, |norm, pat| norm.contains(pat)),
    (TargetMatchKind::Fallback, |_, _| true),
];

const UPGRADE_CATEGORY_KEYS: &[(&str, &str)] = &[
    (UPGRADE_CATEGORY_LOW_RISK, UPGRADE_CATEGORY_LOW_RISK),
    (UPGRADE_CATEGORY_HIGH_RISK, UPGRADE_CATEGORY_HIGH_RISK),
    (UPGRADE_CATEGORY_KERNEL_OTA, UPGRADE_CATEGORY_KERNEL_OTA),
];

pub fn classify_upgrade_target_category(target_plugin: &str) -> &'static str {
    let norm = target_plugin.trim().to_ascii_lowercase().replace('_', "-");
    decide(
        UPGRADE_TARGET_CATEGORY_TABLE,
        Mode::Ordered,
        |rule| {
            lut::lookup_value(TARGET_MATCH_EVALUATORS, &rule.kind)
                .ok()
                .flatten()
                .map(|pred| pred(&norm, rule.pattern))
                .unwrap_or(false)
        },
        |rule| Ok(rule.category),
    )
    .expect("UPGRADE_TARGET_CATEGORY_TABLE evaluation failed")
    .into_iter()
    .next()
    .unwrap_or(UPGRADE_CATEGORY_HIGH_RISK)
}

pub fn classify_upgrade_target_category_with_overrides(
    target_plugin: &str,
    overrides: &std::collections::BTreeMap<String, String>,
) -> &'static str {
    let default_cat = classify_upgrade_target_category(target_plugin);
    // Safety invariant: overrides may never downgrade kernel_ota targets.
    let raw_key = target_plugin.trim();
    let norm_key = raw_key.to_ascii_lowercase().replace('_', "-");
    (default_cat != UPGRADE_CATEGORY_KERNEL_OTA)
        .then(|| {
            overrides
                .get(raw_key)
                .or_else(|| overrides.get(&norm_key))
                .and_then(|cat| normalize_upgrade_category(cat))
        })
        .flatten()
        .unwrap_or(default_cat)
}

pub fn normalize_upgrade_category(raw: &str) -> Option<&'static str> {
    lut::lookup_value(UPGRADE_CATEGORY_KEYS, &raw.trim())
        .ok()
        .flatten()
}

fn is_dedup_token_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn normalize_dedup_segment(raw: &str, max_tokens: usize, max_chars: usize) -> String {
    raw.trim()
        .to_lowercase()
        .split(|c: char| !is_dedup_token_char(c))
        .filter(|tok| !tok.is_empty())
        .take(max_tokens)
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .take(max_chars)
        .collect()
}

/// Deterministic normalized deduplication key `<target_plugin>::<signature>`.
/// Contains zero SHA-256 or custom hash digests.
pub fn compute_upgrade_dedup_key(target_plugin: &str, summary: &str) -> String {
    let target = normalize_dedup_segment(target_plugin, 6, 48);
    let sig = normalize_dedup_segment(summary, 12, 80);
    format!("{target}::{sig}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_inbox_fsm_enforces_gate1_and_lifecycle_transitions() {
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::PendingApproval,
                UpgradeInboxOp::AttachTriage
            )
            .unwrap(),
            UpgradeInboxStatus::PendingApproval
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::PendingApproval,
                UpgradeInboxOp::Approve
            )
            .unwrap(),
            UpgradeInboxStatus::Approved
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::PendingApproval,
                UpgradeInboxOp::Reject
            )
            .unwrap(),
            UpgradeInboxStatus::Rejected
        );
        assert!(evaluate_upgrade_inbox_transition(
            UpgradeInboxStatus::PendingApproval,
            UpgradeInboxOp::StartWork
        )
        .is_err());
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::Approved,
                UpgradeInboxOp::StartWork
            )
            .unwrap(),
            UpgradeInboxStatus::InProgress
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::InProgress,
                UpgradeInboxOp::MarkRehearsalPassed
            )
            .unwrap(),
            UpgradeInboxStatus::RehearsalPassed
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::InProgress,
                UpgradeInboxOp::Reject
            )
            .unwrap(),
            UpgradeInboxStatus::PendingApproval
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::RehearsalPassed,
                UpgradeInboxOp::Complete
            )
            .unwrap(),
            UpgradeInboxStatus::Completed
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::Approved,
                UpgradeInboxOp::Complete
            )
            .unwrap(),
            UpgradeInboxStatus::Completed
        );
        assert_eq!(
            evaluate_upgrade_inbox_transition(
                UpgradeInboxStatus::InProgress,
                UpgradeInboxOp::Complete
            )
            .unwrap(),
            UpgradeInboxStatus::Completed
        );
        assert!(evaluate_upgrade_inbox_transition(
            UpgradeInboxStatus::Approved,
            UpgradeInboxOp::AttachTriage
        )
        .is_err());
        assert!(evaluate_upgrade_inbox_transition(
            UpgradeInboxStatus::Rejected,
            UpgradeInboxOp::Approve
        )
        .is_err());
    }

    #[test]
    fn upgrade_authority_matrix_is_fail_closed() {
        let non_tm_agent = evaluate_upgrade_authority(false, false);
        assert!(!non_tm_agent.plugin_write);
        assert!(!non_tm_agent.ota_write);
        assert!(!non_tm_agent.upgrade_triage);
        assert!(!non_tm_agent.upgrade_gate1_decide);

        let self_tm = evaluate_upgrade_authority(true, false);
        assert!(self_tm.plugin_write);
        assert!(self_tm.ota_write);
        assert!(self_tm.upgrade_triage);
        assert!(!self_tm.upgrade_gate1_decide);

        let human = evaluate_upgrade_authority(false, true);
        assert!(human.upgrade_gate1_decide);
        assert!(!human.plugin_write);
        assert!(!human.upgrade_triage);
    }

    #[test]
    fn category_classification_and_dedup_key_are_deterministic() {
        assert_eq!(classify_upgrade_target_category("ha-ui"), UPGRADE_CATEGORY_LOW_RISK);
        assert_eq!(classify_upgrade_target_category("prompt"), UPGRADE_CATEGORY_LOW_RISK);
        assert_eq!(classify_upgrade_target_category("skill"), UPGRADE_CATEGORY_LOW_RISK);
        assert_eq!(classify_upgrade_target_category("wasm"), UPGRADE_CATEGORY_LOW_RISK);
        assert_eq!(classify_upgrade_target_category("ha-plugin-qqbot"), UPGRADE_CATEGORY_HIGH_RISK);
        assert_eq!(classify_upgrade_target_category("cua"), UPGRADE_CATEGORY_HIGH_RISK);
        assert_eq!(classify_upgrade_target_category("mcp"), UPGRADE_CATEGORY_HIGH_RISK);
        assert_eq!(classify_upgrade_target_category("kernel"), UPGRADE_CATEGORY_KERNEL_OTA);
        assert_eq!(classify_upgrade_target_category("kernel-ota"), UPGRADE_CATEGORY_KERNEL_OTA);
        assert_eq!(classify_upgrade_target_category("kernel_ota"), UPGRADE_CATEGORY_KERNEL_OTA);
        assert_eq!(classify_upgrade_target_category("unknown-module"), UPGRADE_CATEGORY_HIGH_RISK);

        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert("unknown-module".to_string(), UPGRADE_CATEGORY_LOW_RISK.to_string());
        overrides.insert("kernel-ota".to_string(), UPGRADE_CATEGORY_LOW_RISK.to_string());
        assert_eq!(
            classify_upgrade_target_category_with_overrides("unknown-module", &overrides),
            UPGRADE_CATEGORY_LOW_RISK
        );
        assert_eq!(
            classify_upgrade_target_category_with_overrides("kernel-ota", &overrides),
            UPGRADE_CATEGORY_KERNEL_OTA
        );

        let k1 = compute_upgrade_dedup_key("ha-plugin-qqbot", "Reconnect Loop on Timeout!");
        let k2 = compute_upgrade_dedup_key("  HA-PLUGIN-QQBOT ", "reconnect   loop on timeout");
        assert_eq!(k1, k2);
        assert_eq!(k1, "ha-plugin-qqbot::reconnect-loop-on-timeout");
    }
}
