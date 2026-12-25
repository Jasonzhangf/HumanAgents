//! Native zero-copy Rust port of `inference-budget-chip@0.1.0` (`appsdk` rev `98423b0`).
//! Zero host imports, zero I/O, pure native Rust. Table-driven via `appsdk_table_engine`.

use super::budget::{
    BudgetAction, BudgetEvalInputRef, BudgetMessageRef, BudgetPolicyTable, BudgetStepPlan,
    BudgetToolSchemaRef, PlanAction, RotationReason, TokenCursor,
};
use appsdk_table_engine::find_rule;
use ha_types::{MessageRole, ModelMessage, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Write};

pub const ERR_INVALID_TABLE: i64 = -2;
pub const ERR_INVALID_INPUT: i64 = -3;
pub const ERR_RULE_REFUSED: i64 = -5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RotationDecision {
    NormalStep,
    SummaryCheckpoint(RotationReason),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct BudgetToolCallOwned {
    call_id: String,
    name: String,
    #[serde(default)]
    arguments: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct BudgetMessageOwned {
    role: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    image_count: usize,
    #[serde(default)]
    tool_calls: Vec<BudgetToolCallOwned>,
    #[serde(default)]
    tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct BudgetToolSchemaOwned {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    parameters: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct BudgetEvalInputOwned {
    stage: super::budget::BudgetStage,
    #[serde(default)]
    cursor: TokenCursor,
    #[serde(default)]
    force_rescan: bool,
    #[serde(default)]
    frozen_len: usize,
    #[serde(default)]
    steps_since_checkpoint: usize,
    #[serde(default)]
    new_fold_boundary: usize,
    #[serde(default)]
    tools_tokens: Option<usize>,
    #[serde(default)]
    tools: Vec<BudgetToolSchemaOwned>,
    #[serde(default)]
    messages: Vec<BudgetMessageOwned>,
    #[serde(default)]
    transient_prompt: Option<BudgetMessageOwned>,
}

#[derive(Default)]
struct TokenCountingWriter {
    ascii_bytes: usize,
    non_ascii_bytes: usize,
}

impl TokenCountingWriter {
    fn tokens(&self) -> usize {
        self.ascii_bytes.div_ceil(4) + self.non_ascii_bytes.div_ceil(2)
    }
}

impl Write for TokenCountingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let ascii = buf.iter().filter(|b| b.is_ascii()).count();
        self.ascii_bytes = self.ascii_bytes.saturating_add(ascii);
        self.non_ascii_bytes = self
            .non_ascii_bytes
            .saturating_add(buf.len().saturating_sub(ascii));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn estimate_text_tokens(text: &str) -> usize {
    let ascii = text.bytes().filter(|b| b.is_ascii()).count();
    let non_ascii = text.len().saturating_sub(ascii);
    ascii.div_ceil(4).saturating_add(non_ascii.div_ceil(2))
}

fn estimate_message_ref_tokens(msg: &BudgetMessageRef<'_>, policy: &BudgetPolicyTable) -> usize {
    let calls = if msg.tool_calls.is_empty() {
        0
    } else {
        let mut w = TokenCountingWriter::default();
        let _ = serde_json::to_writer(&mut w, &msg.tool_calls);
        w.tokens()
            .saturating_add(msg.tool_calls.len().saturating_mul(policy.per_message_overhead))
    };
    policy
        .per_message_overhead
        .saturating_add(estimate_text_tokens(msg.content))
        .saturating_add(calls)
        .saturating_add(msg.tool_call_id.map_or(0, estimate_text_tokens))
        .saturating_add(msg.image_count.saturating_mul(policy.image_tokens))
}

fn estimate_model_message_tokens(
    msg: &ModelMessage,
    per_message_overhead: usize,
    image_tokens: usize,
) -> usize {
    let calls = if msg.tool_calls.is_empty() {
        0
    } else {
        let mut w = TokenCountingWriter::default();
        let _ = serde_json::to_writer(&mut w, &msg.tool_calls);
        w.tokens()
            .saturating_add(msg.tool_calls.len().saturating_mul(per_message_overhead))
    };
    per_message_overhead
        .saturating_add(estimate_text_tokens(&msg.content))
        .saturating_add(calls)
        .saturating_add(msg.tool_call_id.as_deref().map_or(0, estimate_text_tokens))
        .saturating_add(msg.images.len().saturating_mul(image_tokens))
}

fn estimate_tools_ref_tokens(tools: &[BudgetToolSchemaRef<'_>]) -> usize {
    if tools.is_empty() {
        return 1;
    }
    let mut w = TokenCountingWriter::default();
    let _ = serde_json::to_writer(&mut w, tools);
    w.tokens()
}

pub(crate) fn estimate_tools_tokens_direct(tools: &[ToolDefinition]) -> usize {
    if tools.is_empty() {
        return 0;
    }
    let mut w = TokenCountingWriter::default();
    let refs: Vec<BudgetToolSchemaRef<'_>> = tools
        .iter()
        .map(|t| BudgetToolSchemaRef {
            name: &t.name,
            description: &t.description,
            parameters: &t.parameters,
        })
        .collect();
    let _ = serde_json::to_writer(&mut w, &refs);
    w.tokens()
}

pub(crate) fn estimate_messages_tokens_direct(
    tools_tokens: usize,
    messages: &[ModelMessage],
    prompt: Option<&ModelMessage>,
) -> usize {
    const PER_MSG_OVERHEAD: usize = 16;
    const IMAGE_TOKENS: usize = 2048;
    if messages.is_empty() && prompt.is_none() {
        return tools_tokens;
    }
    let mut total = tools_tokens;
    for msg in messages {
        total = total.saturating_add(estimate_model_message_tokens(
            msg,
            PER_MSG_OVERHEAD,
            IMAGE_TOKENS,
        ));
    }
    if let Some(p) = prompt {
        total = total.saturating_add(estimate_model_message_tokens(
            p,
            PER_MSG_OVERHEAD,
            IMAGE_TOKENS,
        ));
    }
    total
}

struct BudgetAdmissionRule {
    stage: super::budget::BudgetStage,
    guard: fn(tokens: usize, trigger: usize, limit: usize) -> bool,
    action: BudgetAction,
}

// @table:decisions object=ContextBudget module=inference_budget_chip kind=admission
const BUDGET_ADMISSION_TABLE: &[BudgetAdmissionRule] = &[
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Live,
        guard: |n, trigger, _| n < trigger,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Live,
        guard: |n, trigger, _| n >= trigger,
        action: BudgetAction::Fold,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Folded,
        guard: |n, trigger, _| n < trigger,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Folded,
        guard: |n, trigger, _| n >= trigger,
        action: BudgetAction::RotateCheckpoint,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Auxiliary,
        guard: |n, _, limit| n <= limit,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Auxiliary,
        guard: |n, _, limit| n > limit,
        action: BudgetAction::Reject,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Final,
        guard: |n, trigger, _| n < trigger,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: super::budget::BudgetStage::Final,
        guard: |n, trigger, _| n >= trigger,
        action: BudgetAction::Reject,
    },
];

struct RotationRule {
    matches: fn(action: BudgetAction, steps: usize, interval: usize) -> bool,
    decision: RotationDecision,
}

// @table:decisions object=CheckpointRotation module=inference_budget_chip kind=rotation
const ROTATION_RULES: &[RotationRule] = &[
    RotationRule {
        matches: |action, _, _| action == BudgetAction::RotateCheckpoint,
        decision: RotationDecision::SummaryCheckpoint(RotationReason::ContextThresholdExceeded),
    },
    RotationRule {
        matches: |action, steps, interval| {
            action == BudgetAction::Send && interval > 0 && steps >= interval
        },
        decision: RotationDecision::SummaryCheckpoint(RotationReason::PeriodicStepInterval),
    },
    RotationRule {
        matches: |action, steps, interval| {
            action != BudgetAction::RotateCheckpoint
                && !(action == BudgetAction::Send && interval > 0 && steps >= interval)
        },
        decision: RotationDecision::NormalStep,
    },
];

// @table:decisions object=CheckpointRotation module=inference_budget_chip kind=min_steps
const ROTATION_MIN_STEPS_TABLE: &[(RotationReason, fn(usize, usize) -> bool)] = &[
    (RotationReason::PeriodicStepInterval, |total, keep| total > keep),
    (RotationReason::ContextThresholdExceeded, |total, _| total > 0),
];

pub(crate) fn compute_bounds(policy: &BudgetPolicyTable) -> Result<(usize, usize), i64> {
    if policy.window_tokens == 0 || !(1..=100).contains(&policy.threshold_percent) {
        return Err(ERR_INVALID_TABLE);
    }
    let limit = policy.window_tokens.saturating_sub(
        policy
            .output_reserve_tokens
            .saturating_add(policy.thinking_reserve_tokens),
    );
    let pct = policy.threshold_percent.clamp(1, 100);
    let trigger = (policy.window_tokens.saturating_mul(pct) / 100).min(limit);
    Ok((trigger, limit))
}

fn format_reject_message(policy: &BudgetPolicyTable, detail: String) -> String {
    match policy
        .reject_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(prefix) => format!("{prefix}: {detail}"),
        None => detail,
    }
}

fn plan_live_retain_from_idx(
    policy: &BudgetPolicyTable,
    input: &BudgetEvalInputRef<'_>,
    reason: RotationReason,
    base_tokens: usize,
    trigger: usize,
    limit: usize,
) -> Option<usize> {
    let frozen_end = input.frozen_len.min(input.messages.len());
    let live = &input.messages[frozen_end..];
    let starts = live
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role.eq_ignore_ascii_case("assistant"));
    let total = starts.clone().count();

    let min_rule = find_rule(ROTATION_MIN_STEPS_TABLE, |(r, admits)| {
        *r == reason && admits(total, policy.keep_recent_steps)
    })
    .ok()
    .flatten();
    min_rule?;

    let mut boundary = live.len();
    let mut tokens = base_tokens;
    for (start, _) in starts
        .rev()
        .take(policy.keep_recent_steps.min(total.saturating_sub(1)))
    {
        let step_cost: usize = live[start..boundary].iter().fold(0usize, |acc, m| {
            acc.saturating_add(estimate_message_ref_tokens(m, policy))
        });
        tokens = tokens.saturating_add(step_cost);
        let adm = find_rule(BUDGET_ADMISSION_TABLE, |r| {
            r.stage == super::budget::BudgetStage::Live && (r.guard)(tokens, trigger, limit)
        })
        .ok()
        .flatten()?;
        if adm.action != BudgetAction::Send {
            break;
        }
        boundary = start;
    }

    Some(frozen_end + boundary)
}

pub(crate) fn evaluate_budget_ref(
    policy: &BudgetPolicyTable,
    input: &BudgetEvalInputRef<'_>,
) -> Result<BudgetStepPlan, i64> {
    let (trigger, limit) = compute_bounds(policy)?;
    let tools_cost = input
        .tools_tokens
        .unwrap_or_else(|| estimate_tools_ref_tokens(&input.tools));
    let transient_cost = input
        .transient_prompt
        .as_ref()
        .map_or(0, |m| estimate_message_ref_tokens(m, policy));

    let frozen_end = input.frozen_len.min(input.messages.len());
    let need_full = input.force_rescan
        || input.cursor.scanned_len > input.messages.len()
        || (input.cursor.scanned_len == 0 && input.cursor.running_tokens > 0);

    let (start_idx, mut running_tokens) = if need_full {
        (0usize, 0usize)
    } else {
        (input.cursor.scanned_len, input.cursor.running_tokens)
    };
    for msg in &input.messages[start_idx..] {
        running_tokens = running_tokens.saturating_add(estimate_message_ref_tokens(msg, policy));
    }

    let (frozen_tokens, frozen_scanned_len) =
        if need_full || input.cursor.frozen_scanned_len != frozen_end {
            let sum: usize = input.messages[..frozen_end].iter().fold(0usize, |acc, m| {
                acc.saturating_add(estimate_message_ref_tokens(m, policy))
            });
            (sum, frozen_end)
        } else {
            (input.cursor.frozen_tokens, input.cursor.frozen_scanned_len)
        };

    let next_cursor = TokenCursor {
        scanned_len: input.messages.len(),
        running_tokens,
        frozen_tokens,
        frozen_scanned_len,
    };
    let estimated_tokens = tools_cost
        .saturating_add(running_tokens)
        .saturating_add(transient_cost);
    let base_tokens = tools_cost
        .saturating_add(frozen_tokens)
        .saturating_add(transient_cost);

    let admission = find_rule(BUDGET_ADMISSION_TABLE, |r| {
        r.stage == input.stage && (r.guard)(estimated_tokens, trigger, limit)
    })
    .map_err(|_| ERR_INVALID_TABLE)?
    .ok_or(ERR_RULE_REFUSED)?;

    let rotation = find_rule(ROTATION_RULES, |r| {
        (r.matches)(
            admission.action,
            input.steps_since_checkpoint,
            policy.rotation_interval_steps,
        )
    })
    .map_err(|_| ERR_INVALID_TABLE)?
    .ok_or(ERR_RULE_REFUSED)?;

    if admission.action == BudgetAction::Reject {
        if policy.fail_closed_on_reject {
            return Err(ERR_RULE_REFUSED);
        }
        return Ok(BudgetStepPlan {
            action: PlanAction::Reject,
            estimated_tokens,
            trigger,
            limit,
            next_cursor,
            new_boundary: None,
            retain_from_idx: None,
            reason: None,
            reject_code: Some(policy.reject_code.clone()),
            message: Some(format_reject_message(
                policy,
                format!(
                    "estimated input tokens {estimated_tokens} exceed threshold {trigger} (limit {limit})"
                ),
            )),
        });
    }

    if let RotationDecision::SummaryCheckpoint(reason) = rotation.decision {
        match plan_live_retain_from_idx(policy, input, reason, base_tokens, trigger, limit) {
            Some(retain_from_idx) => {
                return Ok(BudgetStepPlan {
                    action: PlanAction::RotateCheckpoint,
                    estimated_tokens,
                    trigger,
                    limit,
                    next_cursor,
                    new_boundary: None,
                    retain_from_idx: Some(retain_from_idx),
                    reason: Some(reason),
                    reject_code: None,
                    message: None,
                });
            }
            None if reason == RotationReason::ContextThresholdExceeded => {
                if policy.fail_closed_on_reject {
                    return Err(ERR_RULE_REFUSED);
                }
                return Ok(BudgetStepPlan {
                    action: PlanAction::Reject,
                    estimated_tokens,
                    trigger,
                    limit,
                    next_cursor,
                    new_boundary: None,
                    retain_from_idx: None,
                    reason: Some(reason),
                    reject_code: Some(policy.reject_code.clone()),
                    message: Some(format_reject_message(
                        policy,
                        format!(
                            "estimated input tokens {estimated_tokens} exceed threshold {trigger} with no rotatable steps"
                        ),
                    )),
                });
            }
            None => {}
        }
    }

    if admission.action == BudgetAction::Fold {
        return Ok(BudgetStepPlan {
            action: PlanAction::FoldHistory,
            estimated_tokens,
            trigger,
            limit,
            next_cursor,
            new_boundary: Some(input.new_fold_boundary),
            retain_from_idx: None,
            reason: None,
            reject_code: None,
            message: None,
        });
    }

    Ok(BudgetStepPlan {
        action: PlanAction::Send,
        estimated_tokens,
        trigger,
        limit,
        next_cursor,
        new_boundary: None,
        retain_from_idx: None,
        reason: None,
        reject_code: None,
        message: None,
    })
}

fn owned_role_str(role: &str) -> &'static str {
    if role.eq_ignore_ascii_case("system") {
        "system"
    } else if role.eq_ignore_ascii_case("assistant") {
        "assistant"
    } else if role.eq_ignore_ascii_case("tool") {
        "tool"
    } else {
        "user"
    }
}

pub(crate) fn eval_bytes(table: &[u8], input: &[u8], out: &mut [u8]) -> i64 {
    if table.is_empty() {
        return ERR_INVALID_TABLE;
    }
    if input.is_empty() {
        return ERR_INVALID_INPUT;
    }
    let Ok(policy) = serde_json::from_slice::<BudgetPolicyTable>(table) else {
        return ERR_INVALID_TABLE;
    };
    let Ok(req) = serde_json::from_slice::<BudgetEvalInputOwned>(input) else {
        return ERR_INVALID_INPUT;
    };
    let tools_ref: Vec<BudgetToolSchemaRef<'_>> = req
        .tools
        .iter()
        .map(|t| BudgetToolSchemaRef {
            name: &t.name,
            description: &t.description,
            parameters: &t.parameters,
        })
        .collect();
    let messages_ref: Vec<BudgetMessageRef<'_>> = req
        .messages
        .iter()
        .map(|m| BudgetMessageRef {
            role: owned_role_str(&m.role),
            content: &m.content,
            image_count: m.image_count,
            tool_calls: m
                .tool_calls
                .iter()
                .map(|tc| super::budget::BudgetToolCallRef {
                    call_id: &tc.call_id,
                    name: &tc.name,
                    arguments: &tc.arguments,
                })
                .collect(),
            tool_call_id: m.tool_call_id.as_deref(),
        })
        .collect();
    let transient_ref = req.transient_prompt.as_ref().map(|m| BudgetMessageRef {
        role: owned_role_str(&m.role),
        content: &m.content,
        image_count: m.image_count,
        tool_calls: m
            .tool_calls
            .iter()
            .map(|tc| super::budget::BudgetToolCallRef {
                call_id: &tc.call_id,
                name: &tc.name,
                arguments: &tc.arguments,
            })
            .collect(),
        tool_call_id: m.tool_call_id.as_deref(),
    });
    let input_ref = BudgetEvalInputRef {
        stage: req.stage,
        cursor: req.cursor,
        force_rescan: req.force_rescan,
        frozen_len: req.frozen_len,
        steps_since_checkpoint: req.steps_since_checkpoint,
        new_fold_boundary: req.new_fold_boundary,
        tools_tokens: req.tools_tokens,
        tools: tools_ref,
        messages: messages_ref,
        transient_prompt: transient_ref,
    };
    let plan = match evaluate_budget_ref(&policy, &input_ref) {
        Ok(p) => p,
        Err(code) => return code,
    };
    super::runtime::encode_json_fail_closed(&plan, out)
}

pub(crate) fn role_str(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}
