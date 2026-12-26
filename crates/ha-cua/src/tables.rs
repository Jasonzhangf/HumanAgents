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
    pub wire: &'static str,
    pub perm: PermReq,
    pub needs_unlocked: bool,
    pub needs_app_handle: bool,
    pub mutates_desktop: bool,
    pub summary: &'static str,
    pub params_hint: &'static str,
}

// @table:protocols object=CuaOperation module=ha_cua_tables protocol=cua_operation dir=dispatch
pub const CUA_OP_SPEC_TABLE: &[CuaOpSpec] = &[
    CuaOpSpec {
        wire: "help",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Return the full declarative operation table and usage rules.",
        params_hint: "{}",
    },
    CuaOpSpec {
        wire: "capabilities",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Inspect platform permissions, lock state, and supported ops.",
        params_hint: "{}",
    },
    CuaOpSpec {
        wire: "list_apps",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "List currently running macOS applications.",
        params_hint: "{ includeBackground?: bool }",
    },
    CuaOpSpec {
        wire: "find_apps",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Search installed .app bundles by name, bundleId, or path.",
        params_hint: "{ query: string, maxAppMatches?: number }",
    },
    CuaOpSpec {
        wire: "get_app",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Bind a running app by name, bundleId, pid, or path into an appHandle.",
        params_hint: "{ selector: string }",
    },
    CuaOpSpec {
        wire: "launch_app",
        perm: PermReq::None,
        needs_unlocked: true,
        needs_app_handle: false,
        mutates_desktop: true,
        summary: "Launch or reuse an installed app and bind it to an appHandle.",
        params_hint: "{ selector: string, activate?: bool }",
    },
    CuaOpSpec {
        wire: "activate",
        perm: PermReq::None,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Unhide and bring the bound app to the foreground.",
        params_hint: "{ appHandle: string }",
    },
    CuaOpSpec {
        wire: "show",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Unhide app and restore a minimized window without forcing activation.",
        params_hint: "{ appHandle: string, windowId?: number }",
    },
    CuaOpSpec {
        wire: "list_windows",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "List windows owned by the bound app (CGWindowList).",
        params_hint: "{ appHandle: string, onScreenOnly?: bool }",
    },
    CuaOpSpec {
        wire: "ax_tree",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "Read bounded Accessibility tree and refresh elementId snapshot.",
        params_hint: "{ appHandle: string, windowId?: number, maxElements?: number, maxDepth?: number, includeMenus?: bool, details?: bool }",
    },
    CuaOpSpec {
        wire: "list_actions",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "List advertised AX actions for an elementId from the latest snapshot.",
        params_hint: "{ appHandle: string, elementId: string }",
    },
    CuaOpSpec {
        wire: "perform_action",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Perform a named AX action (e.g. AXPress) on an elementId.",
        params_hint: "{ appHandle: string, elementId: string, action: string }",
    },
    CuaOpSpec {
        wire: "invoke",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Perform default AX action (AXPress/AXConfirm/AXOpen/AXRaise) on elementId.",
        params_hint: "{ appHandle: string, elementId: string }",
    },
    CuaOpSpec {
        wire: "set_value",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Set AXValue (string, number, or bool) on an elementId.",
        params_hint: "{ appHandle: string, elementId: string, value: string|number|bool }",
    },
    CuaOpSpec {
        wire: "select_text",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Select matching substring (or range) inside a text AX element.",
        params_hint: "{ appHandle: string, elementId: string, text?: string, start?: number, length?: number }",
    },
    CuaOpSpec {
        wire: "click",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Click an elementId center or observed window-local (x, y) point.",
        params_hint: "{ appHandle: string, elementId?: string, windowId?: number, x?: number, y?: number, button?: left|right|middle, clickCount?: 1|2, modifiers?: string[], holdMs?: number, useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "mouse_move",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Move pointer to an elementId or observed window-local (x, y) point.",
        params_hint: "{ appHandle: string, elementId?: string, windowId?: number, x?: number, y?: number, useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "toggle_mouse",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Press or release a held mouse button (tracked for auto-release).",
        params_hint: "{ appHandle: string, windowId: number, x: number, y: number, button: left|right|middle, state: down|up, useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "scroll",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Scroll at observed window-local (x, y) by line deltas.",
        params_hint: "{ appHandle: string, windowId: number, x: number, y: number, deltaLinesX?: number, deltaLinesY?: number, useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "drag",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Drag pointer smoothly from (fromX, fromY) to (toX, toY) in window.",
        params_hint: "{ appHandle: string, windowId: number, fromX: number, fromY: number, toX: number, toY: number, button?: left|right|middle, durationMs?: number, steps?: number, modifiers?: string[], useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "type_text",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Type literal Unicode text into the bound app.",
        params_hint: "{ appHandle: string, text: string, useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "press_key",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Tap a key with optional modifiers (e.g. key=\"s\", modifiers=[\"command\"]).",
        params_hint: "{ appHandle: string, key: string, modifiers?: string[], useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "send_key_event",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Send key down/up event (held downs are tracked for auto-release).",
        params_hint: "{ appHandle: string, key: string, state: down|up, useSystemInput?: bool }",
    },
    CuaOpSpec {
        wire: "paste",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Paste text via clipboard with automatic prior-clipboard restore.",
        params_hint: "{ appHandle: string, text: string }",
    },
    CuaOpSpec {
        wire: "screenshot",
        perm: PermReq::Both,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "Capture an independent window screenshot via ScreenCaptureKit as PNG.",
        params_hint: "{ appHandle: string, windowId: number, longEdge?: number, maxBytes?: number }",
    },
    CuaOpSpec {
        wire: "held_inputs",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "List currently held keyboard keys and mouse buttons.",
        params_hint: "{}",
    },
    CuaOpSpec {
        wire: "release_held",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: true,
        summary: "Release all currently held keyboard keys and mouse buttons in LIFO order.",
        params_hint: "{}",
    },
    CuaOpSpec {
        wire: "grant_app",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Persist an allow grant for a bundleId or executablePath.",
        params_hint: "{ bundleId?: string, executablePath?: string }",
    },
    CuaOpSpec {
        wire: "revoke_app",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Revoke a saved app grant (and drop active bindings for it).",
        params_hint: "{ bundleId?: string, executablePath?: string }",
    },
    CuaOpSpec {
        wire: "list_grants",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "List all saved per-app grants in $HA_CUA_HOME/grants.json.",
        params_hint: "{}",
    },
    CuaOpSpec {
        wire: "observe_ir",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: false,
        summary: "Read detailed AX tree, evaluate ObservationQuality, optionally merge Vision OCR fallback, and project NNBIN v2 64-dim candidates.",
        params_hint: "{ appHandle: string, windowId?: number, preferPopupWindow?: bool, queryText?: string, includeOcrFallback?: bool, forceOcr?: bool, allowDestructive?: bool, requireBoundsForClick?: bool, requireWindowFocused?: bool, priorAttemptedIds?: string[], lastNoEffectIds?: string[], maxElements?: number, maxDepth?: number, includeMenus?: bool }",
    },
    CuaOpSpec {
        wire: "nn_decide",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: true,
        mutates_desktop: true,
        summary: "Score CandidateIR pool against a 16-dim goalVec via loopback nn-infer /v2/decide (fail-closed); optionally act and return AxStateDelta.",
        params_hint: "{ appHandle: string, goalVec: number[16], threshold?: number, model?: string, sidecarUrl?: string, sidecarPort?: number, allowUncalibratedEval?: bool, allowDestructive?: bool, candidates?: CandidateIr[], quality?: ObservationQuality, includeOcrFallback?: bool, forceOcr?: bool, windowId?: number, autoAct?: bool, actMode?: click|invoke|set_value, value?: string|number|bool }",
    },
    CuaOpSpec {
        wire: "nn_record_sample",
        perm: PermReq::None,
        needs_unlocked: false,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Record a Teacher-labeled competitive CandidateIR group to loopback nn-infer /v2/sample.",
        params_hint: "{ candidates: CandidateIr[], goldCandId?: string, goldElementId?: string, goalVec: number[16], sourceFamily: string, splitBucket: train|dev|verification, isAnchor?: bool, model?: string, evidenceAnchor?: string, afterDelta?: AxStateDelta, sidecarUrl?: string, sidecarPort?: number }",
    },
    CuaOpSpec {
        wire: "run_goal",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: false,
        mutates_desktop: true,
        summary: "One-shot desktop goal: auto-bind/reuse app, pick window, observe AX (+OCR fallback), decide via local NNBIN v2, act, and verify AxStateDelta (supports multi-step steps[]).",
        params_hint: "{ app?: string, appHandle?: string, windowId?: number, windowTitle?: string, intent?: string, op?: string, context?: object, goalVec?: number[16], text?: string, preferPopupWindow?: bool, queryText?: string, inputMode?: auto|paste|type|set_value, clearBeforeInput?: bool, submitKey?: string, submitDelayMs?: number, useSystemInput?: bool, steps?: object[], threshold?: number, includeOcrFallback?: bool, forceOcr?: bool, allowUncalibratedEval?: bool, nnUrl?: string, sidecarPort?: number, model?: string }",
    },
    CuaOpSpec {
        wire: "teach_and_act",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: false,
        mutates_desktop: true,
        summary: "Execute Teacher-chosen action, capture AxStateDelta, and record sample to local nn-infer /v2/sample only when progressed (or allowNoEffect=true).",
        params_hint: "{ app?: string, appHandle?: string, windowId?: number, windowTitle?: string, goldCandId?: string, goldElementId?: string, intent?: string, op?: string, context?: object, goalVec?: number[16], text?: string, sourceFamily: string, splitBucket: train|dev|verification, isAnchor?: bool, allowNoEffect?: bool, candidates?: CandidateIr[], nnUrl?: string, sidecarPort?: number, model?: string }",
    },
    CuaOpSpec {
        wire: "read_chat_messages",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Read active chat contact header, messages, and @mentions from AXList with optional Vision OCR sender/content fusion.",
        params_hint: "{ app?: string, appHandle?: string, windowId?: number, windowTitle?: string, listIdentifier?: string, includeOcr?: bool, mentionTokens?: string[], selfNames?: string[], limit?: number, autoActivate?: bool }",
    },
    CuaOpSpec {
        wire: "detect_mentions",
        perm: PermReq::Accessibility,
        needs_unlocked: true,
        needs_app_handle: false,
        mutates_desktop: false,
        summary: "Safely scan session_list badges and/or active chat messages for @mentions without clicking any session.",
        params_hint: "{ app?: string, appHandle?: string, windowId?: number, windowTitle?: string, scope?: sessions|current_chat|both, sessionListIdentifier?: string, messageListIdentifier?: string, includeOcr?: bool, mentionTokens?: string[], selfNames?: string[], autoActivate?: bool }",
    },
];

pub fn lookup_op_spec(op: &str) -> Result<&'static CuaOpSpec, CuaError> {
    let key = op.trim();
    if key.is_empty() {
        return Err(CuaError::invalid("Operation `op` must be a non-empty string"));
    }
    match appsdk_table_engine::find_rule(CUA_OP_SPEC_TABLE, |r| r.wire == key) {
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
                "op": s.wire,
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
    pub wire: &'static str,
    pub flag_mask: u64,
    pub keycode: u16,
    pub canonical: &'static str,
}

// @table:protocols object=MacModifier module=ha_cua_tables protocol=mac_modifier dir=alias
pub const CUA_MODIFIER_TABLE: &[ModifierSpec] = &[
    ModifierSpec { wire: "command", flag_mask: 0x0010_0000, keycode: 55, canonical: "command" },
    ModifierSpec { wire: "cmd", flag_mask: 0x0010_0000, keycode: 55, canonical: "command" },
    ModifierSpec { wire: "shift", flag_mask: 0x0002_0000, keycode: 56, canonical: "shift" },
    ModifierSpec { wire: "option", flag_mask: 0x0008_0000, keycode: 58, canonical: "option" },
    ModifierSpec { wire: "alt", flag_mask: 0x0008_0000, keycode: 58, canonical: "option" },
    ModifierSpec { wire: "control", flag_mask: 0x0004_0000, keycode: 59, canonical: "control" },
    ModifierSpec { wire: "ctrl", flag_mask: 0x0004_0000, keycode: 59, canonical: "control" },
    ModifierSpec { wire: "fn", flag_mask: 0x0080_0000, keycode: 63, canonical: "fn" },
];

pub fn lookup_modifier(name: &str) -> Result<&'static ModifierSpec, CuaError> {
    let key = name.trim().to_ascii_lowercase();
    match appsdk_table_engine::find_rule(CUA_MODIFIER_TABLE, |r| r.wire == key) {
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
    pub wire: &'static str,
    pub keycode: u16,
    pub implicit_shift: bool,
    pub modifier_flag: u64,
}

// @table:protocols object=MacKeyCode module=ha_cua_tables protocol=mac_keycode dir=keymap
pub const CUA_KEY_CODE_TABLE: &[KeySpec] = &[
    KeySpec { wire: "a", keycode: 0, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "s", keycode: 1, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "d", keycode: 2, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f", keycode: 3, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "h", keycode: 4, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "g", keycode: 5, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "z", keycode: 6, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "x", keycode: 7, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "c", keycode: 8, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "v", keycode: 9, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "b", keycode: 11, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "q", keycode: 12, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "w", keycode: 13, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "e", keycode: 14, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "r", keycode: 15, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "y", keycode: 16, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "t", keycode: 17, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "1", keycode: 18, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "2", keycode: 19, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "3", keycode: 20, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "4", keycode: 21, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "6", keycode: 22, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "5", keycode: 23, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "=", keycode: 24, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "equal", keycode: 24, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "+", keycode: 24, implicit_shift: true, modifier_flag: 0x0002_0000 },
    KeySpec { wire: "plus", keycode: 24, implicit_shift: true, modifier_flag: 0x0002_0000 },
    KeySpec { wire: "9", keycode: 25, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "7", keycode: 26, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "-", keycode: 27, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "minus", keycode: 27, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "8", keycode: 28, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "0", keycode: 29, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "]", keycode: 30, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "o", keycode: 31, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "u", keycode: 32, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "[", keycode: 33, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "i", keycode: 34, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "p", keycode: 35, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "return", keycode: 36, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "enter", keycode: 36, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "l", keycode: 37, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "j", keycode: 38, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "\u{27}", keycode: 39, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "k", keycode: 40, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: ";", keycode: 41, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "\\", keycode: 42, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: ",", keycode: 43, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "/", keycode: 44, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "n", keycode: 45, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "m", keycode: 46, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: ".", keycode: 47, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "tab", keycode: 48, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "space", keycode: 49, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "\u{60}", keycode: 50, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "backspace", keycode: 51, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "delete", keycode: 51, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "escape", keycode: 53, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "esc", keycode: 53, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "command", keycode: 55, implicit_shift: false, modifier_flag: 0x0010_0000 },
    KeySpec { wire: "cmd", keycode: 55, implicit_shift: false, modifier_flag: 0x0010_0000 },
    KeySpec { wire: "shift", keycode: 56, implicit_shift: false, modifier_flag: 0x0002_0000 },
    KeySpec { wire: "capslock", keycode: 57, implicit_shift: false, modifier_flag: 0x0001_0000 },
    KeySpec { wire: "option", keycode: 58, implicit_shift: false, modifier_flag: 0x0008_0000 },
    KeySpec { wire: "alt", keycode: 58, implicit_shift: false, modifier_flag: 0x0008_0000 },
    KeySpec { wire: "control", keycode: 59, implicit_shift: false, modifier_flag: 0x0004_0000 },
    KeySpec { wire: "ctrl", keycode: 59, implicit_shift: false, modifier_flag: 0x0004_0000 },
    KeySpec { wire: "fn", keycode: 63, implicit_shift: false, modifier_flag: 0x0080_0000 },
    KeySpec { wire: "kp_decimal", keycode: 65, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_multiply", keycode: 67, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_plus", keycode: 69, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_divide", keycode: 75, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_enter", keycode: 76, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_minus", keycode: 78, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_equal", keycode: 81, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_0", keycode: 82, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_1", keycode: 83, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_2", keycode: 84, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_3", keycode: 85, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_4", keycode: 86, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_5", keycode: 87, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_6", keycode: 88, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_7", keycode: 89, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_8", keycode: 91, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "kp_9", keycode: 92, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f5", keycode: 96, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f6", keycode: 97, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f7", keycode: 98, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f3", keycode: 99, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f8", keycode: 100, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f9", keycode: 101, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f11", keycode: 103, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f13", keycode: 105, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f16", keycode: 106, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f14", keycode: 107, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f10", keycode: 109, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f12", keycode: 111, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f15", keycode: 113, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "home", keycode: 115, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "pageup", keycode: 116, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "forwarddelete", keycode: 117, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f4", keycode: 118, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "end", keycode: 119, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f2", keycode: 120, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "pagedown", keycode: 121, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f1", keycode: 122, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "left", keycode: 123, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "arrowleft", keycode: 123, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "right", keycode: 124, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "arrowright", keycode: 124, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "down", keycode: 125, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "arrowdown", keycode: 125, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "up", keycode: 126, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "arrowup", keycode: 126, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f17", keycode: 64, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f18", keycode: 79, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f19", keycode: 80, implicit_shift: false, modifier_flag: 0 },
    KeySpec { wire: "f20", keycode: 90, implicit_shift: false, modifier_flag: 0 },
];

pub fn lookup_key(name: &str) -> Result<&'static KeySpec, CuaError> {
    let key = name.trim().to_ascii_lowercase();
    match appsdk_table_engine::find_rule(CUA_KEY_CODE_TABLE, |r| r.wire == key) {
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
