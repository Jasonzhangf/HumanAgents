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

use crate::{
    ConsoleAgentRole, DeliveryOutcome, JournalEntry, KernelError, ModelMessage, ReviewReceipt,
    SandboxConfig, ToolCall, ToolResult,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

fn non_empty(raw: &str, what: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{what} must not be empty"));
    }
    Ok(value.to_string())
}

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
    #[serde(default)]
    pub queued: BTreeMap<String, String>,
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
    pub workspace_cwd: Option<String>,
    pub checkpoint_count: usize,
    pub seen_journal_len: usize,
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

/// Final admitted tool execution batch produced by `S5_TOOL_EXEC_GATE`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedToolBatch {
    pub turn_step: TurnStepRef,
    pub effective_sandbox: SandboxConfig,
    pub mode: ToolBatchExecutionMode,
    pub authorized_calls: Vec<(usize, ToolCall)>,
    pub denied_results: Vec<(usize, ToolResult)>,
}

/// Typed routing outcome produced by `S5_STREAM_STEP_ROUTE` for one live stream step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamStepRoute {
    /// Abort signal received; transition `TurnOp::Abort` + `TurnOp::Finalize` and exit.
    Abort,
    /// Endpoint targets the managed AGY CLI backend; prepare if needed and run AGY branch.
    AgyBranch { needs_prepare: bool },
    /// Endpoint targets the managed Pi CLI backend; prepare if needed and run Pi branch.
    PiBranch { needs_prepare: bool },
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
        assert!(!StreamStepRoute::PiBranch { needs_prepare: true }.is_terminal());
        assert!(!StreamStepRoute::PrepareAndCompact.is_terminal());
        assert!(!StreamStepRoute::ModelCall.is_terminal());
        assert!(!StreamStepRoute::RetryBackoffOrRotate {
            reset_codec_session: false,
            reset_agy_request: false,
        }
        .is_terminal());
        assert!(!StreamStepRoute::ToolBatchContinuation.is_terminal());
    }

    #[test]
    fn inbox_notices_board_dedupe_and_confirm_receipt_roundtrip() {
        let mut notices = InboxNotices::default();
        assert!(notices.take_confirm_receipt("proj:explicit").is_none());
        assert!(notices.prepare_board("root-1", 7));
        assert!(!notices.prepare_board("root-1", 7));
        let receipt = notices
            .take_confirm_receipt("proj:explicit")
            .expect("pending receipt");
        assert_eq!(
            receipt.get("boardPresented"),
            Some(&serde_json::json!([["root-1", 7]]))
        );
        assert!(!notices.pending);
        assert!(notices.pending_board.is_empty());
        assert!(notices.board_seen.contains(&("root-1".to_string(), 7)));
    }
}
