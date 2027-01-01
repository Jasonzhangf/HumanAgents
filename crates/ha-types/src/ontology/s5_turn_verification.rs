//! Strongly-typed L2 Execution ontology ports for Subject `S5_TURN_VERIFICATION`.
//!
//! Covers:
//! - Turn step identity (`TurnStepRef`)
//! - Tool execution gate output (`ToolBatchExecutionMode`, `AdmittedToolBatch`)
//! - Live stream step routing (`StreamStepRoute`, `AdmittedStreamStepRoute`)
//! - Delivery review acceptance (`ReviewAcceptanceFailureKind`, `ReviewAcceptanceDecision`,
//!   `AdmittedReviewAcceptance`)
//! - Zero-IO turn context & inbox presentation cursor read-models (`InboxNotices`,
//!   `TurnCheckpointTail`, `CachedLiveTurnContext`, `ReusableAgySessionSnapshot`)

use super::non_empty;
use super::SubjectMintSeal;
use crate::{
    ConsoleAgentRole, DeliveryOutcome, JournalEntry, KernelError, ModelMessage, ReviewReceipt,
    SandboxConfig, ToolCall, ToolResult,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Journal event kind recording confirmed presentation of inbox/task-input cursors.
pub const INBOX_PRESENTED: &str = "task.inbox_presented";

/// Returns the latest committed `taskInputSeq` cursor from `task.inbox_presented` receipts.
pub fn committed_input_seq(entries: &[JournalEntry]) -> u64 {
    entries
        .iter()
        .rev()
        .find(|entry| entry.kind == INBOX_PRESENTED)
        .and_then(|entry| entry.data.get("taskInputSeq")?.as_u64())
        .unwrap_or_default()
}

/// Returns the latest committed `noticeSeq` cursor from `task.inbox_presented` receipts.
pub fn committed_notice_seq(entries: &[JournalEntry]) -> u64 {
    entries
        .iter()
        .rev()
        .find(|entry| entry.kind == INBOX_PRESENTED)
        .and_then(|entry| entry.data.get("noticeSeq")?.as_u64())
        .unwrap_or_default()
}

/// Live keeps the prepared delta until a successful model round confirms its
/// presentation. No presentation receipt changes the inbox read/claim cursors.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxNotices {
    #[serde(default)]
    pub pending: bool,
    #[serde(default)]
    pub task_input_seq: u64,
    #[serde(default)]
    pub notice_seq: u64,
    #[serde(default)]
    pub pending_task_inputs: bool,
    /// Rebuilt from this task's Journal, including tentative identities while
    /// composing a request. Live serializes only its uncommitted additions.
    #[serde(skip)]
    pub board_seen: BTreeSet<(String, u64)>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pending_board: BTreeSet<(String, u64)>,
    #[serde(default)]
    pub comm_seq: u64,
    /// Exact timer occurrence notices included in the unconfirmed model input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_timer_wake_ids: Vec<String>,
    #[serde(default)]
    pub queued: BTreeMap<String, String>,
    /// Queued inbox item IDs presented to the model in the active turn; auto-claimed on model confirm.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presented_queued_ids: Vec<String>,
    /// Generated notices preceding the first assistant message belong to the
    /// live suffix too, even if a refreshed prompt changes the prefix length.
    #[serde(default)]
    pub leading: Vec<usize>,
    /// Live message indices for directed instructions, distinct from notices.
    #[serde(default)]
    pub directed_positions: Vec<usize>,
    /// Live-only positions reconstructed from Journal/snapshot on prefix refresh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebuilt_positions: Vec<usize>,
}

impl InboxNotices {
    pub fn prepare_board(&mut self, root: &str, seq: u64) -> bool {
        let key = (root.to_owned(), seq);
        if !self.board_seen.insert(key.clone()) {
            return false;
        }
        self.pending_board.insert(key);
        self.pending = true;
        self.pending_task_inputs = true;
        true
    }

    pub fn from_journal(entries: &[JournalEntry], holder: &str) -> Result<Self, KernelError> {
        let mut seen = Self {
            task_input_seq: committed_input_seq(entries),
            notice_seq: committed_notice_seq(entries),
            ..Self::default()
        };
        for delta in entries
            .iter()
            .filter(|entry| entry.kind == INBOX_PRESENTED)
            .filter_map(|entry| entry.data.get("boardPresented"))
        {
            seen.board_seen
                .extend(serde_json::from_value::<Vec<(String, u64)>>(delta.clone())?);
        }
        if let Some(entry) = entries.iter().rev().find(|entry| {
            entry.kind == INBOX_PRESENTED
                && entry.data.get("holder").and_then(|v| v.as_str()) == Some(holder)
        }) {
            seen.comm_seq =
                serde_json::from_value(entry.data.get("commSeq").cloned().unwrap_or_default())?;
            seen.queued =
                serde_json::from_value(entry.data.get("queued").cloned().unwrap_or_default())?;
        }
        Ok(seen)
    }

    pub fn merge_live(&mut self, live: Self) {
        self.leading = live.leading;
        self.directed_positions = live.directed_positions;
        self.rebuilt_positions = live.rebuilt_positions;
        self.pending_timer_wake_ids = live.pending_timer_wake_ids;
        self.pending = live.pending;
        self.pending_task_inputs = live.pending_task_inputs;
        self.task_input_seq = self.task_input_seq.max(live.task_input_seq);
        self.notice_seq = self.notice_seq.max(live.notice_seq);
        self.comm_seq = self.comm_seq.max(live.comm_seq);
        for (root, seq) in live.pending_board {
            self.prepare_board(&root, seq);
        }
        for (id, updated) in live.queued {
            let newest = self.queued.entry(id).or_default();
            if updated > *newest {
                *newest = updated;
            }
        }
    }

    /// Consumes uncommitted presentation flags and returns the `task.inbox_presented` receipt
    /// payload to append to the task journal, or `None` when nothing is pending.
    pub fn take_confirm_receipt(
        &mut self,
        holder: &str,
    ) -> Option<BTreeMap<String, serde_json::Value>> {
        if !self.pending {
            return None;
        }
        let mut receipt = BTreeMap::from([
            ("holder".into(), serde_json::json!(holder)),
            ("commSeq".into(), serde_json::json!(self.comm_seq)),
            ("queued".into(), serde_json::json!(self.queued)),
            ("taskInputSeq".into(), serde_json::json!(self.task_input_seq)),
            ("noticeSeq".into(), serde_json::json!(self.notice_seq)),
        ]);
        if !self.pending_board.is_empty() {
            receipt.insert(
                "boardPresented".into(),
                serde_json::json!(self.pending_board),
            );
        }
        self.pending_board.clear();
        self.pending = false;
        self.pending_task_inputs = false;
        Some(receipt)
    }
}

/// Zero-IO handoff checkpoint tail snapshot passed into pure context assembly chips.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCheckpointTail {
    pub checkpoint_id: String,
    pub retained_steps: usize,
    pub tail: Vec<ModelMessage>,
    pub prompt_pending: bool,
}

/// Zero-IO cached live turn transcript passed into pure context resume/refresh chips.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedLiveTurnContext {
    #[serde(default)]
    pub inbox: Option<InboxNotices>,
    pub holder: String,
    pub role: ConsoleAgentRole,
    #[serde(default)]
    pub interactive_mode: Option<crate::InteractiveMode>,
    pub workspace_cwd: Option<String>,
    pub checkpoint_count: usize,
    pub seen_journal_len: usize,
    #[serde(default)]
    pub seen_goal_patch_seq: u64,
    #[serde(default)]
    pub folded_goal_patch_seq: u64,
    pub messages: Vec<ModelMessage>,
}

/// Zero-IO snapshot of a reusable AGY CLI conversation session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReusableAgySessionSnapshot {
    pub conversation_id: String,
    pub model: String,
    pub prompt_mode: String,
    pub cwd: String,
    pub cumulative_tokens: u64,
    pub turn_count: u32,
    pub updated_at: String,
    pub last_task_id: Option<String>,
    pub provider_id: String,
    pub readonly: bool,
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

/// Inputs for minting an `AdmittedToolBatch` inside `ha-operators/src/subjects/`.
pub struct AdmittedToolBatchInput {
    pub turn_step: TurnStepRef,
    pub effective_sandbox: SandboxConfig,
    pub mode: ToolBatchExecutionMode,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

/// Owned fields extracted from `AdmittedToolBatch` via `into_parts`.
pub struct ToolBatchParts {
    pub turn_step: TurnStepRef,
    pub effective_sandbox: SandboxConfig,
    pub mode: ToolBatchExecutionMode,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

/// Final admitted tool execution batch produced by `S5_TOOL_EXEC_GATE`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedToolBatch {
    turn_step: TurnStepRef,
    effective_sandbox: SandboxConfig,
    mode: ToolBatchExecutionMode,
    authorized_calls: Vec<(usize, ToolCall)>,
    denied_results: Vec<(usize, ToolResult)>,
}

impl AdmittedToolBatch {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedToolBatchInput) -> Self {
        Self {
            turn_step: input.turn_step,
            effective_sandbox: input.effective_sandbox,
            mode: input.mode,
            authorized_calls: input.authorized_calls,
            denied_results: input.denied_results,
        }
    }

    pub fn turn_step(&self) -> &TurnStepRef {
        &self.turn_step
    }

    pub fn effective_sandbox(&self) -> &SandboxConfig {
        &self.effective_sandbox
    }

    pub fn mode(&self) -> ToolBatchExecutionMode {
        self.mode
    }

    pub fn authorized_calls(&self) -> &[(usize, ToolCall)] {
        &self.authorized_calls
    }

    pub fn denied_results(&self) -> &[(usize, ToolResult)] {
        &self.denied_results
    }

    pub fn into_parts(self) -> ToolBatchParts {
        ToolBatchParts {
            turn_step: self.turn_step,
            effective_sandbox: self.effective_sandbox,
            mode: self.mode,
            authorized_calls: self.authorized_calls,
            denied_results: self.denied_results,
        }
    }
}

/// Typed routing outcome produced by `S5_STREAM_STEP_ROUTE` for one live stream step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamStepRoute {
    /// Abort signal received; transition `TurnOp::Abort` + `TurnOp::Finalize` and exit.
    Abort,
    /// Endpoint targets a registered external `ExecutionBackend`; prepare if needed and run it.
    ExternalBackend { needs_prepare: bool },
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
        reset_backend_request: bool,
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

/// Owned fields extracted from `AdmittedStreamStepRoute` via `into_parts`.
pub struct StreamStepRouteParts {
    pub turn_step: TurnStepRef,
    pub route: StreamStepRoute,
    pub continue_loop: bool,
}

/// Final admitted route produced by `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedStreamStepRoute {
    turn_step: TurnStepRef,
    route: StreamStepRoute,
    continue_loop: bool,
}

impl AdmittedStreamStepRoute {
    pub fn mint(
        _seal: SubjectMintSeal,
        turn_step: TurnStepRef,
        route: StreamStepRoute,
        continue_loop: bool,
    ) -> Self {
        Self {
            turn_step,
            route,
            continue_loop,
        }
    }

    pub fn turn_step(&self) -> &TurnStepRef {
        &self.turn_step
    }

    pub fn route(&self) -> StreamStepRoute {
        self.route
    }

    pub fn continue_loop(&self) -> bool {
        self.continue_loop
    }

    pub fn into_parts(self) -> StreamStepRouteParts {
        StreamStepRouteParts {
            turn_step: self.turn_step,
            route: self.route,
            continue_loop: self.continue_loop,
        }
    }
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
#[allow(clippy::large_enum_variant)]
pub enum ReviewAcceptanceDecision {
    Allowed {
        verified_receipt: Option<ReviewReceipt>,
    },
    Denied {
        kind: ReviewAcceptanceFailureKind,
        reason: String,
    },
}

/// Inputs for minting an `AdmittedReviewAcceptance` inside `ha-operators/src/subjects/`.
pub struct AdmittedReviewAcceptanceInput {
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub current_delivery_version: u64,
    pub decision: ReviewAcceptanceDecision,
}

/// Owned fields extracted from `AdmittedReviewAcceptance` via `into_parts`.
pub struct ReviewAcceptanceParts {
    pub subject_label: String,
    pub target_task_id: Option<String>,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub current_delivery_version: u64,
    pub decision: ReviewAcceptanceDecision,
}

/// Final adjudicated review acceptance port produced by `S5_REVIEW_ACCEPTANCE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedReviewAcceptance {
    subject_label: String,
    target_task_id: Option<String>,
    delivery_outcome: Option<DeliveryOutcome>,
    current_delivery_version: u64,
    decision: ReviewAcceptanceDecision,
}

impl AdmittedReviewAcceptance {
    pub fn mint(_seal: SubjectMintSeal, input: AdmittedReviewAcceptanceInput) -> Self {
        Self {
            subject_label: input.subject_label,
            target_task_id: input.target_task_id,
            delivery_outcome: input.delivery_outcome,
            current_delivery_version: input.current_delivery_version,
            decision: input.decision,
        }
    }

    pub fn subject_label(&self) -> &str {
        &self.subject_label
    }

    pub fn target_task_id(&self) -> Option<&str> {
        self.target_task_id.as_deref()
    }

    pub fn delivery_outcome(&self) -> Option<DeliveryOutcome> {
        self.delivery_outcome
    }

    pub fn current_delivery_version(&self) -> u64 {
        self.current_delivery_version
    }

    pub fn decision(&self) -> &ReviewAcceptanceDecision {
        &self.decision
    }

    pub fn is_allowed(&self) -> bool {
        matches!(self.decision, ReviewAcceptanceDecision::Allowed { .. })
    }

    pub fn into_parts(self) -> ReviewAcceptanceParts {
        ReviewAcceptanceParts {
            subject_label: self.subject_label,
            target_task_id: self.target_task_id,
            delivery_outcome: self.delivery_outcome,
            current_delivery_version: self.current_delivery_version,
            decision: self.decision,
        }
    }
}

