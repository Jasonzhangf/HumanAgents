use super::stream_parse::AgyUsage;
#[allow(unused_imports)]
pub use ha_operators::stream_fold_op::{
    agy_model_has_embedded_effort, build_agy_probe_args, build_agy_prompt_payload,
    build_agy_turn_args, should_use_agent_agy_session_scope, AgyToolStepEvent, AgyToolStepState,
    AGY_READONLY_SETTINGS_JSON,
};
use ha_types::{ConsoleAgentRole, FileChangeRecord, SubagentRole};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::Command;

pub const AGY_SESSION_COMPACT_TOKEN_LIMIT: u64 = 180_000;

/// Persistence scope for AGY CLI `--conversation` reuse resolved via `AGY_SESSION_SCOPE_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgySessionScope<'a> {
    Agent(&'a str),
    Task(&'a str),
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
    data_root: &std::path::Path,
    scope: AgySessionScope<'_>,
    model: &str,
    prompt_mode: &str,
    cwd: &str,
) -> Option<AgySessionRecord> {
    let path = agy_session_path(data_root, scope);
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
    scope: AgySessionScope<'_>,
    record: &AgySessionRecord,
) {
    let path = agy_session_path(data_root, scope);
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
    pub file_changes: Vec<FileChangeRecord>,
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
