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

/// Table-driven S6 per-agent intake concurrency & ordering lookup (demoted from single-lookup empty-cold-slot shell).
pub fn evaluate_intake_concurrency_with_table(
    table: &[IntakeConcurrencyRule],
    req: IntakeConcurrencyRequest,
) -> Result<IntakeConcurrencyAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        r.is_slash_or_replay == req.is_slash_or_replay
            && m(r.has_same_agent_active_intake, req.has_same_agent_active_intake)
            && m(r.requested_mode_is_steer, req.requested_mode_is_steer)
    })
    .map_err(|code| format!("INTAKE_CONCURRENCY_POLICY_TABLE conflict: {code}"))?
    .ok_or_else(|| "INTAKE_CONCURRENCY_POLICY_TABLE missing rule".to_string())?;
    Ok(rule.action)
}

pub fn evaluate_intake_concurrency_admission(
    req: IntakeConcurrencyRequest,
) -> Result<IntakeConcurrencyAction, String> {
    evaluate_intake_concurrency_with_table(INTAKE_CONCURRENCY_POLICY_TABLE, req)
}
