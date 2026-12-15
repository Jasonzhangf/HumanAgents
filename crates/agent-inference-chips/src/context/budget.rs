//! Token estimation, budget admission tables, and `step_budget_gate_chip`.

use crate::ports::{EndpointSpec, Message, Protocol, StepError, ToolSchema};
use crate::table_util::{ordered, select};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BudgetStage {
    Live,
    Folded,
    Auxiliary,
    Final,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BudgetAction {
    Send,
    Fold,
    RotateCheckpoint,
    Reject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RotationReason {
    ContextThresholdExceeded,
    PeriodicStepInterval,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RotationDecision {
    NormalStep,
    SummaryCheckpoint(RotationReason),
}

const ADMISSION: &[(BudgetStage, fn(&Budget, usize) -> bool, BudgetAction)] = &[
    (BudgetStage::Live, |b, n| n < b.trigger, BudgetAction::Send),
    (BudgetStage::Live, |b, n| n >= b.trigger, BudgetAction::Fold),
    (BudgetStage::Folded, |b, n| n < b.trigger, BudgetAction::Send),
    (
        BudgetStage::Folded,
        |b, n| n >= b.trigger,
        BudgetAction::RotateCheckpoint,
    ),
    (
        BudgetStage::Auxiliary,
        |b, n| n <= b.limit,
        BudgetAction::Send,
    ),
    (
        BudgetStage::Auxiliary,
        |b, n| n > b.limit,
        BudgetAction::Reject,
    ),
    (
        BudgetStage::Final,
        |b, n| n < b.trigger,
        BudgetAction::Send,
    ),
    (
        BudgetStage::Final,
        |b, n| n >= b.trigger,
        BudgetAction::Reject,
    ),
];

struct RotationRule {
    on_threshold: fn(BudgetAction) -> bool,
    on_interval: fn(usize, usize) -> bool,
    decision: RotationDecision,
}

const ROTATION_RULES: &[RotationRule] = &[
    RotationRule {
        on_threshold: |a| a == BudgetAction::RotateCheckpoint,
        on_interval: |_, _| true,
        decision: RotationDecision::SummaryCheckpoint(RotationReason::ContextThresholdExceeded),
    },
    RotationRule {
        on_threshold: |_| true,
        on_interval: |steps, interval| interval > 0 && steps >= interval,
        decision: RotationDecision::SummaryCheckpoint(RotationReason::PeriodicStepInterval),
    },
    RotationRule {
        on_threshold: |_| true,
        on_interval: |_, _| true,
        decision: RotationDecision::NormalStep,
    },
];

pub fn decide_checkpoint_rotation(
    budget_action: BudgetAction,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> RotationDecision {
    ordered(ROTATION_RULES, |r| {
        (r.on_threshold)(budget_action) && (r.on_interval)(steps_since_checkpoint, interval_steps)
    })
    .expect("checkpoint rotation rules cover all states")
    .decision
}

/// Estimates token count from ASCII + multi-byte UTF-8 spans.
pub fn estimate_tokens(text: &str) -> usize {
    let ascii_bytes = text.bytes().filter(|b| b.is_ascii()).count();
    let non_ascii_bytes = text.len().saturating_sub(ascii_bytes);
    ascii_bytes.div_ceil(4) + non_ascii_bytes.div_ceil(2)
}

pub fn estimate_tool_tokens(tools: &[ToolSchema]) -> usize {
    estimate_tokens(&serde_json::to_string(tools).expect("serializable tool schemas"))
}

pub fn map_anthropic_thinking_budget(model: &str, effort: &str) -> Option<u64> {
    if !model.trim().to_ascii_lowercase().contains("claude") {
        return None;
    }
    match effort.trim().to_ascii_lowercase().as_str() {
        "low" => Some(2_048),
        "medium" => Some(8_192),
        "high" => Some(16_384),
        "xhigh" => Some(32_768),
        "max" => Some(65_536),
        _ => None,
    }
}

pub fn map_responses_reasoning_effort(
    protocol: Protocol,
    model: &str,
    effort: &str,
) -> Option<&'static str> {
    let norm = match effort.trim().to_ascii_lowercase().as_str() {
        "minimal" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        "off" | "none" => Some("off"),
        _ => None,
    }?;
    if norm == "off" {
        return None;
    }
    let lower = model.trim().to_ascii_lowercase();
    let is_codex_proto = protocol == Protocol::CodexResponses;
    let is_gpt_or_o = lower.contains("gpt-")
        || lower.contains("codex")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.contains("/o1")
        || lower.contains("/o3")
        || lower.contains("/o4")
        || lower.contains(".o1")
        || lower.contains(".o3")
        || lower.contains(".o4");
    if !is_codex_proto && !is_gpt_or_o {
        return None;
    }
    let supports_xhigh = is_codex_proto
        || lower.contains("codex")
        || lower.contains("gpt-6")
        || lower.contains("gpt-5.2")
        || lower.contains("gpt-5.3")
        || lower.contains("gpt-5.4");
    match norm {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "max" => Some(if supports_xhigh { "xhigh" } else { "high" }),
        _ => None,
    }
}

/// Request token budget calculator & threshold gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub trigger: usize,
    pub limit: usize,
    pub tools: usize,
}

impl Budget {
    pub fn new(window: usize, endpoint: &EndpointSpec, tools: &[ToolSchema]) -> Self {
        Self::new_with_threshold(window, 90, endpoint, tools)
    }

    pub fn new_with_threshold(
        window: usize,
        threshold_percent: usize,
        endpoint: &EndpointSpec,
        tools: &[ToolSchema],
    ) -> Self {
        const THINKING: &[(Protocol, fn(&EndpointSpec) -> usize)] = &[
            (Protocol::Anthropic, |endpoint| {
                endpoint
                    .reasoning_effort
                    .as_deref()
                    .and_then(|effort| map_anthropic_thinking_budget(&endpoint.model, effort))
                    .unwrap_or(0) as usize
            }),
            (Protocol::Responses, |_| 0),
            (Protocol::CodexResponses, |_| 0),
        ];
        let (_, reserve) =
            select(THINKING, |r| r.0 == endpoint.protocol).expect("protocol thinking reserve");
        Self::for_window_with_threshold(window, threshold_percent, reserve(endpoint), tools)
    }

    pub fn for_window(window: usize, thinking: usize, tools: &[ToolSchema]) -> Self {
        Self::for_window_with_threshold(window, 90, thinking, tools)
    }

    pub fn for_window_with_threshold(
        window: usize,
        threshold_percent: usize,
        thinking: usize,
        tools: &[ToolSchema],
    ) -> Self {
        let limit = window.saturating_sub(4096 + thinking);
        let pct = threshold_percent.clamp(50, 95);
        Self {
            trigger: (window.saturating_mul(pct) / 100).min(limit),
            limit,
            tools: estimate_tool_tokens(tools),
        }
    }

    pub fn admits_resume(&self, prior: u64, delta: &str) -> bool {
        prior > 0
            && self.decide(
                BudgetStage::Live,
                usize::try_from(prior)
                    .unwrap_or(usize::MAX)
                    .saturating_add(estimate_tokens(delta)),
            ) == BudgetAction::Send
    }

    pub fn tokens(&self, messages: &[Message]) -> usize {
        self.tokens_with_prompt(messages, None)
    }

    pub fn tokens_with_prompt(&self, messages: &[Message], prompt: Option<&Message>) -> usize {
        self.tools
            + messages
                .iter()
                .chain(prompt)
                .map(|m| {
                    let calls = if m.tool_calls.is_empty() {
                        0
                    } else {
                        estimate_tokens(
                            &serde_json::to_string(&m.tool_calls).expect("serializable tool calls"),
                        ) + m.tool_calls.len() * 16
                    };
                    16 + estimate_tokens(&m.content)
                        + calls
                        + m.tool_call_id.as_deref().map_or(0, estimate_tokens)
                        + m.images.len() * 2048
                })
                .sum::<usize>()
    }

    pub fn require_final(&self, tokens: usize) -> Result<(), StepError> {
        if self.decide(BudgetStage::Final, tokens) == BudgetAction::Send {
            return Ok(());
        }
        Err(StepError::new(
            "context.budget",
            format!("折叠后预计输入 {tokens} tokens，未低于触发线 {}", self.trigger),
            false,
        ))
    }

    pub fn decide(&self, stage: BudgetStage, tokens: usize) -> BudgetAction {
        select(ADMISSION, |(phase, guard, _)| {
            *phase == stage && guard(self, tokens)
        })
        .expect("one budget decision per stage and token count")
        .2
    }
}

/// Pure explicit-selection vs usage-ledger attribution rule.
pub fn usage_observation(
    selected: bool,
    trace: Option<usize>,
    ledger: Option<usize>,
) -> (&'static str, Option<usize>) {
    type Source = fn(bool, Option<usize>, Option<usize>) -> Option<usize>;
    const SOURCES: &[(&str, Source)] = &[
        ("task_usage_ledger", |selected, _, ledger| {
            ledger.filter(|n| !selected && *n > 0)
        }),
        ("selected_request", |_, trace, _| trace.filter(|n| *n > 0)),
    ];
    ordered(SOURCES, |(_, read)| read(selected, trace, ledger).is_some())
        .map_or(("unavailable", None), |(name, read)| {
            (*name, read(selected, trace, ledger))
        })
}

// ---------------------------------------------------------------------------
// StepBudgetGateChip: MeasureStepTokens -> EvaluateBudgetAdmission -> PlanCompactionOrRotation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StepBudgetInput {
    pub budget: Budget,
    pub messages: Vec<Message>,
    pub extra_prompt: Option<Message>,
    pub resume_prompt: Option<Message>,
    pub deferred_tokens: usize,
    pub already_folded_tokens: Option<usize>,
    pub steps_since_checkpoint: usize,
    pub interval_steps: usize,
}

#[derive(Debug, Clone)]
pub struct MeasuredStepTokens {
    pub input: StepBudgetInput,
    pub estimated_before: usize,
    pub resume_overhead: usize,
}

#[derive(Debug, Clone)]
pub struct AdmittedBudgetAction {
    pub measured: MeasuredStepTokens,
    pub live_action: BudgetAction,
    pub effective_action: BudgetAction,
    pub folded_candidate_tokens: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepBudgetOutcome {
    Proceed { folded: bool },
    NeedsFoldThenRecheck,
    RotateCheckpoint(RotationReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepBudgetPlan {
    pub estimated_before: usize,
    pub effective_tokens: usize,
    pub outcome: StepBudgetOutcome,
}

fn measure_step_tokens(_: &(), input: StepBudgetInput) -> Result<MeasuredStepTokens, String> {
    let resume_overhead = input
        .resume_prompt
        .as_ref()
        .map_or(0, |p| input.budget.tokens_with_prompt(&[], Some(p)) - input.budget.tools);
    let base = input
        .budget
        .tokens_with_prompt(&input.messages, input.extra_prompt.as_ref())
        + resume_overhead
        + input.deferred_tokens;
    Ok(MeasuredStepTokens {
        input,
        estimated_before: base,
        resume_overhead,
    })
}

fn evaluate_budget_admission(
    _: &(),
    measured: MeasuredStepTokens,
) -> Result<AdmittedBudgetAction, String> {
    let live_action = measured
        .input
        .budget
        .decide(BudgetStage::Live, measured.estimated_before);
    let (effective_action, folded_candidate_tokens) = if live_action == BudgetAction::Fold {
        if let Some(after) = measured.input.already_folded_tokens {
            let folded_total = after + measured.resume_overhead + measured.input.deferred_tokens;
            let next = measured
                .input
                .budget
                .decide(BudgetStage::Folded, folded_total);
            (next, Some(folded_total))
        } else {
            (BudgetAction::Fold, None)
        }
    } else {
        (live_action, None)
    };
    Ok(AdmittedBudgetAction {
        measured,
        live_action,
        effective_action,
        folded_candidate_tokens,
    })
}

fn plan_compaction_or_rotation(
    _: &(),
    admitted: AdmittedBudgetAction,
) -> Result<StepBudgetPlan, String> {
    let effective_tokens = admitted
        .folded_candidate_tokens
        .unwrap_or(admitted.measured.estimated_before);
    let outcome = if admitted.live_action == BudgetAction::Fold
        && admitted.folded_candidate_tokens.is_none()
    {
        StepBudgetOutcome::NeedsFoldThenRecheck
    } else {
        match decide_checkpoint_rotation(
            admitted.effective_action,
            admitted.measured.input.steps_since_checkpoint,
            admitted.measured.input.interval_steps,
        ) {
            RotationDecision::NormalStep => StepBudgetOutcome::Proceed {
                folded: admitted.folded_candidate_tokens.is_some(),
            },
            RotationDecision::SummaryCheckpoint(reason) => {
                StepBudgetOutcome::RotateCheckpoint(reason)
            }
        }
    };
    Ok(StepBudgetPlan {
        estimated_before: admitted.measured.estimated_before,
        effective_tokens,
        outcome,
    })
}

/// Compile-time wired chip for single-step budget estimation, fold check, and checkpoint rotation trigger.
#[compile_chips(typed)]
pub fn step_budget_gate_chip() -> impl CompositeChip<(), StepBudgetInput, StepBudgetPlan> {
    StaticChain::bind_chips(
        "StepBudgetGate",
        "step_budget_input",
        "step_budget_plan",
        [
            Chip::new(
                "MeasureStepTokens",
                "step_budget_input",
                "measured_step_tokens",
                Effect::Pure,
                measure_step_tokens,
            ),
            Chip::new(
                "EvaluateBudgetAdmission",
                "measured_step_tokens",
                "admitted_budget_action",
                Effect::Pure,
                evaluate_budget_admission,
            ),
            Chip::new(
                "PlanCompactionOrRotation",
                "admitted_budget_action",
                "step_budget_plan",
                Effect::Pure,
                plan_compaction_or_rotation,
            ),
        ],
    )
}
