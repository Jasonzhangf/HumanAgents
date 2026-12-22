// @chip:circuit-pure

#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::*;

// ---------------------------------------------------------------------------
// 3. Single Zero-IO Pure Engineering Delivery Acceptance Operator (Contract 3)
// ---------------------------------------------------------------------------

/// Pre-collected report file probe result so `adjudicate_engineering_delivery_acceptance`
/// remains 100% deterministic and zero-IO.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReviewReportFileFact {
    Valid { path: String, bytes: usize },
    MissingPath,
    NotMarkdown { path: String },
    PathMismatch { path: String, receipt_path: String },
    FileMissing { path: String },
    TooShort { path: String, bytes: usize },
    ReadError { path: String, error: String },
}

impl ReviewReportFileFact {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid { .. })
    }

    pub fn describe_failure(&self) -> String {
        let mut description = "独立 Review 必须提供独立 .md 审查报告路径（reportPath），严禁仅用内联文本代替审查报告。"
            .to_string();
        when(matches!(self, Self::NotMarkdown { .. }), || {
            let Self::NotMarkdown { path } = self else {
                return;
            };
            description = format!(
                "审查报告必须是独立 .md 文件（收到 `{path}`），严禁内联正文或非 Markdown 路径。"
            );
        });
        when(matches!(self, Self::PathMismatch { .. }), || {
            let Self::PathMismatch { path, receipt_path } = self else {
                return;
            };
            description = format!(
                "发送端验证的审查报告路径与 ReviewReceipt 不一致：proof=`{path}`，receipt=`{receipt_path}`。"
            );
        });
        when(matches!(self, Self::FileMissing { .. }), || {
            let Self::FileMissing { path } = self else {
                return;
            };
            description = format!(
                "审查报告文件不存在：`{path}`。请先调用 review.write_report 落盘独立 .md 审查报告。"
            );
        });
        when(matches!(self, Self::TooShort { .. }), || {
            let Self::TooShort { path, bytes } = self else {
                return;
            };
            description = format!(
                "审查报告内容过短（{bytes} < {MIN_REVIEW_REPORT_BYTES} 字节）：`{path}`，请写入包含核查文件、实测证据与结论的完整 .md 报告。"
            );
        });
        when(matches!(self, Self::ReadError { .. }), || {
            let Self::ReadError { path, error } = self else {
                return;
            };
            description = format!("无法读取审查报告 `{path}`：{error}");
        });
        description
    }
}

/// Pre-collected zero-IO view of a `ReviewReceipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptVerificationFact {
    pub receipt: ReviewReceipt,
    pub report_fact: ReviewReportFileFact,
}

/// Pre-collected acceptance summary of direct engineering child tasks when an orchestrator parent
/// has no own edits and no own review receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[derive(Default)]
pub enum DelegatedChildrenAcceptanceFact {
    #[default]
    NotApplicable,
    AllPassed { verified_receipt: Option<ReviewReceipt> },
    Failed {
        kind: EngineeringAcceptanceFailureKind,
        reason: String,
    },
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DelegatedChildrenState {
    NotApplicable,
    AllPassed,
    Failed,
}

impl DelegatedChildrenAcceptanceFact {
    pub(crate) fn state(&self) -> DelegatedChildrenState {
        mux2_lazy(
            matches!(self, Self::AllPassed { .. }),
            || DelegatedChildrenState::AllPassed,
            || {
                mux2_lazy(
                    matches!(self, Self::Failed { .. }),
                    || DelegatedChildrenState::Failed,
                    || DelegatedChildrenState::NotApplicable,
                )
            },
        )
    }
}

/// Consumer surface invoking the single engineering delivery acceptance operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceConsumer {
    TaskCloseSucceeded,
    TicketResolve,
    SystemReconcile,
    AvailableOperations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewTierFacts {
    pub has_recorded_paths: bool,
    pub touches_high_risk_surface: bool,
    pub is_docs_or_config_only: bool,
    pub changed_file_count_le_3: bool,
    pub has_mechanical_verification: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTierPolicyRule {
    pub touches_high_risk_surface: Option<bool>,
    pub has_recorded_paths: Option<bool>,
    pub is_docs_or_config_only: Option<bool>,
    pub changed_file_count_le_3: Option<bool>,
    pub has_mechanical_verification: Option<bool>,
    pub tier: ReviewTier,
}

// Single authoritative risk-based review tier classifier:
// - High-risk surfaces (chips, rule tables, store, security/auth/permission, cross-machine/OTA, Cargo/build) -> L2MandatoryFull
// - <= 3 non-high-risk docs/minor config OR mechanically verified code files -> L0MechanicalExempt
// - Missing paths, >3 files, or unverified non-doc changes -> L1ConsolidatedRoot
// @table:decisions object=ReviewTierPolicy module=review_op
pub const REVIEW_TIER_POLICY_TABLE: &[ReviewTierPolicyRule] = &[
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(true),
        has_recorded_paths: None,
        is_docs_or_config_only: None,
        changed_file_count_le_3: None,
        has_mechanical_verification: None,
        tier: ReviewTier::L2MandatoryFull,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: Some(true),
        changed_file_count_le_3: Some(true),
        has_mechanical_verification: None,
        tier: ReviewTier::L0MechanicalExempt,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: Some(false),
        changed_file_count_le_3: Some(true),
        has_mechanical_verification: Some(true),
        tier: ReviewTier::L0MechanicalExempt,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(false),
        is_docs_or_config_only: None,
        changed_file_count_le_3: None,
        has_mechanical_verification: None,
        tier: ReviewTier::L1ConsolidatedRoot,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: None,
        changed_file_count_le_3: Some(false),
        has_mechanical_verification: None,
        tier: ReviewTier::L1ConsolidatedRoot,
    },
    ReviewTierPolicyRule {
        touches_high_risk_surface: Some(false),
        has_recorded_paths: Some(true),
        is_docs_or_config_only: Some(false),
        changed_file_count_le_3: Some(true),
        has_mechanical_verification: Some(false),
        tier: ReviewTier::L1ConsolidatedRoot,
    },
];
