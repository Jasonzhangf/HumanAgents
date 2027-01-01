// @chip:circuit-pure
//! L2 unified entity command & query circuit driving Task, Session, Bug, Ticket,
//! Board, Design, and Memory purely from cold FSM & policy tables.

use appsdk_chip_compiler::compile_chips;
use mini_config::{
    BugEvent, BugStatus, DesignSessionStatus, EntityKind, LedgerAction, TaskAction, TaskEvent,
    TaskStatus, TicketEvent, TicketStatus,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::fold::PageSlice;
use pipeline_runtime::operators::fsm::{EnabledOp, TransitionOut};
use pipeline_runtime::operators::mux::require;

use crate::l0::{
    fold_paginate, fsm_project_enabled_ops, fsm_reduce_step, perm_authorize_matrix,
    perm_check_special_gates, scope_canonical_entity, scope_check_boundary, CollectionPolicy,
    DesignAction, DesignEvent, FsmPolicy, PermissionPolicy, PermissionWire, ScopePolicy, ScopeWire,
    BUG_FSM_POLICY, DEFAULT_COLLECTION_POLICY, DEFAULT_PERMISSION_POLICY, DEFAULT_SCOPE_POLICY,
    DESIGN_FSM_POLICY, TASK_FSM_POLICY, TICKET_FSM_POLICY,
};

/// Cold policy bundle for the unified L2 entity engine.
#[derive(Debug, Clone, Copy)]
pub struct EntityEnginePolicy {
    pub scope: ScopePolicy,
    pub permission: PermissionPolicy,
    pub collection: CollectionPolicy,
    pub task_fsm: FsmPolicy<TaskStatus, TaskEvent, TaskAction>,
    pub bug_fsm: FsmPolicy<BugStatus, BugEvent, LedgerAction>,
    pub ticket_fsm: FsmPolicy<TicketStatus, TicketEvent, LedgerAction>,
    pub design_fsm: FsmPolicy<DesignSessionStatus, DesignEvent, DesignAction>,
}

pub const DEFAULT_ENTITY_ENGINE_POLICY: EntityEnginePolicy = EntityEnginePolicy {
    scope: DEFAULT_SCOPE_POLICY,
    permission: DEFAULT_PERMISSION_POLICY,
    collection: DEFAULT_COLLECTION_POLICY,
    task_fsm: TASK_FSM_POLICY,
    bug_fsm: BUG_FSM_POLICY,
    ticket_fsm: TICKET_FSM_POLICY,
    design_fsm: DESIGN_FSM_POLICY,
};

/// Compact generic entity command input (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityCommandRequest<'a> {
    pub raw_entity: &'a str,
    pub entity_kind: EntityKind,
    pub actor: &'a str,
    pub project_id: &'a str,
    pub channel: &'a str,
    pub target: &'a str,
    pub is_external: bool,
    pub op_name: &'a str,
}

const _: () = assert!(std::mem::size_of::<EntityCommandRequest<'_>>() <= 128);

/// Canonicalized, authorized entity command plan emitted by `EntityCommandChip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityCommandOutcome {
    pub canonical_entity: String,
    pub entity_kind: EntityKind,
    pub authorized: bool,
    pub op_name: String,
}

fn entity_check_scope<'a>(
    policy: &EntityEnginePolicy,
    req: EntityCommandRequest<'a>,
) -> Result<(EntityCommandRequest<'a>, String), String> {
    let scope_wire = ScopeWire::new(req.actor, req.project_id, req.channel, req.is_external);
    scope_check_boundary(&policy.scope, scope_wire)?;
    let canonical = scope_canonical_entity(&policy.scope, req.raw_entity).map_err(str::to_string)?;
    require(!canonical.is_empty(), "ENTITY_CANONICAL_EMPTY").map_err(str::to_string)?;
    Ok((req, canonical))
}

fn entity_check_permission<'a>(
    policy: &EntityEnginePolicy,
    (req, canonical): (EntityCommandRequest<'a>, String),
) -> Result<(EntityCommandRequest<'a>, String), String> {
    let perm_wire = PermissionWire::new(req.actor, req.channel, req.target, false, false);
    perm_check_special_gates(&policy.permission, perm_wire)
        .and_then(|w| perm_authorize_matrix(&policy.permission, w))?;
    Ok((req, canonical))
}

fn entity_emit_plan(
    _policy: &EntityEnginePolicy,
    (req, canonical): (EntityCommandRequest<'_>, String),
) -> Result<EntityCommandOutcome, String> {
    Ok(EntityCommandOutcome {
        canonical_entity: canonical,
        entity_kind: req.entity_kind,
        authorized: true,
        op_name: req.op_name.trim().to_string(),
    })
}

/// Compiled L2 unified entity admission/command circuit (`EntityCommandChip`).
#[compile_chips(typed)]
pub fn entity_command_chip<'a>(
) -> impl CompositeChip<EntityEnginePolicy, EntityCommandRequest<'a>, EntityCommandOutcome> {
    StaticChain::bind_chips(
        "EntityCommandChip",
        "entity_command_request",
        "entity_command_outcome",
        [
            Chip::new(
                "CanonicalizeEntityScope",
                "entity_command_request",
                "scoped_entity_command",
                Effect::Pure,
                entity_check_scope,
            ),
            Chip::new(
                "AuthorizeEntityCommand",
                "scoped_entity_command",
                "authorized_entity_command",
                Effect::Pure,
                entity_check_permission,
            ),
            Chip::new(
                "BuildEntityCommandPlan",
                "authorized_entity_command",
                "entity_command_outcome",
                Effect::Pure,
                entity_emit_plan,
            ),
        ],
    )
}

/// Pure generic FSM command dispatch for `Task`.
pub fn exec_task_fsm(
    policy: &EntityEnginePolicy,
    actor: &str,
    from: TaskStatus,
    on: TaskEvent,
) -> Result<TransitionOut<TaskStatus, TaskEvent, TaskAction>, String> {
    fsm_reduce_step(&policy.task_fsm, actor, from, on)
}

/// Pure generic FSM command dispatch for `Bug`.
pub fn exec_bug_fsm(
    policy: &EntityEnginePolicy,
    actor: &str,
    from: BugStatus,
    on: BugEvent,
) -> Result<TransitionOut<BugStatus, BugEvent, LedgerAction>, String> {
    fsm_reduce_step(&policy.bug_fsm, actor, from, on)
}

/// Pure generic FSM command dispatch for `Ticket`.
pub fn exec_ticket_fsm(
    policy: &EntityEnginePolicy,
    actor: &str,
    from: TicketStatus,
    on: TicketEvent,
) -> Result<TransitionOut<TicketStatus, TicketEvent, LedgerAction>, String> {
    fsm_reduce_step(&policy.ticket_fsm, actor, from, on)
}

/// Pure generic FSM command dispatch for `Design`.
pub fn exec_design_fsm(
    policy: &EntityEnginePolicy,
    actor: &str,
    from: DesignSessionStatus,
    on: DesignEvent,
) -> Result<TransitionOut<DesignSessionStatus, DesignEvent, DesignAction>, String> {
    fsm_reduce_step(&policy.design_fsm, actor, from, on)
}

/// Generic query pagination using L0 `collection_fold`.
pub fn query_entities_page<'a, T>(
    policy: &EntityEnginePolicy,
    items: &'a [T],
    offset: usize,
    limit: usize,
) -> PageSlice<'a, T> {
    fold_paginate(&policy.collection, items, offset, limit)
}

/// Generic `enabled_ops` projection backed by L0 `fsm_transition`.
pub fn query_enabled_ops<S: PartialEq, O: Copy>(
    rows: &[pipeline_runtime::operators::fsm::EnabledOpRow<S, O>],
    state: &S,
) -> Vec<EnabledOp<O>> {
    fsm_project_enabled_ops(rows, state)
}
