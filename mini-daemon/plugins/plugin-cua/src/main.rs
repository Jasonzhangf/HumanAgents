//! Plane 8 — Pure-Rust Native Desktop CUA Sidecar: `plugin-cua`.
//!
//! Zero DSH, zero ObjC `.m`, table-driven policy & risk-tier gating via `appsdk-table-engine`,
//! and CoreGraphics + ApplicationServices C FFI on macOS.

mod policy;
mod types;
mod vscreen_android;

#[cfg(target_os = "macos")]
#[path = "platform_macos.rs"]
mod platform;
#[cfg(not(target_os = "macos"))]
#[path = "platform_stub.rs"]
mod platform;

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, opt_bool, opt_str, opt_u64, run_sidecar_server, FnSidecarService,
    RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use policy::{
    clamp_scroll_delta, clamp_to_display, evaluate_policy, parse_key_combo, resolve_method_alias,
    CUA_ACTION_SPEC_TABLE,
};
use serde_json::{json, Value};
use types::{
    lookup_label, AppGrantState, DisplayBounds, GrantDecision, MouseButton, Point2D,
    APP_GRANT_LABELS, MOUSE_BUTTON_LABELS,
};

const DEFAULT_DRY_RUN_BOUNDS: DisplayBounds = DisplayBounds {
    display_id: 0,
    x: 0.0,
    y: 0.0,
    width: 1440.0,
    height: 900.0,
};

fn is_dry_run(params: &Value, ctx: &SidecarCallContext) -> bool {
    opt_bool(params, "dryRun")
        .or_else(|| opt_bool(params, "dry_run"))
        .unwrap_or_else(|| is_hermetic_mode(params, ctx))
}

fn opt_f64(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

fn opt_i32(params: &Value, key: &str) -> Option<i32> {
    params.get(key).and_then(Value::as_i64).and_then(|v| i32::try_from(v).ok())
}

fn parse_display_bounds_override(params: &Value, dry_run: bool) -> Result<DisplayBounds, RpcServiceError> {
    if let Some(b) = params.get("bounds") {
        let bounds = DisplayBounds {
            display_id: b.get("displayId").and_then(Value::as_u64).unwrap_or(0) as u32,
            x: b.get("x").and_then(Value::as_f64).unwrap_or(0.0),
            y: b.get("y").and_then(Value::as_f64).unwrap_or(0.0),
            width: b.get("width").and_then(Value::as_f64).unwrap_or(0.0),
            height: b.get("height").and_then(Value::as_f64).unwrap_or(0.0),
        };
        if !bounds.is_valid() {
            return Err(RpcServiceError::invalid_params("bounds must have positive finite width and height"));
        }
        return Ok(bounds);
    }
    if dry_run {
        return Ok(DEFAULT_DRY_RUN_BOUNDS);
    }
    platform::main_display_bounds().map_err(RpcServiceError::internal)
}

fn parse_point(params: &Value) -> Result<Point2D, RpcServiceError> {
    let x = opt_f64(params, "x")
        .ok_or_else(|| RpcServiceError::invalid_params("x coordinate is required"))?;
    let y = opt_f64(params, "y")
        .ok_or_else(|| RpcServiceError::invalid_params("y coordinate is required"))?;
    Ok(Point2D { x, y })
}

fn enforce_policy(method: &str, params: &Value, dry_run: bool) -> Result<policy::PolicyOutcome, RpcServiceError> {
    let bundle_id = opt_str(params, "bundleId").or_else(|| opt_str(params, "bundle_id"));
    let grant_state = lookup_label(
        APP_GRANT_LABELS,
        opt_str(params, "grantState").or_else(|| opt_str(params, "grant_state")),
        AppGrantState::Unset,
    );
    let outcome = evaluate_policy(method, bundle_id, grant_state, dry_run)
        .map_err(RpcServiceError::invalid_params)?;
    match outcome.decision {
        GrantDecision::Allowed => Ok(outcome),
        GrantDecision::Denied => Err(RpcServiceError::new(-32021, format!("policy denied: {}", outcome.reason))),
        GrantDecision::RequiresApproval => Err(RpcServiceError::new(-32022, format!("policy requires approval: {}", outcome.reason))),
    }
}

#[derive(Clone, Copy)]
enum CuaMethod {
    Capabilities,
    AccessibilityStatus,
    ScreenInfo,
    GrantCheck,
    Screenshot,
    WindowList,
    AxTree,
    Move,
    Click,
    Scroll,
    TypeText,
    Hotkey,
}

// @table:protocols object=CuaMethod module=plugin_cua dir=in
const CUA_METHOD_TABLE: &[(&str, CuaMethod)] = &[
    ("cua.capabilities", CuaMethod::Capabilities),
    ("cua.accessibility_status", CuaMethod::AccessibilityStatus),
    ("cua.screen_info", CuaMethod::ScreenInfo),
    ("cua.grant_check", CuaMethod::GrantCheck),
    ("cua.screenshot", CuaMethod::Screenshot),
    ("cua.window_list", CuaMethod::WindowList),
    ("cua.ax_tree", CuaMethod::AxTree),
    ("cua.move", CuaMethod::Move),
    ("cua.click", CuaMethod::Click),
    ("cua.scroll", CuaMethod::Scroll),
    ("cua.type_text", CuaMethod::TypeText),
    ("cua.hotkey", CuaMethod::Hotkey),
];

async fn handle_method(
    raw_method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let method = resolve_method_alias(raw_method);
    let dry_run = is_dry_run(&params, ctx);

    if let Some(route) = vscreen_android::lookup_route(method) {
        return vscreen_android::handle_route(route, params, dry_run, platform::platform_name()).await;
    }

    let Some((_, action)) = appsdk_table_engine::find_rule(CUA_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("cua method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-cua", method));
    };

    match action {
        CuaMethod::Capabilities => {
            let methods: Vec<Value> = CUA_ACTION_SPEC_TABLE
                .iter()
                .map(|r| {
                    json!({
                        "method": r.method,
                        "riskTier": r.risk_tier,
                        "requiresAx": r.requires_ax,
                        "requiresScreenRecording": r.requires_screen_recording,
                        "mutatesDesktop": r.mutates_desktop,
                        "summary": r.summary,
                    })
                })
                .collect();
            Ok(json!({
                "ok": true,
                "plugin": "cua",
                "pluginVersion": version,
                "engine": "rust-native-ffi",
                "platform": platform::platform_name(),
                "dryRun": dry_run,
                "methods": methods,
            }))
        }
        CuaMethod::AccessibilityStatus => {
            let trusted = if dry_run { false } else { platform::is_accessibility_trusted() };
            Ok(json!({
                "ok": true,
                "platform": platform::platform_name(),
                "accessibilityTrusted": trusted,
                "prompted": false,
                "dryRun": dry_run,
            }))
        }
        CuaMethod::ScreenInfo => {
            let bounds = parse_display_bounds_override(&params, dry_run)?;
            Ok(json!({
                "ok": true,
                "platform": platform::platform_name(),
                "dryRun": dry_run,
                "bounds": bounds,
            }))
        }
        CuaMethod::GrantCheck => {
            let target_method = opt_str(&params, "action")
                .or_else(|| opt_str(&params, "method"))
                .unwrap_or("cua.click");
            let bundle_id = opt_str(&params, "bundleId").or_else(|| opt_str(&params, "bundle_id"));
            let grant_state = lookup_label(
                APP_GRANT_LABELS,
                opt_str(&params, "grantState").or_else(|| opt_str(&params, "grant_state")),
                AppGrantState::Unset,
            );
            let outcome = evaluate_policy(target_method, bundle_id, grant_state, dry_run)
                .map_err(RpcServiceError::invalid_params)?;
            Ok(json!({
                "ok": true,
                "method": outcome.method,
                "riskTier": outcome.risk_tier,
                "mutatesDesktop": outcome.mutates_desktop,
                "decision": outcome.decision,
                "reason": outcome.reason,
                "dryRun": dry_run,
            }))
        }
        CuaMethod::Screenshot => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            if dry_run {
                let bounds = parse_display_bounds_override(&params, true)?;
                return Ok(json!({
                    "ok": true,
                    "dryRun": true,
                    "riskTier": outcome.risk_tier,
                    "screenshot": {
                        "format": "png",
                        "width": bounds.width,
                        "height": bounds.height,
                        "byteLen": 0,
                        "base64Png": "",
                        "dryRun": true,
                    }
                }));
            }
            let shot = platform::capture_screenshot().map_err(RpcServiceError::internal)?;
            Ok(json!({
                "ok": true,
                "dryRun": false,
                "riskTier": outcome.risk_tier,
                "screenshot": shot,
            }))
        }
        CuaMethod::WindowList => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let limit = opt_u64(&params, "limit").unwrap_or(50) as usize;
            let windows = if dry_run {
                Vec::new()
            } else {
                platform::list_windows(limit).map_err(RpcServiceError::internal)?
            };
            Ok(json!({
                "ok": true,
                "dryRun": dry_run,
                "riskTier": outcome.risk_tier,
                "windows": windows,
            }))
        }
        CuaMethod::AxTree => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let max_depth = opt_u64(&params, "maxDepth").unwrap_or(2) as usize;
            let max_nodes = opt_u64(&params, "maxNodes").unwrap_or(32) as usize;
            if dry_run {
                return Ok(json!({
                    "ok": true,
                    "dryRun": true,
                    "riskTier": outcome.risk_tier,
                    "tree": { "role": "AXSystemWide", "title": Value::Null, "children": [] },
                }));
            }
            let tree = platform::read_ax_tree(max_depth, max_nodes).map_err(RpcServiceError::internal)?;
            Ok(json!({
                "ok": true,
                "dryRun": false,
                "riskTier": outcome.risk_tier,
                "tree": tree,
            }))
        }
        CuaMethod::Move => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let bounds = parse_display_bounds_override(&params, dry_run)?;
            let (pt, clamped) = clamp_to_display(parse_point(&params)?, bounds)
                .map_err(RpcServiceError::invalid_params)?;
            if !dry_run {
                platform::post_move(pt).map_err(RpcServiceError::internal)?;
            }
            Ok(json!({
                "ok": true,
                "dryRun": dry_run,
                "riskTier": outcome.risk_tier,
                "point": pt,
                "clamped": clamped,
            }))
        }
        CuaMethod::Click => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let bounds = parse_display_bounds_override(&params, dry_run)?;
            let (pt, clamped) = clamp_to_display(parse_point(&params)?, bounds)
                .map_err(RpcServiceError::invalid_params)?;
            let button = lookup_label(MOUSE_BUTTON_LABELS, opt_str(&params, "button"), MouseButton::Left);
            let clicks = opt_u64(&params, "clicks").unwrap_or(1) as u32;
            if !dry_run {
                platform::post_click(pt, button, clicks).map_err(RpcServiceError::internal)?;
            }
            Ok(json!({
                "ok": true,
                "dryRun": dry_run,
                "riskTier": outcome.risk_tier,
                "point": pt,
                "clamped": clamped,
                "button": button,
                "clicks": clicks.clamp(1, 3),
            }))
        }
        CuaMethod::Scroll => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let (dx, dy) = clamp_scroll_delta(
                opt_i32(&params, "dx").unwrap_or(0),
                opt_i32(&params, "dy").unwrap_or(0),
            );
            if !dry_run {
                platform::post_scroll(dx, dy).map_err(RpcServiceError::internal)?;
            }
            Ok(json!({
                "ok": true,
                "dryRun": dry_run,
                "riskTier": outcome.risk_tier,
                "dx": dx,
                "dy": dy,
            }))
        }
        CuaMethod::TypeText => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let text = params
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcServiceError::invalid_params("text is required"))?;
            if !dry_run {
                platform::post_type_text(text).map_err(RpcServiceError::internal)?;
            }
            Ok(json!({
                "ok": true,
                "dryRun": dry_run,
                "riskTier": outcome.risk_tier,
                "charCount": text.chars().count(),
            }))
        }
        CuaMethod::Hotkey => {
            let outcome = enforce_policy(method, &params, dry_run)?;
            let keys: Vec<String> = params
                .get("keys")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let combo = parse_key_combo(&keys).map_err(RpcServiceError::invalid_params)?;
            if !dry_run {
                platform::post_hotkey(&combo).map_err(RpcServiceError::internal)?;
            }
            Ok(json!({
                "ok": true,
                "dryRun": dry_run,
                "riskTier": outcome.risk_tier,
                "combo": combo,
            }))
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut caps: Vec<&'static str> = vec![
        "cua.capabilities", "cua.accessibility_status", "cua.screen_info", "cua.screenshot",
        "cua.click", "cua.move", "cua.scroll", "cua.type_text", "cua.hotkey",
        "cua.window_list", "cua.ax_tree", "cua.grant_check",
    ];
    caps.extend(vscreen_android::advertised_methods());
    let methods = caps.clone();
    let meta = build_meta(
        "plugin-cua",
        "0.2.0",
        PluginKind::Tool,
        PluginRiskTier::High,
        caps,
        methods,
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_method(method, params, ctx, &ver).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::DrainController;
    use std::sync::Arc;

    fn dry_ctx() -> SidecarCallContext {
        SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        }
    }

    #[tokio::test]
    async fn hermetic_dry_run_covers_all_12_rpc_methods() {
        let ctx = dry_ctx();
        let caps = handle_method("cua.capabilities", json!({ "dryRun": true }), &ctx, "0.2.0").await.expect("caps");
        assert_eq!(caps["methods"].as_array().expect("methods").len(), 12);

        let ax = handle_method("cua.accessibility_status", json!({ "dryRun": true }), &ctx, "0.2.0").await.expect("ax");
        assert_eq!(ax["prompted"], false);

        let scr = handle_method("cua.screen_info", json!({ "dryRun": true }), &ctx, "0.2.0").await.expect("screen");
        assert_eq!(scr["bounds"]["width"], 1440.0);

        let shot = handle_method("cua.screenshot", json!({ "dryRun": true }), &ctx, "0.2.0").await.expect("shot");
        assert_eq!(shot["screenshot"]["dryRun"], true);

        let wins = handle_method("cua.window_list", json!({ "dryRun": true }), &ctx, "0.2.0").await.expect("wins");
        assert!(wins["windows"].as_array().expect("windows").is_empty());

        let tree = handle_method("cua.ax_tree", json!({ "dryRun": true }), &ctx, "0.2.0").await.expect("tree");
        assert_eq!(tree["tree"]["role"], "AXSystemWide");

        let grant = handle_method("cua.grant_check", json!({ "action": "cua.click", "bundleId": "com.apple.TextEdit", "dryRun": false }), &ctx, "0.2.0").await.expect("grant");
        assert_eq!(grant["decision"], "requires_approval");

        let mv = handle_method("cua.move", json!({ "x": 5000.0, "y": -20.0, "dryRun": true }), &ctx, "0.2.0").await.expect("move");
        assert_eq!(mv["clamped"], true);
        assert_eq!(mv["point"]["x"], 1439.0);
        assert_eq!(mv["point"]["y"], 0.0);

        let clk = handle_method("cua.click", json!({ "x": 100.0, "y": 200.0, "button": "right", "clicks": 2, "dryRun": true }), &ctx, "0.2.0").await.expect("click");
        assert_eq!(clk["button"], "right");
        assert_eq!(clk["clicks"], 2);

        let scrll = handle_method("cua.scroll", json!({ "dx": 500, "dy": -500, "dryRun": true }), &ctx, "0.2.0").await.expect("scroll");
        assert_eq!(scrll["dx"], 100);
        assert_eq!(scrll["dy"], -100);

        let typed = handle_method("cua.type_text", json!({ "text": "hello", "dryRun": true }), &ctx, "0.2.0").await.expect("type");
        assert_eq!(typed["charCount"], 5);

        let hk = handle_method("cua.hotkey", json!({ "keys": ["cmd", "shift", "c"], "dryRun": true }), &ctx, "0.2.0").await.expect("hotkey");
        assert_eq!(hk["combo"]["keycode"], 8);
    }

    #[tokio::test]
    async fn protected_bundles_and_denied_grants_fail_closed() {
        let ctx = dry_ctx();
        let err = handle_method(
            "cua.click",
            json!({ "x": 10.0, "y": 10.0, "bundleId": "com.apple.KeychainAccess", "grantState": "allowed", "dryRun": true }),
            &ctx,
            "0.2.0",
        ).await.expect_err("must deny protected bundle");
        assert_eq!(err.code, -32021);
        assert!(err.message.contains("protected_bundle_denied"));

        let err2 = handle_method(
            "cua.type_text",
            json!({ "text": "secret", "bundleId": "com.example.App", "grantState": "denied", "dryRun": true }),
            &ctx,
            "0.2.0",
        ).await.expect_err("must deny explicitly denied app");
        assert_eq!(err2.code, -32021);

        let err3 = handle_method(
            "cua.click",
            json!({ "x": 10.0, "y": 10.0, "bundleId": "com.example.App", "dryRun": false }),
            &ctx,
            "0.2.0",
        ).await.expect_err("must require approval for ungranted live mutation");
        assert_eq!(err3.code, -32022);
    }

    #[test]
    fn geometry_clamping_and_hotkey_validation() {
        let b = DisplayBounds { display_id: 1, x: 100.0, y: 50.0, width: 800.0, height: 600.0 };
        let (pt, clamped) = clamp_to_display(Point2D { x: 20.0, y: 999.0 }, b).expect("clamp");
        assert!(clamped);
        assert_eq!(pt, Point2D { x: 100.0, y: 649.0 });
        assert!(clamp_to_display(Point2D { x: f64::NAN, y: 1.0 }, b).is_err());
        assert!(parse_key_combo(&["cmd".into()]).is_err());
        assert!(parse_key_combo(&["unknown_key_xyz".into()]).is_err());
    }
}
