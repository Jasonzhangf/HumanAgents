// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic};

// ---------------------------------------------------------------------------
// 5. S5CheckpointRotationResponseChip:
//    EvaluateRotationResponseGuard -> DecideCheckpointRotationAction
// ---------------------------------------------------------------------------

/// Input to `S5CheckpointRotationResponseChip`.
#[derive(Debug, Clone)]
pub struct CheckpointRotationResponseRequest {
    pub turn_step: TurnStepRef,
    pub counters: TurnStepCounters,
    pub has_summary_text: bool,
    pub aborted: bool,
    pub is_design_agent: bool,
    pub is_ceo_emergency_pool: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointRotationRouteKind {
    Abort,
    CommitSummary,
    TryFailoverEmptySummary,
    EvaluateEmptyRetry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointRotationAction {
    Abort,
    CommitSummary,
    TryFailoverEmptySummary,
    RetryEmptySummary {
        next_empty_count: u8,
        delay_secs: u64,
    },
    FailTerminalEmptySummary {
        max_retries: u8,
    },
}

/// Intermediate port after checking `TURN_TRANSITIONS` legality for checkpoint rotation responses.
#[derive(Debug, Clone)]
pub struct GuardedCheckpointRotationResponse {
    pub turn_step: TurnStepRef,
    pub counters: TurnStepCounters,
    pub has_summary_text: bool,
    pub aborted: bool,
    pub empty_failover_eligible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointRotationResponseRule {
    pub aborted: Option<bool>,
    pub has_summary_text: Option<bool>,
    pub empty_failover_eligible: Option<bool>,
    pub route: CheckpointRotationRouteKind,
}

// @table:decisions object=CheckpointRotationResponse module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const CHECKPOINT_ROTATION_RESPONSE_TABLE: &[CheckpointRotationResponseRule] = &[
    CheckpointRotationResponseRule {
        aborted: Some(true),
        has_summary_text: None,
        empty_failover_eligible: None,
        route: CheckpointRotationRouteKind::Abort,
    },
    CheckpointRotationResponseRule {
        aborted: Some(false),
        has_summary_text: Some(true),
        empty_failover_eligible: None,
        route: CheckpointRotationRouteKind::CommitSummary,
    },
    CheckpointRotationResponseRule {
        aborted: Some(false),
        has_summary_text: Some(false),
        empty_failover_eligible: Some(true),
        route: CheckpointRotationRouteKind::TryFailoverEmptySummary,
    },
    CheckpointRotationResponseRule {
        aborted: Some(false),
        has_summary_text: Some(false),
        empty_failover_eligible: Some(false),
        route: CheckpointRotationRouteKind::EvaluateEmptyRetry,
    },
];

fn checkpoint_rotation_action_from_turn_decision(
    decision: TurnStepDecision,
) -> CheckpointRotationAction {
    'out: {
        let TurnStepDecision::TryFailoverOnEmptyResponse = decision else {
            let TurnStepDecision::RetryEmptyResponse {
                next_empty_count,
                delay_secs,
                ..
            } = decision
            else {
                let TurnStepDecision::FailTerminalEmptyResponse { max_retries } = decision else {
                    break 'out CheckpointRotationAction::FailTerminalEmptySummary { max_retries: 0 };
                };
                break 'out CheckpointRotationAction::FailTerminalEmptySummary { max_retries };
            };
            break 'out CheckpointRotationAction::RetryEmptySummary {
                next_empty_count,
                delay_secs,
            };
        };
        break 'out CheckpointRotationAction::TryFailoverEmptySummary;
    }
}

/// Refines backup provider lookup result for empty checkpoint-rotation summaries using `TurnStepDecision`.
pub fn resolve_checkpoint_rotation_empty_lookup(
    counters: &TurnStepCounters,
    already_tried: Option<bool>,
) -> CheckpointRotationAction {
    checkpoint_rotation_action_from_turn_decision(TurnStepDecision::empty_lookup_result(
        counters,
        already_tried,
    ))
}

/// Cold policy table injected into `s5_checkpoint_rotation_response` via `&S5CheckpointRotationPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S5CheckpointRotationPolicyTable {
    pub ceo_emergency_max_tried_providers: usize,
    pub empty_nudge_failover_threshold: u8,
    pub allow_design_agent_failover: bool,
    pub response_rules: &'static [CheckpointRotationResponseRule],
}

pub const DEFAULT_S5_CHECKPOINT_ROTATION_POLICY_TABLE: S5CheckpointRotationPolicyTable =
    S5CheckpointRotationPolicyTable {
        ceo_emergency_max_tried_providers: 16,
        empty_nudge_failover_threshold: 2,
        allow_design_agent_failover: false,
        response_rules: CHECKPOINT_ROTATION_RESPONSE_TABLE,
    };

fn evaluate_rotation_response_guard(
    policy: &S5CheckpointRotationPolicyTable,
    req: CheckpointRotationResponseRequest,
) -> Result<GuardedCheckpointRotationResponse, String> {
    let phase = req.counters.phase;
    let Some(()) = cmp::ne(phase, TurnLoopState::Unknown).then_some(()) else {
        return Err(
            "turn loop phase is Unknown; refusing checkpoint rotation response".to_string(),
        );
    };
    let terminal_phase = logic::or3(
        cmp::eq(phase, TurnLoopState::Done),
        cmp::eq(phase, TurnLoopState::Failed),
        cmp::eq(phase, TurnLoopState::Aborted),
    );
    let validation: Result<(), String> = 'v: {
        let Some(()) = logic::not(req.aborted).then_some(()) else {
            let allowed = logic::or(terminal_phase, is_turn_op_enabled(phase, TurnOp::Abort));
            break 'v logic::not(allowed)
                .then(|| {
                    Err(format!(
                        "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下中止轮转"
                    ))
                })
                .unwrap_or(Ok(()));
        };
        let Some(()) = logic::not(req.has_summary_text).then_some(()) else {
            let allowed = is_turn_op_enabled(phase, TurnOp::RotateCheckpoint);
            break 'v logic::not(allowed)
                .then(|| {
                    Err(format!(
                        "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下提交阶段总结 Checkpoint"
                    ))
                })
                .unwrap_or(Ok(()));
        };
        let allowed = logic::or3(
            is_turn_op_enabled(phase, TurnOp::Empty),
            is_turn_op_enabled(phase, TurnOp::SwitchEmpty),
            is_turn_op_enabled(phase, TurnOp::Fail),
        );
        break 'v logic::not(allowed)
            .then(|| {
                Err(format!(
                    "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下处理空阶段总结"
                ))
            })
            .unwrap_or(Ok(()));
    };
    validation?;

    let design_permitted = !req.is_design_agent || policy.allow_design_agent_failover;
    let allow_failover_switch = design_permitted
        && (!req.counters.used_failover
            || (req.is_ceo_emergency_pool
                && req.counters.tried_provider_count < policy.ceo_emergency_max_tried_providers));
    let empty_failover_eligible = !req.has_summary_text
        && req.counters.empty_nudge_count >= policy.empty_nudge_failover_threshold
        && allow_failover_switch;

    Ok(GuardedCheckpointRotationResponse {
        turn_step: req.turn_step,
        counters: req.counters,
        has_summary_text: req.has_summary_text,
        aborted: req.aborted,
        empty_failover_eligible,
    })
}

fn decide_checkpoint_rotation_action(
    policy: &S5CheckpointRotationPolicyTable,
    guarded: GuardedCheckpointRotationResponse,
) -> Result<CheckpointRotationAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(policy.response_rules, |r| {
        m(r.aborted, guarded.aborted)
            && m(r.has_summary_text, guarded.has_summary_text)
            && m(r.empty_failover_eligible, guarded.empty_failover_eligible)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "CHECKPOINT_ROTATION_RESPONSE_TABLE missing rule".to_string())?;

    let action = 'act: {
        let CheckpointRotationRouteKind::Abort = rule.route else {
            let CheckpointRotationRouteKind::CommitSummary = rule.route else {
                let CheckpointRotationRouteKind::TryFailoverEmptySummary = rule.route else {
                    break 'act checkpoint_rotation_action_from_turn_decision(
                        evaluate_empty_response_retry(&guarded.counters),
                    );
                };
                break 'act CheckpointRotationAction::TryFailoverEmptySummary;
            };
            break 'act CheckpointRotationAction::CommitSummary;
        };
        break 'act CheckpointRotationAction::Abort;
    };
    Ok(action)
}

pub const CHIP_CHAIN_S5_CHECKPOINT_ROTATION_RESPONSE: ChipChainSpec<2> = ChipChainSpec::new(
    "S5CheckpointRotationResponse",
    "checkpoint_rotation_response_request",
    "checkpoint_rotation_action",
    [
        ChipStepSpec::new("EvaluateRotationResponseGuard", "checkpoint_rotation_response_request", "guarded_checkpoint_rotation_response", Effect::Pure),
        ChipStepSpec::new("DecideCheckpointRotationAction", "guarded_checkpoint_rotation_response", "checkpoint_rotation_action", Effect::Pure),
    ],
);

/// Compile-time wired S5 checkpoint rotation response chip (`S5CheckpointRotationResponse`).

pub fn s5_checkpoint_rotation_response(
) -> impl CompositeChip<S5CheckpointRotationPolicyTable, CheckpointRotationResponseRequest, CheckpointRotationAction> {
    Chain2::new(
        &CHIP_CHAIN_S5_CHECKPOINT_ROTATION_RESPONSE,
        evaluate_rotation_response_guard,
        decide_checkpoint_rotation_action,
    )
}
