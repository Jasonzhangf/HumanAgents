//! AGY CLI Managed Execution Backend Operator (`kind = "agy"`).
//!
//! Reuses the task's `agy` CLI `--conversation <id>` across turns (persisted under
//! `~/.humanagent/tasks/<task_id>/agy-session.json`) so Gemini/Claude prompt KV caches stay warm,
//! rotating cleanly when model/mode/cwd changes or context size reaches `AGY_SESSION_COMPACT_TOKEN_LIMIT`.
//! Supports two configurable prompt modes:
//! - `"humanagent"`: passes `--disable-slash-commands` and injects HumanAgent's role system prompt,
//!   compressed checkpoint/memory context, and structured summary contract.
//! - `"native"`: preserves AGY's native system prompt & skills while exposing HumanAgent's built-in
//!   orchestration and context tools via the local `/api/tasks/{id}/kernel-tool` bridge endpoint.

use crate::KernelRuntime;
use ha_operators::retry_op::RetryError;
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, KernelError, SandboxMode, SubagentRole, TaskSnapshot,
    TaskStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// Rotate a persisted AGY conversation once its latest single-step context window reaches 180K tokens.
pub const AGY_SESSION_COMPACT_TOKEN_LIMIT: u64 = 180_000;

/// Persisted AGY CLI conversation binding for a HumanAgent task (`~/.humanagent/tasks/<task_id>/agy-session.json`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgySessionRecord {
    pub conversation_id: String,
    pub model: String,
    pub prompt_mode: String,
    pub cwd: String,
    pub cumulative_tokens: u64,
    pub turn_count: u32,
    pub updated_at: String,
}

pub fn agy_session_path(data_root: &std::path::Path, task_id: &str) -> PathBuf {
    data_root.join("tasks").join(task_id).join("agy-session.json")
}

pub fn load_reusable_agy_session(
    data_root: &std::path::Path,
    task_id: &str,
    model: &str,
    prompt_mode: &str,
    cwd: &str,
) -> Option<AgySessionRecord> {
    let path = agy_session_path(data_root, task_id);
    let raw = std::fs::read_to_string(path).ok()?;
    let rec: AgySessionRecord = serde_json::from_str(&raw).ok()?;
    if rec.conversation_id.trim().is_empty() {
        return None;
    }
    if !rec.model.eq_ignore_ascii_case(model)
        || rec.prompt_mode != prompt_mode
        || rec.cwd != cwd
        || rec.cumulative_tokens >= AGY_SESSION_COMPACT_TOKEN_LIMIT
    {
        return None;
    }
    Some(rec)
}

pub fn save_agy_session(
    data_root: &std::path::Path,
    task_id: &str,
    record: &AgySessionRecord,
) {
    let path = agy_session_path(data_root, task_id);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(payload) = serde_json::to_string_pretty(record) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, payload).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn clear_agy_session(data_root: &std::path::Path, task_id: &str) {
    let path = agy_session_path(data_root, task_id);
    let _ = std::fs::remove_file(path);
}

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
}

/// Accumulates AGY per-turn token usage accurately across `step_update.usage` and `result.usage`.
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
    next_anon_step: u64,
    result_usage: Option<AgyRawUsage>,
}

impl AgyUsageAccumulator {
    pub fn record_step_usage(&mut self, step_index: Option<u64>, u: &Value) {
        let raw = AgyRawUsage::from_value(u);
        if raw.uncached_input == 0 && raw.cached_input == 0 && raw.output == 0 {
            return;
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
pub const AGY_READONLY_SETTINGS_JSON: &str =
    r#"{"permissions":{"allow":["read_file(*)"],"deny":["write_file(*)","command(*)"]}}"#;

#[derive(Debug, Clone)]
pub struct AgyTurnOutput {
    pub response_text: String,
    pub conversation_id: Option<String>,
    pub effective_model: String,
    pub usage: AgyUsage,
    pub latency_ms: u64,
    pub file_changes: Vec<FileChangeRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgyToolStepState {
    Active,
    Done,
    Error,
}

#[derive(Debug, Clone)]
pub struct AgyToolStepEvent {
    pub call_id: String,
    pub tool_name: String,
    pub state: AgyToolStepState,
    pub parameters: Value,
    pub duration_ms: u64,
    pub error_message: Option<String>,
    pub file_change_path: Option<String>,
}

pub fn resolve_agy_binary() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("HUMANAGENT_AGY_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let local_bin = PathBuf::from(home).join(".local").join("bin").join("agy");
        if local_bin.is_file() {
            return Ok(local_bin);
        }
    }
    for cand in ["/opt/homebrew/bin/agy", "/usr/local/bin/agy"] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err("未找到本机 agy CLI 可执行文件（期望 ~/.local/bin/agy 或 PATH 中）".to_string())
}

/// Calls `agy models` and parses the live model catalog (`<model_id>\t<label>`).
pub async fn list_agy_models() -> Result<Vec<String>, String> {
    let bin = resolve_agy_binary()?;
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        Command::new(&bin)
            .arg("models")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| "agy models 超时（>20s）".to_string())?
    .map_err(|e| format!("执行 agy models 失败：{e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("agy models 返回非零退出码：{}", stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut models = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Fetching")
            || trimmed.starts_with("Available")
            || trimmed.starts_with("MODEL")
        {
            continue;
        }
        if let Some(id) = trimmed.split_whitespace().next() {
            let clean = id.trim();
            if !clean.is_empty()
                && clean.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !models.iter().any(|m| m == clean)
            {
                models.push(clean.to_string());
            }
        }
    }
    if models.is_empty() {
        return Err("agy models 返回空模型目录".to_string());
    }
    Ok(models)
}

/// Parses `agy usage` CLI output into the unified HumanAgent subscription quota JSON schema.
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
pub(crate) fn build_agy_probe_args(model: &str, effort: Option<&str>) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--effort".to_string());
        args.push(eff.to_string());
    }
    args.extend(
        [
            "--settings",
            AGY_READONLY_SETTINGS_JSON,
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "30s",
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

/// Builds CLI arguments for a live AGY turn with hard read-only isolation for read-only roles.
pub fn build_agy_turn_args(
    model: &str,
    effort: Option<&str>,
    is_readonly_role: bool,
    is_turbo: bool,
    prompt_mode: &str,
    resume_conversation_id: Option<&str>,
) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--effort".to_string());
        args.push(eff.to_string());
    }
    if let Some(cid) = resume_conversation_id.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--conversation".to_string());
        args.push(cid.to_string());
    }
    if is_readonly_role {
        args.push("--settings".to_string());
        args.push(AGY_READONLY_SETTINGS_JSON.to_string());
    } else if is_turbo {
        args.push("--mode".to_string());
        args.push("auto".to_string());
        args.push("--dangerously-skip-permissions".to_string());
    } else {
        args.push("--mode".to_string());
        args.push("accept-edits".to_string());
    }
    if prompt_mode != "native" {
        args.push("--disable-slash-commands".to_string());
    }
    args.extend(
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "0",
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

/// Parses AGY `step_update` JSON for `step_type == "tool"` into structured Journal events.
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
pub fn build_agy_prompt_payload(
    prompt_mode: &str,
    subagent_role: Option<SubagentRole>,
    is_readonly_role: bool,
    task_id: &str,
    holder: &str,
    cwd_display: &str,
    port: u16,
    system_prompt: &str,
    user_context_prompt: &str,
) -> String {
    if prompt_mode != "native" {
        return format!(
            "[HumanAgent 角色系统提示词与执行合同]\n{system_prompt}\n\n[HumanAgent 压缩上下文与任务指令]\n{user_context_prompt}\n\n[交付要求]\n请严格遵守上述角色边界与写域约束，完成后输出清晰的 Markdown 总结（包含：目标、过程、结果、下一步建议）。"
        );
    }

    match subagent_role {
        Some(SubagentRole::Planner) => format!(
            "[HumanAgent Planner 角色交付合同]\n你正在作为 HumanAgent 的只读规划子代理（Planner）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读源码、配置与文档，严禁修改文件或执行命令。\n- 单轮直出：不要反问用户，直接输出可执行的结构化 Markdown 方案（包含：目标与范围、改动文件与写域划分、执行步骤、验收标准与风险）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        Some(SubagentRole::Reviewer) => format!(
            "[HumanAgent Reviewer 角色交付合同]\n你正在作为 HumanAgent 的独立只读审查子代理（Reviewer）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读代码与变更证据，严禁修改文件或执行命令。\n- 单轮直出：不要反问用户，直接给出明确的 Markdown 审查结论（包含：结论[通过/驳回]、逐项问题与源码位置、缺失验收与修复建议）。\n\n审查目标与上下文：\n{user_context_prompt}"
        ),
        Some(SubagentRole::Worker) => format!(
            "[HumanAgent Worker 角色交付合同]\n你正在作为 HumanAgent 的执行子代理（Worker）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 专注交付：在分配的工作目录与写域内完成实现和验证；不要越权创建跨项目工单或外部任务。\n- 单轮直出：不要反问用户（确遇外部阻塞时直接说明卡点与已试路径），完成后输出清晰的 Markdown 交付总结（包含：目标、改动文件、验证命令与结果、剩余风险）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        None if is_readonly_role => format!(
            "[HumanAgent 只读角色交付合同]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：严禁修改文件或执行命令。\n- 单轮直出：完成后直接输出清晰的 Markdown 总结（包含目标、依据、结论与下一步建议）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        None => format!(
            "[HumanAgent 内置编排与上下文工具桥接]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。你可以使用你自身的默认系统提示词与原生工具完成工作；如需调用 HumanAgent 的内置编排或上下文管理工具（`scope.status`、`task.create`、`ticket.create`、`checkpoint.read`、`board.read`、`ask.agent`、`memory.propose_approval`），请直接通过本地 HTTP POST 调用：\n`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"<工具名>\",\"arguments\":{{...}}}}'`\n\n任务目标与上下文：\n{user_context_prompt}\n\n完成后请给出清晰的 Markdown 总结（包含目标、过程、结果与下一步建议）。"
        ),
    }
}

/// Classifies an AGY execution failure into retryable transient vs non-retryable fatal error.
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

impl KernelRuntime {
    /// Executes one full Live Run via `agy` CLI, reusing the task's persisted `--conversation` ID
    /// with incremental user input when eligible (with transparent one-shot fallback to a fresh
    /// conversation on resume failure), streaming `model.text` updates to Journal and returning
    /// final response + accurate per-turn token usage.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_agy_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        model: &str,
        prompt_mode: &str,
        effort: Option<&str>,
        system_prompt: &str,
        user_context_prompt: &str,
        incremental_prompt: Option<&str>,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AgyTurnOutput, KernelError> {
        let bin = resolve_agy_binary().map_err(KernelError::Invalid)?;
        let cwd = snap
            .workspace_cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());
        let cwd_display = cwd.display().to_string();

        let is_readonly_role = matches!(
            snap.subagent_role,
            Some(SubagentRole::Planner | SubagentRole::Reviewer)
        ) || matches!(
            ConsoleAgentRole::from_agent_key(holder),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Memory
        );
        let is_turbo = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.sandbox_mode == SandboxMode::Turbo
        };
        let port = self.config.port;

        let full_payload = build_agy_prompt_payload(
            prompt_mode,
            snap.subagent_role,
            is_readonly_role,
            task_id,
            holder,
            &cwd_display,
            port,
            system_prompt,
            user_context_prompt,
        );
        let inc_trimmed = incremental_prompt.map(str::trim).filter(|s| !s.is_empty());
        let reusable_session = if inc_trimmed.is_some() {
            load_reusable_agy_session(
                &self.config.data_root,
                task_id,
                model,
                prompt_mode,
                &cwd_display,
            )
        } else {
            None
        };

        let (out, context_tokens, prior_turns) = if let (Some(rec), Some(inc_msg)) =
            (reusable_session.as_ref(), inc_trimmed)
        {
            match self
                .run_agy_turn_once(
                    &bin,
                    &cwd,
                    task_id,
                    model,
                    effort,
                    is_readonly_role,
                    is_turbo,
                    prompt_mode,
                    Some(rec.conversation_id.as_str()),
                    inc_msg,
                    abort_rx,
                )
                .await
            {
                Ok((out, ctx_tokens)) => (out, ctx_tokens, rec.turn_count),
                Err(err) if *abort_rx.borrow() => return Err(err),
                Err(_) => {
                    clear_agy_session(&self.config.data_root, task_id);
                    let (out, ctx_tokens) = self
                        .run_agy_turn_once(
                            &bin,
                            &cwd,
                            task_id,
                            model,
                            effort,
                            is_readonly_role,
                            is_turbo,
                            prompt_mode,
                            None,
                            &full_payload,
                            abort_rx,
                        )
                        .await?;
                    (out, ctx_tokens, 0)
                }
            }
        } else {
            let (out, ctx_tokens) = self
                .run_agy_turn_once(
                    &bin,
                    &cwd,
                    task_id,
                    model,
                    effort,
                    is_readonly_role,
                    is_turbo,
                    prompt_mode,
                    None,
                    &full_payload,
                    abort_rx,
                )
                .await?;
            (out, ctx_tokens, 0)
        };

        if let Some(ref cid) = out.conversation_id {
            if !cid.trim().is_empty() {
                save_agy_session(
                    &self.config.data_root,
                    task_id,
                    &AgySessionRecord {
                        conversation_id: cid.clone(),
                        model: out.effective_model.clone(),
                        prompt_mode: prompt_mode.to_string(),
                        cwd: cwd_display,
                        cumulative_tokens: context_tokens,
                        turn_count: prior_turns.saturating_add(1),
                        updated_at: chrono::Utc::now()
                            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    },
                );
            }
        }

        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agy_turn_once(
        self: &Arc<Self>,
        bin: &std::path::Path,
        cwd: &std::path::Path,
        task_id: &str,
        model: &str,
        effort: Option<&str>,
        is_readonly_role: bool,
        is_turbo: bool,
        prompt_mode: &str,
        resume_conversation_id: Option<&str>,
        prompt_payload: &str,
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<(AgyTurnOutput, u64), KernelError> {
        let started = std::time::Instant::now();
        let mut cmd = Command::new(bin);
        cmd.current_dir(cwd)
            .args(build_agy_turn_args(
                model,
                effort,
                is_readonly_role,
                is_turbo,
                prompt_mode,
                resume_conversation_id,
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| KernelError::Invalid(format!("启动 agy CLI 失败：{e}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            let line = json!({
                "event": "user",
                "message": { "role": "user", "content": prompt_payload }
            })
            .to_string();
            let _ = stdin.write_all(format!("{line}\n").as_bytes()).await;
            let _ = stdin.flush().await;
            drop(stdin);
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| KernelError::Invalid("agy stdout pipe 不可用".into()))?;
        let stderr = child.stderr.take();
        let stderr_handle = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(mut err_pipe) = stderr {
                use tokio::io::AsyncReadExt;
                let _ = err_pipe.read_to_string(&mut buf).await;
            }
            buf
        });

        let mut reader = BufReader::new(stdout).lines();
        let mut conversation_id: Option<String> = resume_conversation_id.map(ToString::to_string);
        let mut effective_model = model.to_string();
        let mut final_response = String::new();
        let mut streamed_text = String::new();
        let mut usage_acc = AgyUsageAccumulator::default();
        let mut result_error: Option<String> = None;
        let mut seen_tool_calls: HashSet<String> = HashSet::new();
        let mut seen_file_changes: HashSet<String> = HashSet::new();
        let mut file_changes: Vec<FileChangeRecord> = Vec::new();

        loop {
            tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        let _ = child.kill().await;
                        return Err(KernelError::Invalid("AGY 任务已被中止".into()));
                    }
                }
                next_line = reader.next_line() => {
                    match next_line {
                        Ok(Some(line)) => {
                            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                                continue;
                            };
                            if let Some(cid) = v.get("conversation_id").and_then(|x| x.as_str()) {
                                conversation_id = Some(cid.to_string());
                            }
                            match v.get("event").and_then(|e| e.as_str()) {
                                Some("init") => {
                                    if let Some(m) = v.get("init").and_then(|o| o.get("model")).and_then(|x| x.as_str()) {
                                        effective_model = m.to_string();
                                        if !effective_model.eq_ignore_ascii_case(model) {
                                            let _ = child.kill().await;
                                            return Err(KernelError::Invalid(format!(
                                                "AGY init.model 不一致：请求={model}，实际={effective_model}"
                                            )));
                                        }
                                    }
                                }
                                Some("step_update") => {
                                    if let Some(su) = v.get("step_update") {
                                        if let Some(tool_ev) = extract_agy_tool_step_event(su) {
                                            if seen_tool_calls.insert(tool_ev.call_id.clone()) {
                                                let mut cm = BTreeMap::new();
                                                cm.insert("callId".into(), Value::String(tool_ev.call_id.clone()));
                                                cm.insert("name".into(), Value::String(tool_ev.tool_name.clone()));
                                                cm.insert("arguments".into(), tool_ev.parameters.clone());
                                                cm.insert("backend".into(), Value::String("agy".into()));
                                                let _ = self.store.append(
                                                    &self.store.journal_path(task_id),
                                                    "tool.call",
                                                    cm,
                                                );
                                                self.broadcast_update(
                                                    "tool.started",
                                                    json!({ "taskId": task_id, "name": tool_ev.tool_name }),
                                                );
                                            }
                                            if matches!(
                                                tool_ev.state,
                                                AgyToolStepState::Done | AgyToolStepState::Error
                                            ) {
                                                let ok = tool_ev.state == AgyToolStepState::Done;
                                                let output_preview = if ok {
                                                    if let Some(ref p) = tool_ev.file_change_path {
                                                        format!("AGY 工具 `{}` 已完成（{}）", tool_ev.tool_name, p)
                                                    } else {
                                                        format!("AGY 工具 `{}` 已完成", tool_ev.tool_name)
                                                    }
                                                } else {
                                                    tool_ev
                                                        .error_message
                                                        .clone()
                                                        .unwrap_or_else(|| format!("AGY 工具 `{}` 执行失败", tool_ev.tool_name))
                                                };
                                                let mut rm = BTreeMap::new();
                                                rm.insert("callId".into(), Value::String(tool_ev.call_id.clone()));
                                                rm.insert("name".into(), Value::String(tool_ev.tool_name.clone()));
                                                rm.insert("ok".into(), Value::Bool(ok));
                                                rm.insert("durationMs".into(), Value::from(tool_ev.duration_ms));
                                                rm.insert("output".into(), Value::String(output_preview));
                                                rm.insert("backend".into(), Value::String("agy".into()));
                                                let _ = self.store.append(
                                                    &self.store.journal_path(task_id),
                                                    "tool.result",
                                                    rm,
                                                );
                                                self.broadcast_update(
                                                    "tool.completed",
                                                    json!({ "taskId": task_id, "name": tool_ev.tool_name }),
                                                );
                                                if let Some(fc_path) = tool_ev.file_change_path {
                                                    if seen_file_changes.insert(fc_path.clone()) {
                                                        file_changes.push(FileChangeRecord {
                                                            path: fc_path,
                                                            added: 0,
                                                            removed: 0,
                                                            diff: None,
                                                        });
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(delta) = su.get("text_delta").and_then(|x| x.as_str()) {
                                            if !delta.is_empty() {
                                                streamed_text.push_str(delta);
                                                let mut m = BTreeMap::new();
                                                m.insert("text".into(), Value::String(delta.to_string()));
                                                let _ = self.store.append(&self.store.journal_path(task_id), "model.text", m);
                                                self.broadcast_update("model.text", json!({ "taskId": task_id }));
                                            }
                                        }
                                        if let Some(u) = su.get("usage") {
                                            let step_idx = su.get("step_index").and_then(|x| x.as_u64());
                                            usage_acc.record_step_usage(step_idx, u);
                                        }
                                    }
                                }
                                Some("result") => {
                                    if let Some(res) = v.get("result") {
                                        if let Some(u) = res.get("usage") {
                                            usage_acc.record_result_usage(u);
                                        }
                                        let st = res.get("status").and_then(|s| s.as_str()).unwrap_or("");
                                        if st.eq_ignore_ascii_case("SUCCESS") {
                                            if let Some(resp) = res.get("response").and_then(|r| r.as_str()) {
                                                final_response = resp.to_string();
                                            }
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
                                _ => {}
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

        let status = child.wait().await.ok();
        let stderr_text = stderr_handle.await.unwrap_or_default();
        if let Some(err_msg) = result_error {
            return Err(KernelError::Invalid(err_msg));
        }
        if let Some(st) = status {
            if !st.success() && final_response.trim().is_empty() {
                let detail = if stderr_text.trim().is_empty() {
                    format!("AGY 进程异常退出（{st}）")
                } else {
                    stderr_text.trim().to_string()
                };
                return Err(KernelError::Invalid(detail));
            }
        }

        let response_text = if !final_response.trim().is_empty() {
            final_response
        } else {
            streamed_text
        };
        if response_text.trim().is_empty() {
            return Err(KernelError::Invalid("AGY 未返回有效正文结果".into()));
        }

        let usage = usage_acc.finish_turn_usage();
        let ctx_tokens = usage_acc.context_window_tokens();
        Ok((
            AgyTurnOutput {
                response_text,
                conversation_id,
                effective_model,
                usage,
                latency_ms: started.elapsed().as_millis() as u64,
                file_changes,
            },
            ctx_tokens,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
    use ha_operators::task_ops::TaskCreateInput;

    #[test]
    fn build_agy_probe_args_uses_duration_unit_for_print_timeout() {
        let args = build_agy_probe_args("gemini-4-neon-medium", Some("medium"));
        let idx = args
            .iter()
            .position(|a| a == "--print-timeout")
            .expect("missing --print-timeout flag");
        assert_eq!(args.get(idx + 1).map(String::as_str), Some("30s"));
        assert!(args.iter().any(|a| a == "--effort"));
        assert!(args.iter().any(|a| a == "medium"));
    }

    #[test]
    fn parse_agy_endpoint_marker_distinguishes_modes_and_effort() {
        assert_eq!(
            parse_agy_endpoint_marker("agy://native?effort=high"),
            Some(("native".to_string(), Some("high".to_string())))
        );
        assert_eq!(
            parse_agy_endpoint_marker("agy://humanagent?effort=medium"),
            Some(("humanagent".to_string(), Some("medium".to_string())))
        );
        assert_eq!(
            parse_agy_endpoint_marker("agy://other"),
            Some(("humanagent".to_string(), None))
        );
        assert_eq!(parse_agy_endpoint_marker("http://127.0.0.1:4444"), None);
    }

    #[test]
    fn should_auto_close_respects_kernel_tool_transitions_and_live_children() {
        let dir = std::env::temp_dir().join(format!(
            "ha-agy-close-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "AGY close check".into(),
                    directive: "Check auto close rules".into(),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let mut snap = created.snapshot;
        snap.status = TaskStatus::Running;
        snap.current_owner = Some("gp-mvp:ceo".to_string());

        assert!(should_auto_close_after_agy_turn(&snap, "gp-mvp:ceo", false));
        assert!(!should_auto_close_after_agy_turn(&snap, "gp-mvp:ceo", true));

        let mut handed_off = snap.clone();
        handed_off.current_owner = Some("proj-a:explicit".to_string());
        assert!(!should_auto_close_after_agy_turn(&handed_off, "gp-mvp:ceo", false));

        for non_closing_status in [
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Stopped,
            TaskStatus::Failed,
        ] {
            let mut s = snap.clone();
            s.status = non_closing_status;
            assert!(!should_auto_close_after_agy_turn(&s, "gp-mvp:ceo", false));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_pool_config_exposes_agy_prompt_mode() {
        let dir = std::env::temp_dir().join(format!(
            "ha-agy-pool-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let view = rt
            .upsert_provider_pool_entry(ProviderPoolEntry {
                id: "agy-native-test".into(),
                kind: "agy".into(),
                label: Some("AGY Native".into()),
                enabled: true,
                protocol: None,
                base_url: None,
                api_key: None,
                profile: None,
                model: Some("gemini-4-neon-medium".into()),
                models: vec!["gemini-4-neon-medium".into()],
                headers: BTreeMap::new(),
                effort: Some("medium".into()),
                prompt_mode: Some("native".into()),
                custom_system_prompt: None,
                timeout_ms: None,
            })
            .unwrap();
        let pool = view
            .get("pool")
            .and_then(|v| v.as_array())
            .expect("pool array");
        let entry = pool
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some("agy-native-test"))
            .expect("agy-native-test entry");
        assert_eq!(
            entry.get("promptMode").and_then(|v| v.as_str()),
            Some("native")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_agy_turn_args_enforces_hard_readonly_deny_settings() {
        let ro_args = build_agy_turn_args(
            "gemini-4-neon-medium",
            Some("medium"),
            true,
            true,
            "humanagent",
            None,
        );
        assert!(ro_args.iter().any(|a| a == "--settings"));
        assert!(ro_args.iter().any(|a| a == AGY_READONLY_SETTINGS_JSON));
        assert!(!ro_args.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!ro_args.iter().any(|a| a == "plan"));
        assert!(ro_args.iter().any(|a| a == "--disable-slash-commands"));
        assert!(!ro_args.iter().any(|a| a == "--conversation"));

        let worker_turbo = build_agy_turn_args(
            "gemini-4-neon-medium",
            None,
            false,
            true,
            "native",
            Some("cid-123"),
        );
        assert!(worker_turbo.iter().any(|a| a == "auto"));
        assert!(worker_turbo.iter().any(|a| a == "--dangerously-skip-permissions"));
        assert!(!worker_turbo.iter().any(|a| a == "--disable-slash-commands"));
        assert!(!worker_turbo.iter().any(|a| a == "--settings"));
        let cid_idx = worker_turbo
            .iter()
            .position(|a| a == "--conversation")
            .expect("missing --conversation flag");
        assert_eq!(worker_turbo.get(cid_idx + 1).map(String::as_str), Some("cid-123"));
    }

    #[test]
    fn agy_usage_accumulator_sums_per_step_and_includes_cache_read_in_input() {
        let mut acc = AgyUsageAccumulator::default();
        // Simulated resumed turn (Turn 2): step_update reports per-step uncached + cached,
        // while result.usage reports cumulative totals across Turn 1 + Turn 2.
        acc.record_step_usage(
            Some(1),
            &json!({ "input_tokens": 2286, "output_tokens": 22, "cache_read_tokens": 24201 }),
        );
        // Repeated update for same step_index must not double-count.
        acc.record_step_usage(
            Some(1),
            &json!({ "input_tokens": 2286, "output_tokens": 22, "cache_read_tokens": 24201 }),
        );
        acc.record_result_usage(&json!({
            "input_tokens": 28536,
            "output_tokens": 49,
            "cache_read_tokens": 24201,
            "total_tokens": 28585
        }));

        let usage = acc.finish_turn_usage();
        assert_eq!(usage.input_tokens, 26_487);
        assert_eq!(usage.cached_input_tokens, 24_201);
        assert_eq!(usage.output_tokens, 22);
        assert_eq!(usage.total_tokens, 26_509);
        assert!(usage.cached_input_tokens <= usage.input_tokens);
        assert_eq!(acc.context_window_tokens(), 26_509);
    }

    #[test]
    fn agy_session_record_reuses_matching_session_and_rotates_on_drift_or_limit() {
        let dir = std::env::temp_dir().join(format!(
            "ha-agy-session-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rec = AgySessionRecord {
            conversation_id: "cid-abc".into(),
            model: "gemini-4-hydrogen-medium".into(),
            prompt_mode: "native".into(),
            cwd: "/tmp/repo".into(),
            cumulative_tokens: 42_000,
            turn_count: 2,
            updated_at: "2026-12-06T00:00:00Z".into(),
        };
        save_agy_session(&dir, "task-1", &rec);

        let loaded = load_reusable_agy_session(
            &dir,
            "task-1",
            "gemini-4-hydrogen-medium",
            "native",
            "/tmp/repo",
        );
        assert_eq!(loaded, Some(rec.clone()));

        // Model/mode/cwd drift must rotate (return None).
        assert_eq!(
            load_reusable_agy_session(&dir, "task-1", "claude-opus-5-5-medium", "native", "/tmp/repo"),
            None
        );
        assert_eq!(
            load_reusable_agy_session(&dir, "task-1", "gemini-4-hydrogen-medium", "humanagent", "/tmp/repo"),
            None
        );
        assert_eq!(
            load_reusable_agy_session(&dir, "task-1", "gemini-4-hydrogen-medium", "native", "/tmp/other"),
            None
        );

        // Reaching token limit must rotate.
        let over = AgySessionRecord {
            cumulative_tokens: AGY_SESSION_COMPACT_TOKEN_LIMIT,
            ..rec
        };
        save_agy_session(&dir, "task-1", &over);
        assert_eq!(
            load_reusable_agy_session(&dir, "task-1", "gemini-4-hydrogen-medium", "native", "/tmp/repo"),
            None
        );

        clear_agy_session(&dir, "task-1");
        assert!(!agy_session_path(&dir, "task-1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_agy_tool_step_event_parses_active_done_error_and_file_changes() {
        let active = json!({
            "step_index": 2,
            "state": "ACTIVE",
            "step_type": "tool",
            "tool_name": "write_file",
            "tool_info": {
                "name": "write_file",
                "parameters": { "Path": "/tmp/demo.rs" }
            }
        });
        let ev_active = extract_agy_tool_step_event(&active).expect("active tool");
        assert_eq!(ev_active.call_id, "agy-step-2");
        assert_eq!(ev_active.state, AgyToolStepState::Active);
        assert_eq!(ev_active.file_change_path, None);

        let done = json!({
            "step_index": 2,
            "state": "DONE",
            "step_type": "tool",
            "tool_name": "write_file",
            "duration_seconds": 0.472,
            "tool_info": {
                "name": "write_file",
                "parameters": { "Path": "/tmp/demo.rs" }
            }
        });
        let ev_done = extract_agy_tool_step_event(&done).expect("done tool");
        assert_eq!(ev_done.state, AgyToolStepState::Done);
        assert_eq!(ev_done.duration_ms, 472);
        assert_eq!(ev_done.file_change_path.as_deref(), Some("/tmp/demo.rs"));

        let denied = json!({
            "step_index": 3,
            "state": "ERROR",
            "step_type": "tool",
            "tool_name": "run_command",
            "duration_seconds": 0.545,
            "tool_info": {
                "name": "run_command",
                "parameters": { "CommandLine": "echo hi" },
                "error": {
                    "type": "TOOL_ERROR",
                    "message": "Permission denied for command(echo hi)."
                }
            }
        });
        let ev_err = extract_agy_tool_step_event(&denied).expect("error tool");
        assert_eq!(ev_err.state, AgyToolStepState::Error);
        assert_eq!(ev_err.file_change_path, None);
        assert_eq!(
            ev_err.error_message.as_deref(),
            Some("Permission denied for command(echo hi).")
        );
    }

    #[test]
    fn classify_agy_error_distinguishes_transient_vs_fatal_and_aborted() {
        let aborted = classify_agy_error(&KernelError::Invalid("any".into()), true);
        assert!(!aborted.retryable);
        assert_eq!(aborted.code, "task.aborted");

        let mismatch = classify_agy_error(
            &KernelError::Invalid("AGY init.model 不一致：请求=a，实际=b".into()),
            false,
        );
        assert!(!mismatch.retryable);

        let missing_bin = classify_agy_error(
            &KernelError::Invalid("未找到本机 agy CLI 可执行文件".into()),
            false,
        );
        assert!(!missing_bin.retryable);

        let transient = classify_agy_error(
            &KernelError::Invalid("AGY 进程异常退出（exit status: 1）: HTTP 429 rate limit".into()),
            false,
        );
        assert!(transient.retryable);
        assert_eq!(transient.code, "agy.transient");
    }

    #[tokio::test]
    async fn transient_retry_recovers_after_failures_and_stops_on_non_retryable() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let res = ha_operators::retry_op::run_with_retry_cancelable(
            10,
            1,
            None,
            move |_| {
                let c = Arc::clone(&calls_c);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        Err(classify_agy_error(
                            &KernelError::Invalid("temporary 503 upstream".into()),
                            false,
                        ))
                    } else {
                        Ok("recovered")
                    }
                }
            },
            |_, _, _| {},
        )
        .await;
        assert_eq!(res.unwrap(), "recovered");
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let fatal_calls = Arc::new(AtomicUsize::new(0));
        let fc = Arc::clone(&fatal_calls);
        let fatal_res: Result<&str, RetryError> = ha_operators::retry_op::run_with_retry_cancelable(
            10,
            1,
            None,
            move |_| {
                let c = Arc::clone(&fc);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err(classify_agy_error(
                        &KernelError::Invalid("AGY init.model 不一致：请求=a，实际=b".into()),
                        false,
                    ))
                }
            },
            |_, _, _| {},
        )
        .await;
        assert!(fatal_res.is_err());
        assert_eq!(fatal_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn build_agy_prompt_payload_omits_kernel_tool_curl_for_subagents_and_readonly() {
        let planner = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Planner),
            true,
            "t1",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Plan feature X",
        );
        assert!(planner.contains("Planner 角色交付合同"));
        assert!(!planner.contains("/kernel-tool"));
        assert!(!planner.contains("SYS"));

        let reviewer = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Reviewer),
            true,
            "t2",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Review diff",
        );
        assert!(reviewer.contains("Reviewer 角色交付合同"));
        assert!(!reviewer.contains("/kernel-tool"));

        let worker = build_agy_prompt_payload(
            "native",
            Some(SubagentRole::Worker),
            false,
            "t3",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Implement fix",
        );
        assert!(worker.contains("Worker 角色交付合同"));
        assert!(!worker.contains("/kernel-tool"));

        let implicit = build_agy_prompt_payload(
            "native",
            None,
            false,
            "t4",
            "proj:implicit",
            "/tmp/repo",
            10086,
            "SYS",
            "Orchestrate",
        );
        assert!(implicit.contains("/api/tasks/t4/kernel-tool"));
    }

    #[test]
    fn parses_agy_usage_quota_output_for_gemini_and_claude_models() {
        let sample = "\r⠋ Fetching usage...\rQuota:\nGemini Models          Weekly Limit Remaining     87%   2026-12-12 14:45 PST\nGemini Models          Five Hour Limit Remaining  94%   2026-12-06 05:45 PST\nClaude and GPT models  Weekly Limit Remaining     100%  1969-12-31 16:00 PST\nClaude and GPT models  Five Hour Limit Remaining  80%   2026-12-06 05:45 PST\n";
        let g = parse_agy_usage_output(sample, Some("gemini-4-neon-medium"));
        assert_eq!(g["supported"], true);
        assert_eq!(g["planType"], "AGY · Gemini");
        assert_eq!(g["primaryWindow"]["usedPercent"], 6.0);
        assert_eq!(g["secondaryWindow"]["usedPercent"], 13.0);
        assert_eq!(g["agyBuckets"].as_array().unwrap().len(), 2);

        let c = parse_agy_usage_output(sample, Some("claude-opus-5-5-medium"));
        assert_eq!(c["supported"], true);
        assert_eq!(c["planType"], "AGY · Claude/GPT");
        assert_eq!(c["primaryWindow"]["usedPercent"], 20.0);
        assert_eq!(c["secondaryWindow"]["usedPercent"], 0.0);
    }
}
