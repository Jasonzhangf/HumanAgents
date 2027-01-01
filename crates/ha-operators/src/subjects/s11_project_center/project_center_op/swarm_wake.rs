// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::lut;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardMessageKindSpec {
    pub is_interrupt: bool,
    pub is_lifecycle: bool,
}

// @table:protocols object=SwarmBoard kind=message_kind module=project-center dir=in
pub const BOARD_MESSAGE_KIND_TABLE: &[(&str, BoardMessageKindSpec)] = &[
    (
        "assign",
        BoardMessageKindSpec {
            is_interrupt: true,
            is_lifecycle: true,
        },
    ),
    (
        "done",
        BoardMessageKindSpec {
            is_interrupt: true,
            is_lifecycle: true,
        },
    ),
    (
        "question",
        BoardMessageKindSpec {
            is_interrupt: true,
            is_lifecycle: false,
        },
    ),
    (
        "blocker",
        BoardMessageKindSpec {
            is_interrupt: true,
            is_lifecycle: false,
        },
    ),
    (
        "status",
        BoardMessageKindSpec {
            is_interrupt: true,
            is_lifecycle: false,
        },
    ),
    (
        "post",
        BoardMessageKindSpec {
            is_interrupt: false,
            is_lifecycle: false,
        },
    ),
    (
        "note",
        BoardMessageKindSpec {
            is_interrupt: false,
            is_lifecycle: false,
        },
    ),
    (
        "progress",
        BoardMessageKindSpec {
            is_interrupt: false,
            is_lifecycle: false,
        },
    ),
    (
        "brief",
        BoardMessageKindSpec {
            is_interrupt: false,
            is_lifecycle: false,
        },
    ),
    (
        "handoff",
        BoardMessageKindSpec {
            is_interrupt: false,
            is_lifecycle: false,
        },
    ),
    (
        "review_ok",
        BoardMessageKindSpec {
            is_interrupt: false,
            is_lifecycle: false,
        },
    ),
];

/// Looks up the declarative `BoardMessageKindSpec` for a wire message kind via `BOARD_MESSAGE_KIND_TABLE`.
pub fn lookup_board_message_kind(kind: &str) -> Option<BoardMessageKindSpec> {
    let normalized = kind.trim().to_ascii_lowercase();
    lut::lookup_value(BOARD_MESSAGE_KIND_TABLE, &normalized.as_str())
        .expect("BOARD_MESSAGE_KIND_TABLE must contain unique message kinds")
}

/// Classifies whether a Swarm Board `kind` is interrupt-grade
/// (`assign` | `done` | `question` | `blocker` | `status`).
/// Routine informational kinds (`post` | `note` | `progress` | `brief` | `handoff` | `review_ok`)
/// record silently on the board unless an explicit `@mention` targets a member.
pub fn is_board_interrupt_kind(kind: &str) -> bool {
    lookup_board_message_kind(kind).is_some_and(|spec| spec.is_interrupt)
}

/// Classifies whether a Swarm Board `kind` is a lifecycle assign/done message (`assign` | `done`).
pub fn is_board_assign_or_done_kind(kind: &str) -> bool {
    lookup_board_message_kind(kind).is_some_and(|spec| spec.is_lifecycle)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmBoardScope {
    Project,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmBoardFilter {
    All,
    AssignDone,
    MentionsMe,
}

// @table:protocols object=SwarmBoardScope module=project-center dir=in
pub const SWARM_BOARD_SCOPE_TABLE: &[(&str, (SwarmBoardScope, &'static str))] = &[
    ("project", (SwarmBoardScope::Project, "project")),
    ("global", (SwarmBoardScope::Global, "global")),
];

// @table:protocols object=SwarmBoardFilter module=project-center dir=in
pub const SWARM_BOARD_FILTER_TABLE: &[(&str, (SwarmBoardFilter, &'static str))] = &[
    ("all", (SwarmBoardFilter::All, "all")),
    ("assign_done", (SwarmBoardFilter::AssignDone, "assign_done")),
    ("mentions_me", (SwarmBoardFilter::MentionsMe, "mentions_me")),
];

/// Normalizes a board `scope` query param (`project` | `global`) via `SWARM_BOARD_SCOPE_TABLE`.
pub fn normalize_swarm_board_scope(raw: Option<&str>) -> (SwarmBoardScope, &'static str) {
    let key = raw.unwrap_or("project").trim().to_ascii_lowercase();
    lut::lookup_value(SWARM_BOARD_SCOPE_TABLE, &key.as_str())
        .expect("SWARM_BOARD_SCOPE_TABLE must contain unique scopes")
        .unwrap_or((SwarmBoardScope::Project, "project"))
}

/// Normalizes a board `filter` query param (`all` | `assign_done` | `mentions_me`) via `SWARM_BOARD_FILTER_TABLE`.
pub fn normalize_swarm_board_filter(raw: Option<&str>) -> (SwarmBoardFilter, &'static str) {
    let key = raw.unwrap_or("all").trim().to_ascii_lowercase();
    lut::lookup_value(SWARM_BOARD_FILTER_TABLE, &key.as_str())
        .expect("SWARM_BOARD_FILTER_TABLE must contain unique filters")
        .unwrap_or((SwarmBoardFilter::All, "all"))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmCompletionRouteFacts {
    pub completing_is_verifier: bool,
    pub has_assigned_live_verifier: bool,
    pub has_worker_target: bool,
    pub verdict_ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmCompletionRouteAction {
    NotifyVerifierAndParkWorker,
    NotifyLeadVerified,
    NotifyWorkerRework,
    NotifyLeadDirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmCompletionRouteRule {
    pub completing_is_verifier: Option<bool>,
    pub has_assigned_live_verifier: Option<bool>,
    pub has_worker_target: Option<bool>,
    pub verdict_ok: Option<bool>,
    pub action: SwarmCompletionRouteAction,
}

// @table:decisions object=SwarmBoard kind=completion_route module=project-center
pub const SWARM_COMPLETION_AUTO_MENTION_TABLE: &[SwarmCompletionRouteRule] = &[
    // 1. Worker completed ok with assigned live verifier (2 combinations).
    SwarmCompletionRouteRule {
        completing_is_verifier: Some(false),
        has_assigned_live_verifier: Some(true),
        has_worker_target: None,
        verdict_ok: Some(true),
        action: SwarmCompletionRouteAction::NotifyVerifierAndParkWorker,
    },
    // 2. Worker completed ok without assigned live verifier (2 combinations).
    SwarmCompletionRouteRule {
        completing_is_verifier: Some(false),
        has_assigned_live_verifier: Some(false),
        has_worker_target: None,
        verdict_ok: Some(true),
        action: SwarmCompletionRouteAction::NotifyLeadDirect,
    },
    // 3. Worker failed/non-ok routes directly to Lead (4 combinations).
    SwarmCompletionRouteRule {
        completing_is_verifier: Some(false),
        has_assigned_live_verifier: None,
        has_worker_target: None,
        verdict_ok: Some(false),
        action: SwarmCompletionRouteAction::NotifyLeadDirect,
    },
    // 4. Verifier passed routes verified receipt to Lead (4 combinations).
    SwarmCompletionRouteRule {
        completing_is_verifier: Some(true),
        has_assigned_live_verifier: None,
        has_worker_target: None,
        verdict_ok: Some(true),
        action: SwarmCompletionRouteAction::NotifyLeadVerified,
    },
    // 5. Verifier rejected with worker target routes rework directly to Worker (2 combinations).
    SwarmCompletionRouteRule {
        completing_is_verifier: Some(true),
        has_assigned_live_verifier: None,
        has_worker_target: Some(true),
        verdict_ok: Some(false),
        action: SwarmCompletionRouteAction::NotifyWorkerRework,
    },
    // 6. Verifier rejected without worker target escalates directly to Lead (2 combinations).
    SwarmCompletionRouteRule {
        completing_is_verifier: Some(true),
        has_assigned_live_verifier: None,
        has_worker_target: Some(false),
        verdict_ok: Some(false),
        action: SwarmCompletionRouteAction::NotifyLeadDirect,
    },
];

ha_types::impl_rule_match! {
    SwarmCompletionRouteRule as SwarmCompletionRouteFacts { opt: [completing_is_verifier, has_assigned_live_verifier, has_worker_target, verdict_ok]; }
}

pub fn evaluate_swarm_completion_route(
    facts: SwarmCompletionRouteFacts,
) -> Result<SwarmCompletionRouteAction, String> {
    ha_types::table_match::unique(
        SWARM_COMPLETION_AUTO_MENTION_TABLE,
        &facts,
        "SWARM_COMPLETION_AUTO_MENTION_TABLE",
        |r| r.action,
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_message_kind_table_classifies_interrupt_and_lifecycle_kinds() {
        for kind in ["assign", "done", "question", "blocker", "status"] {
            assert!(is_board_interrupt_kind(kind), "{kind} must be interrupt-capable");
        }
        for kind in ["post", "note", "progress", "brief", "handoff", "review_ok", "unknown"] {
            assert!(!is_board_interrupt_kind(kind), "{kind} must stay silent without @mention");
        }
        for kind in ["assign", "done", " ASSIGN ", "Done"] {
            assert!(is_board_assign_or_done_kind(kind), "{kind} must classify as assign/done");
        }
        for kind in ["question", "blocker", "status", "post", "note", "progress", "brief", "handoff", "review_ok", "unknown"] {
            assert!(!is_board_assign_or_done_kind(kind), "{kind} must not classify as assign/done");
        }
        assert_eq!(BOARD_MESSAGE_KIND_TABLE.len(), 11);
        assert_eq!(normalize_swarm_board_scope(None), (SwarmBoardScope::Project, "project"));
        assert_eq!(normalize_swarm_board_scope(Some(" GLOBAL ")), (SwarmBoardScope::Global, "global"));
        assert_eq!(normalize_swarm_board_filter(Some("assign_done")), (SwarmBoardFilter::AssignDone, "assign_done"));
        assert_eq!(normalize_swarm_board_filter(Some("mentions_me")), (SwarmBoardFilter::MentionsMe, "mentions_me"));
        assert_eq!(normalize_swarm_board_filter(Some("unknown")), (SwarmBoardFilter::All, "all"));
    }

    #[test]
    fn completion_route_table_exhaustively_covers_all_16_combinations() {
        let mut count = 0usize;
        for completing_is_verifier in [false, true] {
            for has_assigned_live_verifier in [false, true] {
                for has_worker_target in [false, true] {
                    for verdict_ok in [false, true] {
                        let facts = SwarmCompletionRouteFacts {
                            completing_is_verifier,
                            has_assigned_live_verifier,
                            has_worker_target,
                            verdict_ok,
                        };
                        let expected = match (
                            completing_is_verifier,
                            has_assigned_live_verifier,
                            has_worker_target,
                            verdict_ok,
                        ) {
                            (false, true, _, true) => {
                                SwarmCompletionRouteAction::NotifyVerifierAndParkWorker
                            }
                            (false, false, _, true) => SwarmCompletionRouteAction::NotifyLeadDirect,
                            (false, _, _, false) => SwarmCompletionRouteAction::NotifyLeadDirect,
                            (true, _, _, true) => SwarmCompletionRouteAction::NotifyLeadVerified,
                            (true, _, true, false) => {
                                SwarmCompletionRouteAction::NotifyWorkerRework
                            }
                            (true, _, false, false) => SwarmCompletionRouteAction::NotifyLeadDirect,
                        };
                        assert_eq!(
                            evaluate_swarm_completion_route(facts),
                            Ok(expected),
                            "mismatch for {facts:?}"
                        );
                        count += 1;
                    }
                }
            }
        }
        assert_eq!(count, 16);
        assert_eq!(SWARM_COMPLETION_AUTO_MENTION_TABLE.len(), 6);
    }
}
