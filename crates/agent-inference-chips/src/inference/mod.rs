//! Inference turn orchestration chips: table-driven entry/batch planning, output/error adjudication, and tool reduction.

pub mod tools;
pub mod turn_fsm;

pub use tools::{
    plan_tool_batch, tool_result_reduce_chip, AdmittedToolBatchPlan, ExecutedToolItem,
    ReducedToolBatch, ToolBatchCandidate, ToolBatchExecutionMode, ToolBatchModeRule,
    ToolReducePolicy, ToolResultReduceInput, DEFAULT_TOOL_REDUCE_POLICY, TOOL_BATCH_MODE_TABLE,
};
pub use turn_fsm::{
    classify_error_kind, classify_error_kind_with_policy, compute_backoff_delay_ms,
    evaluate_turn_transition, model_error_adjudicate_chip, route_step_entry,
    step_output_adjudicate_chip, EmptyRetryRule, ErrorActionKind, ErrorAdjudicatePolicy,
    ErrorClassificationRule, ErrorDecisionRule, ErrorKind, ExitContractPolicy,
    ModelErrorAdjudicateInput, ModelErrorDecision, OutputAdjudicatePolicy,
    OutputClassificationRule, RawOutputKind, RetryBudget, StepEntryPlan, StepEntryRouteRule,
    StepOutputAdjudicateInput, StepOutputDecision, TurnCounters, TurnOp, TurnPhase,
    DEFAULT_EMPTY_RESPONSE_NUDGE, DEFAULT_ERROR_ADJUDICATE_POLICY, DEFAULT_EXIT_CONTRACT_NUDGE,
    DEFAULT_MAX_BACKOFF_MS, DEFAULT_OUTPUT_ADJUDICATE_POLICY, MAX_AUTHORITY_NUDGES,
    MAX_EMPTY_RESPONSE_RETRIES, MAX_TRANSIENT_RETRIES, STEP_ENTRY_ROUTE_TABLE,
    TRANSIENT_RETRIES_BEFORE_FAILOVER, TURN_TRANSITIONS,
};
