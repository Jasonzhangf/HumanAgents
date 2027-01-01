// @chip:circuit-pure
//! L1 upgrade-gate composite sub-circuit:
//! `compat_gate` -> `permission_gate` -> `risk_tier_gate` -> `cordis_cascade_select`.

use appsdk_chip_compiler::compile_chips;
use mini_config::{
    PluginRiskTier, PromotionDecision, PLUGIN_PROMOTION_FLAGS,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::eq,
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged},
    logic::{and, or},
    mux::mux2,
};

use crate::l0::{
    negotiate_compat, perm_check_plugin_risk_actor, CompatPolicy, CompatWire, PermissionPolicy,
    DEFAULT_COMPAT_POLICY, DEFAULT_PERMISSION_POLICY,
};

/// Cordis-style structured concurrency cascade mode selected on plugin swap/rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CordisCascadeMode {
    ShadowDrainInPlace,
    CascadeSuspendDependents,
}

/// Cold policy bundle injected into `UpgradeGateSubChip`.
#[derive(Debug, Clone, Copy)]
pub struct UpgradeGatePolicy {
    pub compat: CompatPolicy,
    pub permission: PermissionPolicy,
    pub promotion_flags: &'static [FlagRow<PromotionDecision, 4>],
}

pub const DEFAULT_UPGRADE_GATE_POLICY: UpgradeGatePolicy = UpgradeGatePolicy {
    compat: DEFAULT_COMPAT_POLICY,
    permission: DEFAULT_PERMISSION_POLICY,
    promotion_flags: PLUGIN_PROMOTION_FLAGS,
};

/// Compact request wire for `UpgradeGateSubChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpgradeGateRequest<'a> {
    pub actor: &'a str,
    pub channel: &'a str,
    pub target: &'a str,
    pub risk_tier: PluginRiskTier,
    pub has_receipt: bool,
    pub checks_passed: bool,
    pub has_human_approval: bool,
    pub has_dependent_fibers: bool,
    pub is_plugin_write: bool,
    pub compat: CompatWire,
    pub promotion_decision: PromotionDecision,
}

const _: () = assert!(std::mem::size_of::<UpgradeGateRequest<'_>>() <= 128);

/// Compact upgrade gate outcome (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpgradeGateOutcome {
    pub compat_ok: bool,
    pub promotion_decision: PromotionDecision,
    pub cascade_mode: CordisCascadeMode,
    pub requires_human_ui: bool,
}

const _: () = assert!(std::mem::size_of::<UpgradeGateOutcome>() <= 64);

fn upgrade_check_compat<'a>(
    policy: &UpgradeGatePolicy,
    mut req: UpgradeGateRequest<'a>,
) -> Result<UpgradeGateRequest<'a>, String> {
    req.compat = negotiate_compat(&policy.compat, req.compat)?;
    Ok(req)
}

fn upgrade_check_permission<'a>(
    policy: &UpgradeGatePolicy,
    req: UpgradeGateRequest<'a>,
) -> Result<UpgradeGateRequest<'a>, String> {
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

fn upgrade_eval_risk_gate<'a>(
    policy: &UpgradeGatePolicy,
    mut req: UpgradeGateRequest<'a>,
) -> Result<UpgradeGateRequest<'a>, String> {
    let is_low_risk = eq(req.risk_tier, PluginRiskTier::Low);
    let flag_policy = FlagRowPolicy {
        rules: policy.promotion_flags,
    };
    let verdict = decide_flag_row(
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
    req.promotion_decision = verdict;
    Ok(req)
}

fn upgrade_select_cascade(
    _policy: &UpgradeGatePolicy,
    req: UpgradeGateRequest<'_>,
) -> Result<UpgradeGateOutcome, String> {
    let is_kernel_or_high = or(
        eq(req.risk_tier, PluginRiskTier::High),
        eq(req.risk_tier, PluginRiskTier::Kernel),
    );
    let cascade_mode = mux2(
        and(is_kernel_or_high, req.has_dependent_fibers),
        CordisCascadeMode::CascadeSuspendDependents,
        CordisCascadeMode::ShadowDrainInPlace,
    );
    let requires_human_ui = eq(req.promotion_decision, PromotionDecision::RequireHumanApproval);
    Ok(UpgradeGateOutcome {
        compat_ok: true,
        promotion_decision: req.promotion_decision,
        cascade_mode,
        requires_human_ui,
    })
}

/// Compiled L1 upgrade-gate sub-circuit (`UpgradeGateSubChip`).
#[compile_chips(typed)]
pub fn upgrade_gate_sub_chip<'a>(
) -> impl CompositeChip<UpgradeGatePolicy, UpgradeGateRequest<'a>, UpgradeGateOutcome> {
    StaticChain::bind_chips(
        "UpgradeGateSubChip",
        "upgrade_gate_request",
        "upgrade_gate_outcome",
        [
            Chip::new(
                "NegotiateUpgradeCompat",
                "upgrade_gate_request",
                "compat_checked_upgrade",
                Effect::Pure,
                upgrade_check_compat,
            ),
            Chip::new(
                "AuthorizeUpgradeActor",
                "compat_checked_upgrade",
                "authorized_upgrade",
                Effect::Pure,
                upgrade_check_permission,
            ),
            Chip::new(
                "EvaluatePromotionRiskGate",
                "authorized_upgrade",
                "risk_gated_upgrade",
                Effect::Pure,
                upgrade_eval_risk_gate,
            ),
            Chip::new(
                "SelectCordisCascade",
                "risk_gated_upgrade",
                "upgrade_gate_outcome",
                Effect::Pure,
                upgrade_select_cascade,
            ),
        ],
    )
}
