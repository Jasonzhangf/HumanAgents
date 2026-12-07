use super::cli_args::{
    build_agy_probe_args, resolve_agy_binary, AgyToolStepEvent, AgyToolStepState,
};
use ha_operators::retry_op::RetryError;
use ha_types::{KernelError, TaskSnapshot, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
#[derive(Debug, Clone, Default)]
pub struct AgyUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Default)]
struct AgyRawUsage {
    uncached_input: u64,
    cached_input: u64,
    output: u64,
}

impl AgyRawUsage {
    fn from_value(u: &Value) -> Self {
        Self {
            uncached_input: u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
            cached_input: u.get("cache_read_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
            output: u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
        }
    }

    fn merge_max(&mut self, other: &Self) {
        self.uncached_input = self.uncached_input.max(other.uncached_input);
        self.cached_input = self.cached_input.max(other.cached_input);
        self.output = self.output.max(other.output);
    }

    fn total_input(&self) -> u64 {
        self.uncached_input.saturating_add(self.cached_input)
    }

    fn total_with_output(&self) -> u64 {
        self.total_input().saturating_add(self.output)
    }

    fn to_agy_usage(&self) -> AgyUsage {
        let input_tokens = self.total_input();
        AgyUsage {
            input_tokens,
            output_tokens: self.output,
            cached_input_tokens: self.cached_input,
            total_tokens: input_tokens.saturating_add(self.output),
        }
    }
}

/// Accumulates AGY per-turn token usage accurately across `step_update.usage` and `result.usage`,
/// and supports real-time deduplicated per-step ledger emission as each step completes.
///
/// In AGY CLI stream-json:
/// - `input_tokens` reports UNCACHED input tokens (excluding `cache_read_tokens`).
/// - `step_update.usage` reports per-step usage for the current turn.
/// - `result.usage` reports CUMULATIVE usage across all turns of a resumed `--conversation`.
///
/// Summing per-step usages avoids double-counting prior turns on resumed conversations and ensures
/// `input_tokens = uncached + cache_read_tokens >= cached_input_tokens`.
#[derive(Debug, Clone, Default)]
pub struct AgyUsageAccumulator {
    step_usages: BTreeMap<u64, AgyRawUsage>,
    emitted_steps: HashSet<u64>,
    next_anon_step: u64,
    result_usage: Option<AgyRawUsage>,
}

impl AgyUsageAccumulator {
    pub fn record_step_usage(&mut self, step_index: Option<u64>, u: &Value) -> Option<u64> {
        let raw = AgyRawUsage::from_value(u);
        if raw.uncached_input == 0 && raw.cached_input == 0 && raw.output == 0 {
            return None;
        }
        let key = step_index.unwrap_or_else(|| {
            let k = 1_000_000 + self.next_anon_step;
            self.next_anon_step += 1;
            k
        });
        self.step_usages
            .entry(key)
            .and_modify(|existing| existing.merge_max(&raw))
            .or_insert(raw);
        Some(key)
    }

    /// Marks `step_key` as emitted to the usage ledger and returns its normalized `AgyUsage`
    /// exactly once (returning `None` on duplicate events for the same step).
    pub fn take_step_usage_for_ledger(&mut self, step_key: u64) -> Option<AgyUsage> {
        let raw = self.step_usages.get(&step_key)?;
        if !self.emitted_steps.insert(step_key) {
            return None;
        }
        Some(raw.to_agy_usage())
    }

    /// Drains any step usages that were not yet emitted in real time, falling back to
    /// `result.usage` only if no `step_update.usage` was observed during the turn.
    pub fn drain_unemitted_usage(&mut self) -> Vec<AgyUsage> {
        let mut out = Vec::new();
        let keys: Vec<u64> = self.step_usages.keys().copied().collect();
        for key in keys {
            if self.emitted_steps.insert(key) {
                if let Some(raw) = self.step_usages.get(&key) {
                    out.push(raw.to_agy_usage());
                }
            }
        }
        if out.is_empty() && self.step_usages.is_empty() && self.emitted_steps.is_empty() {
            if let Some(ref res) = self.result_usage {
                out.push(res.to_agy_usage());
            }
        }
        out
    }

    pub fn record_result_usage(&mut self, u: &Value) {
        let raw = AgyRawUsage::from_value(u);
        if raw.uncached_input == 0 && raw.cached_input == 0 && raw.output == 0 {
            return;
        }
        match self.result_usage.as_mut() {
            Some(existing) => existing.merge_max(&raw),
            None => self.result_usage = Some(raw),
        }
    }

    pub fn finish_turn_usage(&self) -> AgyUsage {
        if !self.step_usages.is_empty() {
            let mut uncached = 0u64;
            let mut cached = 0u64;
            let mut output = 0u64;
            for s in self.step_usages.values() {
                uncached = uncached.saturating_add(s.uncached_input);
                cached = cached.saturating_add(s.cached_input);
                output = output.saturating_add(s.output);
            }
            let input_tokens = uncached.saturating_add(cached);
            return AgyUsage {
                input_tokens,
                output_tokens: output,
                cached_input_tokens: cached,
                total_tokens: input_tokens.saturating_add(output),
            };
        }
        if let Some(ref res) = self.result_usage {
            let input_tokens = res.total_input();
            return AgyUsage {
                input_tokens,
                output_tokens: res.output,
                cached_input_tokens: res.cached_input,
                total_tokens: input_tokens.saturating_add(res.output),
            };
        }
        AgyUsage::default()
    }

    /// Estimates the latest conversation context window size for session rotation decisions.
    pub fn context_window_tokens(&self) -> u64 {
        if let Some(max_step) = self
            .step_usages
            .values()
            .map(AgyRawUsage::total_with_output)
            .max()
        {
            return max_step;
        }
        self.result_usage
            .as_ref()
            .map(AgyRawUsage::total_with_output)
            .unwrap_or(0)
    }
}

/// Hard read-only permission override for AGY CLI (`Deny > Ask > Allow`).
/// Blocks all file writes and shell commands at AGY's permission engine while permitting reads.
pub fn parse_agy_usage_output(raw: &str, model: Option<&str>) -> Value {
    let mut gemini_weekly_rem: Option<f64> = None;
    let mut gemini_5h_rem: Option<f64> = None;
    let mut gemini_weekly_reset: Option<String> = None;
    let mut gemini_5h_reset: Option<String> = None;
    let mut claude_weekly_rem: Option<f64> = None;
    let mut claude_5h_rem: Option<f64> = None;
    let mut claude_weekly_reset: Option<String> = None;
    let mut claude_5h_reset: Option<String> = None;

    for raw_line in raw.lines() {
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line).trim();
        if line.is_empty() || !line.contains('%') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let is_gemini = lower.contains("gemini");
        let is_claude_gpt = lower.contains("claude") || lower.contains("gpt");
        if !is_gemini && !is_claude_gpt {
            continue;
        }
        let is_weekly = lower.contains("weekly");
        let is_5h = lower.contains("five hour") || lower.contains("5 hour") || lower.contains("5h");
        if !is_weekly && !is_5h {
            continue;
        }
        let pct_idx = match line.find('%') {
            Some(i) => i,
            None => continue,
        };
        let before = line[..pct_idx].trim_end();
        let num_str: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let Ok(rem_pct) = num_str.parse::<f64>() else {
            continue;
        };
        let rem_clamped = rem_pct.clamp(0.0, 100.0);
        let reset_text = line[pct_idx + 1..].trim();
        let reset_opt = if reset_text.is_empty() || reset_text.starts_with("1969-") || reset_text.starts_with("1970-") {
            None
        } else {
            Some(reset_text.to_string())
        };

        if is_gemini {
            if is_weekly {
                gemini_weekly_rem = Some(rem_clamped);
                gemini_weekly_reset = reset_opt;
            } else if is_5h {
                gemini_5h_rem = Some(rem_clamped);
                gemini_5h_reset = reset_opt;
            }
        } else if is_claude_gpt {
            if is_weekly {
                claude_weekly_rem = Some(rem_clamped);
                claude_weekly_reset = reset_opt;
            } else if is_5h {
                claude_5h_rem = Some(rem_clamped);
                claude_5h_reset = reset_opt;
            }
        }
    }

    let prefer_claude = model
        .map(|m| {
            let l = m.to_ascii_lowercase();
            l.contains("claude") || l.contains("gpt") || l.contains("opus") || l.contains("sonnet")
        })
        .unwrap_or(false);

    let (plan_type, five_h_rem, weekly_rem, five_h_reset, weekly_reset) = if prefer_claude
        && (claude_5h_rem.is_some() || claude_weekly_rem.is_some())
    {
        (
            "AGY · Claude/GPT",
            claude_5h_rem,
            claude_weekly_rem,
            claude_5h_reset.clone(),
            claude_weekly_reset.clone(),
        )
    } else {
        (
            "AGY · Gemini",
            gemini_5h_rem,
            gemini_weekly_rem,
            gemini_5h_reset.clone(),
            gemini_weekly_reset.clone(),
        )
    };

    let primary_window = five_h_rem.map(|rem| {
        json!({
            "usedPercent": ((100.0 - rem) * 10.0).round() / 10.0,
            "remainingPercent": rem,
            "windowSeconds": 18_000,
            "resetAtText": five_h_reset,
        })
    });
    let secondary_window = weekly_rem.map(|rem| {
        json!({
            "usedPercent": ((100.0 - rem) * 10.0).round() / 10.0,
            "remainingPercent": rem,
            "windowSeconds": 604_800,
            "resetAtText": weekly_reset,
        })
    });
    let limit_reached = five_h_rem.map(|r| r <= 0.0).unwrap_or(false)
        || weekly_rem.map(|r| r <= 0.0).unwrap_or(false);

    let mut agy_buckets = Vec::new();
    if gemini_5h_rem.is_some() || gemini_weekly_rem.is_some() {
        agy_buckets.push(json!({
            "family": "Gemini Models",
            "fiveHourRemainingPercent": gemini_5h_rem,
            "weeklyRemainingPercent": gemini_weekly_rem,
            "fiveHourResetAt": gemini_5h_reset,
            "weeklyResetAt": gemini_weekly_reset,
        }));
    }
    if claude_5h_rem.is_some() || claude_weekly_rem.is_some() {
        agy_buckets.push(json!({
            "family": "Claude and GPT models",
            "fiveHourRemainingPercent": claude_5h_rem,
            "weeklyRemainingPercent": claude_weekly_rem,
            "fiveHourResetAt": claude_5h_reset,
            "weeklyResetAt": claude_weekly_reset,
        }));
    }

    json!({
        "ok": true,
        "supported": primary_window.is_some() || secondary_window.is_some(),
        "planType": plan_type,
        "limitReached": limit_reached,
        "primaryWindow": primary_window,
        "secondaryWindow": secondary_window,
        "agyBuckets": agy_buckets,
    })
}

/// Calls `agy usage` CLI and returns parsed real-time AGY subscription quota.
pub async fn fetch_agy_usage(model: Option<&str>) -> Result<Value, String> {
    let bin = resolve_agy_binary()?;
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        Command::new(&bin)
            .arg("usage")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| "agy usage 超时（>20s）".to_string())?
    .map_err(|e| format!("执行 agy usage 失败：{e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{stdout}\n{stderr}");
    if !out.status.success() && !combined.contains("Quota:") {
        return Err(format!("agy usage 返回非零退出码：{}", stderr.trim()));
    }
    let parsed = parse_agy_usage_output(&combined, model);
    if !parsed.get("supported").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err("未能从 agy usage 解析出有效额度信息".to_string());
    }
    Ok(parsed)
}

/// Builds CLI arguments for minimal single-turn `agy` probe.
pub fn extract_agy_tool_step_event(su: &Value) -> Option<AgyToolStepEvent> {
    if su.get("step_type").and_then(|v| v.as_str()) != Some("tool") {
        return None;
    }
    let state = match su.get("state").and_then(|v| v.as_str()).unwrap_or("") {
        "ACTIVE" => AgyToolStepState::Active,
        "DONE" => AgyToolStepState::Done,
        "ERROR" => AgyToolStepState::Error,
        _ => return None,
    };
    let step_index = su.get("step_index").and_then(|v| v.as_u64()).unwrap_or(0);
    let tool_info = su.get("tool_info");
    let tool_name = su
        .get("tool_name")
        .and_then(|v| v.as_str())
        .or_else(|| {
            tool_info
                .and_then(|ti| ti.get("name"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("unknown_tool")
        .trim()
        .to_string();
    let parameters = tool_info
        .and_then(|ti| ti.get("parameters"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let duration_ms = su
        .get("duration_seconds")
        .and_then(|v| v.as_f64())
        .map(|s| (s.max(0.0) * 1000.0).round() as u64)
        .unwrap_or(0);
    let error_message = tool_info
        .and_then(|ti| ti.get("error"))
        .and_then(|err| err.get("message").and_then(|v| v.as_str()).or_else(|| err.as_str()))
        .map(ToString::to_string);

    let is_write_tool = matches!(
        tool_name.as_str(),
        "write_file"
            | "write_to_file"
            | "edit_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "sed_file"
            | "notebook_edit"
    );
    let file_change_path = if state == AgyToolStepState::Done && is_write_tool {
        ["Path", "path", "TargetFile", "target_file", "file_path"]
            .iter()
            .find_map(|k| parameters.get(*k).and_then(|v| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };

    Some(AgyToolStepEvent {
        call_id: format!("agy-step-{step_index}"),
        tool_name,
        state,
        parameters,
        duration_ms,
        error_message,
        file_change_path,
    })
}

/// Builds the stdin user payload for AGY CLI for both `"native"` and `"humanagent"` prompt modes.
/// In `"native"` mode, subagents (`planner`/`reviewer`/`worker`) do NOT receive `kernel-tool` curl
/// instructions (preventing permission-denied `curl` attempts on read-only roles and unauthorized
/// task creation by workers) and instead receive concise role delivery contracts.
#[allow(clippy::too_many_arguments)]
pub fn classify_agy_error(err: &KernelError, aborted: bool) -> RetryError {
    if aborted {
        return RetryError {
            code: "task.aborted".into(),
            message: "AGY 任务已被中止".into(),
            retryable: false,
        };
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    let non_retryable = msg.contains("未找到本机 agy CLI")
        || msg.contains("AGY init.model 不一致")
        || msg.contains("AGY 任务已被中止")
        || lower.contains("invalid value")
        || lower.contains("flag provided but not defined")
        || lower.contains("unknown model")
        || lower.contains("invalid_api_key")
        || lower.contains("unauthorized")
        || lower.contains("authentication failed")
        || lower.contains("not logged in")
        || lower.contains("status 401")
        || lower.contains("status 403");
    RetryError {
        code: if non_retryable {
            "agy.non_retryable".into()
        } else {
            "agy.transient".into()
        },
        message: msg,
        retryable: !non_retryable,
    }
}

/// Determines whether `turn_loop` should auto-close / return ownership after a single AGY turn.
/// Returns `false` if the task already transitioned via `kernel-tool` (e.g. `task.close`,
/// `task.handoff`, `ask.user`, `permission.request`, or spawned live child tasks).
pub fn should_auto_close_after_agy_turn(
    latest_snap: &TaskSnapshot,
    holder: &str,
    has_live_children: bool,
) -> bool {
    if latest_snap.status.is_terminal() {
        return false;
    }
    if matches!(
        latest_snap.status,
        TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview
    ) {
        return false;
    }
    if latest_snap
        .current_owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|owner| owner != holder)
    {
        return false;
    }
    !has_live_children
}

/// Minimal single-turn probe against `agy` CLI verifying `init.model` and `result.status == SUCCESS`.
pub async fn probe_agy_model(model: &str, effort: Option<&str>) -> Result<(String, u64), String> {
    let bin = resolve_agy_binary()?;
    let started = std::time::Instant::now();
    let mut cmd = Command::new(&bin);
    cmd.args(build_agy_probe_args(model, effort))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("启动 agy 探针失败：{e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let req = json!({
            "event": "user",
            "message": { "role": "user", "content": "Reply with exactly: OK" }
        })
        .to_string();
        let _ = stdin.write_all(format!("{req}\n").as_bytes()).await;
        let _ = stdin.flush().await;
        drop(stdin);
    }

    let out = tokio::time::timeout(std::time::Duration::from_secs(45), child.wait_with_output())
        .await
        .map_err(|_| "agy 探针超时（>45s）".to_string())?
        .map_err(|e| format!("等待 agy 探针退出失败：{e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut reply_preview = String::new();
    let mut init_model: Option<String> = None;
    let mut saw_success = false;
    let mut err_detail: Option<String> = None;

    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match v.get("event").and_then(|e| e.as_str()) {
            Some("init") => {
                init_model = v
                    .get("init")
                    .and_then(|o| o.get("model"))
                    .and_then(|m| m.as_str())
                    .map(ToString::to_string);
            }
            Some("result") => {
                if let Some(res) = v.get("result") {
                    let st = res.get("status").and_then(|s| s.as_str()).unwrap_or("");
                    if st.eq_ignore_ascii_case("SUCCESS") {
                        saw_success = true;
                        reply_preview = res
                            .get("response")
                            .and_then(|r| r.as_str())
                            .unwrap_or("OK")
                            .chars()
                            .take(120)
                            .collect();
                    } else {
                        err_detail = res
                            .get("error")
                            .and_then(|e| e.as_str())
                            .or_else(|| res.get("response").and_then(|r| r.as_str()))
                            .map(ToString::to_string);
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(actual) = init_model.as_deref() {
        if !actual.eq_ignore_ascii_case(model) {
            return Err(format!("AGY init.model 不一致：请求={model}，实际={actual}"));
        }
    }
    if saw_success {
        return Ok((reply_preview, started.elapsed().as_millis() as u64));
    }
    let detail = err_detail
        .or_else(|| {
            let s = stderr.trim();
            if s.is_empty() { None } else { Some(s.to_string()) }
        })
        .unwrap_or_else(|| format!("agy 退出码 {:?}", out.status.code()));
    Err(detail)
}

/// Parses encoded `agy://<prompt_mode>?effort=<effort>` marker from `ModelEndpointConfig.base_url`.
pub fn parse_agy_endpoint_marker(base_url: &str) -> Option<(String, Option<String>)> {
    let rest = base_url.strip_prefix("agy://")?;
    let (mode_raw, qs) = rest.split_once('?').unwrap_or((rest, ""));
    let prompt_mode = if mode_raw.eq_ignore_ascii_case("native") {
        "native".to_string()
    } else {
        "humanagent".to_string()
    };
    let effort = qs.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == "effort" && !v.trim().is_empty() {
            Some(v.trim().to_string())
        } else {
            None
        }
    });
    Some((prompt_mode, effort))
}
