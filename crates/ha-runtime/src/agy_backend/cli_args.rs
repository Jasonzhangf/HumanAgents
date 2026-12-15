use super::stream_parse::AgyUsage;
#[allow(unused_imports)]
pub use ha_operators::stream_fold_op::{
    agy_model_has_embedded_effort, build_agy_probe_args, build_agy_prompt_payload,
    build_agy_turn_args, should_use_agent_agy_session_scope, AgyToolStepEvent, AgyToolStepState,
    AGY_READONLY_SETTINGS_JSON,
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// Persistence scope for AGY CLI `--conversation` reuse resolved via `AGY_SESSION_SCOPE_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgySessionScope<'a> {
    Agent(&'a str),
    Task(&'a str),
}

/// AGY retains stdin in its conversation, including on a failed attempt.
/// Only requests without a transient prompt can read or update a binding.
#[derive(Clone, Copy)]
pub(crate) enum AgySessionPolicy {
    Reusable,
    Isolated,
}

pub(crate) fn agy_session_policy(has_transient_prompt: bool) -> AgySessionPolicy {
    use AgySessionPolicy::*;
    const POLICY: &[(bool, AgySessionPolicy)] = &[(false, Reusable), (true, Isolated)];
    appsdk_table_engine::find_rule(POLICY, |r| r.0 == has_transient_prompt)
        .expect("unique AGY session policy").expect("both prompt modes").1
}

pub fn resolve_agy_session_scope<'a>(
    holder: &'a str,
    task_id: &'a str,
    has_parent_task: bool,
    subagent_role: Option<SubagentRole>,
) -> AgySessionScope<'a> {
    if should_use_agent_agy_session_scope(
        ha_types::is_design_agent_key(holder),
        has_parent_task,
        subagent_role.is_some(),
        ConsoleAgentRole::from_agent_key(holder),
    ) {
        AgySessionScope::Agent(holder)
    } else {
        AgySessionScope::Task(task_id)
    }
}

fn sanitize_agent_dir_key(agent_key: &str) -> String {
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

/// Persisted AGY CLI conversation binding (`agy-session.json`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgySessionRecord {
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub readonly: bool,
    pub conversation_id: String,
    pub model: String,
    pub prompt_mode: String,
    pub cwd: String,
    pub cumulative_tokens: u64,
    pub turn_count: u32,
    pub updated_at: String,
    #[serde(default)]
    pub last_task_id: Option<String>,
}

pub fn agy_session_path(data_root: &std::path::Path, scope: AgySessionScope<'_>) -> PathBuf {
    match scope {
        AgySessionScope::Agent(agent_key) => data_root
            .join("agents")
            .join(sanitize_agent_dir_key(agent_key))
            .join("agy-session.json"),
        AgySessionScope::Task(task_id) => {
            data_root.join("tasks").join(task_id).join("agy-session.json")
        }
    }
}

pub fn load_reusable_agy_session(
    path: &Path,
    model: &str,
    prompt_mode: &str,
    cwd: &str,
    provider: &str,
    readonly: bool,
) -> std::io::Result<Option<AgySessionRecord>> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let rec: AgySessionRecord = serde_json::from_str(&raw)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    struct Binding<'a> {
        record: &'a AgySessionRecord,
        model: &'a str,
        mode: &'a str,
        cwd: &'a str,
        provider: &'a str,
        readonly: bool,
    }
    let facts = Binding { record: &rec, model, mode: prompt_mode, cwd, provider, readonly };
    let admitted = appsdk_table_engine::eval_deny_guards(&facts, &[
        (|f| f.record.conversation_id.trim().is_empty(), "empty conversation"),
        (|f| !f.record.model.eq_ignore_ascii_case(f.model), "model changed"),
        (|f| f.record.prompt_mode != f.mode, "prompt mode changed"),
        (|f| f.record.cwd != f.cwd, "workspace changed"),
        (|f| f.record.provider_id != f.provider, "provider changed"),
        (|f| f.record.readonly != f.readonly, "access changed"),
    ]);
    Ok(admitted.is_ok().then_some(rec))
}

pub fn clear_agy_session(data_root: &std::path::Path, scope: AgySessionScope<'_>) {
    let path = agy_session_path(data_root, scope);
    let _ = std::fs::remove_file(path);
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AgyTurnOutput {
    pub response_text: String,
    pub conversation_id: Option<String>,
    pub effective_model: String,
    pub usage: AgyUsage,
    pub latency_ms: u64,
    /// Workspace differences settled by this turn. Handed over by the caller only on
    /// the success exit, so a failed or cancelled turn never registers a delivery source.
    pub file_changes: Vec<ha_types::FileChangeRecord>,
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
                && clean
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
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
