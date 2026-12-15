//! Live-turn checkpoint rotation partitioning, summary request building, and `checkpoint_rotate_chip`.

use crate::context::budget::{Budget, BudgetAction, BudgetStage, RotationReason};
use crate::context::pairing::excerpt_messages;
use crate::ports::{EndpointSpec, Message, Role};
use crate::table_util::select;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

/// Contiguous views of the original live suffix keeping assistant and all of its tool results atomic.
pub struct LiveStepSplit<'a> {
    pub summary: &'a [Message],
    pub retained: &'a [Message],
    pub summarized_steps: usize,
    pub retained_steps: usize,
}

/// Computes the exact split point inside `live` while preserving the last `keep` steps within `budget`.
pub fn plan_live_step_split<'a>(
    live: &'a [Message],
    keep: usize,
    reason: RotationReason,
    budget: &Budget,
    base_tokens: usize,
) -> Option<LiveStepSplit<'a>> {
    const MIN_STEPS: &[(RotationReason, fn(usize, usize) -> bool)] = &[
        (RotationReason::PeriodicStepInterval, |total, keep| {
            total > keep
        }),
        (RotationReason::ContextThresholdExceeded, |total, _| {
            total > 0
        }),
    ];
    let starts = live
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Assistant);
    let total = starts.clone().count();
    select(MIN_STEPS, |row| row.0 == reason && (row.1)(total, keep))?;
    let mut boundary = live.len();
    let mut retained_steps = 0;
    let mut tokens = base_tokens;
    let tool_cost = budget.tokens(&[]);
    for (start, _) in starts.rev().take(keep.min(total - 1)) {
        tokens = tokens.saturating_add(budget.tokens(&live[start..boundary]) - tool_cost);
        if budget.decide(BudgetStage::Live, tokens) != BudgetAction::Send {
            break;
        }
        boundary = start;
        retained_steps += 1;
    }
    let (summary, retained) = live.split_at(boundary);
    Some(LiveStepSplit {
        summary,
        retained,
        summarized_steps: total - retained_steps,
        retained_steps,
    })
}

// ---------------------------------------------------------------------------
// CheckpointRotateChip:
// PartitionLiveSteps -> BuildSummaryRequest -> TrimOversizedSummaryRequest
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CheckpointRotateInput {
    pub messages: Vec<Message>,
    pub frozen_prefix_len: usize,
    pub live_base_len: usize,
    pub keep_recent_steps: usize,
    pub reason: RotationReason,
    pub window_tokens: usize,
    pub threshold_percent: usize,
    pub endpoint: EndpointSpec,
    pub base_tokens_for_split: usize,
    pub directed_positions: Vec<usize>,
    pub compaction_instruction: String,
}

#[derive(Debug, Clone)]
pub struct PartitionedLiveSteps {
    pub summary_messages: Vec<Message>,
    pub retained_tail: Vec<Message>,
    pub frozen_prefix_len: usize,
    pub retained_steps: usize,
    pub summarized_steps: usize,
    pub reason: RotationReason,
    pub summary_budget: Budget,
    pub compaction_instruction: String,
    pub skipped_periodic_noop: bool,
}

#[derive(Debug, Clone)]
pub struct BuiltSummaryRequest {
    pub summary_messages: Vec<Message>,
    pub retained_tail: Vec<Message>,
    pub frozen_prefix_len: usize,
    pub live_end: usize,
    pub retained_steps: usize,
    pub summarized_steps: usize,
    pub summary_budget: Budget,
    pub skipped_periodic_noop: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRotatePlan {
    pub proceed_as_normal_step: bool,
    pub summary_messages: Vec<Message>,
    pub retained_tail: Vec<Message>,
    pub retained_steps: usize,
    pub summarized_steps: usize,
}

fn partition_live_steps(
    _: &(),
    input: CheckpointRotateInput,
) -> Result<PartitionedLiveSteps, String> {
    let split_budget = Budget::new_with_threshold(
        input.window_tokens,
        input.threshold_percent,
        &input.endpoint,
        &[],
    );
    let frozen_len = input.frozen_prefix_len.min(input.messages.len());
    let live_end = input.live_base_len.min(input.messages.len()).max(frozen_len);
    let live_slice = &input.messages[frozen_len..live_end];

    let Some(split) = plan_live_step_split(
        live_slice,
        input.keep_recent_steps,
        input.reason,
        &split_budget,
        input.base_tokens_for_split,
    ) else {
        if input.reason == RotationReason::PeriodicStepInterval {
            return Ok(PartitionedLiveSteps {
                summary_messages: Vec::new(),
                retained_tail: Vec::new(),
                frozen_prefix_len: frozen_len,
                retained_steps: 0,
                summarized_steps: 0,
                reason: input.reason,
                summary_budget: split_budget,
                compaction_instruction: input.compaction_instruction,
                skipped_periodic_noop: true,
            });
        }
        return Err("context.budget: 窗口无法容纳请求，且没有可压缩的旧轮次".to_string());
    };

    let summary_end = frozen_len + split.summary.len();
    let retained_tail: Vec<Message> = split
        .retained
        .iter()
        .enumerate()
        .filter(|(i, m)| {
            m.role != Role::User || input.directed_positions.contains(&(summary_end + i))
        })
        .map(|(_, m)| m.clone())
        .collect();
    let mut summary_messages = Vec::with_capacity(summary_end + 1);
    summary_messages.extend_from_slice(&input.messages[..summary_end]);

    Ok(PartitionedLiveSteps {
        summary_messages,
        retained_tail,
        frozen_prefix_len: frozen_len,
        retained_steps: split.retained_steps,
        summarized_steps: split.summarized_steps,
        reason: input.reason,
        summary_budget: split_budget,
        compaction_instruction: input.compaction_instruction,
        skipped_periodic_noop: false,
    })
}

fn build_summary_request(
    _: &(),
    mut partitioned: PartitionedLiveSteps,
) -> Result<BuiltSummaryRequest, String> {
    if partitioned.skipped_periodic_noop {
        return Ok(BuiltSummaryRequest {
            summary_messages: Vec::new(),
            retained_tail: Vec::new(),
            frozen_prefix_len: partitioned.frozen_prefix_len,
            live_end: 0,
            retained_steps: 0,
            summarized_steps: 0,
            summary_budget: partitioned.summary_budget,
            skipped_periodic_noop: true,
        });
    }
    let live_end = partitioned.summary_messages.len();
    partitioned
        .summary_messages
        .push(Message::text(Role::User, partitioned.compaction_instruction));
    Ok(BuiltSummaryRequest {
        summary_messages: partitioned.summary_messages,
        retained_tail: partitioned.retained_tail,
        frozen_prefix_len: partitioned.frozen_prefix_len,
        live_end,
        retained_steps: partitioned.retained_steps,
        summarized_steps: partitioned.summarized_steps,
        summary_budget: partitioned.summary_budget,
        skipped_periodic_noop: false,
    })
}

fn trim_oversized_summary_request(
    _: &(),
    mut built: BuiltSummaryRequest,
) -> Result<CheckpointRotatePlan, String> {
    if built.skipped_periodic_noop {
        return Ok(CheckpointRotatePlan {
            proceed_as_normal_step: true,
            summary_messages: Vec::new(),
            retained_tail: Vec::new(),
            retained_steps: 0,
            summarized_steps: 0,
        });
    }
    if built.summary_budget.tokens(&built.summary_messages) > built.summary_budget.limit {
        for cap in [8192usize, 4096, 2048, 1024, 512, 256, 128] {
            if built.summary_budget.tokens(&built.summary_messages) <= built.summary_budget.limit {
                break;
            }
            if built.frozen_prefix_len <= built.live_end {
                excerpt_messages(
                    &mut built.summary_messages[built.frozen_prefix_len..built.live_end],
                    cap,
                );
            }
        }
        let final_cost = built.summary_budget.tokens(&built.summary_messages);
        if final_cost > built.summary_budget.limit {
            return Err(format!(
                "context.budget: 轮内总结请求预计 {} tokens，仍超过硬上限 {}",
                final_cost, built.summary_budget.limit
            ));
        }
    }
    Ok(CheckpointRotatePlan {
        proceed_as_normal_step: false,
        summary_messages: built.summary_messages,
        retained_tail: built.retained_tail,
        retained_steps: built.retained_steps,
        summarized_steps: built.summarized_steps,
    })
}

/// Compile-time wired chip for checkpoint rotation split, summary prompt framing, and safe excerpting.
#[compile_chips(typed)]
pub fn checkpoint_rotate_chip(
) -> impl CompositeChip<(), CheckpointRotateInput, CheckpointRotatePlan> {
    StaticChain::bind_chips(
        "CheckpointRotate",
        "checkpoint_rotate_input",
        "checkpoint_rotate_plan",
        [
            Chip::new(
                "PartitionLiveSteps",
                "checkpoint_rotate_input",
                "partitioned_live_steps",
                Effect::Pure,
                partition_live_steps,
            ),
            Chip::new(
                "BuildSummaryRequest",
                "partitioned_live_steps",
                "built_summary_request",
                Effect::Pure,
                build_summary_request,
            ),
            Chip::new(
                "TrimOversizedSummaryRequest",
                "built_summary_request",
                "checkpoint_rotate_plan",
                Effect::Pure,
                trim_oversized_summary_request,
            ),
        ],
    )
}
