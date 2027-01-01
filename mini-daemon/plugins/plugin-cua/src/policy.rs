//! Table-driven CUA action risk tiers, grant evaluation, protected-bundle denylist,
//! coordinate clamping, and macOS keycode/modifier mappings.

use crate::types::{AppGrantState, CuaRiskTier, DisplayBounds, GrantDecision, KeyCombo, Point2D};
use appsdk_table_engine::find_rule;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuaActionSpec {
    pub method: &'static str,
    pub risk_tier: CuaRiskTier,
    pub requires_ax: bool,
    pub requires_screen_recording: bool,
    pub mutates_desktop: bool,
    pub summary: &'static str,
}

// @table:protocols object=CuaActionSpec module=plugin_cua_policy dir=in
pub const CUA_ACTION_SPEC_TABLE: &[CuaActionSpec] = &[
    CuaActionSpec { method: "cua.capabilities", risk_tier: CuaRiskTier::ReadOnly, requires_ax: false, requires_screen_recording: false, mutates_desktop: false, summary: "Report platform capabilities and supported methods" },
    CuaActionSpec { method: "cua.accessibility_status", risk_tier: CuaRiskTier::ReadOnly, requires_ax: false, requires_screen_recording: false, mutates_desktop: false, summary: "Check Accessibility permission without prompting" },
    CuaActionSpec { method: "cua.screen_info", risk_tier: CuaRiskTier::ReadOnly, requires_ax: false, requires_screen_recording: false, mutates_desktop: false, summary: "Return main display bounds" },
    CuaActionSpec { method: "cua.screenshot", risk_tier: CuaRiskTier::Low, requires_ax: false, requires_screen_recording: true, mutates_desktop: false, summary: "Capture non-interactive PNG screenshot" },
    CuaActionSpec { method: "cua.window_list", risk_tier: CuaRiskTier::Low, requires_ax: false, requires_screen_recording: false, mutates_desktop: false, summary: "List on-screen desktop windows" },
    CuaActionSpec { method: "cua.ax_tree", risk_tier: CuaRiskTier::Low, requires_ax: true, requires_screen_recording: false, mutates_desktop: false, summary: "Read bounded system-wide AX tree" },
    CuaActionSpec { method: "cua.grant_check", risk_tier: CuaRiskTier::ReadOnly, requires_ax: false, requires_screen_recording: false, mutates_desktop: false, summary: "Evaluate policy grant for a target bundle/action" },
    CuaActionSpec { method: "cua.move", risk_tier: CuaRiskTier::Medium, requires_ax: true, requires_screen_recording: false, mutates_desktop: true, summary: "Move pointer to bounded screen coordinates" },
    CuaActionSpec { method: "cua.scroll", risk_tier: CuaRiskTier::Medium, requires_ax: true, requires_screen_recording: false, mutates_desktop: true, summary: "Scroll wheel by clamped delta" },
    CuaActionSpec { method: "cua.click", risk_tier: CuaRiskTier::High, requires_ax: true, requires_screen_recording: false, mutates_desktop: true, summary: "Post mouse down/up click at bounded coordinates" },
    CuaActionSpec { method: "cua.type_text", risk_tier: CuaRiskTier::High, requires_ax: true, requires_screen_recording: false, mutates_desktop: true, summary: "Type Unicode text via keyboard events" },
    CuaActionSpec { method: "cua.hotkey", risk_tier: CuaRiskTier::High, requires_ax: true, requires_screen_recording: false, mutates_desktop: true, summary: "Send key combination with modifier flags" },
];

pub fn lookup_action_spec(method: &str) -> Option<&'static CuaActionSpec> {
    find_rule(CUA_ACTION_SPEC_TABLE, |r| r.method == method)
        .ok()
        .flatten()
}

// @table:decisions object=ProtectedBundleRule module=plugin_cua_policy
pub const PROTECTED_BUNDLE_DENYLIST: &[(&str, &str)] = &[
    ("com.apple.loginwindow", "system_login_window"),
    ("com.apple.securityagent", "system_auth_prompt"),
    ("com.apple.keychainaccess", "credential_vault"),
    ("com.apple.passwords", "credential_vault"),
    ("com.apple.coreservices.screensharing", "remote_desktop_control"),
    ("com.1password.1password", "password_manager"),
    ("com.bitwarden.desktop", "password_manager"),
    ("com.apple.systemsettings", "security_settings"),
    ("com.apple.systempreferences", "security_settings"),
];

pub fn protected_bundle_reason(bundle_id: Option<&str>) -> Option<&'static str> {
    let normalized = bundle_id?.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    find_rule(PROTECTED_BUNDLE_DENYLIST, |(id, _)| *id == normalized)
        .ok()
        .flatten()
        .map(|(_, reason)| *reason)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantEvalRule {
    pub protected_bundle: Option<bool>,
    pub grant_state: Option<AppGrantState>,
    pub mutates_desktop: Option<bool>,
    pub dry_run: Option<bool>,
    pub decision: GrantDecision,
    pub reason: &'static str,
}

// @table:decisions object=GrantEvalRule module=plugin_cua_policy
pub const GRANT_EVALUATION_TABLE: &[GrantEvalRule] = &[
    GrantEvalRule { protected_bundle: Some(true), grant_state: None, mutates_desktop: Some(true), dry_run: None, decision: GrantDecision::Denied, reason: "protected_bundle_denied" },
    GrantEvalRule { protected_bundle: Some(true), grant_state: None, mutates_desktop: Some(false), dry_run: None, decision: GrantDecision::Denied, reason: "protected_bundle_denied" },
    GrantEvalRule { protected_bundle: Some(false), grant_state: Some(AppGrantState::Denied), mutates_desktop: None, dry_run: None, decision: GrantDecision::Denied, reason: "explicitly_denied" },
    GrantEvalRule { protected_bundle: Some(false), grant_state: Some(AppGrantState::Allowed), mutates_desktop: None, dry_run: None, decision: GrantDecision::Allowed, reason: "explicitly_allowed" },
    GrantEvalRule { protected_bundle: Some(false), grant_state: Some(AppGrantState::Unset), mutates_desktop: Some(false), dry_run: None, decision: GrantDecision::Allowed, reason: "read_only_allowed" },
    GrantEvalRule { protected_bundle: Some(false), grant_state: Some(AppGrantState::Unset), mutates_desktop: Some(true), dry_run: Some(true), decision: GrantDecision::Allowed, reason: "dry_run_allowed" },
    GrantEvalRule { protected_bundle: Some(false), grant_state: Some(AppGrantState::Unset), mutates_desktop: Some(true), dry_run: Some(false), decision: GrantDecision::RequiresApproval, reason: "grant_required_for_mutation" },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyOutcome {
    pub method: String,
    pub risk_tier: CuaRiskTier,
    pub mutates_desktop: bool,
    pub decision: GrantDecision,
    pub reason: String,
}

pub fn evaluate_policy(
    method: &str,
    bundle_id: Option<&str>,
    grant_state: AppGrantState,
    dry_run: bool,
) -> Result<PolicyOutcome, String> {
    let spec = lookup_action_spec(method)
        .ok_or_else(|| format!("unknown CUA method: {method}"))?;
    let protected_reason = protected_bundle_reason(bundle_id);
    let is_protected = protected_reason.is_some();
    let rule = find_rule(GRANT_EVALUATION_TABLE, |r| {
        r.protected_bundle.is_none_or(|v| v == is_protected)
            && r.grant_state.is_none_or(|v| v == grant_state)
            && r.mutates_desktop.is_none_or(|v| v == spec.mutates_desktop)
            && r.dry_run.is_none_or(|v| v == dry_run)
    })
    .map_err(|e| format!("policy table conflict: {e}"))?
    .ok_or_else(|| "policy table has no matching rule".to_string())?;
    let reason = protected_reason
        .map(|why| format!("protected_bundle_denied:{why}"))
        .unwrap_or_else(|| rule.reason.to_string());
    Ok(PolicyOutcome {
        method: spec.method.to_string(),
        risk_tier: spec.risk_tier,
        mutates_desktop: spec.mutates_desktop,
        decision: rule.decision,
        reason,
    })
}

pub fn clamp_to_display(point: Point2D, bounds: DisplayBounds) -> Result<(Point2D, bool), String> {
    if !bounds.is_valid() {
        return Err("display bounds are invalid".to_string());
    }
    if !point.x.is_finite() || !point.y.is_finite() {
        return Err("coordinates must be finite numbers".to_string());
    }
    let min_x = bounds.x;
    let max_x = bounds.x + (bounds.width - 1.0).max(0.0);
    let min_y = bounds.y;
    let max_y = bounds.y + (bounds.height - 1.0).max(0.0);
    let cx = point.x.clamp(min_x, max_x);
    let cy = point.y.clamp(min_y, max_y);
    let clamped = (cx - point.x).abs() > f64::EPSILON || (cy - point.y).abs() > f64::EPSILON;
    Ok((Point2D { x: cx, y: cy }, clamped))
}

pub fn clamp_scroll_delta(dx: i32, dy: i32) -> (i32, i32) {
    (dx.clamp(-100, 100), dy.clamp(-100, 100))
}

// @table:protocols object=MacModifierFlag module=plugin_cua_policy dir=out
pub const MAC_MODIFIER_FLAG_TABLE: &[(&str, u64)] = &[
    ("shift", 1 << 17),
    ("ctrl", 1 << 18),
    ("control", 1 << 18),
    ("alt", 1 << 19),
    ("option", 1 << 19),
    ("cmd", 1 << 20),
    ("command", 1 << 20),
    ("super", 1 << 20),
];

// @table:protocols object=MacVirtualKeyCode module=plugin_cua_policy dir=out
pub const MAC_KEYCODE_TABLE: &[(&str, u16)] = &[
    ("a", 0), ("s", 1), ("d", 2), ("f", 3), ("h", 4), ("g", 5), ("z", 6), ("x", 7),
    ("c", 8), ("v", 9), ("b", 11), ("q", 12), ("w", 13), ("e", 14), ("r", 15), ("y", 16),
    ("t", 17), ("1", 18), ("2", 19), ("3", 20), ("4", 21), ("6", 22), ("5", 23), ("9", 25),
    ("7", 26), ("8", 28), ("0", 29), ("o", 31), ("u", 32), ("i", 34), ("p", 35),
    ("return", 36), ("enter", 36), ("l", 37), ("j", 38), ("k", 40), ("n", 45), ("m", 46),
    ("tab", 48), ("space", 49), ("delete", 51), ("backspace", 51), ("escape", 53), ("esc", 53),
    ("f5", 96), ("f6", 97), ("f7", 98), ("f3", 99), ("f8", 100), ("f9", 101), ("f11", 103),
    ("f10", 109), ("f12", 111), ("f4", 118), ("f2", 120), ("f1", 122),
    ("left", 123), ("right", 124), ("down", 125), ("up", 126),
];

pub fn parse_key_combo(keys: &[String]) -> Result<KeyCombo, String> {
    if keys.is_empty() {
        return Err("hotkey requires at least one key".to_string());
    }
    let mut modifiers = Vec::new();
    let mut modifier_flags = 0u64;
    let mut main_key: Option<(String, u16)> = None;
    for raw in keys {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        if let Some((_, flag)) = find_rule(MAC_MODIFIER_FLAG_TABLE, |(name, _)| *name == lower)
            .map_err(|e| format!("modifier table error: {e}"))?
        {
            modifier_flags |= flag;
            modifiers.push(lower);
            continue;
        }
        if let Some((_, code)) = find_rule(MAC_KEYCODE_TABLE, |(name, _)| *name == lower)
            .map_err(|e| format!("keycode table error: {e}"))?
        {
            main_key = Some((lower, *code));
            continue;
        }
        return Err(format!("unsupported key in hotkey: {raw}"));
    }
    let (key, keycode) = main_key.ok_or_else(|| "hotkey is missing a non-modifier key".to_string())?;
    Ok(KeyCombo { key, keycode, modifiers, modifier_flags })
}

// @table:protocols object=CuaMethodAlias module=plugin_cua_policy dir=in
pub const CUA_METHOD_ALIAS_TABLE: &[(&str, &str)] = &[
    ("cua.status", "cua.capabilities"),
    ("cua.vscreen_status", "cua.capabilities"),
    ("cua.observe", "cua.window_list"),
];

pub fn resolve_method_alias(method: &str) -> &str {
    find_rule(CUA_METHOD_ALIAS_TABLE, |(alias, _)| *alias == method)
        .ok()
        .flatten()
        .map(|(_, canon)| *canon)
        .unwrap_or(method)
}
