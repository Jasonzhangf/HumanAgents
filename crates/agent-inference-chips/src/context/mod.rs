//! Domain-agnostic context management chips (pairing, budgeting, layered assembly, checkpoint rotation).

pub mod assemble;
pub mod budget;
pub mod pairing;
pub mod rotate;

pub use assemble::{
    compose_ordered_slots, context_assemble_chip, history_detail, history_detail_with_policy,
    render_handoff_reference, render_handoff_reference_with_policy, render_history_items,
    render_history_items_with_policy, select_resume_mode, select_resume_mode_with_policy,
    wrap_history_reference, wrap_history_reference_with_policy, AssembledContext,
    CachedLiveContext, ContextAssembleInput, ContextAssemblePolicy, HistoryDetail, HistoryPolicy,
    HistoryVisibilityRule, ResumeFacts, ResumeMode, ResumeModeRule, DEFAULT_CONTEXT_ASSEMBLE_POLICY,
    DEFAULT_CONTEXT_SLOTS, DEFAULT_HISTORY_VISIBILITY_RULES, DEFAULT_RESUME_MODE_RULES,
};
pub use budget::{
    decide_checkpoint_rotation, decide_checkpoint_rotation_with_policy, estimate_json_value_chars,
    estimate_tokens, estimate_tool_tokens, map_anthropic_thinking_budget,
    map_anthropic_thinking_budget_with_policy, map_responses_reasoning_effort,
    map_responses_reasoning_effort_with_policy, step_budget_gate_chip, usage_observation,
    AnthropicThinkingRule, Budget, BudgetAction, BudgetAdmissionRule, BudgetStage, EffortAliasRule,
    NormalizedEffort, ReasoningCapabilityRule, RotationDecision, RotationReason, RotationRule,
    StepBudgetInput, StepBudgetOutcome, StepBudgetPlan, StepBudgetPolicy,
    DEFAULT_STEP_BUDGET_POLICY,
};
pub use pairing::{
    clamp_prompt_cache_key, drop_failed_tool_calls, excerpt_messages,
    excerpt_messages_with_marker, has_unpaired_tool_calls, prune_tool_result_head_tail,
    prune_tool_result_with_policy, sanitize_tool_call_pairing, sanitize_tool_call_pairing_with_note,
    ToolPrunePolicy, DEFAULT_EXCERPT_MARKER, DEFAULT_MISSING_TOOL_NOTE, DEFAULT_TOOL_PRUNE_POLICY,
};
pub use rotate::{
    checkpoint_rotate_chip, plan_live_step_split, CheckpointRotateInput, CheckpointRotatePlan,
    CheckpointRotatePolicy, LiveStepSplit, MinStepsRule, DEFAULT_CHECKPOINT_ROTATE_POLICY,
};
