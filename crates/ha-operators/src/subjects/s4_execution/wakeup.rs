// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use pipeline_runtime::operators::{cmp, mux};
use super::*;


// ---------------------------------------------------------------------------
// 2. S4_TASK_WAKEUP
//    CheckWakeupIdempotency -> PlanTaskWakeupRoute -> AdmittedTaskWakeup
// ---------------------------------------------------------------------------

/// Cold task & persistence state supplied to `S4_TASK_WAKEUP` via `&TaskWakeupContext`.
#[derive(Debug, Clone, Copy)]
pub struct TaskWakeupContext<'a> {
    pub snapshot: Option<&'a TaskSnapshot>,
    pub is_active: bool,
    pub already_persisted_in_input: bool,
    pub delivery_event_id: Option<&'a str>,
}

/// Compact hot-port request (`<= 64B`) entering `S4_TASK_WAKEUP`.
#[derive(Debug, Clone, Copy)]
pub struct TaskWakeupRequest<'a> {
    pub task_id: &'a str,
    pub reopen_reason: &'a str,
    pub progress_note: Option<&'a str>,
    pub source: &'a str,
}

/// Intermediate port emitted after verifying correlated `deliveryEventId` idempotency and source policy.
#[derive(Debug, Clone)]
pub struct WakeupIdempotencyChecked {
    pub task_id: String,
    pub is_duplicate: bool,
    pub source: &'static str,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
    pub delivery_event_id: Option<String>,
}

/// Step 1 of `s4_task_wakeup`: validates input source policy and detects duplicate delivery events.
fn decide_wakeup_idempotency<'a>(
    ctx: &TaskWakeupContext<'a>,
    req: TaskWakeupRequest<'a>,
) -> Result<WakeupIdempotencyChecked, String> {
    let spec = classify_task_input_source(
        Some(req.source),
        req.source == "steer",
        req.source == "answer",
    )
    .map_err(|e| e.to_string())?;
    let clean_ev = ctx
        .delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let is_duplicate = clean_ev.as_deref().is_some_and(|ev_id| {
        ctx.already_persisted_in_input
            || ctx
                .snapshot
                .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == ev_id))
    });
    Ok(WakeupIdempotencyChecked {
        task_id: req.task_id.to_string(),
        is_duplicate,
        source: spec.source,
        reopen_reason: req.reopen_reason.to_string(),
        progress_note: req.progress_note.map(ToString::to_string),
        delivery_event_id: clean_ev,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskWakeupRouteRule {
    pub is_duplicate: Option<bool>,
    pub has_snapshot: Option<bool>,
    pub is_archived_or_closed: Option<bool>,
    pub is_terminal: Option<bool>,
    pub is_active: Option<bool>,
    pub route: TaskWakeupRoute,
}

// @table:decisions object=TaskWakeupRouteDecision module=s4_execution
pub const TASK_WAKEUP_ROUTE_DECISION_TABLE: &[TaskWakeupRouteRule] = &[
    TaskWakeupRouteRule {
        is_duplicate: Some(true),
        has_snapshot: None,
        is_archived_or_closed: None,
        is_terminal: None,
        is_active: None,
        route: TaskWakeupRoute::SkipDuplicate,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(false),
        is_archived_or_closed: None,
        is_terminal: None,
        is_active: None,
        route: TaskWakeupRoute::SkipDuplicate,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(true),
        is_terminal: None,
        is_active: None,
        route: TaskWakeupRoute::SkipDuplicate,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(false),
        is_terminal: Some(true),
        is_active: None,
        route: TaskWakeupRoute::ReopenAndEnqueue,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(false),
        is_terminal: Some(false),
        is_active: Some(true),
        route: TaskWakeupRoute::DeferWhileActive,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(false),
        is_terminal: Some(false),
        is_active: Some(false),
        route: TaskWakeupRoute::EnqueueDirectly,
    },
];

/// Step 2 of `s4_task_wakeup`: evaluates Task FSM eligibility and chooses wakeup route
/// strictly via `TASK_WAKEUP_ROUTE_DECISION_TABLE`.
fn plan_task_wakeup_route<'a>(
    ctx: &TaskWakeupContext<'a>,
    checked: WakeupIdempotencyChecked,
) -> Result<AdmittedTaskWakeup, String> {
    let task_ref = ctx.snapshot.and_then(|snap| {
        TaskExecutionRef::new(
            &checked.task_id,
            ProjectScopeId::parse_optional(snap.project_id.as_deref()),
        )
        .ok()
    });
    let is_archived_or_closed = ctx
        .snapshot
        .is_some_and(|s| s.archived || s.stage == Some(TaskStage::Closed));
    let is_terminal = ctx
        .snapshot
        .is_some_and(|s| crate::shared_chips::shared_task_lifecycle_flags(s.status).is_terminal);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let route = appsdk_table_engine::find_rule(TASK_WAKEUP_ROUTE_DECISION_TABLE, |r| {
        m(r.is_duplicate, checked.is_duplicate)
            && m(r.has_snapshot, ctx.snapshot.is_some())
            && m(r.is_archived_or_closed, is_archived_or_closed)
            && m(r.is_terminal, is_terminal)
            && m(r.is_active, ctx.is_active)
    })
    .expect("TASK_WAKEUP_ROUTE_DECISION_TABLE rules must be disjoint")
    .expect("TASK_WAKEUP_ROUTE_DECISION_TABLE must be exhaustive")
    .route;

    mux::gate_opt(
        cmp::eq(route, TaskWakeupRoute::ReopenAndEnqueue),
        ctx.snapshot,
    )
    .flatten()
    .into_iter()
    .try_for_each(|snap| {
        evaluate_task_transition(snap, TaskOp::Reopen, &TaskOpContext::default()).map(|_| ())
    })?;

    Ok(AdmittedTaskWakeup::mint(
        __mint_seal(),
        AdmittedTaskWakeupInput {
            task: task_ref,
            route,
            source: checked.source,
            delivery_event_id: checked.delivery_event_id,
            reopen_reason: checked.reopen_reason,
            progress_note: checked.progress_note,
        },
    ))
}

pub const CHIP_CHAIN_S4_TASK_WAKEUP: ChipChainSpec<2> = ChipChainSpec::new(
    "S4TaskWakeup",
    "task_wakeup_request",
    "admitted_task_wakeup",
    [
        ChipStepSpec::new("L0IdempotencyGate", "task_wakeup_request", "wakeup_idempotency_checked", Effect::Pure),
        ChipStepSpec::new("PlanTaskWakeupRoute", "wakeup_idempotency_checked", "admitted_task_wakeup", Effect::Pure),
    ],
);

/// Compile-time wired S4 Task wakeup routing chip (`S4TaskWakeup`).

pub fn s4_task_wakeup<'a>(
) -> impl CompositeChip<TaskWakeupContext<'a>, TaskWakeupRequest<'a>, AdmittedTaskWakeup> {
    Chain2::new(
        &CHIP_CHAIN_S4_TASK_WAKEUP,
        decide_wakeup_idempotency,
        plan_task_wakeup_route,
    )
}
