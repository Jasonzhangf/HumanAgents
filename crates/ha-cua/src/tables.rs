//! Declarative rule tables evaluated solely by `appsdk_table_engine`.

use crate::types::{AppGrantState, ConsentMode, CuaError, CuaErrorCode};
use appsdk_table_engine::Mode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermReq {
    None,
    Accessibility,
    ScreenRecording,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuaOpSpec {
    pub op: &'static str,
    pub perm: PermReq,
    pub needs_unlocked: bool,
    pub needs_app_handle: bool,
    pub mutates_desktop: bool,
    pub summary: &'static str,
    pub params_hint: &'static str,
}

// @table:protocols object=CuaOperation module=ha_cua_tables
pub const CUA_OP_SPEC_TABLE: &[CuaOpSpec] = &[
    CuaOpSpec {
        op: "help",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Return the full declarative operation table and usage rules.",
        params_hint: "{}",
    },
    CuaOpSpec {
        op: "capabilities",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Inspect platform permissions, lock state, and supported ops.",
        params_hint: "{}",
    },
    CuaOpSpec {
        op: "list_apps",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "List currently running macOS applications.",
        params_hint: "{ includeBackground?: bool }",
    },
    CuaOpSpec {
        op: "find_apps",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Search installed .app bundles by name, bundleId, or path.",
        params_hint: "{ query: string, maxAppMatches?: number }",
    },
    CuaOpSpec {
        op: "get_app",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Bind a running app by name, bundleId, pid, or path into an appHandle.",
        params_hint: "{ selector: string }",
    },
    CuaOpSpec {
        op: "launch_app",
        perm: PermReq::None,
        needs_unlocked: true,
        needs_app_handle: false,
        mutates_desktop: true,
        summary: "Launch or reuse an installed app and bind it to an appHandle.",
        params_hint: "{ selector: string, activate?: bool }",
    },
    CuaOpSpec {
        op: "activate",
        perm: PermReq::None,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Unhide and bring the bound app to the foreground.",
        params_hint: "{ appHandle: string }",
    },
    CuaOpSpec {
        op: "show",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Unhide app and restore a minimized window without forcing activation.",
        params_hint: "{ appHandle: string, windowId?: number }",
    },
    CuaOpSpec {
        op: "list_windows",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "List windows owned by the bound app (CGWindowList).",
        params_hint: "{ appHandle: string, onScreenOnly?: bool }",
    },
    CuaOpSpec {
        op: "ax_tree",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "Read bounded Accessibility tree and refresh elementId snapshot.",
        params_hint: "{ appHandle: string, windowId?: number, maxElements?: number, maxDepth?: number, includeMenus?: bool, details?: bool }",
    },
    CuaOpSpec {
        op: "list_actions",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "List advertised AX actions for an elementId from the latest snapshot.",
        params_hint: "{ appHandle: string, elementId: string }",
    },
    CuaOpSpec {
        op: "perform_action",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Perform a named AX action (e.g. AXPress) on an elementId.",
        params_hint: "{ appHandle: string, elementId: string, action: string }",
    },
    CuaOpSpec {
        op: "invoke",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Perform default AX action (AXPress/AXConfirm/AXOpen/AXRaise) on elementId.",
        params_hint: "{ appHandle: string, elementId: string }",
    },
    CuaOpSpec {
        op: "set_value",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Set AXValue (string, number, or bool) on an elementId.",
        params_hint: "{ appHandle: string, elementId: string, value: string|number|bool }",
    },
    CuaOpSpec {
        op: "select_text",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Select matching substring (or range) inside a text AX element.",
        params_hint: "{ appHandle: string, elementId: string, text?: string, start?: number, length?: number }",
    },
    CuaOpSpec {
        op: "click",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Click an elementId center or observed window-local (x, y) point.",
        params_hint: "{ appHandle: string, elementId?: string, windowId?: number, x?: number, y?: number, button?: left|right|middle, clickCount?: 1|2, modifiers?: string[], holdMs?: number, useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "mouse_move",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Move pointer to an elementId or observed window-local (x, y) point.",
        params_hint: "{ appHandle: string, elementId?: string, windowId?: number, x?: number, y?: number, useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "toggle_mouse",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Press or release a held mouse button (tracked for auto-release).",
        params_hint: "{ appHandle: string, windowId: number, x: number, y: number, button: left|right|middle, state: down|up, useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "scroll",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Scroll at observed window-local (x, y) by line deltas.",
        params_hint: "{ appHandle: string, windowId: number, x: number, y: number, deltaLinesX?: number, deltaLinesY?: number, useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "drag",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Drag pointer smoothly from (fromX, fromY) to (toX, toY) in window.",
        params_hint: "{ appHandle: string, windowId: number, fromX: number, fromY: number, toX: number, toY: number, button?: left|right|middle, durationMs?: number, steps?: number, modifiers?: string[], useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "type_text",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Type literal Unicode text into the bound app.",
        params_hint: "{ appHandle: string, text: string, useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "press_key",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Tap a key with optional modifiers (e.g. key=\"s\", modifiers=[\"command\"]).",
        params_hint: "{ appHandle: string, key: string, modifiers?: string[], useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "send_key_event",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Send key down/up event (held downs are tracked for auto-release).",
        params_hint: "{ appHandle: string, key: string, state: down|up, useSystemInput?: bool }",
    },
    CuaOpSpec {
        op: "paste",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Paste text via clipboard with automatic prior-clipboard restore.",
        params_hint: "{ appHandle: string, text: string }",
    },
    CuaOpSpec {
        op: "screenshot",
        perm: PermReq::Both,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "Capture an independent window screenshot via ScreenCaptureKit as PNG.",
        params_hint: "{ appHandle: string, windowId: number, longEdge?: number, maxBytes?: number }",
    },
    CuaOpSpec {
        op: "held_inputs",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "List currently held keyboard keys and mouse buttons.",
        params_hint: "{}",
    },
    CuaOpSpec {
        op: "release_held",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: true,
        summary: "Release all currently held keyboard keys and mouse buttons in LIFO order.",
        params_hint: "{}",
    },
    CuaOpSpec {
        op: "grant_app",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Persist an allow grant for a bundleId or executablePath.",
        params_hint: "{ bundleId?: string, executablePath?: string }",
    },
    CuaOpSpec {
        op: "revoke_app",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Revoke a saved app grant (and drop active bindings for it).",
        params_hint: "{ bundleId?: string, executablePath?: string }",
    },
    CuaOpSpec {
        op: "list_grants",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "List all saved per-app grants in $HA_CUA_HOME/grants.json.",
        params_hint: "{}",
    },
];

pub fn lookup_op_spec(op: &str) -> Result<&'static CuaOpSpec, CuaError> {
    let key = op.trim();
    if key.is_empty() {
        return Err(CuaError::invalid("Operation `op` must be a non-empty string"));
    }
    match appsdk_table_engine::find_rule(CUA_OP_SPEC_TABLE, |r| r.op == key) {
        Ok(Some(spec)) => Ok(spec),
        Ok(None) => Err(CuaError::new(
            CuaErrorCode::UnknownOp,
            format!("Unknown CUA op `{key}`; call `cua_op` with `{{\"op\":\"help\"}}` for the op table"),
        )),
        Err(code) => Err(CuaError::new(
            CuaErrorCode::InternalError,
            format!("CUA op table error: {code}"),
        )),
    }
}

pub fn render_help_reference() -> serde_json::Value {
    let ops: Vec<serde_json::Value> = CUA_OP_SPEC_TABLE
        .iter()
        .map(|s| {
            serde_json::json!({
                "op": s.op,
                "permission": format!("{:?}", s.perm),
                "needsUnlocked": s.needs_unlocked,
                "needsAppHandle": s.needs_app_handle,
                "mutatesDesktop": s.mutates_desktop,
                "summary": s.summary,
                "params": s.params_hint,
            })
        })
        .collect();
    serde_json::json!({
        "engine": "ha-cua (native Rust)",
        "workflow": [
            "1. Call capabilities to verify accessibility, screenRecording, and sessionLocked.",
            "2. Call get_app (or launch_app) to bind a target application into an appHandle.",
            "3. Call list_windows then ax_tree or screenshot to observe before coordinate/element actions.",
            "4. Prefer background element/window actions before activate().",
            "5. Use cua_batch for multi-step sequences; held keys/buttons release automatically on error or cua_reset."
        ],
        "coordinateSpace": "window-local points (origin top-left of selected window)",
        "ops": ops,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionFacts {
    pub perm: PermReq,
    pub needs_unlocked: bool,
    pub session_locked: bool,
    pub has_accessibility: bool,
    pub has_screen_recording: bool,
    pub needs_app_grant: bool,
    pub app_grant: AppGrantState,
    pub consent_mode: ConsentMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionRuleKind {
    SessionLocked,
    MissingAccessibility,
    MissingScreenRecording,
    AppExplicitlyDenied,
    StrictConsentRequired,
    Allow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionRule {
    pub id: &'static str,
    pub kind: AdmissionRuleKind,
    pub deny_code: Option<CuaErrorCode>,
    pub deny_message: &'static str,
}

// @table:permissions object=CuaAdmission module=ha_cua_tables
pub const CUA_ADMISSION_TABLE: &[AdmissionRule] = &[
    AdmissionRule {
        id: "deny_session_locked",
        kind: AdmissionRuleKind::SessionLocked,
        deny_code: Some(CuaErrorCode::SessionLocked),
        deny_message: "macOS session is locked; unlock the desktop before running UI operations",
    },
    AdmissionRule {
        id: "deny_missing_accessibility",
        kind: AdmissionRuleKind::MissingAccessibility,
        deny_code: Some(CuaErrorCode::PermissionDenied),
        deny_message: "Accessibility permission is not granted for HumanAgent CUA.app",
    },
    AdmissionRule {
        id: "deny_missing_screen_recording",
        kind: AdmissionRuleKind::MissingScreenRecording,
        deny_code: Some(CuaErrorCode::PermissionDenied),
        deny_message: "Screen Recording permission is not granted for HumanAgent CUA.app",
    },
    AdmissionRule {
        id: "deny_app_revoked",
        kind: AdmissionRuleKind::AppExplicitlyDenied,
        deny_code: Some(CuaErrorCode::AppConsentDenied),
        deny_message: "Application access is explicitly denied in grants.json",
    },
    AdmissionRule {
        id: "deny_strict_consent_missing",
        kind: AdmissionRuleKind::StrictConsentRequired,
        deny_code: Some(CuaErrorCode::AppConsentRequired),
        deny_message: "Strict consent mode requires explicit grant_app before operating this app",
    },
    AdmissionRule {
        id: "allow_default",
        kind: AdmissionRuleKind::Allow,
        deny_code: None,
        deny_message: "",
    },
];

fn matches_admission_rule(rule: &AdmissionRule, f: AdmissionFacts) -> bool {
    match rule.kind {
        AdmissionRuleKind::SessionLocked => f.needs_unlocked && f.session_locked,
        AdmissionRuleKind::MissingAccessibility => {
            matches!(f.perm, PermReq::Accessibility | PermReq::Both) && !f.has_accessibility
        }
        AdmissionRuleKind::MissingScreenRecording => {
            matches!(f.perm, PermReq::ScreenRecording | PermReq::Both) && !f.has_screen_recording
        }
        AdmissionRuleKind::AppExplicitlyDenied => {
            f.needs_app_grant && f.app_grant == AppGrantState::Denied
        }
        AdmissionRuleKind::StrictConsentRequired => {
            f.needs_app_grant
                && f.consent_mode == ConsentMode::Strict
                && f.app_grant != AppGrantState::Allowed
        }
        AdmissionRuleKind::Allow => true,
    }
}

pub fn evaluate_admission(facts: AdmissionFacts) -> Result<(), CuaError> {
    let refs: Vec<&AdmissionRule> = CUA_ADMISSION_TABLE.iter().collect();
    let matched = appsdk_table_engine::decide(
        &refs,
        Mode::Ordered,
        |row| matches_admission_rule(row, facts),
        |row| Ok(*row),
    )
    .map_err(|code| {
        CuaError::new(
            CuaErrorCode::InternalError,
            format!("Admission table error: {code}"),
        )
    })?;
    let rule = matched.into_iter().next().ok_or_else(|| {
        CuaError::new(
            CuaErrorCode::InternalError,
            "Admission table matched no rule",
        )
    })?;
    match rule.deny_code {
        None => Ok(()),
        Some(code) => Err(CuaError::new(code, rule.deny_message)),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModifierSpec {
    pub alias: &'static str,
    pub flag_mask: u64,
    pub keycode: u16,
    pub canonical: &'static str,
}

// @table:protocols object=MacModifier module=ha_cua_tables
pub const CUA_MODIFIER_TABLE: &[ModifierSpec] = &[
    ModifierSpec { alias: "command", flag_mask: 0x0010_0000, keycode: 55, canonical: "command" },
    ModifierSpec { alias: "cmd", flag_mask: 0x0010_0000, keycode: 55, canonical: "command" },
    ModifierSpec { alias: "shift", flag_mask: 0x0002_0000, keycode: 56, canonical: "shift" },
    ModifierSpec { alias: "option", flag_mask: 0x0008_0000, keycode: 58, canonical: "option" },
    ModifierSpec { alias: "alt", flag_mask: 0x0008_0000, keycode: 58, canonical: "option" },
    ModifierSpec { alias: "control", flag_mask: 0x0004_0000, keycode: 59, canonical: "control" },
    ModifierSpec { alias: "ctrl", flag_mask: 0x0004_0000, keycode: 59, canonical: "control" },
    ModifierSpec { alias: "fn", flag_mask: 0x0080_0000, keycode: 63, canonical: "fn" },
];

pub fn lookup_modifier(name: &str) -> Result<&'static ModifierSpec, CuaError> {
    let key = name.trim().to_ascii_lowercase();
    match appsdk_table_engine::find_rule(CUA_MODIFIER_TABLE, |r| r.alias == key) {
        Ok(Some(spec)) => Ok(spec),
        Ok(None) => Err(CuaError::invalid(format!("Unknown modifier `{name}`"))),
        Err(code) => Err(CuaError::new(
            CuaErrorCode::InternalError,
            format!("Modifier table error: {code}"),
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySpec {
    pub name: &'static str,
    pub keycode: u16,
    pub implicit_shift: bool,
    pub modifier_flag: u64,
}

// @table:protocols object=MacKeyCode module=ha_cua_tables
pub const CUA_KEY_CODE_TABLE: &[KeySpec] = &[
    KeySpec { name: "a", keycode: 0, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "s", keycode: 1, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "d", keycode: 2, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f", keycode: 3, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "h", keycode: 4, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "g", keycode: 5, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "z", keycode: 6, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "x", keycode: 7, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "c", keycode: 8, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "v", keycode: 9, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "b", keycode: 11, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "q", keycode: 12, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "w", keycode: 13, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "e", keycode: 14, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "r", keycode: 15, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "y", keycode: 16, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "t", keycode: 17, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "1", keycode: 18, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "2", keycode: 19, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "3", keycode: 20, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "4", keycode: 21, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "6", keycode: 22, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "5", keycode: 23, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "=", keycode: 24, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "equal", keycode: 24, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "+", keycode: 24, implicit_shift: true, modifier_flag: 0x0002_0000 },
    KeySpec { name: "plus", keycode: 24, implicit_shift: true, modifier_flag: 0x0002_0000 },
    KeySpec { name: "9", keycode: 25, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "7", keycode: 26, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "-", keycode: 27, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "minus", keycode: 27, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "8", keycode: 28, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "0", keycode: 29, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "]", keycode: 30, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "o", keycode: 31, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "u", keycode: 32, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "[", keycode: 33, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "i", keycode: 34, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "p", keycode: 35, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "return", keycode: 36, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "enter", keycode: 36, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "l", keycode: 37, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "j", keycode: 38, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "'", keycode: 39, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "k", keycode: 40, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: ";", keycode: 41, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "\\", keycode: 42, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: ",", keycode: 43, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "/", keycode: 44, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "n", keycode: 45, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "m", keycode: 46, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: ".", keycode: 47, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "tab", keycode: 48, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "space", keycode: 49, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "`", keycode: 50, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "backspace", keycode: 51, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "delete", keycode: 51, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "escape", keycode: 53, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "esc", keycode: 53, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "command", keycode: 55, implicit_shift: false, modifier_flag: 0x0010_0000 },
    KeySpec { name: "cmd", keycode: 55, implicit_shift: false, modifier_flag: 0x0010_0000 },
    KeySpec { name: "shift", keycode: 56, implicit_shift: false, modifier_flag: 0x0002_0000 },
    KeySpec { name: "capslock", keycode: 57, implicit_shift: false, modifier_flag: 0x0001_0000 },
    KeySpec { name: "option", keycode: 58, implicit_shift: false, modifier_flag: 0x0008_0000 },
    KeySpec { name: "alt", keycode: 58, implicit_shift: false, modifier_flag: 0x0008_0000 },
    KeySpec { name: "control", keycode: 59, implicit_shift: false, modifier_flag: 0x0004_0000 },
    KeySpec { name: "ctrl", keycode: 59, implicit_shift: false, modifier_flag: 0x0004_0000 },
    KeySpec { name: "fn", keycode: 63, implicit_shift: false, modifier_flag: 0x0080_0000 },
    KeySpec { name: "kp_decimal", keycode: 65, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_multiply", keycode: 67, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_plus", keycode: 69, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_divide", keycode: 75, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_enter", keycode: 76, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_minus", keycode: 78, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_equal", keycode: 81, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_0", keycode: 82, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_1", keycode: 83, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_2", keycode: 84, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_3", keycode: 85, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_4", keycode: 86, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_5", keycode: 87, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_6", keycode: 88, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_7", keycode: 89, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_8", keycode: 91, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "kp_9", keycode: 92, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f5", keycode: 96, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f6", keycode: 97, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f7", keycode: 98, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f3", keycode: 99, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f8", keycode: 100, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f9", keycode: 101, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f11", keycode: 103, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f13", keycode: 105, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f16", keycode: 106, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f14", keycode: 107, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f10", keycode: 109, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f12", keycode: 111, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f15", keycode: 113, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "home", keycode: 115, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "pageup", keycode: 116, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "forwarddelete", keycode: 117, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f4", keycode: 118, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "end", keycode: 119, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f2", keycode: 120, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "pagedown", keycode: 121, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f1", keycode: 122, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "left", keycode: 123, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "arrowleft", keycode: 123, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "right", keycode: 124, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "arrowright", keycode: 124, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "down", keycode: 125, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "arrowdown", keycode: 125, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "up", keycode: 126, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "arrowup", keycode: 126, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f17", keycode: 64, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f18", keycode: 79, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f19", keycode: 80, implicit_shift: false, modifier_flag: 0 },
    KeySpec { name: "f20", keycode: 90, implicit_shift: false, modifier_flag: 0 },
];

pub fn lookup_key(name: &str) -> Result<&'static KeySpec, CuaError> {
    let key = name.trim().to_ascii_lowercase();
    match appsdk_table_engine::find_rule(CUA_KEY_CODE_TABLE, |r| r.name == key) {
        Ok(Some(spec)) => Ok(spec),
        Ok(None) => Err(CuaError::invalid(format!("Unknown key name `{name}`"))),
        Err(code) => Err(CuaError::new(
            CuaErrorCode::InternalError,
            format!("Key table error: {code}"),
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldFsmState {
    Idle,
    Holding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldFsmOp {
    PushDown,
    PopLastUp,
    PopMoreUp,
    ReleaseAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldTransition {
    pub from: HeldFsmState,
    pub op: HeldFsmOp,
    pub to: HeldFsmState,
}

// @table:transitions object=HeldInputs module=ha_cua_tables
pub const CUA_HELD_FSM_TABLE: &[HeldTransition] = &[
    HeldTransition { from: HeldFsmState::Idle, op: HeldFsmOp::PushDown, to: HeldFsmState::Holding },
    HeldTransition { from: HeldFsmState::Holding, op: HeldFsmOp::PushDown, to: HeldFsmState::Holding },
    HeldTransition { from: HeldFsmState::Holding, op: HeldFsmOp::PopLastUp, to: HeldFsmState::Idle },
    HeldTransition { from: HeldFsmState::Holding, op: HeldFsmOp::PopMoreUp, to: HeldFsmState::Holding },
    HeldTransition { from: HeldFsmState::Idle, op: HeldFsmOp::ReleaseAll, to: HeldFsmState::Idle },
    HeldTransition { from: HeldFsmState::Holding, op: HeldFsmOp::ReleaseAll, to: HeldFsmState::Idle },
];

pub fn step_held_fsm(from: HeldFsmState, op: HeldFsmOp) -> Result<HeldFsmState, CuaError> {
    match appsdk_table_engine::find_rule(CUA_HELD_FSM_TABLE, |r| r.from == from && r.op == op) {
        Ok(Some(row)) => Ok(row.to),
        Ok(None) => Err(CuaError::invalid(format!(
            "Invalid held-input transition: ({from:?}, {op:?})"
        ))),
        Err(code) => Err(CuaError::new(
            CuaErrorCode::InternalError,
            format!("Held-input FSM table error: {code}"),
        )),
    }
}
