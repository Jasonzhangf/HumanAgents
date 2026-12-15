//! Tool batch execution planning, head-tail result reduction, runaway-spin detection, and 1:1 pairing chips.

use crate::context::pairing::prune_tool_result_head_tail;
use crate::ports::{Message, Role, ToolCall, ToolResult};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolBatchExecutionMode {
    AllDenied,
    ParallelReadonly,
    Sequential,
}

#[derive(Debug, Clone)]
pub struct ToolBatchCandidate {
    pub index: usize,
    pub call: ToolCall,
    pub allowed: bool,
    pub readonly: bool,
    pub denial_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ToolBatchPlanInput {
    pub candidates: Vec<ToolBatchCandidate>,
}

#[derive(Debug, Clone)]
pub struct PartitionedToolCalls {
    pub authorized_calls: Vec<(usize, ToolCall, bool)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedToolBatchPlan {
    pub mode: ToolBatchExecutionMode,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

fn partition_authorized_calls(
    _: &(),
    input: ToolBatchPlanInput,
) -> Result<PartitionedToolCalls, String> {
    let mut authorized_calls = Vec::new();
    let mut denied_results = Vec::new();
    for item in input.candidates {
        if item.allowed {
            authorized_calls.push((item.index, item.call, item.readonly));
        } else {
            let err_msg = item
                .denial_message
                .unwrap_or_else(|| format!("Tool `{}` denied by host policy", item.call.name));
            denied_results.push((
                item.index,
                ToolResult {
                    call_id: item.call.call_id,
                    name: item.call.name,
                    ok: false,
                    output: err_msg,
                },
            ));
        }
    }
    Ok(PartitionedToolCalls {
        authorized_calls,
        denied_results,
    })
}

fn decide_batch_execution_mode(
    _: &(),
    partitioned: PartitionedToolCalls,
) -> Result<AdmittedToolBatchPlan, String> {
    let mode = if partitioned.authorized_calls.is_empty() {
        ToolBatchExecutionMode::AllDenied
    } else if partitioned.authorized_calls.len() > 1
        && partitioned.authorized_calls.iter().all(|(_, _, ro)| *ro)
    {
        ToolBatchExecutionMode::ParallelReadonly
    } else {
        ToolBatchExecutionMode::Sequential
    };
    let authorized_calls = partitioned
        .authorized_calls
        .into_iter()
        .map(|(idx, call, _)| (idx, call))
        .collect();
    Ok(AdmittedToolBatchPlan {
        mode,
        authorized_calls,
        denied_results: partitioned.denied_results,
    })
}

/// Compile-time wired chip for authorizing & scheduling tool batches (parallel readonly vs sequential vs all denied).
#[compile_chips(typed)]
pub fn tool_batch_plan_chip() -> impl CompositeChip<(), ToolBatchPlanInput, AdmittedToolBatchPlan> {
    StaticChain::bind_chips(
        "ToolBatchPlan",
        "tool_batch_plan_input",
        "admitted_tool_batch_plan",
        [
            Chip::new(
                "PartitionAuthorizedCalls",
                "tool_batch_plan_input",
                "partitioned_tool_calls",
                Effect::Pure,
                partition_authorized_calls,
            ),
            Chip::new(
                "DecideBatchExecutionMode",
                "partitioned_tool_calls",
                "admitted_tool_batch_plan",
                Effect::Pure,
                decide_batch_execution_mode,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// ToolResultReduceChip:
// TruncateOutputsAndTrackStreak -> DetectRunawaySpin -> BuildPairedToolMessages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ExecutedToolItem {
    pub index: usize,
    pub call: ToolCall,
    pub result: ToolResult,
    pub duration_ms: u128,
    pub spill_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ToolResultReduceInput {
    pub results: Vec<ExecutedToolItem>,
    pub prev_failed_tool: Option<String>,
    pub prev_consecutive_failures: u8,
    pub max_model_chars: usize,
    pub spin_failure_threshold: u8,
}

#[derive(Debug, Clone)]
pub struct TruncatedToolOutputs {
    pub items: Vec<(usize, ToolResult, String)>,
    pub last_failed_tool: Option<String>,
    pub consecutive_failures: u8,
    pub spin_failure_threshold: u8,
}

#[derive(Debug, Clone)]
pub struct CheckedToolSpin {
    pub items: Vec<(usize, ToolResult, String)>,
    pub last_failed_tool: Option<String>,
    pub consecutive_failures: u8,
    pub runaway_spin_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReducedToolBatch {
    pub paired_messages: Vec<Message>,
    pub trace_labels: Vec<String>,
    pub last_failed_tool: Option<String>,
    pub consecutive_failures: u8,
    pub runaway_spin_reason: Option<String>,
}

fn truncate_outputs_and_track_streak(
    _: &(),
    mut input: ToolResultReduceInput,
) -> Result<TruncatedToolOutputs, String> {
    input.results.sort_by_key(|item| item.index);
    let max_chars = if input.max_model_chars == 0 {
        24_000
    } else {
        input.max_model_chars
    };
    let mut last_failed_tool = input.prev_failed_tool;
    let mut streak = input.prev_consecutive_failures;
    let mut out = Vec::with_capacity(input.results.len());
    let mut seen_call_ids = BTreeSet::new();

    for mut item in input.results {
        if !seen_call_ids.insert(item.result.call_id.clone()) {
            continue;
        }
        let track_key = if item.call.name.trim().is_empty() {
            item.result.name.clone()
        } else {
            item.call.name.clone()
        };
        if item.result.ok {
            last_failed_tool = None;
            streak = 0;
        } else if last_failed_tool.as_deref() == Some(track_key.as_str()) {
            streak = streak.saturating_add(1);
        } else {
            last_failed_tool = Some(track_key);
            streak = 1;
        }
        let formatted = prune_tool_result_head_tail(
            &item.result.name,
            item.result.ok,
            item.duration_ms,
            &item.result.output,
            max_chars,
            item.spill_path.as_deref(),
        );
        item.result.output = formatted;
        let label = format!(
            "{}({})",
            item.result.name,
            if item.result.ok { "ok" } else { "failed" }
        );
        out.push((item.index, item.result, label));
    }

    Ok(TruncatedToolOutputs {
        items: out,
        last_failed_tool,
        consecutive_failures: streak,
        spin_failure_threshold: input.spin_failure_threshold,
    })
}

fn detect_runaway_spin(_: &(), truncated: TruncatedToolOutputs) -> Result<CheckedToolSpin, String> {
    let runaway_spin_reason = if truncated.spin_failure_threshold > 0
        && truncated.consecutive_failures >= truncated.spin_failure_threshold
    {
        truncated.last_failed_tool.as_ref().map(|tool| {
            format!(
                "tool `{tool}` failed {} consecutive times; runaway spin breaker tripped",
                truncated.consecutive_failures
            )
        })
    } else {
        None
    };
    Ok(CheckedToolSpin {
        items: truncated.items,
        last_failed_tool: truncated.last_failed_tool,
        consecutive_failures: truncated.consecutive_failures,
        runaway_spin_reason,
    })
}

fn build_paired_tool_messages(
    _: &(),
    checked: CheckedToolSpin,
) -> Result<ReducedToolBatch, String> {
    let mut paired_messages = Vec::with_capacity(checked.items.len());
    let mut trace_labels = Vec::with_capacity(checked.items.len());
    for (_, res, label) in checked.items {
        trace_labels.push(label);
        paired_messages.push(Message {
            role: Role::Tool,
            content: res.output,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(res.call_id),
        });
    }
    Ok(ReducedToolBatch {
        paired_messages,
        trace_labels,
        last_failed_tool: checked.last_failed_tool,
        consecutive_failures: checked.consecutive_failures,
        runaway_spin_reason: checked.runaway_spin_reason,
    })
}

/// Compile-time wired chip reducing raw tool results into pruned, spin-checked, 1:1 paired `Role::Tool` messages.
#[compile_chips(typed)]
pub fn tool_result_reduce_chip(
) -> impl CompositeChip<(), ToolResultReduceInput, ReducedToolBatch> {
    StaticChain::bind_chips(
        "ToolResultReduce",
        "tool_result_reduce_input",
        "reduced_tool_batch",
        [
            Chip::new(
                "TruncateOutputsAndTrackStreak",
                "tool_result_reduce_input",
                "truncated_tool_outputs",
                Effect::Pure,
                truncate_outputs_and_track_streak,
            ),
            Chip::new(
                "DetectRunawaySpin",
                "truncated_tool_outputs",
                "checked_tool_spin",
                Effect::Pure,
                detect_runaway_spin,
            ),
            Chip::new(
                "BuildPairedToolMessages",
                "checked_tool_spin",
                "reduced_tool_batch",
                Effect::Pure,
                build_paired_tool_messages,
            ),
        ],
    )
}
