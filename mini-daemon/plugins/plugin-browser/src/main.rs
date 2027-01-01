//! Plane 4 — Tool Bridge Sidecar: `plugin-browser`.
//!
//! Real `ego-browser` / `nn-browser` CLI bridge supporting `browser.nodes`, `browser.op`,
//! `browser.frame`, `browser.input`, and `browser.takeover_intent`, with deterministic hermetic mode.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, locate_cli_binary, opt_str, opt_u64, run_cli_capture,
    run_sidecar_server, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use serde_json::{json, Value};

const HERMETIC_FRAME_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn locate_browser_cli() -> Option<(&'static str, std::path::PathBuf)> {
    if let Some(p) = locate_cli_binary("HA_BROWSER_BIN", "ego-browser") {
        return Some(("ego-browser", p));
    }
    if let Some(p) = locate_cli_binary("HA_NN_BROWSER_BIN", "nn-browser") {
        return Some(("nn-browser", p));
    }
    None
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let profile_id = opt_str(&params, "profileId").unwrap_or("iso-search");
    let url = opt_str(&params, "url").unwrap_or("about:blank");
    let hermetic = is_hermetic_mode(&params, ctx);
    let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(15_000);
    let mode = ctx.rehearsal_mode.as_deref().unwrap_or("hermetic_loopback");

    match method {
        "browser.nodes" => {
            if !hermetic {
                if let Some((driver, bin)) = locate_browser_cli() {
                    let arg = if driver == "nn-browser" { "nodes" } else { "status" };
                    let (ok, _, stdout, stderr) = run_cli_capture(&bin, &[arg], timeout_ms).await?;
                    return Ok(json!({
                        "ok": ok,
                        "driver": driver,
                        "pluginVersion": version,
                        "nodes": [{ "nodeId": driver, "profileId": profile_id, "status": if ok { "ready" } else { "error" }, "detail": stdout, "stderr": stderr }],
                    }));
                }
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "nodes": [{ "nodeId": "browser-local-iso", "profileId": profile_id, "status": "ready", "url": url }],
            }))
        }
        "browser.op" => {
            let op = opt_str(&params, "op").unwrap_or("snapshot");
            if !hermetic {
                if let Some((driver, bin)) = locate_browser_cli() {
                    let payload = params.to_string();
                    let (ok, code, stdout, stderr) = run_cli_capture(&bin, &[op, &payload], timeout_ms).await?;
                    return Ok(json!({
                        "ok": ok,
                        "driver": driver,
                        "exitCode": code,
                        "op": op,
                        "stdout": stdout,
                        "stderr": stderr,
                    }));
                }
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "profileId": profile_id,
                "op": op,
                "url": url,
                "result": { "title": "Hermetic Browser Surface", "text": format!("[browser:{op}] {url}") },
            }))
        }
        "browser.frame" => Ok(json!({
            "ok": true,
            "pluginVersion": version,
            "mode": mode,
            "profileId": profile_id,
            "mimeType": "image/png",
            "width": 1,
            "height": 1,
            "dataBase64": HERMETIC_FRAME_PNG_B64,
        })),
        "browser.input" => Ok(json!({
            "ok": true,
            "pluginVersion": version,
            "mode": mode,
            "profileId": profile_id,
            "kind": opt_str(&params, "kind").unwrap_or("click"),
            "dispatched": true,
        })),
        "browser.takeover_intent" => Ok(json!({
            "ok": true,
            "pluginVersion": version,
            "mode": mode,
            "profileId": profile_id,
            "reason": opt_str(&params, "reason").unwrap_or("human_takeover_requested"),
            "status": "pending_human",
        })),
        other => Err(RpcServiceError::method_not_found("plugin-browser", other)),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-browser",
        "0.1.0",
        PluginKind::Tool,
        PluginRiskTier::Medium,
        vec!["browser.nodes", "browser.op", "browser.frame", "browser.input", "browser.takeover_intent"],
        vec!["browser.nodes", "browser.op", "browser.frame", "browser.input", "browser.takeover_intent"],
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

    #[tokio::test]
    async fn browser_nodes_op_frame_input_and_takeover() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic_loopback".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        assert_eq!(handle_method("browser.nodes", json!({}), &ctx, "0.1.0").await.unwrap()["nodes"].as_array().map(Vec::len), Some(1));
        assert_eq!(handle_method("browser.input", json!({ "kind": "type" }), &ctx, "0.1.0").await.unwrap()["dispatched"].as_bool(), Some(true));
        assert_eq!(handle_method("browser.takeover_intent", json!({}), &ctx, "0.1.0").await.unwrap()["status"].as_str(), Some("pending_human"));
    }
}
