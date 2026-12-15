//! Strongly-typed L2 Execution ontology ports for Subject `S5_TURN_VERIFICATION`.
//!
//! Covers:
//! - Turn step identity (`TurnStepRef`)
//! - Tool execution gate output (`ToolBatchExecutionMode`, `AdmittedToolBatch`)
//! - Live stream step routing (`StreamStepRoute`, `AdmittedStreamStepRoute`)
//! - Delivery review acceptance (`ReviewAcceptanceFailureKind`, `ReviewAcceptanceDecision`,
//!   `AdmittedReviewAcceptance`)

use crate::{DeliveryOutcome, ReviewReceipt, SandboxConfig, ToolCall, ToolResult};
use serde::{Deserialize, Serialize};

fn non_empty(raw: &str, what: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{what} must not be empty"));
    }
    Ok(value.to_string())
}

/// Validated non-empty identity of one inference turn step (`taskId` + zero-based `stepIndex`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TurnStepRef {
    task_id: String,
    step_index: usize,
}

impl TurnStepRef {
    pub fn new(task_id: &str, step_index: usize) -> Result<Self, String> {
        Ok(Self {
            task_id: non_empty(task_id, "taskId")?,
            step_index,
        })
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    pub fn step_index(&self) -> usize {
        self.step_index
    }
}

/// Execution batching mode admitted by `S5_TOOL_EXEC_GATE` (`PlanToolBatchExecution`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolBatchExecutionMode {
    AllDenied,
    ParallelReadonly,
    Sequential,
}

/// Final admitted tool execution batch produced by `S5_TOOL_EXEC_GATE`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedToolBatch {
    pub turn_step: TurnStepRef,
    pub effective_sandbox: SandboxConfig,
    pub mode: ToolBatchExecutionMode,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

impl AdmittedToolBatch {
    pub fn is_parallel_readonly(&self) -> bool {
        self.mode == ToolBatchExecutionMode::ParallelReadonly
    }

    pub fn is_all_denied(&self) -> bool {
        self.mode == ToolBatchExecutionMode::AllDenied
    }
}

/// Typed routing outcome produced by `S5_STREAM_STEP_ROUTE` for one live stream step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamStepRoute {
    /// Abort signal received; transition `TurnOp::Abort` + `TurnOp::Finalize` and exit.
    Abort,
    /// Endpoint targets the managed AGY CLI backend; prepare if needed and run AGY branch.
    AgyBranch { needs_prepare: bool },
    /// HTTP SSE branch step 1: inject clock anchor if due and prepare/compact context budget.
    PrepareAndCompact,
    /// HTTP SSE branch step 2: invoke model streaming codec on the prepared request.
    ModelCall,
    /// Turn reached a legal completion disposition; transition `TurnOp::Finalize` and exit.
    SuccessFinalize,
    /// Turn reached a terminal failure disposition; transition `TurnOp::Finalize` and exit.
    FailTerminal,
    /// Retry, provider failover, empty/nudge backoff, or checkpoint rotation; continue loop.
    RetryBackoffOrRotate {
        reset_codec_session: bool,
        reset_agy_request: bool,
    },
    /// Model returned tool calls; execute tool batch and continue if turn has not ended.
    ToolBatchContinuation,
}

impl StreamStepRoute {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Abort | Self::SuccessFinalize | Self::FailTerminal
        )
    }
}

/// Final admitted route produced by `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedStreamStepRoute {
    pub turn_step: TurnStepRef,
    pub route: StreamStepRoute,
    pub continue_loop: bool,
}

/// Typed failure classification mirrored from `ENGINEERING_DELIVERY_ACCEPTANCE_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAcceptanceFailureKind {
    MissingReviewGateFacts,
    DecisionTableMismatch,
    LiveChildrenInFlight,
    NonDeliveryOutcomeCannotResolve,
    MissingReceipt,
    SelfSignedReceipt,
    MismatchedReviewedTask,
    CircuitBreakerTripped,
    LatestVerdictRejected,
    StaleDeliveryVersion,
    InvalidReportFile,
}

/// Decision emitted by `S5_REVIEW_ACCEPTANCE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewAcceptanceDecision {
    Allowed {
        verified_receipt: Option<ReviewReceipt>,
    },
    Denied {
        kind: ReviewAcceptanceFailureKind,
        reason: String,
    },
}

/// Final adjudicated review acceptance port produced by `S5_REVIEW_ACCEPTANCE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedReviewAcceptance {
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub current_delivery_version: u64,
    pub decision: ReviewAcceptanceDecision,
}

impl AdmittedReviewAcceptance {
    pub fn is_allowed(&self) -> bool {
        matches!(self.decision, ReviewAcceptanceDecision::Allowed { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_step_ref_rejects_blank_and_trims() {
        assert!(TurnStepRef::new("   ", 0).is_err());
        let r = TurnStepRef::new(" task-123 ", 3).unwrap();
        assert_eq!(r.task_id(), "task-123");
        assert_eq!(r.step_index(), 3);
    }

    #[test]
    fn stream_step_route_terminal_flags_are_exact() {
        assert!(StreamStepRoute::Abort.is_terminal());
        assert!(StreamStepRoute::SuccessFinalize.is_terminal());
        assert!(StreamStepRoute::FailTerminal.is_terminal());
        assert!(!StreamStepRoute::AgyBranch { needs_prepare: true }.is_terminal());
        assert!(!StreamStepRoute::PrepareAndCompact.is_terminal());
        assert!(!StreamStepRoute::ModelCall.is_terminal());
        assert!(!StreamStepRoute::RetryBackoffOrRotate {
            reset_codec_session: false,
            reset_agy_request: false,
        }
        .is_terminal());
        assert!(!StreamStepRoute::ToolBatchContinuation.is_terminal());
    }
}
