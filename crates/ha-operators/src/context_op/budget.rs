//! Request admission. Counts are estimates, never reported as measured provider usage.
use ha_types::{MessageRole, ModelEndpointConfig, ModelMessage, ProviderProtocol, ToolDefinition};
use crate::table_rows::{ordered, select};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Live,
    Folded,
    Auxiliary,
    Final,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Send,
    Fold,
    RotateCheckpoint,
    Reject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotationReason {
    ContextThresholdExceeded,
    PeriodicStepInterval,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotationDecision {
    NormalStep,
    SummaryCheckpoint(RotationReason),
}

// @table:decisions object=ContextBudget module=context kind=admission
// The trigger is exclusive for sends. Auxiliary calls may use the hard limit.
const ADMISSION: &[(Stage, fn(&Budget, usize) -> bool, Action)] = &[
    (Stage::Live, |b, n| n < b.trigger, Action::Send),
    (Stage::Live, |b, n| n >= b.trigger, Action::Fold),
    (Stage::Folded, |b, n| n < b.trigger, Action::Send),
    (Stage::Folded, |b, n| n >= b.trigger, Action::RotateCheckpoint),
    (Stage::Auxiliary, |b, n| n <= b.limit, Action::Send),
    (Stage::Auxiliary, |b, n| n > b.limit, Action::Reject),
    (Stage::Final, |b, n| n < b.trigger, Action::Send),
    (Stage::Final, |b, n| n >= b.trigger, Action::Reject),
];

struct RotationRule {
    on_threshold: fn(Action) -> bool,
    on_interval: fn(usize, usize) -> bool,
    decision: RotationDecision,
}

// @table:decisions object=CheckpointRotation module=context kind=rotation
const ROTATION_RULES: &[RotationRule] = &[
    RotationRule {
        on_threshold: |a| a == Action::RotateCheckpoint,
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
    budget_action: Action,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> RotationDecision {
    ordered(ROTATION_RULES, |r| {
        (r.on_threshold)(budget_action) && (r.on_interval)(steps_since_checkpoint, interval_steps)
    })
    .expect("checkpoint rotation rules cover all states")
    .decision
}

pub struct Budget {
    pub trigger: usize,
    pub limit: usize,
    tools: usize,
}

pub fn estimate(text: &str) -> usize {
    // ASCII code/JSON compresses at ~4 bytes/token while multi-byte UTF-8 CJK consumes more tokens.
    let ascii_bytes = text.bytes().filter(|b| b.is_ascii()).count();
    let non_ascii_bytes = text.len().saturating_sub(ascii_bytes);
    ascii_bytes.div_ceil(4) + non_ascii_bytes.div_ceil(2)
}

pub fn tool_tokens(tools: &[ToolDefinition]) -> usize {
    estimate(&serde_json::to_string(tools).expect("serializable tool schemas"))
}

/// An explicit history selection cannot borrow token usage from a newer call.
pub fn usage_observation(
    selected: bool,
    trace: Option<usize>,
    ledger: Option<usize>,
) -> (&'static str, Option<usize>) {
    type Source = fn(bool, Option<usize>, Option<usize>) -> Option<usize>;
    const SOURCES: &[(&str, Source)] = &[
        ("task_usage_ledger", |selected, _, ledger| ledger.filter(|n| !selected && *n > 0)),
        ("selected_request", |_, trace, _| trace.filter(|n| *n > 0)),
    ];
    ordered(SOURCES, |(_, read)| read(selected, trace, ledger).is_some())
        .map_or(("unavailable", None), |(name, read)| (*name, read(selected, trace, ledger)))
}

impl Budget {
    pub fn new(window: usize, endpoint: &ModelEndpointConfig, tools: &[ToolDefinition]) -> Self {
        Self::new_with_threshold(window, 90, endpoint, tools)
    }

    pub fn new_with_threshold(
        window: usize,
        threshold_percent: usize,
        endpoint: &ModelEndpointConfig,
        tools: &[ToolDefinition],
    ) -> Self {
        const THINKING: &[(ProviderProtocol, fn(&ModelEndpointConfig) -> usize)] = &[
            (ProviderProtocol::Anthropic, |endpoint| endpoint
                .reasoning_effort
                .as_deref()
                .and_then(|effort| {
                    crate::provider_routing_op::map_anthropic_thinking_budget(
                        &endpoint.model,
                        effort,
                    )
                })
                .unwrap_or(0) as usize),
            (ProviderProtocol::Responses, |_| 0),
            (ProviderProtocol::CodexResponses, |_| 0),
        ];
        let (_, reserve) = select(THINKING, |r| r.0 == endpoint.protocol).expect("protocol thinking reserve");
        Self::for_window_with_threshold(window, threshold_percent, reserve(endpoint), tools)
    }

    pub fn for_window(window: usize, thinking: usize, tools: &[ToolDefinition]) -> Self {
        Self::for_window_with_threshold(window, 90, thinking, tools)
    }

    pub fn for_window_with_threshold(
        window: usize,
        threshold_percent: usize,
        thinking: usize,
        tools: &[ToolDefinition],
    ) -> Self {
        let limit = window.saturating_sub(4096 + thinking);
        let pct = threshold_percent.clamp(50, 95);
        Self {
            trigger: (window.saturating_mul(pct) / 100).min(limit),
            limit,
            tools: tool_tokens(tools),
        }
    }

    pub fn admits_resume(&self, prior: u64, delta: &str) -> bool {
        prior > 0
            && self.decide(
                Stage::Live,
                usize::try_from(prior)
                    .unwrap_or(usize::MAX)
                    .saturating_add(estimate(delta)),
            ) == Action::Send
    }

    pub fn tokens(&self, messages: &[ModelMessage]) -> usize {
        self.tokens_with_prompt(messages, None)
    }

    /// Count the outgoing reminder without making it part of resumable history.
    pub fn tokens_with_prompt(
        &self,
        messages: &[ModelMessage],
        prompt: Option<&ModelMessage>,
    ) -> usize {
        self.tools
            + messages
                .iter()
                .chain(prompt)
                .map(|m| {
                    let calls = if m.tool_calls.is_empty() {
                        0
                    } else {
                        estimate(
                            &serde_json::to_string(&m.tool_calls).expect("serializable tool calls"),
                        ) + m.tool_calls.len() * 16
                    };
                    16 + estimate(&m.content)
                        + calls
                        + m.tool_call_id.as_deref().map_or(0, estimate)
                        + m.images.len() * 2048
                })
                .sum::<usize>()
    }

    pub fn require_final(&self, tokens: usize) -> Result<(), crate::retry_op::RetryError> {
        if self.decide(Stage::Final, tokens) == Action::Send {
            return Ok(());
        }
        Err(crate::retry_op::RetryError {
            code: "context.budget".into(),
            message: format!("折叠后预计输入 {tokens} tokens，未低于触发线 {}", self.trigger),
            retryable: false,
        })
    }

    pub fn decide(&self, stage: Stage, tokens: usize) -> Action {
        select(ADMISSION, |(phase, guard, _)| *phase == stage && guard(self, tokens))
            .expect("one budget decision per stage and token count").2
    }
}

/// Keep the frozen prefix and all user inputs. Bound only assistant evidence
/// and tool result text. Never cut through tool call arguments or image data.
pub fn excerpt_work(messages: &mut [ModelMessage], chars: usize) {
    if chars < 2 {
        return;
    }
    const EXCERPT: &[MessageRole] = &[MessageRole::Tool, MessageRole::Assistant];
    for msg in messages.iter_mut().filter(|m| select(EXCERPT, |role| *role == m.role).is_some()) {
        if msg.content.chars().nth(chars).is_some() {
            let head: String = msg.content.chars().take(chars / 2).collect();
            let tail = msg
                .content
                .char_indices()
                .rev()
                .nth(chars / 2 - 1)
                .unwrap()
                .0;
            msg.content = format!("{head}\n[…中间内容省略…]\n{}", &msg.content[tail..]);
        }
    }
}
