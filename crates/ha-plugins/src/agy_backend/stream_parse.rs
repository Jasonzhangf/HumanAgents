use super::cli_args::{build_agy_probe_args, build_agy_single_turn_args, resolve_agy_binary};
use ha_operators::retry_op::RetryError;
pub use ha_operators::stream_fold_op::{
    classify_agy_error_message, classify_agy_jsonl_event, extract_agy_tool_step_event,
    parse_agy_endpoint_marker, parse_agy_usage_output, AgyJsonlEventKind,
};
use ha_types::{KernelError, ModelRequest, ModelUsage};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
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

async fn wait_for_abort(rx: &mut tokio::sync::watch::Receiver<bool>) {
    if rx.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

use crate::ext_cli_common::{spawn_stderr_collector, TempPathGuard};

fn compose_single_turn_agy_prompt(
    data_root: &Path,
    staging_scope_id: &str,
    req: &ModelRequest,
) -> Result<(String, TempPathGuard), RetryError> {
    let mut has_staged = false;
    let mut parts: Vec<String> = Vec::new();
    for (idx, msg) in req.messages.iter().enumerate() {
        let img_note = if msg.images.is_empty() {
            None
        } else {
            has_staged = true;
            ha_runtime::plugins::stage_agy_message_images(
                data_root,
                staging_scope_id,
                idx,
                &msg.images,
            )?
        };
        let mut block = String::new();
        let content = msg.content.trim();
        if !content.is_empty() {
            if let Some(tag) =
                ha_operators::runtime_policy_tables::message_role_agy_tag(msg.role)
            {
                block.push_str(tag);
                block.push('\n');
            }
            block.push_str(content);
        }
        if let Some(note) = img_note {
            if !block.is_empty() {
                block.push_str("\n\n");
            }
            block.push_str(&note);
        }
        if !block.trim().is_empty() {
            parts.push(block);
        }
    }
    let guard = if has_staged {
        TempPathGuard::dir(
            data_root
                .join("artifacts")
                .join("agy-images")
                .join(staging_scope_id),
        )
    } else {
        TempPathGuard::none()
    };
    Ok((parts.join("\n\n"), guard))
}

pub(crate) trait AgySingleTurnHostExt {
    async fn invoke_agy_single_turn(
        &self,
        req: &ModelRequest,
        prompt_mode: &str,
        effort: Option<&str>,
        abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError>;
    async fn invoke_agy_single_turn_with_bin(
        &self,
        bin: &Path,
        req: &ModelRequest,
        effort: Option<&str>,
        abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError>;
}

impl AgySingleTurnHostExt for ha_runtime::KernelRuntime {
    async fn invoke_agy_single_turn(
        &self,
        req: &ModelRequest,
        _prompt_mode: &str,
        effort: Option<&str>,
        abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        if abort_rx.as_deref().is_some_and(|rx| *rx.borrow()) {
            return Err(RetryError {
                code: "task.aborted".into(),
                message: "请求已取消".into(),
                retryable: false,
            });
        }
        let bin = resolve_agy_binary().map_err(|err| classify_agy_error_message(&err, false))?;
        self.invoke_agy_single_turn_with_bin(&bin, req, effort, abort_rx, on_text_delta)
            .await
    }

    async fn invoke_agy_single_turn_with_bin(
        &self,
        bin: &Path,
        req: &ModelRequest,
        effort: Option<&str>,
        abort_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let _owned_abort_tx;
        let mut owned_abort_rx;
        let abort_rx = match abort_rx {
            Some(rx) => rx,
            None => {
                let (tx, rx) = tokio::sync::watch::channel(false);
                _owned_abort_tx = Some(tx);
                owned_abort_rx = rx;
                &mut owned_abort_rx
            }
        };
        if *abort_rx.borrow() {
            return Err(RetryError {
                code: "task.aborted".into(),
                message: "请求已取消".into(),
                retryable: false,
            });
        }
        let scope_id = format!("single-{}", uuid::Uuid::new_v4().simple());
        let (prompt_payload, _img_guard) =
            compose_single_turn_agy_prompt(&self.config.data_root, &scope_id, req)?;
        let line = json!({
            "event": "user",
            "message": { "role": "user", "content": prompt_payload }
        })
        .to_string();
        let stdin_stdio = super::create_stdin_stdio_for_line(&line)
            .map_err(|err| classify_agy_error_message(&err, false))?;
        let timeout_secs = (req.endpoint.timeout_ms.unwrap_or(120_000) / 1_000).clamp(30, 300);
        let cwd = self.config.agent_cwd.clone();
        let mut cmd = Command::new(bin);
        if cwd.is_dir() {
            cmd.current_dir(&cwd);
        }
        cmd.args(build_agy_single_turn_args(
            &req.endpoint.model,
            effort,
            timeout_secs,
        ))
        .stdin(stdin_stdio)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| classify_agy_error_message(&format!("启动 agy CLI 失败：{e}"), false))?;

        let stdout = child.stdout.take().ok_or_else(|| RetryError {
            code: "agy.non_retryable".into(),
            message: "agy stdout pipe 不可用".into(),
            retryable: false,
        })?;
        let stderr_handle = spawn_stderr_collector(child.stderr.take());

        let mut reader = BufReader::new(stdout).lines();
        let mut final_response: Option<String> = None;
        let mut streamed_text = String::new();
        let mut usage_acc = AgyUsageAccumulator::default();
        let mut result_error: Option<String> = None;
        let mut timed_out = false;
        let deadline = tokio::time::sleep(std::time::Duration::from_secs(timeout_secs + 15));
        tokio::pin!(deadline);

        loop {
            tokio::select! {
                biased;
                _ = wait_for_abort(abort_rx) => {
                    if let Err(err) = child.kill().await {
                        eprintln!("[agy] abort kill notice: {err}");
                    }
                    if let Err(err) = child.wait().await {
                        eprintln!("[agy] abort wait notice: {err}");
                    }
                    if let Err(err) = stderr_handle.await {
                        eprintln!("[agy] abort stderr join notice: {err}");
                    }
                    return Err(RetryError {
                        code: "task.aborted".into(),
                        message: "请求已取消".into(),
                        retryable: false,
                    });
                }
                _ = &mut deadline => {
                    timed_out = true;
                    if let Err(err) = child.kill().await {
                        eprintln!("[agy] timeout kill notice: {err}");
                    }
                    break;
                }
                next_line = reader.next_line() => {
                    match next_line {
                        Ok(Some(raw)) => {
                            let Ok(v) = serde_json::from_str::<Value>(raw.trim()) else {
                                continue;
                            };
                            match classify_agy_jsonl_event(&v) {
                                Some(AgyJsonlEventKind::Init) => {
                                    let actual_model = v
                                        .get("init")
                                        .and_then(|o| o.get("model"))
                                        .and_then(|m| m.as_str());
                                    if let Some(actual) = actual_model {
                                        if !actual.eq_ignore_ascii_case(&req.endpoint.model) {
                                            result_error = Some(format!(
                                                "AGY init.model 不一致：请求={}，实际={actual}",
                                                req.endpoint.model
                                            ));
                                            if let Err(err) = child.kill().await {
                                                eprintln!("[agy] model-mismatch kill notice: {err}");
                                            }
                                            break;
                                        }
                                    }
                                }
                                Some(AgyJsonlEventKind::StepUpdate) => {
                                    if let Some(su) = v.get("step_update") {
                                        if let Some(delta) = su.get("text_delta").and_then(|x| x.as_str()) {
                                            if !delta.is_empty() {
                                                streamed_text.push_str(delta);
                                                on_text_delta(delta);
                                            }
                                        }
                                        if let Some(u) = su.get("usage") {
                                            let step_idx = su.get("step_index").and_then(|x| x.as_u64());
                                            usage_acc.record_step_usage(step_idx, u);
                                        }
                                    }
                                }
                                Some(AgyJsonlEventKind::Result) => {
                                    if let Some(res) = v.get("result") {
                                        if let Some(u) = res.get("usage") {
                                            usage_acc.record_result_usage(u);
                                        }
                                        let st = res.get("status").and_then(|s| s.as_str()).unwrap_or("");
                                        if st.eq_ignore_ascii_case("SUCCESS") {
                                            final_response = Some(
                                                res.get("response")
                                                    .and_then(|r| r.as_str())
                                                    .unwrap_or_default()
                                                    .to_owned(),
                                            );
                                        } else {
                                            result_error = res
                                                .get("error")
                                                .and_then(|e| e.as_str())
                                                .or_else(|| res.get("response").and_then(|r| r.as_str()))
                                                .map(ToString::to_string)
                                                .or_else(|| Some(format!("AGY 返回状态 {st}")));
                                        }
                                    }
                                }
                                None => {}
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            result_error = Some(format!("读取 AGY 输出流失败：{e}"));
                            break;
                        }
                    }
                }
            }
        }

        let status = child.wait().await;
        let stderr_text = stderr_handle.await.unwrap_or_default();

        if timed_out {
            return Err(RetryError {
                code: "provider.timeout".into(),
                message: format!("AGY 单轮推理超时（>{}s）", timeout_secs + 15),
                retryable: true,
            });
        }
        if let Some(err_msg) = result_error {
            return Err(classify_agy_error_message(&err_msg, *abort_rx.borrow()));
        }
        match status {
            Ok(st) if !st.success() && final_response.is_none() => {
                let detail = if stderr_text.trim().is_empty() {
                    format!("AGY 进程异常退出（{st}）")
                } else {
                    format!("AGY 进程异常退出（{st}）：{}", stderr_text.trim())
                };
                return Err(classify_agy_error_message(&detail, *abort_rx.borrow()));
            }
            Err(e) => {
                return Err(classify_agy_error_message(
                    &format!("等待 AGY 退出失败：{e}"),
                    *abort_rx.borrow(),
                ));
            }
            Ok(_) => {}
        }

        let text = match final_response {
            Some(resp) if !resp.trim().is_empty() => resp,
            Some(_) if !streamed_text.trim().is_empty() => streamed_text,
            Some(_) => {
                return Err(classify_agy_error_message("AGY 未返回有效正文结果", false));
            }
            None if !streamed_text.trim().is_empty() => streamed_text,
            None => {
                return Err(classify_agy_error_message(
                    "AGY 输出流缺少成功结束事件",
                    false,
                ));
            }
        };

        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut total_cached = 0u64;
        let mut total_all = 0u64;
        let drained = usage_acc.drain_unemitted_usage();
        let has_usage = !drained.is_empty();
        for u in drained {
            total_in = total_in.saturating_add(u.input_tokens);
            total_out = total_out.saturating_add(u.output_tokens);
            total_cached = total_cached.saturating_add(u.cached_input_tokens);
            total_all = total_all.saturating_add(u.total_tokens);
        }
        let usage = has_usage.then_some(ModelUsage {
            input_tokens: Some(total_in),
            output_tokens: Some(total_out),
            cached_input_tokens: Some(total_cached),
            total_tokens: Some(total_all),
        });
        Ok((text, usage))
    }
}
