//! Dependency-free WebAssembly C-ABI Host Boundary (`wasm32-unknown-unknown`).
//!
//! Compiles directly with `cargo build --target wasm32-unknown-unknown -p ha-ui` without requiring
//! `npm`, `node_modules`, or version-fragile JS bundler shims. Exposes a minimal JSON command/patch
//! ring buffer so any WebView host (Web, macOS/iOS `WKWebView`, Android `WebView`, Harmony `ArkWeb`)
//! can drive `UiV2AppStore`, render all 7 composite chips (`C1`..`C7`), and apply incremental
//! `DomPatch` batches from a ~15-line host loader.

use crate::chips::{
    render_app_shell_chip, render_borderless_stream_chip, render_ceo_pulse_ckpt_chip,
    render_composer_dock_chip, render_composer_inject_drawer_chip, render_dual_layer_settings_chip,
    render_project_global_panels_chip, render_space_index_chip,
};
use crate::icons::{lookup_icon_by_key, render_icon_svg, DotSemantic, IconId};
use crate::ops::{
    classify_endpoint_profile, normalize_daemon_endpoint, DomPatch, DrawerKind, PrimaryScene,
    SettingsLayer, ShellProjection,
};
use crate::store::{UiV2Action, UiV2AppStore};
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmUiPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<ShellProjection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ceo_pulse_dot: Option<DotSemantic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_approvals: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drawer_kind: Option<DrawerKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_layer: Option<SettingsLayer>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<DomPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normalized_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<crate::ops::ConnProfileKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmUiResponse {
    pub ok: bool,
    pub scene: PrimaryScene,
    pub form_factor: &'static str,
    pub payload: WasmUiPayload,
    pub error: Option<String>,
}

struct WasmRuntimeCell {
    store: UiV2AppStore,
    last_output: Vec<u8>,
}

impl Default for WasmRuntimeCell {
    fn default() -> Self {
        Self {
            store: UiV2AppStore::new(392),
            last_output: Vec::new(),
        }
    }
}

thread_local! {
    static WASM_CELL: RefCell<WasmRuntimeCell> = RefCell::new(WasmRuntimeCell::default());
}

fn form_factor_name(proj: ShellProjection) -> &'static str {
    match proj.form_factor {
        crate::ops::ShellFormFactor::MobileFourCorner => "MobileFourCorner",
        crate::ops::ShellFormFactor::DesktopDockedSplit => "DesktopDockedSplit",
    }
}

fn render_named_surface(store: &UiV2AppStore, surface: &str) -> Result<String, String> {
    match surface.trim() {
        "shell" | "c1" => render_app_shell_chip(store),
        "spaces" | "c2" => render_space_index_chip(store),
        "stream" | "c3" => render_borderless_stream_chip(store),
        "composer" | "c4" => render_composer_dock_chip(store),
        "inject" | "c4_drawer" => Ok(render_composer_inject_drawer_chip(store)),
        "pulse" | "c5" => render_ceo_pulse_ckpt_chip(store),
        "panels" | "c6" => render_project_global_panels_chip(store),
        "settings" | "c7" => render_dual_layer_settings_chip(store),
        other => Err(format!("未知 UI V2 芯片挂载面 `{other}`")),
    }
}

fn err_response(store: &UiV2AppStore, msg: String) -> WasmUiResponse {
    let proj = store.drawer.project();
    WasmUiResponse {
        ok: false,
        scene: store.scene,
        form_factor: form_factor_name(proj),
        payload: WasmUiPayload::default(),
        error: Some(msg),
    }
}

/// Pure Rust command dispatcher shared by both native unit tests and the `wasm32` C-ABI entrypoint.
pub fn dispatch_ui_command_json(input_json: &str) -> String {
    let parsed: Result<Value, _> = serde_json::from_str(input_json);
    let resp = WASM_CELL.with(|cell| {
        let mut rt = cell.borrow_mut();
        let val = match parsed {
            Ok(v) => v,
            Err(e) => return err_response(&rt.store, e.to_string()),
        };
        let Some(cmd) = val.get("cmd").and_then(Value::as_str) else {
            return err_response(&rt.store, "missing `cmd` field".to_string());
        };

        match cmd {
            "boot" => {
                let width = val
                    .get("viewport_width_px")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(392);
                rt.store = UiV2AppStore::new(width);
                let proj = rt.store.drawer.project();
                let shell_html = render_app_shell_chip(&rt.store).ok();
                WasmUiResponse {
                    ok: true,
                    scene: rt.store.scene,
                    form_factor: form_factor_name(proj),
                    payload: WasmUiPayload {
                        projection: Some(proj),
                        ceo_pulse_dot: Some(rt.store.ceo_pulse_dot()),
                        pending_approvals: Some(rt.store.pending_approval_count()),
                        shell_html,
                        ..WasmUiPayload::default()
                    },
                    error: None,
                }
            }
            "navigate" => {
                let action_key = val
                    .get("action_key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match rt.store.apply_action(UiV2Action::Route { action_key }) {
                    Ok(patches) => {
                        let proj = rt.store.drawer.project();
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                projection: Some(proj),
                                drawer_kind: Some(rt.store.drawer.drawer_kind),
                                panel_tab: Some(rt.store.drawer.active_panel_tab.clone()),
                                settings_layer: Some(rt.store.drawer.settings_layer),
                                patches,
                                ..WasmUiPayload::default()
                            },
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "dispatch_action" => {
                let Some(act_val) = val.get("action") else {
                    return err_response(&rt.store, "missing `action` object".to_string());
                };
                let action = match UiV2Action::from_json_value(act_val) {
                    Ok(a) => a,
                    Err(e) => return err_response(&rt.store, e),
                };
                let include_shell = val
                    .get("include_shell_html")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match rt.store.apply_action(action) {
                    Ok(patches) => {
                        let proj = rt.store.drawer.project();
                        let shell_html = if include_shell {
                            render_app_shell_chip(&rt.store).ok()
                        } else {
                            None
                        };
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                projection: Some(proj),
                                ceo_pulse_dot: Some(rt.store.ceo_pulse_dot()),
                                pending_approvals: Some(rt.store.pending_approval_count()),
                                patches,
                                shell_html,
                                ..WasmUiPayload::default()
                            },
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "render_shell" => match render_app_shell_chip(&rt.store) {
                Ok(html) => {
                    let proj = rt.store.drawer.project();
                    WasmUiResponse {
                        ok: true,
                        scene: rt.store.scene,
                        form_factor: form_factor_name(proj),
                        payload: WasmUiPayload {
                            projection: Some(proj),
                            ceo_pulse_dot: Some(rt.store.ceo_pulse_dot()),
                            html: Some(html),
                            ..WasmUiPayload::default()
                        },
                        error: None,
                    }
                }
                Err(err) => err_response(&rt.store, err),
            },
            "render_surface" => {
                let surface = val
                    .get("surface")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match render_named_surface(&rt.store, &surface) {
                    Ok(html) => {
                        let proj = rt.store.drawer.project();
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                surface: Some(surface),
                                html: Some(html),
                                ..WasmUiPayload::default()
                            },
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "normalize_endpoint" => {
                let raw_input = val.get("raw_input").and_then(Value::as_str).unwrap_or("");
                match normalize_daemon_endpoint(raw_input) {
                    Ok(url) => {
                        let profile = classify_endpoint_profile(&url);
                        let proj = rt.store.drawer.project();
                        WasmUiResponse {
                            ok: true,
                            scene: rt.store.scene,
                            form_factor: form_factor_name(proj),
                            payload: WasmUiPayload {
                                normalized_url: Some(url),
                                profile: Some(profile),
                                label: Some(profile.label().to_string()),
                                ..WasmUiPayload::default()
                            },
                            error: None,
                        }
                    }
                    Err(err) => err_response(&rt.store, err),
                }
            }
            "render_icon" => {
                let icon_key = val.get("icon_key").and_then(Value::as_str).unwrap_or("");
                let size_px = val
                    .get("size_px")
                    .and_then(Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok())
                    .unwrap_or(18);
                let dot = match val.get("dot").and_then(Value::as_str).unwrap_or("none") {
                    "normal" => DotSemantic::Normal,
                    "abnormal" => DotSemantic::Abnormal,
                    _ => DotSemantic::None,
                };
                let id = lookup_icon_by_key(icon_key)
                    .map(|r| r.id)
                    .unwrap_or(IconId::AppMark);
                let svg = render_icon_svg(id, size_px, dot);
                let proj = rt.store.drawer.project();
                WasmUiResponse {
                    ok: true,
                    scene: rt.store.scene,
                    form_factor: form_factor_name(proj),
                    payload: WasmUiPayload {
                        svg: Some(svg),
                        ..WasmUiPayload::default()
                    },
                    error: None,
                }
            }
            other => err_response(&rt.store, format!("unknown command `{other}`")),
        }
    });
    serde_json::to_string(&resp).unwrap_or_else(|_| String::from(r#"{"ok":false}"#))
}

#[no_mangle]
pub extern "C" fn ha_ui_alloc(size: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(size);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

/// # Safety
/// `ptr` and `cap` must match an allocation previously returned by `ha_ui_alloc(cap)`.
#[no_mangle]
pub unsafe extern "C" fn ha_ui_dealloc(ptr: *mut u8, cap: usize) {
    if !ptr.is_null() && cap > 0 {
        drop(Vec::from_raw_parts(ptr, 0, cap));
    }
}

/// # Safety
/// `ptr` must point to `len` valid UTF-8 bytes inside WASM linear memory.
#[no_mangle]
pub unsafe extern "C" fn ha_ui_dispatch(ptr: *const u8, len: usize) -> usize {
    let slice = if ptr.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    };
    let input = std::str::from_utf8(slice).unwrap_or("{}");
    let out_json = dispatch_ui_command_json(input);
    WASM_CELL.with(|cell| {
        let mut rt = cell.borrow_mut();
        rt.last_output = out_json.into_bytes();
        rt.last_output.len()
    })
}

#[no_mangle]
pub extern "C" fn ha_ui_output_ptr() -> *const u8 {
    WASM_CELL.with(|cell| cell.borrow().last_output.as_ptr())
}

#[no_mangle]
pub extern "C" fn ha_ui_output_len() -> usize {
    WASM_CELL.with(|cell| cell.borrow().last_output.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatches_boot_full_shell_actions_surfaces_and_icons_via_json_abi() {
        let boot = dispatch_ui_command_json(r#"{"cmd":"boot","viewport_width_px":392}"#);
        let boot_v: Value = serde_json::from_str(&boot).unwrap();
        assert_eq!(boot_v["ok"], true);
        assert_eq!(boot_v["scene"], "ceo_origin_home");
        assert!(boot_v["payload"]["shellHtml"]
            .as_str()
            .unwrap()
            .contains("ha-ui-v2-shell"));

        let nav =
            dispatch_ui_command_json(r#"{"cmd":"navigate","action_key":"nav.settings.client"}"#);
        let nav_v: Value = serde_json::from_str(&nav).unwrap();
        assert_eq!(nav_v["ok"], true);
        assert_eq!(
            nav_v["payload"]["settingsLayer"],
            "client_connection_and_account"
        );

        let act = dispatch_ui_command_json(
            r#"{"cmd":"dispatch_action","action":{"act":"select_project","project_id":"humanagent"},"include_shell_html":true}"#,
        );
        let act_v: Value = serde_json::from_str(&act).unwrap();
        assert_eq!(act_v["ok"], true);
        assert_eq!(act_v["scene"], "project_explicit_session");
        assert!(act_v["payload"]["shellHtml"]
            .as_str()
            .unwrap()
            .contains("HumanAgent · 交互主会话"));

        for surf in ["c1", "c2", "c3", "c4", "c5", "c6", "c7"] {
            let s_res = dispatch_ui_command_json(&format!(
                r#"{{"cmd":"render_surface","surface":"{surf}"}}"#
            ));
            let s_v: Value = serde_json::from_str(&s_res).unwrap();
            assert_eq!(s_v["ok"], true, "failed rendering {surf}");
            assert!(!s_v["payload"]["html"]
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("3b82f6"));
        }

        let ep = dispatch_ui_command_json(
            r#"{"cmd":"normalize_endpoint","raw_input":"100.88.14.22"}"#,
        );
        let ep_v: Value = serde_json::from_str(&ep).unwrap();
        assert_eq!(ep_v["payload"]["profile"], "tailscale");

        let ic = dispatch_ui_command_json(
            r#"{"cmd":"render_icon","icon_key":"tool_bash","size_px":18,"dot":"normal"}"#,
        );
        let ic_v: Value = serde_json::from_str(&ic).unwrap();
        assert!(ic_v["payload"]["svg"].as_str().unwrap().contains("#22c55e"));
    }
}
