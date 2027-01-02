//! Plane 2 — Execution Backend Sidecar: `plugin-agy`.
//!
//! Real `tokio::process::Command` AGY CLI runner supporting binary discovery, `cwd`,
//! readonly/turbo flags, conversation resume, live NDJSON streaming (`emit_stream_delta`),
//! usage extraction, and drain/cancel abort — alongside deterministic hermetic mode.

mod cli;
mod stream;

use cli::{list_agy_models, resolve_agy_binary};
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, opt_str, opt_u64, run_sidecar_server, FnSidecarService,
    RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Value};
use stream::run_agy_turn;

#[derive(Clone, Copy)]
enum AgyMethod {
    Status,
    Capabilities,
    ListModels,
    ClearSession,
    StreamStep,
    Probe,
    Complete,
}

// @table:protocols object=AgyMethod module=plugin_agy dir=in protocol=plugin_agy
const AGY_METHOD_TABLE: &[(&str, AgyMethod)] = &[
    ("backend.status", AgyMethod::Status),
    ("backend.capabilities", AgyMethod::Capabilities),
    ("backend.list_models", AgyMethod::ListModels),
    ("backend.clear_session", AgyMethod::ClearSession),
    ("backend.stream_step", AgyMethod::StreamStep),
    ("backend.probe", AgyMethod::Probe),
    ("backend.complete", AgyMethod::Complete),
    ("llm.complete", AgyMethod::Complete),
    ("llm.stream", AgyMethod::Complete),
];

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let prompt_mode = opt_str(&params, "promptMode").unwrap_or("humanagent");
    let Some((_, action)) = plugin_common::find_rule(AGY_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("agy method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-agy", method));
    };

    match action {
        AgyMethod::Status => {
            let bin = resolve_agy_binary().ok();
            Ok(json!({
                "ok": true,
                "backend": "agy",
                "pluginVersion": version,
                "protocol": "cli-bridge-v1",
                "promptMode": prompt_mode,
                "binaryPath": bin.as_ref().map(|p| p.display().to_string()),
                "binaryAvailable": bin.is_some(),
                "hermeticMode": is_hermetic_mode(&params, ctx),
                "rehearsalMode": ctx.rehearsal_mode,
            }))
        }
        AgyMethod::Capabilities => Ok(json!({
            "backend": "agy",
            "pluginVersion": version,
            "streaming": true,
            "multiTurnSession": true,
            "conversationResume": true,
            "promptModes": ["humanagent", "native"],
            "toolBridge": true,
            "hermeticMode": true,
            "models": ["gemini-2.5-pro", "gemini-2.5-flash", "agy-default"],
        })),
        AgyMethod::ListModels => {
            if is_hermetic_mode(&params, ctx) {
                return Ok(json!({
                    "ok": true,
                    "backend": "agy",
                    "source": "hermetic",
                    "models": ["gemini-2.5-pro", "gemini-2.5-flash"],
                }));
            }
            let models = list_agy_models(opt_u64(&params, "timeoutMs").unwrap_or(15_000)).await?;
            Ok(json!({ "ok": true, "backend": "agy", "source": "agy-cli", "models": models }))
        }
        AgyMethod::ClearSession => Ok(json!({
            "ok": true,
            "backend": "agy",
            "sessionId": opt_str(&params, "sessionId").or_else(|| opt_str(&params, "conversationId")).unwrap_or("default"),
            "cleared": true,
        })),
        AgyMethod::StreamStep => {
            let prompt = opt_str(&params, "prompt").unwrap_or("");
            let step = opt_u64(&params, "step").unwrap_or(0) as usize;
            let tokens: Vec<&str> = prompt.split_whitespace().collect();
            let (delta, done) = if step < tokens.len() {
                (tokens[step].to_string(), step + 1 >= tokens.len())
            } else {
                (String::new(), true)
            };
            Ok(json!({
                "ok": true,
                "backend": "agy",
                "pluginVersion": version,
                "promptMode": prompt_mode,
                "step": step,
                "delta": delta,
                "done": done,
                "nextStep": if done { Value::Null } else { json!(step + 1) },
                "mode": if is_hermetic_mode(&params, ctx) { "hermetic" } else { "cli_bridge" },
            }))
        }
        AgyMethod::Probe => {
            if is_hermetic_mode(&params, ctx) {
                return Ok(json!({
                    "ok": true,
                    "backend": "agy",
                    "model": opt_str(&params, "model").unwrap_or("gemini-2.5-pro"),
                    "text": "OK",
                    "durationMs": 0,
                    "mode": "hermetic",
                }));
            }
            let bin = resolve_agy_binary().map_err(RpcServiceError::internal)?;
            run_agy_turn(&bin, &params, version, &ctx.drain, true).await
        }
        AgyMethod::Complete => {
            if is_hermetic_mode(&params, ctx) {
                let prompt = opt_str(&params, "prompt").unwrap_or("");
                let session_id = opt_str(&params, "sessionId")
                    .or_else(|| opt_str(&params, "conversationId"))
                    .unwrap_or("agy-session-default");
                let text = format!("[agy:{version}:{prompt_mode}] {prompt}");
                return Ok(json!({
                    "ok": true,
                    "backend": "agy",
                    "pluginVersion": version,
                    "mode": "hermetic",
                    "promptMode": prompt_mode,
                    "sessionId": session_id,
                    "conversationId": session_id,
                    "text": text,
                    "stopReason": "stop",
                    "toolCalls": [],
                    "usage": { "inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "totalTokens": 0 },
                    "events": [{ "type": "assistant.delta", "delta": text }],
                }));
            }
            let bin = resolve_agy_binary().map_err(RpcServiceError::internal)?;
            run_agy_turn(&bin, &params, version, &ctx.drain, false).await
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-agy",
        "0.2.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        vec![
            "backend.agy",
            "backend.complete",
            "backend.stream_step",
            "backend.capabilities",
            "backend.list_models",
            "backend.probe",
        ],
        vec![
            "backend.complete",
            "llm.complete",
            "llm.stream",
            "backend.stream_step",
            "backend.status",
            "backend.capabilities",
            "backend.list_models",
            "backend.probe",
            "backend.clear_session",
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
    use cli::build_agy_turn_args;
    use plugin_common::{with_stream_notifier, DrainController};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

    fn write_mock_agy(dir: &PathBuf, name: &str, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).expect("mkdir mock dir");
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write mock script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod mock script");
        }
        path
    }

    #[test]
    fn builds_exact_cli_args_for_readonly_turbo_and_resume() {
        let ro = build_agy_turn_args("gemini-2.5-pro", Some("high"), true, false, "humanagent", Some("conv-42"));
        assert!(ro.contains(&"--effort".to_string()));
        assert!(ro.contains(&"--conversation".to_string()));
        assert!(ro.contains(&"conv-42".to_string()));
        assert!(ro.contains(&"--settings".to_string()));
        assert!(ro.contains(&"--disable-slash-commands".to_string()));

        let turbo = build_agy_turn_args("gemini-2.5-pro-high", Some("low"), false, true, "native", None);
        assert!(!turbo.contains(&"--effort".to_string()));
        assert!(turbo.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!turbo.contains(&"--disable-slash-commands".to_string()));
    }

    #[tokio::test]
    async fn streams_ndjson_deltas_captures_conversation_and_usage() {
        let tmp = PathBuf::from(format!("/Volumes/extension/tmp/humanagent/plugin-agy-stream-{}", std::process::id()));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("clean stale tmp");
        }
        let script = r#"#!/bin/sh
read _line
printf '{"event":"init","init":{"model":"gemini-2.5-pro","conversation_id":"conv-99"}}\n'
printf '{"event":"step_update","step_update":{"step_index":0,"text_delta":"Hel","usage":{"input_tokens":10,"cache_read_tokens":4,"output_tokens":2}}}\n'
sleep 0.15
printf '{"event":"step_update","step_update":{"step_index":0,"text_delta":"lo","usage":{"input_tokens":10,"cache_read_tokens":4,"output_tokens":5}}}\n'
printf '{"event":"step_update","step_update":{"step_index":1,"step_type":"tool","tool_name":"read_file","state":"DONE"}}\n'
printf '{"event":"result","result":{"status":"SUCCESS","response":"Hello","usage":{"input_tokens":10,"cache_read_tokens":4,"output_tokens":5}}}\n'
"#;
        let bin = write_mock_agy(&tmp, "agy-mock", script);
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let started = Instant::now();
        let recv = tokio::spawn(async move {
            let mut out = Vec::new();
            while let Some(ev) = rx.recv().await {
                out.push((started.elapsed().as_millis() as u64, ev));
            }
            out
        });

        let drain = Arc::new(DrainController::default());
        let res = with_stream_notifier(
            tx,
            run_agy_turn(
                &bin,
                &json!({ "model": "gemini-2.5-pro", "prompt": "hi", "cwd": tmp.display().to_string() }),
                "0.2.0",
                &drain,
                false,
            ),
        )
        .await
        .expect("run_agy_turn");
        let total_ms = started.elapsed().as_millis() as u64;
        let seen = recv.await.expect("recv join");

        assert_eq!(res["text"].as_str(), Some("Hello"));
        assert_eq!(res["conversationId"].as_str(), Some("conv-99"));
        assert_eq!(res["usage"]["inputTokens"].as_u64(), Some(14));
        assert_eq!(res["usage"]["cacheReadTokens"].as_u64(), Some(4));
        assert_eq!(res["usage"]["outputTokens"].as_u64(), Some(5));
        assert!(seen.len() >= 3, "expected 2 text deltas + 1 tool step, got {seen:?}");
        assert_eq!(seen[0].1["delta"].as_str(), Some("Hel"));
        assert!(total_ms.saturating_sub(seen[0].0) >= 80, "first delta must arrive live before exit");
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }

    #[tokio::test]
    async fn aborts_hanging_cli_on_drain_signal() {
        let tmp = PathBuf::from(format!("/Volumes/extension/tmp/humanagent/plugin-agy-abort-{}", std::process::id()));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("clean stale tmp");
        }
        let script = r#"#!/bin/sh
read _line
printf '{"event":"init","init":{"model":"gemini-2.5-pro","conversation_id":"conv-hang"}}\n'
sleep 5
"#;
        let bin = write_mock_agy(&tmp, "agy-hang", script);
        let drain = Arc::new(DrainController::default());
        let drain_bg = Arc::clone(&drain);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            drain_bg.begin_drain();
        });
        let started = Instant::now();
        let err = run_agy_turn(
            &bin,
            &json!({ "model": "gemini-2.5-pro", "prompt": "hang", "cancelOnDrain": true }),
            "0.2.0",
            &drain,
            false,
        )
        .await
        .expect_err("must abort on drain");
        assert!(err.message.contains("aborted"), "unexpected error: {err}");
        assert!(started.elapsed() < Duration::from_secs(2));
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }

    #[tokio::test]
    async fn agy_hermetic_status_and_capabilities() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let caps = handle_method("backend.capabilities", json!({}), &ctx, "0.2.0")
            .await
            .expect("caps");
        assert_eq!(caps["conversationResume"].as_bool(), Some(true));
        let done = handle_method(
            "backend.complete",
            json!({ "prompt": "ping", "sessionId": "s-1", "promptMode": "native" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("complete");
        assert_eq!(done["text"].as_str(), Some("[agy:0.2.0:native] ping"));
    }
}
