// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmModelSwitchFacts {
    pub status: TaskStatus,
    pub is_closed: bool,
    pub has_target_provider_or_model: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmModelSwitchAction {
    Allow,
    Deny { reason: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmModelSwitchRule {
    pub status: Option<TaskStatus>,
    pub is_closed: Option<bool>,
    pub has_target_provider_or_model: Option<bool>,
    pub action: SwarmModelSwitchAction,
}

// @table:decisions object=SwarmTask kind=model_switch module=project-center
pub const SWARM_MODEL_SWITCH_TABLE: &[SwarmModelSwitchRule] = &[
    SwarmModelSwitchRule {
        status: None,
        is_closed: None,
        has_target_provider_or_model: Some(false),
        action: SwarmModelSwitchAction::Deny {
            reason: "切换模型/Provider 时必须至少指定 providerId 或 model",
        },
    },
    SwarmModelSwitchRule {
        status: None,
        is_closed: Some(true),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "已关闭任务不允许切换模型，请先重开任务",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Running),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "正在运行中的任务不允许热切模型，请先暂停/等待当前轮次结束",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Queued),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "排队中的任务不允许热切模型，请先暂停或等待调度",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::ReadyForReview),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Succeeded),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Created),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Waiting),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Blocked),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Failed),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Stopped),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
];

ha_types::impl_rule_match! {
    SwarmModelSwitchRule as SwarmModelSwitchFacts { opt: [status, is_closed, has_target_provider_or_model]; }
}

pub fn evaluate_swarm_model_switch(
    facts: SwarmModelSwitchFacts,
) -> Result<SwarmModelSwitchAction, String> {
    ha_types::table_match::unique(SWARM_MODEL_SWITCH_TABLE, &facts, "SWARM_MODEL_SWITCH_TABLE", |r| r.action)
}

/// Classifies whether a Swarm Board `kind` is interrupt-grade (`question` | `blocker` | `status`).
/// Routine informational kinds (`note` | `progress` | `brief` | `handoff` | `review_ok`) record
/// silently on the board unless an explicit `@mention` targets a member.
pub fn is_board_interrupt_kind(kind: &str) -> bool {
    let normalized = kind.trim().to_ascii_lowercase();
    let value = normalized.as_str();
    logic::or(
        logic::or(cmp::eq(value, "question"), cmp::eq(value, "blocker")),
        cmp::eq(value, "status"),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmBoardWakeFacts {
    pub is_interrupt_kind: bool,
    pub is_self_author: bool,
    pub is_closed: bool,
    pub is_actively_running: bool,
    pub is_explicitly_mentioned: bool,
    pub is_broadcast_all: bool,
    pub wake_on_any: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmBoardWakeAction {
    Ignore,
    DeliverMentionWake,
    DeliverAnyWake,
    DeferRequeueIfRunning,
    EscalateClosedMentionToLeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmBoardWakeRule {
    pub is_interrupt_kind: Option<bool>,
    pub is_self_author: Option<bool>,
    pub is_closed: Option<bool>,
    pub is_actively_running: Option<bool>,
    pub is_explicitly_mentioned: Option<bool>,
    pub is_broadcast_all: Option<bool>,
    pub wake_on_any: Option<bool>,
    pub action: SwarmBoardWakeAction,
}

// @table:decisions object=SwarmBoard kind=board_wake module=project-center
pub const SWARM_BOARD_WAKE_TABLE: &[SwarmBoardWakeRule] = &[
    // 1. Author never self-wakes (64 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: None,
        is_self_author: Some(true),
        is_closed: None,
        is_actively_running: None,
        is_explicitly_mentioned: None,
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    // 2. Closed/archived/failed member explicitly mentioned escalates to @leader (16 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: None,
        is_self_author: Some(false),
        is_closed: Some(true),
        is_actively_running: None,
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::EscalateClosedMentionToLeader,
    },
    // 3. Closed/archived/failed member without explicit mention stays silent (16 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: None,
        is_self_author: Some(false),
        is_closed: Some(true),
        is_actively_running: None,
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    // 4. Explicit direct @mention on active member always defers live-steer regardless of kind (8 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: None,
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    // 5. Explicit direct @mention on idle member always wakes regardless of kind (8 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: None,
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeliverMentionWake,
    },
    // 6. Routine kinds without direct @mention stay silent even with @all or wake_on_any (8 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(false),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: None,
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    // 7. Interrupt kinds with no direct mention, no @all, and no wake_on_any stay silent (2 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: None,
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(false),
        action: SwarmBoardWakeAction::Ignore,
    },
    // 8. Interrupt @all broadcast on active member defers live-steer (2 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(true),
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    // 9. Interrupt with wake_on_any on active member defers live-steer (1 combination).
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(true),
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    // 10. Interrupt @all broadcast on idle member wakes (2 combinations).
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(true),
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeliverAnyWake,
    },
    // 11. Interrupt with wake_on_any on idle member wakes (1 combination).
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(true),
        action: SwarmBoardWakeAction::DeliverAnyWake,
    },
];

ha_types::impl_rule_match! {
    SwarmBoardWakeRule as SwarmBoardWakeFacts { opt: [is_interrupt_kind, is_self_author, is_closed, is_actively_running, is_explicitly_mentioned, is_broadcast_all, wake_on_any]; }
}

pub fn evaluate_swarm_board_wake(
    facts: SwarmBoardWakeFacts,
) -> Result<SwarmBoardWakeAction, String> {
    ha_types::table_match::unique(SWARM_BOARD_WAKE_TABLE, &facts, "SWARM_BOARD_WAKE_TABLE", |r| r.action)
}

/// Pure helper extracting whether a task snapshot is currently awaiting review.
/// `executed_pending_review` alone is NOT an awaiting-review state: it must be backed by a
/// live reviewer child or an explicit ReadyForReview stage/status, otherwise waiting on a
/// delegated peer/timer would be mislabeled as "等待审查".
pub fn task_awaits_review(snap: &TaskSnapshot, has_live_reviewer_child: bool) -> bool {
    has_live_reviewer_child
        || snap.stage == Some(TaskStage::ReadyForReview)
        || snap.status == TaskStatus::ReadyForReview
}

/// Pure helper extracting whether a task has executed at least once (for RuntimeStatus `released` vs `not_started`).
pub fn task_has_ever_run(snap: &TaskSnapshot) -> bool {
    let flags = crate::shared_chips::shared_task_lifecycle_flags(snap.status);
    snap.turn_count > 0
        || snap.checkpoint.is_some()
        || !snap.checkpoints.is_empty()
        || flags.is_terminal
        || flags.is_waiting_or_paused
        || snap.status == TaskStatus::ReadyForReview
}
