//! Domain-agnostic context management chips (pairing, budgeting, layered assembly, checkpoint rotation).

pub mod assemble;
pub mod budget;
pub mod pairing;
pub mod rotate;

pub use assemble::{
    compose_ordered_slots, context_assemble_chip, history_detail, render_handoff_reference,
    render_history_items, select_resume_mode, wrap_history_reference, AssembledContext,
    CachedLiveContext, ContextAssembleInput, HistoryDetail, HistoryPolicy, ResumeMode,
};
pub use budget::{
    decide_checkpoint_rotation, estimate_tokens, estimate_tool_tokens,
    map_anthropic_thinking_budget, map_responses_reasoning_effort, step_budget_gate_chip,
    usage_observation, Budget, BudgetAction, BudgetStage, RotationDecision, RotationReason,
    StepBudgetInput, StepBudgetOutcome, StepBudgetPlan,
};
pub use pairing::{
    clamp_prompt_cache_key, drop_failed_tool_calls, excerpt_messages, has_unpaired_tool_calls,
    prune_tool_result_head_tail, sanitize_tool_call_pairing,
};
pub use rotate::{
    checkpoint_rotate_chip, plan_live_step_split, CheckpointRotateInput, CheckpointRotatePlan,
    LiveStepSplit,
};
