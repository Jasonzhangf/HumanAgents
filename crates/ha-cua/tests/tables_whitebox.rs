use ha_cua::engine::CuaEngine;
use ha_cua::geometry::{validate_observed_size, validate_window_bounds, window_point_to_screen};
use ha_cua::grants::AppGrantStore;
use ha_cua::platform::{AxQueryOptions, CaptureOptions, ClickOptions, DragOptions, PlatformBackend};
use ha_cua::tables::{
    evaluate_admission, lookup_key, lookup_modifier, lookup_op_spec, render_help_reference,
    step_held_fsm, AdmissionFacts, HeldFsmOp, HeldFsmState, PermReq, CUA_KEY_CODE_TABLE,
    CUA_MODIFIER_TABLE, CUA_OP_SPEC_TABLE,
};
use ha_cua::types::{
    AppGrantState, AppIdentity, AppInfo, AxTreeResult, ConsentMode, CuaConfig, CuaError,
    CuaErrorCode, InstalledAppInfo, MouseButton, ObservationQuality, OcrResult, OpRequest,
    PermissionFlags, ProcessIdentity, ScreenshotPayload, WindowBounds, WindowInfo,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn temp_home(tag: &str) -> PathBuf {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-cua-test-{tag}-{}",
        std::process::id()
    ));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("clean old test dir");
    }
    fs::create_dir_all(&dir).expect("create test dir");
    dir
}

struct MockState {
    perms: PermissionFlags,
    locked: bool,
    proc_started: u64,
    calls: Vec<String>,
    window_bounds: WindowBounds,
    ax_window_bounds: Option<WindowBounds>,
}

impl Default for MockState {
    fn default() -> Self {
        Self {
            perms: PermissionFlags {
                accessibility: true,
                screen_recording: true,
            },
            locked: false,
            proc_started: 1000,
            calls: Vec::new(),
            window_bounds: WindowBounds {
                x: 100.0,
                y: 200.0,
                width: 800.0,
                height: 600.0,
            },
            ax_window_bounds: Some(WindowBounds {
                x: 100.0,
                y: 200.0,
                width: 800.0,
                height: 600.0,
            }),
        }
    }
}

struct MockBackend {
    state: Arc<Mutex<MockState>>,
}

impl MockBackend {
    fn new(state: Arc<Mutex<MockState>>) -> Self {
        Self { state }
    }
    fn record(&self, label: String) {
        self.state.lock().expect("lock").calls.push(label);
    }
}

impl PlatformBackend for MockBackend {
    fn platform_name(&self) -> &'static str {
        "macos"
    }
    fn permission_flags(&self) -> PermissionFlags {
        self.state.lock().expect("lock").perms.clone()
    }
    fn session_locked(&self) -> bool {
        self.state.lock().expect("lock").locked
    }
    fn frontmost_pid(&self) -> Option<i32> {
        Some(4242)
    }
    fn list_running_apps(&self) -> Result<Vec<AppInfo>, CuaError> {
        self.record("list_running_apps".to_string());
        Ok(vec![AppInfo {
            pid: 4242,
            name: Some("MockApp".to_string()),
            bundle_id: Some("com.example.mock".to_string()),
            bundle_path: Some("/Applications/MockApp.app".to_string()),
            executable_path: Some("/Applications/MockApp.app/Contents/MacOS/MockApp".to_string()),
            regular: true,
            frontmost: true,
        }])
    }
    fn find_installed_apps(&self, _q: &str, _m: usize) -> Result<Vec<InstalledAppInfo>, CuaError> {
        self.record("find_installed_apps".to_string());
        Ok(vec![InstalledAppInfo {
            name: "MockApp".to_string(),
            bundle_id: Some("com.example.mock".to_string()),
            bundle_path: "/Applications/MockApp.app".to_string(),
            executable_path: Some("/Applications/MockApp.app/Contents/MacOS/MockApp".to_string()),
        }])
    }
    fn process_identity(&self, pid: i32) -> Result<(ProcessIdentity, Option<String>), CuaError> {
        let started = self.state.lock().expect("lock").proc_started;
        Ok((
            ProcessIdentity {
                pid,
                started_secs: started,
                started_usecs: 0,
            },
            Some("/Applications/MockApp.app/Contents/MacOS/MockApp".to_string()),
        ))
    }
    fn activate_app(&self, pid: i32) -> Result<(), CuaError> {
        self.record(format!("activate:{pid}"));
        Ok(())
    }
    fn unhide_app(&self, pid: i32) -> Result<(), CuaError> {
        self.record(format!("unhide:{pid}"));
        Ok(())
    }
    fn launch_app(&self, path: &str, _activate: bool, _t: i32) -> Result<i32, CuaError> {
        self.record(format!("launch:{path}"));
        Ok(4242)
    }
    fn list_windows(&self, pid: i32, _o: bool) -> Result<Vec<WindowInfo>, CuaError> {
        let b = self.state.lock().expect("lock").window_bounds;
        Ok(vec![WindowInfo {
            window_id: 77,
            owner_pid: pid,
            title: Some("Main".to_string()),
            bounds: b,
            layer: 0,
            on_screen: true,
        }])
    }
    fn owned_window(&self, pid: i32, wid: u32) -> Result<WindowInfo, CuaError> {
        if wid != 77 {
            return Err(CuaError::new(CuaErrorCode::WindowUnavailable, "missing"));
        }
        let b = self.state.lock().expect("lock").window_bounds;
        Ok(WindowInfo {
            window_id: 77,
            owner_pid: pid,
            title: Some("Main".to_string()),
            bounds: b,
            layer: 0,
            on_screen: true,
        })
    }
    fn show_window(&self, _pid: i32, wid: Option<u32>) -> Result<Option<u32>, CuaError> {
        self.record(format!("show:{wid:?}"));
        Ok(wid.or(Some(77)))
    }
    fn ax_tree(&self, _h: &str, _pid: i32, _o: &AxQueryOptions, _c: &CuaConfig) -> Result<AxTreeResult, CuaError> {
        self.record("ax_tree".to_string());
        Ok(AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(77),
            nodes: Vec::new(),
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        })
    }
    fn clear_ax_snapshot(&self, h: &str) {
        self.record(format!("clear_snap:{h}"));
    }
    fn ax_element_bounds(&self, _h: &str, el: &str) -> Result<Option<WindowBounds>, CuaError> {
        if el == "s1:e1" {
            Ok(Some(WindowBounds {
                x: 120.0,
                y: 220.0,
                width: 80.0,
                height: 30.0,
            }))
        } else {
            Err(CuaError::new(CuaErrorCode::StaleSnapshot, "stale"))
        }
    }
    fn ax_enclosing_window_bounds(&self, _h: &str, _p: i32, _e: &str) -> Result<(Option<u32>, Option<WindowBounds>), CuaError> {
        let b = self.state.lock().expect("lock").ax_window_bounds;
        Ok((Some(77), b))
    }
    fn ax_window_bounds(&self, _p: i32, _w: u32, _c: &CuaConfig) -> Result<Option<WindowBounds>, CuaError> {
        Ok(self.state.lock().expect("lock").ax_window_bounds)
    }
    fn ax_list_actions(&self, _h: &str, _e: &str) -> Result<Vec<String>, CuaError> {
        Ok(vec!["AXPress".to_string()])
    }
    fn ax_perform_action(&self, _h: &str, _e: &str, a: &str) -> Result<(), CuaError> {
        self.record(format!("ax_action:{a}"));
        Ok(())
    }
    fn ax_invoke_default(&self, _h: &str, _e: &str) -> Result<String, CuaError> {
        self.record("ax_invoke".to_string());
        Ok("AXPress".to_string())
    }
    fn ax_set_value(&self, _h: &str, _e: &str, _v: &Value) -> Result<(), CuaError> {
        self.record("ax_set_value".to_string());
        Ok(())
    }
    fn ax_select_text(&self, _h: &str, _e: &str, _t: Option<&str>, _s: Option<usize>, _l: Option<usize>) -> Result<(), CuaError> {
        self.record("ax_select_text".to_string());
        Ok(())
    }
    fn mouse_move(&self, _p: i32, x: f64, y: f64, _s: bool) -> Result<(), CuaError> {
        self.record(format!("move:{x},{y}"));
        Ok(())
    }
    fn mouse_click(&self, _p: i32, opts: &ClickOptions) -> Result<(), CuaError> {
        self.record(format!("click:{},{}", opts.x, opts.y));
        Ok(())
    }
    fn mouse_button_event(&self, _p: i32, btn: MouseButton, _x: f64, _y: f64, down: bool, _s: bool) -> Result<(), CuaError> {
        self.record(format!("mouse:{btn:?}:{}", if down { "down" } else { "up" }));
        Ok(())
    }
    fn mouse_scroll(&self, _p: i32, _x: f64, _y: f64, dx: i32, dy: i32, _s: bool) -> Result<(), CuaError> {
        self.record(format!("scroll:{dx},{dy}"));
        Ok(())
    }
    fn mouse_drag(&self, _p: i32, _o: &DragOptions) -> Result<(), CuaError> {
        self.record("drag".to_string());
        Ok(())
    }
    fn type_text(&self, _p: i32, text: &str, _s: bool) -> Result<(), CuaError> {
        self.record(format!("type:{text}"));
        Ok(())
    }
    fn key_event(&self, _p: i32, keycode: u16, _m: u64, down: bool, _s: bool) -> Result<(), CuaError> {
        self.record(format!("key:{keycode}:{}", if down { "down" } else { "up" }));
        Ok(())
    }
    fn paste_text(&self, _p: i32, text: &str, _c: &CuaConfig) -> Result<(), CuaError> {
        self.record(format!("paste:{text}"));
        Ok(())
    }
    fn capture_window_png(&self, _p: i32, opts: &CaptureOptions) -> Result<ScreenshotPayload, CuaError> {
        self.record(format!("capture:{}", opts.window_id));
        Ok(ScreenshotPayload {
            mime_type: "image/png".to_string(),
            data_base64: "AAAA".to_string(),
            pixel_width: 800,
            pixel_height: 600,
            window_id: opts.window_id,
            bounds: opts.expected_bounds,
            coordinate_space: "window-points".to_string(),
        })
    }
    fn ocr_png(&self, _png_bytes: &[u8], _window_bounds: WindowBounds) -> Result<OcrResult, CuaError> {
        Ok(OcrResult {
            boxes: Vec::new(),
            image_width: 0,
            image_height: 0,
        })
    }
}

#[test]
fn op_table_keys_are_unique_and_help_covers_all_ops() {
    let mut seen = BTreeSet::new();
    for spec in CUA_OP_SPEC_TABLE {
        assert!(seen.insert(spec.wire), "duplicate op {}", spec.wire);
        assert!(lookup_op_spec(spec.wire).is_ok());
    }
    let help = render_help_reference();
    let help_ops = help["ops"].as_array().expect("help ops array");
    assert_eq!(help_ops.len(), CUA_OP_SPEC_TABLE.len());
    let err = lookup_op_spec("does_not_exist").expect_err("unknown op must fail");
    assert_eq!(err.code, CuaErrorCode::UnknownOp);
}

#[test]
fn admission_table_exhaustive_cartesian_product() {
    for perm in [PermReq::None, PermReq::Accessibility, PermReq::ScreenRecording, PermReq::Both] {
        for needs_unlocked in [false, true] {
            for session_locked in [false, true] {
                for has_ax in [false, true] {
                    for has_sr in [false, true] {
                        for needs_grant in [false, true] {
                            for grant in [AppGrantState::Unset, AppGrantState::Allowed, AppGrantState::Denied] {
                                for consent in [ConsentMode::Allow, ConsentMode::Strict] {
                                    let res = evaluate_admission(AdmissionFacts {
                                        perm,
                                        needs_unlocked,
                                        session_locked,
                                        has_accessibility: has_ax,
                                        has_screen_recording: has_sr,
                                        needs_app_grant: needs_grant,
                                        app_grant: grant,
                                        consent_mode: consent,
                                    });
                                    let expect_err = if needs_unlocked && session_locked {
                                        Some(CuaErrorCode::SessionLocked)
                                    } else if matches!(perm, PermReq::Accessibility | PermReq::Both) && !has_ax {
                                        Some(CuaErrorCode::PermissionDenied)
                                    } else if matches!(perm, PermReq::ScreenRecording | PermReq::Both) && !has_sr {
                                        Some(CuaErrorCode::PermissionDenied)
                                    } else if needs_grant && grant == AppGrantState::Denied {
                                        Some(CuaErrorCode::AppConsentDenied)
                                    } else if needs_grant && consent == ConsentMode::Strict && grant != AppGrantState::Allowed {
                                        Some(CuaErrorCode::AppConsentRequired)
                                    } else {
                                        None
                                    };
                                    match expect_err {
                                        None => assert!(res.is_ok(), "unexpected deny: {res:?}"),
                                        Some(code) => {
                                            let err = res.expect_err("expected deny");
                                            assert_eq!(err.code, code);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn key_modifier_and_held_fsm_tables_are_consistent() {
    let mut mods = BTreeSet::new();
    for m in CUA_MODIFIER_TABLE {
        assert!(mods.insert(m.wire), "dup modifier {}", m.wire);
    }
    assert_eq!(lookup_modifier("cmd").expect("cmd").keycode, lookup_modifier("command").expect("command").keycode);
    assert_eq!(lookup_modifier("alt").expect("alt").flag_mask, lookup_modifier("option").expect("option").flag_mask);

    let mut keys = BTreeSet::new();
    for k in CUA_KEY_CODE_TABLE {
        assert!(keys.insert(k.wire), "dup key {}", k.wire);
    }
    assert!(lookup_key("+").expect("plus").implicit_shift);
    assert!(lookup_key("plus").expect("plus").implicit_shift);
    assert_eq!(lookup_key("KP_0").expect("kp0").keycode, 82);
    assert_eq!(lookup_key("KP_Enter").expect("kpe").keycode, 76);

    assert_eq!(step_held_fsm(HeldFsmState::Idle, HeldFsmOp::PushDown).expect("push"), HeldFsmState::Holding);
    assert_eq!(step_held_fsm(HeldFsmState::Holding, HeldFsmOp::PopLastUp).expect("pop"), HeldFsmState::Idle);
    assert!(step_held_fsm(HeldFsmState::Idle, HeldFsmOp::PopLastUp).is_err());
}

#[test]
fn geometry_validation_and_scaling() {
    let b = WindowBounds { x: 10.2, y: 20.1, width: 800.0, height: 600.0 };
    let b_same = WindowBounds { x: 10.4, y: 20.0, width: 800.0, height: 600.0 };
    assert!(validate_window_bounds(b, b_same, Some(WindowBounds { x: 10.0, y: 20.0, width: 800.0, height: 600.0 })).is_ok());

    let moved = WindowBounds { x: 50.0, y: 20.0, width: 800.0, height: 600.0 };
    assert_eq!(validate_window_bounds(b, moved, None).expect_err("moved").code, CuaErrorCode::WindowChanged);
    assert_eq!(validate_window_bounds(b, b, Some(moved)).expect_err("conflict").code, CuaErrorCode::WindowChanged);

    assert_eq!(validate_observed_size(None, b).expect_err("unobserved").code, CuaErrorCode::StaleSnapshot);
    assert!(validate_observed_size(Some(b), moved).is_ok());
    let resized = WindowBounds { x: 10.0, y: 20.0, width: 900.0, height: 600.0 };
    assert_eq!(validate_observed_size(Some(b), resized).expect_err("resized").code, CuaErrorCode::WindowChanged);

    assert_eq!(window_point_to_screen(resized, 50.0, 25.0).expect("pt"), (60.0, 45.0));
    assert!(window_point_to_screen(resized, 901.0, 10.0).is_err());
}

#[test]
fn grant_store_persists_and_revokes() {
    let home = temp_home("grants");
    let id = AppIdentity::from_parts(Some("com.example.mock".to_string()), None).expect("id");
    {
        let mut store = AppGrantStore::load(&home).expect("load");
        assert_eq!(store.get(&id), AppGrantState::Unset);
        store.set(&id, AppGrantState::Allowed).expect("set allow");
    }
    {
        let mut store = AppGrantStore::load(&home).expect("reload");
        assert_eq!(store.get(&id), AppGrantState::Allowed);
        store.set(&id, AppGrantState::Denied).expect("set deny");
        assert_eq!(store.get(&id), AppGrantState::Denied);
    }
    fs::remove_dir_all(&home).expect("cleanup");
}

#[test]
fn engine_denies_without_side_effects_checks_stale_and_releases_lifo() {
    let home = temp_home("engine");
    let state = Arc::new(Mutex::new(MockState::default()));
    let mut cfg = CuaConfig::default();
    cfg.home_dir = home.clone();

    let mut engine = CuaEngine::new(MockBackend::new(state.clone()), cfg).expect("engine");
    let app = engine
        .execute_op(OpRequest {
            op: "get_app".to_string(),
            params: json!({ "selector": "MockApp" }),
        })
        .expect("get_app");
    let handle = app.data["appHandle"].as_str().expect("handle").to_string();

    // Denied permission produces zero backend calls for click.
    state.lock().expect("lock").perms.accessibility = false;
    state.lock().expect("lock").calls.clear();
    let err = engine
        .execute_op(OpRequest {
            op: "click".to_string(),
            params: json!({ "appHandle": handle, "elementId": "s1:e1" }),
        })
        .expect_err("must deny");
    assert_eq!(err.code, CuaErrorCode::PermissionDenied);
    assert!(state.lock().expect("lock").calls.is_empty());

    // Restore permissions, observe tree, hold key then mouse, verify LIFO release on batch error.
    state.lock().expect("lock").perms.accessibility = true;
    engine
        .execute_op(OpRequest {
            op: "ax_tree".to_string(),
            params: json!({ "appHandle": handle, "windowId": 77 }),
        })
        .expect("ax_tree");
    state.lock().expect("lock").calls.clear();

    let batch = engine.execute_batch(
        vec![
            OpRequest {
                op: "send_key_event".to_string(),
                params: json!({ "appHandle": handle, "key": "shift", "state": "down" }),
            },
            OpRequest {
                op: "toggle_mouse".to_string(),
                params: json!({ "appHandle": handle, "windowId": 77, "x": 10.0, "y": 10.0, "button": "left", "state": "down" }),
            },
            OpRequest {
                op: "unknown_boom".to_string(),
                params: json!({}),
            },
        ],
        true,
        true,
    );
    assert!(!batch.ok);
    assert!(batch.stopped_early);
    assert_eq!(batch.released_held_inputs, 2);
    let calls = state.lock().expect("lock").calls.clone();
    assert_eq!(calls, vec!["key:56:down", "mouse:Left:down", "mouse:Left:up", "key:56:up"]);

    // PID start-time change triggers STALE_APP.
    state.lock().expect("lock").proc_started = 9999;
    let stale_err = engine
        .execute_op(OpRequest {
            op: "list_windows".to_string(),
            params: json!({ "appHandle": handle }),
        })
        .expect_err("must detect stale");
    assert_eq!(stale_err.code, CuaErrorCode::StaleApp);

    drop(engine);
    fs::remove_dir_all(&home).expect("cleanup");
}
