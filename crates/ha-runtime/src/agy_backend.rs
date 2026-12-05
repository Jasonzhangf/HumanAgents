//! AGY CLI Managed Execution Backend Operator (`kind = "agy"`).
//!
//! Spawns a fresh `agy` CLI process per Live Run (never reusing stale `--conversation` IDs across
//! compressed runs so HumanAgent retains sole ownership of Checkpoint + Summary compression).
//! Supports two configurable prompt modes:
//! - `"humanagent"`: passes `--disable-slash-commands` and injects HumanAgent's role system prompt,
//!   compressed checkpoint/memory context, and structured summary contract.
//! - `"native"`: preserves AGY's native system prompt & skills while exposing HumanAgent's built-in
//!   orchestration and context tools via the local `/api/tasks/{id}/kernel-tool` bridge endpoint.

use crate::KernelRuntime;
use ha_types::{ConsoleAgentRole, KernelError, SandboxMode, SubagentRole, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone, Default)]
pub struct AgyUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct AgyTurnOutput {
    pub response_text: String,
    pub conversation_id: Option<String>,
    pub effective_model: String,
    pub usage: AgyUsage,
    pub latency_ms: u64,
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

/// Minimal single-turn probe against `agy` CLI verifying `init.model` and `result.status == SUCCESS`.
pub async fn probe_agy_model(model: &str, effort: Option<&str>) -> Result<(String, u64), String> {
    let bin = resolve_agy_binary()?;
    let started = std::time::Instant::now();
    let mut cmd = Command::new(&bin);
    cmd.arg("--model").arg(model);
    if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--effort").arg(eff);
    }
    cmd.args([
        "--mode",
        "plan",
        "--dangerously-skip-permissions",
        "--disable-slash-commands",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--print-timeout",
        "30",
        "--print=",
    ])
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
    /// Executes one full Live Run via a fresh `agy` CLI process (no stale `--conversation` reuse),
    /// streaming `model.text` updates to Journal and returning final response + real token usage.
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
        abort_rx: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<AgyTurnOutput, KernelError> {
        let bin = resolve_agy_binary().map_err(KernelError::Invalid)?;
        let started = std::time::Instant::now();
        let cwd = snap
            .workspace_cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        let is_readonly_role = matches!(
            snap.subagent_role,
            Some(SubagentRole::Planner | SubagentRole::Reviewer)
        ) || matches!(
            ConsoleAgentRole::from_agent_key(holder),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit | ConsoleAgentRole::Memory
        );
        let is_turbo = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.sandbox_mode == SandboxMode::Turbo
        };

        let mut cmd = Command::new(&bin);
        cmd.current_dir(&cwd).arg("--model").arg(model);
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg("--effort").arg(eff);
        }
        if is_readonly_role {
            cmd.args(["--mode", "plan", "--dangerously-skip-permissions"]);
        } else if is_turbo {
            cmd.args(["--mode", "auto", "--dangerously-skip-permissions"]);
        } else {
            cmd.args(["--mode", "accept-edits"]);
        }
        if prompt_mode != "native" {
            cmd.arg("--disable-slash-commands");
        }
        cmd.args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "0",
            "--print=",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        let port = self.config.port;
        let prompt_payload = if prompt_mode == "native" {
            format!(
                "[HumanAgent 内置编排与上下文工具桥接]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{}`）。你可以使用你自身的默认系统提示词与原生工具完成工作；如需调用 HumanAgent 的内置编排或上下文管理工具（`scope.status`、`task.create`、`ticket.create`、`checkpoint.read`、`board.read`、`ask.agent`、`memory.propose_approval`），请直接通过本地 HTTP POST 调用：\n`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"<工具名>\",\"arguments\":{{...}}}}'`\n\n任务目标与上下文：\n{}\n\n完成后请给出清晰的 Markdown 总结（包含目标、过程、结果与下一步建议）。",
                cwd.display(),
                user_context_prompt
            )
        } else {
            format!(
                "[HumanAgent 角色系统提示词与执行合同]\n{system_prompt}\n\n[HumanAgent 压缩上下文与任务指令]\n{user_context_prompt}\n\n[交付要求]\n请严格遵守上述角色边界与写域约束，完成后输出清晰的 Markdown 总结（包含：目标、过程、结果、下一步建议）。"
            )
        };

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
        let mut conversation_id: Option<String> = None;
        let mut effective_model = model.to_string();
        let mut final_response = String::new();
        let mut streamed_text = String::new();
        let mut usage = AgyUsage::default();
        let mut result_error: Option<String> = None;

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
                                            update_agy_usage(&mut usage, u);
                                        }
                                    }
                                }
                                Some("result") => {
                                    if let Some(res) = v.get("result") {
                                        if let Some(u) = res.get("usage") {
                                            update_agy_usage(&mut usage, u);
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

        Ok(AgyTurnOutput {
            response_text,
            conversation_id,
            effective_model,
            usage,
            latency_ms: started.elapsed().as_millis() as u64,
        })
    }
}

fn update_agy_usage(dst: &mut AgyUsage, u: &Value) {
    if let Some(v) = u.get("input_tokens").and_then(|x| x.as_u64()) {
        dst.input_tokens = dst.input_tokens.max(v);
    }
    if let Some(v) = u.get("output_tokens").and_then(|x| x.as_u64()) {
        dst.output_tokens = dst.output_tokens.max(v);
    }
    if let Some(v) = u.get("cache_read_tokens").and_then(|x| x.as_u64()) {
        dst.cached_input_tokens = dst.cached_input_tokens.max(v);
    }
    if let Some(v) = u.get("total_tokens").and_then(|x| x.as_u64()) {
        dst.total_tokens = dst.total_tokens.max(v);
    } else {
        dst.total_tokens = dst.input_tokens + dst.output_tokens;
    }
}
