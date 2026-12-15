//! Token estimation, cold-policy budget admission tables, and `step_budget_gate_chip`.

use crate::ports::{EndpointSpec, Message, Protocol, StepError, ToolSchema};
use crate::table_util::select;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

#[derive(Clone, Copy, Debug)]
pub struct BudgetAdmissionRule {
    pub stage: BudgetStage,
    pub guard: fn(&Budget, usize) -> bool,
    pub action: BudgetAction,
}

pub const DEFAULT_ADMISSION_RULES: &[BudgetAdmissionRule] = &[
    BudgetAdmissionRule {
        stage: BudgetStage::Live,
        guard: |b, n| n < b.trigger,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Live,
        guard: |b, n| n >= b.trigger,
        action: BudgetAction::Fold,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Folded,
        guard: |b, n| n < b.trigger,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Folded,
        guard: |b, n| n >= b.trigger,
        action: BudgetAction::RotateCheckpoint,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Auxiliary,
        guard: |b, n| n <= b.limit,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Auxiliary,
        guard: |b, n| n > b.limit,
        action: BudgetAction::Reject,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Final,
        guard: |b, n| n < b.trigger,
        action: BudgetAction::Send,
    },
    BudgetAdmissionRule {
        stage: BudgetStage::Final,
        guard: |b, n| n >= b.trigger,
        action: BudgetAction::Reject,
    },
];

/// Mutually-exclusive checkpoint rotation rules evaluated via `find_rule`.
#[derive(Clone, Copy, Debug)]
pub struct RotationRule {
    pub on_threshold: Option<bool>,
    pub on_interval: Option<bool>,
    pub decision: RotationDecision,
}

pub const DEFAULT_ROTATION_RULES: &[RotationRule] = &[
    RotationRule {
        on_threshold: Some(true),
        on_interval: None,
        decision: RotationDecision::SummaryCheckpoint(RotationReason::ContextThresholdExceeded),
    },
    RotationRule {
        on_threshold: Some(false),
        on_interval: Some(true),
        decision: RotationDecision::SummaryCheckpoint(RotationReason::PeriodicStepInterval),
    },
    RotationRule {
        on_threshold: Some(false),
        on_interval: Some(false),
        decision: RotationDecision::NormalStep,
    },
];

/// Declarative effort -> Anthropic thinking budget table row (exact match, mutually exclusive).
#[derive(Clone, Copy, Debug)]
pub struct AnthropicThinkingRule {
    pub effort: &'static str,
    pub budget_tokens: u64,
}

pub const DEFAULT_ANTHROPIC_THINKING_TABLE: &[AnthropicThinkingRule] = &[
    AnthropicThinkingRule {
        effort: "low",
        budget_tokens: 2_048,
    },
    AnthropicThinkingRule {
        effort: "medium",
        budget_tokens: 8_192,
    },
    AnthropicThinkingRule {
        effort: "high",
        budget_tokens: 16_384,
    },
    AnthropicThinkingRule {
        effort: "xhigh",
        budget_tokens: 32_768,
    },
    AnthropicThinkingRule {
        effort: "max",
        budget_tokens: 65_536,
    },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NormalizedEffort {
    Low,
    Medium,
    High,
    XHigh,
}

#[derive(Clone, Copy, Debug)]
pub struct EffortAliasRule {
    pub raw_lower: &'static str,
    pub normalized: Option<NormalizedEffort>,
}

pub const DEFAULT_EFFORT_ALIASES: &[EffortAliasRule] = &[
    EffortAliasRule {
        raw_lower: "minimal",
        normalized: Some(NormalizedEffort::Low),
    },
    EffortAliasRule {
        raw_lower: "low",
        normalized: Some(NormalizedEffort::Low),
    },
    EffortAliasRule {
        raw_lower: "medium",
        normalized: Some(NormalizedEffort::Medium),
    },
    EffortAliasRule {
        raw_lower: "high",
        normalized: Some(NormalizedEffort::High),
    },
    EffortAliasRule {
        raw_lower: "xhigh",
        normalized: Some(NormalizedEffort::XHigh),
    },
    EffortAliasRule {
        raw_lower: "max",
        normalized: Some(NormalizedEffort::XHigh),
    },
    EffortAliasRule {
        raw_lower: "off",
        normalized: None,
    },
    EffortAliasRule {
        raw_lower: "none",
        normalized: None,
    },
];

/// Declarative model capability rule determining Responses reasoning effort support and xhigh ceiling.
#[derive(Clone, Copy, Debug)]
pub struct ReasoningCapabilityRule {
    pub matches: fn(Protocol, &str) -> bool,
    pub supports_xhigh: bool,
}

pub fn is_gpt_or_o_family(lower: &str) -> bool {
    lower.contains("gpt-")
        || lower.contains("codex")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.contains("/o1")
        || lower.contains("/o3")
        || lower.contains("/o4")
        || lower.contains(".o1")
        || lower.contains(".o3")
        || lower.contains(".o4")
}

pub const DEFAULT_REASONING_CAPABILITY_TABLE: &[ReasoningCapabilityRule] = &[
    ReasoningCapabilityRule {
        matches: |proto, _| proto == Protocol::CodexResponses,
        supports_xhigh: true,
    },
    ReasoningCapabilityRule {
        matches: |proto, lower| proto != Protocol::CodexResponses && is_gpt_or_o_family(lower),
        supports_xhigh: false,
    },
];

/// Cold read-only policy injected into `&StepBudgetPolicy` for token estimation, budget admission, and rotation.
#[derive(Clone, Copy, Debug)]
pub struct StepBudgetPolicy {
    pub admission_table: &'static [BudgetAdmissionRule],
    pub rotation_table: &'static [RotationRule],
    pub thinking_budget_table: &'static [AnthropicThinkingRule],
    pub thinking_model_marker: &'static str,
    pub effort_aliases: &'static [EffortAliasRule],
    pub reasoning_capabilities: &'static [ReasoningCapabilityRule],
    pub reserved_output_tokens: usize,
    pub min_threshold_percent: usize,
    pub max_threshold_percent: usize,
    pub image_token_cost: usize,
    pub message_frame_tokens: usize,
    pub tool_call_frame_tokens: usize,
}

pub const DEFAULT_STEP_BUDGET_POLICY: StepBudgetPolicy = StepBudgetPolicy {
    admission_table: DEFAULT_ADMISSION_RULES,
    rotation_table: DEFAULT_ROTATION_RULES,
    thinking_budget_table: DEFAULT_ANTHROPIC_THINKING_TABLE,
    thinking_model_marker: "claude",
    effort_aliases: DEFAULT_EFFORT_ALIASES,
    reasoning_capabilities: DEFAULT_REASONING_CAPABILITY_TABLE,
    reserved_output_tokens: 4096,
    min_threshold_percent: 50,
    max_threshold_percent: 95,
    image_token_cost: 2048,
    message_frame_tokens: 16,
    tool_call_frame_tokens: 16,
};

pub fn decide_checkpoint_rotation_with_policy(
    policy: &StepBudgetPolicy,
    budget_action: BudgetAction,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> RotationDecision {
    let threshold_exceeded = budget_action == BudgetAction::RotateCheckpoint;
    let interval_hit = interval_steps > 0 && steps_since_checkpoint >= interval_steps;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    select(policy.rotation_table, |r| {
        m(r.on_threshold, threshold_exceeded) && m(r.on_interval, interval_hit)
    })
    .expect("checkpoint rotation rules cover all states")
    .decision
}

pub fn decide_checkpoint_rotation(
    budget_action: BudgetAction,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> RotationDecision {
    decide_checkpoint_rotation_with_policy(
        &DEFAULT_STEP_BUDGET_POLICY,
        budget_action,
        steps_since_checkpoint,
        interval_steps,
    )
}

#[inline]
fn count_str_bytes(text: &str, ascii: &mut usize, non_ascii: &mut usize) {
    let a = text.bytes().filter(|b| b.is_ascii()).count();
    *ascii += a;
    *non_ascii += text.len().saturating_sub(a);
}

fn accumulate_json_value_bytes(val: &Value, ascii: &mut usize, non_ascii: &mut usize) {
    match val {
        Value::Null => *ascii += 4,
        Value::Bool(true) => *ascii += 4,
        Value::Bool(false) => *ascii += 5,
        Value::Number(n) => *ascii += n.to_string().len(),
        Value::String(s) => {
            *ascii += 2;
            count_str_bytes(s, ascii, non_ascii);
        }
        Value::Array(arr) => {
            *ascii += 2 + arr.len().saturating_sub(1);
            for item in arr {
                accumulate_json_value_bytes(item, ascii, non_ascii);
            }
        }
        Value::Object(map) => {
            *ascii += 2 + map.len().saturating_sub(1);
            for (k, v) in map {
                *ascii += 3; // quotes + colon
                count_str_bytes(k, ascii, non_ascii);
                accumulate_json_value_bytes(v, ascii, non_ascii);
            }
        }
    }
}

/// Zero-allocation JSON character-length estimator for timing and budget calculations.
pub fn estimate_json_value_chars(val: &Value) -> usize {
    let (mut ascii, mut non_ascii) = (0usize, 0usize);
    accumulate_json_value_bytes(val, &mut ascii, &mut non_ascii);
    ascii + non_ascii
}

/// Estimates token count from ASCII + multi-byte UTF-8 spans without heap allocation.
pub fn estimate_tokens(text: &str) -> usize {
    let ascii_bytes = text.bytes().filter(|b| b.is_ascii()).count();
    let non_ascii_bytes = text.len().saturating_sub(ascii_bytes);
    ascii_bytes.div_ceil(4) + non_ascii_bytes.div_ceil(2)
}

/// Zero-allocation token estimation over `ToolSchema` slices.
pub fn estimate_tool_tokens(tools: &[ToolSchema]) -> usize {
    if tools.is_empty() {
        return 2; // "[]"
    }
    let mut ascii = 2 + tools.len().saturating_sub(1);
    let mut non_ascii = 0usize;
    for tool in tools {
        ascii += 38; // JSON keys + braces
        count_str_bytes(&tool.name, &mut ascii, &mut non_ascii);
        count_str_bytes(&tool.description, &mut ascii, &mut non_ascii);
        accumulate_json_value_bytes(&tool.parameters, &mut ascii, &mut non_ascii);
    }
    ascii.div_ceil(4) + non_ascii.div_ceil(2)
}

pub fn map_anthropic_thinking_budget_with_policy(
    policy: &StepBudgetPolicy,
    model: &str,
    effort: &str,
) -> Option<u64> {
    if !model
        .trim()
        .to_ascii_lowercase()
        .contains(policy.thinking_model_marker)
    {
        return None;
    }
    let lower_effort = effort.trim().to_ascii_lowercase();
    select(policy.thinking_budget_table, |r| r.effort == lower_effort).map(|r| r.budget_tokens)
}

pub fn map_anthropic_thinking_budget(model: &str, effort: &str) -> Option<u64> {
    map_anthropic_thinking_budget_with_policy(&DEFAULT_STEP_BUDGET_POLICY, model, effort)
}

pub fn map_responses_reasoning_effort_with_policy(
    policy: &StepBudgetPolicy,
    protocol: Protocol,
    model: &str,
    effort: &str,
) -> Option<&'static str> {
    let lower_effort = effort.trim().to_ascii_lowercase();
    let norm = select(policy.effort_aliases, |r| r.raw_lower == lower_effort)?.normalized?;
    let lower_model = model.trim().to_ascii_lowercase();
    let cap = select(policy.reasoning_capabilities, |r| {
        (r.matches)(protocol, &lower_model)
    })?;
    Some(match norm {
        NormalizedEffort::Low => "low",
        NormalizedEffort::Medium => "medium",
        NormalizedEffort::High => "high",
        NormalizedEffort::XHigh => {
            if cap.supports_xhigh {
                "xhigh"
            } else {
                "high"
            }
        }
    })
}

pub fn map_responses_reasoning_effort(
    protocol: Protocol,
    model: &str,
    effort: &str,
) -> Option<&'static str> {
    map_responses_reasoning_effort_with_policy(&DEFAULT_STEP_BUDGET_POLICY, protocol, model, effort)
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
        Self::new_with_policy(&DEFAULT_STEP_BUDGET_POLICY, window, 90, endpoint, tools)
    }

    pub fn new_with_threshold(
        window: usize,
        threshold_percent: usize,
        endpoint: &EndpointSpec,
        tools: &[ToolSchema],
    ) -> Self {
        Self::new_with_policy(
            &DEFAULT_STEP_BUDGET_POLICY,
            window,
            threshold_percent,
            endpoint,
            tools,
        )
    }

    pub fn new_with_policy(
        policy: &StepBudgetPolicy,
        window: usize,
        threshold_percent: usize,
        endpoint: &EndpointSpec,
        tools: &[ToolSchema],
    ) -> Self {
        const THINKING: &[(Protocol, fn(&StepBudgetPolicy, &EndpointSpec) -> usize)] = &[
            (Protocol::Anthropic, |policy, endpoint| {
                endpoint
                    .reasoning_effort
                    .as_deref()
                    .and_then(|effort| {
                        map_anthropic_thinking_budget_with_policy(policy, &endpoint.model, effort)
                    })
                    .unwrap_or(0) as usize
            }),
            (Protocol::Responses, |_, _| 0),
            (Protocol::CodexResponses, |_, _| 0),
        ];
        let (_, reserve) =
            select(THINKING, |r| r.0 == endpoint.protocol).expect("protocol thinking reserve");
        Self::for_window_with_policy(
            policy,
            window,
            threshold_percent,
            reserve(policy, endpoint),
            tools,
        )
    }

    pub fn for_window(window: usize, thinking: usize, tools: &[ToolSchema]) -> Self {
        Self::for_window_with_policy(&DEFAULT_STEP_BUDGET_POLICY, window, 90, thinking, tools)
    }

    pub fn for_window_with_threshold(
        window: usize,
        threshold_percent: usize,
        thinking: usize,
        tools: &[ToolSchema],
    ) -> Self {
        Self::for_window_with_policy(
            &DEFAULT_STEP_BUDGET_POLICY,
            window,
            threshold_percent,
            thinking,
            tools,
        )
    }

    pub fn for_window_with_policy(
        policy: &StepBudgetPolicy,
        window: usize,
        threshold_percent: usize,
        thinking: usize,
        tools: &[ToolSchema],
    ) -> Self {
        let limit = window.saturating_sub(policy.reserved_output_tokens + thinking);
        let pct = threshold_percent.clamp(policy.min_threshold_percent, policy.max_threshold_percent);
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
        self.tokens_with_prompt_and_policy(&DEFAULT_STEP_BUDGET_POLICY, messages, prompt)
    }

    /// Zero-allocation token estimation across messages and an optional transient prompt.
    pub fn tokens_with_prompt_and_policy(
        &self,
        policy: &StepBudgetPolicy,
        messages: &[Message],
        prompt: Option<&Message>,
    ) -> usize {
        self.tools
            + messages
                .iter()
                .chain(prompt)
                .map(|m| {
                    let calls = if m.tool_calls.is_empty() {
                        0
                    } else {
                        let mut ascii = 2 + m.tool_calls.len().saturating_sub(1);
                        let mut non_ascii = 0usize;
                        for tc in &m.tool_calls {
                            ascii += 34; // callId, name, arguments JSON wrapper
                            count_str_bytes(&tc.call_id, &mut ascii, &mut non_ascii);
                            count_str_bytes(&tc.name, &mut ascii, &mut non_ascii);
                            ascii += 2 + tc.arguments.len().saturating_sub(1);
                            for (k, v) in &tc.arguments {
                                ascii += 3;
                                count_str_bytes(k, &mut ascii, &mut non_ascii);
                                accumulate_json_value_bytes(v, &mut ascii, &mut non_ascii);
                            }
                        }
                        ascii.div_ceil(4)
                            + non_ascii.div_ceil(2)
                            + m.tool_calls.len() * policy.tool_call_frame_tokens
                    };
                    policy.message_frame_tokens
                        + estimate_tokens(&m.content)
                        + calls
                        + m.tool_call_id.as_deref().map_or(0, estimate_tokens)
                        + m.images.len() * policy.image_token_cost
                })
                .sum::<usize>()
    }

    pub fn require_final(&self, tokens: usize) -> Result<(), StepError> {
        if self.decide(BudgetStage::Final, tokens) == BudgetAction::Send {
            return Ok(());
        }
        Err(StepError::new(
            "context.budget",
            format!(
                "estimated post-fold tokens {tokens} do not fall below trigger {}",
                self.trigger
            ),
            false,
        ))
    }

    pub fn decide_with_policy(
        &self,
        policy: &StepBudgetPolicy,
        stage: BudgetStage,
        tokens: usize,
    ) -> BudgetAction {
        select(policy.admission_table, |row| {
            row.stage == stage && (row.guard)(self, tokens)
        })
        .expect("one budget decision per stage and token count")
        .action
    }

    pub fn decide(&self, stage: BudgetStage, tokens: usize) -> BudgetAction {
        self.decide_with_policy(&DEFAULT_STEP_BUDGET_POLICY, stage, tokens)
    }
}

/// Pure explicit-selection vs usage-ledger attribution rule (mutually exclusive).
pub fn usage_observation(
    selected: bool,
    trace: Option<usize>,
    ledger: Option<usize>,
) -> (&'static str, Option<usize>) {
    type Guard = fn(bool, Option<usize>, Option<usize>) -> Option<usize>;
    const SOURCES: &[(&str, fn(bool, Option<usize>, Option<usize>) -> bool, Guard)] = &[
        (
            "task_usage_ledger",
            |selected, _, ledger| !selected && ledger.is_some_and(|n| n > 0),
            |_, _, ledger| ledger,
        ),
        (
            "selected_request",
            |selected, trace, ledger| {
                (selected || ledger.is_none_or(|n| n == 0)) && trace.is_some_and(|n| n > 0)
            },
            |_, trace, _| trace,
        ),
    ];
    select(SOURCES, |(_, pred, _)| pred(selected, trace, ledger))
        .map_or(("unavailable", None), |(name, _, read)| {
            (*name, read(selected, trace, ledger))
        })
}

// ---------------------------------------------------------------------------
// StepBudgetGateChip: MeasureStepTokens -> EvaluateBudgetAdmission -> PlanCompactionOrRotation
// ---------------------------------------------------------------------------

/// Compact borrowed hot input for `step_budget_gate_chip` (zero message/tool cloning).
#[derive(Debug, Clone)]
pub struct StepBudgetInput<'a> {
    pub budget: Budget,
    pub messages: &'a [Message],
    pub extra_prompt: Option<&'a Message>,
    pub resume_prompt: Option<&'a Message>,
    pub deferred_tokens: usize,
    pub already_folded_tokens: Option<usize>,
    pub steps_since_checkpoint: usize,
    pub interval_steps: usize,
    pub premeasured_tokens: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct MeasuredStepTokens {
    pub budget: Budget,
    pub deferred_tokens: usize,
    pub already_folded_tokens: Option<usize>,
    pub steps_since_checkpoint: usize,
    pub interval_steps: usize,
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

fn measure_step_tokens(
    policy: &StepBudgetPolicy,
    input: StepBudgetInput<'_>,
) -> Result<MeasuredStepTokens, String> {
    let resume_overhead = input.resume_prompt.map_or(0, |p| {
        input
            .budget
            .tokens_with_prompt_and_policy(policy, &[], Some(p))
            - input.budget.tools
    });
    let estimated_before = match input.premeasured_tokens {
        Some(pre) => pre + resume_overhead + input.deferred_tokens,
        None => {
            input
                .budget
                .tokens_with_prompt_and_policy(policy, input.messages, input.extra_prompt)
                + resume_overhead
                + input.deferred_tokens
        }
    };
    Ok(MeasuredStepTokens {
        budget: input.budget,
        deferred_tokens: input.deferred_tokens,
        already_folded_tokens: input.already_folded_tokens,
        steps_since_checkpoint: input.steps_since_checkpoint,
        interval_steps: input.interval_steps,
        estimated_before,
        resume_overhead,
    })
}

fn evaluate_budget_admission(
    policy: &StepBudgetPolicy,
    measured: MeasuredStepTokens,
) -> Result<AdmittedBudgetAction, String> {
    let live_action =
        measured
            .budget
            .decide_with_policy(policy, BudgetStage::Live, measured.estimated_before);
    let (effective_action, folded_candidate_tokens) = if live_action == BudgetAction::Fold {
        if let Some(after) = measured.already_folded_tokens {
            let folded_total = after + measured.resume_overhead + measured.deferred_tokens;
            let next = measured
                .budget
                .decide_with_policy(policy, BudgetStage::Folded, folded_total);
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
    policy: &StepBudgetPolicy,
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
        match decide_checkpoint_rotation_with_policy(
            policy,
            admitted.effective_action,
            admitted.measured.steps_since_checkpoint,
            admitted.measured.interval_steps,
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

/// Compile-time wired chip for zero-copy step budget estimation, fold check, and checkpoint rotation trigger.
#[compile_chips(typed)]
pub fn step_budget_gate_chip<'a>(
) -> impl CompositeChip<StepBudgetPolicy, StepBudgetInput<'a>, StepBudgetPlan> + 'a {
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
