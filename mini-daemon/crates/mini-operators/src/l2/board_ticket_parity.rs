// @chip:circuit-pure
//! Final Parity Wave 2 circuits for Unified Scoped Swarm Board routing and
//! Non-Blocking Ticket lifecycle/binding (`origin/main` PRs #567, #569, #571, #572).

use appsdk_chip_compiler::compile_chips;
use appsdk_table_engine::find_rule;
use mini_config::{
    BoardLane, BoardLaneRule, BoardMessageKindSpec, LedgerAction, StatusGroupMatchRow,
    SwarmBoardFilter, SwarmBoardScope, SwarmCompletionRouteAction, SwarmModelSwitchAction,
    SwarmModelSwitchRule, TaskStatus, TicketBindingAction, TicketBindingDecisionRow,
    TicketBindingSource, TicketEvent, TicketStatus, BOARD_LANE_TABLE, BOARD_MESSAGE_KIND_TABLE,
    STATUS_GROUP_MATCH_TABLE, SWARM_BOARD_FILTER_TABLE, SWARM_BOARD_SCOPE_TABLE,
    SWARM_COMPLETION_AUTO_MENTION_TABLE, SWARM_MODEL_SWITCH_TABLE, TICKET_BINDING_POLICY_TABLE,
    TICKET_TRANSITIONS,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::eq,
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged},
    fsm::TransitionRow,
    logic::{and, not, or},
    mux::{mux2, require},
};

use crate::l0::{fsm_reduce_step, FsmPolicy};

// ---------------------------------------------------------------------------
// 1. Shared lookup helpers & direct pure helpers for Scoped Swarm Board
// ---------------------------------------------------------------------------

fn lookup_kv_lower<T: Copy>(
    table: &[(&str, T)],
    raw: &str,
    err: &'static str,
) -> Result<T, &'static str> {
    let key = raw.trim().to_ascii_lowercase();
    find_rule(table, |&(name, _)| name == key.as_str())?
        .map(|row| row.1)
        .ok_or(err)
}

fn lookup_unique_map<R, O>(
    rows: &[R],
    pred: impl Fn(&R) -> bool,
    map: impl Fn(&R) -> O,
    err: &'static str,
) -> Result<O, &'static str> {
    find_rule(rows, pred)?.map(map).ok_or(err)
}

/// Normalize a wire scope string (`"project"` | `"global"`) via `SWARM_BOARD_SCOPE_TABLE`.
pub fn normalize_swarm_board_scope(raw: &str) -> Result<SwarmBoardScope, &'static str> {
    lookup_kv_lower(SWARM_BOARD_SCOPE_TABLE, raw, "SWARM_BOARD_SCOPE_UNKNOWN")
}

/// Normalize a wire filter string (`"all"` | `"assign_done"` | `"mentions_me"`) via `SWARM_BOARD_FILTER_TABLE`.
pub fn normalize_swarm_board_filter(raw: &str) -> Result<SwarmBoardFilter, &'static str> {
    lookup_kv_lower(SWARM_BOARD_FILTER_TABLE, raw, "SWARM_BOARD_FILTER_UNKNOWN")
}

/// Classify a Swarm Board message `kind` via `BOARD_MESSAGE_KIND_TABLE`.
pub fn classify_board_message_kind(kind: &str) -> Result<BoardMessageKindSpec, &'static str> {
    lookup_kv_lower(BOARD_MESSAGE_KIND_TABLE, kind, "BOARD_MESSAGE_KIND_UNKNOWN")
}

/// Classify `(TaskStatus, archived)` -> `BoardLane` via `BOARD_LANE_TABLE`.
pub fn classify_board_lane(status: TaskStatus, archived: bool) -> Result<BoardLane, &'static str> {
    lookup_unique_map(
        BOARD_LANE_TABLE,
        |r| and(eq(r.status, status), eq(r.archived, archived)),
        |r| r.lane,
        "BOARD_LANE_NO_MATCH",
    )
}

/// Check whether a `BoardLane` belongs to a UI status group (`"active"` | `"completed"`).
pub fn lane_matches_status_group(group: &str, lane: BoardLane) -> Result<bool, &'static str> {
    let key = group.trim().to_ascii_lowercase();
    lookup_unique_map(
        STATUS_GROUP_MATCH_TABLE,
        |r| and(r.group == key.as_str(), eq(r.lane, lane)),
        |r| r.matches,
        "STATUS_GROUP_NO_MATCH",
    )
}

/// Evaluate exhaustive 16-case completion auto-mention routing via `SWARM_COMPLETION_AUTO_MENTION_TABLE`.
pub fn evaluate_swarm_completion_route(
    completing_is_verifier: bool,
    has_assigned_live_verifier: bool,
    has_worker_target: bool,
    verdict_ok: bool,
) -> Result<SwarmCompletionRouteAction, String> {
    decide_flag_row(
        &FlagRowPolicy {
            rules: SWARM_COMPLETION_AUTO_MENTION_TABLE,
        },
        Tagged {
            value: [
                completing_is_verifier,
                has_assigned_live_verifier,
                has_worker_target,
                verdict_ok,
            ],
            payload: (),
        },
    )
    .map(|t| t.value)
}

/// Evaluate hot-switching model/provider on a Swarm task via `SWARM_MODEL_SWITCH_TABLE`.
pub fn evaluate_swarm_model_switch(
    status: TaskStatus,
    is_closed: bool,
    has_target_provider_or_model: bool,
) -> Result<SwarmModelSwitchAction, &'static str> {
    let row = find_rule(SWARM_MODEL_SWITCH_TABLE, |r| {
        let st_ok = r.status.is_none_or(|expected| eq(expected, status));
        let cl_ok = r.is_closed.is_none_or(|expected| eq(expected, is_closed));
        let tg_ok = r
            .has_target_provider_or_model
            .is_none_or(|expected| eq(expected, has_target_provider_or_model));
        and(st_ok, and(cl_ok, tg_ok))
    })?
    .ok_or("SWARM_MODEL_SWITCH_NO_MATCH")?;
    Ok(row.action)
}

// ---------------------------------------------------------------------------
// 2. ScopedBoardRouteChip
// ---------------------------------------------------------------------------

/// Cold policy bundle injected into `ScopedBoardRouteChip`.
#[derive(Debug, Clone, Copy)]
pub struct ScopedBoardRoutePolicy {
    pub scope_table: &'static [(&'static str, SwarmBoardScope)],
    pub filter_table: &'static [(&'static str, SwarmBoardFilter)],
    pub kind_table: &'static [(&'static str, BoardMessageKindSpec)],
    pub lane_table: &'static [BoardLaneRule],
    pub status_group_table: &'static [StatusGroupMatchRow],
    pub completion_flags: &'static [FlagRow<SwarmCompletionRouteAction, 4>],
    pub model_switch_rules: &'static [SwarmModelSwitchRule],
}

pub const DEFAULT_SCOPED_BOARD_ROUTE_POLICY: ScopedBoardRoutePolicy = ScopedBoardRoutePolicy {
    scope_table: SWARM_BOARD_SCOPE_TABLE,
    filter_table: SWARM_BOARD_FILTER_TABLE,
    kind_table: BOARD_MESSAGE_KIND_TABLE,
    lane_table: BOARD_LANE_TABLE,
    status_group_table: STATUS_GROUP_MATCH_TABLE,
    completion_flags: SWARM_COMPLETION_AUTO_MENTION_TABLE,
    model_switch_rules: SWARM_MODEL_SWITCH_TABLE,
};

/// Input wire for `ScopedBoardRouteChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopedBoardRouteRequest<'a> {
    pub scope: &'a str,
    pub filter: &'a str,
    pub message_kind: &'a str,
    pub status_group: &'a str,
    pub task_status: TaskStatus,
    pub task_archived: bool,
    pub task_closed: bool,
    pub has_target_provider_or_model: bool,
    pub completing_is_verifier: bool,
    pub has_assigned_live_verifier: bool,
    pub has_worker_target: bool,
    pub verdict_ok: bool,
}

const _: () = assert!(std::mem::size_of::<ScopedBoardRouteRequest<'_>>() <= 128);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopedBoardClassifiedWire {
    pub req_task_status: TaskStatus,
    pub req_task_closed: bool,
    pub req_has_target_provider_or_model: bool,
    pub completing_is_verifier: bool,
    pub has_assigned_live_verifier: bool,
    pub has_worker_target: bool,
    pub verdict_ok: bool,
    pub scope: SwarmBoardScope,
    pub filter: SwarmBoardFilter,
    pub is_interrupt: bool,
    pub is_lifecycle: bool,
    pub is_assign_or_done: bool,
    pub lane: BoardLane,
    pub matches_status_group: bool,
}

/// Output routing decision emitted by `ScopedBoardRouteChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopedBoardRouteOutcome {
    pub scope: SwarmBoardScope,
    pub filter: SwarmBoardFilter,
    pub is_interrupt: bool,
    pub is_lifecycle: bool,
    pub is_assign_or_done: bool,
    pub lane: BoardLane,
    pub matches_status_group: bool,
    pub completion_route: SwarmCompletionRouteAction,
    pub model_switch_allowed: bool,
    pub model_switch_action: SwarmModelSwitchAction,
}

const _: () = assert!(std::mem::size_of::<ScopedBoardRouteOutcome>() <= 64);

fn sboard_normalize_and_classify(
    policy: &ScopedBoardRoutePolicy,
    req: ScopedBoardRouteRequest<'_>,
) -> Result<ScopedBoardClassifiedWire, String> {
    let scope_key = req.scope.trim().to_ascii_lowercase();
    let scope = find_rule(policy.scope_table, |&(k, _)| k == scope_key.as_str())
        .map_err(str::to_string)?
        .ok_or_else(|| "SWARM_BOARD_SCOPE_UNKNOWN".to_string())?
        .1;
    let filter_key = req.filter.trim().to_ascii_lowercase();
    let filter = find_rule(policy.filter_table, |&(k, _)| k == filter_key.as_str())
        .map_err(str::to_string)?
        .ok_or_else(|| "SWARM_BOARD_FILTER_UNKNOWN".to_string())?
        .1;
    let kind_key = req.message_kind.trim().to_ascii_lowercase();
    let kind_spec = find_rule(policy.kind_table, |&(k, _)| k == kind_key.as_str())
        .map_err(str::to_string)?
        .ok_or_else(|| "BOARD_MESSAGE_KIND_UNKNOWN".to_string())?
        .1;
    let lane = find_rule(policy.lane_table, |r| {
        and(eq(r.status, req.task_status), eq(r.archived, req.task_archived))
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "BOARD_LANE_NO_MATCH".to_string())?
    .lane;
    let group_key = req.status_group.trim().to_ascii_lowercase();
    let matches_status_group = find_rule(policy.status_group_table, |r| {
        and(r.group == group_key.as_str(), eq(r.lane, lane))
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "STATUS_GROUP_NO_MATCH".to_string())?
    .matches;
    let is_assign_or_done = or(kind_key == "assign", kind_key == "done");

    Ok(ScopedBoardClassifiedWire {
        req_task_status: req.task_status,
        req_task_closed: req.task_closed,
        req_has_target_provider_or_model: req.has_target_provider_or_model,
        completing_is_verifier: req.completing_is_verifier,
        has_assigned_live_verifier: req.has_assigned_live_verifier,
        has_worker_target: req.has_worker_target,
        verdict_ok: req.verdict_ok,
        scope,
        filter,
        is_interrupt: kind_spec.is_interrupt,
        is_lifecycle: kind_spec.is_lifecycle,
        is_assign_or_done,
        lane,
        matches_status_group,
    })
}

fn sboard_route_and_model_switch(
    policy: &ScopedBoardRoutePolicy,
    wire: ScopedBoardClassifiedWire,
) -> Result<ScopedBoardRouteOutcome, String> {
    let completion_route = decide_flag_row(
        &FlagRowPolicy {
            rules: policy.completion_flags,
        },
        Tagged {
            value: [
                wire.completing_is_verifier,
                wire.has_assigned_live_verifier,
                wire.has_worker_target,
                wire.verdict_ok,
            ],
            payload: (),
        },
    )?
    .value;
    let switch_action = find_rule(policy.model_switch_rules, |r| {
        let st_ok = r
            .status
            .is_none_or(|expected| eq(expected, wire.req_task_status));
        let cl_ok = r
            .is_closed
            .is_none_or(|expected| eq(expected, wire.req_task_closed));
        let tg_ok = r
            .has_target_provider_or_model
            .is_none_or(|expected| eq(expected, wire.req_has_target_provider_or_model));
        and(st_ok, and(cl_ok, tg_ok))
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "SWARM_MODEL_SWITCH_NO_MATCH".to_string())?
    .action;
    let model_switch_allowed = eq(switch_action, SwarmModelSwitchAction::Allow);

    Ok(ScopedBoardRouteOutcome {
        scope: wire.scope,
        filter: wire.filter,
        is_interrupt: wire.is_interrupt,
        is_lifecycle: wire.is_lifecycle,
        is_assign_or_done: wire.is_assign_or_done,
        lane: wire.lane,
        matches_status_group: wire.matches_status_group,
        completion_route,
        model_switch_allowed,
        model_switch_action: switch_action,
    })
}

/// Compiled L2 unified scoped Swarm Board routing circuit (`ScopedBoardRouteChip`).
#[compile_chips(typed)]
pub fn scoped_board_route_chip<'a>() -> impl CompositeChip<ScopedBoardRoutePolicy, ScopedBoardRouteRequest<'a>, ScopedBoardRouteOutcome> {
    StaticChain::bind_chips(
        "ScopedBoardRouteChip",
        "scoped_board_route_request",
        "scoped_board_route_outcome",
        [
            Chip::new(
                "ClassifyBoardScopeKindLane",
                "scoped_board_route_request",
                "classified_board_route",
                Effect::Pure,
                sboard_normalize_and_classify,
            ),
            Chip::new(
                "ResolveCompletionAndModelSwitch",
                "classified_board_route",
                "scoped_board_route_outcome",
                Effect::Pure,
                sboard_route_and_model_switch,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. Direct pure helpers for Non-Blocking Ticket
// ---------------------------------------------------------------------------

/// Evaluate automated non-blocking Ticket binding via `TICKET_BINDING_POLICY_TABLE`.
pub fn eval_ticket_binding_policy(
    engineering_task: bool,
    source: TicketBindingSource,
) -> Result<TicketBindingAction, &'static str> {
    lookup_unique_map(
        TICKET_BINDING_POLICY_TABLE,
        |r| and(eq(r.engineering_task, engineering_task), eq(r.source, source)),
        |r| r.action,
        "TICKET_BINDING_NO_MATCH",
    )
}

/// Non-blocking coupling advisory for ticket kind/evidence (never hard-refuses execution).
pub fn ticket_kind_coupling_advisory(
    ticket_kind: &str,
    has_linked_bugs: bool,
    has_review_receipt: bool,
) -> Option<&'static str> {
    let kind = ticket_kind.trim().to_ascii_lowercase();
    let is_eng = or(kind == "engineering", kind == "bug_fix");
    let missing_bugs = and(is_eng, not(has_linked_bugs));
    let missing_receipt = and(is_eng, not(has_review_receipt));
    mux2(
        missing_bugs,
        Some("advisory: engineering ticket has no linked bugs"),
        mux2(
            missing_receipt,
            Some("advisory: engineering ticket has no attached review receipt"),
            None,
        ),
    )
}

// ---------------------------------------------------------------------------
// 4. NonBlockingTicketChip
// ---------------------------------------------------------------------------

/// Cold policy bundle injected into `NonBlockingTicketChip`.
#[derive(Debug, Clone, Copy)]
pub struct NonBlockingTicketPolicy {
    pub transitions: &'static [TransitionRow<TicketStatus, TicketEvent, LedgerAction>],
    pub binding_rules: &'static [TicketBindingDecisionRow],
    pub require_non_empty_actor: bool,
}

pub const DEFAULT_NON_BLOCKING_TICKET_POLICY: NonBlockingTicketPolicy = NonBlockingTicketPolicy {
    transitions: TICKET_TRANSITIONS,
    binding_rules: TICKET_BINDING_POLICY_TABLE,
    require_non_empty_actor: true,
};

/// Input wire for `NonBlockingTicketChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NonBlockingTicketRequest<'a> {
    pub actor: &'a str,
    pub ticket_kind: &'a str,
    pub from: TicketStatus,
    pub event: TicketEvent,
    pub engineering_task: bool,
    pub binding_source: TicketBindingSource,
    pub has_linked_bugs: bool,
    pub has_review_receipt: bool,
}

const _: () = assert!(std::mem::size_of::<NonBlockingTicketRequest<'_>>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NonBlockingTicketFsmWire<'a> {
    pub ticket_kind: &'a str,
    pub engineering_task: bool,
    pub binding_source: TicketBindingSource,
    pub has_linked_bugs: bool,
    pub has_review_receipt: bool,
    pub from: TicketStatus,
    pub to: TicketStatus,
    pub action: LedgerAction,
}

/// Output emitted by `NonBlockingTicketChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NonBlockingTicketOutcome {
    pub from: TicketStatus,
    pub to: TicketStatus,
    pub action: LedgerAction,
    pub binding_action: TicketBindingAction,
    pub notify_issuer: bool,
    pub advisory: Option<&'static str>,
}

const _: () = assert!(std::mem::size_of::<NonBlockingTicketOutcome>() <= 64);

fn nticket_reduce_fsm<'a>(
    policy: &NonBlockingTicketPolicy,
    req: NonBlockingTicketRequest<'a>,
) -> Result<NonBlockingTicketFsmWire<'a>, String> {
    let fsm_policy = FsmPolicy {
        transitions: policy.transitions,
        require_non_empty_actor: policy.require_non_empty_actor,
    };
    let out = fsm_reduce_step(&fsm_policy, req.actor, req.from, req.event)?;
    Ok(NonBlockingTicketFsmWire {
        ticket_kind: req.ticket_kind,
        engineering_task: req.engineering_task,
        binding_source: req.binding_source,
        has_linked_bugs: req.has_linked_bugs,
        has_review_receipt: req.has_review_receipt,
        from: out.from,
        to: out.to,
        action: out.action,
    })
}

fn nticket_bind_and_notify(
    policy: &NonBlockingTicketPolicy,
    wire: NonBlockingTicketFsmWire<'_>,
) -> Result<NonBlockingTicketOutcome, String> {
    let binding_row = find_rule(policy.binding_rules, |r| {
        and(
            eq(r.engineering_task, wire.engineering_task),
            eq(r.source, wire.binding_source),
        )
    })
    .map_err(str::to_string)?;
    require(binding_row.is_some(), "TICKET_BINDING_NO_MATCH").map_err(str::to_string)?;
    let binding_action = binding_row
        .map(|r| r.action)
        .unwrap_or(TicketBindingAction::BindExisting);
    let notify_issuer = or(
        eq(wire.to, TicketStatus::Resolved),
        eq(wire.to, TicketStatus::Rejected),
    );
    let advisory = ticket_kind_coupling_advisory(
        wire.ticket_kind,
        wire.has_linked_bugs,
        wire.has_review_receipt,
    );
    Ok(NonBlockingTicketOutcome {
        from: wire.from,
        to: wire.to,
        action: wire.action,
        binding_action,
        notify_issuer,
        advisory,
    })
}

/// Compiled L2 non-blocking Ticket FSM, binding, advisory & `@issuer` return circuit.
#[compile_chips(typed)]
pub fn non_blocking_ticket_chip<'a>() -> impl CompositeChip<NonBlockingTicketPolicy, NonBlockingTicketRequest<'a>, NonBlockingTicketOutcome> {
    StaticChain::bind_chips(
        "NonBlockingTicketChip",
        "non_blocking_ticket_request",
        "non_blocking_ticket_outcome",
        [
            Chip::new(
                "ReduceNonBlockingTicketFsm",
                "non_blocking_ticket_request",
                "reduced_ticket_fsm",
                Effect::Pure,
                nticket_reduce_fsm,
            ),
            Chip::new(
                "BindTicketAndNotifyIssuer",
                "reduced_ticket_fsm",
                "non_blocking_ticket_outcome",
                Effect::Pure,
                nticket_bind_and_notify,
            ),
        ],
    )
}
