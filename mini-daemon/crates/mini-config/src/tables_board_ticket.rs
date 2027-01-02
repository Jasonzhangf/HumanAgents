//! Unified Scoped Swarm Board, Non-Blocking Ticket Lifecycle, and Model Switch policy tables
//! aligned 1-to-1 with `origin/main` (`6ad0e870f`: PRs #567, #569, #570, #571, #572).
//!
//! Strictly conforms to AppSDK Table Taxonomy v1 (zero single/two-field wrapper structs,
//! reuses standard generic `FlagRow` and `TransitionRow`, unique `@table:*` IDs).

use crate::entities::{TaskStatus, TicketStatus};
use crate::tables::LedgerAction;
use pipeline_runtime::operators::{
    flag_lut::{FlagRow, ANY, IS, NOT},
    fsm::TransitionRow,
};
use serde::{Deserialize, Serialize};

/// Canonical Swarm Board lane classification shared across backend snapshots and WebUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardLane {
    Running,
    #[default]
    Waiting,
    ReadyForReview,
    Completed,
    Archived,
}

/// Scoped Swarm Board visibility (`project` vs `global`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmBoardScope {
    #[default]
    Project,
    Global,
}

/// Scoped Swarm Board message filter (`all` | `assign_done` | `mentions_me`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmBoardFilter {
    #[default]
    All,
    AssignDone,
    MentionsMe,
}

/// Classification of one Swarm Board message wire `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardMessageKindSpec {
    pub is_interrupt: bool,
    pub is_lifecycle: bool,
}

/// Deterministic auto-mention route selected when a swarm worker or verifier finishes a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmCompletionRouteAction {
    NotifyVerifierAndParkWorker,
    NotifyLeadDirect,
    NotifyLeadVerified,
    NotifyWorkerRework,
}

/// Policy verdict for hot-switching provider/model on a Swarm task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwarmModelSwitchAction {
    Allow,
    Deny { reason: &'static str },
}

/// Rule row for `SWARM_MODEL_SWITCH_TABLE` (>= 3 heterogeneous fields + explicit output).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmModelSwitchRule {
    pub status: Option<TaskStatus>,
    pub is_closed: Option<bool>,
    pub has_target_provider_or_model: Option<bool>,
    pub action: SwarmModelSwitchAction,
}

/// Source candidate for automated non-blocking Ticket binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketBindingSource {
    ExplicitEngineering,
    ExplicitLightweight,
    BugActiveEngineering,
    BugActiveLightweight,
    ParentEngineering,
    ParentLightweight,
    ValidatedOpenBugsNoActiveTicket,
    None,
}

/// Non-blocking Ticket binding action (zero `RejectFailClosed` — never hard-refuses tasks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketBindingAction {
    BindExisting,
    MintEngineeringTicket,
    MintSubticket,
    MintRootTicket,
}

/// Row for `TICKET_BINDING_POLICY_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketBindingDecisionRow {
    pub engineering_task: bool,
    pub source: TicketBindingSource,
    pub action: TicketBindingAction,
}

/// Row for `BOARD_LANE_TABLE` mapping `(TaskStatus, archived)` -> `BoardLane`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardLaneRule {
    pub status: TaskStatus,
    pub archived: bool,
    pub lane: BoardLane,
}

/// Row for `STATUS_GROUP_MATCH_TABLE` filtering `BoardLane` by UI status group (`active` | `completed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusGroupMatchRow {
    pub group: &'static str,
    pub lane: BoardLane,
    pub matches: bool,
}

/// All 11 Swarm Board message kinds matching `origin/main`:
/// - `assign`, `done`: interrupt + lifecycle
/// - `question`, `blocker`, `status`: interrupt only
/// - `post`, `note`, `progress`, `brief`, `handoff`, `review_ok`: silent without `@mention`
// @table:protocols id=mini_config.board_message_kind direction=req_in
pub const BOARD_MESSAGE_KIND_TABLE: &[(&str, BoardMessageKindSpec)] = &[
    ("assign", BoardMessageKindSpec { is_interrupt: true, is_lifecycle: true }),
    ("done", BoardMessageKindSpec { is_interrupt: true, is_lifecycle: true }),
    ("question", BoardMessageKindSpec { is_interrupt: true, is_lifecycle: false }),
    ("blocker", BoardMessageKindSpec { is_interrupt: true, is_lifecycle: false }),
    ("status", BoardMessageKindSpec { is_interrupt: true, is_lifecycle: false }),
    ("post", BoardMessageKindSpec { is_interrupt: false, is_lifecycle: false }),
    ("note", BoardMessageKindSpec { is_interrupt: false, is_lifecycle: false }),
    ("progress", BoardMessageKindSpec { is_interrupt: false, is_lifecycle: false }),
    ("brief", BoardMessageKindSpec { is_interrupt: false, is_lifecycle: false }),
    ("handoff", BoardMessageKindSpec { is_interrupt: false, is_lifecycle: false }),
    ("review_ok", BoardMessageKindSpec { is_interrupt: false, is_lifecycle: false }),
];

// @table:protocols id=mini_config.swarm_board_scope direction=req_in
pub const SWARM_BOARD_SCOPE_TABLE: &[(&str, SwarmBoardScope)] = &[
    ("project", SwarmBoardScope::Project),
    ("global", SwarmBoardScope::Global),
];

// @table:protocols id=mini_config.swarm_board_filter direction=req_in
pub const SWARM_BOARD_FILTER_TABLE: &[(&str, SwarmBoardFilter)] = &[
    ("all", SwarmBoardFilter::All),
    ("assign_done", SwarmBoardFilter::AssignDone),
    ("mentions_me", SwarmBoardFilter::MentionsMe),
];

/// Exhaustive 4-flag auto-mention completion routing table (partitions all 16 combinations):
/// `[completing_is_verifier, has_assigned_live_verifier, has_worker_target, verdict_ok]`.
// @table:decisions id=mini_config.swarm_completion_auto_mention hit=unique object=Board
pub const SWARM_COMPLETION_AUTO_MENTION_TABLE: &[FlagRow<SwarmCompletionRouteAction, 4>] = &[
    // 1. Worker completed ok with assigned live verifier (2 combinations).
    FlagRow { when: [NOT, IS, ANY, IS], out: SwarmCompletionRouteAction::NotifyVerifierAndParkWorker },
    // 2. Worker completed ok without assigned live verifier (2 combinations).
    FlagRow { when: [NOT, NOT, ANY, IS], out: SwarmCompletionRouteAction::NotifyLeadDirect },
    // 3. Worker failed/non-ok routes directly to Lead (4 combinations).
    FlagRow { when: [NOT, ANY, ANY, NOT], out: SwarmCompletionRouteAction::NotifyLeadDirect },
    // 4. Verifier passed routes verified receipt to Lead (4 combinations).
    FlagRow { when: [IS, ANY, ANY, IS], out: SwarmCompletionRouteAction::NotifyLeadVerified },
    // 5. Verifier rejected with worker target routes rework directly to Worker (2 combinations).
    FlagRow { when: [IS, ANY, IS, NOT], out: SwarmCompletionRouteAction::NotifyWorkerRework },
    // 6. Verifier rejected without worker target escalates directly to Lead (2 combinations).
    FlagRow { when: [IS, ANY, NOT, NOT], out: SwarmCompletionRouteAction::NotifyLeadDirect },
];

// @table:decisions id=mini_config.swarm_model_switch hit=unique object=SwarmModelSwitch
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
    SwarmModelSwitchRule { status: Some(TaskStatus::Created), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
    SwarmModelSwitchRule { status: Some(TaskStatus::Waiting), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
    SwarmModelSwitchRule { status: Some(TaskStatus::Blocked), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
    SwarmModelSwitchRule { status: Some(TaskStatus::ReadyForReview), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
    SwarmModelSwitchRule { status: Some(TaskStatus::Succeeded), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
    SwarmModelSwitchRule { status: Some(TaskStatus::Stopped), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
    SwarmModelSwitchRule { status: Some(TaskStatus::Failed), is_closed: Some(false), has_target_provider_or_model: Some(true), action: SwarmModelSwitchAction::Allow },
];

/// Exhaustive `(TaskStatus, archived)` -> `BoardLane` classification table.
// @table:decisions id=mini_config.board_lane hit=unique object=Board
pub const BOARD_LANE_TABLE: &[BoardLaneRule] = &[
    BoardLaneRule { status: TaskStatus::Created, archived: false, lane: BoardLane::Waiting },
    BoardLaneRule { status: TaskStatus::Queued, archived: false, lane: BoardLane::Waiting },
    BoardLaneRule { status: TaskStatus::Running, archived: false, lane: BoardLane::Running },
    BoardLaneRule { status: TaskStatus::Waiting, archived: false, lane: BoardLane::Waiting },
    BoardLaneRule { status: TaskStatus::Blocked, archived: false, lane: BoardLane::Waiting },
    BoardLaneRule { status: TaskStatus::ReadyForReview, archived: false, lane: BoardLane::ReadyForReview },
    BoardLaneRule { status: TaskStatus::Succeeded, archived: false, lane: BoardLane::Completed },
    BoardLaneRule { status: TaskStatus::Stopped, archived: false, lane: BoardLane::Completed },
    BoardLaneRule { status: TaskStatus::Failed, archived: false, lane: BoardLane::Completed },
    BoardLaneRule { status: TaskStatus::Created, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Queued, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Running, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Waiting, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Blocked, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::ReadyForReview, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Succeeded, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Stopped, archived: true, lane: BoardLane::Archived },
    BoardLaneRule { status: TaskStatus::Failed, archived: true, lane: BoardLane::Archived },
];

/// Status group (`active` | `completed`) x `BoardLane` membership table.
// @table:decisions id=mini_config.status_group_match hit=unique object=Board
pub const STATUS_GROUP_MATCH_TABLE: &[StatusGroupMatchRow] = &[
    StatusGroupMatchRow { group: "active", lane: BoardLane::Running, matches: true },
    StatusGroupMatchRow { group: "active", lane: BoardLane::Waiting, matches: true },
    StatusGroupMatchRow { group: "active", lane: BoardLane::ReadyForReview, matches: true },
    StatusGroupMatchRow { group: "active", lane: BoardLane::Completed, matches: false },
    StatusGroupMatchRow { group: "active", lane: BoardLane::Archived, matches: false },
    StatusGroupMatchRow { group: "completed", lane: BoardLane::Running, matches: false },
    StatusGroupMatchRow { group: "completed", lane: BoardLane::Waiting, matches: false },
    StatusGroupMatchRow { group: "completed", lane: BoardLane::ReadyForReview, matches: false },
    StatusGroupMatchRow { group: "completed", lane: BoardLane::Completed, matches: true },
    StatusGroupMatchRow { group: "completed", lane: BoardLane::Archived, matches: false },
];

/// Non-blocking automated Ticket Binding Policy matching `origin/main` (16 exhaustive rows).
// @table:decisions id=mini_config.ticket_binding_policy hit=unique object=TicketBinding
pub const TICKET_BINDING_POLICY_TABLE: &[TicketBindingDecisionRow] = &[
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::ExplicitEngineering, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::ExplicitLightweight, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::BugActiveEngineering, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::BugActiveLightweight, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::ParentEngineering, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::ParentLightweight, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket, action: TicketBindingAction::MintEngineeringTicket },
    TicketBindingDecisionRow { engineering_task: true, source: TicketBindingSource::None, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::ExplicitEngineering, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::ExplicitLightweight, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::BugActiveEngineering, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::BugActiveLightweight, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::ParentEngineering, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::ParentLightweight, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket, action: TicketBindingAction::BindExisting },
    TicketBindingDecisionRow { engineering_task: false, source: TicketBindingSource::None, action: TicketBindingAction::BindExisting },
];

/// Canonical non-blocking Ticket FSM events (`triage`, `start`, `update`, `resolve`, `reject`, `audit`, `reopen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketEvent {
    Triage,
    Start,
    Update,
    Resolve,
    Reject,
    Audit,
    Reopen,
}

/// Non-blocking Ticket lifecycle transitions matching `origin/main`:
/// - `Open`/`Triaged`/`InProgress` can all `Resolve` or `Reject` directly without hard-blocking guards.
/// - `Reopen` transitions `Triaged`/`InProgress`/`Resolved`/`Rejected` back to `Open`.
/// - `Update` and `Audit` preserve state non-destructively across valid statuses.
/// - `Unknown` fails closed to `Reject` only.
// @table:transitions id=mini_config.ticket_fsm initial=Open terminal=Resolved,Rejected
pub const TICKET_TRANSITIONS: &[TransitionRow<TicketStatus, TicketEvent, LedgerAction>] = &[
    TransitionRow { from: TicketStatus::Open, on: TicketEvent::Triage, to: TicketStatus::Triaged, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::InProgress, on: TicketEvent::Triage, to: TicketStatus::Triaged, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Open, on: TicketEvent::Start, to: TicketStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Triaged, on: TicketEvent::Start, to: TicketStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Open, on: TicketEvent::Update, to: TicketStatus::Open, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Triaged, on: TicketEvent::Update, to: TicketStatus::Triaged, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::InProgress, on: TicketEvent::Update, to: TicketStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Open, on: TicketEvent::Resolve, to: TicketStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Triaged, on: TicketEvent::Resolve, to: TicketStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::InProgress, on: TicketEvent::Resolve, to: TicketStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Open, on: TicketEvent::Reject, to: TicketStatus::Rejected, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Triaged, on: TicketEvent::Reject, to: TicketStatus::Rejected, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::InProgress, on: TicketEvent::Reject, to: TicketStatus::Rejected, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Unknown, on: TicketEvent::Reject, to: TicketStatus::Rejected, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Triaged, on: TicketEvent::Reopen, to: TicketStatus::Open, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::InProgress, on: TicketEvent::Reopen, to: TicketStatus::Open, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Resolved, on: TicketEvent::Reopen, to: TicketStatus::Open, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Rejected, on: TicketEvent::Reopen, to: TicketStatus::Open, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Open, on: TicketEvent::Audit, to: TicketStatus::Open, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Triaged, on: TicketEvent::Audit, to: TicketStatus::Triaged, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::InProgress, on: TicketEvent::Audit, to: TicketStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Resolved, on: TicketEvent::Audit, to: TicketStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: TicketStatus::Rejected, on: TicketEvent::Audit, to: TicketStatus::Rejected, action: LedgerAction::AppendLedger },
];

#[cfg(test)]
mod tests {
    use super::*;
    use pipeline_runtime::operators::flag_lut::FlagRowPolicy;
    use pipeline_runtime::operators::fsm::transition_reduce;

    #[test]
    fn completion_auto_mention_exhaustively_covers_all_16_flag_combinations() {
        let policy = FlagRowPolicy {
            rules: SWARM_COMPLETION_AUTO_MENTION_TABLE,
        };
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    for d in [false, true] {
                        let res = policy.decide([a, b, c, d]);
                        assert!(res.is_ok(), "combination [{a},{b},{c},{d}] must resolve uniquely");
                    }
                }
            }
        }
        assert_eq!(
            policy.decide([false, true, false, true]).unwrap(),
            SwarmCompletionRouteAction::NotifyVerifierAndParkWorker
        );
        assert_eq!(
            policy.decide([true, false, true, false]).unwrap(),
            SwarmCompletionRouteAction::NotifyWorkerRework
        );
        assert_eq!(
            policy.decide([true, false, false, true]).unwrap(),
            SwarmCompletionRouteAction::NotifyLeadVerified
        );
        assert_eq!(
            policy.decide([true, false, false, false]).unwrap(),
            SwarmCompletionRouteAction::NotifyLeadDirect
        );
    }

    #[test]
    fn board_message_kinds_and_non_blocking_ticket_transitions_match_origin_main() {
        assert_eq!(BOARD_MESSAGE_KIND_TABLE.len(), 11);
        assert_eq!(TICKET_BINDING_POLICY_TABLE.len(), 16);
        assert_eq!(
            transition_reduce(TICKET_TRANSITIONS, TicketStatus::Open, TicketEvent::Resolve)
                .unwrap()
                .to,
            TicketStatus::Resolved
        );
        assert_eq!(
            transition_reduce(TICKET_TRANSITIONS, TicketStatus::Resolved, TicketEvent::Reopen)
                .unwrap()
                .to,
            TicketStatus::Open
        );
        assert!(
            transition_reduce(TICKET_TRANSITIONS, TicketStatus::Rejected, TicketEvent::Resolve)
                .is_err()
        );
    }
}
