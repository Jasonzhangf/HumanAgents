//! Session engine enforcing table-driven admission, identity verification, geometry checks, and LIFO held-input cleanup.

use crate::geometry::{validate_observed_size, validate_window_bounds, window_point_to_screen};
use crate::grants::AppGrantStore;
use crate::platform::{AxQueryOptions, CaptureOptions, ClickOptions, DragOptions, PlatformBackend};
use crate::tables::{
    evaluate_admission, lookup_key, lookup_modifier, lookup_op_spec, render_help_reference,
    step_held_fsm, AdmissionFacts, HeldFsmOp, HeldFsmState, CUA_OP_SPEC_TABLE,
};
use crate::types::{
    AppGrantState, AppIdentity, AppInfo, BatchOutput, BatchStepResult, Capabilities, CuaConfig,
    CuaError, CuaErrorCode, HeldInputKind, MouseButton, OpOutput, OpRequest, ProcessIdentity,
    WindowBounds, WindowInfo,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
            }
        }
        Ok(OpOutput::json(json!({ "ok": true, "identity": id.canonical_key, "state": state })))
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
}
