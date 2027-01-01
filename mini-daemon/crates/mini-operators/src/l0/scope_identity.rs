// @chip:circuit-pure
//! L0 canonical actor/project/session attribution and scope boundary check chip.
//!
//! Uses `pipeline_runtime::operators::{identity, parse_gate, logic, mux, cmp}`.

use mini_config::{SidecarPrefixTarget, ENTITY_ALIASES, SIDECAR_METHOD_PREFIXES};
use pipeline_runtime::operators::{
    cmp::eq,
    identity::{canonical_key, key_eq, AliasRow},
    logic::{and, not, or},
    mux::{mux2, require},
    parse_gate::{
        path_within_prefixes, prefix_route_lut, split_kv_pair, strip_prefix_gate, PrefixRouteRow,
    },
};

/// Cold policy for identity canonicalization and scope boundary checks.
#[derive(Debug, Clone, Copy)]
pub struct ScopePolicy {
    pub entity_aliases: &'static [AliasRow],
    pub method_prefixes: &'static [PrefixRouteRow<SidecarPrefixTarget>],
    pub external_channel: &'static str,
    pub implicit_role_suffix: &'static str,
}

pub const DEFAULT_SCOPE_POLICY: ScopePolicy = ScopePolicy {
    entity_aliases: ENTITY_ALIASES,
    method_prefixes: SIDECAR_METHOD_PREFIXES,
    external_channel: "http",
    implicit_role_suffix: ":implicit",
};

/// Compact `Copy` wire for L0 scope attribution (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopeWire<'a> {
    pub actor: &'a str,
    pub project_id: &'a str,
    pub channel: &'a str,
    pub is_external: bool,
    pub scope_valid: bool,
}

const _: () = assert!(std::mem::size_of::<ScopeWire<'_>>() <= 64);

impl<'a> ScopeWire<'a> {
    pub const fn new(
        actor: &'a str,
        project_id: &'a str,
        channel: &'a str,
        is_external: bool,
    ) -> Self {
        Self {
            actor,
            project_id,
            channel,
            is_external,
            scope_valid: false,
        }
    }
}

/// Step 1: Verify actor and project attribution are non-empty and respect external `:implicit` boundary.
pub fn scope_check_boundary<'a>(
    policy: &ScopePolicy,
    mut wire: ScopeWire<'a>,
) -> Result<ScopeWire<'a>, String> {
    let actor = wire.actor.trim();
    let project = wire.project_id.trim();
    require(not(actor.is_empty()), "SCOPE_ACTOR_EMPTY").map_err(str::to_string)?;
    require(not(project.is_empty()), "SCOPE_PROJECT_EMPTY").map_err(str::to_string)?;

    let targets_implicit = actor.ends_with(policy.implicit_role_suffix);
    let external_channel = or(wire.is_external, key_eq(wire.channel, policy.external_channel));
    let forbidden_implicit = and(external_channel, targets_implicit);
    require(not(forbidden_implicit), "SCOPE_EXTERNAL_IMPLICIT_FORBIDDEN")
        .map_err(str::to_string)?;

    wire.scope_valid = mux2(not(forbidden_implicit), true, false);
    Ok(wire)
}

/// Canonicalize an entity resource name using `ENTITY_ALIASES` (or policy table).
pub fn scope_canonical_entity(policy: &ScopePolicy, raw: &str) -> Result<String, &'static str> {
    canonical_key(raw, policy.entity_aliases)
}

/// Route a Sidecar JSON-RPC method string by byte prefix via `parse_gate::prefix_route_lut`.
pub fn scope_route_sidecar_method(
    policy: &ScopePolicy,
    method: &str,
) -> Result<SidecarPrefixTarget, &'static str> {
    prefix_route_lut(policy.method_prefixes, method.trim().as_bytes())
}

/// Split `<project>:<role>` agent keys into `(project, role)` deterministically.
pub fn scope_split_agent_key(agent_key: &str) -> Result<(&str, &str), &'static str> {
    split_kv_pair(agent_key, ':')
}

/// Verify actor belongs to target project (`global:ceo` or exact matching project prefix).
pub fn scope_actor_in_project(agent_key: &str, target_project: &str) -> bool {
    let is_global_ceo = key_eq(agent_key, "global:ceo");
    let matches_project = scope_split_agent_key(agent_key)
        .map(|(proj, _)| key_eq(proj, target_project))
        .unwrap_or(false);
    let bare_actor_match = eq(agent_key.trim(), "human");
    or(is_global_ceo, or(matches_project, bare_actor_match))
}

/// Verify a normalized relative file path stays strictly within allowed workspace prefixes.
pub fn scope_path_allowed(path: &str, allowed_prefixes: &[&str]) -> bool {
    path_within_prefixes(path, allowed_prefixes, false)
}

/// Strip a mandatory key prefix fail-closed.
pub fn scope_strip_prefix<'a>(raw: &'a str, prefix: &str) -> Result<&'a str, &'static str> {
    strip_prefix_gate(raw, prefix)
}
