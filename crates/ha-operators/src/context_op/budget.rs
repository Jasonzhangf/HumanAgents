//! Request admission delegating directly to `agent_inference_chips::context::budget`.

pub use agent_inference_chips::context::budget::{
    BudgetAction as Action, BudgetStage as Stage, RotationDecision, RotationReason,
};
use crate::inference_bridge::{
    endpoint_to_chip, message_from_chip, message_to_chip, retry_error_from_step,
    tool_schema_to_chip, HA_EXCERPT_MARKER, HA_STEP_BUDGET_POLICY,
};
use ha_types::{ModelEndpointConfig, ModelMessage, ToolDefinition};

pub fn decide_checkpoint_rotation(
    budget_action: Action,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> RotationDecision {
    agent_inference_chips::context::budget::decide_checkpoint_rotation(
        budget_action,
        steps_since_checkpoint,
        interval_steps,
    )
}

pub fn estimate(text: &str) -> usize {
    agent_inference_chips::context::budget::estimate_tokens(text)
}

pub fn tool_tokens(tools: &[ToolDefinition]) -> usize {
    let chip_tools: Vec<_> = tools.iter().map(tool_schema_to_chip).collect();
    agent_inference_chips::context::budget::estimate_tool_tokens(&chip_tools)
}

pub fn usage_observation(
    selected: bool,
    trace: Option<usize>,
    ledger: Option<usize>,
) -> (&'static str, Option<usize>) {
    agent_inference_chips::context::budget::usage_observation(selected, trace, ledger)
}

pub struct Budget {
    pub trigger: usize,
    pub limit: usize,
    tools: usize,
}

impl From<agent_inference_chips::context::budget::Budget> for Budget {
    fn from(inner: agent_inference_chips::context::budget::Budget) -> Self {
        Self {
            trigger: inner.trigger,
            limit: inner.limit,
            tools: inner.tools,
        }
    }
}

impl Budget {
    pub fn as_chip_budget(&self) -> agent_inference_chips::context::budget::Budget {
        agent_inference_chips::context::budget::Budget {
            trigger: self.trigger,
            limit: self.limit,
            tools: self.tools,
        }
    }

    pub fn new(window: usize, endpoint: &ModelEndpointConfig, tools: &[ToolDefinition]) -> Self {
        Self::new_with_threshold(window, 90, endpoint, tools)
    }

    pub fn new_with_threshold(
        window: usize,
        threshold_percent: usize,
        endpoint: &ModelEndpointConfig,
        tools: &[ToolDefinition],
    ) -> Self {
        let ep = endpoint_to_chip(endpoint);
        let chip_tools: Vec<_> = tools.iter().map(tool_schema_to_chip).collect();
        agent_inference_chips::context::budget::Budget::new_with_policy(
            &HA_STEP_BUDGET_POLICY,
            window,
            threshold_percent,
            &ep,
            &chip_tools,
        )
        .into()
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
        let chip_tools: Vec<_> = tools.iter().map(tool_schema_to_chip).collect();
        agent_inference_chips::context::budget::Budget::for_window_with_policy(
            &HA_STEP_BUDGET_POLICY,
            window,
            threshold_percent,
            thinking,
            &chip_tools,
        )
        .into()
    }

    pub fn admits_resume(&self, prior: u64, delta: &str) -> bool {
        self.as_chip_budget().admits_resume(prior, delta)
    }

    pub fn tokens(&self, messages: &[ModelMessage]) -> usize {
        let chip_msgs: Vec<_> = messages.iter().map(message_to_chip).collect();
        self.as_chip_budget()
            .tokens_with_prompt_and_policy(&HA_STEP_BUDGET_POLICY, &chip_msgs, None)
    }

    pub fn tokens_with_prompt(
        &self,
        messages: &[ModelMessage],
        prompt: Option<&ModelMessage>,
    ) -> usize {
        let chip_msgs: Vec<_> = messages.iter().map(message_to_chip).collect();
        let chip_prompt = prompt.map(message_to_chip);
        self.as_chip_budget().tokens_with_prompt_and_policy(
            &HA_STEP_BUDGET_POLICY,
            &chip_msgs,
            chip_prompt.as_ref(),
        )
    }

    pub fn require_final(&self, tokens: usize) -> Result<(), crate::retry_op::RetryError> {
        self.as_chip_budget()
            .require_final(tokens)
            .map_err(retry_error_from_step)
    }

    pub fn decide(&self, stage: Stage, tokens: usize) -> Action {
        self.as_chip_budget().decide(stage, tokens)
    }
}

pub fn excerpt_work(messages: &mut [ModelMessage], chars: usize) {
    let mut chip_msgs: Vec<_> = messages.iter().map(message_to_chip).collect();
    agent_inference_chips::context::pairing::excerpt_messages_with_marker(
        &mut chip_msgs,
        chars,
        HA_EXCERPT_MARKER,
    );
    for (dst, src) in messages.iter_mut().zip(chip_msgs.iter()) {
        *dst = message_from_chip(src);
    }
}
