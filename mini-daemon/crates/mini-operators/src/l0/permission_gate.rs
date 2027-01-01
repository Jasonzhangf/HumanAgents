// @chip:circuit-pure
//! L0 permission & host safety red-line PDP chip backed by `appsdk_table_engine`.
//!
//! Enforces:
//! 1. Actor x Channel x Target x Effect matrix (`PERMISSION_MATRIX` or custom cold table)
//! 2. TechMaster-exclusive plugin write authority
//! 3. `human_ui_only` Gate 1/2 enforcement
//! 4. Host safety red-line command/path hard block (zero semantic guessing)

use appsdk_table_engine::find_rule;
use mini_config::{PermissionRow, PluginRiskTier, PERMISSION_MATRIX};
use pipeline_runtime::operators::{
    cmp::eq,
    logic::{and, not, or},
    mux::{mux2, require},
    parse_gate::contains_any,
};

/// Host-destructive command substrings strictly hard-blocked across all roles.
pub const DEFAULT_DANGEROUS_COMMAND_PATTERNS: &[&str] = &[
    "diskutil erase",
    "mkfs",
    "rm -rf /",
    "rm -rf ~",
    "dd of=/dev/",
    "chmod -R 777 /",
    "tmux kill-server",
];

/// Sensitive credential path fragments strictly hard-blocked across all roles.
pub const DEFAULT_SENSITIVE_PATH_PATTERNS: &[&str] = &[
    "/.ssh",
    "~/.ssh",
    "/.aws",
    "~/.aws",
    "/.gnupg",
    "~/.gnupg",
];

/// Cold policy table for L0 permission evaluation.
#[derive(Debug, Clone, Copy)]
pub struct PermissionPolicy {
    pub rules: &'static [PermissionRow],
    pub dangerous_command_patterns: &'static [&'static str],
    pub sensitive_path_patterns: &'static [&'static str],
    pub plugin_write_actor: &'static str,
    pub human_ui_channel: &'static str,
    pub human_actor: &'static str,
}

pub const DEFAULT_PERMISSION_POLICY: PermissionPolicy = PermissionPolicy {
    rules: PERMISSION_MATRIX,
    dangerous_command_patterns: DEFAULT_DANGEROUS_COMMAND_PATTERNS,
    sensitive_path_patterns: DEFAULT_SENSITIVE_PATH_PATTERNS,
    plugin_write_actor: "tech_master",
    human_ui_channel: "http",
    human_actor: "human",
};

/// Compact `Copy` wire for L0 permission checks (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionWire<'a> {
    pub actor: &'a str,
    pub channel: &'a str,
    pub target: &'a str,
    pub is_plugin_write: bool,
    pub requires_human_ui: bool,
    pub allowed: bool,
}

const _: () = assert!(std::mem::size_of::<PermissionWire<'_>>() <= 64);

impl<'a> PermissionWire<'a> {
    pub const fn new(
        actor: &'a str,
        channel: &'a str,
        target: &'a str,
        is_plugin_write: bool,
        requires_human_ui: bool,
    ) -> Self {
        Self {
            actor,
            channel,
            target,
            is_plugin_write,
            requires_human_ui,
            allowed: false,
        }
    }
}

/// Step 1: Reject dangerous shell commands or sensitive credential paths (hard red-line).
pub fn perm_check_host_safety(
    policy: &PermissionPolicy,
    payload: &str,
) -> Result<(), String> {
    let bad_cmd = contains_any(payload, policy.dangerous_command_patterns);
    let bad_path = contains_any(payload, policy.sensitive_path_patterns);
    require(not(or(bad_cmd, bad_path)), "HOST_SAFETY_REDLINE_BLOCKED").map_err(str::to_string)
}

/// Step 2: Check TechMaster-exclusive plugin write and `human_ui_only` Gate 1/2 rules.
pub fn perm_check_special_gates<'a>(
    policy: &PermissionPolicy,
    wire: PermissionWire<'a>,
) -> Result<PermissionWire<'a>, String> {
    let is_human_ui = and(
        eq(wire.actor.trim(), policy.human_actor),
        eq(wire.channel.trim(), policy.human_ui_channel),
    );
    let is_tech_master = eq(wire.actor.trim(), policy.plugin_write_actor);
    let plugin_write_ok = or(not(wire.is_plugin_write), is_tech_master);
    let human_ui_ok = or(not(wire.requires_human_ui), is_human_ui);
    require(plugin_write_ok, "PLUGIN_WRITE_TECH_MASTER_ONLY").map_err(str::to_string)?;
    require(human_ui_ok, "GATE_REQUIRES_HUMAN_UI").map_err(str::to_string)?;
    Ok(wire)
}

/// Step 3: Authorize `(actor, channel, target)` against cold `PermissionRow` matrix.
/// Propagates `TABLE_RULE_AMBIGUOUS` fail-closed rather than swallowing conflicts.
pub fn perm_authorize_matrix<'a>(
    policy: &PermissionPolicy,
    mut wire: PermissionWire<'a>,
) -> Result<PermissionWire<'a>, String> {
    let actor = wire.actor.trim();
    let channel = wire.channel.trim();
    let target = wire.target.trim();
    let row_opt = find_rule(policy.rules, |row| {
        and(eq(row.actor, actor), and(eq(row.channel, channel), eq(row.target, target)))
    })
    .map_err(str::to_string)?;
    let explicit_allow = row_opt.is_some_and(|r| eq(r.effect, "allow"));
    let explicit_deny = row_opt.is_some_and(|r| eq(r.effect, "deny"));
    let tech_master_write = and(wire.is_plugin_write, eq(actor, policy.plugin_write_actor));
    let allowed = and(not(explicit_deny), or(explicit_allow, tech_master_write));
    require(allowed, "PERMISSION_DENIED").map_err(str::to_string)?;
    wire.allowed = mux2(allowed, true, false);
    Ok(wire)
}

/// Full L0 permission evaluation combining special gates and table-matrix PDP.
pub fn eval_permission<'a>(
    policy: &PermissionPolicy,
    wire: PermissionWire<'a>,
    payload: &str,
) -> Result<PermissionWire<'a>, String> {
    perm_check_host_safety(policy, payload)?;
    perm_check_special_gates(policy, wire).and_then(|w| perm_authorize_matrix(policy, w))
}

/// Shared L0 plugin/upgrade risk-tier permission gate (`High`/`Kernel` claiming human approval
/// must originate from `human` over `http`). Reused by `UpgradeGateSubChip` and `PluginLifecycleChip`.
pub fn perm_check_plugin_risk_actor<'a>(
    policy: &PermissionPolicy,
    risk_tier: PluginRiskTier,
    actor: &'a str,
    channel: &'a str,
    target: &'a str,
    is_plugin_write: bool,
    has_human_approval: bool,
) -> Result<PermissionWire<'a>, String> {
    let is_high_or_kernel = or(
        eq(risk_tier, PluginRiskTier::High),
        eq(risk_tier, PluginRiskTier::Kernel),
    );
    let requires_human_ui = and(is_high_or_kernel, has_human_approval);
    let wire = PermissionWire::new(actor, channel, target, is_plugin_write, requires_human_ui);
    perm_check_special_gates(policy, wire).and_then(|w| perm_authorize_matrix(policy, w))
}
