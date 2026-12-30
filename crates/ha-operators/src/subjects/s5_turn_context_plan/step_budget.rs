// @chip:circuit-pure
use super::context_op::budget::BudgetMessagesEvalInput;
use super::*;
use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, logic, lut, mux};

type BudgetFailure = (&'static str, String);

struct FinalPlanFinalizeInput {
    keep_recent_steps: usize,
    base_len: usize,
    before_tokens: usize,
    folded: bool,
    through: Option<String>,
    fold_receipt: Option<FoldCommitReceipt>,
    prepared_layout: TurnLayout,
    final_plan: BudgetStepPlan,
    messages: Vec<ModelMessage>,
}

type FinalPlanActionFn = fn(FinalPlanFinalizeInput) -> LiveFoldedEvaluationPort;

fn finalize_send_plan(input: FinalPlanFinalizeInput) -> LiveFoldedEvaluationPort {
    LiveFoldedEvaluationPort {
        settled: Some(AdmittedStepContextBudgetOutcome::Admitted {
            plan: StepBudgetPlan::Normal {
                folded: input.folded,
            },
            next_layout: Some(input.prepared_layout),
            messages: input.messages,
            force_stream: false,
            clear_tools: false,
            fold_receipt: input.fold_receipt,
        }),
        rotation: None,
    }
}

fn finalize_rotate_checkpoint_plan(input: FinalPlanFinalizeInput) -> LiveFoldedEvaluationPort {
    let reason = input
        .final_plan
        .reason
        .unwrap_or(RotationReason::ContextThresholdExceeded);
    LiveFoldedEvaluationPort {
        settled: None,
        rotation: Some(RotationCandidateState {
            keep_recent_steps: input.keep_recent_steps,
            base_len: input.base_len,
            before_tokens: input.before_tokens,
            through: input.through,
            reason,
            final_plan: input.final_plan,
            messages: input.messages,
        }),
    }
}

fn finalize_reject_plan(input: FinalPlanFinalizeInput) -> LiveFoldedEvaluationPort {
    LiveFoldedEvaluationPort {
        settled: Some(AdmittedStepContextBudgetOutcome::Rejected {
            code: "context.budget",
            message: input
                .final_plan
                .message
                .unwrap_or_else(|| "context budget rejected".into()),
        }),
        rotation: None,
    }
}

fn finalize_unexpected_fold_plan(_input: FinalPlanFinalizeInput) -> LiveFoldedEvaluationPort {
    LiveFoldedEvaluationPort {
        settled: Some(AdmittedStepContextBudgetOutcome::Rejected {
            code: "context.budget",
            message: "unexpected fold action after folded stage evaluation".into(),
        }),
        rotation: None,
    }
}

// @table:decisions object=StepBudgetPlanAction module=s5_turn_context_plan
const STEP_BUDGET_PLAN_ACTION_TABLE: &[(PlanAction, FinalPlanActionFn)] = &[
    (PlanAction::Send, finalize_send_plan),
    (PlanAction::RotateCheckpoint, finalize_rotate_checkpoint_plan),
    (PlanAction::Reject, finalize_reject_plan),
    (PlanAction::FoldHistory, finalize_unexpected_fold_plan),
];

// ---------------------------------------------------------------------------
// 6. Chip #3: S5StepContextBudgetPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5StepContextBudgetPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepContextBudgetRequest {
    pub checkpoint_interval_steps: usize,
    pub keep_recent_steps: usize,
    pub force_rotate: bool,
}

pub struct StepContextBudgetContext<'a> {
    pub policy: &'a TurnContextPolicyTable,
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub budget: &'a Budget,
    pub initial_layout: &'a TurnLayout,
    pub initial_messages: &'a [ModelMessage],
    pub prompt: Option<&'a ModelMessage>,
    pub preloaded_inputs: &'a [PreloadedSwarmInputEntry],
    pub tail_last_seq: Option<u64>,
    pub atomic_save_prompt: Option<&'a str>,
    pub server_calibrated_extra_tokens: usize,
}

#[derive(Debug, Clone)]
pub struct RotationCandidateState {
    pub keep_recent_steps: usize,
    pub base_len: usize,
    pub before_tokens: usize,
    pub through: Option<String>,
    pub reason: RotationReason,
    pub final_plan: BudgetStepPlan,
    pub messages: Vec<ModelMessage>,
}

#[derive(Debug, Clone)]
pub struct LiveFoldedEvaluationPort {
    pub settled: Option<AdmittedStepContextBudgetOutcome>,
    pub rotation: Option<RotationCandidateState>,
}

#[derive(Debug, Clone)]
pub struct AuxiliaryFitCandidateState {
    pub keep_recent_steps: usize,
    pub summary_end: usize,
    pub before_tokens: usize,
    pub through: Option<String>,
    pub reason: RotationReason,
    pub retained_steps: usize,
    pub retained: Vec<ModelMessage>,
    pub compacted_span: Vec<ModelMessage>,
    pub messages: Vec<ModelMessage>,
}

#[derive(Debug, Clone)]
pub struct SlicedRotationWindowPort {
    pub settled: Option<AdmittedStepContextBudgetOutcome>,
    pub aux_fit: Option<AuxiliaryFitCandidateState>,
}

#[derive(Debug, Clone)]
pub enum AdmittedStepContextBudgetOutcome {
    Admitted {
        plan: StepBudgetPlan,
        next_layout: Option<TurnLayout>,
        messages: Vec<ModelMessage>,
        force_stream: bool,
        clear_tools: bool,
        fold_receipt: Option<FoldCommitReceipt>,
    },
    Rejected {
        code: &'static str,
        message: String,
    },
}

fn evaluate_live_and_folded_inner(
    ctx: &StepContextBudgetContext<'_>,
    req: StepContextBudgetRequest,
) -> Result<LiveFoldedEvaluationPort, BudgetFailure> {
    let budget_policy = ctx
        .budget
        .policy(req.checkpoint_interval_steps, req.keep_recent_steps);
    let base_len = ctx.initial_messages.len();
    let mut messages = ctx.initial_messages.to_vec();
    let mut prepared = ctx.initial_layout.clone();

    let deferred = append_preloaded_swarm_inputs_pure(
        ctx.task_id,
        ctx.preloaded_inputs,
        ctx.tail_last_seq,
        &mut prepared,
        &mut messages,
        ctx.budget,
        ctx.prompt,
    )
    .map_err(|err| ("context.input_source", err.to_string()))?;

    let steps_since_ckpt = ctx
        .initial_layout
        .steps_since_checkpoint(&messages[..base_len]);
    let resume_tokens = ctx.initial_layout.resume_message().map_or(0, |m| {
        ctx.budget.tokens_with_prompt(&[], Some(m)) - ctx.budget.tokens(&[])
    });

    let calibrated_base_tools = ctx
        .budget
        .tools_tokens()
        .saturating_add(ctx.server_calibrated_extra_tokens);
    let initial_plan = eval_messages_with_cursor(BudgetMessagesEvalInput {
        policy: &budget_policy,
        stage: Stage::Live,
        cursor: prepared.token_cursor,
        force_rescan: false,
        frozen_len: prepared.frozen_len,
        steps_since_checkpoint: steps_since_ckpt,
        tools_tokens: calibrated_base_tools + deferred + resume_tokens,
        messages: &messages,
        prompt: ctx.prompt,
    })
    .map_err(|err| ("context.budget", err.to_string()))?;

    let before = initial_plan.estimated_tokens;
    prepared.token_cursor = initial_plan.next_cursor;

    let (folded, through, fold_receipt, final_plan) = mux::mux2_lazy(
        cmp::eq(initial_plan.action, PlanAction::FoldHistory),
        (initial_plan, &mut prepared, &mut messages),
        |(_, prep, msgs)| -> Result<(bool, Option<String>, Option<FoldCommitReceipt>, BudgetStepPlan), BudgetFailure> {
            let folded_through = ctx
                .initial_layout
                .fold_history_with_policy(ctx.snap, msgs, ctx.policy)
                .map(str::to_string);
            let next_deferred = mux::mux2_lazy(
                cmp::gt(deferred, 0),
                (&mut *prep, &mut *msgs),
                |(p, m)| {
                    append_preloaded_swarm_inputs_pure(
                        ctx.task_id,
                        ctx.preloaded_inputs,
                        ctx.tail_last_seq,
                        p,
                        m,
                        ctx.budget,
                        ctx.prompt,
                    )
                    .map_err(|err| ("context.input_source", err.to_string()))
                },
                |_| Ok(deferred),
            )?;
            let recheck = eval_messages_with_cursor(BudgetMessagesEvalInput {
                policy: &budget_policy,
                stage: Stage::Folded,
                cursor: TokenCursor::default(),
                force_rescan: true,
                frozen_len: prep.frozen_len,
                steps_since_checkpoint: steps_since_ckpt,
                tools_tokens: calibrated_base_tools + next_deferred + resume_tokens,
                messages: msgs,
                prompt: ctx.prompt,
            })
            .map_err(|err| ("context.budget", err.to_string()))?;
            prep.token_cursor = recheck.next_cursor;
            let receipt = mux::mux2_lazy(
                cmp::eq(recheck.action, PlanAction::Send),
                recheck.estimated_tokens,
                |est| -> Result<Option<FoldCommitReceipt>, BudgetFailure> {
                    ctx.budget
                        .require_final(est)
                        .map_err(|err| ("context.budget", err.message))?;
                    Ok(Some(build_fold_commit_receipt_pure(
                        ctx.snap,
                        ctx.initial_layout.history_boundary,
                        ctx.initial_layout.has_handoff,
                        before,
                        est,
                        folded_through.as_deref(),
                    )))
                },
                |_| Ok(None),
            )?;
            Ok((true, folded_through, receipt, recheck))
        },
        |(plan, _, _)| Ok((false, None, None, plan)),
    )?;

    let rule = lut::lookup_unique(STEP_BUDGET_PLAN_ACTION_TABLE, |r| {
        cmp::eq(r.0, final_plan.action)
    })
    .map_err(|code| ("context.budget", code.to_string()))?;

    let should_force_rotate = logic::and(
        req.force_rotate,
        logic::and(
            cmp::ne(final_plan.action, PlanAction::Reject),
            cmp::lt(prepared.frozen_len, base_len.min(messages.len())),
        ),
    );
    let effective_rule = mux::mux2_lazy(
        should_force_rotate,
        (),
        |_| {
            lut::lookup_unique(STEP_BUDGET_PLAN_ACTION_TABLE, |r| {
                cmp::eq(r.0, PlanAction::RotateCheckpoint)
            })
            .map_err(|code| ("context.budget", code.to_string()))
        },
        |_| Ok(rule),
    )?;
    let adjusted_plan = mux::mux2_lazy(
        should_force_rotate,
        final_plan,
        |fp| {
            let is_atomic_save = cmp::is_some(&ctx.atomic_save_prompt);
            let retain_from = mux::mux2_lazy(
                is_atomic_save,
                &fp,
                |_| base_len.min(messages.len()),
                |fp| fp.retain_from_idx.unwrap_or(base_len.min(messages.len())),
            );
            BudgetStepPlan {
                action: PlanAction::RotateCheckpoint,
                retain_from_idx: Some(retain_from),
                reason: Some(RotationReason::ContextThresholdExceeded),
                ..fp
            }
        },
        |fp| fp,
    );

    Ok((effective_rule.1)(FinalPlanFinalizeInput {
        keep_recent_steps: req.keep_recent_steps,
        base_len,
        before_tokens: before,
        folded,
        through,
        fold_receipt,
        prepared_layout: prepared,
        final_plan: adjusted_plan,
        messages,
    }))
}

fn evaluate_live_and_folded_window(
    ctx: &StepContextBudgetContext<'_>,
    req: StepContextBudgetRequest,
) -> Result<LiveFoldedEvaluationPort, String> {
    Ok(
        evaluate_live_and_folded_inner(ctx, req).unwrap_or_else(|(code, message)| {
            LiveFoldedEvaluationPort {
                settled: Some(AdmittedStepContextBudgetOutcome::Rejected { code, message }),
                rotation: None,
            }
        }),
    )
}

fn slice_rotation_candidate(
    ctx: &StepContextBudgetContext<'_>,
    mut cand: RotationCandidateState,
) -> SlicedRotationWindowPort {
    let live_end = cand
        .base_len
        .max(ctx.initial_layout.frozen_len)
        .min(cand.messages.len());
    let summary_end = cand
        .final_plan
        .retain_from_idx
        .unwrap_or(live_end)
        .max(ctx.initial_layout.frozen_len)
        .min(live_end);
    let compacted_span = cand.messages[ctx.initial_layout.frozen_len..summary_end].to_vec();

    let mut tail = cand.messages.split_off(summary_end);
    tail.truncate(live_end - summary_end);
    let is_atomic_save = cmp::is_some(&ctx.atomic_save_prompt);
    let (retained_steps, retained) = mux::mux2_lazy(
        is_atomic_save,
        (&cand.messages, tail),
        |(msgs, _)| {
            let frozen_len = ctx.initial_layout.frozen_len.min(msgs.len());
            let frozen_tokens = ctx.budget.tokens(&msgs[..frozen_len]);
            let headroom_cap = ctx
                .budget
                .trigger
                .saturating_sub(frozen_tokens)
                .saturating_mul(2)
                / 5;
            let max_tail_tokens = (ctx.budget.trigger / 3)
                .min(headroom_cap)
                .max(4_096)
                .min(crate::checkpoint_op::AGENT_SAVE_MAX_RETAINED_TAIL_TOKENS);
            let latest_user_goal = (!ctx.initial_layout.latest_instruction.trim().is_empty())
                .then_some(ctx.initial_layout.latest_instruction.as_str());
            let saved_tail = crate::checkpoint_op::slice_atomic_save_retained_tail(
                msgs,
                ctx.initial_layout.frozen_len,
                summary_end,
                cand.keep_recent_steps,
                max_tail_tokens,
                latest_user_goal,
                &ctx.snap.directive,
            );
            (saved_tail.retained_steps, saved_tail.messages)
        },
        |(_, tail)| {
            let steps = tail
                .iter()
                .filter(|m| cmp::eq(m.role, MessageRole::Assistant))
                .count();
            let kept: Vec<ModelMessage> = tail
                .into_iter()
                .enumerate()
                .filter(|(offset, msg)| {
                    logic::or(
                        cmp::ne(msg.role, MessageRole::User),
                        ctx.initial_layout
                            .inbox
                            .directed_positions
                            .contains(&(summary_end + offset)),
                    )
                })
                .map(|(_, msg)| msg)
                .collect();
            (steps, kept)
        },
    );

    let instruction_body = ctx
        .atomic_save_prompt
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            build_live_turn_compaction_instruction_with_root_goal(
                &crate::goal_patch_op::format_folded_directive(
                    &ctx.snap.directive,
                    &ctx.snap.goal_patches,
                    ctx.snap.active_goal_patch_seq,
                ),
                &ctx.initial_layout.latest_instruction,
                &ctx.snap.checkpoints,
            )
        });
    cand.messages.push(ModelMessage {
        role: MessageRole::User,
        content: format!(
            "{instruction_body}\n\n[强制约束] 本次请求仅用于轮内压缩摘要，严禁调用任何工具（即使工具列表存在，也必须保持 tool_calls 为空）。"
        ),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    });

    SlicedRotationWindowPort {
        settled: None,
        aux_fit: Some(AuxiliaryFitCandidateState {
            keep_recent_steps: cand.keep_recent_steps,
            summary_end,
            before_tokens: cand.before_tokens,
            through: cand.through,
            reason: cand.reason,
            retained_steps,
            retained,
            compacted_span,
            messages: cand.messages,
        }),
    }
}

fn slice_checkpoint_rotation_window(
    ctx: &StepContextBudgetContext<'_>,
    eval_port: LiveFoldedEvaluationPort,
) -> Result<SlicedRotationWindowPort, String> {
    eval_port
        .settled
        .map(|out| SlicedRotationWindowPort {
            settled: Some(out),
            aux_fit: None,
        })
        .or_else(|| {
            eval_port
                .rotation
                .map(|cand| slice_rotation_candidate(ctx, cand))
        })
        .ok_or_else(|| "missing live/folded step budget evaluation port state".to_string())
}

fn fit_auxiliary_compaction_inner(
    ctx: &StepContextBudgetContext<'_>,
    mut cand: AuxiliaryFitCandidateState,
) -> Result<AdmittedStepContextBudgetOutcome, BudgetFailure> {
    let aux_policy = ctx.budget.policy(0, cand.keep_recent_steps);
    let initial_aux_plan = eval_messages_with_cursor(BudgetMessagesEvalInput {
        policy: &aux_policy,
        stage: Stage::Auxiliary,
        cursor: TokenCursor::default(),
        force_rescan: true,
        frozen_len: ctx.initial_layout.frozen_len,
        steps_since_checkpoint: 0,
        tools_tokens: ctx.budget.tools_tokens(),
        messages: &cand.messages,
        prompt: None,
    })
    .map_err(|err| ("context.budget", err.to_string()))?;

    let excerpted_aux_plan = ctx
        .policy
        .auxiliary_excerpt_ladder
        .iter()
        .copied()
        .try_fold(
            initial_aux_plan,
            |plan, chars| -> Result<BudgetStepPlan, BudgetFailure> {
                mux::mux2_lazy(
                    cmp::eq(plan.action, PlanAction::Reject),
                    (plan, &mut cand.messages),
                    |(_, msgs)| {
                        excerpt_work(
                            &mut msgs[ctx.initial_layout.frozen_len..cand.summary_end],
                            chars,
                        )
                        .map_err(|err| ("context.budget", err.to_string()))?;
                        eval_messages_with_cursor(BudgetMessagesEvalInput {
                            policy: &aux_policy,
                            stage: Stage::Auxiliary,
                            cursor: TokenCursor::default(),
                            force_rescan: true,
                            frozen_len: ctx.initial_layout.frozen_len,
                            steps_since_checkpoint: 0,
                            tools_tokens: ctx.budget.tools_tokens(),
                            messages: msgs,
                            prompt: None,
                        })
                        .map_err(|err| ("context.budget", err.to_string()))
                    },
                    |(p, _)| Ok(p),
                )
            },
        )?;

    // Tier-2 backoff: when excerpts alone still exceed the auxiliary window, omit oldest
    // tool-call-safe message groups up to `policy.max_summary_omissions` times.
    let final_aux_plan = (0..ctx.policy.max_summary_omissions).try_fold(
        excerpted_aux_plan,
        |plan, _| -> Result<BudgetStepPlan, BudgetFailure> {
            mux::mux2_lazy(
                cmp::eq(plan.action, PlanAction::Reject),
                (plan, &mut cand.messages, &mut cand.summary_end),
                |(prev, msgs, end)| {
                    let dropped = crate::fsm::omit_oldest_tool_pair_safe_messages(
                        msgs,
                        ctx.initial_layout.frozen_len,
                        end,
                    );
                    mux::mux2_lazy(
                        cmp::gt(dropped, 0),
                        (),
                        |_| {
                            eval_messages_with_cursor(BudgetMessagesEvalInput {
                                policy: &aux_policy,
                                stage: Stage::Auxiliary,
                                cursor: TokenCursor::default(),
                                force_rescan: true,
                                frozen_len: ctx.initial_layout.frozen_len,
                                steps_since_checkpoint: 0,
                                tools_tokens: ctx.budget.tools_tokens(),
                                messages: msgs,
                                prompt: None,
                            })
                            .map_err(|err| ("context.budget", err.to_string()))
                        },
                        |_| Ok(prev),
                    )
                },
                |(p, _, _)| Ok(p),
            )
        },
    )?;

    mux::mux2_lazy(
        cmp::eq(final_aux_plan.action, PlanAction::Reject),
        (
            final_aux_plan,
            cand.messages,
            cand.through,
            cand.retained,
            cand.compacted_span,
        ),
        |(plan, _, _, _, _)| {
            Err((
                "context.budget.summary_too_large",
                plan.message
                    .unwrap_or_else(|| "auxiliary summary exceeds context budget".into()),
            ))
        },
        |(_, messages, through, retained, compacted_span)| {
            Ok(AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::RotateCheckpoint(PendingCheckpointRotation {
                    before: cand.before_tokens,
                    through,
                    reason: cand.reason,
                    retained_steps: cand.retained_steps,
                    retained,
                    compacted_span,
                }),
                next_layout: None,
                messages,
                force_stream: true,
                clear_tools: false,
                fold_receipt: None,
            })
        },
    )
}

fn fit_auxiliary_compaction_prompt(
    ctx: &StepContextBudgetContext<'_>,
    sliced: SlicedRotationWindowPort,
) -> Result<AdmittedStepContextBudgetOutcome, String> {
    sliced
        .settled
        .or_else(|| {
            sliced.aux_fit.map(|cand| {
                fit_auxiliary_compaction_inner(ctx, cand).unwrap_or_else(|(code, message)| {
                    AdmittedStepContextBudgetOutcome::Rejected { code, message }
                })
            })
        })
        .ok_or_else(|| "missing sliced checkpoint rotation window port state".to_string())
}

pub const CHIP_CHAIN_S5_STEP_CONTEXT_BUDGET_PLAN: ChipChainSpec<3> = ChipChainSpec::new(
    "S5StepContextBudgetPlan",
    "step_budget_req",
    "admitted_step_budget",
    [
        ChipStepSpec::new("EvaluateLiveAndFoldedWindow", "step_budget_req", "live_folded_eval", Effect::Pure),
        ChipStepSpec::new("SliceCheckpointRotationWindow", "live_folded_eval", "sliced_rotation_window", Effect::Pure),
        ChipStepSpec::new("FitAuxiliaryCompactionPrompt", "sliced_rotation_window", "admitted_step_budget", Effect::Pure),
    ],
);

/// Compile-time validated pure circuit #3: evaluates live/folded step context token budget,
/// folds older checkpoint history when triggered, or slices & excerpts an auxiliary compaction prompt.

pub fn s5_step_context_budget_plan<'a>(
) -> impl CompositeChip<StepContextBudgetContext<'a>, StepContextBudgetRequest, AdmittedStepContextBudgetOutcome, > {
    Chain3::new(
        &CHIP_CHAIN_S5_STEP_CONTEXT_BUDGET_PLAN,
        evaluate_live_and_folded_window,
        slice_checkpoint_rotation_window,
        fit_auxiliary_compaction_prompt,
    )
}
