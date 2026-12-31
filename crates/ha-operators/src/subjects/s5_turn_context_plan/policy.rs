// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, lut, mux};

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
    pub history_recent: usize,
    pub history_detail_chars: usize,
    pub history_title_chars: usize,
    pub history_summary_chars: usize,
    pub inbox_limit: usize,
    pub intake_recent: usize,
    pub intake_tasks: usize,
    pub abandoned_branches_cap: usize,
    pub max_summary_omissions: usize,
    pub auxiliary_excerpt_ladder: &'static [usize],
    pub legacy_wake_notice: &'static str,
}

impl TurnContextPolicyTable {
    pub const fn history_policy(&self) -> crate::context_op::layers::HistoryPolicy {
        crate::context_op::layers::HistoryPolicy {
            recent: self.history_recent,
            detail_chars: self.history_detail_chars,
            title_chars: self.history_title_chars,
            summary_chars: self.history_summary_chars,
        }
    }
}

/// Constructs a `TurnContextPolicyTable` directly from hot-reloadable `ContextTunables`.
pub fn turn_context_policy_from_tunables(t: &ha_types::ContextTunables) -> TurnContextPolicyTable {
    TurnContextPolicyTable {
        recent_inputs_cap: t.recent_inputs_cap,
        diagnosis_anomaly_cap: t.diagnosis_anomaly_cap,
        diagnosis_runnable_cap: t.diagnosis_runnable_cap,
        rotation_short_summary_chars: t.rotation_short_summary_chars,
        history_recent: t.history_recent,
        history_detail_chars: t.history_detail_chars,
        history_title_chars: t.history_title_chars,
        history_summary_chars: t.history_summary_chars,
        inbox_limit: t.inbox_limit,
        intake_recent: t.intake_recent,
        intake_tasks: t.intake_tasks,
        abandoned_branches_cap: t.abandoned_branches_cap,
        max_summary_omissions: t.max_summary_omissions,
        auxiliary_excerpt_ladder: DEFAULT_AUXILIARY_EXCERPT_LADDER,
        legacy_wake_notice: LEGACY_WAKE_NOTICE,
    }
}

/// Default auxiliary summary excerpt character ladder when rotation summary exceeds auxiliary window.
pub const DEFAULT_AUXILIARY_EXCERPT_LADDER: &[usize] = &[8192, 4096, 2048, 1024, 512, 256, 128];

/// Canonical notice replacing pre-typed legacy mail wake bodies in live context.
pub const LEGACY_WAKE_NOTICE: &str = "收到协作消息。请用 escalate.op(action=\"comm_inbox\", params={\"includeRead\":true}) 查看原文。";

// Policy defaults for TurnContextPolicy (single constant struct; not a row table).
pub const DEFAULT_TURN_CONTEXT_POLICY_TABLE: TurnContextPolicyTable = TurnContextPolicyTable {
    recent_inputs_cap: RECENT_INPUTS,
    diagnosis_anomaly_cap: 10,
    diagnosis_runnable_cap: 8,
    rotation_short_summary_chars: 240,
    history_recent: HISTORY.recent,
    history_detail_chars: HISTORY.detail_chars,
    history_title_chars: HISTORY.title_chars,
    history_summary_chars: HISTORY.summary_chars,
    inbox_limit: crate::context_op::layers::INBOX_LIMIT,
    intake_recent: crate::context_op::layers::INTAKE_RECENT,
    intake_tasks: crate::context_op::layers::INTAKE_TASKS,
    abandoned_branches_cap: crate::context_op::MAX_ABANDONED_BRANCHES_IN_PROMPT,
    max_summary_omissions: crate::fsm::MAX_SUMMARY_OMISSIONS,
    auxiliary_excerpt_ladder: DEFAULT_AUXILIARY_EXCERPT_LADDER,
    legacy_wake_notice: LEGACY_WAKE_NOTICE,
};

// @table:decisions object=CheckpointRotationReasonLabel module=s5_turn_context_plan
pub const ROTATION_REASON_LABEL_TABLE: &[(RotationReason, &'static str)] = &[
    (RotationReason::ContextThresholdExceeded, "上下文达到阈值自动压成 Checkpoint"),
    (RotationReason::PeriodicStepInterval, "达到固定步数周期自动压成 Checkpoint"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanInputPlacement {
    FoldIntoCheckpointTimeline,
    AppendToLiveTail,
}

// @table:decisions object=TurnContext module=s5_turn_context
pub const HUMAN_INPUT_TIMELINE_PLACEMENT_TABLE: &[(bool, HumanInputPlacement)] = &[
    (true, HumanInputPlacement::FoldIntoCheckpointTimeline),
    (false, HumanInputPlacement::AppendToLiveTail),
];

pub fn evaluate_human_input_timeline_placement(
    is_absorbed_by_checkpoint: bool,
) -> Result<HumanInputPlacement, String> {
    Ok(
        lut::lookup_value(HUMAN_INPUT_TIMELINE_PLACEMENT_TABLE, &is_absorbed_by_checkpoint)
            .map_err(|code| code.to_string())?
            .ok_or_else(|| "missing human input timeline placement rule".to_string())?,
    )
}

// @table:decisions object=AgyExecutionScopeReadonly module=s5_turn_context_plan
pub const AGY_EXECUTION_SCOPE_READONLY_TABLE: &[(ExecutionScopeKind, bool)] = &[
    (ExecutionScopeKind::ReadOnly, true),
    (ExecutionScopeKind::Global, true),
    (ExecutionScopeKind::MemoryRootOnly, true),
    (ExecutionScopeKind::ProjectWorkspace, false),
    (ExecutionScopeKind::WriteScopeOrWorkspace, false),
    (ExecutionScopeKind::DesignDocOnly, false),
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
        same_system: Some(true),
        strategy: WarmPrefixLockStrategy::DetectLockedBase,
    },
    WarmPrefixLockPolicyRow {
        exact_prefix_match: false,
        shared_main: Some(false),
        has_inbox: Some(false),
        same_system: Some(false),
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
    pub checkpoint_chain_start: usize,
    pub checkpoint_chain_len: usize,
    pub history_boundary: usize,
    pub has_handoff: bool,
    pub token_cursor: TokenCursor,
    pub retained_steps: usize,
    pub resume_prompt: Option<(String, ModelMessage)>,
    pub boot_recovery_notice: Option<(u64, ModelMessage)>,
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

    pub fn boot_recovery_message(&self) -> Option<&ModelMessage> {
        self.boot_recovery_notice.as_ref().map(|(_, message)| message)
    }

    pub fn request_tokens(
        &self,
        budget: &Budget,
        messages: &[ModelMessage],
        prompt: Option<&ModelMessage>,
    ) -> usize {
        // Both prompts are transient. Neither may shift live delivery positions.
        let resume = budget.tokens_with_prompt(&[], self.resume_message()) - budget.tokens(&[]);
        let boot = budget.tokens_with_prompt(&[], self.boot_recovery_message()) - budget.tokens(&[]);
        budget.tokens_with_prompt(messages, prompt) + resume + boot
    }

    pub fn take_pending_resume_checkpoint_id(&mut self) -> Option<String> {
        self.resume_prompt.take().map(|(id, _)| id)
    }

    pub fn take_pending_boot_recovery_seq(&mut self) -> Option<u64> {
        self.boot_recovery_notice.take().map(|(seq, _)| seq)
    }

    pub fn fold_history<'a>(
        &mut self,
        snap: &'a TaskSnapshot,
        messages: &mut Vec<ModelMessage>,
    ) -> Option<&'a str> {
        self.fold_history_with_policy(snap, messages, &DEFAULT_TURN_CONTEXT_POLICY_TABLE)
    }

    pub fn fold_history_with_policy<'a>(
        &mut self,
        snap: &'a TaskSnapshot,
        messages: &mut Vec<ModelMessage>,
        policy: &TurnContextPolicyTable,
    ) -> Option<&'a str> {
        let hp = policy.history_policy();
        let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
            &snap.checkpoints,
            snap.active_checkpoint_id.as_deref(),
        );
        let spine_len = lineage.active_spine.len();
        let next_boundary = self
            .history_boundary
            .max(spine_len.saturating_sub(hp.recent));
        let can_fold = logic::and3(
            cmp::gt(spine_len, 0),
            cmp::gt(next_boundary, self.history_boundary),
            cmp::le(self.checkpoint_chain_start.saturating_add(self.checkpoint_chain_len), messages.len()),
        );
        can_fold.then(|| {
            let through_id = lineage
                .active_spine
                .get(next_boundary.saturating_sub(1))
                .map(|c| c.checkpoint_id.as_str())?;
            let new_chain = crate::context_op::render_append_only_checkpoint_messages(
                &snap.checkpoints,
                snap.active_checkpoint_id.as_deref(),
                next_boundary,
                &[],
                &hp,
            );
            let start = self.checkpoint_chain_start;
            let old_len = self.checkpoint_chain_len;
            let end = start.saturating_add(old_len);
            let new_len = new_chain.len();
            messages.splice(start..end, new_chain);
            let delta_pos = |pos: &mut usize| {
                let shifted = cmp::ge(*pos, end);
                mux::mux2_lazy(
                    shifted,
                    pos,
                    |p| *p = p.saturating_add(new_len).saturating_sub(old_len),
                    |_| {},
                );
            };
            self.inbox.leading.iter_mut().for_each(delta_pos);
            self.inbox.directed_positions.iter_mut().for_each(delta_pos);
            self.inbox.rebuilt_positions.iter_mut().for_each(delta_pos);
            self.checkpoint_chain_len = new_len;
            self.frozen_len = self.frozen_len.saturating_add(new_len).saturating_sub(old_len);
            self.history_boundary = next_boundary;
            Some(through_id)
        }).flatten()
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
    pub is_human_origin: bool,
    pub payload: PreloadedSwarmPayload,
}
