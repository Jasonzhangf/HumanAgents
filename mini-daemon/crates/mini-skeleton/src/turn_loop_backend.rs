//! Backend plugin invocation and fallback step helper extracted from `turn_loop.rs`.

use crate::dag_executor::{ProviderMode, TurnExecError};
use crate::declarative_host::DeclarativeSnapshot;
use crate::prompt_builder::AssembledSystemPrompt;
use crate::runtime::MiniRuntime;
use crate::turn_loop::MultiTurnRequest;
use crate::turn_telemetry::{
    append_journal_kv, ensure_sidecar_plugin_loaded, is_recoverable_provider_error,
    merge_reasoning_events, resolve_backend_route_from_config, BackendStepMeta,
    ResolvedBackendRoute,
};
use crate::util::log_warn;
use mini_config::{EventScope, ModelMessage, ModelToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::time::Duration;

pub(crate) async fn invoke_backend_step(
    rt: &MiniRuntime,
    pinned: &Arc<crate::declarative_host::DeclarativeSnapshot>,
    req: &MultiTurnRequest,
    messages: &[ModelMessage],
    sys: &crate::prompt_builder::AssembledSystemPrompt,
    prompt_cache_key: &str,
    step: usize,
    scope: &EventScope,
) -> Result<(String, String, Vec<ModelToolCall>, String, bool, BackendStepMeta), TurnExecError> {
    let mut preferred = vec![pinned.bundle.reasoning_dag.default_backend_plugin.clone()];
    for fb in &pinned.bundle.reasoning_dag.fallback_backend_plugins {
        if !preferred.contains(fb) {
            preferred.push(fb.clone());
        }
    }
    let mut candidates = Vec::with_capacity(preferred.len());
    for pid in &preferred {
        let enabled = rt.plugins.has_active_sidecar(pid).await;
        candidates.push(mini_operators::ProviderCandidate {
            provider_id: pid.as_str(),
            model: "default",
            enabled,
            breaker_phase: pipeline_runtime::operators::timer::CircuitState::Closed,
            failure_streak: 0,
        });
    }
    let use_echo = rt.config.provider_mode == ProviderMode::FakeEcho
        || !req.scripted_steps.is_empty();
    let (agy_target, provider_chain) = if !use_echo {
        match resolve_backend_route_from_config(rt, req.project_id.as_deref(), &req.role) {
            ResolvedBackendRoute::Agy(agy) => (Some(agy), Vec::new()),
            ResolvedBackendRoute::HttpChain(chain) => (None, chain),
        }
    } else {
        (None, Vec::new())
    };

    // Route `kind == "agy"` directly to `plugin-agy`; never fall back to HTTP or fake.
    let routed_pid = if agy_target.is_some() {
        if !ensure_sidecar_plugin_loaded(rt, "plugin-agy").await {
            return Err(TurnExecError {
                code: "PLUGIN_AGY_UNAVAILABLE",
                plugin_id: Some("plugin-agy".to_string()),
                message: "plugin-agy is not active for configured AGY provider".to_string(),
            });
        }
        Some("plugin-agy".to_string())
    } else if !provider_chain.is_empty() {
        if !rt.plugins.has_active_sidecar("plugin-http-llm").await {
            if !rt.ensure_http_llm_loaded().await {
                return Err(TurnExecError {
                    code: "PLUGIN_HTTP_LLM_UNAVAILABLE",
                    plugin_id: Some("plugin-http-llm".to_string()),
                    message: "plugin-http-llm is not active for configured HTTP provider".to_string(),
                });
            }
        }
        Some("plugin-http-llm".to_string())
    } else {
        mini_operators::select_provider_route(
            &mini_operators::DEFAULT_PROVIDER_ROUTE_POLICY,
            &candidates,
            0,
            1,
        )
        .ok()
        .map(|o| o.provider_id.to_string())
    };

    if let Some(pid) = routed_pid {
        let method = if pid == "plugin-http-llm" {
            "llm.stream"
        } else {
            "backend.complete"
        };
        let role_allowed = pinned
            .bundle
            .role_prompts
            .get(&req.role)
            .map(|r| r.allowed_tools.as_slice())
            .unwrap_or(&[]);
        let tools_json = crate::tool_schemas::build_tool_defs_for_role(role_allowed);

        let system_blocks: Vec<&str> = [sys.shared_prefix.as_str(), sys.role_suffix.as_str()]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect();
        let base_params = json!({
            "taskId": req.task_id,
            "prompt": req.message,
            "messages": messages,
            "system": sys.full_text,
            "systemPrefix": sys.full_text,
            "systemBlocks": system_blocks,
            "promptCacheKey": prompt_cache_key,
            "maxTokens": pinned.bundle.reasoning_dag.max_output_tokens,
            "bundleVersion": pinned.version,
            "bundleRevision": pinned.revision,
            "scriptedSteps": req.scripted_steps,
            "step": step,
        });
        let attempts: Vec<Option<crate::turn_telemetry::ResolvedHttpProvider>> =
            if pid == "plugin-http-llm" && !use_echo && !provider_chain.is_empty() {
                provider_chain.into_iter().map(Some).collect()
            } else {
                vec![None]
            };
        let total_attempts = attempts.len();
        let mut last_err: Option<String> = None;
        let mut call_outcome: Option<(Value, bool, BackendStepMeta)> = None;

        for (idx, hp_opt) in attempts.into_iter().enumerate() {
            let mut params = base_params.clone();
            let mut rpc_timeout = Duration::from_secs(30);
            let mut step_meta = BackendStepMeta::default();
            let current_provider_label = hp_opt
                .as_ref()
                .map(|h| h.provider_id.clone())
                .unwrap_or_else(|| if pid == "plugin-http-llm" && use_echo { "echo".to_string() } else { pid.clone() });
            if let Some(ref hp) = hp_opt {
                step_meta.model = Some(hp.model.clone());
                step_meta.provider_id = Some(hp.provider_id.clone());
                if let Some(obj) = params.as_object_mut() {
                    obj.insert("provider".to_string(), json!(hp.provider_id));
                    obj.insert("protocol".to_string(), json!(hp.protocol));
                    obj.insert("baseUrl".to_string(), json!(hp.base_url));
                    obj.insert("apiKey".to_string(), json!(hp.api_key));
                    obj.insert("model".to_string(), json!(hp.model));
                    obj.insert("timeoutMs".to_string(), json!(hp.timeout_ms));
                    obj.insert("firstTokenTimeoutMs".to_string(), json!(hp.timeout_ms));
                    obj.insert("tools".to_string(), json!(tools_json));
                    if !hp.headers.is_empty() {
                        obj.insert("headers".to_string(), json!(hp.headers));
                    }
                }
                rpc_timeout = Duration::from_millis(hp.timeout_ms.max(90_000).saturating_add(30_000));
            } else if let Some(ref agy) = agy_target {
                step_meta.provider_id = Some(agy.provider_id.clone());
                step_meta.model = Some(agy.model.clone());
                if let Some(obj) = params.as_object_mut() {
                    obj.insert("provider".to_string(), json!(agy.provider_id));
                    obj.insert("model".to_string(), json!(agy.model));
                    if let Some(ref ws) = req.workspace_root {
                        obj.insert("cwd".to_string(), json!(ws.display().to_string()));
                    }
                }
                rpc_timeout = Duration::from_secs(180);
            } else if pid == "plugin-http-llm" && use_echo {
                step_meta.provider_id = Some("echo".to_string());
                if let Some(obj) = params.as_object_mut() {
                    obj.insert("provider".to_string(), json!("echo"));
                }
            }
            let mut streamed_live = false;
            let sse_clone = rt.sse.clone();
            let scope_clone = scope.clone();
            let tid_clone = req.task_id.clone();
            let call_res = rt
                .plugins
                .call_rpc_stream(&pid, method, params, rpc_timeout, |ev| {
                    let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("");
                    let Some(delta) = ev.get("delta").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        return;
                    };
                    let payload = if kind == "reasoning" {
                        json!({ "taskId": tid_clone, "reasoningDelta": delta })
                    } else if kind == "text" {
                        json!({ "taskId": tid_clone, "textDelta": delta })
                    } else {
                        return;
                    };
                    streamed_live = true;
                    if let Err(err) = sse_clone.publish("model.text", scope_clone.clone(), &payload) {
                        log_warn("publish streamed model.text", err);
                    }
                })
                .await;
            match call_res {
                Ok(val) => {
                    call_outcome = Some((val, streamed_live, step_meta));
                    break;
                }
                Err(err) => {
                    let has_next = idx + 1 < total_attempts;
                    if has_next && is_recoverable_provider_error(&err) {
                        let ev_data = BTreeMap::from([
                            ("attempt".to_string(), json!(idx + 1)),
                            ("action".to_string(), json!("failover_backend")),
                            ("failedProvider".to_string(), json!(current_provider_label)),
                            ("error".to_string(), json!(err)),
                        ]);
                        append_journal_kv(&rt, &req.task_id, "task.retry", ev_data.clone());
                        if let Err(pub_err) = rt.sse.publish(
                            "task.retry",
                            scope.clone(),
                            &json!({
                                "taskId": req.task_id,
                                "attempt": idx + 1,
                                "action": "failover_backend",
                                "failedProvider": current_provider_label,
                                "error": err,
                            }),
                        ) {
                            log_warn("publish failover task.retry sse", pub_err);
                        }
                        last_err = Some(format!("{current_provider_label}: {err}"));
                        continue;
                    }
                    last_err = Some(match last_err {
                        Some(prev) => format!("{prev} | {current_provider_label}: {err}"),
                        None => err,
                    });
                    break;
                }
            }
        }

        match call_outcome {
            Some((val, streamed_live, mut step_meta)) => {
                let text = val
                    .get("text")
                    .or_else(|| val.get("reply"))
                    .or_else(|| val.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let calls: Vec<ModelToolCall> = val
                    .get("toolCalls")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let initial_reasoning = val
                    .get("reasoning")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let (reasoning_acc, legacy_deltas) = merge_reasoning_events(
                    initial_reasoning,
                    val.get("events").and_then(Value::as_array).map(Vec::as_slice),
                    streamed_live,
                );
                if let Some(usage) = val.get("usage") {
                    step_meta.input_tokens = usage.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
                    step_meta.output_tokens = usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
                    step_meta.cached_input_tokens = usage.get("cacheReadTokens").or_else(|| usage.get("cachedInputTokens")).and_then(Value::as_u64).unwrap_or(0);
                }
                step_meta.latency_ms = val.get("durationMs").and_then(Value::as_u64);
                for delta in legacy_deltas {
                    if let Err(err) = rt.sse.publish(
                        "reasoning.delta",
                        scope.clone(),
                        &json!({ "taskId": req.task_id, "delta": delta }),
                    ) {
                        log_warn("publish reasoning.delta", err);
                    }
                }
                return Ok((text, reasoning_acc, calls, pid, streamed_live, step_meta));
            }
            None if rt.config.provider_mode == ProviderMode::FakeEcho => {
                log_warn("plugin backend error, using fake echo fallback", last_err.unwrap_or_default());
            }
            None => {
                return Err(TurnExecError {
                    code: "BACKEND_RPC_FAILED",
                    plugin_id: Some(pid),
                    message: last_err.unwrap_or_else(|| "all providers failed".to_string()),
                });
            }
        }
    }
    if rt.config.provider_mode == ProviderMode::FakeEcho {
        // Deterministic multi-turn echo scripting if scriptedSteps provided.
        if let Some(script) = req.scripted_steps.get(step) {
            let text = script.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let calls: Vec<ModelToolCall> = script
                .get("toolCalls")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            return Ok((text, String::new(), calls, "kernel-echo".to_string(), false, BackendStepMeta::default()));
        }
        return Ok((
            format!("[echo rev={} step={}] {}", pinned.revision, step, req.message),
            String::new(),
            Vec::new(),
            "kernel-echo".to_string(),
            false,
            BackendStepMeta::default(),
        ));
    }
    Err(TurnExecError {
        code: "PLUGIN_UNAVAILABLE",
        plugin_id: Some(pinned.bundle.reasoning_dag.default_backend_plugin.clone()),
        message: "no ExecutionBackend plugin loaded".to_string(),
    })
}
