//! Live-turn checkpoint rotation partitioning, summary request building, and `checkpoint_rotate_chip`.

use crate::context::budget::{
    Budget, BudgetAction, BudgetStage, RotationReason, StepBudgetPolicy, DEFAULT_STEP_BUDGET_POLICY,
};
use crate::context::pairing::{excerpt_messages_with_marker, DEFAULT_EXCERPT_MARKER};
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

#[derive(Clone, Copy, Debug)]
pub struct MinStepsRule {
    pub reason: RotationReason,
    pub accepts: fn(usize, usize) -> bool,
}

pub const DEFAULT_MIN_STEPS_TABLE: &[MinStepsRule] = &[
    MinStepsRule {
        reason: RotationReason::PeriodicStepInterval,
        accepts: |total, keep| total > keep,
    },
    MinStepsRule {
        reason: RotationReason::ContextThresholdExceeded,
        accepts: |total, _| total > 0,
    },
];

pub const DEFAULT_EXCERPT_LADDER: &[usize] = &[8192, 4096, 2048, 1024, 512, 256, 128];

/// Cold read-only policy controlling step split minimums, excerpt ladder, and error formatting.
#[derive(Clone, Copy, Debug)]
pub struct CheckpointRotatePolicy {
    pub min_steps_table: &'static [MinStepsRule],
    pub excerpt_ladder: &'static [usize],
    pub budget_policy: &'static StepBudgetPolicy,
    pub excerpt_marker: &'static str,
    pub no_compactable_steps_error: &'static str,
    pub summary_overflow_error_prefix: &'static str,
}

pub const DEFAULT_CHECKPOINT_ROTATE_POLICY: CheckpointRotatePolicy = CheckpointRotatePolicy {
    min_steps_table: DEFAULT_MIN_STEPS_TABLE,
    excerpt_ladder: DEFAULT_EXCERPT_LADDER,
    budget_policy: &DEFAULT_STEP_BUDGET_POLICY,
    excerpt_marker: DEFAULT_EXCERPT_MARKER,
    no_compactable_steps_error:
        "context.budget: window cannot fit request and no prior assistant steps exist to compact",
    summary_overflow_error_prefix: "context.budget: summary request exceeds hard limit",
};

/// Computes the exact split point inside `live` while preserving the last `keep` steps within `budget`.
pub fn plan_live_step_split<'a>(
    live: &'a [Message],
    keep: usize,
    reason: RotationReason,
    budget: &Budget,
    base_tokens: usize,
) -> Option<LiveStepSplit<'a>> {
    let starts = live
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Assistant);
    let total = starts.clone().count();
    select(DEFAULT_MIN_STEPS_TABLE, |row| {
        row.reason == reason && (row.accepts)(total, keep)
    })?;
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
// CheckpointRotateChip (moved in-place, boxed intermediate state):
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
    policy: &CheckpointRotatePolicy,
    mut input: CheckpointRotateInput,
) -> Result<Box<PartitionedLiveSteps>, String> {
    let split_budget = Budget::new_with_policy(
        policy.budget_policy,
        input.window_tokens,
        input.threshold_percent,
        &input.endpoint,
        &[],
    );
    let frozen_len = input.frozen_prefix_len.min(input.messages.len());
    let live_end = input.live_base_len.min(input.messages.len()).max(frozen_len);
    let live_slice = &input.messages[frozen_len..live_end];

    let starts = live_slice
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Assistant);
    let total = starts.clone().count();
    let split_admitted = select(policy.min_steps_table, |row| {
        row.reason == input.reason && (row.accepts)(total, input.keep_recent_steps)
    })
    .is_some();

    if !split_admitted {
        if input.reason == RotationReason::PeriodicStepInterval {
            return Ok(Box::new(PartitionedLiveSteps {
                summary_messages: input.messages,
                retained_tail: Vec::new(),
                frozen_prefix_len: frozen_len,
                retained_steps: 0,
                summarized_steps: 0,
                summary_budget: split_budget,
                compaction_instruction: input.compaction_instruction,
                skipped_periodic_noop: true,
            }));
        }
        return Err(policy.no_compactable_steps_error.to_string());
    }

    let mut boundary = live_slice.len();
    let mut retained_steps = 0;
    let mut tokens = input.base_tokens_for_split;
    let tool_cost = split_budget.tokens(&[]);
    for (start, _) in starts
        .rev()
        .take(input.keep_recent_steps.min(total - 1))
    {
        tokens = tokens.saturating_add(
            split_budget.tokens_with_prompt_and_policy(
                policy.budget_policy,
                &live_slice[start..boundary],
                None,
            ) - tool_cost,
        );
        if split_budget.decide_with_policy(policy.budget_policy, BudgetStage::Live, tokens)
            != BudgetAction::Send
        {
            break;
        }
        boundary = start;
        retained_steps += 1;
    }

    let summary_end = frozen_len + boundary;
    // Move tail in-place out of `input.messages` without cloning summary messages or retained tail.
    let mut tail_all = input.messages.split_off(summary_end);
    if live_end > summary_end {
        tail_all.truncate(live_end - summary_end);
    } else {
        tail_all.clear();
    }
    let mut rel_idx = 0usize;
    tail_all.retain(|m| {
        let abs_idx = summary_end + rel_idx;
        rel_idx += 1;
        m.role != Role::User || input.directed_positions.contains(&abs_idx)
    });

    Ok(Box::new(PartitionedLiveSteps {
        summary_messages: input.messages,
        retained_tail: tail_all,
        frozen_prefix_len: frozen_len,
        retained_steps,
        summarized_steps: total - retained_steps,
        summary_budget: split_budget,
        compaction_instruction: input.compaction_instruction,
        skipped_periodic_noop: false,
    }))
}

fn build_summary_request(
    _: &CheckpointRotatePolicy,
    mut partitioned: Box<PartitionedLiveSteps>,
) -> Result<Box<BuiltSummaryRequest>, String> {
    if partitioned.skipped_periodic_noop {
        return Ok(Box::new(BuiltSummaryRequest {
            summary_messages: partitioned.summary_messages,
            retained_tail: Vec::new(),
            frozen_prefix_len: partitioned.frozen_prefix_len,
            live_end: 0,
            retained_steps: 0,
            summarized_steps: 0,
            summary_budget: partitioned.summary_budget,
            skipped_periodic_noop: true,
        }));
    }
    let live_end = partitioned.summary_messages.len();
    partitioned
        .summary_messages
        .push(Message::text(Role::User, partitioned.compaction_instruction));
    Ok(Box::new(BuiltSummaryRequest {
        summary_messages: partitioned.summary_messages,
        retained_tail: partitioned.retained_tail,
        frozen_prefix_len: partitioned.frozen_prefix_len,
        live_end,
        retained_steps: partitioned.retained_steps,
        summarized_steps: partitioned.summarized_steps,
        summary_budget: partitioned.summary_budget,
        skipped_periodic_noop: false,
    }))
}

fn trim_oversized_summary_request(
    policy: &CheckpointRotatePolicy,
    mut built: Box<BuiltSummaryRequest>,
) -> Result<CheckpointRotatePlan, String> {
    if built.skipped_periodic_noop {
        return Ok(CheckpointRotatePlan {
            proceed_as_normal_step: true,
            summary_messages: built.summary_messages,
            retained_tail: Vec::new(),
            retained_steps: 0,
            summarized_steps: 0,
        });
    }
    if built.summary_budget.tokens_with_prompt_and_policy(
        policy.budget_policy,
        &built.summary_messages,
        None,
    ) > built.summary_budget.limit
    {
        for &cap in policy.excerpt_ladder {
            if built.summary_budget.tokens_with_prompt_and_policy(
                policy.budget_policy,
                &built.summary_messages,
                None,
            ) <= built.summary_budget.limit
            {
                break;
            }
            if built.frozen_prefix_len <= built.live_end {
                excerpt_messages_with_marker(
                    &mut built.summary_messages[built.frozen_prefix_len..built.live_end],
                    cap,
                    policy.excerpt_marker,
                );
            }
        }
        let final_cost = built.summary_budget.tokens_with_prompt_and_policy(
            policy.budget_policy,
            &built.summary_messages,
            None,
        );
        if final_cost > built.summary_budget.limit {
            return Err(format!(
                "{}: estimated {} tokens exceeds hard limit {}",
                policy.summary_overflow_error_prefix, final_cost, built.summary_budget.limit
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

/// Compile-time wired chip for zero-clone in-place checkpoint rotation and safe excerpting.
#[compile_chips(typed)]
pub fn checkpoint_rotate_chip(
) -> impl CompositeChip<CheckpointRotatePolicy, CheckpointRotateInput, CheckpointRotatePlan> {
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
