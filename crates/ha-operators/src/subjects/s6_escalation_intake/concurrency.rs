#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntakeConcurrencyAction {
    AllowWithoutIntakeSlot,
    AcquireExclusiveIntakeSlot,
    SupersedeExistingIntakesAndAcquire,
    EnqueueFifoBehindActiveIntake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntakeConcurrencyRequest {
    pub is_slash_or_replay: bool,
    pub has_same_agent_active_intake: bool,
    pub requested_mode_is_steer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntakeConcurrencyRule {
    pub is_slash_or_replay: bool,
    pub has_same_agent_active_intake: Option<bool>,
    pub requested_mode_is_steer: Option<bool>,
    pub action: IntakeConcurrencyAction,
}

// @table:decisions object=IntakeConcurrency module=s6_escalation_intake
pub const INTAKE_CONCURRENCY_POLICY_TABLE: &[IntakeConcurrencyRule] = &[
    IntakeConcurrencyRule {
        is_slash_or_replay: true,
        has_same_agent_active_intake: None,
        requested_mode_is_steer: None,
        action: IntakeConcurrencyAction::AllowWithoutIntakeSlot,
    },
    IntakeConcurrencyRule {
        is_slash_or_replay: false,
        has_same_agent_active_intake: Some(false),
        requested_mode_is_steer: None,
        action: IntakeConcurrencyAction::AcquireExclusiveIntakeSlot,
    },
    IntakeConcurrencyRule {
        is_slash_or_replay: false,
        has_same_agent_active_intake: Some(true),
        requested_mode_is_steer: Some(true),
        action: IntakeConcurrencyAction::SupersedeExistingIntakesAndAcquire,
    },
    IntakeConcurrencyRule {
        is_slash_or_replay: false,
        has_same_agent_active_intake: Some(true),
        requested_mode_is_steer: Some(false),
        action: IntakeConcurrencyAction::EnqueueFifoBehindActiveIntake,
    },
];

ha_types::impl_rule_match! {
    IntakeConcurrencyRule as IntakeConcurrencyRequest {
        opt: [has_same_agent_active_intake, requested_mode_is_steer];
        eq: [is_slash_or_replay];
    }
}

/// Table-driven S6 per-agent intake concurrency & ordering lookup (demoted from single-lookup empty-cold-slot shell).
pub fn evaluate_intake_concurrency_with_table(
    table: &[IntakeConcurrencyRule],
    facts: IntakeConcurrencyRequest,
) -> Result<IntakeConcurrencyAction, String> {
    ha_types::table_match::unique(table, &facts, "INTAKE_CONCURRENCY_POLICY_TABLE", |r| r.action)
}

pub fn evaluate_intake_concurrency_admission(
    req: IntakeConcurrencyRequest,
) -> Result<IntakeConcurrencyAction, String> {
    evaluate_intake_concurrency_with_table(INTAKE_CONCURRENCY_POLICY_TABLE, req)
}
