// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, mux};
use super::*;

// ---------------------------------------------------------------------------
// 2. S6InboxIntakeChip: ValidateInboxTarget -> AdjudicateInboxIntake
// ---------------------------------------------------------------------------

/// Existing active inbox item snapshot used for dedupe adjudication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingInboxMatch {
    pub item_id: String,
    pub status: InboxItemStatus,
    pub priority: InboxPriority,
}

/// Raw request entering `S6_INBOX_INTAKE`.
#[derive(Debug, Clone)]
pub struct InboxIntakeRequest {
    pub target_agent_key: Box<String>,
    pub project_id: Option<Box<String>>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: Box<String>,
    pub summary: Box<String>,
    pub source: Box<String>,
    pub dedupe_key: Option<Box<String>>,
    pub ref_task_id: Option<Box<String>>,
    pub ref_ticket_id: Option<Box<String>>,
    pub existing_active_match: Option<ExistingInboxMatch>,
}

/// Port emitted after validating target agent, non-empty metadata, and optional project scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedInboxTarget {
    pub target_agent_key: String,
    pub project: Option<ProjectScopeId>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub dedupe_key: Option<String>,
    pub ref_task_id: Option<String>,
    pub ref_ticket_id: Option<String>,
    pub existing_active_match: Option<ExistingInboxMatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxIntakeDisposition {
    CreateNew,
    UpdateExistingAndUpgradePriority,
    UpdateExistingKeepPriority,
    RejectDedupeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxIntakeAdjudicationRow {
    pub has_dedupe_key: bool,
    pub has_active_match: bool,
    pub incoming_outranks_existing: Option<bool>,
    pub disposition: InboxIntakeDisposition,
}

// @table:decisions module=s6_escalation_intake object=InboxIntakeAdjudication
pub const INBOX_INTAKE_ADJUDICATION_TABLE: &[InboxIntakeAdjudicationRow] = &[
    InboxIntakeAdjudicationRow {
        has_dedupe_key: false,
        has_active_match: false,
        incoming_outranks_existing: None,
        disposition: InboxIntakeDisposition::CreateNew,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: false,
        has_active_match: true,
        incoming_outranks_existing: None,
        disposition: InboxIntakeDisposition::RejectDedupeMismatch,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: true,
        has_active_match: false,
        incoming_outranks_existing: None,
        disposition: InboxIntakeDisposition::CreateNew,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: true,
        has_active_match: true,
        incoming_outranks_existing: Some(true),
        disposition: InboxIntakeDisposition::UpdateExistingAndUpgradePriority,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: true,
        has_active_match: true,
        incoming_outranks_existing: Some(false),
        disposition: InboxIntakeDisposition::UpdateExistingKeepPriority,
    },
];

/// Cold policy table injected into `s6_inbox_intake` via `&S6InboxIntakePolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S6InboxIntakePolicyTable {
    pub forbidden_targets: &'static [&'static str],
    pub adjudication_rules: &'static [InboxIntakeAdjudicationRow],
}

pub const DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE: S6InboxIntakePolicyTable =
    S6InboxIntakePolicyTable {
        forbidden_targets: &["human"],
        adjudication_rules: INBOX_INTAKE_ADJUDICATION_TABLE,
    };

/// Step 1 (`s6_inbox_intake`): validates target agent key (rejects blank and forbidden targets),
/// title, source, and parses optional `ProjectScopeId`.
fn validate_inbox_target(
    policy: &S6InboxIntakePolicyTable,
    req: InboxIntakeRequest,
) -> Result<ValidatedInboxTarget, String> {
    let target_agent_key = req.target_agent_key.trim().to_string();
    mux::mux2_lazy(
        target_agent_key.is_empty(),
        (),
        |_| Err("targetAgentKey must not be empty".to_string()),
        |_| Ok(()),
    )?;
    mux::mux2_lazy(
        policy
            .forbidden_targets
            .iter()
            .any(|forbidden| *forbidden == target_agent_key),
        (),
        |_| Err("inbox intake targets agent task bars only, not human".to_string()),
        |_| Ok(()),
    )?;
    let title = req.title.trim().to_string();
    mux::mux2_lazy(
        title.is_empty(),
        (),
        |_| Err("inbox title must not be empty".to_string()),
        |_| Ok(()),
    )?;
    let source = req.source.trim().to_string();
    mux::mux2_lazy(
        source.is_empty(),
        (),
        |_| Err("inbox source must not be empty".to_string()),
        |_| Ok(()),
    )?;
    let project = ProjectScopeId::parse_optional(req.project_id.as_ref().map(|b| b.as_str()));
    let trim_opt = |v: Option<Box<String>>| {
        v.map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    Ok(ValidatedInboxTarget {
        target_agent_key,
        project,
        category: req.category,
        priority: req.priority,
        title,
        summary: req.summary.trim().to_string(),
        source,
        dedupe_key: trim_opt(req.dedupe_key),
        ref_task_id: trim_opt(req.ref_task_id),
        ref_ticket_id: trim_opt(req.ref_ticket_id),
        existing_active_match: req.existing_active_match,
    })
}

/// Step 2 (`s6_inbox_intake`): evaluates active-item dedupe and priority upgrade via
/// `policy.adjudication_rules` (`appsdk_table_engine::find_rule`).
fn adjudicate_inbox_intake(
    policy: &S6InboxIntakePolicyTable,
    validated: ValidatedInboxTarget,
) -> Result<AdmittedInboxIntake, String> {
    let has_dedupe_key = validated.dedupe_key.is_some();
    let active_match = validated
        .existing_active_match
        .as_ref()
        .filter(|m| is_inbox_active(m.status));
    let has_active_match = active_match.is_some();
    let incoming_outranks =
        active_match.is_some_and(|m| validated.priority.rank() < m.priority.rank());
    let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);

    let row = appsdk_table_engine::find_rule(policy.adjudication_rules, |r| {
        r.has_dedupe_key == has_dedupe_key
            && r.has_active_match == has_active_match
            && m_opt(r.incoming_outranks_existing, incoming_outranks)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "INBOX_INTAKE_ADJUDICATION_TABLE missing rule".to_string())?;

    let action = mux::mux2_lazy(
        cmp::eq(row.disposition, InboxIntakeDisposition::RejectDedupeMismatch),
        (),
        |_| Err("active dedupe match requires a non-empty dedupe_key".to_string()),
        |_| {
            mux::mux2_lazy(
                cmp::eq(row.disposition, InboxIntakeDisposition::CreateNew),
                (),
                |_| Ok(InboxIntakeAction::CreateNew),
                |_| {
                    let matched = active_match.expect("active_match present when has_active_match");
                    Ok(InboxIntakeAction::UpdateExistingActive {
                        existing_id: matched.item_id.clone(),
                        upgrade_priority: cmp::eq(
                            row.disposition,
                            InboxIntakeDisposition::UpdateExistingAndUpgradePriority,
                        ),
                    })
                },
            )
        },
    )?;

    AdmittedInboxIntake::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::AdmittedInboxIntakeInput {
            target_agent_key: &validated.target_agent_key,
            project: validated.project,
            category: validated.category,
            priority: validated.priority,
            title: &validated.title,
            summary: &validated.summary,
            source: &validated.source,
            dedupe_key: validated.dedupe_key.as_deref(),
            ref_task_id: validated.ref_task_id.as_deref(),
            ref_ticket_id: validated.ref_ticket_id.as_deref(),
            action,
        },
    )
}

pub const CHIP_CHAIN_S6_INBOX_INTAKE: ChipChainSpec<2> = ChipChainSpec::new(
    "S6InboxIntake",
    "inbox_intake_request",
    "admitted_inbox_intake",
    [
        ChipStepSpec::new("ValidateInboxTarget", "inbox_intake_request", "validated_inbox_target", Effect::Pure),
        ChipStepSpec::new("AdjudicateInboxIntake", "validated_inbox_target", "admitted_inbox_intake", Effect::Pure),
    ],
);

/// Compile-time wired S6 agent priority inbox intake chip (`S6InboxIntake`).

pub fn s6_inbox_intake(
) -> impl CompositeChip<S6InboxIntakePolicyTable, InboxIntakeRequest, AdmittedInboxIntake> {
    Chain2::new(
        &CHIP_CHAIN_S6_INBOX_INTAKE,
        validate_inbox_target,
        adjudicate_inbox_intake,
    )
}
