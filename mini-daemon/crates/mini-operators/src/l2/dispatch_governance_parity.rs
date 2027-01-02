// @chip:circuit-pure
//! Wave 2 parity circuits for delivery acceptance adjudication, unified op/query
//! dispatch routing (`RESOURCE_OP_DISPATCH_TABLE` / `RESOURCE_QUERY_DISPATCH_TABLE`),
//! and `selfSourceRepoPath` dual-interactive TechMaster governance.

use appsdk_chip_compiler::compile_chips;
use appsdk_table_engine::find_rule;
use mini_config::{
    DispatchGuardPolicyRow, ResourceOpSpec, ResourceQuerySpec, DISPATCH_GUARD_POLICY_TABLE,
    RESOURCE_OP_DISPATCH_TABLE, RESOURCE_QUERY_DISPATCH_TABLE,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::eq,
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged, ANY, IS, NOT},
    identity::key_eq,
    logic::{and, not, or},
    mux::require,
};

use crate::l0::{
    perm_check_special_gates, scope_check_boundary, PermissionPolicy, PermissionWire, ScopePolicy,
    ScopeWire, DEFAULT_PERMISSION_POLICY, DEFAULT_SCOPE_POLICY,
};

// ---------------------------------------------------------------------------
// 1. ReviewGateChip (engineering delivery acceptance decoupled from turn.end)
// ---------------------------------------------------------------------------

/// Verdict emitted by `adjudicate_engineering_delivery_acceptance` (`ReviewGateChip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeliveryAcceptanceVerdict {
    AcceptDelivery,
    RejectMissingReceipt,
    RejectFailedReview,
    RejectStaleDeliveryVersion,
    RejectOpenBlockers,
}

/// Fact vector: `[has_receipt, receipt_passed, delivery_version_matches, has_open_blockers]`.
// @table:decisions id=mini_operators.delivery_acceptance_flags hit=unique object=Task
pub const DELIVERY_ACCEPTANCE_FLAGS: &[FlagRow<DeliveryAcceptanceVerdict, 4>] = &[
    FlagRow { when: [NOT, ANY, ANY, ANY], out: DeliveryAcceptanceVerdict::RejectMissingReceipt },
    FlagRow { when: [IS, NOT, ANY, ANY], out: DeliveryAcceptanceVerdict::RejectFailedReview },
    FlagRow { when: [IS, IS, NOT, ANY], out: DeliveryAcceptanceVerdict::RejectStaleDeliveryVersion },
    FlagRow { when: [IS, IS, IS, IS], out: DeliveryAcceptanceVerdict::RejectOpenBlockers },
    FlagRow { when: [IS, IS, IS, NOT], out: DeliveryAcceptanceVerdict::AcceptDelivery },
];

/// Cold policy for `ReviewGateChip`.
#[derive(Debug, Clone, Copy)]
pub struct ReviewGatePolicy {
    pub rules: &'static [FlagRow<DeliveryAcceptanceVerdict, 4>],
    pub require_matching_delivery_version: bool,
}

pub const DEFAULT_REVIEW_GATE_POLICY: ReviewGatePolicy = ReviewGatePolicy {
    rules: DELIVERY_ACCEPTANCE_FLAGS,
    require_matching_delivery_version: true,
};

/// Input wire for engineering delivery acceptance adjudication (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewGateRequest {
    pub turn_ended: bool,
    pub has_review_receipt: bool,
    pub receipt_verdict_passed: bool,
    pub current_delivery_version: u64,
    pub reviewed_delivery_version: u64,
    pub has_open_blockers: bool,
}

const _: () = assert!(std::mem::size_of::<ReviewGateRequest>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewGateCheckedWire {
    pub req: ReviewGateRequest,
    pub version_matches: bool,
}

/// Outcome emitted by `ReviewGateChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewGateOutcome {
    pub verdict: DeliveryAcceptanceVerdict,
    pub accepted: bool,
    pub auto_closed_by_turn_end: bool,
}

const _: () = assert!(std::mem::size_of::<ReviewGateOutcome>() <= 64);

fn rgate_check_evidence(
    policy: &ReviewGatePolicy,
    req: ReviewGateRequest,
) -> Result<ReviewGateCheckedWire, String> {
    let version_matches = or(
        not(policy.require_matching_delivery_version),
        and(
            req.reviewed_delivery_version > 0,
            eq(req.current_delivery_version, req.reviewed_delivery_version),
        ),
    );
    Ok(ReviewGateCheckedWire {
        req,
        version_matches,
    })
}

fn rgate_adjudicate_verdict(
    policy: &ReviewGatePolicy,
    wire: ReviewGateCheckedWire,
) -> Result<ReviewGateOutcome, String> {
    let verdict = decide_flag_row(
        &FlagRowPolicy {
            rules: policy.rules,
        },
        Tagged {
            value: [
                wire.req.has_review_receipt,
                wire.req.receipt_verdict_passed,
                wire.version_matches,
                wire.req.has_open_blockers,
            ],
            payload: (),
        },
    )?
    .value;
    let accepted = eq(verdict, DeliveryAcceptanceVerdict::AcceptDelivery);
    Ok(ReviewGateOutcome {
        verdict,
        accepted,
        auto_closed_by_turn_end: false,
    })
}

/// Compiled L2 engineering delivery acceptance circuit (`ReviewGateChip`).
#[compile_chips(typed)]
pub fn review_gate_chip() -> impl CompositeChip<ReviewGatePolicy, ReviewGateRequest, ReviewGateOutcome> {
    StaticChain::bind_chips(
        "ReviewGateChip",
        "review_gate_request",
        "review_gate_outcome",
        [
            Chip::new(
                "CheckDeliveryEvidence",
                "review_gate_request",
                "checked_delivery_evidence",
                Effect::Pure,
                rgate_check_evidence,
            ),
            Chip::new(
                "AdjudicateDeliveryAcceptance",
                "checked_delivery_evidence",
                "review_gate_outcome",
                Effect::Pure,
                rgate_adjudicate_verdict,
            ),
        ],
    )
}

/// Canonical pure entry point decoupled from `turn.end`.
pub fn adjudicate_engineering_delivery_acceptance(
    policy: &ReviewGatePolicy,
    req: ReviewGateRequest,
) -> Result<ReviewGateOutcome, String> {
    review_gate_chip().run(policy, req)
}

// ---------------------------------------------------------------------------
// 2. OpRouteAdjudicateChip & QueryRouteAdjudicateChip (136 ops + 40 queries)
// ---------------------------------------------------------------------------

/// Cold policy for both `OpRouteAdjudicateChip` and `QueryRouteAdjudicateChip`.
#[derive(Debug, Clone, Copy)]
pub struct DispatchAdjudicatePolicy {
    pub scope: ScopePolicy,
    pub permission: PermissionPolicy,
    pub ops: &'static [ResourceOpSpec],
    pub queries: &'static [ResourceQuerySpec],
    pub guard_policies: &'static [DispatchGuardPolicyRow],
}

pub const DEFAULT_DISPATCH_ADJUDICATE_POLICY: DispatchAdjudicatePolicy = DispatchAdjudicatePolicy {
    scope: DEFAULT_SCOPE_POLICY,
    permission: DEFAULT_PERMISSION_POLICY,
    ops: RESOURCE_OP_DISPATCH_TABLE,
    queries: RESOURCE_QUERY_DISPATCH_TABLE,
    guard_policies: DISPATCH_GUARD_POLICY_TABLE,
};

/// Input wire for `OpRouteAdjudicateChip` / `QueryRouteAdjudicateChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchRouteRequest<'a> {
    pub key: &'a str,
    pub actor: &'a str,
    pub project_id: &'a str,
    pub channel: &'a str,
    pub is_external: bool,
    pub human_confirmed: bool,
}

const _: () = assert!(std::mem::size_of::<DispatchRouteRequest<'_>>() <= 128);

/// Resolved dispatch outcome shared by both op and query circuits (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchRouteOutcome {
    pub key: &'static str,
    pub resource_or_object: &'static str,
    pub handler_plane: &'static str,
    pub guard: &'static str,
    pub authorized: bool,
}

const _: () = assert!(std::mem::size_of::<DispatchRouteOutcome>() <= 128);

fn lookup_dispatch_row<'a, R: 'static>(
    rows: &'static [R],
    req: DispatchRouteRequest<'a>,
    matches: impl Fn(&R, &str) -> bool,
    not_found_err: &'static str,
) -> Result<(DispatchRouteRequest<'a>, &'static R), String> {
    let key = req.key.trim();
    require(not(key.is_empty()), not_found_err).map_err(str::to_string)?;
    let spec = find_rule(rows, |row| matches(row, key))
        .map_err(str::to_string)?
        .ok_or_else(|| not_found_err.to_string())?;
    Ok((req, spec))
}
fn check_dispatch_scope_and_guard(
    policy: &DispatchAdjudicatePolicy,
    req: DispatchRouteRequest<'_>,
    guard: &'static str,
) -> Result<(), String> {
    let scope_wire = ScopeWire::new(req.actor, req.project_id, req.channel, req.is_external);
    scope_check_boundary(&policy.scope, scope_wire)?;
    let rule = find_rule(policy.guard_policies, |r| eq(r.guard, guard))
        .map_err(str::to_string)?
        .ok_or_else(|| "DISPATCH_GUARD_UNKNOWN".to_string())?;
    let perm_wire = PermissionWire::new(
        req.actor,
        req.channel,
        req.key,
        false,
        rule.requires_human_ui,
    );
    perm_check_special_gates(&policy.permission, perm_wire)?;
    let confirm_ok = or(not(rule.requires_confirmed), req.human_confirmed);
    require(confirm_ok, "DISPATCH_HUMAN_CONFIRM_REQUIRED").map_err(str::to_string)?;
    let actor = req.actor.trim();
    let is_human = eq(actor, policy.permission.human_actor);
    let is_tm = or(
        eq(actor, policy.permission.plugin_write_actor),
        actor.ends_with(":tech_master"),
    );
    require(
        or(not(rule.requires_tech_master_or_human), or(is_human, is_tm)),
        "DISPATCH_TECH_MASTER_OR_HUMAN_REQUIRED",
    )
    .map_err(str::to_string)?;
    let is_ceo = or(eq(actor, "global:ceo"), eq(actor, "ceo"));
    require(
        or(not(rule.requires_human_or_ceo), or(is_human, is_ceo)),
        "DISPATCH_HUMAN_OR_CEO_REQUIRED",
    )
    .map_err(str::to_string)?;
    let is_sentinel = or(
        eq(actor, "global:memory"),
        or(eq(actor, "sentinel"), actor.ends_with(":sentinel")),
    );
    require(
        or(not(rule.requires_human_or_sentinel), or(is_human, is_sentinel)),
        "DISPATCH_HUMAN_OR_SENTINEL_REQUIRED",
    )
    .map_err(str::to_string)
}

fn build_authorized_dispatch(
    policy: &DispatchAdjudicatePolicy,
    req: DispatchRouteRequest<'_>,
    key: &'static str,
    resource_or_object: &'static str,
    handler_plane: &'static str,
    guard: &'static str,
) -> Result<DispatchRouteOutcome, String> {
    check_dispatch_scope_and_guard(policy, req, guard)?;
    Ok(DispatchRouteOutcome {
        key,
        resource_or_object,
        handler_plane,
        guard,
        authorized: true,
    })
}

fn op_lookup_spec<'a>(
    policy: &DispatchAdjudicatePolicy,
    req: DispatchRouteRequest<'a>,
) -> Result<(DispatchRouteRequest<'a>, &'static ResourceOpSpec), String> {
    lookup_dispatch_row(
        policy.ops,
        req,
        |row, key| eq(row.op, key),
        "RESOURCE_OP_UNKNOWN",
    )
}

fn op_authorize_dispatch(
    policy: &DispatchAdjudicatePolicy,
    (req, spec): (DispatchRouteRequest<'_>, &'static ResourceOpSpec),
) -> Result<DispatchRouteOutcome, String> {
    build_authorized_dispatch(
        policy,
        req,
        spec.op,
        spec.resource,
        spec.handler_plane,
        spec.guard,
    )
}

/// Compiled L2 resource op adjudicator covering all 145 `RESOURCE_OP_DISPATCH_TABLE` entries.
#[compile_chips(typed)]
pub fn op_route_adjudicate_chip<'a>(
) -> impl CompositeChip<DispatchAdjudicatePolicy, DispatchRouteRequest<'a>, DispatchRouteOutcome> {
    StaticChain::bind_chips(
        "OpRouteAdjudicateChip",
        "op_route_request",
        "op_route_outcome",
        [
            Chip::new(
                "LookupResourceOpSpec",
                "op_route_request",
                "matched_resource_op",
                Effect::Pure,
                op_lookup_spec,
            ),
            Chip::new(
                "AuthorizeResourceOp",
                "matched_resource_op",
                "op_route_outcome",
                Effect::Pure,
                op_authorize_dispatch,
            ),
        ],
    )
}

fn query_lookup_spec<'a>(
    policy: &DispatchAdjudicatePolicy,
    req: DispatchRouteRequest<'a>,
) -> Result<(DispatchRouteRequest<'a>, &'static ResourceQuerySpec), String> {
    lookup_dispatch_row(
        policy.queries,
        req,
        |row, key| eq(row.route, key),
        "RESOURCE_QUERY_UNKNOWN",
    )
}

fn query_authorize_dispatch(
    policy: &DispatchAdjudicatePolicy,
    (req, spec): (DispatchRouteRequest<'_>, &'static ResourceQuerySpec),
) -> Result<DispatchRouteOutcome, String> {
    build_authorized_dispatch(
        policy,
        req,
        spec.route,
        spec.object,
        spec.handler_plane,
        spec.guard,
    )
}

/// Compiled L2 resource query adjudicator covering all 40 `RESOURCE_QUERY_DISPATCH_TABLE` entries.
#[compile_chips(typed)]
pub fn query_route_adjudicate_chip<'a>(
) -> impl CompositeChip<DispatchAdjudicatePolicy, DispatchRouteRequest<'a>, DispatchRouteOutcome> {
    StaticChain::bind_chips(
        "QueryRouteAdjudicateChip",
        "query_route_request",
        "query_route_outcome",
        [
            Chip::new(
                "LookupResourceQuerySpec",
                "query_route_request",
                "matched_resource_query",
                Effect::Pure,
                query_lookup_spec,
            ),
            Chip::new(
                "AuthorizeResourceQuery",
                "matched_resource_query",
                "query_route_outcome",
                Effect::Pure,
                query_authorize_dispatch,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. SelfSourceTechMasterChip (`selfSourceRepoPath` dual-interactive + plugin write ban)
// ---------------------------------------------------------------------------

/// Decision emitted by `SelfSourceTechMasterChip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelfSourceVerdict {
    AllowDualInteractive,
    AllowNonSelfProject,
    DenyImplicitOnSelfSource,
    DenyNonTechMasterPluginWrite,
    DenyRoleNotBound,
}

/// Fact vector: `[is_self_source, is_plugin_write, is_tech_master, is_explicit]`.
// @table:decisions id=mini_operators.self_source_tech_master_flags hit=unique object=Workspace
pub const SELF_SOURCE_TECH_MASTER_FLAGS: &[FlagRow<SelfSourceVerdict, 4>] = &[
    FlagRow { when: [ANY, IS, NOT, ANY], out: SelfSourceVerdict::DenyNonTechMasterPluginWrite },
    FlagRow { when: [NOT, NOT, ANY, ANY], out: SelfSourceVerdict::AllowNonSelfProject },
    FlagRow { when: [NOT, IS, IS, ANY], out: SelfSourceVerdict::AllowDualInteractive },
    FlagRow { when: [IS, IS, IS, ANY], out: SelfSourceVerdict::AllowDualInteractive },
    FlagRow { when: [IS, NOT, IS, ANY], out: SelfSourceVerdict::AllowDualInteractive },
    FlagRow { when: [IS, NOT, NOT, IS], out: SelfSourceVerdict::AllowDualInteractive },
    FlagRow { when: [IS, NOT, NOT, NOT], out: SelfSourceVerdict::DenyImplicitOnSelfSource },
];

/// Cold policy for `SelfSourceTechMasterChip`.
#[derive(Debug, Clone, Copy)]
pub struct SelfSourcePolicy {
    pub self_source_repo_path: &'static str,
    pub rules: &'static [FlagRow<SelfSourceVerdict, 4>],
}

pub const DEFAULT_SELF_SOURCE_POLICY: SelfSourcePolicy = SelfSourcePolicy {
    self_source_repo_path: "",
    rules: SELF_SOURCE_TECH_MASTER_FLAGS,
};

/// Input wire for `SelfSourceTechMasterChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfSourceRequest<'a> {
    pub project_repo_path: &'a str,
    pub actor_role: &'a str,
    pub is_plugin_write: bool,
}

const _: () = assert!(std::mem::size_of::<SelfSourceRequest<'_>>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfSourceFlagsWire {
    pub is_self_source: bool,
    pub is_plugin_write: bool,
    pub is_tech_master: bool,
    pub is_explicit: bool,
}

/// Output verdict emitted by `SelfSourceTechMasterChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfSourceOutcome {
    pub verdict: SelfSourceVerdict,
    pub allowed: bool,
    pub is_self_source: bool,
    pub requires_dual_interactive: bool,
}

const _: () = assert!(std::mem::size_of::<SelfSourceOutcome>() <= 64);

fn ssrc_classify_flags(
    policy: &SelfSourcePolicy,
    req: SelfSourceRequest<'_>,
) -> Result<SelfSourceFlagsWire, String> {
    let self_path = policy.self_source_repo_path.trim().trim_end_matches('/');
    let proj_path = req.project_repo_path.trim().trim_end_matches('/');
    let is_self_source = and(not(self_path.is_empty()), eq(self_path, proj_path));
    let is_tech_master = key_eq(req.actor_role, "tech_master");
    let is_explicit = key_eq(req.actor_role, "explicit");
    Ok(SelfSourceFlagsWire {
        is_self_source,
        is_plugin_write: req.is_plugin_write,
        is_tech_master,
        is_explicit,
    })
}

fn ssrc_decide_binding(
    policy: &SelfSourcePolicy,
    flags: SelfSourceFlagsWire,
) -> Result<SelfSourceOutcome, String> {
    let verdict = decide_flag_row(
        &FlagRowPolicy {
            rules: policy.rules,
        },
        Tagged {
            value: [
                flags.is_self_source,
                flags.is_plugin_write,
                flags.is_tech_master,
                flags.is_explicit,
            ],
            payload: (),
        },
    )?
    .value;
    let allowed = or(
        eq(verdict, SelfSourceVerdict::AllowDualInteractive),
        eq(verdict, SelfSourceVerdict::AllowNonSelfProject),
    );
    Ok(SelfSourceOutcome {
        verdict,
        allowed,
        is_self_source: flags.is_self_source,
        requires_dual_interactive: flags.is_self_source,
    })
}

/// Compiled L2 `selfSourceRepoPath` dual-interactive & TechMaster plugin-write gate.
#[compile_chips(typed)]
pub fn self_source_tech_master_chip<'a>(
) -> impl CompositeChip<SelfSourcePolicy, SelfSourceRequest<'a>, SelfSourceOutcome> {
    StaticChain::bind_chips(
        "SelfSourceTechMasterChip",
        "self_source_request",
        "self_source_outcome",
        [
            Chip::new(
                "ClassifySelfSourceRole",
                "self_source_request",
                "classified_self_source_flags",
                Effect::Pure,
                ssrc_classify_flags,
            ),
            Chip::new(
                "DecideSelfSourceBinding",
                "classified_self_source_flags",
                "self_source_outcome",
                Effect::Pure,
                ssrc_decide_binding,
            ),
        ],
    )
}
