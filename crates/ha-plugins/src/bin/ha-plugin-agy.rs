//! Standalone Sidecar binary for `ha-plugin-agy` (`execution_backend`, `medium`, `sidecar_uds`).

use ha_plugins::agy_backend::{
    agy_session_path, list_agy_models, probe_agy_model, resolve_agy_binary,
    resolve_agy_session_scope,
};
use ha_plugins::sidecar_server::{
    optional_str_param, require_str_param, rpc_internal_error, rpc_method_not_found,
    run_sidecar_uds_server, SidecarConfig, SidecarHandler, SidecarRpcFuture,
};
use serde_json::{json, Value};
use std::path::PathBuf;

const DEFAULT_PLUGIN_ID: &str = "ha-plugin-agy";
const DEFAULT_VERSION: &str = env!("CARGO_PKG_VERSION");

struct AgySidecarHandler;

impl SidecarHandler for AgySidecarHandler {
    fn handle<'a>(
        &'a self,
        cfg: &'a SidecarConfig,
        method: &'a str,
        params: Value,
    ) -> SidecarRpcFuture<'a> {
        Box::pin(async move {
            match ha_types::ExecutionBackendRpcMethod::parse_wire(method) {
                Some(ha_types::ExecutionBackendRpcMethod::Describe) => Ok(json!({
                    "ok": true,
                    "pluginId": cfg.plugin_id,
                    "version": cfg.version,
                    "kind": "execution_backend",
                    "riskTier": "medium",
                    "transport": "sidecar_uds",
                    "rehearsalMode": cfg.rehearsal_mode,
                    "capabilities": [
                        "backend.describe",
                        "backend.resolve_binary",
                        "backend.list_models",
                        "backend.clear_session",
                        "backend.invoke_probe"
                    ]
                })),
                Some(ha_types::ExecutionBackendRpcMethod::ResolveBinary) => match resolve_agy_binary() {
                    Ok(path) => Ok(json!({
                        "ok": true,
                        "binaryPath": path.display().to_string(),
                    })),
                    Err(err) => Err(rpc_internal_error(err)),
                },
                Some(ha_types::ExecutionBackendRpcMethod::ListModels) => {
                    if cfg.is_rehearsal_mode() {
                        return Ok(json!({
                            "ok": true,
                            "rehearsal": true,
                            "rehearsalMode": cfg.rehearsal_mode,
                            "models": ["gemini-2.5-pro", "gemini-2.5-flash"],
                        }));
                    }
                    let models = list_agy_models().await.map_err(rpc_internal_error)?;
                    Ok(json!({
                        "ok": true,
                        "rehearsal": false,
                        "models": models,
                    }))
                }
                Some(ha_types::ExecutionBackendRpcMethod::ClearSession) => {
                    let data_root = optional_str_param(&params, "dataDir")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| cfg.data_dir.clone());
                    let holder = optional_str_param(&params, "holder")
                        .or_else(|| optional_str_param(&params, "agentKey"))
                        .unwrap_or("rehearsal:explicit");
                    let task_id = optional_str_param(&params, "taskId").unwrap_or("default");
                    let has_parent = params
                        .get("hasParentTask")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let scope = resolve_agy_session_scope(holder, task_id, has_parent, None);
                    let session_path = agy_session_path(&data_root, scope);
                    let existed = if session_path.exists() {
                        std::fs::remove_file(&session_path).map_err(|e| {
                            rpc_internal_error(format!(
                                "failed to remove {}: {e}",
                                session_path.display()
                            ))
                        })?;
                        true
                    } else {
                        false
                    };
                    Ok(json!({
                        "ok": true,
                        "cleared": existed,
                        "sessionPath": session_path.display().to_string(),
                    }))
                }
                Some(ha_types::ExecutionBackendRpcMethod::InvokeProbe) => {
                    let model = require_str_param(&params, "model")?;
                    let effort = optional_str_param(&params, "effort");
                    if cfg.is_rehearsal_mode() {
                        return Ok(json!({
                            "ok": true,
                            "rehearsal": true,
                            "rehearsalMode": cfg.rehearsal_mode,
                            "pluginId": cfg.plugin_id,
                            "version": cfg.version,
                            "model": model,
                            "effort": effort,
                            "reply": "OK (rehearsal)",
                            "latencyMs": 0,
                        }));
                    }
                    let (reply, latency_ms) = probe_agy_model(model, effort)
                        .await
                        .map_err(rpc_internal_error)?;
                    Ok(json!({
                        "ok": true,
                        "rehearsal": false,
                        "pluginId": cfg.plugin_id,
                        "version": cfg.version,
                        "model": model,
                        "reply": reply,
                        "latencyMs": latency_ms,
                    }))
                }
                None => Err(rpc_method_not_found(method)),
            }
        })
    }
}

#[tokio::main]
async fn main() {
    let cfg = match SidecarConfig::from_env_and_args(DEFAULT_PLUGIN_ID, DEFAULT_VERSION) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[ha-plugin-agy] config error: {err}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run_sidecar_uds_server(cfg, AgySidecarHandler).await {
        eprintln!("[ha-plugin-agy] server error: {err}");
        std::process::exit(1);
    }
}
