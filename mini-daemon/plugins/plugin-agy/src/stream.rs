//! Live NDJSON stream runner for `agy` CLI subprocesses with usage accumulation,
//! conversation ID capture, `emit_stream_delta` notifications, and drain/cancel abort.

use crate::cli::{build_agy_single_turn_args, build_agy_turn_args, compose_agy_prompt};
use plugin_common::{emit_stream_delta, opt_bool, opt_str, opt_u64, DrainController, RpcServiceError};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::{sleep, Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyEventKind {
    Init,
    StepUpdate,
    Result,
}

// @table:protocols object=AgyEventKind module=plugin_agy dir=in
const AGY_EVENT_KIND_TABLE: &[(&str, AgyEventKind)] = &[
    ("init", AgyEventKind::Init),
    ("step_update", AgyEventKind::StepUpdate),
    ("result", AgyEventKind::Result),
];

pub fn classify_agy_event(v: &Value) -> Option<AgyEventKind> {
    let event = v.get("event").and_then(Value::as_str)?;
    plugin_common::find_rule(AGY_EVENT_KIND_TABLE, |(name, _)| *name == event)
        .ok()
        .flatten()
        .map(|(_, kind)| *kind)
}

#[derive(Debug, Clone, Default)]
struct RawUsage {
    uncached_input: u64,
    cached_input: u64,
    output: u64,
}

impl RawUsage {
    fn from_value(u: &Value) -> Self {
        Self {
            uncached_input: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
            cached_input: u
                .get("cache_read_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        }
    }

    fn merge_max(&mut self, other: &Self) {
        self.uncached_input = self.uncached_input.max(other.uncached_input);
        self.cached_input = self.cached_input.max(other.cached_input);
        self.output = self.output.max(other.output);
    }

    fn is_zero(&self) -> bool {
        self.uncached_input == 0 && self.cached_input == 0 && self.output == 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct AgyUsageAccumulator {
    steps: BTreeMap<u64, RawUsage>,
    seen_anon: u64,
    result_usage: Option<RawUsage>,
}

impl AgyUsageAccumulator {
    pub fn record_step(&mut self, step_index: Option<u64>, u: &Value) {
        let raw = RawUsage::from_value(u);
        if raw.is_zero() {
            return;
        }
        let key = step_index.unwrap_or_else(|| {
            let k = 1_000_000 + self.seen_anon;
            self.seen_anon += 1;
            k
        });
        self.steps
            .entry(key)
            .and_modify(|existing| existing.merge_max(&raw))
            .or_insert(raw);
    }

    pub fn record_result(&mut self, u: &Value) {
        let raw = RawUsage::from_value(u);
        if raw.is_zero() {
            return;
        }
        match &mut self.result_usage {
            Some(existing) => existing.merge_max(&raw),
            None => self.result_usage = Some(raw),
        }
    }

    pub fn totals_json(&self) -> Value {
        let mut uncached = 0u64;
        let mut cached = 0u64;
        let mut output = 0u64;
        let mut seen = HashSet::new();
        for (k, raw) in &self.steps {
            if seen.insert(*k) {
                uncached = uncached.saturating_add(raw.uncached_input);
                cached = cached.saturating_add(raw.cached_input);
                output = output.saturating_add(raw.output);
            }
        }
        if seen.is_empty() {
            if let Some(ref raw) = self.result_usage {
                uncached = raw.uncached_input;
                cached = raw.cached_input;
                output = raw.output;
            }
        }
        let input_total = uncached.saturating_add(cached);
        json!({
            "inputTokens": input_total,
            "outputTokens": output,
            "cacheReadTokens": cached,
            "cacheWriteTokens": 0,
            "totalTokens": input_total.saturating_add(output),
        })
    }
}

async fn wait_for_cancel(drain: &Arc<DrainController>) {
    loop {
        if drain.is_draining() {
            return;
        }
        tokio::select! {
            _ = drain.wait_shutdown() => return,
            _ = sleep(Duration::from_millis(50)) => {}
        }
    }
}

pub async fn run_agy_turn(
    bin: &Path,
    params: &Value,
    version: &str,
    drain: &Arc<DrainController>,
    probe_only: bool,
) -> Result<Value, RpcServiceError> {
    let started = Instant::now();
    let model = opt_str(params, "model").unwrap_or("gemini-2.5-pro");
    let effort = opt_str(params, "effort");
    let prompt_mode = opt_str(params, "promptMode").unwrap_or("humanagent");
    let is_readonly = opt_bool(params, "readonly").unwrap_or(false);
    let is_turbo = opt_bool(params, "turbo").unwrap_or(false);
    let resume_id = opt_str(params, "conversationId").or_else(|| opt_str(params, "sessionId"));
    let verify_model = opt_bool(params, "verifyModel").unwrap_or(true);
    let timeout_ms = opt_u64(params, "timeoutMs").unwrap_or(if probe_only { 45_000 } else { 120_000 });
    let timeout_secs = (timeout_ms / 1_000).clamp(1, 600);

    let prompt = if probe_only {
        "Reply with exactly: OK".to_string()
    } else {
        compose_agy_prompt(params)
    };
    let args = if probe_only {
        build_agy_single_turn_args(model, effort, timeout_secs)
    } else {
        build_agy_turn_args(model, effort, is_readonly, is_turbo, prompt_mode, resume_id)
    };

    let mut cmd = Command::new(bin);
    if let Some(cwd) = opt_str(params, "cwd") {
        let cwd_path = Path::new(cwd);
        if cwd_path.is_dir() {
            cmd.current_dir(cwd_path);
        }
    }
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| RpcServiceError::internal(format!("failed to spawn agy CLI ({}): {e}", bin.display())))?;

    if let Some(mut stdin) = child.stdin.take() {
        let req_line = json!({
            "event": "user",
            "message": { "role": "user", "content": prompt }
        })
        .to_string();
        stdin
            .write_all(format!("{req_line}\n").as_bytes())
            .await
            .map_err(|e| RpcServiceError::internal(format!("agy stdin write failed: {e}")))?;
        stdin
            .flush()
            .await
            .map_err(|e| RpcServiceError::internal(format!("agy stdin flush failed: {e}")))?;
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RpcServiceError::internal("agy stdout pipe unavailable"))?;
    let mut stderr_pipe = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(ref mut err_rd) = stderr_pipe {
            if let Err(err) = err_rd.read_to_string(&mut buf).await {
                eprintln!("[plugin-agy] stderr read warning: {err}");
            }
        }
        buf
    });

    let mut reader = BufReader::new(stdout).lines();
    let mut streamed_text = String::new();
    let mut final_response: Option<String> = None;
    let mut conversation_id: Option<String> = resume_id.map(ToString::to_string);
    let mut init_model: Option<String> = None;
    let mut events = Vec::new();
    let mut usage_acc = AgyUsageAccumulator::default();
    let mut result_error: Option<String> = None;
    let mut ttft_ms: Option<u64> = None;
    let mut aborted = false;
    let mut timed_out = false;

    let cancel_on_drain = opt_bool(params, "cancelOnDrain").unwrap_or(false);
    let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms.max(500)));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            biased;
            _ = wait_for_cancel(drain), if cancel_on_drain => {
                aborted = true;
                if let Err(err) = child.kill().await {
                    eprintln!("[plugin-agy] cancel kill warning: {err}");
                }
                break;
            }
            _ = &mut deadline => {
                timed_out = true;
                if let Err(err) = child.kill().await {
                    eprintln!("[plugin-agy] timeout kill warning: {err}");
                }
                break;
            }
            next = reader.next_line() => {
                match next {
                    Ok(Some(raw)) => {
                        let Ok(val) = serde_json::from_str::<Value>(raw.trim()) else {
                            continue;
                        };
                        match classify_agy_event(&val) {
                            Some(AgyEventKind::Init) => {
                                if let Some(init) = val.get("init") {
                                    if let Some(cid) = init.get("conversation_id").and_then(Value::as_str) {
                                        if !cid.trim().is_empty() {
                                            conversation_id = Some(cid.to_string());
                                        }
                                    }
                                    if let Some(m) = init.get("model").and_then(Value::as_str) {
                                        init_model = Some(m.to_string());
                                        if verify_model && !m.eq_ignore_ascii_case(model) {
                                            result_error = Some(format!(
                                                "AGY init.model mismatch: requested={model}, actual={m}"
                                            ));
                                            if let Err(err) = child.kill().await {
                                                eprintln!("[plugin-agy] model-mismatch kill warning: {err}");
                                            }
                                            break;
                                        }
                                    }
                                }
                            }
                            Some(AgyEventKind::StepUpdate) => {
                                if let Some(su) = val.get("step_update") {
                                    if let Some(u) = su.get("usage") {
                                        usage_acc.record_step(su.get("step_index").and_then(Value::as_u64), u);
                                    }
                                    if let Some(delta) = su.get("text_delta").and_then(Value::as_str) {
                                        if !delta.is_empty() {
                                            if ttft_ms.is_none() {
                                                ttft_ms = Some(started.elapsed().as_millis() as u64);
                                            }
                                            streamed_text.push_str(delta);
                                            let ev = json!({ "kind": "text", "delta": delta });
                                            emit_stream_delta(ev.clone());
                                            events.push(json!({ "type": "assistant.delta", "delta": delta }));
                                        }
                                    }
                                    if su.get("step_type").and_then(Value::as_str) == Some("tool") {
                                        let tool_name = su
                                            .get("tool_name")
                                            .or_else(|| su.get("tool_info").and_then(|ti| ti.get("name")))
                                            .and_then(Value::as_str)
                                            .unwrap_or("unknown_tool");
                                        let state = su.get("state").and_then(Value::as_str).unwrap_or("ACTIVE");
                                        let ev = json!({
                                            "kind": "tool_step",
                                            "toolName": tool_name,
                                            "state": state,
                                            "stepIndex": su.get("step_index").and_then(Value::as_u64).unwrap_or(0),
                                        });
                                        emit_stream_delta(ev.clone());
                                        events.push(ev);
                                    }
                                }
                            }
                            Some(AgyEventKind::Result) => {
                                if let Some(res) = val.get("result") {
                                    if let Some(u) = res.get("usage") {
                                        usage_acc.record_result(u);
                                    }
                                    if let Some(cid) = res.get("conversation_id").and_then(Value::as_str) {
                                        if !cid.trim().is_empty() {
                                            conversation_id = Some(cid.to_string());
                                        }
                                    }
                                    let st = res.get("status").and_then(Value::as_str).unwrap_or("");
                                    if st.eq_ignore_ascii_case("SUCCESS") {
                                        final_response = Some(
                                            res.get("response")
                                                .and_then(Value::as_str)
                                                .unwrap_or_default()
                                                .to_string(),
                                        );
                                    } else {
                                        result_error = res
                                            .get("error")
                                            .and_then(Value::as_str)
                                            .or_else(|| res.get("response").and_then(Value::as_str))
                                            .map(ToString::to_string)
                                            .or_else(|| Some(format!("AGY returned status {st}")));
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        result_error = Some(format!("failed reading AGY stream: {e}"));
                        break;
                    }
                }
            }
        }
    }

    let status = child.wait().await;
    let duration_ms = started.elapsed().as_millis() as u64;

    if aborted {
        stderr_task.abort();
        return Err(RpcServiceError::new(-32002, "AGY turn aborted during drain/cancel"));
    }
    if timed_out {
        stderr_task.abort();
        return Err(RpcServiceError::internal(format!(
            "AGY CLI timed out after {timeout_ms}ms"
        )));
    }
    if let Some(err_msg) = result_error {
        stderr_task.abort();
        return Err(RpcServiceError::internal(err_msg));
    }
    let stderr_text = stderr_task.await.unwrap_or_default();
    if let Ok(st) = &status {
        if !st.success() && final_response.is_none() {
            let detail = if stderr_text.trim().is_empty() {
                format!("AGY exited with {st}")
            } else {
                format!("AGY exited with {st}: {}", stderr_text.trim())
            };
            return Err(RpcServiceError::internal(detail));
        }
    } else if let Err(e) = status {
        return Err(RpcServiceError::internal(format!("wait on AGY child failed: {e}")));
    }

    let text = match final_response {
        Some(ref r) if !r.trim().is_empty() => r.clone(),
        _ if !streamed_text.trim().is_empty() => streamed_text,
        _ => return Err(RpcServiceError::internal("AGY stream ended without SUCCESS result or text")),
    };

    Ok(json!({
        "ok": true,
        "backend": "agy",
        "pluginVersion": version,
        "mode": "cli_bridge",
        "promptMode": prompt_mode,
        "model": init_model.unwrap_or_else(|| model.to_string()),
        "conversationId": conversation_id,
        "sessionId": conversation_id,
        "text": text,
        "stopReason": "stop",
        "toolCalls": [],
        "usage": usage_acc.totals_json(),
        "ttftMs": ttft_ms.unwrap_or(duration_ms),
        "durationMs": duration_ms,
        "events": events,
    }))
}
