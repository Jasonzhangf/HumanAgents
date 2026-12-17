//! Shared external-CLI turn lifecycle, session-scope, workspace-snapshot, usage-ledger,
//! unlinked-stdin, stderr-drain, and RAII cleanup helpers shared across `agy_backend` and `pi_backend`.

use crate::KernelRuntime;
use ha_operators::tool_ops::WorkspaceSnapshot;
use ha_types::{FileChangeRecord, KernelError, SandboxConfig, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncReadExt;

/// Shared persistence scope (`Agent` vs `Task`) for external CLI session bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtCliSessionScope<'a> {
    Agent(&'a str),
    Task(&'a str),
}

/// Shared session reuse policy (`Reusable` when no transient prompt override is active, else `Isolated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExtCliSessionPolicy {
    Reusable,
    Isolated,
}

// @table:decisions object=ExtCliSessionPolicy module=ext_cli_common
const EXT_CLI_SESSION_POLICY_TABLE: &[(bool, ExtCliSessionPolicy)] = &[
    (false, ExtCliSessionPolicy::Reusable),
    (true, ExtCliSessionPolicy::Isolated),
];

pub(crate) fn ext_cli_session_policy(has_transient_prompt: bool) -> ExtCliSessionPolicy {
    appsdk_table_engine::find_rule(EXT_CLI_SESSION_POLICY_TABLE, |r| {
        r.0 == has_transient_prompt
    })
    .expect("EXT_CLI_SESSION_POLICY_TABLE rules must be disjoint")
    .expect("EXT_CLI_SESSION_POLICY_TABLE must be exhaustive")
    .1
}

pub(crate) fn sanitize_agent_dir_key(agent_key: &str) -> String {
    let cleaned: String = agent_key
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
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
            .join(sanitize_agent_dir_key(agent_key))
            .join(leaf_name),
        ExtCliSessionScope::Task(task_id) => data_root.join("tasks").join(task_id).join(leaf_name),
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
    if let Ok(home) = std::env::var("HOME") {
        let home_path = PathBuf::from(home);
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
    let _ = std::fs::remove_file(&path);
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
            if self.is_dir {
                let _ = std::fs::remove_dir_all(p);
            } else {
                let _ = std::fs::remove_file(p);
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
            let _ = err_pipe.read_to_string(&mut buf).await;
        }
        buf
    })
}

pub(crate) fn unsettled_difference_error(reason: &str, note: &str) -> KernelError {
    KernelError::Invalid(format!("{reason}；文件差异不确定，未登记（{note}）"))
}

pub(crate) fn unregistered_changes_note(
    observed: &Result<Vec<FileChangeRecord>, String>,
) -> String {
    match observed {
        Ok(changes) => format!("{} changed path(s) left unregistered", changes.len()),
        Err(e) => format!("observation failed: {e}"),
    }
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

impl KernelRuntime {
    pub(crate) fn flush_ext_cli_step_text(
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

    pub(crate) fn prepare_ext_cli_workspace_snapshot(
        &self,
        snap: &TaskSnapshot,
        holder: &str,
        cwd: &Path,
    ) -> Result<(SandboxConfig, WorkspaceSnapshot), KernelError> {
        let effective_sandbox = self
            .resolve_effective_permission_view(
                snap.agent_key.as_deref().or(Some(holder)),
                snap.project_id.as_deref(),
                Some(cwd),
                snap.subagent_role,
                snap.is_design_member(),
                &snap.write_scope,
                &snap.approved_extra_paths,
            )
            .effective_sandbox;
        let before_snapshot =
            ha_operators::tool_ops::snapshot_workspace(cwd, &effective_sandbox)
                .map_err(KernelError::Invalid)?;
        Ok((effective_sandbox, before_snapshot))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_ext_cli_step_usage(
        &self,
        provider_id: &str,
        key_id: &str,
        effective_model: &str,
        holder: &str,
        snap: &TaskSnapshot,
        task_id: &str,
        input_tokens: u64,
        output_tokens: u64,
        cached_input_tokens: u64,
        total_tokens: u64,
        latency_ms: u64,
    ) {
        let (agent_cat, work_role) = crate::stats::classify_task_agent_and_role(holder, snap);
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
        });
    }
}
