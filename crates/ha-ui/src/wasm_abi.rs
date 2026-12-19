//! Dependency-free WebAssembly C-ABI Host Boundary (`wasm32-unknown-unknown`).
//!
//! Compiles directly with `cargo build --target wasm32-unknown-unknown -p ha-ui` without requiring
//! `npm`, `node_modules`, or version-fragile JS bundler shims. Exposes a minimal JSON command/patch
//! ring buffer so any WebView host (Web, macOS/iOS `WKWebView`, Android `WebView`, Harmony `ArkWeb`)
//! can invoke UI V2 base operators and receive minimal `DomPatch` batches from a ~15-line loader.

use crate::icons::{lookup_icon_by_key, render_icon_svg, DotSemantic, IconId};
use crate::ops::{
    classify_endpoint_profile, normalize_daemon_endpoint, resolve_ui_v2_route, DrawerSheetState,
    PrimaryScene, RouteTarget,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum WasmUiCommand {
    Boot {
        viewport_width_px: u32,
    },
    Navigate {
        action_key: String,
    },
    NormalizeEndpoint {
        raw_input: String,
    },
    RenderIcon {
        icon_key: String,
        size_px: u16,
        dot: DotSemantic,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmUiResponse {
    pub ok: bool,
    pub scene: PrimaryScene,
    pub form_factor: String,
    pub payload: serde_json::Value,
    pub error: Option<String>,
}

struct WasmRuntimeCell {
    scene: PrimaryScene,
    drawer: DrawerSheetState,
    last_output: Vec<u8>,
}

impl Default for WasmRuntimeCell {
    fn default() -> Self {
        Self {
            scene: PrimaryScene::CeoOriginHome,
            drawer: DrawerSheetState::new(392),
            last_output: Vec::new(),
        }
    }
}

thread_local! {
    static WASM_CELL: RefCell<WasmRuntimeCell> = RefCell::new(WasmRuntimeCell::default());
}

/// Pure Rust command dispatcher shared by both native unit tests and the `wasm32` C-ABI entrypoint.
pub fn dispatch_ui_command_json(input_json: &str) -> String {
    let parsed: Result<WasmUiCommand, _> = serde_json::from_str(input_json);
    let resp = WASM_CELL.with(|cell| {
        let mut rt = cell.borrow_mut();
        match parsed {
            Ok(WasmUiCommand::Boot { viewport_width_px }) => {
                rt.scene = PrimaryScene::CeoOriginHome;
                rt.drawer = DrawerSheetState::new(viewport_width_px);
                let proj = rt.drawer.project();
                WasmUiResponse {
                    ok: true,
                    scene: rt.scene,
                    form_factor: format!("{:?}", proj.form_factor),
                    payload: serde_json::to_value(proj).unwrap_or(serde_json::Value::Null),
                    error: None,
                }
            }
            Ok(WasmUiCommand::Navigate { action_key }) => match resolve_ui_v2_route(&action_key) {
                Some(row) => {
                    match row.target {
                        RouteTarget::Scene(sc) => {
                            rt.scene = sc;
                            rt.drawer.close_overlays();
                        }
                        RouteTarget::LeftSpaceIndex => {
                            rt.drawer.toggle_left_space_sheet();
                        }
                        RouteTarget::Drawer { kind, panel_tab } => {
                            if !panel_tab.is_empty() {
                                rt.drawer.active_panel_tab = panel_tab.to_string();
                            }
                            rt.drawer.open_drawer(kind, false);
                        }
                        RouteTarget::Settings(layer) => {
                            rt.drawer.open_settings(layer);
                        }
                    }
                    let proj = rt.drawer.project();
                    WasmUiResponse {
                        ok: true,
                        scene: rt.scene,
                        form_factor: format!("{:?}", proj.form_factor),
                        payload: serde_json::json!({
                            "description": row.description,
                            "projection": proj,
                            "drawerKind": rt.drawer.drawer_kind,
                            "panelTab": rt.drawer.active_panel_tab,
                            "settingsLayer": rt.drawer.settings_layer,
                        }),
                        error: None,
                    }
                }
                None => WasmUiResponse {
                    ok: false,
                    scene: rt.scene,
                    form_factor: format!("{:?}", rt.drawer.project().form_factor),
                    payload: serde_json::Value::Null,
                    error: Some(format!("unknown route `{action_key}`")),
                },
            },
            Ok(WasmUiCommand::NormalizeEndpoint { raw_input }) => {
                match normalize_daemon_endpoint(&raw_input) {
                    Ok(url) => {
                        let profile = classify_endpoint_profile(&url);
                        WasmUiResponse {
                            ok: true,
                            scene: rt.scene,
                            form_factor: format!("{:?}", rt.drawer.project().form_factor),
                            payload: serde_json::json!({
                                "normalizedUrl": url,
                                "profile": profile,
                                "label": profile.label(),
                            }),
                            error: None,
                        }
                    }
                    Err(err) => WasmUiResponse {
                        ok: false,
                        scene: rt.scene,
                        form_factor: format!("{:?}", rt.drawer.project().form_factor),
                        payload: serde_json::Value::Null,
                        error: Some(err),
                    },
                }
            }
            Ok(WasmUiCommand::RenderIcon {
                icon_key,
                size_px,
                dot,
            }) => {
                let id = lookup_icon_by_key(&icon_key)
                    .map(|r| r.id)
                    .unwrap_or(IconId::AppMark);
                let svg = render_icon_svg(id, size_px, dot);
                WasmUiResponse {
                    ok: true,
                    scene: rt.scene,
                    form_factor: format!("{:?}", rt.drawer.project().form_factor),
                    payload: serde_json::json!({ "svg": svg }),
                    error: None,
                }
            }
            Err(e) => WasmUiResponse {
                ok: false,
                scene: rt.scene,
                form_factor: format!("{:?}", rt.drawer.project().form_factor),
                payload: serde_json::Value::Null,
                error: Some(e.to_string()),
            },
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
    fn dispatches_boot_navigation_endpoint_normalization_and_icon_rendering_via_json_abi() {
        let boot = dispatch_ui_command_json(r#"{"cmd":"boot","viewport_width_px":392}"#);
        let boot_v: serde_json::Value = serde_json::from_str(&boot).unwrap();
        assert_eq!(boot_v["ok"], true);
        assert_eq!(boot_v["scene"], "ceo_origin_home");

        let nav = dispatch_ui_command_json(r#"{"cmd":"navigate","action_key":"nav.settings.client"}"#);
        let nav_v: serde_json::Value = serde_json::from_str(&nav).unwrap();
        assert_eq!(nav_v["ok"], true);
        assert_eq!(nav_v["payload"]["settingsLayer"], "client_connection_and_account");

        let ep = dispatch_ui_command_json(r#"{"cmd":"normalize_endpoint","raw_input":"100.88.14.22"}"#);
        let ep_v: serde_json::Value = serde_json::from_str(&ep).unwrap();
        assert_eq!(ep_v["payload"]["profile"], "tailscale");

        let ic = dispatch_ui_command_json(
            r#"{"cmd":"render_icon","icon_key":"tool_bash","size_px":18,"dot":"normal"}"#,
        );
        let ic_v: serde_json::Value = serde_json::from_str(&ic).unwrap();
        assert!(ic_v["payload"]["svg"].as_str().unwrap().contains("#22c55e"));
    }
}
