//! Inference turn orchestration chips: entry routing, output/error adjudication, tool batching, and finalize.

pub mod finalize;
pub mod tools;
pub mod turn_fsm;

pub use finalize::{turn_finalize_chip, FinalDisposition, TurnFinalizeInput, TurnFinalizePlan};
pub use tools::{
    tool_batch_plan_chip, tool_result_reduce_chip, AdmittedToolBatchPlan, ExecutedToolItem,
    ReducedToolBatch, ToolBatchCandidate, ToolBatchExecutionMode, ToolBatchPlanInput,
    ToolResultReduceInput,
};
pub use turn_fsm::{
    classify_error_kind, compute_backoff_delay_ms, evaluate_turn_transition,
    model_error_adjudicate_chip, step_entry_route_chip, step_output_adjudicate_chip,
    BackendKind, ErrorKind, ExitContractPolicy, ModelErrorAdjudicateInput, ModelErrorDecision,
    RetryBudget, StepEntryInput, StepEntryPlan, StepOutputAdjudicateInput, StepOutputDecision,
    TurnCounters, TurnOp, TurnPhase, DEFAULT_EMPTY_RESPONSE_NUDGE, DEFAULT_EXIT_CONTRACT_NUDGE,
    DEFAULT_MAX_BACKOFF_MS, MAX_AUTHORITY_NUDGES, MAX_EMPTY_RESPONSE_RETRIES,
    MAX_TRANSIENT_RETRIES, TRANSIENT_RETRIES_BEFORE_FAILOVER, TURN_TRANSITIONS,
};
