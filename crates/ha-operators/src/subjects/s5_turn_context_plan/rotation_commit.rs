// @chip:circuit-pure
use super::context_op::budget::BudgetMessagesEvalInput;
use super::*;
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, mux};

// ---------------------------------------------------------------------------
// 8. Chip #5: S5CheckpointRotationCommitPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5CheckpointRotationCommitPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointRotationCommitRequest {
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub retained_steps: usize,
}

pub struct CheckpointRotationCommitContext<'a> {
    pub budget: &'a Budget,
    pub retained: &'a [ModelMessage],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostRotationBudgetPort {
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub retained_steps: usize,
    pub rejected_with_retained: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedCheckpointRotationDecision {
    Publish,
    ExpandSummary { next_retained_steps: usize },
    Rejected { code: &'static str, message: String },
}

fn fold_post_rotation_budget_port(
    ctx: &CheckpointRotationCommitContext<'_>,
    req: CheckpointRotationCommitRequest,
) -> Result<PostRotationBudgetPort, String> {
    let rejected_with_retained = req.retained_steps > 0
        && ctx.budget.decide(Stage::Final, req.after_tokens) == Action::Reject;
    Ok(PostRotationBudgetPort {
        before_tokens: req.before_tokens,
        after_tokens: req.after_tokens,
        retained_steps: req.retained_steps,
        rejected_with_retained,
    })
}

fn split_displaced_retained_steps_or_publish(
    ctx: &CheckpointRotationCommitContext<'_>,
    port: PostRotationBudgetPort,
) -> Result<AdmittedCheckpointRotationDecision, String> {
    mux::mux2_lazy(
        port.rejected_with_retained,
        (ctx, port),
        |(ctx, port)| {
            let fixed = port
                .after_tokens
                .saturating_sub(ctx.budget.tokens(ctx.retained) - ctx.budget.tokens(&[]));
            let decision = eval_messages_with_cursor(BudgetMessagesEvalInput {
                policy: &ctx.budget.policy(0, port.retained_steps - 1),
                stage: Stage::Folded,
                cursor: TokenCursor::default(),
                force_rescan: true,
                frozen_len: 0,
                steps_since_checkpoint: 0,
                tools_tokens: fixed,
                messages: ctx.retained,
                prompt: None,
            })
            .map(|split_plan| {
                mux::mux2_lazy(
                    cmp::eq(split_plan.action, PlanAction::RotateCheckpoint),
                    split_plan,
                    |split_plan| {
                        let split_idx = split_plan
                            .retain_from_idx
                            .unwrap_or(ctx.retained.len())
                            .min(ctx.retained.len());
                        let next_retained_steps = ctx.retained[split_idx..]
                            .iter()
                            .filter(|m| m.role == MessageRole::Assistant)
                            .count();
                        AdmittedCheckpointRotationDecision::ExpandSummary {
                            next_retained_steps,
                        }
                    },
                    |_| AdmittedCheckpointRotationDecision::Rejected {
                        code: "context.budget",
                        message: "没有可继续压缩的完整步骤".into(),
                    },
                )
            })
            .unwrap_or_else(|err| AdmittedCheckpointRotationDecision::Rejected {
                code: "context.budget",
                message: err.to_string(),
            });
            Ok(decision)
        },
        |_| Ok(AdmittedCheckpointRotationDecision::Publish),
    )
}

pub const CHIP_CHAIN_S5_CHECKPOINT_ROTATION_COMMIT_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S5CheckpointRotationCommitPlan",
    "rotation_commit_req",
    "admitted_rotation_decision",
    [
        ChipStepSpec::new("L0ThresholdFold", "rotation_commit_req", "post_rotation_budget", Effect::Pure),
        ChipStepSpec::new("SplitDisplacedRetainedStepsOrPublish", "post_rotation_budget", "admitted_rotation_decision", Effect::Pure),
    ],
);

/// Compile-time validated pure circuit #5: adjudicates post-rotation `Stage::Final` token budget
/// and splits displaced retained assistant/tool steps when the new handoff exceeds the replaced prefix.

pub fn s5_checkpoint_rotation_commit_plan<'a>() -> impl CompositeChip<CheckpointRotationCommitContext<'a>, CheckpointRotationCommitRequest, AdmittedCheckpointRotationDecision, > {
    Chain2::new(
        &CHIP_CHAIN_S5_CHECKPOINT_ROTATION_COMMIT_PLAN,
        fold_post_rotation_budget_port,
        split_displaced_retained_steps_or_publish,
    )
}
