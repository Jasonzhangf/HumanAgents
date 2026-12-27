//! Session engine enforcing table-driven admission, identity verification, geometry checks, and LIFO held-input cleanup.

use crate::ax_diff::{diff_ax_trees, AxStateDelta};
use crate::candidate_ir::{
    default_op_for_intent, encode_goal_shorthand, project_candidates, CandidateIr, GoalContext,
    ProjectOptions,
};
use crate::chat_parser::{
    extract_active_chat_header, parse_chat_messages, parse_session_mentions, ChatMessage,
};
use crate::geometry::{validate_observed_size, validate_window_bounds, window_point_to_screen};
use crate::grants::AppGrantStore;
use crate::nn_client::{
    NnDecideRequest, NnLoopbackClient, NnSampleRequest, WireCandidate, DEFAULT_SIDECAR_PORT,
};
use crate::platform::{AxQueryOptions, CaptureOptions, ClickOptions, DragOptions, PlatformBackend};
use crate::tables::{
    evaluate_admission, lookup_key, lookup_modifier, lookup_op_spec, render_help_reference,
    step_held_fsm, AdmissionFacts, HeldFsmOp, HeldFsmState, CUA_OP_SPEC_TABLE,
};
use crate::types::{
    AppGrantState, AppIdentity, AppInfo, AxTreeResult, BatchOutput, BatchStepResult, Capabilities,
    CuaConfig, CuaError, CuaErrorCode, HeldInputKind, MouseButton, ObservationQuality,
    ObservationQualityStatus, OpOutput, OpRequest, ProcessIdentity, WindowBounds, WindowInfo,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DEFAULT_SUBMIT_DELAY_MS: u64 = 80;
const MAX_SETTLE_MS: u64 = 3_000;
const MAX_VERIFY_TIMEOUT_MS: u64 = 10_000;
const VERIFY_POLL_INTERVAL_MS: u64 = 150;
const ACTIVATE_WAIT_MS: u64 = 400;
const ACTIVATE_POLL_MS: u64 = 20;

#[derive(Debug, Clone, Default)]
struct ActionExecOptions {
    input_mode: String,
    clear_before_input: bool,
    submit_key: Option<String>,
    submit_delay_ms: u64,
    use_paste_fallback: bool,
    use_system_input: Option<bool>,
}

impl ActionExecOptions {
    fn from_params(params: &Value) -> Result<Self, CuaError> {
        let raw_mode = opt_str(params, "inputMode")
            .unwrap_or_else(|| "auto".to_string())
            .to_ascii_lowercase();
        if !matches!(raw_mode.as_str(), "auto" | "paste" | "type" | "set_value") {
            return Err(CuaError::invalid(format!(
                "Invalid inputMode `{raw_mode}`; expected auto, paste, type, or set_value"
            )));
        }
        let submit_delay_ms = opt_u64(params, "submitDelayMs")
            .unwrap_or(DEFAULT_SUBMIT_DELAY_MS)
            .min(MAX_SETTLE_MS);
        Ok(Self {
            input_mode: raw_mode,
            clear_before_input: opt_bool(params, "clearBeforeInput").unwrap_or(false),
            submit_key: opt_str(params, "submitKey"),
            submit_delay_ms,
            use_paste_fallback: opt_bool(params, "usePasteFallback").unwrap_or(false),
            use_system_input: opt_bool(params, "useSystemInput"),
        })
    }
}

#[derive(Debug, Clone)]
struct SmartActionOutcome {
    read_val: Option<String>,
    used_ax_invoke: bool,
    used_ax_set_value: bool,
    submit_deferred: bool,
}

struct AppBinding {
    process: ProcessIdentity,
    identity: AppIdentity,
    observed_windows: HashMap<u32, WindowBounds>,
}

pub struct CuaEngine<B: PlatformBackend> {
    backend: B,
    config: CuaConfig,
    grants: AppGrantStore,
    bindings: HashMap<String, AppBinding>,
    app_selector_cache: HashMap<String, String>,
    held_inputs: Vec<HeldInputKind>,
    held_fsm: HeldFsmState,
    next_handle: AtomicU64,
}

impl<B: PlatformBackend> CuaEngine<B> {
    pub fn new(backend: B, config: CuaConfig) -> Result<Self, CuaError> {
        let grants = AppGrantStore::load(&config.home_dir)?;
        Ok(Self {
            backend,
            config,
            grants,
            bindings: HashMap::new(),
            app_selector_cache: HashMap::new(),
            held_inputs: Vec::new(),
            held_fsm: HeldFsmState::Idle,
            next_handle: AtomicU64::new(1),
        })
    }

    pub fn config(&self) -> &CuaConfig {
        &self.config
    }

    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            platform: self.backend.platform_name().to_string(),
            permissions: self.backend.permission_flags(),
            session_locked: self.backend.session_locked(),
            app_level_accessibility: self.backend.platform_name() == "macos",
            system_input: self.backend.platform_name() == "macos",
            coordinate_space: "window-points".to_string(),
            ops: CUA_OP_SPEC_TABLE.iter().map(|s| s.wire.to_string()).collect(),
        }
    }

    pub fn execute_op(&mut self, req: OpRequest) -> Result<OpOutput, CuaError> {
        let spec = lookup_op_spec(&req.op)?;
        let perms = self.backend.permission_flags();
        let locked = self.backend.session_locked();

        let (needs_app_grant, app_grant, app_handle_opt) = if spec.needs_app_handle {
            let handle = req_str(&req.params, "appHandle")?;
            let binding = self.bindings.get(&handle).ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::StaleApp,
                    format!("Unknown appHandle `{handle}`; call get_app or launch_app first"),
                )
            })?;
            let grant = self.grants.get(&binding.identity);
            (true, grant, Some(handle))
        } else {
            (false, AppGrantState::Unset, None)
        };

        evaluate_admission(AdmissionFacts {
            perm: spec.perm,
            needs_unlocked: spec.needs_unlocked,
            session_locked: locked,
            has_accessibility: perms.accessibility,
            has_screen_recording: perms.screen_recording,
            needs_app_grant,
            app_grant,
            consent_mode: self.config.consent_mode,
        })?;

        if let Some(ref handle) = app_handle_opt {
            self.verify_binding_alive(handle)?;
        }

        match spec.wire {
            "help" => Ok(OpOutput::json(render_help_reference())),
            "capabilities" => Ok(OpOutput::json(serde_json::to_value(self.capabilities()).map_err(ser_err)?)),
            "list_apps" => {
                let include_bg = opt_bool(&req.params, "includeBackground").unwrap_or(false);
                let apps: Vec<AppInfo> = self
                    .backend
                    .list_running_apps()?
                    .into_iter()
                    .filter(|a| include_bg || a.regular)
                    .collect();
                Ok(OpOutput::json(serde_json::to_value(apps).map_err(ser_err)?))
            }
            "find_apps" => {
                let query = req_str(&req.params, "query")?;
                let max = opt_usize(&req.params, "maxAppMatches").unwrap_or(self.config.max_app_matches);
                let found = self.backend.find_installed_apps(&query, max.clamp(1, 200))?;
                Ok(OpOutput::json(serde_json::to_value(found).map_err(ser_err)?))
            }
            "get_app" => self.op_get_app(&req.params),
            "launch_app" => self.op_launch_app(&req.params),
            "activate" => {
                let handle = req_handle(app_handle_opt)?;
                let pid = self.binding_pid(&handle)?;
                self.backend.activate_app(pid)?;
                Ok(OpOutput::json(json!({ "ok": true, "appHandle": handle, "pid": pid })))
            }
            "show" => {
                let handle = req_handle(app_handle_opt)?;
                let pid = self.binding_pid(&handle)?;
                let window_id = opt_u32(&req.params, "windowId");
                let shown = self.backend.show_window(pid, window_id)?;
                Ok(OpOutput::json(json!({ "ok": true, "appHandle": handle, "windowId": shown })))
            }
            "list_windows" => {
                let handle = req_handle(app_handle_opt)?;
                let pid = self.binding_pid(&handle)?;
                let on_screen_only = opt_bool(&req.params, "onScreenOnly").unwrap_or(false);
                let wins = self.backend.list_windows(pid, on_screen_only)?;
                Ok(OpOutput::json(serde_json::to_value(wins).map_err(ser_err)?))
            }
            "ax_tree" => self.op_ax_tree(&req_handle(app_handle_opt)?, &req.params),
            "list_actions" => {
                let handle = req_handle(app_handle_opt)?;
                let el_id = req_str(&req.params, "elementId")?;
                let actions = self.backend.ax_list_actions(&handle, &el_id)?;
                Ok(OpOutput::json(json!({ "elementId": el_id, "actions": actions })))
            }
            "perform_action" => {
                let handle = req_handle(app_handle_opt)?;
                let el_id = req_str(&req.params, "elementId")?;
                let action = req_str(&req.params, "action")?;
                self.backend.ax_perform_action(&handle, &el_id, &action)?;
                Ok(OpOutput::json(json!({ "ok": true, "action": action })))
            }
            "invoke" => {
                let handle = req_handle(app_handle_opt)?;
                let el_id = req_str(&req.params, "elementId")?;
                let action = self.backend.ax_invoke_default(&handle, &el_id)?;
                Ok(OpOutput::json(json!({ "ok": true, "action": action })))
            }
            "set_value" => {
                let handle = req_handle(app_handle_opt)?;
                let el_id = req_str(&req.params, "elementId")?;
                let val = req
                    .params
                    .get("value")
                    .ok_or_else(|| CuaError::invalid("set_value requires `value`"))?;
                self.backend.ax_set_value(&handle, &el_id, val)?;
                Ok(OpOutput::json(json!({ "ok": true })))
            }
            "select_text" => {
                let handle = req_handle(app_handle_opt)?;
                let el_id = req_str(&req.params, "elementId")?;
                let text = opt_str(&req.params, "text");
                let start = opt_usize(&req.params, "start");
                let length = opt_usize(&req.params, "length");
                self.backend
                    .ax_select_text(&handle, &el_id, text.as_deref(), start, length)?;
                Ok(OpOutput::json(json!({ "ok": true })))
            }
            "click" => self.op_click(&req_handle(app_handle_opt)?, &req.params),
            "mouse_move" => self.op_mouse_move(&req_handle(app_handle_opt)?, &req.params),
            "toggle_mouse" => self.op_toggle_mouse(&req_handle(app_handle_opt)?, &req.params),
            "scroll" => self.op_scroll(&req_handle(app_handle_opt)?, &req.params),
            "drag" => self.op_drag(&req_handle(app_handle_opt)?, &req.params),
            "type_text" => {
                let handle = req_handle(app_handle_opt)?;
                let pid = self.binding_pid(&handle)?;
                let text = req_str_allow_ws(&req.params, "text")?;
                let use_sys = opt_bool(&req.params, "useSystemInput").unwrap_or(false);
                self.backend.type_text(pid, &text, use_sys)?;
                Ok(OpOutput::json(json!({ "ok": true, "chars": text.chars().count() })))
            }
            "press_key" => self.op_press_key(&req_handle(app_handle_opt)?, &req.params),
            "send_key_event" => self.op_send_key_event(&req_handle(app_handle_opt)?, &req.params),
            "paste" => {
                let handle = req_handle(app_handle_opt)?;
                let pid = self.binding_pid(&handle)?;
                let text = req_str_allow_ws(&req.params, "text")?;
                self.backend.paste_text(pid, &text, &self.config)?;
                Ok(OpOutput::json(json!({ "ok": true, "bytes": text.len() })))
            }
            "screenshot" => self.op_screenshot(&req_handle(app_handle_opt)?, &req.params),
            "held_inputs" => Ok(OpOutput::json(serde_json::to_value(&self.held_inputs).map_err(ser_err)?)),
            "release_held" => {
                let count = self.release_all_held();
                Ok(OpOutput::json(json!({ "ok": true, "released": count })))
            }
            "grant_app" => self.op_set_grant(&req.params, AppGrantState::Allowed),
            "revoke_app" => self.op_set_grant(&req.params, AppGrantState::Denied),
            "list_grants" => {
                let list: Vec<Value> = self
                    .grants
                    .list()
                    .into_iter()
                    .map(|(k, s)| json!({ "identity": k, "state": s }))
                    .collect();
                Ok(OpOutput::json(json!({ "grants": list })))
            }
            "observe_ir" => self.op_observe_ir(&req_handle(app_handle_opt)?, &req.params),
            "nn_decide" => self.op_nn_decide(&req_handle(app_handle_opt)?, &req.params),
            "nn_record_sample" => self.op_nn_record_sample(&req.params),
            "run_goal" => self.op_run_goal(&req.params),
            "teach_and_act" => self.op_teach_and_act(&req.params),
            "read_chat_messages" => self.op_read_chat_messages(&req.params),
            "detect_mentions" => self.op_detect_mentions(&req.params),
            other => Err(CuaError::new(
                CuaErrorCode::UnknownOp,
                format!("Unhandled op `{other}`"),
            )),
        }
    }

    pub fn execute_batch(
        &mut self,
        ops: Vec<OpRequest>,
        stop_on_error: bool,
        release_held_on_error: bool,
    ) -> BatchOutput {
        let mut steps = Vec::with_capacity(ops.len());
        let mut all_ok = true;
        let mut stopped_early = false;

        for (index, req) in ops.into_iter().enumerate() {
            let op_name = req.op.clone();
            match self.execute_op(req) {
                Ok(out) => {
                    steps.push(BatchStepResult {
                        index,
                        op: op_name,
                        ok: true,
                        result: Some(out.data),
                        error: None,
                        screenshot: out.screenshot,
                    });
                }
                Err(err) => {
                    all_ok = false;
                    steps.push(BatchStepResult {
                        index,
                        op: op_name,
                        ok: false,
                        result: None,
                        error: Some(err),
                        screenshot: None,
                    });
                    if stop_on_error {
                        stopped_early = true;
                        break;
                    }
                }
            }
        }

        let released_held_inputs = if !all_ok && release_held_on_error {
            self.release_all_held()
        } else {
            0
        };

        BatchOutput {
            ok: all_ok,
            stopped_early,
            released_held_inputs,
            steps,
        }
    }

    pub fn reset(&mut self) -> Value {
        let released = self.release_all_held();
        let handles: Vec<String> = self.bindings.keys().cloned().collect();
        for h in &handles {
            self.backend.clear_ax_snapshot(h);
        }
        self.bindings.clear();
        self.app_selector_cache.clear();
        json!({
            "ok": true,
            "clearedBindings": handles.len(),
            "releasedHeldInputs": released,
        })
    }

    fn release_all_held(&mut self) -> usize {
        let mut count = 0usize;
        while let Some(item) = self.held_inputs.pop() {
            let res = match item {
                HeldInputKind::Key {
                    keycode,
                    pid,
                    use_system_input,
                    ..
                } => self.backend.key_event(pid, keycode, 0, false, use_system_input),
                HeldInputKind::MouseButton {
                    button,
                    pid,
                    x_bits,
                    y_bits,
                    use_system_input,
                    ..
                } => self.backend.mouse_button_event(
                    pid,
                    button,
                    f64::from_bits(x_bits),
                    f64::from_bits(y_bits),
                    false,
                    use_system_input,
                ),
            };
            if res.is_ok() {
                count += 1;
            }
        }
        if let Ok(next) = step_held_fsm(self.held_fsm, HeldFsmOp::ReleaseAll) {
            self.held_fsm = next;
        }
        count
    }

    fn verify_binding_alive(&self, handle: &str) -> Result<(), CuaError> {
        let binding = self.bindings.get(handle).ok_or_else(|| {
            CuaError::new(
                CuaErrorCode::StaleApp,
                format!("Unknown appHandle `{handle}`"),
            )
        })?;
        let (live_proc, _) = self.backend.process_identity(binding.process.pid)?;
        if live_proc != binding.process {
            return Err(CuaError::new(
                CuaErrorCode::StaleApp,
                format!("Process for appHandle `{handle}` changed; call get_app again"),
            ));
        }
        Ok(())
    }

    fn binding_pid(&self, handle: &str) -> Result<i32, CuaError> {
        self.bindings
            .get(handle)
            .map(|b| b.process.pid)
            .ok_or_else(|| CuaError::new(CuaErrorCode::StaleApp, format!("Unknown appHandle `{handle}`")))
    }

    fn bind_running_app(&mut self, app: AppInfo) -> Result<OpOutput, CuaError> {
        let (proc_id, live_exec) = self.backend.process_identity(app.pid)?;
        let exec_path = live_exec.or(app.executable_path);
        let identity = AppIdentity::from_parts(app.bundle_id.clone(), exec_path)?;
        let grant_state = self.grants.get(&identity);
        evaluate_admission(AdmissionFacts {
            perm: crate::tables::PermReq::None,
            needs_unlocked: false,
            session_locked: false,
            has_accessibility: true,
            has_screen_recording: true,
            needs_app_grant: true,
            app_grant: grant_state,
            consent_mode: self.config.consent_mode,
        })?;

        let seq = self.next_handle.fetch_add(1, Ordering::Relaxed);
        let handle = format!("app-{seq}");
        let name = app.name.clone();
        self.bindings.insert(
            handle.clone(),
            AppBinding {
                process: proc_id,
                identity: identity.clone(),
                observed_windows: HashMap::new(),
            },
        );
        Ok(OpOutput::json(json!({
            "appHandle": handle,
            "pid": proc_id.pid,
            "name": name,
            "bundleId": identity.bundle_id,
            "executablePath": identity.executable_path,
            "grant": grant_state,
        })))
    }

    fn op_get_app(&mut self, params: &Value) -> Result<OpOutput, CuaError> {
        let selector = req_str(params, "selector")?;
        let sel_lower = selector.to_ascii_lowercase();
        let pid_sel = selector.parse::<i32>().ok();
        let running = self.backend.list_running_apps()?;
        let matches: Vec<AppInfo> = running
            .into_iter()
            .filter(|a| {
                let hit_pid = pid_sel == Some(a.pid);
                let hit_name = a
                    .name
                    .as_deref()
                    .map(|n| n.to_ascii_lowercase() == sel_lower)
                    .unwrap_or(false);
                let hit_bundle = a.bundle_id.as_deref() == Some(selector.as_str());
                let hit_path = a.bundle_path.as_deref() == Some(selector.as_str())
                    || a.executable_path.as_deref() == Some(selector.as_str());
                hit_pid || hit_name || hit_bundle || hit_path
            })
            .collect();
        match matches.as_slice() {
            [] => Err(CuaError::new(
                CuaErrorCode::AppUnavailable,
                format!("No running app matched selector `{selector}`"),
            )),
            [only] => self.bind_running_app(only.clone()),
            _ => Err(CuaError::new(
                CuaErrorCode::AmbiguousApp,
                format!("Multiple running apps matched `{selector}`; pass exact pid or bundleId"),
            )),
        }
    }

    fn op_launch_app(&mut self, params: &Value) -> Result<OpOutput, CuaError> {
        let selector = req_str(params, "selector")?;
        let activate = opt_bool(params, "activate").unwrap_or(false);
        let found = self.backend.find_installed_apps(&selector, 10)?;
        let exact = found
            .iter()
            .find(|a| {
                a.bundle_path == selector
                    || a.bundle_id.as_deref() == Some(selector.as_str())
                    || a.name.eq_ignore_ascii_case(&selector)
            })
            .or_else(|| if found.len() == 1 { found.first() } else { None })
            .ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::AppUnavailable,
                    format!("Could not uniquely resolve installed app `{selector}`"),
                )
            })?;

        // Check grant before launching so denied apps are never started.
        let pre_identity = AppIdentity::from_parts(exact.bundle_id.clone(), exact.executable_path.clone())?;
        let grant_state = self.grants.get(&pre_identity);
        evaluate_admission(AdmissionFacts {
            perm: crate::tables::PermReq::None,
            needs_unlocked: true,
            session_locked: self.backend.session_locked(),
            has_accessibility: true,
            has_screen_recording: true,
            needs_app_grant: true,
            app_grant: grant_state,
            consent_mode: self.config.consent_mode,
        })?;

        let pid = self
            .backend
            .launch_app(&exact.bundle_path, activate, self.config.launch_timeout_ms)?;
        self.bind_running_app(AppInfo {
            pid,
            name: Some(exact.name.clone()),
            bundle_id: exact.bundle_id.clone(),
            bundle_path: Some(exact.bundle_path.clone()),
            executable_path: exact.executable_path.clone(),
            regular: true,
            frontmost: activate,
        })
    }

    fn resolve_verified_window(&self, pid: i32, window_id: u32) -> Result<WindowInfo, CuaError> {
        let before = self.backend.owned_window(pid, window_id)?;
        let ax_bounds = self.backend.ax_window_bounds(pid, window_id, &self.config)?;
        let after = self.backend.owned_window(pid, window_id)?;
        validate_window_bounds(before.bounds, after.bounds, ax_bounds)?;
        Ok(after)
    }

    fn op_ax_tree(&mut self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let window_id = opt_u32(params, "windowId");
        let opts = AxQueryOptions {
            window_id,
            max_elements: opt_usize(params, "maxElements")
                .unwrap_or(self.config.max_elements)
                .clamp(1, 50_000),
            max_depth: opt_usize(params, "maxDepth")
                .unwrap_or(self.config.max_depth)
                .clamp(1, 200),
            include_menus: opt_bool(params, "includeMenus").unwrap_or(false),
            details: opt_bool(params, "details").unwrap_or(false),
        };
        let tree = self.backend.ax_tree(handle, pid, &opts, &self.config)?;
        if let Some(wid) = tree.window_id {
            if let Ok(win) = self.backend.owned_window(pid, wid) {
                if let Some(binding) = self.bindings.get_mut(handle) {
                    binding.observed_windows.insert(wid, win.bounds);
                }
            }
        }
        Ok(OpOutput::json(serde_json::to_value(tree).map_err(ser_err)?))
    }

    fn resolve_pointer_target(
        &self,
        handle: &str,
        pid: i32,
        params: &Value,
    ) -> Result<(Option<u32>, f64, f64), CuaError> {
        if let Some(el_id) = opt_str(params, "elementId") {
            let bounds = self.backend.ax_element_bounds(handle, &el_id)?.ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    format!("Element `{el_id}` has no pointer bounds"),
                )
            })?;
            let (wid, _) = self.backend.ax_enclosing_window_bounds(handle, pid, &el_id)?;
            if let Some(w) = wid {
                let _win = self.resolve_verified_window(pid, w)?;
            }
            return Ok((wid, bounds.x + bounds.width / 2.0, bounds.y + bounds.height / 2.0));
        }

        let wid = req_u32(params, "windowId")?;
        let x = req_f64(params, "x")?;
        let y = req_f64(params, "y")?;
        let observed = self
            .bindings
            .get(handle)
            .and_then(|b| b.observed_windows.get(&wid).copied());
        let win = self.resolve_verified_window(pid, wid)?;
        validate_observed_size(observed, win.bounds)?;
        let (gx, gy) = window_point_to_screen(win.bounds, x, y)?;
        Ok((Some(wid), gx, gy))
    }

    fn op_click(&self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let (wid, gx, gy) = self.resolve_pointer_target(handle, pid, params)?;
        let button = parse_button(opt_str(params, "button").as_deref())?;
        let click_count = opt_u32(params, "clickCount").unwrap_or(1);
        if click_count != 1 && click_count != 2 {
            return Err(CuaError::invalid("clickCount must be 1 or 2"));
        }
        let hold_ms = opt_u64(params, "holdMs")
            .unwrap_or(0)
            .min(self.config.max_click_hold_ms);
        let modifiers_mask = parse_modifiers(params)?;
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);

        self.backend.mouse_click(
            pid,
            &ClickOptions {
                x: gx,
                y: gy,
                button,
                click_count,
                modifiers_mask,
                hold_ms,
                use_system_input,
            },
        )?;
        Ok(OpOutput::json(json!({ "ok": true, "windowId": wid, "x": gx, "y": gy })))
    }

    fn op_mouse_move(&self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let (wid, gx, gy) = self.resolve_pointer_target(handle, pid, params)?;
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);
        self.backend.mouse_move(pid, gx, gy, use_system_input)?;
        Ok(OpOutput::json(json!({ "ok": true, "windowId": wid, "x": gx, "y": gy })))
    }

    fn op_toggle_mouse(&mut self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let wid = req_u32(params, "windowId")?;
        let x = req_f64(params, "x")?;
        let y = req_f64(params, "y")?;
        let button = parse_button(opt_str(params, "button").as_deref())?;
        let down = parse_state_down(&req_str(params, "state")?)?;
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);

        let observed = self
            .bindings
            .get(handle)
            .and_then(|b| b.observed_windows.get(&wid).copied());
        let win = self.resolve_verified_window(pid, wid)?;
        validate_observed_size(observed, win.bounds)?;
        let (gx, gy) = window_point_to_screen(win.bounds, x, y)?;

        self.backend
            .mouse_button_event(pid, button, gx, gy, down, use_system_input)?;

        if down {
            self.held_inputs.push(HeldInputKind::MouseButton {
                button,
                app_handle: handle.to_string(),
                pid,
                window_id: wid,
                x_bits: gx.to_bits(),
                y_bits: gy.to_bits(),
                use_system_input,
            });
            self.held_fsm = step_held_fsm(self.held_fsm, HeldFsmOp::PushDown)?;
        } else {
            if let Some(pos) = self.held_inputs.iter().rposition(|item| {
                matches!(
                    item,
                    HeldInputKind::MouseButton { button: b, app_handle: h, .. }
                        if *b == button && h == handle
                )
            }) {
                self.held_inputs.remove(pos);
                let op = if self.held_inputs.is_empty() {
                    HeldFsmOp::PopLastUp
                } else {
                    HeldFsmOp::PopMoreUp
                };
                self.held_fsm = step_held_fsm(self.held_fsm, op)?;
            }
        }
        Ok(OpOutput::json(json!({ "ok": true, "heldCount": self.held_inputs.len() })))
    }

    fn op_scroll(&self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let wid = req_u32(params, "windowId")?;
        let x = req_f64(params, "x")?;
        let y = req_f64(params, "y")?;
        let dx = opt_i32(params, "deltaLinesX").unwrap_or(0).clamp(-10, 10);
        let dy = opt_i32(params, "deltaLinesY").unwrap_or(0).clamp(-10, 10);
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);

        let observed = self
            .bindings
            .get(handle)
            .and_then(|b| b.observed_windows.get(&wid).copied());
        let win = self.resolve_verified_window(pid, wid)?;
        validate_observed_size(observed, win.bounds)?;
        let (gx, gy) = window_point_to_screen(win.bounds, x, y)?;

        self.backend.mouse_scroll(pid, gx, gy, dx, dy, use_system_input)?;
        Ok(OpOutput::json(json!({ "ok": true })))
    }

    fn op_drag(&self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let wid = req_u32(params, "windowId")?;
        let from_x = req_f64(params, "fromX")?;
        let from_y = req_f64(params, "fromY")?;
        let to_x = req_f64(params, "toX")?;
        let to_y = req_f64(params, "toY")?;
        let button = parse_button(opt_str(params, "button").as_deref())?;
        let duration_ms = opt_u64(params, "durationMs").unwrap_or(400).clamp(1, 5000);
        let steps = opt_usize(params, "steps").unwrap_or(20).clamp(1, 240);
        let modifiers_mask = parse_modifiers(params)?;
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);

        let observed = self
            .bindings
            .get(handle)
            .and_then(|b| b.observed_windows.get(&wid).copied());
        let win = self.resolve_verified_window(pid, wid)?;
        validate_observed_size(observed, win.bounds)?;
        let (gfx, gfy) = window_point_to_screen(win.bounds, from_x, from_y)?;
        let (gtx, gty) = window_point_to_screen(win.bounds, to_x, to_y)?;

        self.backend.mouse_drag(
            pid,
            &DragOptions {
                from_x: gfx,
                from_y: gfy,
                to_x: gtx,
                to_y: gty,
                button,
                duration_ms,
                steps,
                modifiers_mask,
                use_system_input,
            },
        )?;
        Ok(OpOutput::json(json!({ "ok": true })))
    }

    fn op_press_key(&self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let key_name = req_str(params, "key")?;
        let key_spec = lookup_key(&key_name)?;
        let mut mask = parse_modifiers(params)?;
        if key_spec.implicit_shift {
            mask |= key_spec.modifier_flag;
        }
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);
        self.backend
            .key_event(pid, key_spec.keycode, mask | key_spec.modifier_flag, true, use_system_input)?;
        self.backend
            .key_event(pid, key_spec.keycode, mask, false, use_system_input)?;
        Ok(OpOutput::json(json!({ "ok": true, "key": key_spec.wire })))
    }

    fn op_send_key_event(&mut self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let key_name = req_str(params, "key")?;
        let key_spec = lookup_key(&key_name)?;
        let down = parse_state_down(&req_str(params, "state")?)?;
        let use_system_input = opt_bool(params, "useSystemInput").unwrap_or(false);
        let mask = if down { key_spec.modifier_flag } else { 0 };
        self.backend
            .key_event(pid, key_spec.keycode, mask, down, use_system_input)?;

        if down {
            self.held_inputs.push(HeldInputKind::Key {
                key: key_spec.wire.to_string(),
                keycode: key_spec.keycode,
                app_handle: handle.to_string(),
                pid,
                use_system_input,
            });
            self.held_fsm = step_held_fsm(self.held_fsm, HeldFsmOp::PushDown)?;
        } else if let Some(pos) = self.held_inputs.iter().rposition(|item| {
            matches!(
                item,
                HeldInputKind::Key { keycode: k, app_handle: h, .. }
                    if *k == key_spec.keycode && h == handle
            )
        }) {
            self.held_inputs.remove(pos);
            let op = if self.held_inputs.is_empty() {
                HeldFsmOp::PopLastUp
            } else {
                HeldFsmOp::PopMoreUp
            };
            self.held_fsm = step_held_fsm(self.held_fsm, op)?;
        }
        Ok(OpOutput::json(json!({ "ok": true, "heldCount": self.held_inputs.len() })))
    }

    fn op_screenshot(&mut self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let pid = self.binding_pid(handle)?;
        let wid = req_u32(params, "windowId")?;
        let long_edge = opt_u32(params, "longEdge").unwrap_or(self.config.screenshot_long_edge);
        let max_bytes = opt_u32(params, "maxBytes").unwrap_or(self.config.screenshot_max_bytes);
        let win = self.resolve_verified_window(pid, wid)?;
        let payload = self.backend.capture_window_png(
            pid,
            &CaptureOptions {
                window_id: wid,
                expected_bounds: win.bounds,
                long_edge,
                max_bytes,
                timeout_ms: self.config.screenshot_timeout_ms,
            },
        )?;
        let after = self.resolve_verified_window(pid, wid)?;
        if !after.bounds.approx_eq(&win.bounds) {
            return Err(CuaError::new(
                CuaErrorCode::WindowChanged,
                "Window moved or resized during capture; retry screenshot",
            ));
        }
        if let Some(binding) = self.bindings.get_mut(handle) {
            binding.observed_windows.insert(wid, after.bounds);
        }
        let shot_path = persist_screenshot_png(
            &self.config.home_dir,
            wid,
            opt_str(params, "outputPath"),
            &payload.data_base64,
        )?;
        Ok(OpOutput::screenshot_with_path(
            payload,
            Some(shot_path.display().to_string()),
        ))
    }

    fn op_set_grant(&mut self, params: &Value, state: AppGrantState) -> Result<OpOutput, CuaError> {
        let bundle_id = opt_str(params, "bundleId");
        let exec_path = opt_str(params, "executablePath");
        let id = AppIdentity::from_parts(bundle_id, exec_path)?;
        self.grants.set(&id, state)?;
        if state == AppGrantState::Denied {
            let dropped: Vec<String> = self
                .bindings
                .iter()
                .filter(|(_, b)| b.identity.canonical_key == id.canonical_key)
                .map(|(h, _)| h.clone())
                .collect();
            for h in dropped {
                self.backend.clear_ax_snapshot(&h);
                self.bindings.remove(&h);
                self.app_selector_cache.retain(|_, v| v != &h);
            }
        }
        Ok(OpOutput::json(json!({ "ok": true, "identity": id.canonical_key, "state": state })))
    }

    fn find_popup_window(&mut self, handle: &str, pid: i32) -> Option<WindowInfo> {
        let wins = self.backend.list_windows(pid, true).ok()?;
        let mut popups: Vec<WindowInfo> = wins
            .into_iter()
            .filter(|w| w.on_screen && w.layer > 0)
            .collect();
        popups.sort_by(|a, b| {
            let aa = a.bounds.width * a.bounds.height;
            let ba = b.bounds.width * b.bounds.height;
            b.layer.cmp(&a.layer).then_with(|| ba.total_cmp(&aa))
        });
        for pw in popups {
            if matches!(
                self.backend.ax_window_bounds(pid, pw.window_id, &self.config),
                Ok(Some(_))
            ) {
                if let Some(binding) = self.bindings.get_mut(handle) {
                    binding.observed_windows.insert(pw.window_id, pw.bounds);
                }
                return Some(pw);
            }
        }
        None
    }

    fn observe_ir_internal(
        &mut self,
        handle: &str,
        params: &Value,
    ) -> Result<(Vec<CandidateIr>, ObservationQuality, Option<u32>, AxTreeResult, usize, usize, bool), CuaError> {
        let pid = self.binding_pid(handle)?;
        let prefer_popup = opt_bool(params, "preferPopupWindow").unwrap_or(false);
        let popup_win = if prefer_popup {
            self.find_popup_window(handle, pid)
        } else {
            None
        };
        let is_popup = popup_win.is_some();
        let requested_wid = popup_win
            .as_ref()
            .map(|w| w.window_id)
            .or_else(|| opt_u32(params, "windowId"));
        let opts = AxQueryOptions {
            window_id: requested_wid,
            max_elements: opt_usize(params, "maxElements")
                .unwrap_or(self.config.max_elements)
                .clamp(1, 50_000),
            max_depth: opt_usize(params, "maxDepth")
                .unwrap_or(self.config.max_depth)
                .clamp(1, 200),
            include_menus: opt_bool(params, "includeMenus").unwrap_or(false),
            details: true,
        };
        let tree = self.backend.ax_tree(handle, pid, &opts, &self.config)?;
        let effective_wid = if is_popup {
            requested_wid.or(tree.window_id)
        } else {
            tree.window_id.or(requested_wid)
        };
        let win_bounds = if let Some(ref pw) = popup_win {
            Some(pw.bounds)
        } else if let Some(wid) = effective_wid {
            match self.backend.owned_window(pid, wid) {
                Ok(win) => {
                    if let Some(binding) = self.bindings.get_mut(handle) {
                        binding.observed_windows.insert(wid, win.bounds);
                    }
                    Some(win.bounds)
                }
                Err(_) => None,
            }
        } else {
            None
        };

        let include_ocr = opt_bool(params, "includeOcrFallback").unwrap_or(false);
        let force_ocr = opt_bool(params, "forceOcr").unwrap_or(false);
        let ocr_res = if include_ocr && (tree.quality.needs_auxiliary_perception || force_ocr) {
            if !self.backend.permission_flags().screen_recording {
                return Err(CuaError::new(
                    CuaErrorCode::PermissionDenied,
                    "Screen Recording permission is required for OCR fallback",
                ));
            }
            let wid = effective_wid.ok_or_else(|| {
                CuaError::invalid("OCR fallback requires an observable windowId")
            })?;
            let bounds = win_bounds.ok_or_else(|| {
                CuaError::invalid("OCR fallback requires observable window bounds")
            })?;
            let shot = self.backend.capture_window_png(
                pid,
                &CaptureOptions {
                    window_id: wid,
                    expected_bounds: bounds,
                    long_edge: opt_u32(params, "longEdge").unwrap_or(self.config.screenshot_long_edge),
                    max_bytes: opt_u32(params, "maxBytes").unwrap_or(self.config.screenshot_max_bytes),
                    timeout_ms: self.config.screenshot_timeout_ms,
                },
            )?;
            let png_bytes = BASE64_STD.decode(&shot.data_base64).map_err(|e| {
                CuaError::new(
                    CuaErrorCode::InternalError,
                    format!("Failed to decode PNG for OCR fallback: {e}"),
                )
            })?;
            Some(self.backend.ocr_png(&png_bytes, bounds)?)
        } else {
            None
        };

        let proj_opts = ProjectOptions {
            hybrid_ocr: force_ocr,
            allow_destructive: opt_bool(params, "allowDestructive").unwrap_or(false),
            require_bounds_for_click: opt_bool(params, "requireBoundsForClick").unwrap_or(true),
            require_window_focused: opt_bool(params, "requireWindowFocused").unwrap_or(true),
            include_list_static_text: is_popup,
            query_text: opt_str(params, "queryText"),
            prior_attempted_ids: opt_str_set(params, "priorAttemptedIds"),
            last_no_effect_ids: opt_str_set(params, "lastNoEffectIds"),
        };
        let candidates = project_candidates(&tree, ocr_res.as_ref(), win_bounds, &proj_opts);
        let ax_node_count = tree.nodes.len();
        let ocr_box_count = ocr_res.as_ref().map(|o| o.boxes.len()).unwrap_or(0);
        let quality = tree.quality.clone();
        Ok((candidates, quality, effective_wid, tree, ax_node_count, ocr_box_count, is_popup))
    }

    fn op_observe_ir(&mut self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let (candidates, quality, effective_wid, tree, ax_node_count, ocr_box_count, is_popup) =
            self.observe_ir_internal(handle, params)?;
        Ok(OpOutput::json(json!({
            "snapshotId": tree.snapshot_id,
            "windowId": effective_wid,
            "isPopupWindow": is_popup,
            "quality": quality,
            "candidates": candidates,
            "axNodeCount": ax_node_count,
            "ocrBoxCount": ocr_box_count,
        })))
    }

    fn op_nn_decide(&mut self, handle: &str, params: &Value) -> Result<OpOutput, CuaError> {
        let goal_vec = req_goal_vec(params)?;
        let threshold = params
            .get("threshold")
            .and_then(Value::as_f64)
            .unwrap_or(0.70);
        if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
            return Err(CuaError::invalid("`threshold` must be a finite number in [0.0, 1.0]"));
        }
        let allow_uncalibrated_eval = opt_bool(params, "allowUncalibratedEval").unwrap_or(false);
        let model = opt_str(params, "model");
        let auto_act = opt_bool(params, "autoAct").unwrap_or(false);
        let client = resolve_sidecar_client(params)?;

        let (candidates, quality, effective_wid, before_tree) = if let Some(raw_cands) = params.get("candidates") {
            let cands: Vec<CandidateIr> = serde_json::from_value(raw_cands.clone()).map_err(|e| {
                CuaError::invalid(format!("Invalid `candidates`: {e}"))
            })?;
            let qual: ObservationQuality = match params.get("quality") {
                Some(q) => serde_json::from_value(q.clone()).map_err(|e| {
                    CuaError::invalid(format!("Invalid `quality`: {e}"))
                })?,
                None => ObservationQuality::default(),
            };
            (cands, qual, opt_u32(params, "windowId"), None)
        } else {
            let (cands, qual, wid, tree, _, _, _) = self.observe_ir_internal(handle, params)?;
            (cands, qual, wid, Some(tree))
        };

        if candidates.is_empty() {
            return Ok(OpOutput::json(json!({
                "decision": "unknown",
                "reason": "no_candidates",
                "chosenCandId": Value::Null,
                "chosenElementId": Value::Null,
                "chosenBounds": Value::Null,
                "confidence": 0.0,
                "quality": quality,
            })));
        }

        let wire_cands: Vec<WireCandidate> = candidates
            .iter()
            .map(|c| WireCandidate {
                cand_id: c.cand_id.clone(),
                features: c.features.to_vec(),
                legal: c.legal,
            })
            .collect();
        let resp = client.decide(&NnDecideRequest {
            model,
            goal_vec,
            threshold,
            allow_uncalibrated_eval,
            candidates: wire_cands,
        })?;

        let chosen = resp
            .chosen_cand_id
            .as_deref()
            .and_then(|cid| candidates.iter().find(|c| c.cand_id == cid));
        let (chosen_cand_id, chosen_element_id, chosen_bounds) = match chosen {
            Some(c) if resp.decision == "select" => (
                Some(c.cand_id.clone()),
                c.element_id.clone(),
                c.bounds,
            ),
            _ => (None, None, None),
        };
        let mut out = json!({
            "decision": if chosen_cand_id.is_some() { "select" } else { "unknown" },
            "reason": resp.reason,
            "chosenCandId": chosen_cand_id,
            "chosenElementId": chosen_element_id,
            "chosenBounds": chosen_bounds,
            "confidence": resp.confidence,
            "calibrated": resp.calibrated,
            "temperature": resp.temperature,
            "modelDigest": resp.model_digest,
            "quality": quality,
        });

        if auto_act && resp.decision == "select" {
            if let Some(target) = chosen {
                let safe_quality = quality.frontmost_matches
                    && !quality.truncated
                    && match quality.status {
                        ObservationQualityStatus::Complete
                        | ObservationQualityStatus::PartialBounds => true,
                        ObservationQualityStatus::AxBlindSpot => target.bounds.is_some(),
                        ObservationQualityStatus::AxTruncated
                        | ObservationQualityStatus::WindowUnfocused => false,
                    };
                if safe_quality {
                    self.execute_nn_action(handle, effective_wid, target, params)?;
                    out["acted"] = Value::Bool(true);
                    let pid = self.binding_pid(handle)?;
                    let after_opts = AxQueryOptions {
                        window_id: effective_wid,
                        max_elements: opt_usize(params, "maxElements")
                            .unwrap_or(self.config.max_elements)
                            .clamp(1, 50_000),
                        max_depth: opt_usize(params, "maxDepth")
                            .unwrap_or(self.config.max_depth)
                            .clamp(1, 200),
                        include_menus: opt_bool(params, "includeMenus").unwrap_or(false),
                        details: true,
                    };
                    if let Some(ref b_tree) = before_tree {
                        let after_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
                        let delta = diff_ax_trees(b_tree, &after_tree);
                        out["afterDelta"] = serde_json::to_value(delta).map_err(ser_err)?;
                    }
                } else {
                    out["acted"] = Value::Bool(false);
                    out["actSkippedReason"] = Value::String("unsafe_quality".to_string());
                }
            }
        }

        Ok(OpOutput::json(out))
    }

    fn execute_nn_action(
        &self,
        handle: &str,
        window_id: Option<u32>,
        target: &CandidateIr,
        params: &Value,
    ) -> Result<(), CuaError> {
        let mode = opt_str(params, "actMode").unwrap_or_else(|| "click".to_string());
        match mode.as_str() {
            "set_value" => {
                let eid = target.element_id.as_deref().ok_or_else(|| {
                    CuaError::invalid("actMode `set_value` requires an AX elementId")
                })?;
                let val = params.get("value").ok_or_else(|| {
                    CuaError::invalid("actMode `set_value` requires `value`")
                })?;
                self.backend.ax_set_value(handle, eid, val)
            }
            "invoke" => {
                let eid = target.element_id.as_deref().ok_or_else(|| {
                    CuaError::invalid("actMode `invoke` requires an AX elementId")
                })?;
                let action_name = self.backend.ax_invoke_default(handle, eid)?;
                if action_name.is_empty() {
                    return Err(CuaError::new(
                        CuaErrorCode::ElementUnavailable,
                        "Element returned empty invoked action",
                    ));
                }
                Ok(())
            }
            "click" => {
                if let Some(eid) = target.element_id.as_deref() {
                    let click_out = self.op_click(handle, &json!({ "elementId": eid }))?;
                    if click_out.data["ok"].as_bool() != Some(true) {
                        return Err(CuaError::new(
                            CuaErrorCode::InternalError,
                            "Click action did not report ok",
                        ));
                    }
                    return Ok(());
                }
                let bounds = target.bounds.ok_or_else(|| {
                    CuaError::new(
                        CuaErrorCode::ElementUnavailable,
                        "Selected OCR candidate has no bounds for click",
                    )
                })?;
                let pid = self.binding_pid(handle)?;
                if let Some(wid) = window_id {
                    let win = self.resolve_verified_window(pid, wid)?;
                    if !win.bounds.is_valid() {
                        return Err(CuaError::new(
                            CuaErrorCode::WindowUnavailable,
                            "Window bounds invalid for OCR click",
                        ));
                    }
                }
                self.backend.mouse_click(
                    pid,
                    &ClickOptions {
                        x: bounds.x + bounds.width * 0.5,
                        y: bounds.y + bounds.height * 0.5,
                        button: MouseButton::Left,
                        click_count: 1,
                        modifiers_mask: 0,
                        hold_ms: 0,
                        use_system_input: false,
                    },
                )
            }
            other => Err(CuaError::invalid(format!(
                "Invalid actMode `{other}`; expected click, invoke, or set_value"
            ))),
        }
    }

    fn op_nn_record_sample(&self, params: &Value) -> Result<OpOutput, CuaError> {
        let raw_cands = params
            .get("candidates")
            .ok_or_else(|| CuaError::invalid("nn_record_sample requires `candidates`"))?;
        let candidates: Vec<CandidateIr> = serde_json::from_value(raw_cands.clone())
            .map_err(|e| CuaError::invalid(format!("Invalid `candidates`: {e}")))?;
        if candidates.is_empty() {
            return Err(CuaError::invalid("`candidates` must not be empty"));
        }
        let goal_vec = req_goal_vec(params)?;
        let source_family = req_str(params, "sourceFamily")?;
        let split_bucket = req_str(params, "splitBucket")?;
        if !matches!(split_bucket.as_str(), "train" | "dev" | "verification") {
            return Err(CuaError::invalid(
                "`splitBucket` must be train, dev, or verification",
            ));
        }
        let is_anchor = opt_bool(params, "isAnchor").unwrap_or(false);
        let model = opt_str(params, "model");
        let gold_cand_id = opt_str(params, "goldCandId");
        let gold_element_id = opt_str(params, "goldElementId");
        if gold_cand_id.is_none() && gold_element_id.is_none() {
            return Err(CuaError::invalid(
                "nn_record_sample requires `goldCandId` or `goldElementId`",
            ));
        }
        let gold_idx = candidates
            .iter()
            .position(|c| {
                gold_cand_id.as_deref() == Some(c.cand_id.as_str())
                    || (gold_element_id.is_some()
                        && c.element_id.as_deref() == gold_element_id.as_deref())
            })
            .ok_or_else(|| {
                CuaError::invalid("Neither `goldCandId` nor `goldElementId` matched any candidate")
            })?;

        let base_anchor = opt_str(params, "evidenceAnchor").unwrap_or_default();
        let after_delta: Option<AxStateDelta> = match params.get("afterDelta") {
            Some(v) if !v.is_null() => Some(
                serde_json::from_value(v.clone())
                    .map_err(|e| CuaError::invalid(format!("Invalid `afterDelta`: {e}")))?,
            ),
            _ => None,
        };
        let evidence_anchor = match after_delta {
            Some(d) if base_anchor.is_empty() => format!("delta:{}", d.summary),
            Some(d) => format!("{base_anchor}|delta:{}", d.summary),
            None => base_anchor,
        };

        let wire_cands: Vec<WireCandidate> = candidates
            .iter()
            .map(|c| WireCandidate {
                cand_id: c.cand_id.clone(),
                features: c.features.to_vec(),
                legal: c.legal,
            })
            .collect();
        let client = resolve_sidecar_client(params)?;
        let resp = client.sample(&NnSampleRequest {
            model,
            source_family,
            split_bucket,
            is_anchor,
            goal_vec,
            candidates: wire_cands,
            gold_idx,
            evidence_anchor,
        })?;
        Ok(OpOutput::json(json!({
            "ok": resp.ok,
            "decisionId": resp.decision_id,
            "competitive": resp.competitive,
            "goldIdx": gold_idx,
            "goldCandId": candidates[gold_idx].cand_id,
        })))
    }

    fn resolve_or_bind_app(&mut self, params: &Value) -> Result<(String, bool), CuaError> {
        if let Some(handle) = opt_str(params, "appHandle") {
            let grant = self.bindings.get(&handle).ok_or_else(|| {
                CuaError::new(
                    CuaErrorCode::StaleApp,
                    format!("Unknown appHandle `{handle}`; pass `app` or call get_app first"),
                )
            })?;
            let app_grant = self.grants.get(&grant.identity);
            evaluate_admission(AdmissionFacts {
                perm: crate::tables::PermReq::None,
                needs_unlocked: false,
                session_locked: false,
                has_accessibility: true,
                has_screen_recording: true,
                needs_app_grant: true,
                app_grant,
                consent_mode: self.config.consent_mode,
            })?;
            self.verify_binding_alive(&handle)?;
            return Ok((handle, true));
        }

        let selector = opt_str(params, "app").ok_or_else(|| {
            CuaError::invalid("Operation requires `app` or `appHandle`")
        })?;
        let cache_key = selector.to_ascii_lowercase();
        if let Some(cached) = self.app_selector_cache.get(&cache_key).cloned() {
            if let Some(binding) = self.bindings.get(&cached) {
                let app_grant = self.grants.get(&binding.identity);
                if evaluate_admission(AdmissionFacts {
                    perm: crate::tables::PermReq::None,
                    needs_unlocked: false,
                    session_locked: false,
                    has_accessibility: true,
                    has_screen_recording: true,
                    needs_app_grant: true,
                    app_grant,
                    consent_mode: self.config.consent_mode,
                })
                .is_ok()
                    && self.verify_binding_alive(&cached).is_ok()
                {
                    return Ok((cached, true));
                }
            }
            self.app_selector_cache.remove(&cache_key);
        }

        let bound = self.op_get_app(&json!({ "selector": selector }))?;
        let handle = bound.data["appHandle"]
            .as_str()
            .ok_or_else(|| CuaError::new(CuaErrorCode::InternalError, "get_app missing appHandle"))?
            .to_string();
        self.app_selector_cache.insert(cache_key, handle.clone());
        Ok((handle, false))
    }

    fn resolve_target_window(
        &mut self,
        handle: &str,
        pid: i32,
        window_id: Option<u32>,
        window_title: Option<&str>,
        auto_activate: bool,
    ) -> Result<(Option<u32>, Option<WindowBounds>, bool), CuaError> {
        let mut activated = false;
        if auto_activate && self.backend.frontmost_pid() != Some(pid) {
            self.backend.activate_app(pid)?;
            activated = true;
            let deadline = Instant::now() + Duration::from_millis(ACTIVATE_WAIT_MS);
            while self.backend.frontmost_pid() != Some(pid) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(ACTIVATE_POLL_MS));
            }
        }
        if let Some(wid) = window_id {
            let bounds = match self.backend.owned_window(pid, wid) {
                Ok(win) => {
                    if let Some(binding) = self.bindings.get_mut(handle) {
                        binding.observed_windows.insert(wid, win.bounds);
                    }
                    Some(win.bounds)
                }
                Err(_) => None,
            };
            return Ok((Some(wid), bounds, activated));
        }

        let wins = self.backend.list_windows(pid, false)?;
        let candidates: Vec<&WindowInfo> = if let Some(sub) = window_title {
            let needle = sub.to_ascii_lowercase();
            let mut matched: Vec<&WindowInfo> = wins
                .iter()
                .filter(|w| {
                    w.on_screen
                        && w.title
                            .as_deref()
                            .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                })
                .collect();
            for w in &wins {
                if !w.on_screen
                    && w.title
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                {
                    matched.push(w);
                }
            }
            if matched.is_empty() {
                return Err(CuaError::new(
                    CuaErrorCode::WindowUnavailable,
                    format!("No window title matched `{sub}`"),
                ));
            }
            matched
        } else {
            let mut ordered: Vec<&WindowInfo> = wins
                .iter()
                .filter(|w| w.on_screen && w.layer == 0)
                .collect();
            for w in &wins {
                if w.on_screen && w.layer != 0 {
                    ordered.push(w);
                }
            }
            for w in &wins {
                if !w.on_screen {
                    ordered.push(w);
                }
            }
            ordered
        };

        // Pick the first CGWindow backed by an actual AXWindow; fall back to app-level walk (`None`)
        // instead of passing an unmapped CGWindow backdrop/helper ID into `ax_tree`.
        let ax_backed = candidates.iter().copied().find(|w| {
            matches!(self.backend.ax_window_bounds(pid, w.window_id, &self.config), Ok(Some(_)))
        });
        let Some(picked) = ax_backed else {
            return Ok((None, None, activated));
        };
        if let Some(binding) = self.bindings.get_mut(handle) {
            binding.observed_windows.insert(picked.window_id, picked.bounds);
        }
        Ok((Some(picked.window_id), Some(picked.bounds), activated))
    }

    fn effective_system_input(&self, pid: i32, explicit: Option<bool>) -> bool {
        explicit.unwrap_or_else(|| self.backend.frontmost_pid() == Some(pid))
    }

    fn click_clear_and_input(
        &self,
        handle: &str,
        pid: i32,
        element_id: &str,
        val_str: &str,
        clear_before_input: bool,
        use_paste: bool,
        use_sys: bool,
    ) -> Result<(), CuaError> {
        self.op_click(
            handle,
            &json!({ "elementId": element_id, "useSystemInput": use_sys }),
        )?;
        thread::sleep(Duration::from_millis(100));
        if clear_before_input {
            self.op_press_key(
                handle,
                &json!({ "key": "a", "modifiers": ["cmd"], "useSystemInput": use_sys }),
            )?;
            thread::sleep(Duration::from_millis(30));
            self.op_press_key(
                handle,
                &json!({ "key": "Backspace", "useSystemInput": use_sys }),
            )?;
            thread::sleep(Duration::from_millis(30));
        }
        if use_paste {
            self.backend.paste_text(pid, val_str, &self.config)?;
        } else {
            self.backend.type_text(pid, val_str, use_sys)?;
        }
        Ok(())
    }

    fn press_submit_key_delayed(
        &self,
        handle: &str,
        key: &str,
        delay_ms: u64,
        use_sys: bool,
    ) -> Result<(), CuaError> {
        if delay_ms > 0 {
            thread::sleep(Duration::from_millis(delay_ms.min(MAX_SETTLE_MS)));
        }
        self.op_press_key(handle, &json!({ "key": key, "useSystemInput": use_sys }))?;
        Ok(())
    }

    fn execute_smart_action(
        &self,
        handle: &str,
        pid: i32,
        window_id: Option<u32>,
        target: &CandidateIr,
        op_name: Option<&str>,
        text: Option<&str>,
        explicit_act_mode: Option<&str>,
        exec_opts: &ActionExecOptions,
    ) -> Result<SmartActionOutcome, CuaError> {
        let use_sys = self.effective_system_input(pid, exec_opts.use_system_input);
        if explicit_act_mode == Some("read") || (explicit_act_mode.is_none() && op_name == Some("read")) {
            return Ok(SmartActionOutcome {
                read_val: target.label.clone(),
                used_ax_invoke: false,
                used_ax_set_value: false,
                submit_deferred: false,
            });
        }
        if let Some(eid) = target.element_id.as_deref() {
            if explicit_act_mode == Some("set_value") || text.is_some() {
                let val_str = text.ok_or_else(|| {
                    CuaError::invalid("set_value/type requires `text`")
                })?;
                let effective_mode = if explicit_act_mode == Some("set_value") && exec_opts.input_mode == "auto" {
                    "set_value"
                } else {
                    exec_opts.input_mode.as_str()
                };
                let mut used_ax_set_value = false;
                let mut submit_deferred = false;
                match effective_mode {
                    "set_value" => {
                        self.backend.ax_set_value(handle, eid, &Value::String(val_str.to_string()))?;
                        used_ax_set_value = true;
                        if let Some(ref sk) = exec_opts.submit_key {
                            self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                        }
                    }
                    "paste" => {
                        self.click_clear_and_input(
                            handle,
                            pid,
                            eid,
                            val_str,
                            exec_opts.clear_before_input,
                            true,
                            use_sys,
                        )?;
                        if let Some(ref sk) = exec_opts.submit_key {
                            self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                        }
                    }
                    "type" => {
                        self.click_clear_and_input(
                            handle,
                            pid,
                            eid,
                            val_str,
                            exec_opts.clear_before_input,
                            false,
                            use_sys,
                        )?;
                        if let Some(ref sk) = exec_opts.submit_key {
                            self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                        }
                    }
                    _ => {
                        if exec_opts.use_paste_fallback {
                            self.click_clear_and_input(
                                handle,
                                pid,
                                eid,
                                val_str,
                                exec_opts.clear_before_input,
                                true,
                                use_sys,
                            )?;
                            if let Some(ref sk) = exec_opts.submit_key {
                                self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                            }
                        } else if self
                            .backend
                            .ax_set_value(handle, eid, &Value::String(val_str.to_string()))
                            .is_ok()
                        {
                            used_ax_set_value = true;
                            submit_deferred = exec_opts.submit_key.is_some();
                        } else {
                            self.click_clear_and_input(
                                handle,
                                pid,
                                eid,
                                val_str,
                                exec_opts.clear_before_input,
                                true,
                                use_sys,
                            )?;
                            if let Some(ref sk) = exec_opts.submit_key {
                                self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                            }
                        }
                    }
                }
                return Ok(SmartActionOutcome {
                    read_val: None,
                    used_ax_invoke: false,
                    used_ax_set_value,
                    submit_deferred,
                });
            }
            if explicit_act_mode == Some("click") {
                self.op_click(handle, &json!({ "elementId": eid, "useSystemInput": use_sys }))?;
                if let Some(ref sk) = exec_opts.submit_key {
                    self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                }
                return Ok(SmartActionOutcome {
                    read_val: None,
                    used_ax_invoke: false,
                    used_ax_set_value: false,
                    submit_deferred: false,
                });
            }
            if self.backend.ax_invoke_default(handle, eid).is_ok() {
                if let Some(ref sk) = exec_opts.submit_key {
                    self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                }
                return Ok(SmartActionOutcome {
                    read_val: None,
                    used_ax_invoke: true,
                    used_ax_set_value: false,
                    submit_deferred: false,
                });
            }
            self.op_click(handle, &json!({ "elementId": eid, "useSystemInput": use_sys }))?;
            if let Some(ref sk) = exec_opts.submit_key {
                self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
            }
            return Ok(SmartActionOutcome {
                read_val: None,
                used_ax_invoke: false,
                used_ax_set_value: false,
                submit_deferred: false,
            });
        }

        let bounds = target.bounds.ok_or_else(|| {
            CuaError::new(
                CuaErrorCode::ElementUnavailable,
                "Selected OCR candidate has no bounds for click",
            )
        })?;
        if let Some(wid) = window_id {
            let win = self.resolve_verified_window(pid, wid)?;
            if !win.bounds.is_valid() {
                return Err(CuaError::new(
                    CuaErrorCode::WindowUnavailable,
                    "Window bounds invalid for OCR click",
                ));
            }
        }
        self.backend.mouse_click(
            pid,
            &ClickOptions {
                x: bounds.x + bounds.width * 0.5,
                y: bounds.y + bounds.height * 0.5,
                button: MouseButton::Left,
                click_count: 1,
                modifiers_mask: 0,
                hold_ms: 0,
                use_system_input: use_sys,
            },
        )?;
        if let Some(t) = text {
            thread::sleep(Duration::from_millis(100));
            if exec_opts.clear_before_input {
                self.op_press_key(
                    handle,
                    &json!({ "key": "a", "modifiers": ["cmd"], "useSystemInput": use_sys }),
                )?;
                thread::sleep(Duration::from_millis(30));
                self.op_press_key(
                    handle,
                    &json!({ "key": "Backspace", "useSystemInput": use_sys }),
                )?;
                thread::sleep(Duration::from_millis(30));
            }
            if exec_opts.input_mode == "paste" || exec_opts.use_paste_fallback {
                self.backend.paste_text(pid, t, &self.config)?;
            } else {
                self.backend.type_text(pid, t, use_sys)?;
            }
        }
        if let Some(ref sk) = exec_opts.submit_key {
            self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
        }
        Ok(SmartActionOutcome {
            read_val: None,
            used_ax_invoke: false,
            used_ax_set_value: false,
            submit_deferred: false,
        })
    }

    fn capture_ocr_for_window(
        &self,
        pid: i32,
        wid: u32,
        win_bounds: WindowBounds,
        params: &Value,
    ) -> Result<crate::types::OcrResult, CuaError> {
        if !self.backend.permission_flags().screen_recording {
            return Err(CuaError::new(
                CuaErrorCode::PermissionDenied,
                "Screen Recording permission is required for OCR",
            ));
        }
        let shot = self.backend.capture_window_png(
            pid,
            &CaptureOptions {
                window_id: wid,
                expected_bounds: win_bounds,
                long_edge: opt_u32(params, "longEdge").unwrap_or(self.config.screenshot_long_edge),
                max_bytes: opt_u32(params, "maxBytes").unwrap_or(self.config.screenshot_max_bytes),
                timeout_ms: self.config.screenshot_timeout_ms,
            },
        )?;
        let png_bytes = BASE64_STD.decode(&shot.data_base64).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to decode PNG for OCR: {e}"),
            )
        })?;
        self.backend.ocr_png(&png_bytes, win_bounds)
    }

    fn read_ax_and_optional_ocr(
        &mut self,
        handle: &str,
        pid: i32,
        params: &Value,
        default_wid: Option<u32>,
        default_wtitle: Option<&str>,
        default_auto_activate: bool,
        want_ocr: bool,
        explicit_ocr: bool,
    ) -> Result<(AxTreeResult, Option<crate::types::OcrResult>, Option<u32>), CuaError> {
        let wid_req = opt_u32(params, "windowId").or(default_wid);
        let wtitle_owned = opt_str(params, "windowTitle");
        let wtitle_req = wtitle_owned.as_deref().or(default_wtitle);
        let auto_activate = opt_bool(params, "autoActivate").unwrap_or(default_auto_activate);
        let (effective_wid, win_bounds, _activated) =
            self.resolve_target_window(handle, pid, wid_req, wtitle_req, auto_activate)?;
        let ax_opts = AxQueryOptions {
            window_id: effective_wid,
            max_elements: opt_usize(params, "maxElements")
                .unwrap_or(self.config.max_elements)
                .clamp(1, 50_000),
            max_depth: opt_usize(params, "maxDepth")
                .unwrap_or(self.config.max_depth)
                .clamp(1, 200),
            include_menus: opt_bool(params, "includeMenus").unwrap_or(false),
            details: true,
        };
        let tree = self.backend.ax_tree(handle, pid, &ax_opts, &self.config)?;
        let target_wid = tree.window_id.or(effective_wid);
        let bounds = win_bounds.or_else(|| {
            target_wid.and_then(|w| self.backend.owned_window(pid, w).ok().map(|wi| wi.bounds))
        });
        let ocr = if want_ocr {
            if !self.backend.permission_flags().screen_recording {
                if explicit_ocr {
                    return Err(CuaError::new(
                        CuaErrorCode::PermissionDenied,
                        "Screen Recording permission is required for OCR",
                    ));
                }
                None
            } else if let (Some(w), Some(b)) = (target_wid, bounds) {
                Some(self.capture_ocr_for_window(pid, w, b, params)?)
            } else {
                None
            }
        } else {
            None
        };
        Ok((tree, ocr, target_wid))
    }

    fn match_ax_nodes<'a>(
        tree: &'a AxTreeResult,
        identifier_filter: Option<&str>,
        role_filter: Option<&str>,
        exclude_roles: &[String],
        min_height: Option<f64>,
        title_contains: Option<&str>,
        match_any: &[String],
        exact_match: bool,
    ) -> Vec<&'a crate::types::AxNode> {
        let mut matches: Vec<&crate::types::AxNode> = tree
            .nodes
            .iter()
            .filter(|n| {
                if let Some(id) = identifier_filter {
                    if n.identifier.as_deref() != Some(id) {
                        return false;
                    }
                }
                if let Some(r) = role_filter {
                    if n.role != r {
                        return false;
                    }
                }
                if !exclude_roles.is_empty() && exclude_roles.iter().any(|er| er == &n.role) {
                    return false;
                }
                if let Some(min_h) = min_height {
                    let ok_h = n
                        .bounds
                        .is_some_and(|b| b.is_valid() && b.height >= min_h);
                    if !ok_h {
                        return false;
                    }
                }
                let raw_fields = [
                    n.title.as_deref().unwrap_or("").trim(),
                    n.value.as_deref().unwrap_or("").trim(),
                    n.description.as_deref().unwrap_or("").trim(),
                    n.placeholder.as_deref().unwrap_or("").trim(),
                ];
                let lower_fields: Vec<String> =
                    raw_fields.iter().map(|s| s.to_lowercase()).collect();
                let combined_lower = [
                    lower_fields[0].as_str(),
                    lower_fields[1].as_str(),
                    lower_fields[2].as_str(),
                    lower_fields[3].as_str(),
                    &n.identifier.as_deref().unwrap_or("").to_lowercase(),
                ]
                .join(" ");
                if let Some(sub) = title_contains {
                    let hit = if exact_match {
                        lower_fields.iter().any(|f| !f.is_empty() && f == sub)
                    } else {
                        lower_fields.iter().any(|f| f.contains(sub))
                    };
                    if !hit {
                        return false;
                    }
                }
                if !match_any.is_empty() {
                    let hit = if exact_match {
                        match_any
                            .iter()
                            .any(|m| lower_fields.iter().any(|f| !f.is_empty() && f == m))
                    } else {
                        match_any.iter().any(|m| combined_lower.contains(m.as_str()))
                    };
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .collect();

        matches.sort_by_key(|n| {
            let disabled = n.enabled == Some(false);
            let missing_bounds = !n.bounds.is_some_and(|b| b.is_valid());
            (disabled, missing_bounds)
        });
        matches
    }

    fn check_popup_delta(
        &self,
        handle: &str,
        pid: i32,
        action_wid: Option<u32>,
        after_opts: &AxQueryOptions,
        before_tree: &AxTreeResult,
    ) -> AxStateDelta {
        thread::sleep(Duration::from_millis(80));
        let still_open = action_wid.is_some_and(|w| {
            self.backend
                .owned_window(pid, w)
                .is_ok_and(|wi| wi.on_screen)
        });
        let dismissed = AxStateDelta {
            value_changed: false,
            focus_changed: true,
            added_count: 0,
            removed_count: 1,
            progressed: true,
            no_effect: false,
            summary: "popup_dismissed".to_string(),
        };
        if !still_open {
            return dismissed;
        }
        match self.backend.ax_tree(handle, pid, after_opts, &self.config) {
            Ok(after_tree) if after_tree.nodes.is_empty() => dismissed,
            Ok(after_tree) => diff_ax_trees(before_tree, &after_tree),
            Err(_) => dismissed,
        }
    }

    fn run_select_target_step(
        &mut self,
        handle: &str,
        step_params: &Value,
        default_window_id: Option<u32>,
        default_window_title: Option<&str>,
    ) -> Result<Value, CuaError> {
        let pid = self.binding_pid(handle)?;
        let identifier_filter = opt_str(step_params, "identifier");
        let role_filter = opt_str(step_params, "role");
        let exclude_roles = opt_str_vec(step_params, "excludeRoles");
        let min_height = step_params
            .get("minHeight")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let exact_match = opt_bool(step_params, "exactMatch").unwrap_or(false);
        let search_popup_windows = opt_bool(step_params, "searchPopupWindows").unwrap_or(false);
        let title_contains = opt_str(step_params, "titleContains").map(|s| s.to_lowercase());
        let match_any: Vec<String> = opt_str_vec(step_params, "matchAny")
            .into_iter()
            .map(|s| s.to_lowercase())
            .collect();
        if identifier_filter.is_none()
            && role_filter.is_none()
            && title_contains.is_none()
            && match_any.is_empty()
        {
            return Err(CuaError::invalid(
                "select_target requires at least one of identifier, role, titleContains, or matchAny",
            ));
        }

        let text = step_params
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let explicit_mode = opt_str(step_params, "actMode");
        let exec_opts = ActionExecOptions::from_params(step_params)?;
        let settle_ms = opt_u64(step_params, "settleMs")
            .unwrap_or(0)
            .min(MAX_SETTLE_MS);
        let pick_idx = opt_usize(step_params, "index").unwrap_or(0);
        let max_elements = opt_usize(step_params, "maxElements")
            .unwrap_or(self.config.max_elements)
            .clamp(1, 50_000);
        let max_depth = opt_usize(step_params, "maxDepth")
            .unwrap_or(self.config.max_depth)
            .clamp(1, 200);
        let include_menus = opt_bool(step_params, "includeMenus").unwrap_or(false);

        let mut matched_popup_wid: Option<u32> = None;
        let mut selected: Option<(AxTreeResult, Option<u32>, usize)> = None;

        if search_popup_windows {
            if let Ok(wins) = self.backend.list_windows(pid, true) {
                let mut popups: Vec<WindowInfo> = wins
                    .into_iter()
                    .filter(|w| w.on_screen && w.layer > 0)
                    .collect();
                popups.sort_by(|a, b| {
                    let aa = a.bounds.width * a.bounds.height;
                    let ba = b.bounds.width * b.bounds.height;
                    b.layer.cmp(&a.layer).then_with(|| ba.total_cmp(&aa))
                });
                for pw in popups {
                    if let Ok(Some(_)) = self.backend.ax_window_bounds(pid, pw.window_id, &self.config) {
                        let p_opts = AxQueryOptions {
                            window_id: Some(pw.window_id),
                            max_elements,
                            max_depth,
                            include_menus,
                            details: true,
                        };
                        if let Ok(ptree) = self.backend.ax_tree(handle, pid, &p_opts, &self.config) {
                            let hits = Self::match_ax_nodes(
                                &ptree,
                                identifier_filter.as_deref(),
                                role_filter.as_deref(),
                                &exclude_roles,
                                min_height,
                                title_contains.as_deref(),
                                &match_any,
                                exact_match,
                            );
                            let hit_count = hits.len();
                            if pick_idx < hit_count {
                                if let Some(binding) = self.bindings.get_mut(handle) {
                                    binding.observed_windows.insert(pw.window_id, pw.bounds);
                                }
                                matched_popup_wid = Some(pw.window_id);
                                selected = Some((ptree, Some(pw.window_id), hit_count));
                                break;
                            }
                        }
                    }
                }
            }
        }

        let (before_tree, action_wid, _match_count) = match selected {
            Some(found) => found,
            None => {
                let (tree, _ocr, target_wid) = self.read_ax_and_optional_ocr(
                    handle,
                    pid,
                    step_params,
                    default_window_id,
                    default_window_title,
                    true,
                    false,
                    false,
                )?;
                let hits = Self::match_ax_nodes(
                    &tree,
                    identifier_filter.as_deref(),
                    role_filter.as_deref(),
                    &exclude_roles,
                    min_height,
                    title_contains.as_deref(),
                    &match_any,
                    exact_match,
                );
                if hits.is_empty() {
                    return Err(CuaError::new(
                        CuaErrorCode::ElementUnavailable,
                        format!(
                            "select_target matched no AX element (identifier={identifier_filter:?}, role={role_filter:?}, excludeRoles={exclude_roles:?}, minHeight={min_height:?}, titleContains={title_contains:?}, matchAny={match_any:?}, exactMatch={exact_match}, searchPopupWindows={search_popup_windows})"
                        ),
                    ));
                }
                if pick_idx >= hits.len() {
                    return Err(CuaError::new(
                        CuaErrorCode::ElementUnavailable,
                        format!(
                            "select_target index {pick_idx} out of range (matches={})",
                            hits.len()
                        ),
                    ));
                }
                let count = hits.len();
                (tree, target_wid, count)
            }
        };

        let hits = Self::match_ax_nodes(
            &before_tree,
            identifier_filter.as_deref(),
            role_filter.as_deref(),
            &exclude_roles,
            min_height,
            title_contains.as_deref(),
            &match_any,
            exact_match,
        );
        let picked = hits.get(pick_idx).copied().ok_or_else(|| {
            CuaError::new(
                CuaErrorCode::ElementUnavailable,
                format!("select_target index {pick_idx} out of range"),
            )
        })?;
        let cand = CandidateIr {
            cand_id: "select_target_0".to_string(),
            source: "ax".to_string(),
            element_id: Some(picked.element_id.clone()),
            role: Some(picked.role.clone()),
            label: picked.title.clone().or_else(|| picked.value.clone()),
            bounds: picked.bounds,
            features: [0.0; crate::candidate_ir::FEATURE_DIM],
            legal: true,
        };

        let is_popup = matched_popup_wid.is_some();
        let effective_mode = if is_popup && text.is_none() && explicit_mode.is_none() {
            Some("click")
        } else {
            explicit_mode.as_deref()
        };
        let use_sys = self.effective_system_input(pid, exec_opts.use_system_input);
        let outcome = self.execute_smart_action(
            handle,
            pid,
            action_wid,
            &cand,
            None,
            text.as_deref(),
            effective_mode,
            &exec_opts,
        )?;

        let after_opts = AxQueryOptions {
            window_id: action_wid,
            max_elements,
            max_depth,
            include_menus,
            details: true,
        };
        let mut paste_fallback_used = false;
        let delta = if is_popup {
            self.check_popup_delta(handle, pid, action_wid, &after_opts, &before_tree)
        } else {
            let mut after_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
            let mut d = diff_ax_trees(&before_tree, &after_tree);
            if outcome.used_ax_set_value
                && d.no_effect
                && exec_opts.input_mode == "auto"
                && text.is_some()
            {
                if let (Some(val_str), Some(eid)) = (text.as_deref(), cand.element_id.as_deref()) {
                    paste_fallback_used = true;
                    self.click_clear_and_input(
                        handle,
                        pid,
                        eid,
                        val_str,
                        exec_opts.clear_before_input,
                        true,
                        use_sys,
                    )?;
                    if let Some(ref sk) = exec_opts.submit_key {
                        self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                    }
                    after_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
                    d = diff_ax_trees(&before_tree, &after_tree);
                }
            } else if outcome.submit_deferred {
                if let Some(ref sk) = exec_opts.submit_key {
                    self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                    after_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
                    d = diff_ax_trees(&before_tree, &after_tree);
                }
            }
            d
        };
        if settle_ms > 0 {
            thread::sleep(Duration::from_millis(settle_ms));
        }

        // Preserve main windowId when clicking inside a transient popup window so subsequent steps stay on main chat window.
        let reported_wid = if is_popup { default_window_id } else { action_wid };
        Ok(json!({
            "status": "ok",
            "kind": "select_target",
            "appHandle": handle,
            "windowId": reported_wid,
            "matchedPopupWindowId": matched_popup_wid,
            "elementId": picked.element_id,
            "role": picked.role,
            "identifier": picked.identifier,
            "title": picked.title,
            "pasteFallbackUsed": paste_fallback_used,
            "afterDelta": delta,
            "callsReplaced": if is_popup { 3 } else { 2 },
        }))
    }

    fn run_guard_text_step(
        &mut self,
        handle: &str,
        step_params: &Value,
        default_window_id: Option<u32>,
        default_window_title: Option<&str>,
    ) -> Result<Value, CuaError> {
        let must_match_any = opt_str_vec(step_params, "mustMatchAny");
        if must_match_any.is_empty() {
            return Err(CuaError::invalid(
                "guard_text requires a non-empty `mustMatchAny` string array",
            ));
        }
        let match_mode = opt_str(step_params, "matchMode")
            .unwrap_or_else(|| "exact".to_string())
            .to_ascii_lowercase();
        if !matches!(match_mode.as_str(), "exact" | "contains") {
            return Err(CuaError::invalid(format!(
                "Invalid guard_text matchMode `{match_mode}`; expected exact or contains"
            )));
        }
        let preferred_id = opt_str(step_params, "identifier");
        let explicit_ocr = step_params.get("includeOcrFallback").and_then(Value::as_bool);
        let want_ocr = explicit_ocr.unwrap_or(true);
        let pid = self.binding_pid(handle)?;

        let (tree, _ax_ocr, target_wid) = self.read_ax_and_optional_ocr(
            handle,
            pid,
            step_params,
            default_window_id,
            default_window_title,
            false,
            false,
            false,
        )?;

        let mut observed = extract_active_chat_header(&tree, None, preferred_id.as_deref(), None);
        let mut ocr_used = false;
        if observed.is_none() && want_ocr && self.backend.permission_flags().screen_recording {
            if let Some(w) = target_wid {
                if let Ok(win) = self.backend.owned_window(pid, w) {
                    let ocr = self.capture_ocr_for_window(pid, w, win.bounds, step_params)?;
                    ocr_used = true;
                    observed =
                        extract_active_chat_header(&tree, Some(&ocr), preferred_id.as_deref(), None);
                }
            }
        } else if observed.is_none() && explicit_ocr == Some(true) && !self.backend.permission_flags().screen_recording {
            return Err(CuaError::new(
                CuaErrorCode::PermissionDenied,
                "Screen Recording permission is required for guard_text OCR fallback",
            ));
        }

        let Some(ref text) = observed else {
            return Err(CuaError::new(
                CuaErrorCode::PermissionDenied,
                format!("GUARD_TEXT_MISMATCH: observed=null expected_any={must_match_any:?}"),
            ));
        };
        let trimmed = text.trim();
        let matched = if match_mode == "contains" {
            must_match_any.iter().any(|m| trimmed.contains(m.trim()))
        } else {
            must_match_any.iter().any(|m| trimmed == m.trim())
        };
        if !matched {
            return Err(CuaError::new(
                CuaErrorCode::PermissionDenied,
                format!("GUARD_TEXT_MISMATCH: observed={trimmed:?} expected_any={must_match_any:?}"),
            ));
        }
        Ok(json!({
            "status": "ok",
            "kind": "guard_text",
            "appHandle": handle,
            "windowId": target_wid,
            "matchedText": trimmed,
            "matchMode": match_mode,
            "ocrUsed": ocr_used,
            "callsReplaced": if ocr_used { 3 } else { 1 },
        }))
    }

    fn run_verify_list_contains_step(
        &mut self,
        handle: &str,
        step_params: &Value,
        default_window_id: Option<u32>,
        default_window_title: Option<&str>,
    ) -> Result<Value, CuaError> {
        let expected_text = req_str(step_params, "expectedText")?;
        let list_id = opt_str(step_params, "listIdentifier")
            .unwrap_or_else(|| "chat_message_list".to_string());
        let timeout_ms = opt_u64(step_params, "timeoutMs")
            .unwrap_or(1_500)
            .min(MAX_VERIFY_TIMEOUT_MS);
        let explicit_ocr = step_params.get("includeOcrFallback").and_then(Value::as_bool);
        let want_ocr = explicit_ocr.unwrap_or(true);
        let mention_tokens = opt_str_vec(step_params, "mentionTokens");
        let self_names = opt_str_vec(step_params, "selfNames");
        let pid = self.binding_pid(handle)?;

        let started = Instant::now();
        let deadline = started + Duration::from_millis(timeout_ms);
        let mut attempts = 0usize;
        let mut last_msg_count: usize;
        let mut last_wid: Option<u32>;

        loop {
            attempts += 1;
            let (tree, _no_ocr, target_wid) = self.read_ax_and_optional_ocr(
                handle,
                pid,
                step_params,
                default_window_id,
                default_window_title,
                false,
                false,
                false,
            )?;
            last_wid = target_wid;

            let (_contact, ax_msgs) =
                parse_chat_messages(&tree, None, Some(&list_id), &mention_tokens, &self_names);
            last_msg_count = ax_msgs.len();
            let ax_hit = ax_msgs.iter().any(|m| m.content.contains(&expected_text))
                || tree.nodes.iter().any(|n| {
                    n.value
                        .as_deref()
                        .is_some_and(|v| v.contains(&expected_text))
                        || n.title
                            .as_deref()
                            .is_some_and(|t| t.contains(&expected_text))
                });
            if ax_hit {
                return Ok(json!({
                    "status": "ok",
                    "kind": "verify_list_contains",
                    "appHandle": handle,
                    "windowId": target_wid,
                    "expectedText": expected_text,
                    "matchedSource": "ax",
                    "attempts": attempts,
                    "elapsedMs": started.elapsed().as_millis() as u64,
                    "messageCount": last_msg_count,
                    "callsReplaced": attempts,
                }));
            }

            if want_ocr && self.backend.permission_flags().screen_recording {
                if let Some(w) = target_wid {
                    if let Ok(win) = self.backend.owned_window(pid, w) {
                        if let Ok(ocr) = self.capture_ocr_for_window(pid, w, win.bounds, step_params) {
                            let (_c, ocr_msgs) = parse_chat_messages(
                                &tree,
                                Some(&ocr),
                                Some(&list_id),
                                &mention_tokens,
                                &self_names,
                            );
                            last_msg_count = ocr_msgs.len();
                            let ocr_hit = ocr_msgs.iter().any(|m| m.content.contains(&expected_text))
                                || ocr.boxes.iter().any(|bx| bx.text.contains(&expected_text));
                            if ocr_hit {
                                return Ok(json!({
                                    "status": "ok",
                                    "kind": "verify_list_contains",
                                    "appHandle": handle,
                                    "windowId": target_wid,
                                    "expectedText": expected_text,
                                    "matchedSource": "ocr",
                                    "attempts": attempts,
                                    "elapsedMs": started.elapsed().as_millis() as u64,
                                    "messageCount": last_msg_count,
                                    "callsReplaced": attempts * 2,
                                }));
                            }
                        }
                    }
                }
            }

            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(VERIFY_POLL_INTERVAL_MS));
        }

        Ok(json!({
            "status": "no_effect",
            "kind": "verify_list_contains",
            "reason": "expected_text_not_found",
            "appHandle": handle,
            "windowId": last_wid,
            "expectedText": expected_text,
            "attempts": attempts,
            "elapsedMs": started.elapsed().as_millis() as u64,
            "messageCount": last_msg_count,
            "callsReplaced": attempts,
        }))
    }

    fn op_read_chat_messages(&mut self, params: &Value) -> Result<OpOutput, CuaError> {
        let (handle, _reused) = self.resolve_or_bind_app(params)?;
        let pid = self.binding_pid(&handle)?;
        let list_id = opt_str(params, "listIdentifier");
        let explicit_ocr = params.get("includeOcr").and_then(Value::as_bool);
        let want_ocr = explicit_ocr.unwrap_or(true);
        let mention_tokens = opt_str_vec(params, "mentionTokens");
        let self_names = opt_str_vec(params, "selfNames");
        let limit = opt_usize(params, "limit").unwrap_or(30).clamp(1, 500);

        let (tree, ocr, _wid) = self.read_ax_and_optional_ocr(
            &handle,
            pid,
            params,
            None,
            None,
            false,
            want_ocr,
            explicit_ocr == Some(true),
        )?;
        let (contact, mut messages) = parse_chat_messages(
            &tree,
            ocr.as_ref(),
            list_id.as_deref(),
            &mention_tokens,
            &self_names,
        );
        if messages.len() > limit {
            let start = messages.len() - limit;
            messages = messages.split_off(start);
        }
        let mentions: Vec<ChatMessage> =
            messages.iter().filter(|m| m.is_mention).cloned().collect();
        Ok(OpOutput::json(json!({
            "contact": contact,
            "messageCount": messages.len(),
            "messages": messages,
            "mentions": mentions,
            "quality": tree.quality,
        })))
    }

    fn op_detect_mentions(&mut self, params: &Value) -> Result<OpOutput, CuaError> {
        let (handle, _reused) = self.resolve_or_bind_app(params)?;
        let pid = self.binding_pid(&handle)?;
        let scope = opt_str(params, "scope")
            .unwrap_or_else(|| "both".to_string())
            .to_ascii_lowercase();
        if !matches!(scope.as_str(), "sessions" | "current_chat" | "both") {
            return Err(CuaError::invalid(format!(
                "Invalid detect_mentions scope `{scope}`; expected sessions, current_chat, or both"
            )));
        }
        let session_list_id = opt_str(params, "sessionListIdentifier");
        let message_list_id = opt_str(params, "messageListIdentifier");
        let explicit_ocr = params.get("includeOcr").and_then(Value::as_bool);
        let check_chat = scope == "current_chat" || scope == "both";
        let check_sessions = scope == "sessions" || scope == "both";
        let want_ocr = check_chat && explicit_ocr.unwrap_or(true);
        let mention_tokens = opt_str_vec(params, "mentionTokens");
        let self_names = opt_str_vec(params, "selfNames");

        let (tree, ocr, _wid) = self.read_ax_and_optional_ocr(
            &handle,
            pid,
            params,
            None,
            None,
            false,
            want_ocr,
            check_chat && explicit_ocr == Some(true),
        )?;

        let session_mentions = if check_sessions {
            parse_session_mentions(&tree, session_list_id.as_deref(), &mention_tokens)
        } else {
            Vec::new()
        };
        let (contact, chat_mentions) = if check_chat {
            let (c, msgs) = parse_chat_messages(
                &tree,
                ocr.as_ref(),
                message_list_id.as_deref(),
                &mention_tokens,
                &self_names,
            );
            let only_mentions: Vec<ChatMessage> =
                msgs.into_iter().filter(|m| m.is_mention).collect();
            (c, only_mentions)
        } else {
            (extract_active_chat_header(&tree, None, None, None), Vec::new())
        };
        let total_mentions = session_mentions.len() + chat_mentions.len();

        Ok(OpOutput::json(json!({
            "contact": contact,
            "sessionMentions": session_mentions,
            "chatMentions": chat_mentions,
            "totalMentions": total_mentions,
            "quality": tree.quality,
        })))
    }

    fn run_single_goal_step(
        &mut self,
        handle: &str,
        reused_handle: bool,
        step_params: &Value,
        default_window_id: Option<u32>,
        default_window_title: Option<&str>,
    ) -> Result<Value, CuaError> {
        let pid = self.binding_pid(handle)?;
        let (goal_vec, goal_ctx, effective_op) = resolve_goal_vec(step_params)?;
        let op_name = effective_op.or_else(|| opt_str(step_params, "op"));
        let text = step_params
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let threshold = step_params
            .get("threshold")
            .and_then(Value::as_f64)
            .unwrap_or(0.70);
        if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
            return Err(CuaError::invalid("`threshold` must be a finite number in [0.0, 1.0]"));
        }
        let allow_uncalibrated_eval = opt_bool(step_params, "allowUncalibratedEval").unwrap_or(false);
        let model = opt_str(step_params, "model");
        let client = resolve_sidecar_client(step_params)?;
        let wid_req = opt_u32(step_params, "windowId").or(default_window_id);
        let wtitle_owned = opt_str(step_params, "windowTitle");
        let wtitle_req = wtitle_owned.as_deref().or(default_window_title);
        let explicit_mode = opt_str(step_params, "actMode");
        let exec_opts = ActionExecOptions::from_params(step_params)?;
        let settle_ms = opt_u64(step_params, "settleMs")
            .unwrap_or(0)
            .min(MAX_SETTLE_MS);
        let is_read = explicit_mode.as_deref() == Some("read")
            || (explicit_mode.is_none() && op_name.as_deref() == Some("read"));
        let auto_activate = opt_bool(step_params, "autoActivate").unwrap_or(!is_read);

        let (effective_wid, _win_bounds, activated) =
            self.resolve_target_window(handle, pid, wid_req, wtitle_req, auto_activate)?;

        let mut obs_params = step_params.clone();
        if let Some(obj) = obs_params.as_object_mut() {
            if let Some(wid) = effective_wid {
                obj.insert("windowId".to_string(), json!(wid));
            }
            if !obj.contains_key("includeOcrFallback") {
                obj.insert("includeOcrFallback".to_string(), Value::Bool(true));
            }
            if goal_ctx.is_some_and(|c| c.allow_destructive) && !obj.contains_key("allowDestructive") {
                obj.insert("allowDestructive".to_string(), Value::Bool(true));
            }
        }
        let (candidates, quality, obs_wid, before_tree, _ax_count, ocr_box_count, is_popup) =
            self.observe_ir_internal(handle, &obs_params)?;
        let action_wid = obs_wid.or(effective_wid);
        let reported_wid = if is_popup { effective_wid } else { action_wid };
        let matched_popup_wid = if is_popup { obs_wid } else { None };
        let ocr_used = ocr_box_count > 0;

        let mut calls_replaced = 2usize; // ax_tree + nn_decide
        if !reused_handle {
            calls_replaced += 1; // get_app
        }
        if activated {
            calls_replaced += 1; // activate
        }
        if wid_req.is_none() {
            calls_replaced += 1; // list_windows
        }
        if ocr_used {
            calls_replaced += 2; // screenshot + ocr
        }

        if candidates.is_empty() {
            return Ok(json!({
                "status": "abstained_needs_teacher",
                "reason": "no_candidates",
                "appHandle": handle,
                "windowId": reported_wid,
                "matchedPopupWindowId": matched_popup_wid,
                "qualityStatus": quality.status,
                "ocrUsed": ocr_used,
                "ocrBoxCount": ocr_box_count,
                "confidence": 0.0,
                "candidates": [],
                "callsReplaced": calls_replaced,
            }));
        }

        let wire_cands: Vec<WireCandidate> = candidates
            .iter()
            .map(|c| WireCandidate {
                cand_id: c.cand_id.clone(),
                features: c.features.to_vec(),
                legal: c.legal,
            })
            .collect();
        let resp = client.decide(&NnDecideRequest {
            model,
            goal_vec,
            threshold,
            allow_uncalibrated_eval,
            candidates: wire_cands,
        })?;

        let chosen = resp
            .chosen_cand_id
            .as_deref()
            .and_then(|cid| candidates.iter().find(|c| c.cand_id == cid));
        let Some(target) = chosen.filter(|_| resp.decision == "select") else {
            let compact = build_compact_candidates(&candidates, &resp.candidates, 6);
            return Ok(json!({
                "status": "abstained_needs_teacher",
                "reason": resp.reason,
                "appHandle": handle,
                "windowId": reported_wid,
                "matchedPopupWindowId": matched_popup_wid,
                "qualityStatus": quality.status,
                "ocrUsed": ocr_used,
                "ocrBoxCount": ocr_box_count,
                "confidence": resp.confidence,
                "candidates": compact,
                "callsReplaced": calls_replaced,
            }));
        };

        // Short-circuit when target AX node already holds the exact requested text and no submitKey is requested.
        if exec_opts.submit_key.is_none() {
            if let (Some(target_text), Some(eid)) = (text.as_deref(), target.element_id.as_deref()) {
                let already_matches = before_tree
                    .nodes
                    .iter()
                    .find(|n| n.element_id == eid)
                    .and_then(|n| n.value.as_deref())
                    == Some(target_text);
                if already_matches {
                    return Ok(json!({
                        "status": "noop_already_satisfied",
                        "reason": "value_already_matches",
                        "appHandle": handle,
                        "windowId": reported_wid,
                        "matchedPopupWindowId": matched_popup_wid,
                        "chosenCandId": target.cand_id,
                        "chosenElementId": target.element_id,
                        "chosenSource": target.source,
                        "chosenLabel": target.label,
                        "confidence": resp.confidence,
                        "acted": false,
                        "qualityStatus": quality.status,
                        "ocrUsed": ocr_used,
                        "ocrBoxCount": ocr_box_count,
                        "callsReplaced": calls_replaced,
                    }));
                }
            }
        }

        let safe_quality = quality.frontmost_matches
            && !quality.truncated
            && match quality.status {
                ObservationQualityStatus::Complete | ObservationQualityStatus::PartialBounds => true,
                ObservationQualityStatus::AxBlindSpot => target.bounds.is_some(),
                ObservationQualityStatus::AxTruncated | ObservationQualityStatus::WindowUnfocused => false,
            };
        if !safe_quality {
            let compact = build_compact_candidates(&candidates, &resp.candidates, 6);
            return Ok(json!({
                "status": "abstained_needs_teacher",
                "reason": "unsafe_quality",
                "appHandle": handle,
                "windowId": reported_wid,
                "matchedPopupWindowId": matched_popup_wid,
                "qualityStatus": quality.status,
                "ocrUsed": ocr_used,
                "ocrBoxCount": ocr_box_count,
                "confidence": resp.confidence,
                "candidates": compact,
                "callsReplaced": calls_replaced,
            }));
        }

        let effective_mode = if is_popup && text.is_none() && explicit_mode.is_none() {
            Some("click")
        } else {
            explicit_mode.as_deref()
        };
        let outcome = self.execute_smart_action(
            handle,
            pid,
            action_wid,
            target,
            op_name.as_deref(),
            text.as_deref(),
            effective_mode,
            &exec_opts,
        )?;

        if is_read {
            return Ok(json!({
                "status": "ok",
                "reason": "read",
                "appHandle": handle,
                "windowId": reported_wid,
                "matchedPopupWindowId": matched_popup_wid,
                "chosenCandId": target.cand_id,
                "chosenElementId": target.element_id,
                "chosenSource": target.source,
                "chosenLabel": target.label,
                "chosenBounds": target.bounds,
                "readValue": outcome.read_val,
                "confidence": resp.confidence,
                "acted": false,
                "qualityStatus": quality.status,
                "ocrUsed": ocr_used,
                "ocrBoxCount": ocr_box_count,
                "callsReplaced": calls_replaced,
            }));
        }

        calls_replaced += 2; // act + after ax_tree
        if target.source == "ocr" && text.is_some() {
            calls_replaced += 1; // OCR click + type_text
        }
        let after_opts = AxQueryOptions {
            window_id: action_wid,
            max_elements: opt_usize(step_params, "maxElements")
                .unwrap_or(self.config.max_elements)
                .clamp(1, 50_000),
            max_depth: opt_usize(step_params, "maxDepth")
                .unwrap_or(self.config.max_depth)
                .clamp(1, 200),
            include_menus: opt_bool(step_params, "includeMenus").unwrap_or(false),
            details: true,
        };
        let mut click_fallback_used = false;
        let mut paste_fallback_used = false;
        let delta = if is_popup {
            self.check_popup_delta(handle, pid, action_wid, &after_opts, &before_tree)
        } else {
            let after_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
            let mut d = diff_ax_trees(&before_tree, &after_tree);
            let use_sys = self.effective_system_input(pid, exec_opts.use_system_input);
            if d.no_effect
                && outcome.used_ax_set_value
                && exec_opts.input_mode == "auto"
                && text.is_some()
            {
                if let (Some(val_str), Some(eid)) = (text.as_deref(), target.element_id.as_deref()) {
                    paste_fallback_used = true;
                    self.click_clear_and_input(
                        handle,
                        pid,
                        eid,
                        val_str,
                        exec_opts.clear_before_input,
                        true,
                        use_sys,
                    )?;
                    if let Some(ref sk) = exec_opts.submit_key {
                        self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                    }
                    calls_replaced += 3; // click + paste + re-diff ax_tree
                    let retry_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
                    d = diff_ax_trees(&before_tree, &retry_tree);
                }
            } else if outcome.submit_deferred {
                if let Some(ref sk) = exec_opts.submit_key {
                    self.press_submit_key_delayed(handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                    calls_replaced += 2;
                    let retry_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
                    d = diff_ax_trees(&before_tree, &retry_tree);
                }
            } else if d.no_effect
                && outcome.used_ax_invoke
                && explicit_mode.is_none()
                && op_name.as_deref() == Some("click")
            {
                if let Some(eid) = target.element_id.as_deref() {
                    if self
                        .op_click(handle, &json!({ "elementId": eid, "useSystemInput": use_sys }))
                        .is_ok()
                    {
                        click_fallback_used = true;
                        calls_replaced += 2; // fallback click + re-diff ax_tree
                        let retry_tree = self.backend.ax_tree(handle, pid, &after_opts, &self.config)?;
                        d = diff_ax_trees(&before_tree, &retry_tree);
                    }
                }
            }
            d
        };
        if settle_ms > 0 {
            thread::sleep(Duration::from_millis(settle_ms));
        }
        let status = if delta.progressed { "ok" } else { "no_effect" };
        Ok(json!({
            "status": status,
            "reason": if delta.progressed { "ok" } else { "no_effect" },
            "appHandle": handle,
            "windowId": reported_wid,
            "matchedPopupWindowId": matched_popup_wid,
            "chosenCandId": target.cand_id,
            "chosenElementId": target.element_id,
            "chosenSource": target.source,
            "chosenLabel": target.label,
            "chosenBounds": target.bounds,
            "confidence": resp.confidence,
            "acted": true,
            "clickFallbackUsed": click_fallback_used,
            "pasteFallbackUsed": paste_fallback_used,
            "afterDelta": delta,
            "qualityStatus": quality.status,
            "ocrUsed": ocr_used,
            "ocrBoxCount": ocr_box_count,
            "callsReplaced": calls_replaced,
        }))
    }

    fn op_run_goal(&mut self, params: &Value) -> Result<OpOutput, CuaError> {
        let (handle, reused_handle) = self.resolve_or_bind_app(params)?;
        let default_wid = opt_u32(params, "windowId");
        let default_wtitle = opt_str(params, "windowTitle");

        if let Some(steps_val) = params.get("steps") {
            let step_arr = steps_val
                .as_array()
                .ok_or_else(|| CuaError::invalid("`steps` must be an array of goal objects"))?;
            if step_arr.is_empty() {
                return Err(CuaError::invalid("`steps` must not be empty"));
            }
            let mut results = Vec::with_capacity(step_arr.len());
            let mut total_calls_replaced = 0usize;
            let mut stopped_early = false;
            let mut final_status = "ok".to_string();
            let mut final_wid = default_wid;

            for (idx, step) in step_arr.iter().enumerate() {
                let merged = merge_step_defaults(params, step)?;
                let step_reused = if idx == 0 { reused_handle } else { true };
                let kind = opt_str(&merged, "kind")
                    .unwrap_or_else(|| "nn_goal".to_string())
                    .to_ascii_lowercase();
                let step_res = match kind.as_str() {
                    "nn_goal" => self.run_single_goal_step(
                        &handle,
                        step_reused,
                        &merged,
                        final_wid,
                        default_wtitle.as_deref(),
                    )?,
                    "select_target" => self.run_select_target_step(
                        &handle,
                        &merged,
                        final_wid,
                        default_wtitle.as_deref(),
                    )?,
                    "press_key" => {
                        let mut key_params = merged.clone();
                        if !key_params.get("useSystemInput").is_some_and(Value::is_boolean) {
                            let pid = self.binding_pid(&handle)?;
                            let use_sys = self.effective_system_input(pid, None);
                            if let Some(obj) = key_params.as_object_mut() {
                                obj.insert("useSystemInput".to_string(), Value::Bool(use_sys));
                            }
                        }
                        let key_out = self.op_press_key(&handle, &key_params)?;
                        let settle_ms = opt_u64(&merged, "settleMs")
                            .unwrap_or(0)
                            .min(MAX_SETTLE_MS);
                        if settle_ms > 0 {
                            thread::sleep(Duration::from_millis(settle_ms));
                        }
                        json!({
                            "status": "ok",
                            "kind": "press_key",
                            "appHandle": handle,
                            "windowId": final_wid,
                            "key": key_out.data["key"],
                            "callsReplaced": 1,
                        })
                    }
                    "guard_text" => self.run_guard_text_step(
                        &handle,
                        &merged,
                        final_wid,
                        default_wtitle.as_deref(),
                    )?,
                    "verify_list_contains" => self.run_verify_list_contains_step(
                        &handle,
                        &merged,
                        final_wid,
                        default_wtitle.as_deref(),
                    )?,
                    "wait" => {
                        let ms = opt_u64(&merged, "ms").unwrap_or(0).min(MAX_SETTLE_MS);
                        if ms > 0 {
                            thread::sleep(Duration::from_millis(ms));
                        }
                        json!({
                            "status": "ok",
                            "kind": "wait",
                            "appHandle": handle,
                            "windowId": final_wid,
                            "ms": ms,
                            "callsReplaced": 0,
                        })
                    }
                    other => {
                        return Err(CuaError::invalid(format!(
                            "Unknown run_goal step kind `{other}`; expected nn_goal, select_target, press_key, guard_text, verify_list_contains, or wait"
                        )));
                    }
                };
                if let Some(wid) = step_res.get("windowId").and_then(Value::as_u64) {
                    final_wid = u32::try_from(wid).ok();
                }
                let st = step_res["status"].as_str().unwrap_or("error").to_string();
                total_calls_replaced += step_res["callsReplaced"].as_u64().unwrap_or(0) as usize;
                let ok_step = st == "ok" || st == "noop_already_satisfied";
                results.push(step_res);
                if !ok_step {
                    stopped_early = idx + 1 < step_arr.len();
                    final_status = st;
                    break;
                }
            }
            return Ok(OpOutput::json(json!({
                "status": final_status,
                "stoppedEarly": stopped_early,
                "appHandle": handle,
                "windowId": final_wid,
                "completedSteps": results.len(),
                "totalSteps": step_arr.len(),
                "totalCallsReplaced": total_calls_replaced,
                "steps": results,
            })));
        }

        let single = self.run_single_goal_step(
            &handle,
            reused_handle,
            params,
            default_wid,
            default_wtitle.as_deref(),
        )?;
        Ok(OpOutput::json(single))
    }

    fn op_teach_and_act(&mut self, params: &Value) -> Result<OpOutput, CuaError> {
        let (handle, _reused) = self.resolve_or_bind_app(params)?;
        let pid = self.binding_pid(&handle)?;
        let (goal_vec, goal_ctx, effective_op) = resolve_goal_vec(params)?;
        let source_family = req_str(params, "sourceFamily")?;
        let split_bucket = req_str(params, "splitBucket")?;
        if !matches!(split_bucket.as_str(), "train" | "dev" | "verification") {
            return Err(CuaError::invalid(
                "`splitBucket` must be train, dev, or verification",
            ));
        }
        let is_anchor = opt_bool(params, "isAnchor").unwrap_or(false);
        let allow_no_effect = opt_bool(params, "allowNoEffect").unwrap_or(false);
        let model = opt_str(params, "model");
        let gold_cand_id = opt_str(params, "goldCandId");
        let gold_element_id = opt_str(params, "goldElementId");
        if gold_cand_id.is_none() && gold_element_id.is_none() {
            return Err(CuaError::invalid(
                "teach_and_act requires `goldCandId` or `goldElementId`",
            ));
        }
        let op_name = effective_op.or_else(|| opt_str(params, "op"));
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let explicit_mode = opt_str(params, "actMode");
        let client = resolve_sidecar_client(params)?;
        let wid_req = opt_u32(params, "windowId");
        let wtitle_owned = opt_str(params, "windowTitle");
        let is_read = explicit_mode.as_deref() == Some("read")
            || (explicit_mode.is_none() && op_name.as_deref() == Some("read"));
        let auto_activate = opt_bool(params, "autoActivate").unwrap_or(!is_read);
        let (effective_wid, _win_bounds, _activated) =
            self.resolve_target_window(&handle, pid, wid_req, wtitle_owned.as_deref(), auto_activate)?;

        let mut obs_params = params.clone();
        if let Some(obj) = obs_params.as_object_mut() {
            if let Some(wid) = effective_wid {
                obj.insert("windowId".to_string(), json!(wid));
            }
            if !obj.contains_key("includeOcrFallback") {
                obj.insert("includeOcrFallback".to_string(), Value::Bool(true));
            }
            if goal_ctx.is_some_and(|c| c.allow_destructive) && !obj.contains_key("allowDestructive") {
                obj.insert("allowDestructive".to_string(), Value::Bool(true));
            }
        }
        let (observed_cands, _quality, obs_wid, before_tree, _ax_count, _ocr_count, is_popup) =
            self.observe_ir_internal(&handle, &obs_params)?;
        let action_wid = obs_wid.or(effective_wid);
        let reported_wid = if is_popup { effective_wid } else { action_wid };
        let candidates = if let Some(raw_cands) = params.get("candidates") {
            serde_json::from_value(raw_cands.clone())
                .map_err(|e| CuaError::invalid(format!("Invalid `candidates`: {e}")))?
        } else {
            observed_cands
        };
        let gold_idx = candidates
            .iter()
            .position(|c| {
                gold_cand_id.as_deref() == Some(c.cand_id.as_str())
                    || (gold_element_id.is_some()
                        && c.element_id.as_deref() == gold_element_id.as_deref())
            })
            .ok_or_else(|| {
                CuaError::invalid("Neither `goldCandId` nor `goldElementId` matched any candidate")
            })?;
        let target = &candidates[gold_idx];
        let exec_opts = ActionExecOptions::from_params(params)?;
        let effective_mode = if is_popup && text.is_none() && explicit_mode.is_none() {
            Some("click")
        } else {
            explicit_mode.as_deref()
        };
        let outcome = self.execute_smart_action(
            &handle,
            pid,
            action_wid,
            target,
            op_name.as_deref(),
            text.as_deref(),
            effective_mode,
            &exec_opts,
        )?;
        drop(outcome.read_val);

        let after_opts = AxQueryOptions {
            window_id: action_wid,
            max_elements: opt_usize(params, "maxElements")
                .unwrap_or(self.config.max_elements)
                .clamp(1, 50_000),
            max_depth: opt_usize(params, "maxDepth")
                .unwrap_or(self.config.max_depth)
                .clamp(1, 200),
            include_menus: opt_bool(params, "includeMenus").unwrap_or(false),
            details: true,
        };
        let mut click_fallback_used = false;
        let delta = if is_popup {
            self.check_popup_delta(&handle, pid, action_wid, &after_opts, &before_tree)
        } else {
            let after_tree = self.backend.ax_tree(&handle, pid, &after_opts, &self.config)?;
            let mut d = diff_ax_trees(&before_tree, &after_tree);
            let use_sys = self.effective_system_input(pid, exec_opts.use_system_input);
            if d.no_effect
                && outcome.used_ax_invoke
                && explicit_mode.is_none()
                && op_name.as_deref() == Some("click")
            {
                if let Some(eid) = target.element_id.as_deref() {
                    if self
                        .op_click(&handle, &json!({ "elementId": eid, "useSystemInput": use_sys }))
                        .is_ok()
                    {
                        click_fallback_used = true;
                        let retry_tree = self.backend.ax_tree(&handle, pid, &after_opts, &self.config)?;
                        d = diff_ax_trees(&before_tree, &retry_tree);
                    }
                }
            } else if outcome.submit_deferred {
                if let Some(ref sk) = exec_opts.submit_key {
                    self.press_submit_key_delayed(&handle, sk, exec_opts.submit_delay_ms, use_sys)?;
                    let retry_tree = self.backend.ax_tree(&handle, pid, &after_opts, &self.config)?;
                    d = diff_ax_trees(&before_tree, &retry_tree);
                }
            }
            d
        };

        let should_record = delta.progressed || allow_no_effect;
        let (sample_recorded, decision_id, competitive) = if should_record {
            let base_anchor = opt_str(params, "evidenceAnchor").unwrap_or_default();
            let evidence_anchor = if base_anchor.is_empty() {
                format!("delta:{}", delta.summary)
            } else {
                format!("{base_anchor}|delta:{}", delta.summary)
            };
            let wire_cands: Vec<WireCandidate> = candidates
                .iter()
                .map(|c| WireCandidate {
                    cand_id: c.cand_id.clone(),
                    features: c.features.to_vec(),
                    legal: c.legal,
                })
                .collect();
            let resp = client.sample(&NnSampleRequest {
                model,
                source_family,
                split_bucket,
                is_anchor,
                goal_vec,
                candidates: wire_cands,
                gold_idx,
                evidence_anchor,
            })?;
            (true, Some(resp.decision_id), Some(resp.competitive))
        } else {
            (false, None, None)
        };

        Ok(OpOutput::json(json!({
            "status": if delta.progressed { "ok" } else { "no_effect" },
            "appHandle": handle,
            "windowId": reported_wid,
            "goldCandId": target.cand_id,
            "clickFallbackUsed": click_fallback_used,
            "delta": delta,
            "sampleRecorded": sample_recorded,
            "decisionId": decision_id,
            "competitive": competitive,
        })))
    }
}

impl<B: PlatformBackend> Drop for CuaEngine<B> {
    fn drop(&mut self) {
        let released = self.release_all_held();
        if released > 0 {
            eprintln!("ha-cua: released {released} held input(s) on shutdown");
        }
        let handles: Vec<String> = self.bindings.keys().cloned().collect();
        for h in handles {
            self.backend.clear_ax_snapshot(&h);
        }
    }
}

fn ser_err(err: serde_json::Error) -> CuaError {
    CuaError::new(CuaErrorCode::InternalError, format!("JSON error: {err}"))
}

fn req_handle(opt: Option<String>) -> Result<String, CuaError> {
    opt.ok_or_else(|| CuaError::invalid("Missing required `appHandle`"))
}

fn opt_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn req_str(params: &Value, key: &str) -> Result<String, CuaError> {
    opt_str(params, key).ok_or_else(|| CuaError::invalid(format!("Missing non-empty string `{key}`")))
}

fn req_str_allow_ws(params: &Value, key: &str) -> Result<String, CuaError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| CuaError::invalid(format!("Missing string `{key}`")))
}

fn opt_bool(params: &Value, key: &str) -> Option<bool> {
    params.get(key).and_then(Value::as_bool)
}

fn opt_u64(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

fn opt_u32(params: &Value, key: &str) -> Option<u32> {
    opt_u64(params, key).and_then(|v| u32::try_from(v).ok())
}

fn req_u32(params: &Value, key: &str) -> Result<u32, CuaError> {
    opt_u32(params, key).ok_or_else(|| CuaError::invalid(format!("Missing unsigned integer `{key}`")))
}

fn opt_i32(params: &Value, key: &str) -> Option<i32> {
    params.get(key).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok())
}

fn opt_usize(params: &Value, key: &str) -> Option<usize> {
    opt_u64(params, key).and_then(|v| usize::try_from(v).ok())
}

fn req_f64(params: &Value, key: &str) -> Result<f64, CuaError> {
    params
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| CuaError::invalid(format!("Missing finite number `{key}`")))
}

fn parse_button(raw: Option<&str>) -> Result<MouseButton, CuaError> {
    match raw.unwrap_or("left").to_ascii_lowercase().as_str() {
        "left" => Ok(MouseButton::Left),
        "right" => Ok(MouseButton::Right),
        "middle" => Ok(MouseButton::Middle),
        other => Err(CuaError::invalid(format!(
            "Invalid mouse button `{other}`; expected left, right, or middle"
        ))),
    }
}

fn parse_state_down(raw: &str) -> Result<bool, CuaError> {
    match raw.to_ascii_lowercase().as_str() {
        "down" => Ok(true),
        "up" => Ok(false),
        other => Err(CuaError::invalid(format!(
            "Invalid input state `{other}`; expected down or up"
        ))),
    }
}

fn parse_modifiers(params: &Value) -> Result<u64, CuaError> {
    let Some(arr) = params.get("modifiers").and_then(Value::as_array) else {
        return Ok(0);
    };
    let mut mask = 0u64;
    for item in arr {
        let name = item
            .as_str()
            .ok_or_else(|| CuaError::invalid("Each modifier must be a string"))?;
        let spec = lookup_modifier(name)?;
        mask |= spec.flag_mask;
    }
    Ok(mask)
}

fn opt_str_vec(params: &Value, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn opt_str_set(params: &Value, key: &str) -> HashSet<String> {
    opt_str_vec(params, key).into_iter().collect()
}

fn req_goal_vec(params: &Value) -> Result<Vec<f64>, CuaError> {
    let arr = params
        .get("goalVec")
        .and_then(Value::as_array)
        .ok_or_else(|| CuaError::invalid("Missing required array `goalVec` (16 floats)"))?;
    if arr.len() != 16 {
        return Err(CuaError::invalid(format!(
            "`goalVec` must have exactly 16 floats, got {}",
            arr.len()
        )));
    }
    let mut out = Vec::with_capacity(16);
    for (i, item) in arr.iter().enumerate() {
        let v = item
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(|| CuaError::invalid(format!("`goalVec[{i}]` must be a finite number")))?;
        out.push(v);
    }
    Ok(out)
}

fn resolve_goal_vec(
    params: &Value,
) -> Result<(Vec<f64>, Option<GoalContext>, Option<String>), CuaError> {
    if params.get("goalVec").is_some() {
        let vec = req_goal_vec(params)?;
        return Ok((vec, None, opt_str(params, "op")));
    }
    if let Some(intent) = opt_str(params, "intent") {
        let op = match opt_str(params, "op") {
            Some(o) => o,
            None => default_op_for_intent(&intent)?.to_string(),
        };
        let ctx: GoalContext = match params.get("context") {
            Some(v) if !v.is_null() => serde_json::from_value(v.clone())
                .map_err(|e| CuaError::invalid(format!("Invalid `context`: {e}")))?,
            _ => GoalContext::default(),
        };
        let encoded = encode_goal_shorthand(&intent, &op, &ctx)?;
        return Ok((encoded.to_vec(), Some(ctx), Some(op)));
    }
    Err(CuaError::invalid(
        "Missing goal: pass either `goalVec` (16 floats) or `{ intent, op?, context? }`",
    ))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn build_compact_candidates(
    candidates: &[CandidateIr],
    scores: &[crate::nn_client::NnDecideCandidateScore],
    limit: usize,
) -> Vec<Value> {
    let mut ranked: Vec<(&CandidateIr, f64)> = candidates
        .iter()
        .filter(|c| c.legal)
        .map(|c| {
            let prob = scores
                .iter()
                .find(|s| s.cand_id == c.cand_id)
                .map(|s| s.prob)
                .unwrap_or(0.0);
            (c, prob)
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked
        .into_iter()
        .take(limit)
        .map(|(c, prob)| {
            let short_label = c
                .label
                .as_deref()
                .map(|s| s.chars().take(40).collect::<String>());
            let bounds = c.bounds.map(|b| {
                json!({
                    "x": round1(b.x),
                    "y": round1(b.y),
                    "width": round1(b.width),
                    "height": round1(b.height),
                })
            });
            json!({
                "candId": c.cand_id,
                "elementId": c.element_id,
                "source": c.source,
                "role": c.role,
                "label": short_label,
                "bounds": bounds,
                "confidence": (prob * 1000.0).round() / 1000.0,
            })
        })
        .collect()
}

fn merge_step_defaults(parent: &Value, step: &Value) -> Result<Value, CuaError> {
    let mut obj = step
        .as_object()
        .cloned()
        .ok_or_else(|| CuaError::invalid("Each entry in `steps` must be a JSON object"))?;
    for key in [
        "nnUrl",
        "sidecarUrl",
        "sidecarPort",
        "model",
        "threshold",
        "includeOcrFallback",
        "forceOcr",
        "allowUncalibratedEval",
        "windowId",
        "windowTitle",
    ] {
        if !obj.contains_key(key) {
            if let Some(v) = parent.get(key) {
                obj.insert(key.to_string(), v.clone());
            }
        }
    }
    Ok(Value::Object(obj))
}

fn resolve_sidecar_client(params: &Value) -> Result<NnLoopbackClient, CuaError> {
    if let Some(url) = opt_str(params, "nnUrl").or_else(|| opt_str(params, "sidecarUrl")) {
        return NnLoopbackClient::from_url(&url);
    }
    if let Some(port) = opt_u32(params, "sidecarPort") {
        let port_u16 = u16::try_from(port)
            .map_err(|_| CuaError::invalid("`sidecarPort` must be in 1..=65535"))?;
        return NnLoopbackClient::from_port(port_u16);
    }
    if let Ok(url) = std::env::var("HA_NN_SIDECAR_URL") {
        if !url.trim().is_empty() {
            return NnLoopbackClient::from_url(&url);
        }
    }
    if let Ok(port_str) = std::env::var("HA_NN_SIDECAR_PORT") {
        let port: u16 = port_str
            .trim()
            .parse()
            .map_err(|_| CuaError::invalid(format!("Invalid HA_NN_SIDECAR_PORT `{port_str}`")))?;
        return NnLoopbackClient::from_port(port);
    }
    NnLoopbackClient::from_port(DEFAULT_SIDECAR_PORT)
}

fn persist_screenshot_png(
    home_dir: &std::path::Path,
    wid: u32,
    output_path: Option<String>,
    data_base64: &str,
) -> Result<PathBuf, CuaError> {
    let shot_path = if let Some(custom) = output_path {
        PathBuf::from(custom)
    } else {
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        home_dir
            .join("screenshots")
            .join(format!("shot-{wid}-{epoch_ms}.png"))
    };
    if let Some(parent) = shot_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to create screenshot dir {}: {e}", parent.display()),
            )
        })?;
    }
    let png_bytes = BASE64_STD.decode(data_base64).map_err(|e| {
        CuaError::new(
            CuaErrorCode::InternalError,
            format!("Failed to decode screenshot PNG base64: {e}"),
        )
    })?;
    std::fs::write(&shot_path, png_bytes).map_err(|e| {
        CuaError::new(
            CuaErrorCode::InternalError,
            format!("Failed to write screenshot {}: {e}", shot_path.display()),
        )
    })?;
    Ok(shot_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ScreenshotPayload;

    #[test]
    fn persist_screenshot_writes_png_and_sets_screenshot_path() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let root = temp_root.join(format!(
            "ha-cua-shot-test-{}",
            std::process::id()
        ));
        if root.exists() {
            let _ = std::fs::remove_dir_all(&root);
        }
        let sample = b"\x89PNG\r\n\x1a\n";
        let b64 = BASE64_STD.encode(sample);
        let path = persist_screenshot_png(&root, 42, None, &b64).expect("persist screenshot");
        assert!(path.starts_with(root.join("screenshots")));
        assert_eq!(std::fs::read(&path).expect("read png"), sample);

        let payload = ScreenshotPayload {
            mime_type: "image/png".to_string(),
            data_base64: b64,
            pixel_width: 1,
            pixel_height: 1,
            window_id: 42,
            bounds: WindowBounds { x: 0.0, y: 0.0, width: 1.0, height: 1.0 },
            coordinate_space: "window_points".to_string(),
        };
        let out = OpOutput::screenshot_with_path(payload, Some(path.display().to_string()));
        assert_eq!(out.data["screenshotPath"].as_str(), Some(path.to_string_lossy().as_ref()));
        assert!(out.screenshot.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    use crate::platform::{CaptureOptions, ClickOptions, DragOptions, PlatformBackend};
    use crate::types::{
        AppInfo, AxNode, InstalledAppInfo, OcrResult, PermissionFlags, ProcessIdentity, WindowInfo,
    };
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    struct GoalMockState {
        trees: Vec<AxTreeResult>,
        tree_idx: usize,
        calls: Vec<String>,
        frontmost: i32,
        sample_count: usize,
        last_sample_body: Option<String>,
        fail_set_value: bool,
        ocr_reply: Option<OcrResult>,
        extra_windows: Vec<WindowInfo>,
        last_click_sys: Option<bool>,
    }

    struct GoalMockBackend(Arc<Mutex<GoalMockState>>);

    impl PlatformBackend for GoalMockBackend {
        fn platform_name(&self) -> &'static str { "macos" }
        fn permission_flags(&self) -> PermissionFlags {
            PermissionFlags { accessibility: true, screen_recording: true }
        }
        fn session_locked(&self) -> bool { false }
        fn frontmost_pid(&self) -> Option<i32> { Some(self.0.lock().expect("lock").frontmost) }
        fn list_running_apps(&self) -> Result<Vec<AppInfo>, CuaError> {
            self.0.lock().expect("lock").calls.push("list_running_apps".to_string());
            Ok(vec![AppInfo {
                pid: 99,
                name: Some("DemoApp".to_string()),
                bundle_id: Some("com.example.demo".to_string()),
                bundle_path: Some("/Applications/DemoApp.app".to_string()),
                executable_path: Some("/Applications/DemoApp.app/Contents/MacOS/DemoApp".to_string()),
                regular: true,
                frontmost: true,
            }])
        }
        fn find_installed_apps(&self, _q: &str, _m: usize) -> Result<Vec<InstalledAppInfo>, CuaError> { Ok(vec![]) }
        fn process_identity(&self, pid: i32) -> Result<(ProcessIdentity, Option<String>), CuaError> {
            Ok((ProcessIdentity { pid, started_secs: 1, started_usecs: 0 }, Some("/Applications/DemoApp.app/Contents/MacOS/DemoApp".to_string())))
        }
        fn activate_app(&self, pid: i32) -> Result<(), CuaError> {
            let mut s = self.0.lock().expect("lock");
            s.frontmost = pid;
            s.calls.push(format!("activate:{pid}"));
            Ok(())
        }
        fn unhide_app(&self, _pid: i32) -> Result<(), CuaError> { Ok(()) }
        fn launch_app(&self, _p: &str, _a: bool, _t: i32) -> Result<i32, CuaError> { Ok(99) }
        fn list_windows(&self, pid: i32, _o: bool) -> Result<Vec<WindowInfo>, CuaError> {
            let mut wins = vec![
                WindowInfo {
                    window_id: 1,
                    owner_pid: pid,
                    title: Some("Main".to_string()),
                    bounds: WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 },
                    layer: 0,
                    on_screen: true,
                },
                WindowInfo {
                    window_id: 2,
                    owner_pid: pid,
                    title: Some("Sign In Dialog".to_string()),
                    bounds: WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 },
                    layer: 0,
                    on_screen: true,
                },
            ];
            wins.extend(self.0.lock().expect("lock").extra_windows.clone());
            Ok(wins)
        }
        fn owned_window(&self, pid: i32, wid: u32) -> Result<WindowInfo, CuaError> {
            Ok(WindowInfo {
                window_id: wid,
                owner_pid: pid,
                title: Some(if wid == 2 { "Sign In Dialog" } else { "Main" }.to_string()),
                bounds: WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 },
                layer: 0,
                on_screen: true,
            })
        }
        fn show_window(&self, _pid: i32, wid: Option<u32>) -> Result<Option<u32>, CuaError> { Ok(wid) }
        fn ax_tree(&self, _h: &str, _pid: i32, _o: &AxQueryOptions, _c: &CuaConfig) -> Result<AxTreeResult, CuaError> {
            let mut s = self.0.lock().expect("lock");
            s.calls.push("ax_tree".to_string());
            let idx = s.tree_idx.min(s.trees.len().saturating_sub(1));
            s.tree_idx += 1;
            Ok(s.trees[idx].clone())
        }
        fn clear_ax_snapshot(&self, _h: &str) {}
        fn ax_element_bounds(&self, _h: &str, _e: &str) -> Result<Option<WindowBounds>, CuaError> {
            Ok(Some(WindowBounds { x: 100.0, y: 100.0, width: 200.0, height: 32.0 }))
        }
        fn ax_enclosing_window_bounds(&self, _h: &str, _p: i32, _e: &str) -> Result<(Option<u32>, Option<WindowBounds>), CuaError> {
            Ok((Some(2), Some(WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 })))
        }
        fn ax_window_bounds(&self, _p: i32, _w: u32, _c: &CuaConfig) -> Result<Option<WindowBounds>, CuaError> {
            Ok(Some(WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 }))
        }
        fn ax_list_actions(&self, _h: &str, _e: &str) -> Result<Vec<String>, CuaError> { Ok(vec!["AXPress".to_string()]) }
        fn ax_perform_action(&self, _h: &str, _e: &str, _a: &str) -> Result<(), CuaError> { Ok(()) }
        fn ax_invoke_default(&self, _h: &str, eid: &str) -> Result<String, CuaError> {
            self.0.lock().expect("lock").calls.push(format!("invoke:{eid}"));
            Ok("AXPress".to_string())
        }
        fn ax_set_value(&self, _h: &str, eid: &str, val: &Value) -> Result<(), CuaError> {
            let mut s = self.0.lock().expect("lock");
            s.calls.push(format!("set_value:{eid}:{}", val.as_str().unwrap_or("")));
            if s.fail_set_value {
                return Err(CuaError::new(
                    CuaErrorCode::ElementUnavailable,
                    "mock set_value unsupported",
                ));
            }
            Ok(())
        }
        fn ax_select_text(&self, _h: &str, _e: &str, _t: Option<&str>, _s: Option<usize>, _l: Option<usize>) -> Result<(), CuaError> { Ok(()) }
        fn mouse_move(&self, _p: i32, _x: f64, _y: f64, _s: bool) -> Result<(), CuaError> { Ok(()) }
        fn mouse_click(&self, _p: i32, opts: &ClickOptions) -> Result<(), CuaError> {
            let mut s = self.0.lock().expect("lock");
            s.last_click_sys = Some(opts.use_system_input);
            s.calls.push(format!("click:{},{}", opts.x, opts.y));
            Ok(())
        }
        fn mouse_button_event(&self, _p: i32, _b: MouseButton, _x: f64, _y: f64, _d: bool, _s: bool) -> Result<(), CuaError> { Ok(()) }
        fn mouse_scroll(&self, _p: i32, _x: f64, _y: f64, _dx: i32, _dy: i32, _s: bool) -> Result<(), CuaError> { Ok(()) }
        fn mouse_drag(&self, _p: i32, _o: &DragOptions) -> Result<(), CuaError> { Ok(()) }
        fn type_text(&self, _p: i32, _t: &str, _s: bool) -> Result<(), CuaError> { Ok(()) }
        fn key_event(&self, _p: i32, keycode: u16, mask: u64, down: bool, _s: bool) -> Result<(), CuaError> {
            if down {
                self.0
                    .lock()
                    .expect("lock")
                    .calls
                    .push(format!("key:{keycode}:{mask:#x}"));
            }
            Ok(())
        }
        fn paste_text(&self, _p: i32, text: &str, _c: &CuaConfig) -> Result<(), CuaError> {
            self.0
                .lock()
                .expect("lock")
                .calls
                .push(format!("paste:{text}"));
            Ok(())
        }
        fn capture_window_png(&self, _p: i32, opts: &CaptureOptions) -> Result<ScreenshotPayload, CuaError> {
            if self.0.lock().expect("lock").ocr_reply.is_some() {
                return Ok(ScreenshotPayload {
                    mime_type: "image/png".to_string(),
                    data_base64: BASE64_STD.encode(b"\x89PNG\r\n\x1a\n"),
                    pixel_width: 800,
                    pixel_height: 600,
                    window_id: opts.window_id,
                    bounds: opts.expected_bounds,
                    coordinate_space: "window-points".to_string(),
                });
            }
            Err(CuaError::invalid("unexpected capture"))
        }
        fn ocr_png(&self, _png: &[u8], _wb: WindowBounds) -> Result<OcrResult, CuaError> {
            let reply = self.0.lock().expect("lock").ocr_reply.clone();
            reply.ok_or_else(|| CuaError::invalid("unexpected ocr"))
        }
    }

    fn spawn_mock_sidecar(
        decide_replies: Vec<Value>,
        expected_reqs: usize,
        state: Arc<Mutex<GoalMockState>>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock sidecar");
        let addr = listener.local_addr().expect("local addr");
        let handle = thread::spawn(move || {
            let mut reply_idx = 0usize;
            for _ in 0..expected_reqs {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 { break; }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut content_len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() { break; }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; content_len];
                if content_len > 0 {
                    reader.read_exact(&mut body).expect("read body");
                }
                let resp = if path == "/v2/sample" {
                    let mut s = state.lock().expect("lock");
                    s.sample_count += 1;
                    s.last_sample_body = Some(String::from_utf8_lossy(&body).to_string());
                    json!({ "ok": true, "decision_id": s.sample_count, "competitive": true })
                } else {
                    let r = decide_replies
                        .get(reply_idx)
                        .cloned()
                        .unwrap_or_else(|| json!({ "decision": "unknown", "reason": "low_confidence", "chosen_cand_id": null, "chosen_idx": null, "calibrated": true, "temperature": 1.0, "confidence": 0.4, "candidates": [], "model_digest": "m0" }));
                    reply_idx += 1;
                    r
                };
                let body_str = resp.to_string();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_str.len(),
                    body_str
                );
                stream.write_all(http.as_bytes()).expect("write resp");
                stream.flush().expect("flush");
            }
        });
        (format!("http://{addr}"), handle)
    }

    fn mk_tree(snap: &str, wid: u32, acct_val: &str) -> AxTreeResult {
        AxTreeResult {
            snapshot_id: snap.to_string(),
            window_id: Some(wid),
            nodes: vec![
                AxNode {
                    element_id: format!("{snap}:acct"),
                    parent_id: None,
                    depth: 1,
                    role: "AXTextField".to_string(),
                    subrole: None,
                    title: Some("Account".to_string()),
                    value: Some(acct_val.to_string()),
                    description: None,
                    placeholder: None,
                    identifier: None,
                    enabled: Some(true),
                    focused: Some(false),
                    selected: None,
                    editable: Some(true),
                    bounds: Some(WindowBounds { x: 100.0, y: 100.0, width: 200.0, height: 32.0 }),
                    actions: vec!["AXPress".to_string()],
                },
                AxNode {
                    element_id: format!("{snap}:btn"),
                    parent_id: None,
                    depth: 1,
                    role: "AXButton".to_string(),
                    subrole: None,
                    title: Some("Submit".to_string()),
                    value: None,
                    description: None,
                    placeholder: None,
                    identifier: None,
                    enabled: Some(true),
                    focused: Some(false),
                    selected: None,
                    editable: Some(false),
                    bounds: Some(WindowBounds { x: 100.0, y: 160.0, width: 100.0, height: 32.0 }),
                    actions: vec!["AXPress".to_string()],
                },
            ],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        }
    }

    fn test_cfg(tag: &str) -> CuaConfig {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("ha-cua-tests")
        };
        let root = base.join(format!("ha-cua-goal-{tag}-{}", std::process::id()));
        if root.exists() { let _ = std::fs::remove_dir_all(&root); }
        std::fs::create_dir_all(&root).expect("mkdir");
        let mut cfg = CuaConfig::default();
        cfg.home_dir = root;
        cfg
    }

    #[test]
    fn run_goal_noop_compact_abstain_and_multistep_stop() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![
                mk_tree("s1", 2, "alice"), // step 0: noop_already_satisfied
                mk_tree("s2", 2, ""),      // step 1: abstain (< 2KB)
            ],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: None,
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let replies = vec![
            json!({
                "decision": "select", "reason": "ok", "chosen_cand_id": "ax_0", "chosen_idx": 0,
                "calibrated": true, "temperature": 1.0, "confidence": 0.95,
                "candidates": [{ "cand_id": "ax_0", "legal": true, "logit": 2.0, "prob": 0.95 }],
                "model_digest": "d1"
            }),
            json!({
                "decision": "unknown", "reason": "low_confidence", "chosen_cand_id": null, "chosen_idx": null,
                "calibrated": true, "temperature": 1.0, "confidence": 0.42,
                "candidates": [
                    { "cand_id": "ax_0", "legal": true, "logit": 0.1, "prob": 0.42 },
                    { "cand_id": "ax_1", "legal": true, "logit": 0.0, "prob": 0.38 }
                ],
                "model_digest": "d1"
            }),
        ];
        let (nn_url, server) = spawn_mock_sidecar(replies, 2, state.clone());
        let cfg = test_cfg("multistep");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");

        let out = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "windowTitle": "sign in",
                    "nnUrl": nn_url,
                    "steps": [
                        { "intent": "fill_account", "op": "type", "text": "alice" },
                        { "intent": "submit", "op": "click" },
                        { "intent": "next_page", "op": "click" }
                    ]
                }),
            })
            .expect("run_goal ok");
        assert_eq!(out.data["status"], "abstained_needs_teacher");
        assert_eq!(out.data["stoppedEarly"], true);
        assert_eq!(out.data["windowId"], 2);
        assert_eq!(out.data["completedSteps"], 2);
        assert_eq!(out.data["totalSteps"], 3);
        assert!(out.data["totalCallsReplaced"].as_u64().unwrap() >= 5);
        assert_eq!(out.data["steps"][0]["status"], "noop_already_satisfied");
        let abstain_json = serde_json::to_string(&out.data["steps"][1]).expect("json");
        assert!(abstain_json.len() < 2048, "abstain payload too big: {} bytes", abstain_json.len());
        assert_eq!(out.data["steps"][1]["candidates"].as_array().unwrap().len(), 2);
        assert_eq!(out.data["steps"][1]["candidates"][0]["elementId"], "s2:acct");

        // Reuse cached appHandle on second call without calling list_running_apps again.
        let calls_before = state.lock().expect("lock").calls.iter().filter(|c| *c == "list_running_apps").count();
        let _reused = engine.resolve_or_bind_app(&json!({ "app": "demoapp" })).expect("reuse");
        let calls_after = state.lock().expect("lock").calls.iter().filter(|c| *c == "list_running_apps").count();
        assert_eq!(calls_before, calls_after);

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn run_goal_falls_back_from_no_effect_invoke_to_click_and_read_skips_activate() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![
                mk_tree("s1", 2, ""),      // click before
                mk_tree("s1", 2, ""),      // after invoke -> no_effect -> triggers fallback click
                mk_tree("s2", 2, "done"),  // after fallback click -> progressed
                mk_tree("s3", 2, "done"),  // read step
            ],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 1234, // different app is frontmost
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: None,
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let replies = vec![
            json!({
                "decision": "select", "reason": "ok", "chosen_cand_id": "ax_1", "chosen_idx": 1,
                "calibrated": true, "temperature": 1.0, "confidence": 0.96,
                "candidates": [{ "cand_id": "ax_1", "legal": true, "logit": 3.0, "prob": 0.96 }],
                "model_digest": "d1"
            }),
            json!({
                "decision": "select", "reason": "ok", "chosen_cand_id": "ax_0", "chosen_idx": 0,
                "calibrated": true, "temperature": 1.0, "confidence": 0.94,
                "candidates": [{ "cand_id": "ax_0", "legal": true, "logit": 2.5, "prob": 0.94 }],
                "model_digest": "d1"
            }),
        ];
        let (nn_url, server) = spawn_mock_sidecar(replies, 2, state.clone());
        let cfg = test_cfg("fallback");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");

        // Intent-only `{ "intent": "submit" }` defaults op to `"click"`.
        let r_click = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "intent": "submit",
                    "nnUrl": nn_url,
                }),
            })
            .expect("click ok");
        assert_eq!(r_click.data["status"], "ok");
        assert_eq!(r_click.data["clickFallbackUsed"], true);
        let calls = state.lock().expect("lock").calls.clone();
        assert!(calls.iter().any(|c| c.starts_with("invoke:s1:btn")));
        assert!(calls.iter().any(|c| c.starts_with("click:")));

        // Reset frontmost and confirm `op: "read"` does NOT call activate_app.
        state.lock().expect("lock").frontmost = 5678;
        state.lock().expect("lock").calls.clear();
        let r_read = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "intent": "fill_account",
                    "op": "read",
                    "nnUrl": nn_url,
                }),
            })
            .expect("read ok");
        assert_eq!(r_read.data["status"], "ok");
        assert_eq!(r_read.data["acted"], false);
        assert!(
            !state.lock().expect("lock").calls.iter().any(|c| c.starts_with("activate:")),
            "read-only goal must not call activate_app"
        );

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn teach_and_act_records_on_progress_and_skips_no_effect() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![
                mk_tree("s1", 2, ""),      // call 1 before
                mk_tree("s1", 2, ""),      // call 1 after (no_effect)
                mk_tree("s2", 2, ""),      // call 2 before
                mk_tree("s2", 2, ""),      // call 2 after (no_effect, allowNoEffect=true)
                mk_tree("s3", 2, ""),      // call 3 before
                mk_tree("s3", 2, "alice"), // call 3 after (progressed)
                mk_tree("s4", 2, ""),      // call 4 before (click fallback parity)
                mk_tree("s4", 2, ""),      // call 4 after invoke -> no_effect
                mk_tree("s5", 2, "sent"),  // call 4 after fallback click -> progressed
            ],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: None,
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let (nn_url, server) = spawn_mock_sidecar(vec![], 3, state.clone());
        let cfg = test_cfg("teach");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");

        let r1 = engine.execute_op(OpRequest {
            op: "teach_and_act".to_string(),
            params: json!({
                "app": "DemoApp",
                "goldCandId": "ax_0",
                "intent": "fill_account",
                "op": "type",
                "text": "alice",
                "sourceFamily": "desktop_login",
                "splitBucket": "train",
                "nnUrl": nn_url,
            }),
        }).expect("teach 1");
        assert_eq!(r1.data["status"], "no_effect");
        assert_eq!(r1.data["sampleRecorded"], false);
        assert_eq!(state.lock().expect("lock").sample_count, 0);

        let r2 = engine.execute_op(OpRequest {
            op: "teach_and_act".to_string(),
            params: json!({
                "app": "DemoApp",
                "goldCandId": "ax_0",
                "intent": "fill_account",
                "op": "type",
                "text": "alice",
                "sourceFamily": "desktop_login",
                "splitBucket": "train",
                "allowNoEffect": true,
                "nnUrl": nn_url,
            }),
        }).expect("teach 2");
        assert_eq!(r2.data["status"], "no_effect");
        assert_eq!(r2.data["sampleRecorded"], true);
        assert_eq!(state.lock().expect("lock").sample_count, 1);

        let r3 = engine.execute_op(OpRequest {
            op: "teach_and_act".to_string(),
            params: json!({
                "app": "DemoApp",
                "goldCandId": "ax_0",
                "intent": "fill_account",
                "op": "type",
                "text": "alice",
                "sourceFamily": "desktop_login",
                "splitBucket": "train",
                "nnUrl": nn_url,
            }),
        }).expect("teach 3");
        assert_eq!(r3.data["status"], "ok");
        assert_eq!(r3.data["sampleRecorded"], true);
        assert_eq!(state.lock().expect("lock").sample_count, 2);

        let r4 = engine.execute_op(OpRequest {
            op: "teach_and_act".to_string(),
            params: json!({
                "app": "DemoApp",
                "goldCandId": "ax_1",
                "intent": "submit",
                "sourceFamily": "desktop_login",
                "splitBucket": "train",
                "nnUrl": nn_url,
            }),
        }).expect("teach 4");
        assert_eq!(r4.data["status"], "ok");
        assert_eq!(r4.data["clickFallbackUsed"], true);
        assert_eq!(r4.data["sampleRecorded"], true);
        assert_eq!(state.lock().expect("lock").sample_count, 3);

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&home);
    }

    fn mk_wechat_tree(snap: &str, contact: &str, messages: &[(&str, f64)]) -> AxTreeResult {
        let mut nodes = vec![
            AxNode {
                element_id: format!("{snap}:hdr"),
                parent_id: None,
                depth: 1,
                role: "AXStaticText".to_string(),
                subrole: None,
                title: Some(contact.to_string()),
                value: None,
                description: None,
                placeholder: None,
                identifier: Some("current_chat_name_label".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds { x: 260.0, y: 12.0, width: 220.0, height: 28.0 }),
                actions: Vec::new(),
            },
            AxNode {
                element_id: format!("{snap}:slist"),
                parent_id: None,
                depth: 1,
                role: "AXList".to_string(),
                subrole: None,
                title: None,
                value: None,
                description: None,
                placeholder: None,
                identifier: Some("session_list".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds { x: 0.0, y: 60.0, width: 250.0, height: 500.0 }),
                actions: Vec::new(),
            },
            AxNode {
                element_id: format!("{snap}:srow1"),
                parent_id: Some(format!("{snap}:slist")),
                depth: 2,
                role: "AXRow".to_string(),
                subrole: None,
                title: None,
                value: None,
                description: None,
                placeholder: None,
                identifier: None,
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds { x: 0.0, y: 60.0, width: 250.0, height: 60.0 }),
                actions: Vec::new(),
            },
            AxNode {
                element_id: format!("{snap}:srow1_t"),
                parent_id: Some(format!("{snap}:srow1")),
                depth: 3,
                role: "AXStaticText".to_string(),
                subrole: None,
                title: Some("Alpha Group\n[有人@我] 请看PR\n10:05".to_string()),
                value: None,
                description: None,
                placeholder: None,
                identifier: None,
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds { x: 60.0, y: 68.0, width: 180.0, height: 40.0 }),
                actions: Vec::new(),
            },
            AxNode {
                element_id: format!("{snap}:mlist"),
                parent_id: None,
                depth: 1,
                role: "AXList".to_string(),
                subrole: None,
                title: None,
                value: None,
                description: None,
                placeholder: None,
                identifier: Some("chat_message_list".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds { x: 260.0, y: 60.0, width: 520.0, height: 420.0 }),
                actions: Vec::new(),
            },
            AxNode {
                element_id: format!("{snap}:input"),
                parent_id: None,
                depth: 1,
                role: "AXTextArea".to_string(),
                subrole: None,
                title: Some(contact.to_string()),
                value: Some(String::new()),
                description: None,
                placeholder: None,
                identifier: Some("chat_input_field".to_string()),
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(true),
                bounds: Some(WindowBounds { x: 260.0, y: 490.0, width: 520.0, height: 100.0 }),
                actions: vec!["AXPress".to_string()],
            },
        ];
        for (i, (text, y)) in messages.iter().enumerate() {
            nodes.push(AxNode {
                element_id: format!("{snap}:m{i}"),
                parent_id: Some(format!("{snap}:mlist")),
                depth: 2,
                role: "AXStaticText".to_string(),
                subrole: None,
                title: Some((*text).to_string()),
                value: Some((*text).to_string()),
                description: None,
                placeholder: None,
                identifier: None,
                enabled: Some(true),
                focused: Some(false),
                selected: None,
                editable: Some(false),
                bounds: Some(WindowBounds { x: 280.0, y: *y, width: 480.0, height: 40.0 }),
                actions: Vec::new(),
            });
        }
        AxTreeResult {
            snapshot_id: snap.to_string(),
            window_id: Some(2),
            nodes,
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        }
    }

    #[test]
    fn guard_text_fails_closed_and_aborts_remaining_steps() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![mk_wechat_tree("s1", "Wrong Contact", &[])],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: None,
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let cfg = test_cfg("guard-fail");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");
        let err = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "steps": [
                        { "kind": "guard_text", "mustMatchAny": ["文件传输助手", "File Transfer"] },
                        { "kind": "select_target", "identifier": "chat_input_field", "text": "MUST_NOT_SEND", "inputMode": "paste", "submitKey": "Return" }
                    ]
                }),
            })
            .expect_err("guard must abort");
        assert_eq!(err.code, CuaErrorCode::PermissionDenied);
        assert!(err.message.contains("GUARD_TEXT_MISMATCH"));
        let calls = state.lock().expect("lock").calls.clone();
        assert!(!calls.iter().any(|c| c.starts_with("paste:")));
        assert!(!calls.iter().any(|c| c.starts_with("key:36:")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn select_target_auto_paste_fallback_submit_and_verify_list_contains() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![
                mk_wechat_tree("s0", "File Transfer", &[("09:41", 70.0)]), // guard_text
                mk_wechat_tree("s1", "File Transfer", &[("09:41", 70.0)]), // select_target before
                mk_wechat_tree("s2", "File Transfer", &[("09:41", 70.0)]), // silent no_effect after set_value -> triggers paste fallback!
                mk_wechat_tree("s3", "File Transfer", &[("09:41", 70.0), ("hello @self", 120.0)]), // after paste + Return
                mk_wechat_tree("s4", "File Transfer", &[("09:41", 70.0), ("hello @self", 120.0)]), // verify_list_contains
            ],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: None,
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let cfg = test_cfg("select-fallback");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");
        let out = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "steps": [
                        { "kind": "guard_text", "mustMatchAny": ["文件传输助手", "File Transfer"] },
                        {
                            "kind": "select_target",
                            "identifier": "chat_input_field",
                            "text": "hello @self",
                            "clearBeforeInput": true,
                            "submitKey": "Return",
                            "submitDelayMs": 1,
                            "settleMs": 1
                        },
                        { "kind": "wait", "ms": 1 },
                        { "kind": "press_key", "key": "Escape", "settleMs": 1 },
                        { "kind": "verify_list_contains", "expectedText": "hello @self", "timeoutMs": 300 }
                    ]
                }),
            })
            .expect("flow ok");
        assert_eq!(out.data["status"], "ok");
        assert_eq!(out.data["completedSteps"], 5);
        assert_eq!(out.data["steps"][1]["pasteFallbackUsed"], true);
        assert_eq!(out.data["steps"][4]["matchedSource"], "ax");
        let calls = state.lock().expect("lock").calls.clone();
        assert!(calls.iter().any(|c| c == "paste:hello @self"));
        assert!(calls.iter().any(|c| c.starts_with("key:0:0x100000"))); // Cmd+A
        assert_eq!(calls.iter().filter(|c| c.starts_with("key:36:")).count(), 1); // Return pressed exactly ONCE
        assert!(calls.iter().any(|c| c.starts_with("key:53:"))); // Escape
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn select_target_falls_back_to_paste_when_set_value_errors() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![
                mk_wechat_tree("s1", "文件传输助手", &[]),
                mk_wechat_tree("s2", "文件传输助手", &[("ping", 100.0)]),
            ],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: true,
            ocr_reply: None,
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let cfg = test_cfg("set-val-err");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");
        let out = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "steps": [
                        {
                            "kind": "select_target",
                            "identifier": "chat_input_field",
                            "text": "ping",
                            "submitKey": "Return",
                            "submitDelayMs": 1
                        }
                    ]
                }),
            })
            .expect("fallback ok");
        assert_eq!(out.data["status"], "ok");
        let calls = state.lock().expect("lock").calls.clone();
        assert!(calls.iter().any(|c| c == "paste:ping"));
        assert_eq!(calls.iter().filter(|c| c.starts_with("key:36:")).count(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn read_chat_messages_and_detect_mentions_ops_work_end_to_end() {
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![mk_wechat_tree(
                "s1",
                "文件传输助手",
                &[("09:41", 70.0), ("@self 压力测试", 100.0), ("normal msg", 160.0)],
            )],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: Some(OcrResult {
                image_width: 800,
                image_height: 600,
                boxes: vec![crate::types::OcrTextBox {
                    text: "Alice".to_string(),
                    bounds: WindowBounds { x: 290.0, y: 102.0, width: 42.0, height: 14.0 },
                    confidence: 0.99,
                }],
            }),
            extra_windows: Vec::new(),
            last_click_sys: None,
        }));
        let cfg = test_cfg("chat-ops");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");

        let read_out = engine
            .execute_op(OpRequest {
                op: "read_chat_messages".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "mentionTokens": ["@self"],
                    "includeOcr": true
                }),
            })
            .expect("read_chat_messages ok");
        assert_eq!(read_out.data["contact"], "文件传输助手");
        assert_eq!(read_out.data["messageCount"], 2);
        assert_eq!(read_out.data["mentions"].as_array().unwrap().len(), 1);
        assert_eq!(read_out.data["messages"][0]["time"], "09:41");

        let det_out = engine
            .execute_op(OpRequest {
                op: "detect_mentions".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "scope": "both",
                    "mentionTokens": ["@self"],
                    "includeOcr": false
                }),
            })
            .expect("detect_mentions ok");
        assert_eq!(det_out.data["contact"], "文件传输助手");
        assert_eq!(det_out.data["sessionMentions"].as_array().unwrap().len(), 1);
        assert_eq!(det_out.data["chatMentions"].as_array().unwrap().len(), 1);
        assert_eq!(det_out.data["totalMentions"], 2);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn nn_goal_prefer_popup_window_exposes_static_text_and_preserves_main_window_id() {
        let popup_tree = AxTreeResult {
            snapshot_id: "pop1".to_string(),
            window_id: Some(77),
            nodes: vec![
                AxNode {
                    element_id: "pop1:list".to_string(),
                    parent_id: None,
                    depth: 1,
                    role: "AXList".to_string(),
                    subrole: None,
                    title: None,
                    value: None,
                    description: None,
                    placeholder: None,
                    identifier: None,
                    enabled: Some(true),
                    focused: Some(false),
                    selected: None,
                    editable: Some(false),
                    bounds: Some(WindowBounds { x: 20.0, y: 80.0, width: 300.0, height: 220.0 }),
                    actions: Vec::new(),
                },
                AxNode {
                    element_id: "pop1:hdr".to_string(),
                    parent_id: Some("pop1:list".to_string()),
                    depth: 2,
                    role: "AXStaticText".to_string(),
                    subrole: None,
                    title: Some("Features".to_string()),
                    value: None,
                    description: None,
                    placeholder: None,
                    identifier: None,
                    enabled: Some(true),
                    focused: Some(false),
                    selected: None,
                    editable: Some(false),
                    bounds: Some(WindowBounds { x: 20.0, y: 80.0, width: 300.0, height: 32.0 }),
                    actions: Vec::new(),
                },
                AxNode {
                    element_id: "pop1:ft".to_string(),
                    parent_id: Some("pop1:list".to_string()),
                    depth: 2,
                    role: "AXStaticText".to_string(),
                    subrole: None,
                    title: Some("File Transfer".to_string()),
                    value: None,
                    description: None,
                    placeholder: None,
                    identifier: None,
                    enabled: Some(true),
                    focused: Some(false),
                    selected: None,
                    editable: Some(false),
                    bounds: Some(WindowBounds { x: 20.0, y: 112.0, width: 300.0, height: 64.0 }),
                    actions: Vec::new(),
                },
            ],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let empty_after = AxTreeResult {
            snapshot_id: "pop2".to_string(),
            window_id: Some(77),
            nodes: Vec::new(),
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let state = Arc::new(Mutex::new(GoalMockState {
            trees: vec![
                popup_tree,
                empty_after,
                mk_wechat_tree("main_after", "文件助手", &[]),
            ],
            tree_idx: 0,
            calls: Vec::new(),
            frontmost: 99,
            sample_count: 0,
            last_sample_body: None,
            fail_set_value: false,
            ocr_reply: None,
            extra_windows: vec![WindowInfo {
                window_id: 77,
                owner_pid: 99,
                title: Some("SearchPopup".to_string()),
                bounds: WindowBounds { x: 20.0, y: 80.0, width: 300.0, height: 220.0 },
                layer: 3,
                on_screen: true,
            }],
            last_click_sys: None,
        }));
        let replies = vec![json!({
            "decision": "select", "reason": "ok", "chosen_cand_id": "ax_2", "chosen_idx": 1,
            "calibrated": true, "temperature": 1.0, "confidence": 0.97,
            "candidates": [
                { "cand_id": "ax_1", "legal": true, "logit": -1.0, "prob": 0.03 },
                { "cand_id": "ax_2", "legal": true, "logit": 3.5, "prob": 0.97 }
            ],
            "model_digest": "popup-m1"
        })];
        let (nn_url, server) = spawn_mock_sidecar(replies, 1, state.clone());
        let cfg = test_cfg("popup-nn");
        let home = cfg.home_dir.clone();
        let mut engine = CuaEngine::new(GoalMockBackend(state.clone()), cfg).expect("engine");
        let out = engine
            .execute_op(OpRequest {
                op: "run_goal".to_string(),
                params: json!({
                    "app": "DemoApp",
                    "windowId": 2,
                    "nnUrl": nn_url,
                    "steps": [
                        {
                            "kind": "nn_goal",
                            "intent": "select_card_action",
                            "op": "click",
                            "preferPopupWindow": true,
                            "queryText": "File Transfer"
                        },
                        {
                            "kind": "guard_text",
                            "mustMatchAny": ["文件助手", "文件传输助手", "File Transfer"]
                        }
                    ]
                }),
            })
            .expect("popup nn_goal ok");
        assert_eq!(out.data["status"], "ok");
        assert_eq!(out.data["windowId"], 2);
        assert_eq!(out.data["steps"][0]["matchedPopupWindowId"], 77);
        assert_eq!(out.data["steps"][0]["windowId"], 2);
        assert_eq!(out.data["steps"][0]["chosenElementId"], "pop1:ft");
        assert_eq!(out.data["steps"][1]["matchedText"], "文件助手");
        assert_eq!(state.lock().expect("lock").last_click_sys, Some(true));
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&home);
    }
}
