// @chip:circuit-pure
//! L2 plugin lifecycle & declarative bundle validation circuit.
//!
//! Wires:
//! - `PluginLifecycleChip`: `compat_gate` -> `permission_gate` -> `promotion_and_obs_guard` -> `fsm_and_cascade`
//! - `DeclarativeValidateChip`: DAG cycle check (`graph::topo_order_cycle_safe`) + policy table conflict check

use appsdk_chip_compiler::compile_chips;
use mini_config::{
    DeclarativeBundle, PluginAction, PluginEvent, PluginLifecycleStatus, PluginRiskTier,
    PromotionDecision, PLUGIN_PROMOTION_FLAGS,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::{eq, gt, in_range_incl},
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged},
    graph::topo_order_cycle_safe,
    logic::{and, not, or},
    mux::{mux2, require},
};
use std::collections::BTreeSet;

use crate::l0::{
    fsm_reduce_step, guard_can_seal_lkg, guard_eval_step, negotiate_compat,
    perm_check_plugin_risk_actor, CompatPolicy, CompatWire, FsmPolicy, GuardPolicy, GuardWire,
    PermissionPolicy, DEFAULT_COMPAT_POLICY, DEFAULT_GUARD_POLICY, DEFAULT_PERMISSION_POLICY,
    PLUGIN_FSM_POLICY,
};
use crate::l1::CordisCascadeMode;

/// Cold policy bundle injected into `PluginLifecycleChip`.
#[derive(Debug, Clone, Copy)]
pub struct PluginLifecyclePolicy {
    pub compat: CompatPolicy,
    pub permission: PermissionPolicy,
    pub guard: GuardPolicy,
    pub plugin_fsm: FsmPolicy<PluginLifecycleStatus, PluginEvent, PluginAction>,
    pub promotion_flags: &'static [FlagRow<PromotionDecision, 4>],
}

pub const DEFAULT_PLUGIN_LIFECYCLE_POLICY: PluginLifecyclePolicy = PluginLifecyclePolicy {
    compat: DEFAULT_COMPAT_POLICY,
    permission: DEFAULT_PERMISSION_POLICY,
    guard: DEFAULT_GUARD_POLICY,
    plugin_fsm: PLUGIN_FSM_POLICY,
    promotion_flags: PLUGIN_PROMOTION_FLAGS,
};

/// Compact request wire for `PluginLifecycleChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginLifecycleRequest<'a> {
    pub actor: &'a str,
    pub channel: &'a str,
    pub target: &'a str,
    pub risk_tier: PluginRiskTier,
    pub status: PluginLifecycleStatus,
    pub event: PluginEvent,
    pub is_plugin_write: bool,
    pub has_receipt: bool,
    pub checks_passed: bool,
    pub has_human_approval: bool,
    pub has_dependent_fibers: bool,
    pub observation_elapsed_ms: u64,
    pub consecutive_failures: u32,
    pub compat: CompatWire,
}

const _: () = assert!(std::mem::size_of::<PluginLifecycleRequest<'_>>() <= 128);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginLifecycleGuardWire<'a> {
    pub req: PluginLifecycleRequest<'a>,
    pub promotion_decision: PromotionDecision,
    pub should_rollback: bool,
    pub can_seal_lkg: bool,
}

/// Final outcome of `PluginLifecycleChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginLifecycleOutcome {
    pub next_status: PluginLifecycleStatus,
    pub action: PluginAction,
    pub promotion_decision: PromotionDecision,
    pub should_rollback: bool,
    pub can_seal_lkg: bool,
    pub cascade_mode: CordisCascadeMode,
}

const _: () = assert!(std::mem::size_of::<PluginLifecycleOutcome>() <= 64);

fn plc_check_compat<'a>(
    policy: &PluginLifecyclePolicy,
    mut req: PluginLifecycleRequest<'a>,
) -> Result<PluginLifecycleRequest<'a>, String> {
    req.compat = negotiate_compat(&policy.compat, req.compat)?;
    Ok(req)
}

fn plc_check_permission<'a>(
    policy: &PluginLifecyclePolicy,
    req: PluginLifecycleRequest<'a>,
) -> Result<PluginLifecycleRequest<'a>, String> {
    perm_check_plugin_risk_actor(
        &policy.permission,
        req.risk_tier,
        req.actor,
        req.channel,
        req.target,
        req.is_plugin_write,
        req.has_human_approval,
    )?;
    Ok(req)
}

fn plc_eval_promotion_and_obs<'a>(
    policy: &PluginLifecyclePolicy,
    req: PluginLifecycleRequest<'a>,
) -> Result<PluginLifecycleGuardWire<'a>, String> {
    let is_low_risk = eq(req.risk_tier, PluginRiskTier::Low);
    let flag_policy = FlagRowPolicy {
        rules: policy.promotion_flags,
    };
    let promotion_decision = decide_flag_row(
        &flag_policy,
        Tagged {
            value: [
                req.has_receipt,
                req.checks_passed,
                is_low_risk,
                req.has_human_approval,
            ],
            payload: (),
        },
    )?
    .value;
    let in_obs = eq(req.status, PluginLifecycleStatus::Observing);
    let guard_wire = GuardWire::new(
        req.observation_elapsed_ms,
        0,
        None,
        1,
        req.consecutive_failures,
        in_obs,
    );
    let guard_out = guard_eval_step(&policy.guard, guard_wire)?;
    let can_seal_lkg = guard_can_seal_lkg(&policy.guard, guard_out);
    Ok(PluginLifecycleGuardWire {
        req,
        promotion_decision,
        should_rollback: guard_out.should_rollback,
        can_seal_lkg,
    })
}

fn plc_reduce_fsm_and_cascade(
    policy: &PluginLifecyclePolicy,
    wire: PluginLifecycleGuardWire<'_>,
) -> Result<PluginLifecycleOutcome, String> {
    let effective_event = mux2(
        wire.should_rollback,
        PluginEvent::Rollback,
        mux2(
            and(
                eq(wire.req.status, PluginLifecycleStatus::Observing),
                wire.can_seal_lkg,
            ),
            PluginEvent::MarkLkg,
            wire.req.event,
        ),
    );
    let fsm_out = fsm_reduce_step(
        &policy.plugin_fsm,
        wire.req.actor,
        wire.req.status,
        effective_event,
    )?;
    let is_high_or_kernel = or(
        eq(wire.req.risk_tier, PluginRiskTier::High),
        eq(wire.req.risk_tier, PluginRiskTier::Kernel),
    );
    let cascade_mode = mux2(
        and(is_high_or_kernel, wire.req.has_dependent_fibers),
        CordisCascadeMode::CascadeSuspendDependents,
        CordisCascadeMode::ShadowDrainInPlace,
    );
    Ok(PluginLifecycleOutcome {
        next_status: fsm_out.to,
        action: fsm_out.action,
        promotion_decision: wire.promotion_decision,
        should_rollback: wire.should_rollback,
        can_seal_lkg: wire.can_seal_lkg,
        cascade_mode,
    })
}

/// Compiled L2 plugin lifecycle circuit (`PluginLifecycleChip`).
#[compile_chips(typed)]
pub fn plugin_lifecycle_chip<'a>(
) -> impl CompositeChip<PluginLifecyclePolicy, PluginLifecycleRequest<'a>, PluginLifecycleOutcome> {
    StaticChain::bind_chips(
        "PluginLifecycleChip",
        "plugin_lifecycle_request",
        "plugin_lifecycle_outcome",
        [
            Chip::new(
                "NegotiatePluginCompat",
                "plugin_lifecycle_request",
                "compat_ok_plugin",
                Effect::Pure,
                plc_check_compat,
            ),
            Chip::new(
                "AuthorizePluginActor",
                "compat_ok_plugin",
                "authorized_plugin",
                Effect::Pure,
                plc_check_permission,
            ),
            Chip::new(
                "EvaluatePromotionAndObs",
                "authorized_plugin",
                "guarded_plugin",
                Effect::Pure,
                plc_eval_promotion_and_obs,
            ),
            Chip::new(
                "ReducePluginFsmCascade",
                "guarded_plugin",
                "plugin_lifecycle_outcome",
                Effect::Pure,
                plc_reduce_fsm_and_cascade,
            ),
        ],
    )
}

/// Cold validation policy for declarative bundle verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclarativeValidationPolicy {
    pub min_compact_percent: u8,
    pub max_compact_percent: u8,
    pub max_output_tokens_limit: usize,
    pub require_non_empty_graph_id: bool,
}

pub const DEFAULT_DECLARATIVE_VALIDATION_POLICY: DeclarativeValidationPolicy =
    DeclarativeValidationPolicy {
        min_compact_percent: 10,
        max_compact_percent: 100,
        max_output_tokens_limit: 200_000,
        require_non_empty_graph_id: true,
    };

/// Declarative validation input carrying bundle + optional DAG edges for cycle checking.
#[derive(Debug, Clone)]
pub struct DeclarativeValidationInput<'a> {
    pub bundle: &'a DeclarativeBundle,
    pub dag_nodes: &'a [String],
    pub dag_edges: &'a [(String, String)],
}

/// Structured validation receipt returned by `DeclarativeValidateChip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarativeValidationOutcome {
    pub bundle_id: String,
    pub revision: u64,
    pub topo_nodes: usize,
    pub policy_override_count: usize,
    pub valid: bool,
}

fn decl_check_dag<'a>(
    policy: &DeclarativeValidationPolicy,
    input: DeclarativeValidationInput<'a>,
) -> Result<(DeclarativeValidationInput<'a>, usize), String> {
    let graph_id_ok = or(
        not(policy.require_non_empty_graph_id),
        not(input.bundle.reasoning_dag.graph_id.trim().is_empty()),
    );
    require(graph_id_ok, "DECLARATIVE_EMPTY_GRAPH_ID").map_err(str::to_string)?;
    let pct_ok = in_range_incl(
        input.bundle.reasoning_dag.compact_threshold_percent,
        policy.min_compact_percent,
        policy.max_compact_percent,
    );
    require(pct_ok, "DECLARATIVE_INVALID_COMPACT_THRESHOLD").map_err(str::to_string)?;
    let out_tok_ok = and(
        gt(input.bundle.reasoning_dag.max_output_tokens, 0),
        input.bundle.reasoning_dag.max_output_tokens <= policy.max_output_tokens_limit,
    );
    require(out_tok_ok, "DECLARATIVE_INVALID_OUTPUT_TOKEN_CAP").map_err(str::to_string)?;

    let topo = topo_order_cycle_safe(input.dag_nodes, input.dag_edges);
    require(topo.cycle_node_ids.is_empty(), "DECLARATIVE_DAG_CYCLE_DETECTED")
        .map_err(str::to_string)?;
    Ok((input, topo.order.len()))
}

fn decl_check_policy_tables(
    _policy: &DeclarativeValidationPolicy,
    (input, topo_nodes): (DeclarativeValidationInput<'_>, usize),
) -> Result<DeclarativeValidationOutcome, String> {
    let mut seen_table_ids = BTreeSet::new();
    let table_ids_ok = input.bundle.policy_overrides.iter().all(|(key, ov)| {
        let non_empty = and(not(key.trim().is_empty()), not(ov.table_id.trim().is_empty()));
        let key_matches = eq(key.trim(), ov.table_id.trim());
        let unique = seen_table_ids.insert(ov.table_id.trim());
        let rules_valid = or(not(ov.enabled), ov.rules.iter().all(|r| r.is_object()));
        and(non_empty, and(key_matches, and(unique, rules_valid)))
    });
    require(table_ids_ok, "DECLARATIVE_INVALID_OR_CONFLICTING_POLICY_TABLE")
        .map_err(str::to_string)?;

    Ok(DeclarativeValidationOutcome {
        bundle_id: input.bundle.bundle_id.clone(),
        revision: input.bundle.revision,
        topo_nodes,
        policy_override_count: input.bundle.policy_overrides.len(),
        valid: true,
    })
}

pub type DeclValidateOut = DeclarativeValidationOutcome;

/// Compiled L2 declarative bundle validator (`DeclarativeValidateChip`).
#[compile_chips(typed)]
pub fn declarative_validate_chip<'a>(
) -> impl CompositeChip<DeclarativeValidationPolicy, DeclarativeValidationInput<'a>, DeclValidateOut> {
    StaticChain::bind_chips(
        "DeclarativeValidateChip",
        "declarative_validation_input",
        "declarative_validation_outcome",
        [
            Chip::new(
                "ValidateDeclarativeDag",
                "declarative_validation_input",
                "dag_checked_declarative",
                Effect::Pure,
                decl_check_dag,
            ),
            Chip::new(
                "ValidatePolicyTableConflicts",
                "dag_checked_declarative",
                "declarative_validation_outcome",
                Effect::Pure,
                decl_check_policy_tables,
            ),
        ],
    )
}

/// Convenience helper validating a declarative bundle with optional DAG topology.
pub fn validate_declarative_bundle(
    bundle: &DeclarativeBundle,
    dag_nodes: &[String],
    dag_edges: &[(String, String)],
) -> Result<DeclarativeValidationOutcome, String> {
    declarative_validate_chip().run(
        &DEFAULT_DECLARATIVE_VALIDATION_POLICY,
        DeclarativeValidationInput {
            bundle,
            dag_nodes,
            dag_edges,
        },
    )
}
