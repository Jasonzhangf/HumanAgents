//! Plugin-plane forwarding routes (returning explicit `503 PLUGIN_UNAVAILABLE` when optional
//! plugins are disabled/removed), declarative hot-reload/rollback endpoints, plugin lifecycle
//! endpoints, WASM evaluation, `--ui-only` swap, and live mtime static UI serving.

use crate::plugin_host::SubmitUpgradeRequest;
use crate::runtime::MiniRuntime;
use crate::util::{atomic_write_ptr, log_warn, now_ms, read_ptr};
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use mini_config::{EventScope, PluginKind, PluginManifest, PluginRiskTier};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::time::Duration;

// @table:decisions object=PluginRpcErrorRule module=handlers_plugins
struct PluginRpcErrorRule {
    needle: &'static str,
    status: StatusCode,
    error_code: Option<&'static str>,
}

const PLUGIN_RPC_ERROR_STATUS_TABLE: &[PluginRpcErrorRule] = &[
    PluginRpcErrorRule {
        needle: "PLUGIN_UNAVAILABLE:",
        status: StatusCode::SERVICE_UNAVAILABLE,
        error_code: Some("PLUGIN_UNAVAILABLE"),
    },
    PluginRpcErrorRule {
        needle: "NOT_SUPPORTED_ON_HOST",
        status: StatusCode::NOT_IMPLEMENTED,
        error_code: Some("NOT_SUPPORTED_ON_HOST"),
    },
    PluginRpcErrorRule {
        needle: "sidecar error -32030",
        status: StatusCode::NOT_IMPLEMENTED,
        error_code: Some("NOT_SUPPORTED_ON_HOST"),
    },
    PluginRpcErrorRule {
        needle: "ANDROID_DEVICE_NOT_CONNECTED",
        status: StatusCode::SERVICE_UNAVAILABLE,
        error_code: Some("ANDROID_DEVICE_NOT_CONNECTED"),
    },
    PluginRpcErrorRule {
        needle: "sidecar error -32031",
        status: StatusCode::SERVICE_UNAVAILABLE,
        error_code: Some("ANDROID_DEVICE_NOT_CONNECTED"),
    },
];

fn map_plugin_rpc_error(plugin_id: &str, err: &str) -> (StatusCode, Json<Value>) {
    match appsdk_table_engine::find_rule(PLUGIN_RPC_ERROR_STATUS_TABLE, |r| err.contains(r.needle)) {
        Ok(Some(rule)) => (
            rule.status,
            Json(json!({
                "ok": false,
                "error": rule.error_code.unwrap_or(err),
                "pluginId": plugin_id,
                "message": err,
            })),
        ),
        _ => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "pluginId": plugin_id, "error": err })),
        ),
    }
}

pub(crate) async fn forward_plugin(
    rt: &MiniRuntime,
    plugin_id: &str,
    method: &str,
    params: Value,
) -> (StatusCode, Json<Value>) {
    match rt
        .plugins
        .call_rpc(plugin_id, method, params, Duration::from_secs(15))
        .await
    {
        Ok(val) => (StatusCode::OK, Json(json!({ "ok": true, "pluginId": plugin_id, "result": val }))),
        Err(err) => map_plugin_rpc_error(plugin_id, &err),
    }
}

// ---------------------------------------------------------------------------
// Declarative Hot-Reload & Rollback
// ---------------------------------------------------------------------------

pub async fn declarative_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(json!(rt.declarative.status()))
}

pub async fn declarative_reload(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    match rt.declarative.reload() {
        Ok(status) => {
            if let Err(err) = rt.sse.publish(
                "declarative.reloaded",
                EventScope::default(),
                &json!({ "version": status.active_version, "revision": status.revision }),
            ) {
                log_warn("publish declarative.reloaded sse", err);
            }
            (StatusCode::OK, Json(json!(status)))
        }
        Err(err) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "ok": false,
                "error": "DECLARATIVE_RELOAD_REJECTED",
                "message": err,
                "activeStatus": rt.declarative.status(),
            })),
        ),
    }
}

pub async fn declarative_rollback(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    match rt.declarative.rollback() {
        Ok(status) => (StatusCode::OK, Json(json!(status))),
        Err(err) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

// ---------------------------------------------------------------------------
// Forced Mechanical Rollback Control Plane
// ---------------------------------------------------------------------------

pub async fn rollback_force(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let target = body
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("kernel");
    let slot_dir = if target == "kernel" {
        rt.data_root().join("releases")
    } else if let Some(mod_id) = target.strip_prefix("module:") {
        rt.data_root().join("plugins").join(mod_id)
    } else if target == "declarative" {
        return declarative_rollback(State(rt)).await;
    } else {
        rt.data_root().join("plugins").join(target)
    };
    let lkg = match mini_rollback::flip_to_lkg(&slot_dir) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "ok": false, "error": e })),
            );
        }
    };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "target": target,
            "rolledBackTo": lkg,
            "tsMs": now_ms(),
        })),
    )
}

// ---------------------------------------------------------------------------
// Plugin Lifecycle Endpoints
// ---------------------------------------------------------------------------

pub async fn list_plugins(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(rt.plugins.list_plugins_json())
}

pub async fn plugin_stage(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    // Support WASM staging from `wasmPath`.
    if let Some(wasm_path) = body.get("wasmPath").and_then(Value::as_str) {
        let version = body
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("1.0.0");
        let activate = body.get("activate").and_then(Value::as_bool).unwrap_or(true);
        let mark_lkg = body.get("markLkg").and_then(Value::as_bool).unwrap_or(false);
        let bytes = match fs::read(wasm_path) {
            Ok(b) => b,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("read wasmPath failed: {e}") })),
                );
            }
        };
        return match rt
            .plugins
            .wasm
            .install_version(&id, version, &bytes, activate, mark_lkg)
        {
            Ok(abi) => {
                if let Err(err) = rt.plugins.record_staged_entry(
                    &id,
                    version,
                    PluginKind::WasmOperator,
                    PluginRiskTier::Low,
                ) {
                    log_warn("record staged wasm entry", err);
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "pluginId": id,
                        "version": version,
                        "abi": abi,
                        "slot": rt.plugins.wasm.slot_status(&id),
                    })),
                )
            }
            Err(e) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "ok": false, "error": e })),
            ),
        };
    }

    // Support Sidecar staging from `manifest` + `binaryPath`.
    if let (Some(manifest_val), Some(bin_path)) = (
        body.get("manifest"),
        body.get("binaryPath").and_then(Value::as_str),
    ) {
        let manifest: PluginManifest = match serde_json::from_value(manifest_val.clone()) {
            Ok(m) => m,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("invalid manifest: {e}") })),
                );
            }
        };
        let extra_env: BTreeMap<String, String> = body
            .get("env")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let required_caps: Vec<String> = body
            .get("requiredCapabilities")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        return match rt
            .plugins
            .stage_and_activate_sidecar(manifest, Path::new(bin_path), &extra_env, &required_caps)
            .await
        {
            Ok(res) => (StatusCode::OK, Json(res)),
            Err(err) => {
                let code = if err.starts_with("INCOMPATIBLE_PLUGIN:") {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                };
                (code, Json(json!({ "ok": false, "error": err })))
            }
        };
    }

    // Minimal declarative metadata staging fallback.
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0");
    match rt.plugins.record_staged_entry(
        &id,
        version,
        PluginKind::Tool,
        PluginRiskTier::Low,
    ) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "pluginId": id, "version": version, "status": "staged" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

pub async fn plugin_rehearse(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0");
    let det_ok = body
        .get("deterministicChecksPassed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let e2e_ok = body
        .get("e2eTaskPassed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match rt.plugins.upgrade.record_rehearsal_receipt(
        &id,
        version,
        PluginKind::Tool,
        PluginRiskTier::Low,
        det_ok,
        e2e_ok,
        0,
        12,
        format!("Rehearsal executed for {id}@{version}"),
    ) {
        Ok(receipt) => (StatusCode::OK, Json(json!({ "ok": true, "receipt": receipt }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

pub async fn plugin_promote(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0");
    let slot_dir = rt.data_root().join("plugins").join(&id);
    if let Ok(Some(cur)) = read_ptr(&slot_dir.join("active.ptr")) {
        if cur != version {
            if let Err(e) = atomic_write_ptr(&slot_dir.join("lkg.ptr"), &cur) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": e })),
                );
            }
        }
    }
    if let Err(e) = atomic_write_ptr(&slot_dir.join("active.ptr"), version) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "pluginId": id, "activeVersion": version })),
    )
}

fn json_result_response(res: Result<Value, String>) -> (StatusCode, Json<Value>) {
    match res {
        Ok(val) => (StatusCode::OK, Json(val)),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

pub async fn plugin_rollback(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    json_result_response(rt.plugins.rollback_plugin(&id).await)
}

pub async fn plugin_unload(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    json_result_response(rt.plugins.unload_plugin(&id).await)
}

fn json_field_as_payload(body: &Value, key: &str) -> String {
    body.get(key)
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| "{}".to_string())
}

pub async fn plugin_wasm_eval(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let table = json_field_as_payload(&body, "table");
    let input = json_field_as_payload(&body, "input");
    let version_override = body.get("version").and_then(Value::as_str);
    let max_failures = body
        .get("maxFailures")
        .and_then(Value::as_u64)
        .map(|n| n as u32)
        .unwrap_or(2);
    match rt.plugins.wasm.eval_slot(
        &id,
        version_override,
        table.as_bytes(),
        input.as_bytes(),
        max_failures,
    ) {
        Ok(res) => {
            let status = if res.ok {
                StatusCode::OK
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            (
                status,
                Json(json!({
                    "eval": res,
                    "slot": rt.plugins.wasm.slot_status(&id),
                })),
            )
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

pub async fn plugin_rpc(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("plugin.health")
        .to_string();
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    forward_plugin(&rt, &id, &method, params).await
}

pub async fn upgrade_submit(
    State(rt): State<Arc<MiniRuntime>>,
    Json(req): Json<SubmitUpgradeRequest>,
) -> (StatusCode, Json<Value>) {
    match rt.plugins.upgrade.submit_request(req) {
        Ok(entry) => (StatusCode::CREATED, Json(json!({ "ok": true, "entry": entry }))),
        Err(err) if err.starts_with("FORBIDDEN_GATE1") => (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": err })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

pub async fn upgrade_decide(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(request_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let actor = body.get("actor").and_then(Value::as_str).unwrap_or("");
    let channel = body.get("channel").and_then(Value::as_str).unwrap_or("");
    let approve = body.get("approve").and_then(Value::as_bool).unwrap_or(false);
    let reason = body.get("reason").and_then(Value::as_str).map(ToOwned::to_owned);
    match rt
        .plugins
        .upgrade
        .decide_request(&request_id, actor, channel, approve, reason)
    {
        Ok(entry) => (StatusCode::OK, Json(json!({ "ok": true, "entry": entry }))),
        Err(err) if err.starts_with("FORBIDDEN_GATE2") => (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": err })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

pub async fn ui_swap(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let Some(source_dir) = body.get("sourceDir").and_then(Value::as_str) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "missing `sourceDir`" })),
        );
    };
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("ui-1");
    match rt.plugins.upgrade.swap_ui_bundle(Path::new(source_dir), version) {
        Ok(receipt) => (StatusCode::OK, Json(json!(receipt))),
        Err(e) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

// ---------------------------------------------------------------------------
// Optional Plugin-Plane Routes (strict 503 PLUGIN_UNAVAILABLE when absent)
// ---------------------------------------------------------------------------

pub async fn qqbot_inbound(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-qqbot", "channel.inbound", body).await
}

pub async fn patrol_status(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-patrol", "patrol.status", json!({})).await
}

pub async fn telemetry_snapshot(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-telemetry", "telemetry.collect", json!({})).await
}

pub async fn telemetry_modules(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-telemetry", "telemetry.modules", json!({})).await
}

pub async fn telemetry_history(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-telemetry", "telemetry.history", json!({})).await
}

pub async fn telemetry_storage(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-telemetry", "telemetry.storage_status", json!({})).await
}

pub async fn browser_nodes(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-browser", "browser.nodes", json!({})).await
}

pub async fn zterm_machines(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-zterm", "zterm.machines", json!({})).await
}

pub async fn mcp_list(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-mcp", "mcp.list", json!({})).await
}

pub async fn vscreen_status(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-cua", "vscreen.status", json!({})).await
}

pub async fn android_status(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-cua", "android.status", json!({ "platform": "android" })).await
}

pub async fn skills_list(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let roles: Vec<String> = rt
        .declarative
        .snapshot()
        .bundle
        .role_prompts
        .keys()
        .cloned()
        .collect();
    let skills = crate::builtin_skills::list_skills_json(rt.data_root());
    Json(json!({ "ok": true, "skills": skills, "count": skills.len(), "rolePrompts": roles }))
}

const DISALLOWED_SAFETY_MODES: &[&str] = &["off", "disabled", "none", "unrestricted"];

fn default_safety_guard_config() -> Value {
    json!({
        "enabled": true,
        "mode": "host_redline_only",
        "hostRedlineEnforced": true,
    })
}

fn normalize_safety_guard(cfg: &mut Value) {
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
        obj.insert("hostRedlineEnforced".to_string(), json!(true));
        obj.entry("enabled".to_string()).or_insert_with(|| json!(true));
        obj.entry("mode".to_string())
            .or_insert_with(|| json!("host_redline_only"));
    }
}

pub async fn safety_guard_status(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let settings = super::op_kernel_handlers::load_settings_obj(&rt);
    let mut cfg = settings
        .get("safetyGuard")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(default_safety_guard_config);
    normalize_safety_guard(&mut cfg);
    Json(cfg)
}

pub async fn safety_guard_update(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let Some(patch) = body.as_object() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "SAFETY_GUARD_BODY_MUST_BE_OBJECT" })),
        );
    };
    let disables_redline = patch.get("hostRedlineEnforced").and_then(Value::as_bool) == Some(false)
        || patch.get("enabled").and_then(Value::as_bool) == Some(false)
        || patch
            .get("mode")
            .and_then(Value::as_str)
            .is_some_and(|m| DISALLOWED_SAFETY_MODES.contains(&m.trim().to_ascii_lowercase().as_str()));
    if disables_redline {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "HOST_REDLINE_IMMUTABLE",
                "message": "host redline protection cannot be disabled",
            })),
        );
    }
    let mut next_out = Value::Null;
    if let Err(e) = rt.store.update_runtime_settings_locked(|settings| {
        let mut next = settings
            .get("safetyGuard")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(default_safety_guard_config);
        if let Some(obj) = next.as_object_mut() {
            for (k, v) in patch {
                if k != "ok" {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
        normalize_safety_guard(&mut next);
        if let Some(obj) = next.as_object_mut() {
            obj.remove("ok");
        }
        settings.insert("safetyGuard".to_string(), next.clone());
        next_out = next;
    }) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        );
    }
    normalize_safety_guard(&mut next_out);
    (StatusCode::OK, Json(next_out))
}

// ---------------------------------------------------------------------------
// Live mtime-aware Static UI Serving (supports zero-restart `--ui-only` swap)
// ---------------------------------------------------------------------------

pub async fn serve_static_ui(State(rt): State<Arc<MiniRuntime>>, uri: Uri) -> Response {
    let Some(root) = rt.resolved_ui_root() else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "UI_ROOT_NOT_CONFIGURED" })),
        )
            .into_response();
    };
    let req_path = uri.path().trim_start_matches('/');
    let rel = if req_path.is_empty() {
        "index.html"
    } else {
        req_path
    };
    if rel.contains("..") {
        return (StatusCode::BAD_REQUEST, "invalid path").into_response();
    }
    let mut target = root.join(rel);
    if !target.is_file() {
        let v2_candidate = root.join("v2").join(rel);
        if v2_candidate.is_file() {
            target = v2_candidate;
        } else {
            target = resolve_ui_index(&root);
        }
    }
    match fs::read(&target) {
        Ok(bytes) => {
            let mime = crate::util::guess_mime(&target);
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "UI_ASSET_NOT_FOUND" })),
        )
            .into_response(),
    }
}

/// Resolve the active UI entrypoint, supporting both flat `<root>/index.html`
/// and versioned `<root>/v2/index.html` (`~/.humanagent/ui/v2/`).
pub fn resolve_ui_index(root: &Path) -> PathBuf {
    let flat = root.join("index.html");
    if flat.is_file() {
        flat
    } else {
        let v2 = root.join("v2").join("index.html");
        if v2.is_file() { v2 } else { flat }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_plugin_rpc_error_maps_cua_and_unavailable_codes_honestly() {
        let (st, Json(b)) = map_plugin_rpc_error("plugin-cua", "PLUGIN_UNAVAILABLE: missing");
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(b["error"], "PLUGIN_UNAVAILABLE");

        let (st, Json(b)) = map_plugin_rpc_error("plugin-cua", "NOT_SUPPORTED_ON_HOST: macos only");
        assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(b["error"], "NOT_SUPPORTED_ON_HOST");

        let (st, Json(b)) = map_plugin_rpc_error("plugin-cua", "sidecar error -32030");
        assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(b["error"], "NOT_SUPPORTED_ON_HOST");

        let (st, Json(b)) = map_plugin_rpc_error("plugin-cua", "ANDROID_DEVICE_NOT_CONNECTED: no adb");
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(b["error"], "ANDROID_DEVICE_NOT_CONNECTED");

        let (st, Json(b)) = map_plugin_rpc_error("plugin-cua", "sidecar error -32031");
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(b["error"], "ANDROID_DEVICE_NOT_CONNECTED");

        let (st, _) = map_plugin_rpc_error("plugin-cua", "unexpected transport failure");
        assert_eq!(st, StatusCode::BAD_GATEWAY);
    }
}
