use super::*;


// ---------------------------------------------------------------------------
// 6. Chip #3: S5StepContextBudgetPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5StepContextBudgetPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepContextBudgetRequest {
    pub checkpoint_interval_steps: usize,
    pub keep_recent_steps: usize,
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
}

#[derive(Debug, Clone)]
pub enum LiveFoldedEvaluationPort {
    Rejected {
        code: &'static str,
        message: String,
    },
    NormalSend {
        folded: bool,
        prepared_layout: TurnLayout,
        messages: Vec<ModelMessage>,
        fold_receipt: Option<FoldCommitReceipt>,
    },
    NeedsRotation {
        keep_recent_steps: usize,
        base_len: usize,
        before_tokens: usize,
        through: Option<String>,
        reason: RotationReason,
        final_plan: BudgetStepPlan,
        messages: Vec<ModelMessage>,
    },
}

#[derive(Debug, Clone)]
pub enum SlicedRotationWindowPort {
    PassThrough(AdmittedStepContextBudgetOutcome),
    NeedsAuxiliaryFit {
        keep_recent_steps: usize,
        summary_end: usize,
        before_tokens: usize,
        through: Option<String>,
        reason: RotationReason,
        retained_steps: usize,
        retained: Vec<ModelMessage>,
        messages: Vec<ModelMessage>,
    },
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

fn evaluate_live_and_folded_window(
    ctx: &StepContextBudgetContext<'_>,
    req: StepContextBudgetRequest,
) -> Result<LiveFoldedEvaluationPort, String> {
    let budget_policy = ctx
        .budget
        .policy(req.checkpoint_interval_steps, req.keep_recent_steps);
    let base_len = ctx.initial_messages.len();
    let mut messages = ctx.initial_messages.to_vec();
    let mut prepared = ctx.initial_layout.clone();

    let mut deferred = match append_preloaded_swarm_inputs_pure(
        ctx.task_id,
        ctx.preloaded_inputs,
        ctx.tail_last_seq,
        &mut prepared,
        &mut messages,
        ctx.budget,
        ctx.prompt,
    ) {
        Ok(cost) => cost,
        Err(err) => {
            return Ok(LiveFoldedEvaluationPort::Rejected {
                code: "context.input_source",
                message: err.to_string(),
            });
        }
    };

    let steps_since_ckpt = ctx.initial_layout.steps_since_checkpoint(&messages[..base_len]);
    let resume_tokens = ctx
        .initial_layout
        .resume_message()
        .map_or(0, |m| ctx.budget.tokens_with_prompt(&[], Some(m)) - ctx.budget.tokens(&[]));

    let initial_plan = match eval_messages_with_cursor(
        &budget_policy,
        Stage::Live,
        prepared.token_cursor,
        false,
        prepared.frozen_len,
        steps_since_ckpt,
        ctx.budget.tools_tokens() + deferred + resume_tokens,
        &messages,
        ctx.prompt,
    ) {
        Ok(p) => p,
        Err(err) => {
            return Ok(LiveFoldedEvaluationPort::Rejected {
                code: "context.budget",
                message: err.to_string(),
            });
        }
    };
    let before = initial_plan.estimated_tokens;
    prepared.token_cursor = initial_plan.next_cursor;
    let mut folded = false;
    let mut through: Option<String> = None;
    let mut fold_receipt: Option<FoldCommitReceipt> = None;

    let final_plan = match initial_plan.action {
        PlanAction::FoldHistory => {
            through = ctx
                .initial_layout
                .fold_history(ctx.snap, &mut messages)
                .map(str::to_string);
            folded = true;
            if deferred > 0 {
                deferred = match append_preloaded_swarm_inputs_pure(
                    ctx.task_id,
                    ctx.preloaded_inputs,
                    ctx.tail_last_seq,
                    &mut prepared,
                    &mut messages,
                    ctx.budget,
                    ctx.prompt,
                ) {
                    Ok(cost) => cost,
                    Err(err) => {
                        return Ok(LiveFoldedEvaluationPort::Rejected {
                            code: "context.input_source",
                            message: err.to_string(),
                        });
                    }
                };
            }
            let recheck = match eval_messages_with_cursor(
                &budget_policy,
                Stage::Folded,
                TokenCursor::default(),
                true,
                prepared.frozen_len,
                steps_since_ckpt,
                ctx.budget.tools_tokens() + deferred + resume_tokens,
                &messages,
                ctx.prompt,
            ) {
                Ok(p) => p,
                Err(err) => {
                    return Ok(LiveFoldedEvaluationPort::Rejected {
                        code: "context.budget",
                        message: err.to_string(),
                    });
                }
            };
            prepared.token_cursor = recheck.next_cursor;
            if recheck.action == PlanAction::Send {
                if let Err(err) = ctx.budget.require_final(recheck.estimated_tokens) {
                    return Ok(LiveFoldedEvaluationPort::Rejected {
                        code: "context.budget",
                        message: err.message,
                    });
                }
                fold_receipt = Some(build_fold_commit_receipt_pure(
                    ctx.snap,
                    ctx.initial_layout.history_boundary,
                    ctx.initial_layout.has_handoff,
                    before,
                    recheck.estimated_tokens,
                    through.as_deref(),
                ));
            }
            recheck
        }
        _ => initial_plan,
    };

    match final_plan.action {
        PlanAction::Send => Ok(LiveFoldedEvaluationPort::NormalSend {
            folded,
            prepared_layout: prepared,
            messages,
            fold_receipt,
        }),
        PlanAction::RotateCheckpoint => {
            let reason = final_plan
                .reason
                .unwrap_or(RotationReason::ContextThresholdExceeded);
            Ok(LiveFoldedEvaluationPort::NeedsRotation {
                keep_recent_steps: req.keep_recent_steps,
                base_len,
                before_tokens: before,
                through,
                reason,
                final_plan,
                messages,
            })
        }
        PlanAction::Reject => Ok(LiveFoldedEvaluationPort::Rejected {
            code: "context.budget",
            message: final_plan
                .message
                .unwrap_or_else(|| "context budget rejected".into()),
        }),
        PlanAction::FoldHistory => Ok(LiveFoldedEvaluationPort::Rejected {
            code: "context.budget",
            message: "unexpected fold action after folded stage evaluation".into(),
        }),
    }
}

fn slice_checkpoint_rotation_window(
    ctx: &StepContextBudgetContext<'_>,
    eval_port: LiveFoldedEvaluationPort,
) -> Result<SlicedRotationWindowPort, String> {
    match eval_port {
        LiveFoldedEvaluationPort::Rejected { code, message } => Ok(
            SlicedRotationWindowPort::PassThrough(AdmittedStepContextBudgetOutcome::Rejected {
                code,
                message,
            }),
        ),
        LiveFoldedEvaluationPort::NormalSend {
            folded,
            prepared_layout,
            messages,
            fold_receipt,
        } => Ok(SlicedRotationWindowPort::PassThrough(
            AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::Normal { folded },
                next_layout: Some(prepared_layout),
                messages,
                force_stream: false,
                clear_tools: false,
                fold_receipt,
            },
        )),
        LiveFoldedEvaluationPort::NeedsRotation {
            keep_recent_steps,
            base_len,
            before_tokens,
            through,
            reason,
            final_plan,
            mut messages,
        } => {
            let live_end = base_len
                .max(ctx.initial_layout.frozen_len)
                .min(messages.len());
            let summary_end = final_plan
                .retain_from_idx
                .unwrap_or(live_end)
                .max(ctx.initial_layout.frozen_len)
                .min(live_end);

            let mut tail = messages.split_off(summary_end);
            tail.truncate(live_end - summary_end);
            let retained_steps = tail
                .iter()
                .filter(|m| m.role == MessageRole::Assistant)
                .count();
            let retained: Vec<ModelMessage> = tail
                .into_iter()
                .enumerate()
                .filter(|(offset, msg)| {
                    msg.role != MessageRole::User
                        || ctx
                            .initial_layout
                            .inbox
                            .directed_positions
                            .contains(&(summary_end + offset))
                })
                .map(|(_, msg)| msg)
                .collect();

            messages.push(ModelMessage {
                role: MessageRole::User,
                content: format!(
                    "{}\n\n[强制约束] 本次请求仅用于轮内压缩摘要，严禁调用任何工具（即使工具列表存在，也必须保持 tool_calls 为空），只输出纯文本压缩交接内容。",
                    build_live_turn_compaction_instruction(
                        &ctx.initial_layout.latest_instruction,
                        &ctx.snap.checkpoints,
                    )
                ),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });

            Ok(SlicedRotationWindowPort::NeedsAuxiliaryFit {
                keep_recent_steps,
                summary_end,
                before_tokens,
                through,
                reason,
                retained_steps,
                retained,
                messages,
            })
        }
    }
}

fn fit_auxiliary_compaction_prompt(
    ctx: &StepContextBudgetContext<'_>,
    sliced: SlicedRotationWindowPort,
) -> Result<AdmittedStepContextBudgetOutcome, String> {
    match sliced {
        SlicedRotationWindowPort::PassThrough(out) => Ok(out),
        SlicedRotationWindowPort::NeedsAuxiliaryFit {
            keep_recent_steps,
            summary_end,
            before_tokens,
            through,
            reason,
            retained_steps,
            retained,
            mut messages,
        } => {
            let aux_policy = ctx.budget.policy(0, keep_recent_steps);
            let mut aux_plan = match eval_messages_with_cursor(
                &aux_policy,
                Stage::Auxiliary,
                TokenCursor::default(),
                true,
                ctx.initial_layout.frozen_len,
                0,
                ctx.budget.tools_tokens(),
                &messages,
                None,
            ) {
                Ok(p) => p,
                Err(err) => {
                    return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                        code: "context.budget",
                        message: err.to_string(),
                    });
                }
            };

            for &chars in ctx.policy.auxiliary_excerpt_ladder {
                if aux_plan.action != PlanAction::Reject {
                    break;
                }
                if let Err(err) =
                    excerpt_work(&mut messages[ctx.initial_layout.frozen_len..summary_end], chars)
                {
                    return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                        code: "context.budget",
                        message: err.to_string(),
                    });
                }
                aux_plan = match eval_messages_with_cursor(
                    &aux_policy,
                    Stage::Auxiliary,
                    TokenCursor::default(),
                    true,
                    ctx.initial_layout.frozen_len,
                    0,
                    ctx.budget.tools_tokens(),
                    &messages,
                    None,
                ) {
                    Ok(p) => p,
                    Err(err) => {
                        return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                            code: "context.budget",
                            message: err.to_string(),
                        });
                    }
                };
            }

            if aux_plan.action == PlanAction::Reject {
                return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                    code: "context.budget",
                    message: aux_plan
                        .message
                        .unwrap_or_else(|| "auxiliary summary exceeds context budget".into()),
                });
            }

            Ok(AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::RotateCheckpoint(PendingCheckpointRotation {
                    before: before_tokens,
                    through,
                    reason,
                    retained_steps,
                    retained,
                }),
                next_layout: None,
                messages,
                force_stream: true,
                clear_tools: false,
                fold_receipt: None,
            })
        }
    }
}

/// Compile-time validated pure circuit #3: evaluates live/folded step context token budget,
/// folds older checkpoint history when triggered, or slices & excerpts an auxiliary compaction prompt.
#[compile_chips(typed)]
pub fn s5_step_context_budget_plan<'a>(
) -> impl CompositeChip<StepContextBudgetContext<'a>, StepContextBudgetRequest, AdmittedStepContextBudgetOutcome, > {
    StaticChain::bind_chips(
        "S5StepContextBudgetPlan",
        "step_budget_req",
        "admitted_step_budget",
        [
            Chip::new(
                "EvaluateLiveAndFoldedWindow",
                "step_budget_req",
                "live_folded_eval",
                Effect::Pure,
                evaluate_live_and_folded_window,
            ),
            Chip::new(
                "SliceCheckpointRotationWindow",
                "live_folded_eval",
                "sliced_rotation_window",
                Effect::Pure,
                slice_checkpoint_rotation_window,
            ),
            Chip::new(
                "FitAuxiliaryCompactionPrompt",
                "sliced_rotation_window",
                "admitted_step_budget",
                Effect::Pure,
                fit_auxiliary_compaction_prompt,
            ),
        ],
    )
}
