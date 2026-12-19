//! S5 Turn Context Assembly, Live Budget Rotation & AGY Payload Planner (`S5_TURN_CONTEXT_PLAN`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! frozen cold policy tables extracted from `crates/ha-runtime/src/turn_loop/context.rs`.
//!
//! Compiled `Effect::Pure` circuits (all hot-port requests `<= 64` bytes):
//! 1. `S5TurnContextPrefixAndResumePlan`:
//!    `ResolveTurnDirectiveFromJournal -> ComposeFrozenPrefixAndHandoff -> ReconcileCachedLiveResumePrefix`
//! 2. `S5TurnContextTailProjectionPlan`:
//!    `ApplySavedHandoffTailToLive -> FoldJournalFollowupAndRuntimeNotices -> ComposeTailLayersAndDiagnosis`
//! 3. `S5StepContextBudgetPlan`:
//!    `EvaluateLiveAndFoldedWindow -> SliceCheckpointRotationWindow -> FitAuxiliaryCompactionPrompt`
//! 4. `S5AgyContextPreparationPlan`:
//!    `AppendLiveSwarmInputsAndEvaluateResume -> RenderFullAgyPayloadAndFoldIfNeeded`
//! 5. `S5CheckpointRotationCommitPlan`:
//!    `EvaluatePostRotationFinalBudget -> SplitDisplacedRetainedStepsOrPublish`

use crate::l0_shared::{L0ThresholdFold, l0_threshold_fold};
use crate::checkpoint_op::CommitCheckpointInput;
use crate::context_op::budget::{
    estimate, eval_messages_with_cursor, excerpt_work, Action, Budget, BudgetStepPlan, PlanAction,
    RotationReason, Stage, TokenCursor,
};
use crate::context_op::layers::{
    completion_boundary_for_session, input_source, resume_for_session, turn_sections, InputSource,
    Layer, Layers, Resume, FOLD_EVENT, HISTORY, RECENT_INPUTS, TURN_LAYERS,
};
use crate::context_op::{
    build_compaction_resume_instruction, build_live_turn_compaction_instruction,
    build_memory_reference_message, committed_boundary, extract_clean_human_input_text,
    folded_history, render_abandoned_branches_for_active, render_handoff_parts,
    render_history_index_only, sanitize_tool_call_pairing,
};
use crate::dag_sched_op::ManagerScopeDiagnosis;
use crate::fsm::approval_policy_op::{
    lookup_role_scope_and_tool, resolve_role_profile_id, ExecutionScopeKind,
};
use crate::fsm::object_coupling_table::SWARM_BOARD_INPUT;
use crate::fsm::{
    classify_task_input_source, ProjectSwarmConcurrencyPolicy, TaskInputSourceSpec,
};
use crate::retry_op::RetryError;
use crate::stream_fold_op::{
    agy_prompt_template, build_agy_prompt_payload, AgyPromptTemplateKind,
};
use crate::subjects::s5_turn_verification::{
    classify_board_delivery, evaluate_board_delivery_resolution, BoardBatchOutcome,
    BoardDeliveryResolutionRequest,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    committed_input_seq, committed_notice_seq, CachedLiveTurnContext, CheckpointData,
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, InboxNotices, JournalEntry,
    KernelError, MessageRole, ModelMessage, ReusableAgySessionSnapshot, SubagentRole, TaskSnapshot,
    TurnCheckpointTail,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

// ---------------------------------------------------------------------------
// 1. Frozen Cold Policy Tables (replaceable in unit/blackbox tests)
// ---------------------------------------------------------------------------

/// Tunable cold policy parameters for S5 turn context assembly, rotation, and diagnosis rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnContextPolicyTable {
    pub recent_inputs_cap: usize,
    pub diagnosis_anomaly_cap: usize,
    pub diagnosis_runnable_cap: usize,
    pub rotation_short_summary_chars: usize,
    pub auxiliary_excerpt_ladder: &'static [usize],
    pub legacy_wake_notice: &'static str,
}

/// Default auxiliary summary excerpt character ladder when rotation summary exceeds auxiliary window.
pub const DEFAULT_AUXILIARY_EXCERPT_LADDER: &[usize] = &[8192, 4096, 2048, 1024, 512, 256, 128];

/// Canonical notice replacing pre-typed legacy mail wake bodies in live context.
pub const LEGACY_WAKE_NOTICE: &str =
    "收到协作消息。请用 comm.inbox(includeRead=true) 查看原文。";

// Policy defaults for TurnContextPolicy (single constant struct; not a row table).
pub const DEFAULT_TURN_CONTEXT_POLICY_TABLE: TurnContextPolicyTable = TurnContextPolicyTable {
    recent_inputs_cap: RECENT_INPUTS,
    diagnosis_anomaly_cap: 10,
    diagnosis_runnable_cap: 8,
    rotation_short_summary_chars: 240,
    auxiliary_excerpt_ladder: DEFAULT_AUXILIARY_EXCERPT_LADDER,
    legacy_wake_notice: LEGACY_WAKE_NOTICE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotationReasonLabelRow {
    pub reason: RotationReason,
    pub process_label_zh: &'static str,
}

// @table:decisions object=CheckpointRotationReasonLabel module=s5_turn_context_plan
pub const ROTATION_REASON_LABEL_TABLE: &[RotationReasonLabelRow] = &[
    RotationReasonLabelRow {
        reason: RotationReason::ContextThresholdExceeded,
        process_label_zh: "上下文达到阈值自动压成 Checkpoint",
    },
    RotationReasonLabelRow {
        reason: RotationReason::PeriodicStepInterval,
        process_label_zh: "达到固定步数周期自动压成 Checkpoint",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyExecutionScopeReadonlyRow {
    pub scope: ExecutionScopeKind,
    pub is_readonly: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanInputPlacement {
    FoldIntoCheckpointTimeline,
    AppendToLiveTail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HumanInputPlacementRow {
    pub is_absorbed_by_checkpoint: bool,
    pub placement: HumanInputPlacement,
}

// @table:decisions object=TurnContext module=s5_turn_context
pub const HUMAN_INPUT_TIMELINE_PLACEMENT_TABLE: &[HumanInputPlacementRow] = &[
    HumanInputPlacementRow {
        is_absorbed_by_checkpoint: true,
        placement: HumanInputPlacement::FoldIntoCheckpointTimeline,
    },
    HumanInputPlacementRow {
        is_absorbed_by_checkpoint: false,
        placement: HumanInputPlacement::AppendToLiveTail,
    },
];

pub fn evaluate_human_input_timeline_placement(
    is_absorbed_by_checkpoint: bool,
) -> Result<HumanInputPlacement, String> {
    Ok(appsdk_table_engine::find_rule(HUMAN_INPUT_TIMELINE_PLACEMENT_TABLE, |row| {
        row.is_absorbed_by_checkpoint == is_absorbed_by_checkpoint
    })
    .map_err(|code| code.to_string())?
    .ok_or_else(|| "missing human input timeline placement rule".to_string())?
    .placement)
}

// @table:decisions object=AgyExecutionScopeReadonly module=s5_turn_context_plan
pub const AGY_EXECUTION_SCOPE_READONLY_TABLE: &[AgyExecutionScopeReadonlyRow] = &[
    AgyExecutionScopeReadonlyRow {
        scope: ExecutionScopeKind::ReadOnly,
        is_readonly: true,
    },
    AgyExecutionScopeReadonlyRow {
        scope: ExecutionScopeKind::Global,
        is_readonly: true,
    },
    AgyExecutionScopeReadonlyRow {
        scope: ExecutionScopeKind::MemoryRootOnly,
        is_readonly: true,
    },
    AgyExecutionScopeReadonlyRow {
        scope: ExecutionScopeKind::ProjectWorkspace,
        is_readonly: false,
    },
    AgyExecutionScopeReadonlyRow {
        scope: ExecutionScopeKind::WriteScopeOrWorkspace,
        is_readonly: false,
    },
    AgyExecutionScopeReadonlyRow {
        scope: ExecutionScopeKind::DesignDocOnly,
        is_readonly: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmPrefixLockStrategy {
    ExactPrefix,
    DetectLockedBase,
    NoMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarmPrefixLockPolicyRow {
    pub exact_prefix_match: bool,
    pub shared_main: Option<bool>,
    pub has_inbox: Option<bool>,
    pub same_system: Option<bool>,
    pub strategy: WarmPrefixLockStrategy,
}

// @table:decisions object=WarmPrefixLockPolicy module=s5_turn_context_plan
pub const WARM_PREFIX_LOCK_POLICY_TABLE: &[WarmPrefixLockPolicyRow] = &[
    WarmPrefixLockPolicyRow {
        exact_prefix_match: true,
        shared_main: None,
        has_inbox: None,
        same_system: None,
        strategy: WarmPrefixLockStrategy::ExactPrefix,
    },
    WarmPrefixLockPolicyRow {
        exact_prefix_match: false,
        shared_main: Some(true),
        has_inbox: None,
        same_system: None,
        strategy: WarmPrefixLockStrategy::DetectLockedBase,
    },
    WarmPrefixLockPolicyRow {
        exact_prefix_match: false,
        shared_main: Some(false),
        has_inbox: Some(true),
        same_system: Some(true),
        strategy: WarmPrefixLockStrategy::DetectLockedBase,
    },
    WarmPrefixLockPolicyRow {
        exact_prefix_match: false,
        shared_main: Some(false),
        has_inbox: Some(true),
        same_system: Some(false),
        strategy: WarmPrefixLockStrategy::NoMatch,
    },
    WarmPrefixLockPolicyRow {
        exact_prefix_match: false,
        shared_main: Some(false),
        has_inbox: Some(false),
        same_system: None,
        strategy: WarmPrefixLockStrategy::NoMatch,
    },
];

// ---------------------------------------------------------------------------
// 2. Shared Turn Layout, Rotation & Receipt Contracts
// ---------------------------------------------------------------------------

/// Positions produced by the layer table, independent of the user's message text.
#[derive(Debug, Clone)]
pub struct TurnLayout {
    pub inbox: InboxNotices,
    pub journal_len: usize,
    pub checkpoint_count: usize,
    pub input_scan_seq: u64,
    pub frozen_len: usize,
    pub history_boundary: usize,
    pub has_handoff: bool,
    pub token_cursor: TokenCursor,
    pub retained_steps: usize,
    pub resume_prompt: Option<(String, ModelMessage)>,
    pub latest_instruction: String,
}

impl TurnLayout {
    pub fn steps_since_checkpoint(&self, messages: &[ModelMessage]) -> usize {
        messages[self.frozen_len..]
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count()
            .saturating_sub(self.retained_steps)
    }

    pub fn resume_message(&self) -> Option<&ModelMessage> {
        self.resume_prompt.as_ref().map(|(_, message)| message)
    }

    pub fn request_tokens(
        &self,
        budget: &Budget,
        messages: &[ModelMessage],
        prompt: Option<&ModelMessage>,
    ) -> usize {
        // Both prompts are transient. Neither may shift live delivery positions.
        let resume = budget.tokens_with_prompt(&[], self.resume_message()) - budget.tokens(&[]);
        budget.tokens_with_prompt(messages, prompt) + resume
    }

    pub fn take_pending_resume_checkpoint_id(&mut self) -> Option<String> {
        self.resume_prompt.take().map(|(id, _)| id)
    }

    pub fn fold_history<'a>(
        &self,
        snap: &'a TaskSnapshot,
        messages: &mut [ModelMessage],
    ) -> Option<&'a str> {
        // A rotated prefix already contains just an index and the current handoff.
        // The stream loop's original snapshot predates that handoff.
        if self.has_handoff || self.frozen_len == 0 {
            return None;
        }
        let target = messages.get_mut(self.frozen_len - 1)?;
        if !target.content.contains("## 历史对话引用") {
            return None;
        }
        let (id, history) = folded_history(&snap.checkpoints, self.history_boundary)?;
        target.content = history;
        Some(id)
    }
}

#[derive(Debug, Clone)]
pub struct PendingCheckpointRotation {
    pub before: usize,
    pub through: Option<String>,
    pub reason: RotationReason,
    pub retained_steps: usize,
    pub retained: Vec<ModelMessage>,
}

#[derive(Debug, Clone)]
pub enum StepBudgetPlan {
    Normal { folded: bool },
    RotateCheckpoint(PendingCheckpointRotation),
}

#[derive(Debug, Clone)]
pub enum RotationResult {
    ExpandSummary(PendingCheckpointRotation),
    Published(Vec<ModelMessage>, TurnLayout),
}

/// Verified `turn.compacted` journal event payload produced by pure fold/rotation budget planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldCommitReceipt {
    pub event_kind: &'static str,
    pub payload: BTreeMap<String, Value>,
}

/// Pre-resolved live swarm input payload gathered from the task journal + board store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreloadedSwarmPayload {
    PlainText(String),
    BoardSingle {
        recipient: String,
        root: String,
        seq: u64,
        content: String,
    },
    BoardBatch {
        recipient: String,
        root_id: String,
        through: u64,
        batch_reaches_through: bool,
        posts: Vec<(u64, String)>,
    },
}

/// One live-delivery `task.input` entry preloaded for pure budget/AGY window fitting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreloadedSwarmInputEntry {
    pub seq: u64,
    pub ts: String,
    pub model_tag_zh: &'static str,
    pub is_directed: bool,
    pub payload: PreloadedSwarmPayload,
}

// ---------------------------------------------------------------------------
// 3. Pure Helpers (Legacy Mail Wake, Input Source, Journal Cursors, AGY Formatting)
// ---------------------------------------------------------------------------

pub fn context_retry_error(code: &str, message: impl Into<String>) -> RetryError {
    RetryError {
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

pub fn lookup_rotation_reason_label(reason: RotationReason) -> &'static str {
    appsdk_table_engine::find_rule(ROTATION_REASON_LABEL_TABLE, |r| r.reason == reason).expect("unique table rule")
        .map(|r| r.process_label_zh)
        .unwrap_or("上下文达到阈值自动压成 Checkpoint")
}

pub fn resolve_agy_role_readonly_pure(
    holder: &str,
    subagent_role: Option<SubagentRole>,
    is_design_member: bool,
    has_write_scope: bool,
) -> bool {
    let profile = resolve_role_profile_id(
        ConsoleAgentRole::from_agent_key(holder),
        subagent_role,
        is_design_member,
        has_write_scope,
    );
    let exec_scope = lookup_role_scope_and_tool(profile).execution_scope;
    appsdk_table_engine::find_rule(AGY_EXECUTION_SCOPE_READONLY_TABLE, |r| r.scope == exec_scope).expect("unique table rule")
        .map(|r| r.is_readonly)
        .unwrap_or(false)
}

/// Decodes base64 AGY image attachments in memory, returning `(file_name, raw_bytes, formatted_note)`
/// per attachment without touching the filesystem.
pub fn decode_agy_image_attachments_pure(
    dir_display: &str,
    msg_idx: usize,
    images: &[ha_types::ImageAttachment],
) -> Result<Vec<(String, Vec<u8>, String)>, RetryError> {
    let mut out = Vec::with_capacity(images.len());
    for (img_idx, img) in images.iter().enumerate() {
        let (ext, b64) = crate::subjects::s5_turn_verification::parse_agy_image_attachment(
            &img.mime_type,
            &img.data_url,
        )
        .map_err(|err| context_retry_error("context.agy_images", err))?;
        let bytes = ha_types::base64_decode(b64).map_err(|err| {
            context_retry_error("context.agy_images", format!("图片附件 base64 解码失败：{err}"))
        })?;
        let file_name = format!("msg-{msg_idx}-img-{img_idx}.{ext}");
        let full_display = format!("{}/{file_name}", dir_display.trim_end_matches('/'));
        let line = format_agy_staged_image_line_pure(&full_display, &img.mime_type, img.name.as_deref());
        out.append(&mut vec![(file_name, bytes, line)]);
    }
    Ok(out)
}

/// Builds the `task.failed` journal payload for context preparation failures.
pub fn build_context_failure_event_pure(reason: &RetryError) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("code".into(), json!(reason.code)),
        ("message".into(), json!(reason.message)),
        ("retryable".into(), json!(reason.retryable)),
    ])
}

pub fn format_agy_staged_image_line_pure(
    path_display: &str,
    mime_type: &str,
    raw_name: Option<&str>,
) -> String {
    let name_part = raw_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!(", {n}"))
        .unwrap_or_default();
    format!(
        "[用户附带图片：{path_display} ({mime_type}{name_part})，请使用工具读取该图片文件查看内容]"
    )
}

pub fn build_fold_commit_receipt_pure(
    snap: &TaskSnapshot,
    history_boundary: usize,
    has_handoff: bool,
    before: usize,
    after: usize,
    through: Option<&str>,
) -> FoldCommitReceipt {
    let effective_through = through.or_else(|| {
        history_boundary
            .checked_sub(1)
            .and_then(|idx| snap.checkpoints.get(idx))
            .map(|c| c.checkpoint_id.as_str())
    });
    let mut receipt = BTreeMap::from([
        ("estimatedTokensBefore".into(), json!(before)),
        ("estimatedTokensAfter".into(), json!(after)),
        ("hasHandoff".into(), json!(has_handoff)),
    ]);
    if let Some(id) = effective_through {
        receipt.insert("historyThroughId".into(), json!(id));
    }
    FoldCommitReceipt {
        event_kind: FOLD_EVENT,
        payload: receipt,
    }
}

pub fn task_input_spec(entry: &JournalEntry) -> Result<&'static TaskInputSourceSpec, KernelError> {
    let source = classify_board_delivery(
        entry.data.get("source").and_then(Value::as_str),
        entry.data.get("deliveryEventId").and_then(Value::as_str),
    )
    .map(|_| SWARM_BOARD_INPUT)
    .or_else(|| entry.data.get("source").and_then(Value::as_str));
    classify_task_input_source(
        source,
        entry.data.get("isSteer") == Some(&Value::Bool(true)),
        entry.data.get("isAnswer") == Some(&Value::Bool(true)),
    )
}

/// Only snapshots predating typed inbox progress contained these generated envelopes.
pub fn legacy_inbox_notice_pure(msg: &ModelMessage) -> bool {
    if msg.role != MessageRole::User
        || !msg.images.is_empty()
        || msg.tool_call_id.is_some()
        || !msg.tool_calls.is_empty()
    {
        return false;
    }
    let text = &msg.content;
    text.strip_prefix("<unread-inbox count=\"")
        .and_then(|s| s.split_once("\">\n- [来自 "))
        .is_some_and(|(count, body)| {
            count.parse::<usize>().is_ok() && body.ends_with("\n</unread-inbox>")
        })
        || (text.starts_with("<swarm-updates>\n## Swarm 异步回调与通知（共 ")
            && text.ends_with("\n</swarm-updates>"))
}

/// Fast zero-IO precheck returning `true` only when `journal_entries` contains at least one
/// candidate `comm_send` / `收到消息唤醒：` envelope that could match a legacy mail wake.
/// Lets runtime skip `comm_inbox_history` disk replay on normal modern turns.
pub fn journal_needs_legacy_mail_history(
    snap_directive: &str,
    recipient: &str,
    journal_entries: &[JournalEntry],
) -> bool {
    let looks_like_envelope = |text: &str, created: bool| -> bool {
        let trimmed = text.trim();
        let envelope = if !created && trimmed.starts_with("[复用") {
            let Some((_, inner)) = trimmed.split_once("]\n") else {
                return false;
            };
            inner
        } else {
            trimmed
        };
        envelope.starts_with("[来自 ") && envelope.contains("]\n")
    };
    let directive_is_envelope = looks_like_envelope(snap_directive, true);
    for entry in journal_entries {
        match entry.kind.as_str() {
            "task.created" if directive_is_envelope => {
                if entry.data.get("agentKey").and_then(Value::as_str) == Some(recipient)
                    && entry.data.get("creatorId").and_then(Value::as_str) != Some("user")
                    && entry
                        .data
                        .get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.starts_with("收到消息唤醒："))
                {
                    return true;
                }
            }
            "task.input" => {
                if entry.data.get("source").and_then(Value::as_str) == Some("comm_send")
                    && entry.data.get("isHumanOrigin") != Some(&Value::Bool(true))
                    && entry
                        .data
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| looks_like_envelope(text, false))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Old wakeups did not persist a mail ID. Require an exact reconstruction from a prior inbound message.
pub fn legacy_mail_wake_pure(
    entry: &JournalEntry,
    text: &str,
    recipient: &str,
    mail_history: &[JournalEntry],
) -> bool {
    let field = |key: &str| entry.data.get(key).and_then(Value::as_str);
    let created = entry.kind == "task.created";
    if created {
        if field("agentKey") != Some(recipient)
            || field("creatorId") == Some("user")
            || !field("title").is_some_and(|t| t.starts_with("收到消息唤醒："))
        {
            return false;
        }
    } else if entry.kind != "task.input"
        || field("source") != Some("comm_send")
        || entry.data.get("isHumanOrigin") == Some(&Value::Bool(true))
    {
        return false;
    }
    let envelope = if !created && text.starts_with("[复用") {
        let Some((_, inner)) = text.split_once("]\n") else {
            return false;
        };
        inner
    } else {
        text
    };
    if !envelope.starts_with("[来自 ") || !envelope.contains("]\n") {
        return false;
    }
    mail_history.iter().any(|mail| {
        let get = |key: &str| mail.data.get(key).and_then(Value::as_str);
        if mail.kind != "comm.message" || get("to") != Some(recipient) || mail.ts > entry.ts {
            return false;
        }
        let (Some(from), Some(subject), Some(body)) = (get("from"), get("subject"), get("body"))
        else {
            return false;
        };
        if envelope != format!("[来自 {from} · {subject}]\n{body}").trim() {
            return false;
        }
        let title = format!("收到消息唤醒：{subject}");
        if created {
            field("title") == Some(title.as_str())
        } else {
            text == envelope
                || ["复用唯一显式主 Session", "复用/唤醒隐式 Session"]
                    .iter()
                    .any(|tag| text == format!("[{tag} · {title}]\n{envelope}"))
        }
    })
}

/// Collects child task IDs referenced by `provider.escalation` journal entries so runtime can
/// resolve their live failure states before running the pure tail projection chip.
pub fn collect_provider_escalation_child_ids(journal_entries: &[JournalEntry]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in journal_entries {
        if input_source(&entry.kind) == Some(InputSource::Provider) {
            if let Some(cid) = entry
                .data
                .get("childTaskId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if seen.insert(cid.to_string()) {
                    out.push(cid.to_string());
                }
            }
        }
    }
    out
}

/// Pure cursor computation clamping `seen_journal_len` at the first unconsumed inbound event
/// at or after `consumed_journal_len`.
pub fn compute_next_seen_journal_len_pure(
    entries: &[JournalEntry],
    consumed_journal_len: usize,
) -> usize {
    let start = consumed_journal_len.min(entries.len());
    entries[start..]
        .iter()
        .position(|e| input_source(&e.kind).is_some())
        .map(|rel| start + rel)
        .unwrap_or(entries.len())
}

/// Pure check returning `true` iff an external inbound event arrived after the latest
/// `task.started` entry and has not been presented in a confirmed model step.
pub fn has_unconsumed_midturn_input_pure(entries: &[JournalEntry], immediate_only: bool) -> bool {
    let last_started_seq = entries
        .iter()
        .rev()
        .find(|e| e.kind == "task.started")
        .map(|e| e.seq)
        .unwrap_or(0);
    let presented_live = committed_input_seq(entries);
    let presented_notice = committed_notice_seq(entries);
    entries.iter().any(|e| match input_source(&e.kind) {
        None => false,
        Some(InputSource::Input) => match task_input_spec(e) {
            Ok(spec) => {
                let unconsumed = if spec.live_delivery {
                    e.seq > presented_live
                } else if spec.is_human_origin {
                    e.seq > last_started_seq
                } else {
                    e.seq > last_started_seq && e.seq > presented_notice
                };
                unconsumed && (!immediate_only || !spec.coalesce_notification)
            }
            Err(_) => e.seq > last_started_seq,
        },
        Some(InputSource::Wake) => e.seq > last_started_seq && e.seq > presented_notice,
        Some(InputSource::Provider) => e.seq > last_started_seq,
    })
}

/// Pure live swarm-input appender enforcing `Stage::Live` token budget and board delivery dedupe.
pub fn append_preloaded_swarm_inputs_pure(
    task_id: &str,
    entries: &[PreloadedSwarmInputEntry],
    tail_last_seq: Option<u64>,
    layout: &mut TurnLayout,
    messages: &mut Vec<ModelMessage>,
    budget: &Budget,
    prompt: Option<&ModelMessage>,
) -> Result<usize, KernelError> {
    let mut used = None;
    let mut leading = None;
    for entry in entries {
        if entry.seq <= layout.inbox.task_input_seq {
            continue;
        }
        let resolved_items: Vec<(Option<(String, u64)>, String)> = match &entry.payload {
            PreloadedSwarmPayload::PlainText(text) => vec![(None, text.clone())],
            PreloadedSwarmPayload::BoardSingle {
                recipient,
                root,
                seq,
                content,
            } => {
                evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                    task_id: task_id.to_string(),
                    delivery_task_id: recipient.clone(),
                    batch_reaches_through: true,
                    through_already_seen: false,
                })
                .map_err(KernelError::Invalid)?;
                vec![(Some((root.clone(), *seq)), content.clone())]
            }
            PreloadedSwarmPayload::BoardBatch {
                recipient,
                root_id,
                through,
                batch_reaches_through,
                posts,
            } => {
                let through_already_seen = layout
                    .inbox
                    .board_seen
                    .contains(&(root_id.clone(), *through));
                let outcome = evaluate_board_delivery_resolution(&BoardDeliveryResolutionRequest {
                    task_id: task_id.to_string(),
                    delivery_task_id: recipient.clone(),
                    batch_reaches_through: *batch_reaches_through,
                    through_already_seen,
                })
                .map_err(KernelError::Invalid)?;
                match outcome {
                    BoardBatchOutcome::EmitBatch => posts
                        .iter()
                        .map(|(seq, digest)| (Some((root_id.clone(), *seq)), digest.clone()))
                        .collect(),
                    BoardBatchOutcome::SkipAlreadyDelivered => Vec::new(),
                    BoardBatchOutcome::ErrorMissingHistory => {
                        return Err(KernelError::Invalid(format!(
                            "missing Board history through #{through}"
                        )));
                    }
                }
            }
        };

        for (board, content) in resolved_items {
            if board
                .as_ref()
                .is_some_and(|key| layout.inbox.board_seen.contains(key))
            {
                continue;
            }
            let mut layers = Layers::default();
            layers.put(
                Layer::Internal,
                format!(
                    "<task-inputs>\n[{} @ {}]\n{content}\n</task-inputs>",
                    entry.model_tag_zh, entry.ts
                ),
                vec![],
            );
            let row = layers.compose(TURN_LAYERS, vec![]);
            let cost = budget.tokens(&row) - budget.tokens(&[]);
            let total = used.get_or_insert_with(|| layout.request_tokens(budget, messages, prompt));
            if budget.decide(Stage::Live, *total + cost) != Action::Send {
                layout.input_scan_seq = entry.seq.saturating_sub(1);
                return Ok(if layout.inbox.pending_task_inputs {
                    0
                } else {
                    cost
                });
            }
            if let Some((root, seq)) = board {
                layout.inbox.prepare_board(&root, seq);
            } else {
                layout.inbox.pending_task_inputs = true;
                if entry.is_directed {
                    layout.inbox.directed_positions.push(messages.len());
                }
            }
            if *leading
                .get_or_insert_with(|| !messages.iter().any(|m| m.role == MessageRole::Assistant))
            {
                layout.inbox.leading.push(messages.len());
            }
            messages.extend(row);
            *total += cost;
        }
        layout.inbox.task_input_seq = entry.seq;
        layout.inbox.pending = true;
    }
    if let Some(last_seq) = tail_last_seq {
        layout.input_scan_seq = last_seq;
    }
    Ok(0)
}

/// Validates a model-produced live checkpoint rotation summary and constructs `CommitCheckpointInput`.
pub fn prepare_rotated_checkpoint_draft_input_pure(
    policy: &TurnContextPolicyTable,
    summary_tokens: usize,
    budget_trigger: usize,
    turn_count: u64,
    task_title: &str,
    reason: RotationReason,
    turn_file_changes: &[FileChangeRecord],
    summary_text: &str,
) -> Result<CommitCheckpointInput, RetryError> {
    let trimmed = summary_text.trim();
    if trimmed.is_empty() {
        return Err(context_retry_error(
            "context.budget.empty_handoff",
            "轮内阶段总结为空",
        ));
    }
    if summary_tokens >= budget_trigger {
        return Err(context_retry_error(
            "context.budget",
            format!(
                "模型输出的阶段总结 {summary_tokens} tokens 未低于触发线 {budget_trigger}"
            ),
        ));
    }
    let reason_label = lookup_rotation_reason_label(reason);
    let max_chars = policy.rotation_short_summary_chars.max(2);
    let short_summary: String = if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars - 1).collect();
        s.push('…');
        s
    };
    Ok(CommitCheckpointInput {
        outcome: "continued".into(),
        summary: short_summary.clone(),
        turn_count,
        compressed: Some(CompressedCheckpoint {
            summary: short_summary,
            purpose: Some(format!("阶段进展：{task_title}")),
            process: Some(reason_label.into()),
            result: Some(trimmed.to_string()),
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            file_changes: turn_file_changes.to_vec(),
        }),
        recovery_state: None,
    })
}

// ---------------------------------------------------------------------------
// 4. Chip #1: S5TurnContextPrefixAndResumePlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5TurnContextPrefixAndResumePlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnContextPrefixRequest {
    pub has_candidate_tail: bool,
}

pub struct TurnContextPrefixContext<'a> {
    pub policy: &'a TurnContextPolicyTable,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub role: ConsoleAgentRole,
    pub journal_entries: &'a [JournalEntry],
    pub static_system_prompt: String,
    pub memory_prompt: Option<String>,
    pub persona_prompt: Option<String>,
    pub mail_history: &'a [JournalEntry],
    pub cached_live: Option<CachedLiveTurnContext>,
}

#[derive(Debug, Clone)]
pub struct ResolvedTurnDirectivePort {
    pub has_candidate_tail: bool,
    pub directive: String,
}

#[derive(Debug, Clone)]
pub struct ComposedPrefixAndHandoffPort {
    pub has_candidate_tail: bool,
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub handoff: Option<CheckpointData>,
}

#[derive(Debug, Clone)]
pub struct AdmittedTurnContextPrefixPlan {
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub journal_scan_start: usize,
    pub resumed_live: bool,
    pub handoff_tail_load: Option<(CheckpointData, bool)>,
}

fn resolve_turn_directive_from_journal(
    ctx: &TurnContextPrefixContext<'_>,
    req: TurnContextPrefixRequest,
) -> Result<ResolvedTurnDirectivePort, String> {
    let recipient = ctx.snap.agent_key.as_deref().unwrap_or(ctx.holder);
    let directive_source = ctx.journal_entries.iter().find(|e| {
        let key = match e.kind.as_str() {
            "task.created" | "task.updated" => "directive",
            "task.input" => "text",
            _ => return false,
        };
        e.data
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    });
    let is_live_input_directive = directive_source
        .filter(|e| {
            e.kind == "task.input"
                && e.data.get("text").and_then(Value::as_str) == Some(ctx.snap.directive.as_str())
        })
        .map(task_input_spec)
        .transpose()
        .map_err(|e| e.to_string())?
        .is_some_and(|spec| spec.live_delivery);

    let directive = if is_live_input_directive {
        String::new()
    } else if directive_source.is_some_and(|e| {
        let key = if e.kind == "task.input" {
            "text"
        } else {
            "directive"
        };
        e.data.get(key).and_then(Value::as_str) == Some(ctx.snap.directive.as_str())
            && legacy_mail_wake_pure(e, ctx.snap.directive.trim(), recipient, ctx.mail_history)
    }) {
        ctx.policy.legacy_wake_notice.to_owned()
    } else {
        ctx.snap.directive.clone()
    };

    Ok(ResolvedTurnDirectivePort {
        has_candidate_tail: req.has_candidate_tail,
        directive,
    })
}

fn compose_frozen_prefix_and_handoff(
    ctx: &TurnContextPrefixContext<'_>,
    resolved: ResolvedTurnDirectivePort,
) -> Result<ComposedPrefixAndHandoffPort, String> {
    let (prefix_rules, _) = turn_sections();
    let mut layers = Layers::default();
    layers.put(Layer::System, ctx.static_system_prompt.clone(), vec![]);
    if ctx.snap.subagent_role.is_none() {
        if let Some(ref memory) = ctx.memory_prompt {
            if let Some(message) = build_memory_reference_message(memory) {
                layers.put(Layer::Memory, message, vec![]);
            }
        }
        if let Some(ref persona) = ctx.persona_prompt {
            layers.put(Layer::Persona, persona.clone(), vec![]);
        }
    }
    layers.put(
        Layer::Directive,
        resolved.directive.clone(),
        ctx.snap.images.clone(),
    );
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        &ctx.snap.checkpoints,
        ctx.snap.active_checkpoint_id.as_deref(),
    );
    let spine_owned: Vec<CheckpointData> =
        lineage.active_spine.iter().copied().cloned().collect();
    // The default expanded window is `HISTORY.recent` rows: older checkpoint detail is indexed only,
    // which keeps the frozen prefix stable. A pressure fold can still commit a smaller boundary.
    let history_boundary = committed_boundary(&spine_owned, ctx.journal_entries)
        .max(spine_owned.len().saturating_sub(HISTORY.recent));
    let (history, handoff) = if resolved.has_candidate_tail {
        let current = ctx
            .snap
            .active_checkpoint_id
            .as_deref()
            .and_then(|aid| {
                ctx.snap
                    .checkpoints
                    .iter()
                    .find(|c| c.checkpoint_id == aid)
            })
            .or(ctx.snap.checkpoint.as_ref())
            .ok_or_else(|| "prepared handoff missing checkpoint".to_string())?;
        let (history, _) =
            render_handoff_parts(&ctx.snap.checkpoints, current, ctx.journal_entries);
        (history, Some(current.clone()))
    } else {
        let (h, c) = render_history_index_only(
            &ctx.snap.checkpoints,
            ctx.snap.active_checkpoint_id.as_deref(),
            history_boundary,
            ctx.journal_entries,
        );
        (h, c.cloned())
    };
    let has_handoff = handoff.is_some();
    if let Some(message) = history {
        layers.put(Layer::Checkpoints, message, vec![]);
    }
    let messages = layers.compose(prefix_rules, vec![]);
    let inbox =
        InboxNotices::from_journal(ctx.journal_entries, ctx.holder).map_err(|e| e.to_string())?;
    let layout = TurnLayout {
        inbox,
        journal_len: ctx.journal_entries.len(),
        checkpoint_count: ctx.snap.checkpoints.len(),
        input_scan_seq: 0,
        frozen_len: messages.len(),
        history_boundary,
        has_handoff,
        token_cursor: Default::default(),
        retained_steps: 0,
        resume_prompt: None,
        latest_instruction: resolved.directive,
    };
    Ok(ComposedPrefixAndHandoffPort {
        has_candidate_tail: resolved.has_candidate_tail,
        messages,
        layout,
        handoff,
    })
}

const DYNAMIC_TAIL_WRAPPERS: &[&str] = &[
    "<runtime-inputs>",
    "<latest-user-decisions",
    "<runtime-executor-notice",
    "<runtime-provider-notice",
    "<manager-scope-diagnosis",
    "<manager-delivery-rejection",
    "<swarm-updates>",
    "<project-swarm-concurrency",
    "<step-clock-anchor>",
];

// Compile-time invariant: warm KV-cache prefix lock must always stop before
// dynamic concurrency and clock wrappers.
const _: () = {
    let mut found_concurrency = false;
    let mut found_clock = false;
    let mut i = 0;
    while i < DYNAMIC_TAIL_WRAPPERS.len() {
        let b = DYNAMIC_TAIL_WRAPPERS[i].as_bytes();
        if b.len() == b"<project-swarm-concurrency".len() && b[1] == b'p' {
            found_concurrency = true;
        }
        if b.len() == b"<step-clock-anchor>".len() && b[1] == b's' && b[2] == b't' {
            found_clock = true;
        }
        i += 1;
    }
    assert!(found_concurrency && found_clock);
};

fn is_dynamic_tail_wrapper(content: &str) -> bool {
    appsdk_table_engine::find_rule(DYNAMIC_TAIL_WRAPPERS, |prefix| content.starts_with(*prefix))
        .expect("unique table rule")
        .is_some()
}

fn detect_locked_base_prefix_len(
    messages: &[ModelMessage],
    inbox: Option<&InboxNotices>,
) -> Option<usize> {
    if messages.first().map(|m| m.role) != Some(MessageRole::System) {
        return None;
    }
    let (prefix_rules, _) = turn_sections();
    let max_prefix_len = messages.len().min(prefix_rules.len());
    let mut len = 1usize;
    while len < max_prefix_len {
        let msg = &messages[len];
        if msg.role != MessageRole::User {
            break;
        }
        if let Some(inbox) = inbox {
            if inbox.leading.contains(&len)
                || inbox.rebuilt_positions.contains(&len)
                || inbox.directed_positions.contains(&len)
            {
                break;
            }
        }
        if is_dynamic_tail_wrapper(&msg.content) {
            break;
        }
        len += 1;
    }
    Some(len)
}

fn reconcile_cached_live_resume_prefix(
    ctx: &TurnContextPrefixContext<'_>,
    mut prefix: ComposedPrefixAndHandoffPort,
) -> Result<AdmittedTurnContextPrefixPlan, String> {
    let mut journal_scan_start = 0;
    let mut live = Vec::new();
    let mut resumed_live = false;

    if !prefix.has_candidate_tail {
        if let Some(mut cached) = ctx.cached_live.clone() {
            let owner = crate::fsm::effective_runtime_slot(ctx.snap);
            let shared_main = crate::fsm::lookup_role_policy_for_key(
                owner,
                ctx.snap.subagent_role,
                ctx.snap.is_design_member(),
            )
            .is_control_plane_slot
                && ctx.snap.parent_task_id.is_none();
            let seen = cached.seen_journal_len;
            let journal_len_at_start = ctx.journal_entries.len();
            let valid = cached.holder == ctx.holder
                && cached.role == ctx.role
                && cached.workspace_cwd == ctx.snap.workspace_cwd
                && !cached.messages.is_empty()
                && seen <= journal_len_at_start
                && !(prefix.layout.has_handoff
                    && ctx.journal_entries[seen..]
                        .iter()
                        .any(|e| e.kind == "checkpoint"));
            let completed = ctx
                .journal_entries
                .iter()
                .take(seen)
                .rev()
                .find_map(|entry| completion_boundary_for_session(entry, shared_main).transpose())
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            let exact_prefix_match = cached.messages.starts_with(&prefix.messages);
            let has_inbox = cached.inbox.is_some();
            let same_system = cached.messages.first() == prefix.messages.first();
            let lock_strategy = appsdk_table_engine::find_rule(WARM_PREFIX_LOCK_POLICY_TABLE, |r| {
                r.exact_prefix_match == exact_prefix_match
                    && r.shared_main.is_none_or(|v| v == shared_main)
                    && r.has_inbox.is_none_or(|v| v == has_inbox)
                    && r.same_system.is_none_or(|v| v == same_system)
            })
            .map_err(|code| code.to_string())?
            .ok_or_else(|| "missing warm prefix lock policy rule".to_string())?
            .strategy;
            let locked_prefix_len = match lock_strategy {
                WarmPrefixLockStrategy::ExactPrefix => Some(prefix.messages.len()),
                WarmPrefixLockStrategy::DetectLockedBase => {
                    detect_locked_base_prefix_len(&cached.messages, cached.inbox.as_ref())
                }
                WarmPrefixLockStrategy::NoMatch => None,
            };
            let prefix_matches = locked_prefix_len.is_some();

            match resume_for_session(
                valid,
                shared_main,
                ctx.snap.status,
                ctx.snap.stage,
                ctx.snap.archived,
                completed,
                prefix_matches,
            ) {
                Resume::Continue => {
                    let split_at = locked_prefix_len.expect("Continue requires locked_prefix_len");
                    journal_scan_start = seen;
                    resumed_live = true;
                    live = cached.messages.split_off(split_at);
                    prefix.messages = cached.messages;
                    prefix.layout.frozen_len = split_at;
                }
                Resume::Refresh => {
                    let first_assistant = cached
                        .messages
                        .iter()
                        .position(|m| m.role == MessageRole::Assistant)
                        .unwrap_or(cached.messages.len());
                    if let Some(inbox) = &mut cached.inbox {
                        let mut directed = Vec::new();
                        inbox.leading.retain_mut(|position| {
                            let Some(notice) = cached.messages[..first_assistant].get(*position)
                            else {
                                return false;
                            };
                            if notice.role != MessageRole::User {
                                return false;
                            }
                            let next = prefix.messages.len() + live.len();
                            if inbox.directed_positions.contains(position) {
                                directed.push(next);
                            }
                            *position = next;
                            live.push(notice.clone());
                            true
                        });
                        for (index, message) in
                            cached.messages.into_iter().enumerate().skip(first_assistant)
                        {
                            if inbox.rebuilt_positions.contains(&index) {
                                continue;
                            }
                            if inbox.directed_positions.contains(&index) {
                                directed.push(prefix.messages.len() + live.len());
                            }
                            live.push(message);
                        }
                        inbox.directed_positions = directed;
                        inbox.rebuilt_positions.clear();
                    } else {
                        live.extend(cached.messages.into_iter().skip(first_assistant));
                    }
                }
                Resume::Rebuild => {}
            }
            if let Some(inbox) = cached.inbox {
                if !live.is_empty() {
                    prefix.layout.inbox.merge_live(inbox);
                }
            } else {
                live.retain(|msg| !legacy_inbox_notice_pure(msg));
            }
            sanitize_tool_call_pairing(&mut live);
        }
    }

    let handoff_tail_load = prefix.handoff.map(|ckpt| {
        let restore_tail = !live.iter().any(|m| m.role == MessageRole::Assistant);
        (ckpt, restore_tail)
    });

    Ok(AdmittedTurnContextPrefixPlan {
        messages: prefix.messages,
        layout: prefix.layout,
        live,
        journal_scan_start,
        resumed_live,
        handoff_tail_load,
    })
}

/// Compile-time validated pure circuit #1: resolves turn directive, frozen prefix layers,
/// and cached `LiveTurnContext` `Continue` / `Refresh` / `Rebuild` reconciliation.
#[compile_chips(typed)]
pub fn s5_turn_context_prefix_and_resume_plan<'a>(
) -> impl CompositeChip<
    TurnContextPrefixContext<'a>,
    TurnContextPrefixRequest,
    AdmittedTurnContextPrefixPlan,
> {
    StaticChain::bind_chips(
        "S5TurnContextPrefixAndResumePlan",
        "prefix_req",
        "admitted_prefix_plan",
        [
            Chip::new(
                "ResolveTurnDirectiveFromJournal",
                "prefix_req",
                "resolved_directive",
                Effect::Pure,
                resolve_turn_directive_from_journal,
            ),
            Chip::new(
                "ComposeFrozenPrefixAndHandoff",
                "resolved_directive",
                "composed_prefix",
                Effect::Pure,
                compose_frozen_prefix_and_handoff,
            ),
            Chip::new(
                "ReconcileCachedLiveResumePrefix",
                "composed_prefix",
                "admitted_prefix_plan",
                Effect::Pure,
                reconcile_cached_live_resume_prefix,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 5. Chip #2: S5TurnContextTailProjectionPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5TurnContextTailProjectionPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnContextTailRequest {
    pub include_manager_diagnosis: bool,
}

pub struct TurnContextTailContext<'a> {
    pub policy: &'a TurnContextPolicyTable,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub journal_entries: &'a [JournalEntry],
    pub mail_history: &'a [JournalEntry],
    pub active_failed_provider_children: &'a HashSet<String>,
    pub manager_diagnosis: Option<&'a ManagerScopeDiagnosis>,
    pub project_swarm_policy: Option<ProjectSwarmConcurrencyPolicy>,
    pub prefix_plan: AdmittedTurnContextPrefixPlan,
    pub saved_tail: Option<TurnCheckpointTail>,
}

#[derive(Debug, Clone)]
pub struct HandoffTailAppliedPort {
    pub include_manager_diagnosis: bool,
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub journal_scan_start: usize,
    pub resumed_live: bool,
}

#[derive(Debug, Clone)]
pub struct FoldedJournalTailInputsPort {
    pub include_manager_diagnosis: bool,
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
    pub live: Vec<ModelMessage>,
    pub resumed_live: bool,
    pub followup_inputs: Vec<(String, Vec<ha_types::ImageAttachment>)>,
    pub internal_inputs: Vec<(String, Vec<ha_types::ImageAttachment>)>,
    pub active_provider_notices: Vec<String>,
    pub executor_notices: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AdmittedTurnContextAssembly {
    pub messages: Vec<ModelMessage>,
    pub layout: TurnLayout,
}

fn apply_saved_handoff_tail_to_live(
    ctx: &TurnContextTailContext<'_>,
    req: TurnContextTailRequest,
) -> Result<HandoffTailAppliedPort, String> {
    let messages = ctx.prefix_plan.messages.clone();
    let mut layout = ctx.prefix_plan.layout.clone();
    let mut live = ctx.prefix_plan.live.clone();
    let mut journal_scan_start = ctx.prefix_plan.journal_scan_start;

    if let Some(saved) = ctx.saved_tail.clone() {
        layout.retained_steps = saved.retained_steps;
        if saved.prompt_pending {
            let content =
                build_compaction_resume_instruction(&saved.checkpoint_id, saved.retained_steps);
            layout.resume_prompt = Some((
                saved.checkpoint_id,
                ModelMessage {
                    role: MessageRole::User,
                    content,
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ));
        }
        for message in saved.tail {
            if message.role == MessageRole::User {
                layout.inbox.directed_positions.push(messages.len() + live.len());
            }
            live.push(message);
        }
    }

    // Pre-upgrade live suffix migration: rebuild mixed Board/human `<latest-user-decisions>` wrapper.
    if layout.inbox.task_input_seq == 0
        && live.iter().any(|m| {
            m.role == MessageRole::User
                && m.content.starts_with("<latest-user-decisions count=\"")
                && ctx.journal_entries.iter().any(|e| {
                    e.kind == "task.input"
                        && task_input_spec(e).is_ok_and(|s| !s.is_human_origin)
                        && m.content.contains(&format!(" @ {}]\n", e.ts))
                })
        })
    {
        live.retain(|m| {
            !(m.role == MessageRole::User
                && m.content.starts_with("<latest-user-decisions count=\"")
                && m.content.ends_with("\n</latest-user-decisions>"))
        });
        journal_scan_start = 0;
    }

    Ok(HandoffTailAppliedPort {
        include_manager_diagnosis: req.include_manager_diagnosis,
        messages,
        layout,
        live,
        journal_scan_start,
        resumed_live: ctx.prefix_plan.resumed_live,
    })
}

fn fold_journal_followup_and_runtime_notices(
    ctx: &TurnContextTailContext<'_>,
    mut state: HandoffTailAppliedPort,
) -> Result<FoldedJournalTailInputsPort, String> {
    let recipient = ctx.snap.agent_key.as_deref().unwrap_or(ctx.holder);
    let last_checkpoint_seq = ctx
        .journal_entries
        .iter()
        .rev()
        .find(|e| e.kind == "checkpoint")
        .map(|e| e.seq)
        .unwrap_or(0);
    let mut followup_inputs = Vec::new();
    let mut internal_inputs = Vec::new();
    let mut active_provider_notices = Vec::new();

    for (position, entry) in ctx.journal_entries.iter().enumerate() {
        match input_source(&entry.kind) {
            None => continue,
            Some(source)
                if position < state.journal_scan_start && source != InputSource::Input =>
            {
                continue;
            }
            Some(InputSource::Input) => {
                let spec = task_input_spec(entry).map_err(|e| e.to_string())?;
                if spec.live_delivery {
                    continue;
                }
                if !spec.is_human_origin && entry.seq <= state.layout.inbox.notice_seq {
                    continue;
                }
                let text = if spec.is_human_origin {
                    extract_clean_human_input_text(entry)
                } else {
                    entry
                        .data
                        .get("text")
                        .or_else(|| entry.data.get("directive"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                };
                // A human input is always the newest user instruction, whether or not a
                // checkpoint already absorbed it into the handoff timeline; folding only
                // decides whether it is also re-appended to the live tail.
                if spec.is_human_origin && !text.is_empty() {
                    state.layout.latest_instruction = text.to_string();
                }
                if spec.is_human_origin
                    && matches!(
                        evaluate_human_input_timeline_placement(entry.seq <= last_checkpoint_seq)?,
                        HumanInputPlacement::FoldIntoCheckpointTimeline
                    )
                {
                    continue;
                }
                let text = if !spec.is_human_origin
                    && legacy_mail_wake_pure(entry, text, recipient, ctx.mail_history)
                {
                    ctx.policy.legacy_wake_notice
                } else {
                    text
                };
                if position < state.journal_scan_start {
                    continue;
                }
                let images = entry
                    .data
                    .get("images")
                    .and_then(|v| {
                        serde_json::from_value::<Vec<ha_types::ImageAttachment>>(v.clone()).ok()
                    })
                    .unwrap_or_default();
                if !text.is_empty() || !images.is_empty() {
                    if spec.is_human_origin {
                        followup_inputs.push((
                            format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                            images,
                        ));
                    } else {
                        internal_inputs.push((
                            format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                            images,
                        ));
                        state.layout.inbox.notice_seq =
                            state.layout.inbox.notice_seq.max(entry.seq);
                        state.layout.inbox.pending = true;
                    }
                }
            }
            Some(InputSource::Wake) => {
                if entry.seq <= state.layout.inbox.notice_seq {
                    continue;
                }
                if let Some(txt) = entry
                    .data
                    .get("nudge")
                    .or_else(|| entry.data.get("directive"))
                    .and_then(Value::as_str)
                {
                    let t = txt.trim();
                    if !t.is_empty() {
                        internal_inputs
                            .push((format!("[框架自愈唤醒 @ {}]\n{}", entry.ts, t), vec![]));
                        state.layout.inbox.notice_seq =
                            state.layout.inbox.notice_seq.max(entry.seq);
                        state.layout.inbox.pending = true;
                    }
                }
            }
            Some(InputSource::Provider) => {
                let child_tid = entry
                    .data
                    .get("childTaskId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !child_tid.is_empty() && ctx.active_failed_provider_children.contains(child_tid)
                {
                    if let Some(txt) = entry.data.get("text").and_then(Value::as_str) {
                        active_provider_notices.push(txt.trim().to_string());
                    }
                }
            }
        }
    }

    let executor_notices: Vec<String> = ctx
        .snap
        .executor_notice
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != ctx.snap.directive.trim())
        .map(|t| vec![format!("[运行时阻断通知]\n{t}")])
        .unwrap_or_default();

    Ok(FoldedJournalTailInputsPort {
        include_manager_diagnosis: state.include_manager_diagnosis,
        messages: state.messages,
        layout: state.layout,
        live: state.live,
        resumed_live: state.resumed_live,
        followup_inputs,
        internal_inputs,
        active_provider_notices,
        executor_notices,
    })
}

fn compose_tail_layers_and_diagnosis(
    ctx: &TurnContextTailContext<'_>,
    mut folded: FoldedJournalTailInputsPort,
) -> Result<AdmittedTurnContextAssembly, String> {
    let (_, tail_rules) = turn_sections();
    let mut layers = Layers::default();

    let pointer_block = if folded.layout.has_handoff {
        let active_ckpt = ctx
            .snap
            .active_checkpoint_id
            .as_deref()
            .and_then(|aid| {
                ctx.snap
                    .checkpoints
                    .iter()
                    .find(|c| c.checkpoint_id == aid)
            })
            .or_else(|| {
                crate::context_op::layers::active_handoff(ctx.journal_entries)
                    .and_then(|id| ctx.snap.checkpoints.iter().rev().find(|c| c.checkpoint_id == id))
            })
            .or(ctx.snap.checkpoint.as_ref());
        active_ckpt.map(|current| {
            let (_, pointer) =
                render_handoff_parts(&ctx.snap.checkpoints, current, ctx.journal_entries);
            pointer
        })
    } else {
        render_abandoned_branches_for_active(
            &ctx.snap.checkpoints,
            ctx.snap.active_checkpoint_id.as_deref(),
        )
    };
    if let Some(pointer) = pointer_block {
        layers.put(Layer::CheckpointPointer, pointer, vec![]);
    }

    if let Some(reason) = ctx
        .snap
        .manager_rejection_reason
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        let submitted_result = ctx
            .snap
            .checkpoint
            .as_ref()
            .map(|checkpoint| {
                format!(
                    "提交事件：{}\n结果标题：{}\n结果摘要：{}\n结果详情：{}",
                    checkpoint.checkpoint_id,
                    checkpoint.title,
                    checkpoint.summary,
                    checkpoint.detail
                )
            })
            .unwrap_or_default();
        let rejection_msg = ModelMessage {
            role: MessageRole::User,
            content: format!(
                "<manager-delivery-rejection delivery-version=\"{}\">\nManager 驳回了你最近提交的结果。以下是原始提交内容和 Manager 提供的修订要求。请基于该提交继续修订；不得猜测或补写未提供的要求。\n\n<submitted-result>\n{}\n</submitted-result>\n\n<manager-reason>\n{}\n</manager-reason>\n</manager-delivery-rejection>",
                ctx.snap.delivery_version, submitted_result, reason
            ),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        if !folded.live.iter().any(|m| *m == rejection_msg) {
            folded.live.push(rejection_msg);
        }
    }

    for (layer, inputs) in [
        (Layer::Followup, folded.followup_inputs),
        (Layer::Internal, folded.internal_inputs),
    ] {
        if inputs.is_empty() {
            continue;
        }
        let start = inputs.len().saturating_sub(ctx.policy.recent_inputs_cap);
        let mut images = Vec::new();
        let mut recent = Vec::new();
        for (text, attachments) in inputs.into_iter().skip(start) {
            recent.push(text);
            images.extend(attachments);
        }
        let content = if layer == Layer::Followup {
            format!(
                "<latest-user-decisions count=\"{}\">\n以下为按时间排列的最新回复与补充指令，用户的最新决定优先。\n\n{}\n</latest-user-decisions>",
                recent.len(),
                recent.join("\n\n")
            )
        } else {
            format!("<runtime-inputs>\n{}\n</runtime-inputs>", recent.join("\n\n"))
        };
        layers.put(layer, content, images);
    }

    if !folded.executor_notices.is_empty() {
        layers.put(
            Layer::Executor,
            format!(
                "<runtime-executor-notice count=\"{}\">\n运行时阻断通知，禁止重试被拒的命令，其余工作继续推进，收口时登记待处理项。\n{}\n</runtime-executor-notice>",
                folded.executor_notices.len(),
                folded.executor_notices.join("\n\n")
            ),
            vec![],
        );
    }

    if !folded.active_provider_notices.is_empty() {
        layers.put(
            Layer::Provider,
            format!(
                "<runtime-provider-notice count=\"{}\">\n尚未收口的子任务 Provider 故障通知，不属于用户输入。\n{}\n</runtime-provider-notice>",
                folded.active_provider_notices.len(),
                folded.active_provider_notices.join("\n\n")
            ),
            vec![],
        );
    }

    if let Some(policy) = ctx.project_swarm_policy {
        let concurrency_notice = if policy.allow_multi_worker_fanout {
            format!(
                "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"{}\" maxParallelFanout=\"{}\">\n当前项目 Swarm 并发策略：总并发 {}，同时并行活跃 Worker 上限为 {} 路，请勿超出该并发上限扇出。\n</project-swarm-concurrency>",
                policy.max_concurrency,
                policy.max_parallel_fanout,
                policy.max_concurrency,
                policy.max_parallel_fanout
            )
        } else {
            format!(
                "<project-swarm-concurrency mode=\"serial\" maxConcurrency=\"{}\" maxParallelFanout=\"1\">\n当前项目已启用低并发/串行策略（总并发 {}，仅显式 Agent + 隐式 Agent 串行推进）。严禁并行扇出多个 Worker 或批量 shards；请直接单路完成或一次最多派发 1 个 Worker（多步工作请在当前 Worker 完成后再逐个派发下一步）。\n</project-swarm-concurrency>",
                policy.max_concurrency,
                policy.max_concurrency
            )
        };
        let last_emitted = folded
            .messages
            .iter()
            .rev()
            .find(|m| m.content.starts_with("<project-swarm-concurrency "));
        if !folded.resumed_live || last_emitted.is_none_or(|m| m.content != concurrency_notice) {
            layers.put(Layer::SwarmConcurrency, concurrency_notice, vec![]);
        }
    }

    if !folded.resumed_live && folded.include_manager_diagnosis {
        if let Some(diag) = ctx.manager_diagnosis {
            if !diag.anomalies.is_empty()
                || (ctx.snap.turn_count > 1 && !diag.prioritized_runnable.is_empty())
            {
                let anom_lines: Vec<String> = diag
                    .anomalies
                    .iter()
                    .take(ctx.policy.diagnosis_anomaly_cap)
                    .map(|a| {
                        format!(
                            "- [{}] {} ({:?}): {} -> {}",
                            a.kind, a.task_id, a.status, a.reason, a.recommended_action
                        )
                    })
                    .collect();
                let run_lines: Vec<String> = diag
                    .prioritized_runnable
                    .iter()
                    .take(ctx.policy.diagnosis_runnable_cap)
                    .enumerate()
                    .map(|(i, r)| {
                        format!(
                            "{}. {} ({:?}, bottleneck={}): {}",
                            i + 1,
                            r.task_id,
                            r.status,
                            r.bottleneck_score,
                            r.title
                        )
                    })
                    .collect();
                layers.put(
                    Layer::Diagnosis,
                    format!(
                        "<manager-scope-diagnosis anomalies=\"{}\" runnable=\"{}\">\n\
                        启动/恢复推理四步自检快照（请先定位状态、修复异常、再按优先级并发推进）：\n\
                        [状态统计] total={} running={} queued={} ready_for_review={} waiting={} blocked={} stopped={} failed={}\n\
                        [异常任务]\n{}\n\
                        [待执行任务排序]\n{}\n\
                        [建议并发批次] {}\n\
                        </manager-scope-diagnosis>",
                        diag.anomalies.len(),
                        diag.prioritized_runnable.len(),
                        diag.state_counts.total,
                        diag.state_counts.running,
                        diag.state_counts.queued,
                        diag.state_counts.ready_for_review,
                        diag.state_counts.waiting,
                        diag.state_counts.blocked,
                        diag.state_counts.stopped,
                        diag.state_counts.failed,
                        if anom_lines.is_empty() {
                            "无".to_string()
                        } else {
                            anom_lines.join("\n")
                        },
                        if run_lines.is_empty() {
                            "无".to_string()
                        } else {
                            run_lines.join("\n")
                        },
                        if diag.concurrent_batch_ids.is_empty() {
                            "无".to_string()
                        } else {
                            diag.concurrent_batch_ids.join(", ")
                        },
                    ),
                    vec![],
                );
            }
        }
    }

    let projected_start = folded.messages.len() + folded.live.len();
    folded.messages.extend(layers.compose(tail_rules, folded.live));
    folded
        .layout
        .inbox
        .rebuilt_positions
        .extend(projected_start..folded.messages.len());

    Ok(AdmittedTurnContextAssembly {
        messages: folded.messages,
        layout: folded.layout,
    })
}

/// Compile-time validated pure circuit #2: applies handoff checkpoint tail, folds journal
/// follow-ups / wakes / provider escalations / manager delivery rejections / scope diagnosis,
/// and composes ordered `TURN_LAYERS` tail rules.
#[compile_chips(typed)]
pub fn s5_turn_context_tail_projection_plan<'a>(
) -> impl CompositeChip<
    TurnContextTailContext<'a>,
    TurnContextTailRequest,
    AdmittedTurnContextAssembly,
> {
    StaticChain::bind_chips(
        "S5TurnContextTailProjectionPlan",
        "tail_req",
        "admitted_context_assembly",
        [
            Chip::new(
                "ApplySavedHandoffTailToLive",
                "tail_req",
                "handoff_applied",
                Effect::Pure,
                apply_saved_handoff_tail_to_live,
            ),
            Chip::new(
                "FoldJournalFollowupAndRuntimeNotices",
                "handoff_applied",
                "folded_tail_inputs",
                Effect::Pure,
                fold_journal_followup_and_runtime_notices,
            ),
            Chip::new(
                "ComposeTailLayersAndDiagnosis",
                "folded_tail_inputs",
                "admitted_context_assembly",
                Effect::Pure,
                compose_tail_layers_and_diagnosis,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 6. Chip #3: S5StepContextBudgetPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5StepContextBudgetPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepContextBudgetRequest {
    pub checkpoint_interval_steps: usize,
    pub keep_recent_steps: usize,
}

pub struct StepContextBudgetContext<'a> {
    pub policy: &'a TurnContextPolicyTable,
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub budget: &'a Budget,
    pub initial_layout: &'a TurnLayout,
    pub initial_messages: &'a [ModelMessage],
    pub prompt: Option<&'a ModelMessage>,
    pub preloaded_inputs: &'a [PreloadedSwarmInputEntry],
    pub tail_last_seq: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum LiveFoldedEvaluationPort {
    Rejected {
        code: &'static str,
        message: String,
    },
    NormalSend {
        folded: bool,
        prepared_layout: TurnLayout,
        messages: Vec<ModelMessage>,
        fold_receipt: Option<FoldCommitReceipt>,
    },
    NeedsRotation {
        keep_recent_steps: usize,
        base_len: usize,
        before_tokens: usize,
        through: Option<String>,
        reason: RotationReason,
        final_plan: BudgetStepPlan,
        messages: Vec<ModelMessage>,
    },
}

#[derive(Debug, Clone)]
pub enum SlicedRotationWindowPort {
    PassThrough(AdmittedStepContextBudgetOutcome),
    NeedsAuxiliaryFit {
        keep_recent_steps: usize,
        summary_end: usize,
        before_tokens: usize,
        through: Option<String>,
        reason: RotationReason,
        retained_steps: usize,
        retained: Vec<ModelMessage>,
        messages: Vec<ModelMessage>,
    },
}

#[derive(Debug, Clone)]
pub enum AdmittedStepContextBudgetOutcome {
    Admitted {
        plan: StepBudgetPlan,
        next_layout: Option<TurnLayout>,
        messages: Vec<ModelMessage>,
        force_stream: bool,
        clear_tools: bool,
        fold_receipt: Option<FoldCommitReceipt>,
    },
    Rejected {
        code: &'static str,
        message: String,
    },
}

fn evaluate_live_and_folded_window(
    ctx: &StepContextBudgetContext<'_>,
    req: StepContextBudgetRequest,
) -> Result<LiveFoldedEvaluationPort, String> {
    let budget_policy = ctx
        .budget
        .policy(req.checkpoint_interval_steps, req.keep_recent_steps);
    let base_len = ctx.initial_messages.len();
    let mut messages = ctx.initial_messages.to_vec();
    let mut prepared = ctx.initial_layout.clone();

    let mut deferred = match append_preloaded_swarm_inputs_pure(
        ctx.task_id,
        ctx.preloaded_inputs,
        ctx.tail_last_seq,
        &mut prepared,
        &mut messages,
        ctx.budget,
        ctx.prompt,
    ) {
        Ok(cost) => cost,
        Err(err) => {
            return Ok(LiveFoldedEvaluationPort::Rejected {
                code: "context.input_source",
                message: err.to_string(),
            });
        }
    };

    let steps_since_ckpt = ctx.initial_layout.steps_since_checkpoint(&messages[..base_len]);
    let resume_tokens = ctx
        .initial_layout
        .resume_message()
        .map_or(0, |m| ctx.budget.tokens_with_prompt(&[], Some(m)) - ctx.budget.tokens(&[]));

    let initial_plan = match eval_messages_with_cursor(
        &budget_policy,
        Stage::Live,
        prepared.token_cursor,
        false,
        prepared.frozen_len,
        steps_since_ckpt,
        ctx.budget.tools_tokens() + deferred + resume_tokens,
        &messages,
        ctx.prompt,
    ) {
        Ok(p) => p,
        Err(err) => {
            return Ok(LiveFoldedEvaluationPort::Rejected {
                code: "context.budget",
                message: err.to_string(),
            });
        }
    };
    let before = initial_plan.estimated_tokens;
    prepared.token_cursor = initial_plan.next_cursor;
    let mut folded = false;
    let mut through: Option<String> = None;
    let mut fold_receipt: Option<FoldCommitReceipt> = None;

    let final_plan = match initial_plan.action {
        PlanAction::FoldHistory => {
            through = ctx
                .initial_layout
                .fold_history(ctx.snap, &mut messages)
                .map(str::to_string);
            folded = true;
            if deferred > 0 {
                deferred = match append_preloaded_swarm_inputs_pure(
                    ctx.task_id,
                    ctx.preloaded_inputs,
                    ctx.tail_last_seq,
                    &mut prepared,
                    &mut messages,
                    ctx.budget,
                    ctx.prompt,
                ) {
                    Ok(cost) => cost,
                    Err(err) => {
                        return Ok(LiveFoldedEvaluationPort::Rejected {
                            code: "context.input_source",
                            message: err.to_string(),
                        });
                    }
                };
            }
            let recheck = match eval_messages_with_cursor(
                &budget_policy,
                Stage::Folded,
                TokenCursor::default(),
                true,
                prepared.frozen_len,
                steps_since_ckpt,
                ctx.budget.tools_tokens() + deferred + resume_tokens,
                &messages,
                ctx.prompt,
            ) {
                Ok(p) => p,
                Err(err) => {
                    return Ok(LiveFoldedEvaluationPort::Rejected {
                        code: "context.budget",
                        message: err.to_string(),
                    });
                }
            };
            prepared.token_cursor = recheck.next_cursor;
            if recheck.action == PlanAction::Send {
                if let Err(err) = ctx.budget.require_final(recheck.estimated_tokens) {
                    return Ok(LiveFoldedEvaluationPort::Rejected {
                        code: "context.budget",
                        message: err.message,
                    });
                }
                fold_receipt = Some(build_fold_commit_receipt_pure(
                    ctx.snap,
                    ctx.initial_layout.history_boundary,
                    ctx.initial_layout.has_handoff,
                    before,
                    recheck.estimated_tokens,
                    through.as_deref(),
                ));
            }
            recheck
        }
        _ => initial_plan,
    };

    match final_plan.action {
        PlanAction::Send => Ok(LiveFoldedEvaluationPort::NormalSend {
            folded,
            prepared_layout: prepared,
            messages,
            fold_receipt,
        }),
        PlanAction::RotateCheckpoint => {
            let reason = final_plan
                .reason
                .unwrap_or(RotationReason::ContextThresholdExceeded);
            Ok(LiveFoldedEvaluationPort::NeedsRotation {
                keep_recent_steps: req.keep_recent_steps,
                base_len,
                before_tokens: before,
                through,
                reason,
                final_plan,
                messages,
            })
        }
        PlanAction::Reject => Ok(LiveFoldedEvaluationPort::Rejected {
            code: "context.budget",
            message: final_plan
                .message
                .unwrap_or_else(|| "context budget rejected".into()),
        }),
        PlanAction::FoldHistory => Ok(LiveFoldedEvaluationPort::Rejected {
            code: "context.budget",
            message: "unexpected fold action after folded stage evaluation".into(),
        }),
    }
}

fn slice_checkpoint_rotation_window(
    ctx: &StepContextBudgetContext<'_>,
    eval_port: LiveFoldedEvaluationPort,
) -> Result<SlicedRotationWindowPort, String> {
    match eval_port {
        LiveFoldedEvaluationPort::Rejected { code, message } => Ok(
            SlicedRotationWindowPort::PassThrough(AdmittedStepContextBudgetOutcome::Rejected {
                code,
                message,
            }),
        ),
        LiveFoldedEvaluationPort::NormalSend {
            folded,
            prepared_layout,
            messages,
            fold_receipt,
        } => Ok(SlicedRotationWindowPort::PassThrough(
            AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::Normal { folded },
                next_layout: Some(prepared_layout),
                messages,
                force_stream: false,
                clear_tools: false,
                fold_receipt,
            },
        )),
        LiveFoldedEvaluationPort::NeedsRotation {
            keep_recent_steps,
            base_len,
            before_tokens,
            through,
            reason,
            final_plan,
            mut messages,
        } => {
            let live_end = base_len
                .max(ctx.initial_layout.frozen_len)
                .min(messages.len());
            let summary_end = final_plan
                .retain_from_idx
                .unwrap_or(live_end)
                .max(ctx.initial_layout.frozen_len)
                .min(live_end);

            let mut tail = messages.split_off(summary_end);
            tail.truncate(live_end - summary_end);
            let retained_steps = tail
                .iter()
                .filter(|m| m.role == MessageRole::Assistant)
                .count();
            let retained: Vec<ModelMessage> = tail
                .into_iter()
                .enumerate()
                .filter(|(offset, msg)| {
                    msg.role != MessageRole::User
                        || ctx
                            .initial_layout
                            .inbox
                            .directed_positions
                            .contains(&(summary_end + offset))
                })
                .map(|(_, msg)| msg)
                .collect();

            messages.push(ModelMessage {
                role: MessageRole::User,
                content: format!(
                    "{}\n\n[强制约束] 本次请求仅用于轮内压缩摘要，严禁调用任何工具（即使工具列表存在，也必须保持 tool_calls 为空），只输出纯文本压缩交接内容。",
                    build_live_turn_compaction_instruction(
                        &ctx.initial_layout.latest_instruction,
                        &ctx.snap.checkpoints,
                    )
                ),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });

            Ok(SlicedRotationWindowPort::NeedsAuxiliaryFit {
                keep_recent_steps,
                summary_end,
                before_tokens,
                through,
                reason,
                retained_steps,
                retained,
                messages,
            })
        }
    }
}

fn fit_auxiliary_compaction_prompt(
    ctx: &StepContextBudgetContext<'_>,
    sliced: SlicedRotationWindowPort,
) -> Result<AdmittedStepContextBudgetOutcome, String> {
    match sliced {
        SlicedRotationWindowPort::PassThrough(out) => Ok(out),
        SlicedRotationWindowPort::NeedsAuxiliaryFit {
            keep_recent_steps,
            summary_end,
            before_tokens,
            through,
            reason,
            retained_steps,
            retained,
            mut messages,
        } => {
            let aux_policy = ctx.budget.policy(0, keep_recent_steps);
            let mut aux_plan = match eval_messages_with_cursor(
                &aux_policy,
                Stage::Auxiliary,
                TokenCursor::default(),
                true,
                ctx.initial_layout.frozen_len,
                0,
                ctx.budget.tools_tokens(),
                &messages,
                None,
            ) {
                Ok(p) => p,
                Err(err) => {
                    return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                        code: "context.budget",
                        message: err.to_string(),
                    });
                }
            };

            for &chars in ctx.policy.auxiliary_excerpt_ladder {
                if aux_plan.action != PlanAction::Reject {
                    break;
                }
                if let Err(err) =
                    excerpt_work(&mut messages[ctx.initial_layout.frozen_len..summary_end], chars)
                {
                    return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                        code: "context.budget",
                        message: err.to_string(),
                    });
                }
                aux_plan = match eval_messages_with_cursor(
                    &aux_policy,
                    Stage::Auxiliary,
                    TokenCursor::default(),
                    true,
                    ctx.initial_layout.frozen_len,
                    0,
                    ctx.budget.tools_tokens(),
                    &messages,
                    None,
                ) {
                    Ok(p) => p,
                    Err(err) => {
                        return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                            code: "context.budget",
                            message: err.to_string(),
                        });
                    }
                };
            }

            if aux_plan.action == PlanAction::Reject {
                return Ok(AdmittedStepContextBudgetOutcome::Rejected {
                    code: "context.budget",
                    message: aux_plan
                        .message
                        .unwrap_or_else(|| "auxiliary summary exceeds context budget".into()),
                });
            }

            Ok(AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::RotateCheckpoint(PendingCheckpointRotation {
                    before: before_tokens,
                    through,
                    reason,
                    retained_steps,
                    retained,
                }),
                next_layout: None,
                messages,
                force_stream: true,
                clear_tools: false,
                fold_receipt: None,
            })
        }
    }
}

/// Compile-time validated pure circuit #3: evaluates live/folded step context token budget,
/// folds older checkpoint history when triggered, or slices & excerpts an auxiliary compaction prompt.
#[compile_chips(typed)]
pub fn s5_step_context_budget_plan<'a>(
) -> impl CompositeChip<
    StepContextBudgetContext<'a>,
    StepContextBudgetRequest,
    AdmittedStepContextBudgetOutcome,
> {
    StaticChain::bind_chips(
        "S5StepContextBudgetPlan",
        "step_budget_req",
        "admitted_step_budget",
        [
            Chip::new(
                "EvaluateLiveAndFoldedWindow",
                "step_budget_req",
                "live_folded_eval",
                Effect::Pure,
                evaluate_live_and_folded_window,
            ),
            Chip::new(
                "SliceCheckpointRotationWindow",
                "live_folded_eval",
                "sliced_rotation_window",
                Effect::Pure,
                slice_checkpoint_rotation_window,
            ),
            Chip::new(
                "FitAuxiliaryCompactionPrompt",
                "sliced_rotation_window",
                "admitted_step_budget",
                Effect::Pure,
                fit_auxiliary_compaction_prompt,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 7. Chip #4: S5AgyContextPreparationPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5AgyContextPreparationPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyContextPrepRequest {
    pub port: u16,
    pub is_native_mode: bool,
    pub readonly: bool,
}

pub struct AgyContextPrepContext<'a> {
    pub task_id: &'a str,
    pub snap: &'a TaskSnapshot,
    pub holder: &'a str,
    pub mode: &'a str,
    pub cwd_name: &'a str,
    pub custom_system_prompt: Option<&'a str>,
    pub budget: &'a Budget,
    pub initial_layout: &'a TurnLayout,
    pub initial_messages: &'a [ModelMessage],
    pub initial_image_notes: &'a [Option<String>],
    pub reminder: Option<&'a ModelMessage>,
    pub reusable_session: Option<ReusableAgySessionSnapshot>,
    pub preloaded_inputs: &'a [PreloadedSwarmInputEntry],
    pub tail_last_seq: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum AgyResumeEvaluationPort {
    Rejected {
        code: &'static str,
        message: String,
    },
    AdmittedResume {
        layout: TurnLayout,
        messages: Vec<ModelMessage>,
        payload: String,
        session: ReusableAgySessionSnapshot,
    },
    NeedsFullPayload {
        req: AgyContextPrepRequest,
        layout: TurnLayout,
        messages: Vec<ModelMessage>,
        envelope: ModelMessage,
        deferred: usize,
        pressure: usize,
    },
}

#[derive(Debug, Clone)]
pub enum AdmittedAgyContextOutcome {
    Admitted {
        layout: TurnLayout,
        messages: Vec<ModelMessage>,
        payload: String,
        resume_session: Option<ReusableAgySessionSnapshot>,
        fold_receipt: Option<FoldCommitReceipt>,
    },
    Rejected {
        code: &'static str,
        message: String,
    },
}

fn render_agy_payload_pure(
    ctx: &AgyContextPrepContext<'_>,
    req: AgyContextPrepRequest,
    rows: &[ModelMessage],
    notes: &[Option<String>],
    launch: Option<&ModelMessage>,
) -> String {
    let join = |system: bool| -> String {
        rows.iter()
            .enumerate()
            .map(|(i, m)| (m, notes.get(i).and_then(Option::as_deref)))
            .chain(launch.into_iter().map(|m| (m, None)))
            .chain(ctx.reminder.into_iter().map(|m| (m, None)))
            .filter(|(m, _)| (m.role == MessageRole::System) == system)
            .map(|(m, note)| match note {
                Some(n) if !m.content.trim().is_empty() => {
                    std::borrow::Cow::Owned(format!("{}\n\n{n}", m.content))
                }
                Some(n) => std::borrow::Cow::Owned(n.to_string()),
                None => std::borrow::Cow::Borrowed(m.content.as_str()),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let mut system = join(true);
    let mut user = join(false);
    if let Some(extra) = ctx
        .custom_system_prompt
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if req.is_native_mode {
            user = format!("[深度客制化提示词]\n{extra}\n\n{user}");
        } else {
            system = format!("{system}\n\n[深度客制化提示词]\n{extra}");
        }
    }
    build_agy_prompt_payload(
        ctx.mode,
        ctx.snap.subagent_role,
        req.readonly,
        ctx.task_id,
        ctx.holder,
        ctx.cwd_name,
        req.port,
        &system,
        &user,
    )
}

fn append_live_swarm_inputs_and_evaluate_resume(
    ctx: &AgyContextPrepContext<'_>,
    req: AgyContextPrepRequest,
) -> Result<AgyResumeEvaluationPort, String> {
    let mut layout = ctx.initial_layout.clone();
    let mut messages = ctx.initial_messages.to_vec();
    let envelope = ModelMessage {
        content: render_agy_payload_pure(ctx, req, &[], &[], None),
        role: MessageRole::System,
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
    };
    let deferred = match append_preloaded_swarm_inputs_pure(
        ctx.task_id,
        ctx.preloaded_inputs,
        ctx.tail_last_seq,
        &mut layout,
        &mut messages,
        ctx.budget,
        Some(&envelope),
    ) {
        Ok(cost) => cost,
        Err(err) => {
            return Ok(AgyResumeEvaluationPort::Rejected {
                code: "context.input_source",
                message: err.to_string(),
            });
        }
    };

    let mut pressure = 0usize;
    if let Some(rec) = ctx.reusable_session.clone().filter(|_| deferred == 0) {
        let mut delta = layout.latest_instruction.clone();
        let start = layout.frozen_len - usize::from(layout.has_handoff);
        let task_switched = rec.last_task_id.as_deref() != Some(ctx.task_id);
        for (idx, msg) in messages.iter().enumerate() {
            let note = ctx.initial_image_notes.get(idx).and_then(Option::as_deref);
            let in_tail = idx >= start;
            if in_tail && msg.role == MessageRole::User && msg.content != layout.latest_instruction
            {
                delta.push_str("\n\n");
                delta.push_str(&msg.content);
                if let Some(n) = note {
                    delta.push_str("\n\n");
                    delta.push_str(n);
                }
            } else if msg.role == MessageRole::User && (in_tail || task_switched) {
                if let Some(n) = note {
                    delta.push_str("\n\n");
                    delta.push_str(n);
                }
            }
        }
        if task_switched {
            delta = if agy_prompt_template(ctx.mode, ctx.snap.subagent_role, req.readonly)
                == AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge
            {
                format!(
                    "[当前任务 ID: {}，kernel-tool 端点：http://127.0.0.1:{}/api/tasks/{}/kernel-tool]\n{delta}",
                    ctx.task_id, req.port, ctx.task_id
                )
            } else {
                format!("[当前任务 ID: {}]\n{delta}", ctx.task_id)
            };
        }
        if ctx.budget.admits_resume(rec.cumulative_tokens, &delta) {
            return Ok(AgyResumeEvaluationPort::AdmittedResume {
                layout,
                messages,
                payload: delta,
                session: rec,
            });
        }
        pressure = (rec.cumulative_tokens as usize).saturating_add(estimate(&delta));
    }

    Ok(AgyResumeEvaluationPort::NeedsFullPayload {
        req,
        layout,
        messages,
        envelope,
        deferred,
        pressure,
    })
}

fn render_full_agy_payload_and_fold_if_needed(
    ctx: &AgyContextPrepContext<'_>,
    eval_port: AgyResumeEvaluationPort,
) -> Result<AdmittedAgyContextOutcome, String> {
    match eval_port {
        AgyResumeEvaluationPort::Rejected { code, message } => {
            Ok(AdmittedAgyContextOutcome::Rejected { code, message })
        }
        AgyResumeEvaluationPort::AdmittedResume {
            layout,
            messages,
            payload,
            session,
        } => Ok(AdmittedAgyContextOutcome::Admitted {
            layout,
            messages,
            payload,
            resume_session: Some(session),
            fold_receipt: None,
        }),
        AgyResumeEvaluationPort::NeedsFullPayload {
            req,
            mut layout,
            mut messages,
            envelope,
            deferred,
            pressure,
        } => {
            let resume = layout.resume_message().cloned();
            let mut payload = render_agy_payload_pure(
                ctx,
                req,
                &messages,
                ctx.initial_image_notes,
                resume.as_ref(),
            );
            let before = pressure.max(estimate(&payload)).max(if deferred > 0 {
                layout.request_tokens(ctx.budget, &messages, Some(&envelope)) + deferred
            } else {
                0
            });
            let mut fold_receipt = None;

            if ctx.budget.decide(Stage::Live, before) == Action::Fold {
                let through = layout
                    .fold_history(ctx.snap, &mut messages)
                    .map(str::to_string);
                if deferred > 0 {
                    let retry_deferred = match append_preloaded_swarm_inputs_pure(
                        ctx.task_id,
                        ctx.preloaded_inputs,
                        ctx.tail_last_seq,
                        &mut layout,
                        &mut messages,
                        ctx.budget,
                        Some(&envelope),
                    ) {
                        Ok(cost) => cost,
                        Err(err) => {
                            return Ok(AdmittedAgyContextOutcome::Rejected {
                                code: "context.input_source",
                                message: err.to_string(),
                            });
                        }
                    };
                    if retry_deferred > 0 {
                        return Ok(AdmittedAgyContextOutcome::Rejected {
                            code: "context.budget",
                            message: "当前窗口无法完整容纳下一条协作输入".into(),
                        });
                    }
                }
                payload = render_agy_payload_pure(
                    ctx,
                    req,
                    &messages,
                    ctx.initial_image_notes,
                    resume.as_ref(),
                );
                let after = estimate(&payload);
                if let Err(err) = ctx.budget.require_final(after) {
                    return Ok(AdmittedAgyContextOutcome::Rejected {
                        code: "context.budget",
                        message: err.message,
                    });
                }
                fold_receipt = Some(build_fold_commit_receipt_pure(
                    ctx.snap,
                    layout.history_boundary,
                    layout.has_handoff,
                    before,
                    after,
                    through.as_deref(),
                ));
            }

            Ok(AdmittedAgyContextOutcome::Admitted {
                layout,
                messages,
                payload,
                resume_session: None,
                fold_receipt,
            })
        }
    }
}

/// Compile-time validated pure circuit #4: appends live swarm inputs, adjudicates AGY conversation
/// resume delta vs full payload rendering, and folds checkpoint history under pressure.
#[compile_chips(typed)]
pub fn s5_agy_context_preparation_plan<'a>(
) -> impl CompositeChip<AgyContextPrepContext<'a>, AgyContextPrepRequest, AdmittedAgyContextOutcome>
{
    StaticChain::bind_chips(
        "S5AgyContextPreparationPlan",
        "agy_prep_req",
        "admitted_agy_context",
        [
            Chip::new(
                "AppendLiveSwarmInputsAndEvaluateResume",
                "agy_prep_req",
                "agy_resume_eval",
                Effect::Pure,
                append_live_swarm_inputs_and_evaluate_resume,
            ),
            Chip::new(
                "RenderFullAgyPayloadAndFoldIfNeeded",
                "agy_resume_eval",
                "admitted_agy_context",
                Effect::Pure,
                render_full_agy_payload_and_fold_if_needed,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 8. Chip #5: S5CheckpointRotationCommitPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request (`<= 64` bytes) for `S5CheckpointRotationCommitPlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointRotationCommitRequest {
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub retained_steps: usize,
}

pub struct CheckpointRotationCommitContext<'a> {
    pub budget: &'a Budget,
    pub retained: &'a [ModelMessage],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostRotationBudgetPort {
    pub before_tokens: usize,
    pub after_tokens: usize,
    pub retained_steps: usize,
    pub rejected_with_retained: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedCheckpointRotationDecision {
    Publish,
    ExpandSummary { next_retained_steps: usize },
    Rejected { code: &'static str, message: String },
}

impl L0ThresholdFold<CheckpointRotationCommitContext<'_>> for CheckpointRotationCommitRequest {
    type Output = PostRotationBudgetPort;
    fn fold(ctx: &CheckpointRotationCommitContext<'_>, req: Self) -> Result<Self::Output, String> {
    let rejected_with_retained = req.retained_steps > 0
        && ctx.budget.decide(Stage::Final, req.after_tokens) == Action::Reject;
    Ok(PostRotationBudgetPort {
        before_tokens: req.before_tokens,
        after_tokens: req.after_tokens,
        retained_steps: req.retained_steps,
        rejected_with_retained,
    })
}
}

fn split_displaced_retained_steps_or_publish(
    ctx: &CheckpointRotationCommitContext<'_>,
    port: PostRotationBudgetPort,
) -> Result<AdmittedCheckpointRotationDecision, String> {
    if !port.rejected_with_retained {
        return Ok(AdmittedCheckpointRotationDecision::Publish);
    }
    let fixed = port
        .after_tokens
        .saturating_sub(ctx.budget.tokens(ctx.retained) - ctx.budget.tokens(&[]));
    let split_plan = match eval_messages_with_cursor(
        &ctx.budget.policy(0, port.retained_steps - 1),
        Stage::Folded,
        TokenCursor::default(),
        true,
        0,
        0,
        fixed,
        ctx.retained,
        None,
    ) {
        Ok(p) => p,
        Err(err) => {
            return Ok(AdmittedCheckpointRotationDecision::Rejected {
                code: "context.budget",
                message: err.to_string(),
            });
        }
    };
    if split_plan.action != PlanAction::RotateCheckpoint {
        return Ok(AdmittedCheckpointRotationDecision::Rejected {
            code: "context.budget",
            message: "没有可继续压缩的完整步骤".into(),
        });
    }
    let split_idx = split_plan
        .retain_from_idx
        .unwrap_or(ctx.retained.len())
        .min(ctx.retained.len());
    let next_retained_steps = ctx.retained[split_idx..]
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .count();
    Ok(AdmittedCheckpointRotationDecision::ExpandSummary {
        next_retained_steps,
    })
}

/// Compile-time validated pure circuit #5: adjudicates post-rotation `Stage::Final` token budget
/// and splits displaced retained assistant/tool steps when the new handoff exceeds the replaced prefix.
#[compile_chips(typed)]
pub fn s5_checkpoint_rotation_commit_plan<'a>() -> impl CompositeChip<
    CheckpointRotationCommitContext<'a>,
    CheckpointRotationCommitRequest,
    AdmittedCheckpointRotationDecision,
> {
    StaticChain::bind_chips(
        "S5CheckpointRotationCommitPlan",
        "rotation_commit_req",
        "admitted_rotation_decision",
        [
            Chip::new("L0ThresholdFold",
                "rotation_commit_req",
                "post_rotation_budget",
                Effect::Pure,
                l0_threshold_fold,
            ),
            Chip::new(
                "SplitDisplacedRetainedStepsOrPublish",
                "post_rotation_budget",
                "admitted_rotation_decision",
                Effect::Pure,
                split_displaced_retained_steps_or_publish,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn hot_port_requests_stay_within_64_bytes() {
        assert!(size_of::<TurnContextPrefixRequest>() <= 64);
        assert!(size_of::<TurnContextTailRequest>() <= 64);
        assert!(size_of::<StepContextBudgetRequest>() <= 64);
        assert!(size_of::<AgyContextPrepRequest>() <= 64);
        assert!(size_of::<CheckpointRotationCommitRequest>() <= 64);
    }

    #[test]
    fn cold_policy_table_controls_recent_inputs_cap_and_legacy_wake_notice() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-ctx-1",
            "title": "Context Test",
            "directive": "初始目标",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("初始目标"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("第一条补充")),
                    ("source".into(), json!("user")),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T00:00:03Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("第二条补充")),
                    ("source".into(), json!("user")),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
        ];

        let custom_policy = TurnContextPolicyTable {
            recent_inputs_cap: 1,
            ..DEFAULT_TURN_CONTEXT_POLICY_TABLE
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &custom_policy,
            snap: &snap,
            holder: "proj:explicit",
            role: ConsoleAgentRole::Explicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &custom_policy,
            snap: &snap,
            holder: "proj:explicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();

        let last = assembled.messages.last().unwrap();
        assert!(last.content.contains("count=\"1\""));
        assert!(!last.content.contains("第一条补充"));
        assert!(last.content.contains("第二条补充"));
        assert_eq!(assembled.layout.latest_instruction, "第二条补充");
    }

    #[test]
    fn absorbed_human_steer_interleaves_with_checkpoints_and_never_rehoists_on_cold_restart() {
        assert_eq!(
            evaluate_human_input_timeline_placement(true).unwrap(),
            HumanInputPlacement::FoldIntoCheckpointTimeline
        );
        assert_eq!(
            evaluate_human_input_timeline_placement(false).unwrap(),
            HumanInputPlacement::AppendToLiveTail
        );

        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-chrono-1",
            "title": "Chronological Steer Test",
            "directive": "初始总控任务",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T15:00:00Z",
            "checkpoints": [
                {
                    "checkpointId": "ckpt-1",
                    "title": "阶段一完成",
                    "summary": "完成目录扫描",
                    "detail": "详细阶段一结果",
                    "outcome": "running",
                    "turnCount": 1,
                    "createdAt": "2026-12-16T10:00:00Z"
                },
                {
                    "checkpointId": "ckpt-2",
                    "title": "阶段二完成",
                    "summary": "完成迁移",
                    "detail": "详细阶段二结果",
                    "outcome": "running",
                    "turnCount": 2,
                    "createdAt": "2026-12-16T14:30:00Z"
                }
            ]
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("初始总控任务"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T10:00:00Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::from([("checkpointId".into(), json!("ckpt-1"))]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T13:58:28Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    (
                        "text".into(),
                        json!("[用户 Steer 转向指令 · 立即生效]\n旧的转向内容"),
                    ),
                    ("rawUserText".into(), json!("历史Steer：迁移到extension")),
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
            JournalEntry {
                seq: 4,
                ts: "2026-12-16T14:30:00Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::from([("checkpointId".into(), json!("ckpt-2"))]),
            },
            JournalEntry {
                seq: 5,
                ts: "2026-12-16T19:44:38Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("最新实时指令：不要停止无关项目")),
                    ("rawUserText".into(), json!("最新实时指令：不要停止无关项目")),
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
        ];

        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "global:ceo",
            role: ConsoleAgentRole::Ceo,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "global:ceo",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();

        let ckpt_layer = assembled
            .messages
            .iter()
            .find(|m| m.content.contains("## 历史对话引用"))
            .expect("checkpoint history layer");
        let pos_ckpt1 = ckpt_layer.content.find("阶段一完成").unwrap();
        let pos_hist_steer = ckpt_layer.content.find("历史Steer：迁移到extension").unwrap();
        let pos_ckpt2 = ckpt_layer.content.find("阶段二完成").unwrap();
        assert!(
            pos_ckpt1 < pos_hist_steer && pos_hist_steer < pos_ckpt2,
            "absorbed human steer must interleave chronologically between ckpt-1 and ckpt-2:\n{}",
            ckpt_layer.content
        );
        assert!(
            !ckpt_layer.content.contains("用户 Steer 转向指令 · 立即生效"),
            "legacy steer wrapper must be stripped in favor of rawUserText"
        );

        let last = assembled.messages.last().unwrap();
        assert!(last.content.starts_with("<latest-user-decisions"));
        assert!(!last.content.contains("历史Steer：迁移到extension"));
        assert!(last.content.contains("最新实时指令：不要停止无关项目"));
        assert_eq!(
            assembled.layout.latest_instruction,
            "最新实时指令：不要停止无关项目"
        );
    }

    #[test]
    fn journal_cursor_helpers_clamp_at_unconsumed_midturn_input() {
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.started".into(),
                data: BTreeMap::new(),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "model.text".into(),
                data: BTreeMap::new(),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T00:00:03Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("steer now")),
                    ("source".into(), json!("steer")),
                    ("isSteer".into(), json!(true)),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
            JournalEntry {
                seq: 4,
                ts: "2026-12-16T00:00:04Z".into(),
                kind: "tool.result".into(),
                data: BTreeMap::new(),
            },
        ];
        assert_eq!(compute_next_seen_journal_len_pure(&entries, 1), 2);
        assert!(has_unconsumed_midturn_input_pure(&entries, false));
        assert!(has_unconsumed_midturn_input_pure(&entries, true));
    }

    #[test]
    fn rotated_checkpoint_draft_rejects_empty_and_truncates_short_summary() {
        let err = prepare_rotated_checkpoint_draft_input_pure(
            &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            0,
            48_000,
            2,
            "Demo",
            RotationReason::PeriodicStepInterval,
            &[],
            "   ",
        )
        .unwrap_err();
        assert_eq!(err.code, "context.budget.empty_handoff");

        let over_err = prepare_rotated_checkpoint_draft_input_pure(
            &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            50_000,
            48_000,
            2,
            "Demo",
            RotationReason::ContextThresholdExceeded,
            &[],
            "oversized summary",
        )
        .unwrap_err();
        assert_eq!(over_err.code, "context.budget");

        let custom_policy = TurnContextPolicyTable {
            rotation_short_summary_chars: 10,
            ..DEFAULT_TURN_CONTEXT_POLICY_TABLE
        };
        let draft = prepare_rotated_checkpoint_draft_input_pure(
            &custom_policy,
            120,
            48_000,
            3,
            "Demo",
            RotationReason::PeriodicStepInterval,
            &[],
            "1234567890abcdef",
        )
        .unwrap();
        assert_eq!(draft.summary, "123456789…");
        assert_eq!(
            draft.compressed.unwrap().process.as_deref(),
            Some("达到固定步数周期自动压成 Checkpoint")
        );
    }

    #[test]
    fn rotate_checkpoint_preserves_tools_and_forbids_tool_calls_in_compaction_prompt() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-rot-1",
            "title": "Rotation Cache Test",
            "directive": "持续分析代码",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let tools = vec![ha_types::ToolDefinition {
            name: "file.read".into(),
            description: "Read file contents".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }];
        let budget = Budget::for_window(131072, 0, &tools);
        let initial_messages = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "持续分析代码".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "step 1".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "step 2".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];
        let layout = TurnLayout {
            inbox: InboxNotices::default(),
            journal_len: 1,
            checkpoint_count: 0,
            input_scan_seq: 0,
            frozen_len: 2,
            history_boundary: 0,
            has_handoff: false,
            token_cursor: TokenCursor::default(),
            retained_steps: 0,
            resume_prompt: None,
            latest_instruction: "持续分析代码".into(),
        };
        let step_ctx = StepContextBudgetContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            task_id: "task-rot-1",
            snap: &snap,
            budget: &budget,
            initial_layout: &layout,
            initial_messages: &initial_messages,
            prompt: None,
            preloaded_inputs: &[],
            tail_last_seq: None,
        };
        let out = s5_step_context_budget_plan()
            .run(
                &step_ctx,
                StepContextBudgetRequest {
                    checkpoint_interval_steps: 1,
                    keep_recent_steps: 0,
                },
            )
            .unwrap();
        match out {
            AdmittedStepContextBudgetOutcome::Admitted {
                plan: StepBudgetPlan::RotateCheckpoint(_),
                clear_tools,
                messages,
                ..
            } => {
                assert!(
                    !clear_tools,
                    "RotateCheckpoint compaction must preserve request.tools for KV prefix cache reuse"
                );
                let prompt_msg = messages.last().expect("compaction prompt message");
                assert!(prompt_msg.content.contains("严禁调用任何工具"));
                assert!(prompt_msg.content.contains("tool_calls 为空"));
            }
            other => panic!("expected RotateCheckpoint admitted outcome, got {other:?}"),
        }
    }

    #[test]
    fn manager_delivery_rejection_appended_at_end_of_active_preserving_prefix() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-rej-1",
            "title": "Rejection Tail Test",
            "directive": "修复接口",
            "ownerEpoch": 1,
            "status": "running",
            "deliveryVersion": 2,
            "managerRejectionReason": "补齐空指针边界单测",
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-16T00:00:01Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("修复接口"))]),
        }];
        let prefix_plan = AdmittedTurnContextPrefixPlan {
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "SYS".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "修复接口".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
            layout: TurnLayout {
                inbox: InboxNotices::default(),
                journal_len: 1,
                checkpoint_count: 0,
                input_scan_seq: 0,
                frozen_len: 2,
                history_boundary: 0,
                has_handoff: false,
                token_cursor: TokenCursor::default(),
                retained_steps: 0,
                resume_prompt: None,
                latest_instruction: "修复接口".into(),
            },
            live: vec![ModelMessage {
                role: MessageRole::Assistant,
                content: "第一轮已完成实现".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }],
            journal_scan_start: 1,
            resumed_live: true,
            handoff_tail_load: None,
        };
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        let assistant_idx = assembled
            .messages
            .iter()
            .position(|m| m.role == MessageRole::Assistant && m.content == "第一轮已完成实现")
            .expect("existing active assistant message");
        let rejection_idx = assembled
            .messages
            .iter()
            .position(|m| m.content.contains("<manager-delivery-rejection"))
            .expect("manager delivery rejection message");
        assert!(
            rejection_idx > assistant_idx,
            "manager delivery rejection must be appended at end of Active (idx {rejection_idx} > {assistant_idx}) to preserve Active prefix cache"
        );
    }

    #[test]
    fn shared_main_session_warm_resumes_across_succeeded_checkpoint_and_locks_drifted_prefix() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-main-1",
            "title": "Main Session",
            "directive": "初始问题",
            "agentKey": "proj:explicit",
            "currentOwner": "proj:explicit",
            "ownerEpoch": 1,
            "status": "running",
            "checkpoints": [{
                "checkpointId": "ckpt-1",
                "turnCount": 1,
                "outcome": "succeeded",
                "title": "第一轮完成",
                "summary": "已回答初始问题",
                "detail": "详细回复",
                "createdAt": "2026-12-16T00:00:02Z"
            }],
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:05Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("初始问题"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::from([
                    ("checkpointId".into(), json!("ckpt-1")),
                    ("outcome".into(), json!("succeeded")),
                ]),
            },
            JournalEntry {
                seq: 3,
                ts: "2026-12-16T00:00:03Z".into(),
                kind: "task.closed".into(),
                data: BTreeMap::from([("outcome".into(), json!("succeeded"))]),
            },
            JournalEntry {
                seq: 4,
                ts: "2026-12-16T00:00:04Z".into(),
                kind: "task.started".into(),
                data: BTreeMap::new(),
            },
            JournalEntry {
                seq: 5,
                ts: "2026-12-16T00:00:05Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("第二轮追问")),
                    ("source".into(), json!("user")),
                    ("isHumanOrigin".into(), json!(true)),
                ]),
            },
        ];
        let cached = CachedLiveTurnContext {
            inbox: Some(InboxNotices::default()),
            holder: "proj:explicit".into(),
            role: ConsoleAgentRole::Explicit,
            workspace_cwd: None,
            checkpoint_count: 1,
            seen_journal_len: 3,
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "SYS-V1-LOCKED".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "MEMORY-V1-LOCKED".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "初始问题".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::Assistant,
                    content: "第一轮回答".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:explicit",
            role: ConsoleAgentRole::Explicit,
            journal_entries: &entries,
            static_system_prompt: "SYS-V2-DRIFTED-ON-DISK".into(),
            memory_prompt: Some("MEMORY-V2-DRIFTED-ON-DISK".into()),
            persona_prompt: Some("PERSONA-V2-ADDED".into()),
            mail_history: &[],
            cached_live: Some(cached),
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(
            prefix.resumed_live,
            "shared main session must warm-resume after succeeded checkpoint instead of rebuilding"
        );
        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:explicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert_eq!(assembled.messages[0].content, "SYS-V1-LOCKED");
        assert_eq!(assembled.messages[1].content, "MEMORY-V1-LOCKED");
        assert_eq!(assembled.messages[2].content, "初始问题");
        assert_eq!(assembled.messages[3].role, MessageRole::Assistant);
        assert_eq!(assembled.messages[3].content, "第一轮回答");
        assert!(
            assembled.messages.last().unwrap().content.contains("第二轮追问"),
            "new turn input must be appended at the dynamic tail"
        );
    }

    #[test]
    fn checkpoints_default_expanded_window_converges_to_history_recent() {
        assert_eq!(HISTORY.recent, 10);
        let checkpoints: Vec<ha_types::CheckpointData> = (1..=15)
            .map(|i| ha_types::CheckpointData {
                checkpoint_id: format!("ckpt-{i:02}"),
                turn_count: i as u64,
                outcome: "succeeded".into(),
                title: format!("Title {i:02}"),
                summary: format!("Summary {i:02}"),
                detail: format!("UNIQUE-DETAIL-{i:02}"),
                created_at: "2026-12-16T00:00:00Z".into(),
                ..Default::default()
            })
            .collect();
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-hist-1",
            "title": "History Window",
            "directive": "继续",
            "ownerEpoch": 1,
            "status": "running",
            "checkpoints": checkpoints,
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-16T00:00:01Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("继续"))]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let ckpt_msg = prefix
            .messages
            .iter()
            .find(|m| m.content.contains("历史对话引用"))
            .expect("checkpoints history message");
        for i in 1..=5 {
            assert!(
                ckpt_msg.content.contains(&format!("ref:ckpt-{i:02}")),
                "older checkpoint {i} must remain indexed for checkpoint.read"
            );
            assert!(
                !ckpt_msg.content.contains(&format!("UNIQUE-DETAIL-{i:02}")),
                "older checkpoint {i} outside recent={} window must not expand detail",
                HISTORY.recent
            );
        }
        for i in 6..=15 {
            assert!(
                ckpt_msg.content.contains(&format!("UNIQUE-DETAIL-{i:02}")),
                "recent checkpoint {i} within recent={} window must stay expanded",
                HISTORY.recent
            );
        }
    }

    #[test]
    fn non_shared_task_with_inbox_and_changed_system_prompt_refreshes_instead_of_locking_stale_system() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-child-1",
            "title": "Child Task",
            "directive": "执行子任务",
            "agentKey": "proj:implicit",
            "currentOwner": "proj:implicit",
            "parentTaskId": "task-main-1",
            "ownerEpoch": 1,
            "status": "running",
            "checkpoints": [],
            "createdAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:00:02Z",
        }))
        .expect("sample child TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-16T00:00:01Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("执行子任务"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-16T00:00:02Z".into(),
                kind: "task.input".into(),
                data: BTreeMap::from([
                    ("text".into(), json!("补充输入")),
                    ("source".into(), json!("parent")),
                ]),
            },
        ];
        let cached = CachedLiveTurnContext {
            inbox: Some(InboxNotices::default()),
            holder: "proj:implicit".into(),
            role: ConsoleAgentRole::Implicit,
            workspace_cwd: None,
            checkpoint_count: 0,
            seen_journal_len: 1,
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: "SYS-OLD".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "执行子任务".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::Assistant,
                    content: "开始处理".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
            ],
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS-NEW-UPGRADED".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: Some(cached),
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(
            !prefix.resumed_live,
            "non-shared-main task with changed system prompt must refresh instead of warm-locking SYS-OLD"
        );
        assert_eq!(prefix.messages[0].content, "SYS-NEW-UPGRADED");
    }

    #[test]
    fn turn_context_tail_injects_project_swarm_concurrency_policy_notice() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-swarm-ctx",
            "title": "Swarm Policy Context",
            "directive": "Execute project work",
            "agentKey": "proj:implicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 1,
            "createdAt": "2026-12-17T00:00:00Z",
            "updatedAt": "2026-12-17T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-17T00:00:00Z".into(),
            kind: "task.created".into(),
            data: BTreeMap::from([("directive".into(), json!("Execute project work"))]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        let empty_failed = HashSet::new();
        let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 2,
            },
        );
        let serial_tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(serial_policy),
            prefix_plan: prefix.clone(),
            saved_tail: None,
        };
        let serial_assembled = s5_turn_context_tail_projection_plan()
            .run(
                &serial_tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(serial_assembled.messages.iter().any(|m| {
            m.content
                .contains("<project-swarm-concurrency mode=\"serial\" maxConcurrency=\"2\" maxParallelFanout=\"1\">")
        }));

        let parallel_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 6,
            },
        );
        let parallel_tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(parallel_policy),
            prefix_plan: prefix,
            saved_tail: None,
        };
        let parallel_assembled = s5_turn_context_tail_projection_plan()
            .run(
                &parallel_tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(parallel_assembled.messages.iter().any(|m| {
            m.content
                .contains("<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\">")
        }));
    }

    #[test]
    fn warm_prefix_lock_stops_before_project_swarm_concurrency_wrapper() {
        let msgs = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "Initial Directive".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\">\npolicy\n</project-swarm-concurrency>".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "working".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];
        assert_eq!(detect_locked_base_prefix_len(&msgs, None), Some(2));
    }

    #[test]
    fn warm_resume_preserves_frozen_prefix_when_swarm_concurrency_flips_across_turns() {
        let snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-warm-concurrency",
            "title": "Warm Concurrency Prefix",
            "directive": "Coordinate work",
            "agentKey": "proj:implicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 2,
            "createdAt": "2026-12-18T00:00:00Z",
            "updatedAt": "2026-12-18T00:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        let entries = vec![
            JournalEntry {
                seq: 1,
                ts: "2026-12-18T00:00:00Z".into(),
                kind: "task.created".into(),
                data: BTreeMap::from([("directive".into(), json!("Coordinate work"))]),
            },
            JournalEntry {
                seq: 2,
                ts: "2026-12-18T00:00:01Z".into(),
                kind: "task.started".into(),
                data: BTreeMap::new(),
            },
        ];
        let turn1_msgs = vec![
            ModelMessage {
                role: MessageRole::System,
                content: "SYS".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "Coordinate work".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::User,
                content: "<project-swarm-concurrency mode=\"parallel\" maxConcurrency=\"6\" maxParallelFanout=\"5\">\nparallel\n</project-swarm-concurrency>".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: "step 1 done".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
        ];
        let cached = CachedLiveTurnContext {
            inbox: None,
            holder: "proj:implicit".into(),
            role: ConsoleAgentRole::Implicit,
            workspace_cwd: None,
            checkpoint_count: 0,
            seen_journal_len: entries.len(),
            messages: turn1_msgs.clone(),
        };
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            journal_entries: &entries,
            static_system_prompt: "SYS".into(),
            memory_prompt: None,
            persona_prompt: None,
            mail_history: &[],
            cached_live: Some(cached),
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(prefix.resumed_live);
        assert_eq!(
            prefix.layout.frozen_len, 2,
            "warm prefix lock must stop before <project-swarm-concurrency> wrapper"
        );
        assert_eq!(prefix.messages, turn1_msgs[..2].to_vec());

        let empty_failed = HashSet::new();
        let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
            &ha_types::ProjectConcurrencyConfig {
                high_concurrency: false,
                max_concurrency: 2,
            },
        );
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: Some(serial_policy),
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(assembled.messages.starts_with(&turn1_msgs));
        assert!(assembled.messages.last().unwrap().content.contains("mode=\"serial\""));
    }

    #[test]
    fn bug_0028_context_layer_order_and_tail_checkpoint_pointer() {
        let pos = |layer: Layer| TURN_LAYERS.iter().position(|r| r.layer == layer).unwrap();
        assert!(
            pos(Layer::System) < pos(Layer::Persona)
                && pos(Layer::Persona) < pos(Layer::Directive)
                && pos(Layer::Directive) < pos(Layer::Memory)
                && pos(Layer::Memory) < pos(Layer::Checkpoints)
                && pos(Layer::Checkpoints) < pos(Layer::Active),
            "prefix order must be System -> Persona -> Directive -> Memory -> Checkpoints -> Active"
        );

        let ckpt = CheckpointData {
            checkpoint_id: "ckpt-1".into(),
            title: "第一步完成".into(),
            summary: "摘要内容".into(),
            detail: "交接详情内容".into(),
            outcome: "continued".into(),
            created_at: "2026-12-18T10:00:00Z".into(),
            ..Default::default()
        };
        let mut snap: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-bug-0028",
            "title": "Bug 0028 Context Layout",
            "directive": "完成任务",
            "agentKey": "proj:implicit",
            "projectId": "proj",
            "ownerEpoch": 1,
            "status": "running",
            "stage": "executing",
            "turnCount": 1,
            "createdAt": "2026-12-18T10:00:00Z",
            "updatedAt": "2026-12-18T10:00:00Z",
        }))
        .expect("sample TaskSnapshot");
        snap.checkpoints = vec![ckpt.clone()];
        snap.active_checkpoint_id = Some("ckpt-1".into());
        snap.checkpoint = Some(ckpt);
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-18T10:00:00Z".into(),
            kind: "checkpoint".into(),
            data: BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-1")),
                ("outcome".into(), json!("continued")),
            ]),
        }];
        let prefix_ctx = TurnContextPrefixContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            role: ConsoleAgentRole::Implicit,
            static_system_prompt: "SYS".into(),
            memory_prompt: Some("MEM".into()),
            persona_prompt: Some("PERSONA".into()),
            journal_entries: &entries,
            mail_history: &[],
            cached_live: None,
        };
        let prefix = s5_turn_context_prefix_and_resume_plan()
            .run(
                &prefix_ctx,
                TurnContextPrefixRequest {
                    has_candidate_tail: false,
                },
            )
            .unwrap();
        assert!(
            !prefix
                .messages
                .iter()
                .any(|m| m.content.contains("<current-checkpoint-handoff")),
            "active handoff must NOT be baked into frozen prefix Layer::Checkpoints"
        );

        let empty_failed = HashSet::new();
        let tail_ctx = TurnContextTailContext {
            policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            snap: &snap,
            holder: "proj:implicit",
            journal_entries: &entries,
            mail_history: &[],
            active_failed_provider_children: &empty_failed,
            manager_diagnosis: None,
            project_swarm_policy: None,
            prefix_plan: prefix,
            saved_tail: None,
        };
        let assembled = s5_turn_context_tail_projection_plan()
            .run(
                &tail_ctx,
                TurnContextTailRequest {
                    include_manager_diagnosis: false,
                },
            )
            .unwrap();
        assert!(
            assembled
                .messages
                .iter()
                .skip(assembled.layout.frozen_len)
                .any(|m| m.content.contains("<checkpoint-pointer active=\"ckpt-1\">")
                    && m.content.contains("<current-checkpoint-handoff ref=\"ckpt-1\">")),
            "active handoff pointer must sit in tail after frozen prefix and Active"
        );
    }
}
