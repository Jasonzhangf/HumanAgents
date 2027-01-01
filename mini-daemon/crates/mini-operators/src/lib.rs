// @chip:circuit-pure
//! Zero-I/O pure symbolic operators and bottom-up L0 -> L1 -> L2 compiled chips
//! for `mini-daemon`.
//!
//! Strictly enforces zero handwritten control flow (`if`/`match`/`for`/`while`) via
//! `build.rs` compile-gate and `chip-netlist --enforce-zero-branch`.

pub mod l0;
pub mod l1;
pub mod l2;

use appsdk_chip_compiler::compile_chips;
use mini_config::{
    BootTaskDisposition, ContextPressureBand, PromotionDecision, RetryDecisionAction, TaskAction,
    TaskEvent, TaskStatus, BOOT_RECOVERY_FLAGS, CONTEXT_PRESSURE_BUCKETS, PLUGIN_PROMOTION_FLAGS,
    TASK_TRANSITIONS, TRANSIENT_RETRY_BACKOFF,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    flag_lut::{decide_flag_row, FlagRowPolicy, Tagged},
    fsm::{transition_reduce, TransitionOut, TransitionRow},
    lut::range_bucket_lut,
    timer::{retry_backoff_fold, RetryBackoffOut},
};

pub use l0::*;
pub use l1::*;
pub use l2::*;

/// Cold policy injected into `MiniFsmTransitionChip`.
#[derive(Debug, Clone, Copy)]
pub struct MiniFsmPolicy {
    pub transitions: &'static [TransitionRow<TaskStatus, TaskEvent, TaskAction>],
    pub require_non_empty_actor: bool,
}

pub const DEFAULT_TASK_FSM_POLICY: MiniFsmPolicy = MiniFsmPolicy {
    transitions: TASK_TRANSITIONS,
    require_non_empty_actor: true,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiniFsmRequest<'a> {
    pub actor: &'a str,
    pub from: TaskStatus,
    pub on: TaskEvent,
}

fn validate_fsm_request<'a>(
    policy: &MiniFsmPolicy,
    req: MiniFsmRequest<'a>,
) -> Result<MiniFsmRequest<'a>, String> {
    let fsm_policy = FsmPolicy {
        transitions: policy.transitions,
        require_non_empty_actor: policy.require_non_empty_actor,
    };
    fsm_validate_actor(&fsm_policy, req.actor)?;
    Ok(req)
}

fn reduce_fsm_transition(
    policy: &MiniFsmPolicy,
    req: MiniFsmRequest<'_>,
) -> Result<TransitionOut<TaskStatus, TaskEvent, TaskAction>, String> {
    transition_reduce(policy.transitions, req.from, req.on).map_err(str::to_string)
}

/// Compile-time wired L1 pure FSM transition circuit (`MiniFsmTransitionChip`).
#[compile_chips(typed)]
pub fn mini_fsm_transition_chip<'a>(
) -> impl CompositeChip<MiniFsmPolicy, MiniFsmRequest<'a>, TransitionOut<TaskStatus, TaskEvent, TaskAction>>
{
    StaticChain::bind_chips(
        "MiniFsmTransitionChip",
        "fsm_transition_request",
        "fsm_transition_outcome",
        [
            Chip::new(
                "ValidateFsmRequest",
                "fsm_transition_request",
                "validated_fsm_request",
                Effect::Pure,
                validate_fsm_request,
            ),
            Chip::new(
                "ReduceFsmTransition",
                "validated_fsm_request",
                "fsm_transition_outcome",
                Effect::Pure,
                reduce_fsm_transition,
            ),
        ],
    )
}

/// Pure L2 plugin promotion verdict via `pipeline_runtime::operators::flag_lut::decide_flag_row`.
pub fn eval_plugin_promotion(
    has_receipt: bool,
    checks_passed: bool,
    is_low_risk: bool,
    has_human_approval: bool,
) -> Result<PromotionDecision, String> {
    let policy = FlagRowPolicy {
        rules: PLUGIN_PROMOTION_FLAGS,
    };
    decide_flag_row(
        &policy,
        Tagged {
            value: [has_receipt, checks_passed, is_low_risk, has_human_approval],
            payload: (),
        },
    )
    .map(|t| t.value)
}

/// Pure L2 context pressure bucket classification via `pipeline_runtime::operators::lut::range_bucket_lut`.
pub fn eval_context_pressure(usage_percent: u8) -> Result<ContextPressureBand, &'static str> {
    range_bucket_lut(CONTEXT_PRESSURE_BUCKETS, usage_percent)
}

/// Pure L2 transient retry backoff calculation via `pipeline_runtime::operators::timer::retry_backoff_fold`.
pub fn eval_transient_retry(
    attempt: u32,
) -> Result<RetryBackoffOut<RetryDecisionAction>, &'static str> {
    retry_backoff_fold(TRANSIENT_RETRY_BACKOFF, attempt)
}

/// Pure L2 boot recovery task disposition via `FlagRowPolicy::decide`.
pub fn eval_boot_disposition(
    is_terminal: bool,
    exceeds_poison_threshold: bool,
    startup_storm: bool,
    waiting_human: bool,
) -> Result<BootTaskDisposition, String> {
    FlagRowPolicy {
        rules: BOOT_RECOVERY_FLAGS,
    }
    .decide([
        is_terminal,
        exceeds_poison_threshold,
        startup_storm,
        waiting_human,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_fsm_chip_and_operators_work() {
        let chip = mini_fsm_transition_chip();
        let out = chip
            .run(
                &DEFAULT_TASK_FSM_POLICY,
                MiniFsmRequest {
                    actor: "human",
                    from: TaskStatus::Created,
                    on: TaskEvent::Enqueue,
                },
            )
            .expect("valid transition");
        assert_eq!(out.to, TaskStatus::Queued);
        assert_eq!(
            eval_context_pressure(85).unwrap(),
            ContextPressureBand::RotateCheckpoint
        );
        assert_eq!(
            eval_plugin_promotion(true, true, true, false).unwrap(),
            PromotionDecision::AutoPromote
        );
    }
}
