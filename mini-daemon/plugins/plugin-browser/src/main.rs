//! Plane 4 — Thin CLI Bridge Sidecar: `plugin-browser`.
//!
//! Wraps the `nn browser` / `nn-browser` CLI (`HA_NN_BIN` -> `~/.local/bin/nn` -> `PATH/nn` and
//! `HA_NN_BROWSER_BIN` -> `~/.local/bin/nn-browser` -> `PATH/nn-browser`) with mandatory isolated
//! `profileId` guard (rejecting empty, `Default`, `Profile 1`, `personal`, `system`, `user`)
//! and strict ban on `--db-path` / `dbPath` in production calls.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, locate_cli_binary, opt_bool, opt_str, opt_u64,
    run_cli_capture, run_sidecar_server, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const HERMETIC_FRAME_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

const DISALLOWED_PROFILES: &[&str] = &[
    "default",
    "profile 1",
    "profile1",
    "personal",
    "system",
    "user",
];

fn locate_local_bin(env_key: &str, name: &str) -> Option<PathBuf> {
    if let Some(p) = locate_cli_binary(env_key, name) {
        return Some(p);
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local").join("bin").join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn reject_db_path(params: &Value) -> Result<(), RpcServiceError> {
    if params.get("dbPath").is_some()
        || params.get("db_path").is_some()
        || params.get("--db-path").is_some()
    {
        return Err(RpcServiceError::new(
            -32005,
            "passing `dbPath`/`--db-path` is forbidden in production plugin-browser calls",
        ));
    }
    Ok(())
}

fn validate_isolated_profile(profile_id: Option<&str>) -> Result<String, RpcServiceError> {
    let raw = profile_id.unwrap_or("").trim();
    if raw.is_empty() {
        return Err(RpcServiceError::new(
            -32004,
            "missing required isolated `profileId`",
        ));
    }
    let lower = raw.to_ascii_lowercase();
    if DISALLOWED_PROFILES.iter().any(|bad| *bad == lower) {
        return Err(RpcServiceError::new(
            -32004,
            format!("disallowed non-isolated profileId `{raw}`"),
        ));
    }
    Ok(raw.to_string())
}

async fn run_cli_json(bin: &Path, args: &[String], timeout_ms: u64) -> Result<Value, RpcServiceError> {
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (ok, exit_code, stdout, stderr) = run_cli_capture(bin, &arg_refs, timeout_ms).await?;
    let data = if stdout.is_empty() {
        Value::Null
    } else {
        serde_json::from_str::<Value>(&stdout).unwrap_or_else(|_| json!({ "raw": stdout }))
    };
    Ok(json!({
        "ok": ok,
        "exitCode": exit_code,
        "binary": bin.display().to_string(),
        "args": args,
        "stderr": stderr,
        "data": data,
    }))
}

async fn run_nn_browser_op(op: &str, payload: &Value, timeout_ms: u64) -> Result<Value, RpcServiceError> {
    let bin = locate_local_bin("HA_NN_BIN", "nn").ok_or_else(|| {
        RpcServiceError::internal("`nn` CLI not found (set HA_NN_BIN or install ~/.local/bin/nn)")
    })?;
    let encoded = serde_json::to_string(payload)
        .map_err(|e| RpcServiceError::internal(format!("serialize payload failed: {e}")))?;
    let args = vec!["browser".to_string(), op.to_string(), encoded];
    run_cli_json(&bin, &args, timeout_ms).await
}

#[derive(Clone, Copy)]
enum BrowserMethod {
    Search,
    Read,
    ExtractItems,
    ReachText,
    Trace,
    TelemetrySummary,
    Nodes,
    Op,
    Frame,
    Input,
    TakeoverIntent,
}

// @table:protocols object=BrowserMethod module=plugin_browser dir=in
const BROWSER_METHOD_TABLE: &[(&str, BrowserMethod)] = &[
    ("browser.search", BrowserMethod::Search),
    ("browser.read", BrowserMethod::Read),
    ("browser.extract_items", BrowserMethod::ExtractItems),
    ("browser.reach_text", BrowserMethod::ReachText),
    ("browser.trace", BrowserMethod::Trace),
    ("browser.telemetry_summary", BrowserMethod::TelemetrySummary),
    ("browser.nodes", BrowserMethod::Nodes),
    ("browser.op", BrowserMethod::Op),
    ("browser.frame", BrowserMethod::Frame),
    ("browser.input", BrowserMethod::Input),
    ("browser.takeover_intent", BrowserMethod::TakeoverIntent),
];

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    reject_db_path(&params)?;
    let hermetic = is_hermetic_mode(&params, ctx);
    let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(60_000);
    let mode = if hermetic {
        ctx.rehearsal_mode.as_deref().unwrap_or("hermetic")
    } else {
        "live"
    };
    let Some((_, action)) = plugin_common::find_rule(BROWSER_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("browser method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-browser", method));
    };

    match action {
        BrowserMethod::Search => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId"))?;
            if let Some(query) = opt_str(&params, "query") {
                let engine = opt_str(&params, "engine").unwrap_or("bing");
                if hermetic {
                    return Ok(json!({
                        "ok": true,
                        "pluginVersion": version,
                        "mode": mode,
                        "profileId": profile_id,
                        "engine": engine,
                        "query": query,
                        "items": [],
                    }));
                }
                let bin = locate_local_bin("HA_NN_BROWSER_BIN", "nn-browser").ok_or_else(|| {
                    RpcServiceError::internal("`nn-browser` CLI not found (set HA_NN_BROWSER_BIN)")
                })?;
                let mut args = vec![
                    "search".to_string(),
                    "--engine".to_string(),
                    engine.to_string(),
                    "--query".to_string(),
                    query.to_string(),
                ];
                if let Some(top) = opt_u64(&params, "top") {
                    args.push("--top".to_string());
                    args.push(top.to_string());
                }
                if let Some(read_top) = opt_u64(&params, "readTop") {
                    args.push("--read-top".to_string());
                    args.push(read_top.to_string());
                }
                if opt_bool(&params, "followNextPage").unwrap_or(false) {
                    args.push("--follow-next-page".to_string());
                }
                if opt_bool(&params, "compact").unwrap_or(true) {
                    args.push("--compact".to_string());
                }
                return run_cli_json(&bin, &args, timeout_ms).await;
            }
            let url = opt_str(&params, "url")
                .ok_or_else(|| RpcServiceError::invalid_params("browser.search requires `query` or `url`"))?;
            if hermetic {
                return Ok(json!({ "ok": true, "mode": mode, "profileId": profile_id, "url": url, "items": [] }));
            }
            let payload = json!({
                "profileId": profile_id,
                "url": url,
                "targetCount": opt_u64(&params, "targetCount").unwrap_or(20),
                "followNextPage": opt_bool(&params, "followNextPage").unwrap_or(false),
            });
            run_nn_browser_op("extract_items", &payload, timeout_ms).await
        }
        BrowserMethod::Read => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId"))?;
            let url = opt_str(&params, "url")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `url`"))?;
            if hermetic {
                return Ok(json!({
                    "ok": true,
                    "pluginVersion": version,
                    "mode": mode,
                    "profileId": profile_id,
                    "url": url,
                    "text": format!("[browser:read] {url}"),
                }));
            }
            let bin = locate_local_bin("HA_NN_BROWSER_BIN", "nn-browser").ok_or_else(|| {
                RpcServiceError::internal("`nn-browser` CLI not found (set HA_NN_BROWSER_BIN)")
            })?;
            let mut args = vec!["read".to_string(), "--url".to_string(), url.to_string()];
            if let Some(max_chars) = opt_u64(&params, "maxChars") {
                args.push("--max-chars".to_string());
                args.push(max_chars.to_string());
            }
            if let Some(max_steps) = opt_u64(&params, "maxSteps") {
                args.push("--max-steps".to_string());
                args.push(max_steps.to_string());
            }
            run_cli_json(&bin, &args, timeout_ms).await
        }
        BrowserMethod::ExtractItems => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId"))?;
            let url = opt_str(&params, "url")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `url`"))?;
            if hermetic {
                return Ok(json!({
                    "ok": true,
                    "pluginVersion": version,
                    "mode": mode,
                    "profileId": profile_id,
                    "url": url,
                    "items": [],
                }));
            }
            let mut payload = json!({ "profileId": profile_id, "url": url });
            if let Some(tc) = opt_u64(&params, "targetCount") {
                payload["targetCount"] = json!(tc);
            }
            if let Some(ms) = opt_u64(&params, "maxSteps") {
                payload["maxSteps"] = json!(ms);
            }
            if let Some(fnxt) = opt_bool(&params, "followNextPage") {
                payload["followNextPage"] = json!(fnxt);
            }
            run_nn_browser_op("extract_items", &payload, timeout_ms).await
        }
        BrowserMethod::ReachText => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId"))?;
            let url = opt_str(&params, "url")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `url`"))?;
            let expected = opt_str(&params, "expectedValue")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `expectedValue`"))?;
            if hermetic {
                return Ok(json!({
                    "ok": true,
                    "pluginVersion": version,
                    "mode": mode,
                    "profileId": profile_id,
                    "url": url,
                    "expectedValue": expected,
                    "reached": true,
                }));
            }
            let mut payload = json!({
                "profileId": profile_id,
                "url": url,
                "expectedValue": expected,
            });
            if let Some(ms) = opt_u64(&params, "maxSteps") {
                payload["maxSteps"] = json!(ms);
            }
            run_nn_browser_op("reach_text", &payload, timeout_ms).await
        }
        BrowserMethod::Trace => {
            if let Some(pid) = opt_str(&params, "profileId") {
                validate_isolated_profile(Some(pid))?;
            }
            let run_id = opt_str(&params, "runId")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `runId`"))?;
            if hermetic {
                return Ok(json!({ "ok": true, "mode": mode, "runId": run_id, "steps": [] }));
            }
            let mut payload = json!({ "runId": run_id });
            if let Some(items) = opt_bool(&params, "items") {
                payload["items"] = json!(items);
            }
            run_nn_browser_op("trace", &payload, timeout_ms).await
        }
        BrowserMethod::TelemetrySummary => {
            if let Some(pid) = opt_str(&params, "profileId") {
                validate_isolated_profile(Some(pid))?;
            }
            if hermetic {
                return Ok(json!({ "ok": true, "mode": mode, "summary": {} }));
            }
            let bin = locate_local_bin("HA_NN_BROWSER_BIN", "nn-browser").ok_or_else(|| {
                RpcServiceError::internal("`nn-browser` CLI not found (set HA_NN_BROWSER_BIN)")
            })?;
            let mut args = vec!["telemetry".to_string(), "summary".to_string()];
            if let Some(hours) = opt_u64(&params, "sinceHours") {
                args.push("--since-hours".to_string());
                args.push(hours.to_string());
            }
            if let Some(caller) = opt_str(&params, "caller") {
                args.push("--caller".to_string());
                args.push(caller.to_string());
            }
            run_cli_json(&bin, &args, timeout_ms).await
        }
        BrowserMethod::Nodes => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId").or(Some("iso-search")))?;
            if hermetic {
                return Ok(json!({
                    "ok": true,
                    "pluginVersion": version,
                    "mode": mode,
                    "nodes": [{ "nodeId": "browser-local-iso", "profileId": profile_id, "status": "ready" }],
                }));
            }
            let bin = locate_local_bin("HA_NN_BIN", "nn").ok_or_else(|| {
                RpcServiceError::internal("`nn` CLI not found (set HA_NN_BIN or install ~/.local/bin/nn)")
            })?;
            let res = run_cli_json(
                &bin,
                &["browser".to_string(), "doctor".to_string(), json!({ "profileId": profile_id }).to_string()],
                timeout_ms,
            )
            .await?;
            Ok(json!({
                "ok": res["ok"],
                "driver": "nn",
                "mode": mode,
                "pluginVersion": version,
                "nodes": [{ "nodeId": "nn-browser", "profileId": profile_id, "status": if res["ok"].as_bool() == Some(true) { "ready" } else { "error" }, "detail": res["data"] }],
            }))
        }
        BrowserMethod::Op => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId").or(Some("iso-search")))?;
            let op = opt_str(&params, "op").unwrap_or("doctor");
            if !hermetic {
                let mut payload = params.clone();
                payload["profileId"] = json!(profile_id);
                return run_nn_browser_op(op, &payload, timeout_ms).await;
            }
            Ok(json!({ "ok": true, "mode": mode, "profileId": profile_id, "op": op }))
        }
        BrowserMethod::Frame => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId").or(Some("iso-search")))?;
            if !hermetic {
                return Err(RpcServiceError::new(
                    -32030,
                    "NOT_SUPPORTED_ON_HOST: live browser frame streaming is unavailable without a frame backend",
                ));
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "profileId": profile_id,
                "mimeType": "image/png",
                "width": 1,
                "height": 1,
                "dataBase64": HERMETIC_FRAME_PNG_B64,
            }))
        }
        BrowserMethod::Input => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId").or(Some("iso-search")))?;
            let kind = opt_str(&params, "kind").unwrap_or("click");
            if !hermetic {
                let mut payload = params.clone();
                payload["profileId"] = json!(profile_id);
                payload["kind"] = json!(kind);
                return run_nn_browser_op("input", &payload, timeout_ms).await;
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "profileId": profile_id,
                "kind": kind,
                "dispatched": true,
            }))
        }
        BrowserMethod::TakeoverIntent => {
            let profile_id = validate_isolated_profile(opt_str(&params, "profileId").or(Some("iso-search")))?;
            let reason = opt_str(&params, "reason").unwrap_or("human_takeover_requested");
            if !hermetic {
                let mut payload = params.clone();
                payload["profileId"] = json!(profile_id);
                payload["reason"] = json!(reason);
                return run_nn_browser_op("takeover_intent", &payload, timeout_ms).await;
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "mode": mode,
                "profileId": profile_id,
                "reason": reason,
                "status": "pending_human",
            }))
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-browser",
        "0.2.0",
        PluginKind::Tool,
        PluginRiskTier::Medium,
        vec![
            "browser.search", "browser.read", "browser.extract_items",
            "browser.reach_text", "browser.trace", "browser.telemetry_summary",
            "browser.nodes", "browser.op", "browser.frame", "browser.input", "browser.takeover_intent",
        ],
        vec![
            "browser.search", "browser.read", "browser.extract_items",
            "browser.reach_text", "browser.trace", "browser.telemetry_summary",
            "browser.nodes", "browser.op", "browser.frame", "browser.input", "browser.takeover_intent",
        ],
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
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    #[tokio::test]
    async fn browser_profile_guard_db_path_ban_and_fake_cli() {
        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-browser-test-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("cleanup stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let fake_cli = tmp.join("fake-nn.sh");
        let script = r#"#!/bin/sh
python3 -c '
import json, sys
print(json.dumps({"ok": True, "argv": sys.argv[1:]}))
' "$@"
"#;
        std::fs::write(&fake_cli, script).expect("write fake nn");
        let mut perms = std::fs::metadata(&fake_cli).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_cli, perms).expect("chmod");
        std::env::set_var("HA_NN_BIN", &fake_cli);
        std::env::set_var("HA_NN_BROWSER_BIN", &fake_cli);

        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };

        // Guard rejects empty, Default, Profile 1, and dbPath.
        for bad in ["", "Default", "Profile 1", "personal"] {
            assert!(handle_method(
                "browser.extract_items",
                json!({ "profileId": bad, "url": "https://example.com" }),
                &ctx,
                "0.2.0",
            )
            .await
            .is_err());
        }
        assert!(handle_method(
            "browser.reach_text",
            json!({ "profileId": "iso-search", "url": "https://example.com", "expectedValue": "Example", "dbPath": "/Volumes/extension/tmp/humanagent/forbidden.sqlite" }),
            &ctx,
            "0.2.0",
        )
        .await
        .is_err());

        let search = handle_method(
            "browser.search",
            json!({ "profileId": "iso-search", "engine": "bing", "query": "rust async", "top": 5 }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("search");
        assert_eq!(search["data"]["argv"], json!(["search", "--engine", "bing", "--query", "rust async", "--top", "5", "--compact"]));
        assert!(!search["args"].to_string().contains("db-path"));

        let read = handle_method(
            "browser.read",
            json!({ "profileId": "iso-search", "url": "https://example.com", "maxChars": 2000 }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("read");
        assert_eq!(read["data"]["argv"], json!(["read", "--url", "https://example.com", "--max-chars", "2000"]));

        let extract = handle_method(
            "browser.extract_items",
            json!({ "profileId": "iso-search", "url": "https://example.com", "targetCount": 10 }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("extract_items");
        assert_eq!(extract["args"][0].as_str(), Some("browser"));
        assert_eq!(extract["args"][1].as_str(), Some("extract_items"));

        let reach = handle_method(
            "browser.reach_text",
            json!({ "profileId": "iso-search", "url": "https://example.com", "expectedValue": "Example" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("reach_text");
        assert_eq!(reach["args"][1].as_str(), Some("reach_text"));

        let trace = handle_method(
            "browser.trace",
            json!({ "runId": "run-abc", "items": true }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("trace");
        assert_eq!(trace["args"][1].as_str(), Some("trace"));

        let tel = handle_method(
            "browser.telemetry_summary",
            json!({ "sinceHours": 24, "caller": "humanagent" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("telemetry_summary");
        assert_eq!(tel["data"]["argv"], json!(["telemetry", "summary", "--since-hours", "24", "--caller", "humanagent"]));

        // Live browser.frame must NOT leak hermetic 1x1 PNG stub.
        let frame_err = handle_method("browser.frame", json!({ "profileId": "iso-search" }), &ctx, "0.2.0")
            .await
            .expect_err("live browser.frame must fail honestly");
        assert!(frame_err.message.contains("NOT_SUPPORTED_ON_HOST"));

        // Live browser.input and browser.takeover_intent forward to real nn CLI (not fake ok).
        let input_res = handle_method(
            "browser.input",
            json!({ "profileId": "iso-search", "kind": "click", "x": 10, "y": 20 }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("browser.input forwarded");
        assert_eq!(input_res["args"][1].as_str(), Some("input"));

        let takeover_res = handle_method(
            "browser.takeover_intent",
            json!({ "profileId": "iso-search", "reason": "captcha" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("browser.takeover_intent forwarded");
        assert_eq!(takeover_res["args"][1].as_str(), Some("takeover_intent"));

        // Hermetic mode still serves deterministic mock payloads with explicit mode label.
        let hermetic_ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let hermetic_frame = handle_method("browser.frame", json!({ "profileId": "iso-search" }), &hermetic_ctx, "0.2.0")
            .await
            .expect("hermetic frame");
        assert_eq!(hermetic_frame["mode"], "hermetic");
        assert_eq!(hermetic_frame["mimeType"], "image/png");

        // Live browser.nodes must NOT leak browser-local-iso stub when nn binary is missing.
        let orig_path = std::env::var_os("PATH");
        let orig_home = std::env::var_os("HOME");
        std::env::set_var("HA_NN_BIN", tmp.join("missing-nn"));
        std::env::set_var("PATH", &tmp);
        std::env::set_var("HOME", &tmp);
        let nodes_err = handle_method("browser.nodes", json!({ "profileId": "iso-search" }), &ctx, "0.2.0").await;
        assert!(nodes_err.is_err(), "live browser.nodes must error when nn is missing");
        match orig_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        match orig_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }

        std::env::remove_var("HA_NN_BIN");
        std::env::remove_var("HA_NN_BROWSER_BIN");
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
