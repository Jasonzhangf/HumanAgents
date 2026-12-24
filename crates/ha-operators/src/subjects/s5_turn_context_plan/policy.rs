// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::logic;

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
pub const LEGACY_WAKE_NOTICE: &str = "收到协作消息。请用 comm.inbox(includeRead=true) 查看原文。";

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
    Ok(
        appsdk_table_engine::find_rule(HUMAN_INPUT_TIMELINE_PLACEMENT_TABLE, |row| {
            row.is_absorbed_by_checkpoint == is_absorbed_by_checkpoint
        })
        .map_err(|code| code.to_string())?
        .ok_or_else(|| "missing human input timeline placement rule".to_string())?
        .placement,
    )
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
pub enum GoalPatchProjectionMode {
    None,
    WarmTailPatchPointer,
    WarmAlreadySynced,
    ColdFoldIntoDirective,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalPatchProjectionPolicyRow {
    pub has_goal_patches: bool,
    pub resumed_live: Option<bool>,
    pub has_unseen_patches: Option<bool>,
    pub mode: GoalPatchProjectionMode,
}

// @table:decisions object=GoalPatchProjectionPolicy module=s5_turn_context_plan
pub const GOAL_PATCH_PROJECTION_POLICY_TABLE: &[GoalPatchProjectionPolicyRow] = &[
    GoalPatchProjectionPolicyRow {
        has_goal_patches: false,
        resumed_live: None,
        has_unseen_patches: None,
        mode: GoalPatchProjectionMode::None,
    },
    GoalPatchProjectionPolicyRow {
        has_goal_patches: true,
        resumed_live: Some(true),
        has_unseen_patches: Some(true),
        mode: GoalPatchProjectionMode::WarmTailPatchPointer,
    },
    GoalPatchProjectionPolicyRow {
        has_goal_patches: true,
        resumed_live: Some(true),
        has_unseen_patches: Some(false),
        mode: GoalPatchProjectionMode::WarmAlreadySynced,
    },
    GoalPatchProjectionPolicyRow {
        has_goal_patches: true,
        resumed_live: Some(false),
        has_unseen_patches: None,
        mode: GoalPatchProjectionMode::ColdFoldIntoDirective,
    },
];

pub fn evaluate_goal_patch_projection_mode(
    has_goal_patches: bool,
    resumed_live: bool,
    has_unseen_patches: bool,
) -> Result<GoalPatchProjectionMode, String> {
    appsdk_table_engine::find_rule(GOAL_PATCH_PROJECTION_POLICY_TABLE, |r| {
        r.has_goal_patches == has_goal_patches
            && r.resumed_live.is_none_or(|v| v == resumed_live)
            && r.has_unseen_patches.is_none_or(|v| v == has_unseen_patches)
    })
    .map_err(|code| code.to_string())?
    .map(|r| r.mode)
    .ok_or_else(|| "missing GOAL_PATCH_PROJECTION_POLICY_TABLE rule".to_string())
}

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
    pub seen_goal_patch_seq: u64,
    pub folded_goal_patch_seq: u64,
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
        messages
            .get(self.frozen_len..)
            .unwrap_or(&[])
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
        let skip_fold = logic::or(self.has_handoff, self.frozen_len == 0);
        let Some(()) = logic::not(skip_fold).then_some(()) else {
            return None;
        };
        let target = messages.get_mut(self.frozen_len - 1)?;
        let Some(()) = target.content.contains("## 历史对话引用").then_some(()) else {
            return None;
        };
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
    /// Masked conversation span (`frozen_len..summary_end`) used to quote `<recent-messages>` on commit.
    pub compacted_span: Vec<ModelMessage>,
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
