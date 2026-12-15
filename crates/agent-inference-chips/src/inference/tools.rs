//! Table-driven tool batch execution planning, head-tail result reduction, runaway-spin detection, and 1:1 pairing chips.

use crate::context::pairing::{
    prune_tool_result_with_policy, ToolPrunePolicy, DEFAULT_TOOL_PRUNE_POLICY,
};
use crate::ports::{Message, Role, ToolCall, ToolResult};
use crate::table_util::select_strict;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedToolBatchPlan {
    pub mode: ToolBatchExecutionMode,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolBatchModeRule {
    pub has_authorized: Option<bool>,
    pub multiple_calls: Option<bool>,
    pub all_readonly: Option<bool>,
    pub mode: ToolBatchExecutionMode,
}

pub const TOOL_BATCH_MODE_TABLE: &[ToolBatchModeRule] = &[
    ToolBatchModeRule {
        has_authorized: Some(false),
        multiple_calls: None,
        all_readonly: None,
        mode: ToolBatchExecutionMode::AllDenied,
    },
    ToolBatchModeRule {
        has_authorized: Some(true),
        multiple_calls: Some(true),
        all_readonly: Some(true),
        mode: ToolBatchExecutionMode::ParallelReadonly,
    },
    ToolBatchModeRule {
        has_authorized: Some(true),
        multiple_calls: Some(false),
        all_readonly: None,
        mode: ToolBatchExecutionMode::Sequential,
    },
    ToolBatchModeRule {
        has_authorized: Some(true),
        multiple_calls: Some(true),
        all_readonly: Some(false),
        mode: ToolBatchExecutionMode::Sequential,
    },
];

/// Table-driven batch planner replacing the retired `tool_batch_plan_chip` micro-wrapper.
pub fn plan_tool_batch(candidates: Vec<ToolBatchCandidate>) -> Result<AdmittedToolBatchPlan, String> {
    let mut authorized_calls = Vec::with_capacity(candidates.len());
    let mut denied_results = Vec::new();
    let mut all_readonly = true;

    for item in candidates {
        if item.allowed {
            all_readonly &= item.readonly;
            authorized_calls.push((item.index, item.call));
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

    let has_authorized = !authorized_calls.is_empty();
    let multiple_calls = authorized_calls.len() > 1;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = select_strict(TOOL_BATCH_MODE_TABLE, |r| {
        m(r.has_authorized, has_authorized)
            && m(r.multiple_calls, multiple_calls)
            && m(r.all_readonly, all_readonly)
    })
    .map_err(|e| format!("TOOL_BATCH_MODE_TABLE: {e}"))?;

    Ok(AdmittedToolBatchPlan {
        mode: rule.mode,
        authorized_calls,
        denied_results,
    })
}

// ---------------------------------------------------------------------------
// ToolResultReduceChip:
// TruncateOutputsAndTrackStreak -> DetectRunawaySpin -> BuildPairedToolMessages
// ---------------------------------------------------------------------------

/// Cold read-only policy configuring head-tail truncation and consecutive failure spin breaker.
#[derive(Debug, Clone, Copy)]
pub struct ToolReducePolicy {
    pub prune_policy: &'static ToolPrunePolicy,
    pub default_max_model_chars: usize,
    pub default_spin_failure_threshold: u8,
    pub spin_error_prefix: &'static str,
}

pub const DEFAULT_TOOL_REDUCE_POLICY: ToolReducePolicy = ToolReducePolicy {
    prune_policy: &DEFAULT_TOOL_PRUNE_POLICY,
    default_max_model_chars: 24_000,
    default_spin_failure_threshold: 4,
    spin_error_prefix: "runaway spin breaker tripped",
};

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
    pub max_model_chars: Option<usize>,
    pub spin_failure_threshold: Option<u8>,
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
    policy: &ToolReducePolicy,
    mut input: ToolResultReduceInput,
) -> Result<TruncatedToolOutputs, String> {
    input.results.sort_by_key(|item| item.index);
    let max_chars = input
        .max_model_chars
        .filter(|&n| n > 0)
        .unwrap_or(policy.default_max_model_chars);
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
        item.result.output = prune_tool_result_with_policy(
            policy.prune_policy,
            &item.result.name,
            item.result.ok,
            item.duration_ms,
            &item.result.output,
            max_chars,
            item.spill_path.as_deref(),
        );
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
        spin_failure_threshold: input
            .spin_failure_threshold
            .unwrap_or(policy.default_spin_failure_threshold),
    })
}

fn detect_runaway_spin(
    policy: &ToolReducePolicy,
    truncated: TruncatedToolOutputs,
) -> Result<CheckedToolSpin, String> {
    let runaway_spin_reason = if truncated.spin_failure_threshold > 0
        && truncated.consecutive_failures >= truncated.spin_failure_threshold
    {
        truncated.last_failed_tool.as_ref().map(|tool| {
            format!(
                "{}: tool `{tool}` failed {} consecutive times",
                policy.spin_error_prefix, truncated.consecutive_failures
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
    _: &ToolReducePolicy,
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
) -> impl CompositeChip<ToolReducePolicy, ToolResultReduceInput, ReducedToolBatch> {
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
