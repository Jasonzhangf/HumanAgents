use super::cli_args::{build_agy_probe_args, resolve_agy_binary};
use ha_operators::retry_op::RetryError;
pub use ha_operators::stream_fold_op::{
    classify_agy_jsonl_event, extract_agy_tool_step_event, parse_agy_endpoint_marker,
    parse_agy_usage_output, should_auto_close_after_agy_turn, AgyJsonlEventKind,
};
use ha_types::KernelError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::process::Stdio;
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
            cached_input: u
                .get("cache_read_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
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

    pub fn take_step_usage_for_ledger(&mut self, step_key: u64) -> Option<AgyUsage> {
        let raw = self.step_usages.get(&step_key)?;
        if !self.emitted_steps.insert(step_key) {
            return None;
        }
        Some(raw.to_agy_usage())
    }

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
            return res.to_agy_usage();
        }
        AgyUsage::default()
    }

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

/// Calls `agy usage` CLI and returns parsed real-time AGY subscription quota via `AGY_QUOTA_FAMILY_SPEC_TABLE`.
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
    if !parsed
        .get("supported")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err("未能从 agy usage 解析出有效额度信息".to_string());
    }
    Ok(parsed)
}

pub fn classify_agy_error(err: &KernelError, aborted: bool) -> RetryError {
    ha_operators::stream_fold_op::classify_agy_error_message(&err.to_string(), aborted)
}

/// Minimal single-turn probe against `agy` CLI verifying `init.model` and `result.status == SUCCESS`.
pub async fn probe_agy_model(model: &str, effort: Option<&str>) -> Result<(String, u64), String> {
    let bin = resolve_agy_binary()?;
    let started = std::time::Instant::now();
    let req = json!({
        "event": "user",
        "message": { "role": "user", "content": "Reply with exactly: OK" }
    })
    .to_string();
    let stdin_stdio = super::create_stdin_stdio_for_line(&req)?;
    let mut cmd = Command::new(&bin);
    cmd.args(build_agy_probe_args(model, effort))
        .stdin(stdin_stdio)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 agy 探针失败：{e}"))?;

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
        match classify_agy_jsonl_event(&v) {
            Some(AgyJsonlEventKind::Init) => {
                init_model = v
                    .get("init")
                    .and_then(|o| o.get("model"))
                    .and_then(|m| m.as_str())
                    .map(ToString::to_string);
            }
            Some(AgyJsonlEventKind::Result) => {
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
            if s.is_empty() {
                None
            } else {
                Some(s.to_string())
            }
        })
        .unwrap_or_else(|| format!("agy 退出码 {:?}", out.status.code()));
    Err(detail)
}
