//! Shared external-CLI turn lifecycle, session-scope, sandbox-scope validation, usage-ledger,
//! unlinked-stdin, stderr-drain, and RAII cleanup helpers shared across `agy_backend` and `pi_backend`.
use ha_runtime::{CliTurnOutputSettlementInput, EffectivePermissionInput};

use ha_operators::cli_backend_op::should_use_agent_cli_session_scope;
use ha_operators::retry_op::RetryError;
use ha_runtime::KernelRuntime;
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, KernelError, SandboxConfig, SubagentRole, TaskSnapshot,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::AsyncReadExt;

/// Shared concise capability hint informing AGY and Pi backends that they can schedule a
/// durable one-shot HumanAgent timer callback instead of sleeping or busy-polling >120s.
pub(crate) fn format_ext_cli_timer_hint(
    port: u16,
    task_id: &str,
    has_pi_rpc_kernel_tools: bool,
) -> String {
    let rpc_clause = if has_pi_rpc_kernel_tools {
        "或直接调用 `ha_schedule_op(action=\"timer\", subAction=\"schedule\", scheduleKind=\"once\", delaySecs=180, reason=\"...\")`"
    } else {
        ""
    };
    format!(
        "[HumanAgent 定时回调能力提示]\n如需等待 >120s 的外部构建、CI 或异步任务，请勿在 shell 中 `sleep` 或原地轮询；可向内核注册一次性持久化 Timer 回调{rpc_clause}（HTTP：`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"schedule.op\",\"arguments\":{{\"action\":\"timer\",\"subAction\":\"schedule\",\"scheduleKind\":\"once\",\"delaySecs\":180,\"reason\":\"...\"}}}}'`），随后直接结束本轮交回控制权，到期后内核会自动唤醒当前任务。"
    )
}

/// Shared persistence scope (`Agent` vs `Task`) for external CLI session bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtCliSessionScope<'a> {
    Agent(&'a str),
    Task(&'a str),
}

/// Shared session reuse policy (`Reusable` when no transient prompt override is active, else `Isolated`).
pub(crate) use ha_operators::runtime_policy_tables::{
    ext_cli_session_policy, ExtCliSessionPolicy,
};
pub(crate) fn resolve_ext_cli_session_scope<'a>(
    holder: &'a str,
    task_id: &'a str,
    has_parent_task: bool,
    subagent_role: Option<SubagentRole>,
) -> ExtCliSessionScope<'a> {
    if should_use_agent_cli_session_scope(
        ha_types::is_design_agent_key(holder),
        has_parent_task,
        subagent_role.is_some(),
        ConsoleAgentRole::from_agent_key(holder),
    ) {
        ExtCliSessionScope::Agent(holder)
    } else {
        ExtCliSessionScope::Task(task_id)
    }
}

pub(crate) fn scoped_ext_cli_path(
    data_root: &Path,
    scope: ExtCliSessionScope<'_>,
    leaf_name: &str,
) -> PathBuf {
    match scope {
        ExtCliSessionScope::Agent(agent_key) => data_root
            .join("agents")
            .join(ha_types::sanitize_agent_dir_key(agent_key))
            .join(leaf_name),
        ExtCliSessionScope::Task(task_id) => data_root.join("tasks").join(task_id).join(leaf_name),
    }
}

pub(crate) fn remove_session_path(path: &std::path::Path, is_dir: bool, tag: &str, label: &str) {
    let result = if is_dir {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    if let Err(err) = result {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[{tag}] remove {label} {} failed: {err}", path.display());
        }
    }
}

pub(crate) fn resolve_ext_cli_binary(
    env_var: &str,
    home_rel_candidates: &[&[&str]],
    system_candidates: &[&str],
    missing_err_msg: &str,
) -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var(env_var) {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(home_path) = ha_types::home_dir() {
        let home_path = home_path;
        for segs in home_rel_candidates {
            let mut p = home_path.clone();
            for s in *segs {
                p.push(s);
            }
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    for cand in system_candidates {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(missing_err_msg.to_string())
}

/// Creates an unlinked temporary file pre-populated with `payload\n` and rewound to offset 0,
/// returning it as `Stdio` for child `stdin` (avoiding macOS 16KB pipe `EAGAIN` busy-spins and deadlocks).
pub(crate) fn create_unlinked_stdin_stdio(
    prefix: &str,
    ext: &str,
    cli_label: &str,
    payload: &str,
) -> Result<Stdio, String> {
    let fname = format!("{prefix}-{}.{ext}", uuid::Uuid::new_v4().simple());
    let path = std::env::temp_dir().join(fname);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("创建 {cli_label} stdin 临时文件失败：{e}"))?;
    #[cfg(unix)]
    if let Err(err) = std::fs::remove_file(&path) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[ext-cli] unlink open stdin file {} failed: {err}", path.display());
        }
    }
    file.write_all(payload.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.flush())
        .and_then(|_| file.seek(SeekFrom::Start(0)))
        .map_err(|e| format!("写入 {cli_label} stdin 临时文件失败：{e}"))?;
    Ok(Stdio::from(file))
}

/// RAII temporary file or directory cleanup guard.
pub(crate) struct TempPathGuard {
    pub path: Option<PathBuf>,
    is_dir: bool,
}

impl TempPathGuard {
    pub fn none() -> Self {
        Self {
            path: None,
            is_dir: false,
        }
    }

    pub fn file(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            is_dir: false,
        }
    }

    pub fn dir(path: PathBuf) -> Self {
        Self {
            path: Some(path),
            is_dir: true,
        }
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let res = if self.is_dir {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            if let Err(err) = res {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ext-cli] temp cleanup {} failed: {err}", p.display());
                }
            }
        }
    }
}

pub(crate) fn spawn_stderr_collector(
    stderr: Option<tokio::process::ChildStderr>,
) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(mut err_pipe) = stderr {
            if let Err(err) = err_pipe.read_to_string(&mut buf).await {
                eprintln!("[ext-cli] stderr drain failed: {err}");
            }
        }
        buf
    })
}

pub(crate) const SNAPSHOT_DISABLED_NOTE: &str = "未执行工作区快照";

pub(crate) fn unsettled_difference_error(reason: &str, note: &str) -> KernelError {
    KernelError::Invalid(format!("{reason}；文件差异不确定，未登记（{note}）"))
}

pub(crate) fn ext_cli_stop_failure_error(
    cli_name: &str,
    reason: &str,
    err: &std::io::Error,
) -> KernelError {
    unsettled_difference_error(
        &format!("{reason}；停止 {cli_name} 失败: {err}"),
        "过程已被杀死，无法观测最后一次快照",
    )
}

pub(crate) fn take_flushed_step_text_entry(
    buf: &mut String,
    pending_model_timing: &mut Option<Value>,
) -> Option<BTreeMap<String, Value>> {
    if buf.trim().is_empty() {
        buf.clear();
        return None;
    }
    let text = std::mem::take(buf);
    let mut entry = BTreeMap::new();
    entry.insert("text".into(), Value::String(text));
    if let Some(mt) = pending_model_timing.take() {
        entry.insert("modelTiming".into(), mt);
    }
    Some(entry)
}

pub(crate) fn resolve_usage_ledger_project_id(holder: &str, snap: &TaskSnapshot) -> String {
    let holder_proj = ha_types::project_id_from_agent_key(holder);
    if !holder_proj.is_empty()
        && !ha_types::is_global_project(holder_proj)
        && holder_proj != "framework-monitor"
    {
        holder_proj.to_string()
    } else {
        snap.project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| ha_types::canonical_project_id(s).to_string())
            .unwrap_or_else(|| holder_proj.to_string())
    }
}

pub(crate) async fn run_ext_cli_stdout(
    bin: &Path,
    args: &[&str],
    label: &str,
) -> Result<String, String> {
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        tokio::process::Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| format!("{label} 超时（>20s）"))?
    .map_err(|e| format!("执行 {label} 失败：{e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{label} 返回非零退出码：{}", stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Shared abort/outcome/reset/settlement flow for external CLI stream branches.
pub(crate) fn finish_ext_cli_stream_result(
    rt: &Arc<KernelRuntime>, task_id: &str, snap: &TaskSnapshot, holder: &str,
    turn_file_changes: &mut Vec<FileChangeRecord>, resolved_provider_id: &str, model: &str,
    started: std::time::Instant, abort_rx: &tokio::sync::watch::Receiver<bool>,
    exec_res: Result<(String, Vec<FileChangeRecord>, bool), RetryError>,
    summary: &str, failure_code: &str, backend_label: &str,
    on_context_reset: Option<impl FnOnce(&KernelRuntime, &TaskSnapshot)>,
) -> ControlFlow<(), RetryError> {
    let file_changes = match &exec_res { Ok((_, c, _)) if !*abort_rx.borrow() => c.clone(), _ => Vec::new() };
    if *abort_rx.borrow() {
        let mut cancelled = exec_res.err().unwrap_or_else(|| RetryError { code: "task.aborted".into(), message: "任务已取消".into(), retryable: false });
        cancelled.retryable = false;
        cancelled.code = "task.aborted".into();
        rt.broadcast_update("task.state_anomaly", json!({
            "taskId": task_id, "reason": cancelled.code, "message": cancelled.message, "retryable": false,
        }));
        return ControlFlow::Continue(cancelled);
    }
    ha_runtime::plugins::merge_bounded_turn_file_changes(turn_file_changes, &file_changes);
    match exec_res {
        Ok((response_text, _, terminal_outcome_committed)) => {
            rt.record_provider_outcome(
                resolved_provider_id,
                true,
                started.elapsed().as_millis() as u64,
                Some(model),
                None,
            );
            if terminal_outcome_committed {
                return ControlFlow::Break(());
            }
            let Some(latest_snap) = rt.store.rebuild_task_snapshot(task_id) else {
                rt.report_cli_turn_failure(
                    task_id,
                    failure_code,
                    &KernelError::UnknownTask(task_id.into()).to_string(),
                );
                return ControlFlow::Break(());
            };
            if let (Some(on_reset), Some(reset)) = (
                on_context_reset,
                rt.take_pending_context_reset_for_plugin(task_id),
            ) {
                on_reset(rt, &latest_snap);
                rt.commit_cli_checkpoint_reset_requeue(task_id, &latest_snap, reset, backend_label);
                return ControlFlow::Break(());
            }
            rt.settle_completed_cli_turn_output(CliTurnOutputSettlementInput {
                task_id: task_id,
                initial_snap: snap,
                latest_snap: &latest_snap,
                holder: holder,
                response_text: &response_text,
                process_note: summary,
                turn_file_changes: turn_file_changes,
            });
            ControlFlow::Break(())
        }
        Err(err) => ControlFlow::Continue(err),
    }
}

/// Inputs for recording one external-CLI model step usage row.
pub(crate) struct ExtCliStepUsageInput<'a> {
    pub provider_id: &'a str,
    pub key_id: &'a str,
    pub effective_model: &'a str,
    pub holder: &'a str,
    pub snap: &'a TaskSnapshot,
    pub task_id: &'a str,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
    pub latency_ms: u64,
}

pub(crate) trait ExtCliHostExt {
    fn flush_ext_cli_step_text(
        &self,
        backend_tag: &str,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    );
    fn prepare_ext_cli_sandbox(
        &self,
        snap: &TaskSnapshot,
        holder: &str,
        cwd: &Path,
    ) -> Result<SandboxConfig, KernelError>;
    fn record_ext_cli_step_usage(&self, input: ExtCliStepUsageInput<'_>);
}

impl ExtCliHostExt for KernelRuntime {
    fn flush_ext_cli_step_text(
        &self,
        backend_tag: &str,
        task_id: &str,
        buf: &mut String,
        pending_model_timing: &mut Option<Value>,
    ) {
        if let Some(entry) = take_flushed_step_text_entry(buf, pending_model_timing) {
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(task_id), "model.text", entry)
            {
                eprintln!(
                    "[ha-runtime][{backend_tag}] failed to append model.text for {task_id}: {err}"
                );
            }
            self.broadcast_update("model.text", json!({ "taskId": task_id }));
        }
    }

    fn prepare_ext_cli_sandbox(
        &self,
        snap: &TaskSnapshot,
        holder: &str,
        cwd: &Path,
    ) -> Result<SandboxConfig, KernelError> {
        let effective_sandbox = self
            .resolve_effective_permission_view(EffectivePermissionInput {
                agent_key: snap.agent_key.as_deref().or(Some(holder)),
                project_id: snap.project_id.as_deref(),
                workspace_cwd_override: Some(cwd),
                subagent_role: snap.subagent_role,
                is_design_agent: snap.is_design_member(),
                write_scope: &snap.write_scope,
                approved_extra_paths: &snap.approved_extra_paths,
            })
            .effective_sandbox;
        ha_operators::tool_ops::validate_write_scope(cwd, &effective_sandbox)
            .map_err(KernelError::Invalid)?;
        Ok(effective_sandbox)
    }

    fn record_ext_cli_step_usage(&self, input: ExtCliStepUsageInput<'_>) {
        let ExtCliStepUsageInput {
            provider_id,
            key_id,
            effective_model,
            holder,
            snap,
            task_id,
            input_tokens,
            output_tokens,
            cached_input_tokens,
            total_tokens,
            latency_ms,
        } = input;
        let (agent_cat, work_role) = ha_runtime::stats::classify_task_agent_and_role(holder, snap);
        let project_id = resolve_usage_ledger_project_id(holder, snap);
        let now_utc = chrono::Utc::now();
        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ts_ms: now_utc.timestamp_millis(),
            provider_id: provider_id.to_string(),
            key_id: key_id.to_string(),
            model: effective_model.to_string(),
            project_id,
            agent_key: holder.to_string(),
            agent_category: agent_cat.to_string(),
            work_role: work_role.to_string(),
            task_id: Some(task_id.to_string()),
            ok: true,
            error_code: None,
            input_tokens,
            output_tokens,
            cached_input_tokens,
            total_tokens,
            latency_ms,
            cache_slot: None,
            sticky_turn_state_hit: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::format_ext_cli_timer_hint;

    #[test]
    fn timer_hint_formats_http_and_pi_rpc_variants() {
        let agy = format_ext_cli_timer_hint(10086, "task-abc", false);
        assert!(agy.contains("http://127.0.0.1:10086/api/tasks/task-abc/kernel-tool"));
        assert!(agy.contains("\"tool\":\"schedule.op\""));
        assert!(agy.contains("\"action\":\"timer\""));
        assert!(!agy.contains("ha_schedule_op"));

        let pi = format_ext_cli_timer_hint(10086, "task-xyz", true);
        assert!(pi.contains("http://127.0.0.1:10086/api/tasks/task-xyz/kernel-tool"));
        assert!(pi.contains("ha_schedule_op"));
        assert!(!pi.contains("timer.schedule"));
    }
}
