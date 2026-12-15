//! Request admission & O(delta) token counting delegating directly to
//! `inference-budget-chip@0.1.0` via `crate::wasm_chips::budget`.

pub use crate::wasm_chips::budget::{
    BudgetAction as Action, BudgetPolicyTable, BudgetStage as Stage, BudgetStepPlan, PlanAction,
    RotationDecision, RotationReason, TokenCursor,
};
use crate::retry_op::RetryError;
use crate::wasm_chips::budget::{
    compute_budget_bounds_wasm, decide_checkpoint_rotation_wasm, estimate_messages_tokens_wasm,
    estimate_text_tokens_wasm, estimate_tools_tokens_wasm, eval_budget_wasm, ha_budget_policy,
    ha_thinking_reserve_tokens, model_message_to_budget, BudgetEvalInput, BudgetMessage,
};
use ha_types::{ModelEndpointConfig, ModelMessage, ToolDefinition};

pub fn decide_checkpoint_rotation(
    budget_action: Action,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> RotationDecision {
    decide_checkpoint_rotation_wasm(budget_action, steps_since_checkpoint, interval_steps)
        .expect("inference-budget-chip rotation evaluation succeeds for valid arguments")
}

pub fn estimate(text: &str) -> usize {
    estimate_text_tokens_wasm(text)
        .expect("inference-budget-chip text estimation succeeds")
}

pub fn tool_tokens(tools: &[ToolDefinition]) -> usize {
    estimate_tools_tokens_wasm(tools)
        .expect("inference-budget-chip tool schema estimation succeeds")
}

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
    crate::table_rows::select(SOURCES, |(_, pred, _)| pred(selected, trace, ledger))
        .map_or(("unavailable", None), |(name, _, read)| {
            (*name, read(selected, trace, ledger))
        })
}

pub struct Budget {
    pub trigger: usize,
    pub limit: usize,
    tools: usize,
    window_tokens: usize,
    threshold_percent: usize,
    thinking_reserve: usize,
    default_trigger: usize,
    default_limit: usize,
}

impl Budget {
    pub fn tools_tokens(&self) -> usize {
        self.tools
    }

    fn policy_for_stage(&self, stage: Stage, interval_steps: usize, keep_recent_steps: usize) -> BudgetPolicyTable {
        if stage != Stage::Auxiliary && self.trigger != self.default_trigger {
            let (window_tokens, threshold_percent) = if self.trigger == 0 {
                (1, 1)
            } else {
                (self.trigger, 100)
            };
            return BudgetPolicyTable {
                window_tokens,
                threshold_percent,
                output_reserve_tokens: 0,
                thinking_reserve_tokens: 0,
                rotation_interval_steps: interval_steps,
                keep_recent_steps,
                per_message_overhead: 16,
                image_tokens: 2048,
                reject_code: "context.budget".to_string(),
                reject_prefix: None,
                fail_closed_on_reject: false,
            };
        }
        if stage == Stage::Auxiliary && self.limit != self.default_limit {
            let (window_tokens, threshold_percent) = if self.limit == 0 {
                (1, 1)
            } else {
                (self.limit, 100)
            };
            return BudgetPolicyTable {
                window_tokens,
                threshold_percent,
                output_reserve_tokens: 0,
                thinking_reserve_tokens: 0,
                rotation_interval_steps: interval_steps,
                keep_recent_steps,
                per_message_overhead: 16,
                image_tokens: 2048,
                reject_code: "context.budget".to_string(),
                reject_prefix: None,
                fail_closed_on_reject: false,
            };
        }
        ha_budget_policy(
            self.window_tokens,
            self.threshold_percent,
            self.thinking_reserve,
            interval_steps,
            keep_recent_steps,
            false,
        )
    }

    pub fn policy(&self, interval_steps: usize, keep_recent_steps: usize) -> BudgetPolicyTable {
        self.policy_for_stage(Stage::Live, interval_steps, keep_recent_steps)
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
        let thinking = ha_thinking_reserve_tokens(endpoint);
        Self::for_window_with_threshold(window, threshold_percent, thinking, tools)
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
        let pct = threshold_percent.clamp(50, 95);
        let policy = ha_budget_policy(window, pct, thinking, 0, 20, false);
        let (trigger, limit) = compute_budget_bounds_wasm(&policy)
            .expect("inference-budget-chip bounds calculation succeeds");
        let tools_cost = tool_tokens(tools);
        Self {
            trigger,
            limit,
            tools: tools_cost,
            window_tokens: window.max(1),
            threshold_percent: pct,
            thinking_reserve: thinking,
            default_trigger: trigger,
            default_limit: limit,
        }
    }

    pub fn admits_resume(&self, prior: u64, delta: &str) -> bool {
        if prior == 0 {
            return false;
        }
        let prior_usize = usize::try_from(prior).unwrap_or(usize::MAX);
        let policy = self.policy_for_stage(Stage::Live, 0, 20);
        let plan = eval_budget_wasm(
            &policy,
            &BudgetEvalInput {
                stage: Stage::Live,
                cursor: TokenCursor::default(),
                force_rescan: true,
                frozen_len: 0,
                steps_since_checkpoint: 0,
                new_fold_boundary: 0,
                tools_tokens: Some(prior_usize),
                tools: Vec::new(),
                messages: Vec::new(),
                transient_prompt: Some(BudgetMessage {
                    role: "user".to_string(),
                    content: delta.to_string(),
                    image_count: 0,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                }),
            },
        );
        matches!(plan.map(|p| p.action), Ok(PlanAction::Send))
    }

    pub fn tokens(&self, messages: &[ModelMessage]) -> usize {
        self.tokens_with_prompt(messages, None)
    }

    pub fn tokens_with_prompt(
        &self,
        messages: &[ModelMessage],
        prompt: Option<&ModelMessage>,
    ) -> usize {
        estimate_messages_tokens_wasm(self.tools, messages, prompt)
            .expect("inference-budget-chip message token estimation succeeds")
    }

    pub fn require_final(&self, tokens: usize) -> Result<(), RetryError> {
        if self.decide(Stage::Final, tokens) == Action::Send {
            Ok(())
        } else {
            Err(RetryError {
                code: "context.budget".into(),
                message: format!(
                    "context tokens {tokens} exceed budget trigger {} after rotation",
                    self.trigger
                ),
                retryable: false,
            })
        }
    }

    pub fn decide(&self, stage: Stage, tokens: usize) -> Action {
        let policy = self.policy_for_stage(stage, 0, 20);
        let plan = eval_budget_wasm(
            &policy,
            &BudgetEvalInput {
                stage,
                cursor: TokenCursor::default(),
                force_rescan: true,
                frozen_len: 0,
                steps_since_checkpoint: 0,
                new_fold_boundary: 0,
                tools_tokens: Some(tokens),
                tools: Vec::new(),
                messages: Vec::new(),
                transient_prompt: None,
            },
        )
        .expect("inference-budget-chip stage decision succeeds");
        match plan.action {
            PlanAction::Send => Action::Send,
            PlanAction::FoldHistory => Action::Fold,
            PlanAction::RotateCheckpoint => Action::RotateCheckpoint,
            PlanAction::Reject => Action::Reject,
        }
    }
}

pub fn eval_messages_with_cursor(
    policy: &BudgetPolicyTable,
    stage: Stage,
    cursor: TokenCursor,
    force_rescan: bool,
    frozen_len: usize,
    steps_since_checkpoint: usize,
    tools_tokens: usize,
    messages: &[ModelMessage],
    prompt: Option<&ModelMessage>,
) -> Result<BudgetStepPlan, crate::wasm_chips::WasmChipError> {
    let frozen_end = frozen_len.min(messages.len());
    if stage == Stage::Live
        && !force_rescan
        && cursor.scanned_len > 0
        && cursor.scanned_len <= messages.len()
        && cursor.frozen_scanned_len == frozen_end
        && (policy.rotation_interval_steps == 0
            || steps_since_checkpoint < policy.rotation_interval_steps)
    {
        let mut delta_plan = eval_budget_wasm(
            policy,
            &BudgetEvalInput {
                stage: Stage::Live,
                cursor: TokenCursor::default(),
                force_rescan: true,
                frozen_len: 0,
                steps_since_checkpoint,
                new_fold_boundary: 0,
                tools_tokens: Some(tools_tokens.saturating_add(cursor.running_tokens)),
                tools: Vec::new(),
                messages: messages[cursor.scanned_len..]
                    .iter()
                    .map(model_message_to_budget)
                    .collect(),
                transient_prompt: prompt.map(model_message_to_budget),
            },
        )?;
        if matches!(delta_plan.action, PlanAction::Send | PlanAction::FoldHistory) {
            delta_plan.next_cursor = TokenCursor {
                scanned_len: messages.len(),
                running_tokens: cursor
                    .running_tokens
                    .saturating_add(delta_plan.next_cursor.running_tokens),
                frozen_tokens: cursor.frozen_tokens,
                frozen_scanned_len: cursor.frozen_scanned_len,
            };
            return Ok(delta_plan);
        }
    }
    eval_budget_wasm(
        policy,
        &BudgetEvalInput {
            stage,
            cursor,
            force_rescan,
            frozen_len,
            steps_since_checkpoint,
            new_fold_boundary: 0,
            tools_tokens: Some(tools_tokens),
            tools: Vec::new(),
            messages: messages.iter().map(model_message_to_budget).collect(),
            transient_prompt: prompt.map(model_message_to_budget),
        },
    )
}

pub fn excerpt_work(messages: &mut [ModelMessage], chars: usize) {
    if chars < 2 {
        return;
    }
    const EXCERPT: &[ha_types::MessageRole] = &[
        ha_types::MessageRole::Tool,
        ha_types::MessageRole::Assistant,
    ];
    for msg in messages
        .iter_mut()
        .filter(|m| crate::table_rows::select(EXCERPT, |role| *role == m.role).is_some())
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
