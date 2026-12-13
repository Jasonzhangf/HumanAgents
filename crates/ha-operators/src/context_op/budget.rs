//! Request admission. Counts are estimates, never reported as measured provider usage.
use ha_types::{MessageRole, ModelEndpointConfig, ModelMessage, ProviderProtocol, ToolDefinition};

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
    Summarize,
    Reject,
}

// @table:decisions object=ContextBudget module=context kind=admission
// Columns: below trigger, in output-safe headroom, above hard limit.
const ADMISSION: &[(Stage, [Action; 3])] = &[
    (Stage::Live, [Action::Send, Action::Fold, Action::Fold]),
    (
        Stage::Folded,
        [Action::Send, Action::Summarize, Action::Summarize],
    ),
    (
        Stage::Auxiliary,
        [Action::Send, Action::Send, Action::Reject],
    ),
    (Stage::Final, [Action::Send, Action::Reject, Action::Reject]),
];

pub struct Budget {
    pub trigger: usize,
    pub limit: usize,
    tools: usize,
}

pub fn estimate(text: &str) -> usize {
    // UTF-8 bytes account for CJK and multi-byte characters missed by chars / 3.
    text.len().div_ceil(3)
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
    let sources = [
        ("task_usage_ledger", ledger.filter(|_| !selected)),
        ("selected_request", trace),
    ];
    for (source, amount) in sources {
        if amount.is_some_and(|n| n > 0) {
            return (source, amount);
        }
    }
    ("unavailable", None)
}

impl Budget {
    pub fn new(window: usize, endpoint: &ModelEndpointConfig, tools: &[ToolDefinition]) -> Self {
        let thinking = match endpoint.protocol {
            ProviderProtocol::Anthropic => endpoint
                .reasoning_effort
                .as_deref()
                .and_then(|effort| {
                    crate::provider_routing_op::map_anthropic_thinking_budget(
                        &endpoint.model,
                        effort,
                    )
                })
                .unwrap_or(0) as usize,
            ProviderProtocol::Responses | ProviderProtocol::CodexResponses => 0,
        };
        Self::for_window(window, thinking, tools)
    }

    pub fn for_window(window: usize, thinking: usize, tools: &[ToolDefinition]) -> Self {
        let limit = window.saturating_sub(4096 + thinking);
        Self {
            trigger: (window.saturating_mul(3) / 4).min(limit),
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
        let band = usize::from(tokens >= self.trigger) + usize::from(tokens > self.limit);
        ADMISSION
            .iter()
            .find(|(phase, _)| *phase == stage)
            .expect("complete budget table")
            .1[band]
    }
}

/// Keep the frozen prefix and all user inputs. Bound only assistant evidence
/// and tool result text. Never cut through tool call arguments or image data.
pub fn excerpt_work(messages: &mut [ModelMessage], chars: usize) {
    for msg in messages
        .iter_mut()
        .filter(|m| matches!(m.role, MessageRole::Tool | MessageRole::Assistant))
    {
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
