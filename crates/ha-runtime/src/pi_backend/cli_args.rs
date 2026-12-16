#[allow(unused_imports)]
pub use ha_operators::pi_cli_op::{
    build_pi_checkpoint_rpc_args, build_pi_native_turn_args, build_pi_prompt_payload,
    build_pi_single_turn_args, classify_pi_error_message, encode_pi_kernel_tool_name,
    map_pi_thinking_effort, map_pi_tool_for_sandbox_guard, normalize_pi_usage,
    parse_pi_endpoint_marker, resolve_pi_checkpoint_tools_allowlist, resolve_pi_tools_allowlist,
    should_use_agent_pi_session_scope, PiStepUsage,
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// Persistence scope for Pi CLI session reuse resolved via `PI_SESSION_SCOPE_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiSessionScope<'a> {
    Agent(&'a str),
    Task(&'a str),
}

#[derive(Clone, Copy)]
pub(crate) enum PiSessionPolicy {
    Reusable,
    Isolated,
}

pub(crate) fn pi_session_policy(has_transient_prompt: bool) -> PiSessionPolicy {
    use PiSessionPolicy::*;
    const POLICY: &[(bool, PiSessionPolicy)] = &[(false, Reusable), (true, Isolated)];
    appsdk_table_engine::find_rule(POLICY, |r| r.0 == has_transient_prompt)
        .expect("unique PI session policy")
        .expect("both prompt modes")
        .1
}

pub fn resolve_pi_session_scope<'a>(
    holder: &'a str,
    task_id: &'a str,
    has_parent_task: bool,
    subagent_role: Option<SubagentRole>,
) -> PiSessionScope<'a> {
    if should_use_agent_pi_session_scope(
        ha_types::is_design_agent_key(holder),
        has_parent_task,
        subagent_role.is_some(),
        ConsoleAgentRole::from_agent_key(holder),
    ) {
        PiSessionScope::Agent(holder)
    } else {
        PiSessionScope::Task(task_id)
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

/// Persisted Pi CLI session binding (`pi-session.json`) and dedicated session directory
/// kept strictly inside HumanAgent's `data_root` (never inside project workspace).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PiSessionRecord {
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub readonly: bool,
    pub session_id: String,
    pub session_dir: String,
    pub model: String,
    pub prompt_mode: String,
    pub cwd: String,
    pub cumulative_tokens: u64,
    pub turn_count: u32,
    pub updated_at: String,
    #[serde(default)]
    pub last_task_id: Option<String>,
}

pub fn pi_session_dir(data_root: &Path, scope: PiSessionScope<'_>) -> PathBuf {
    match scope {
        PiSessionScope::Agent(agent_key) => data_root
            .join("agents")
            .join(sanitize_agent_dir_key(agent_key))
            .join("pi-sessions"),
        PiSessionScope::Task(task_id) => {
            data_root.join("tasks").join(task_id).join("pi-sessions")
        }
    }
}

pub fn pi_session_meta_path(data_root: &Path, scope: PiSessionScope<'_>) -> PathBuf {
    match scope {
        PiSessionScope::Agent(agent_key) => data_root
            .join("agents")
            .join(sanitize_agent_dir_key(agent_key))
            .join("pi-session.json"),
        PiSessionScope::Task(task_id) => {
            data_root.join("tasks").join(task_id).join("pi-session.json")
        }
    }
}

pub fn load_reusable_pi_session(
    path: &Path,
    model: &str,
    prompt_mode: &str,
    cwd: &str,
    provider: &str,
    readonly: bool,
) -> std::io::Result<Option<PiSessionRecord>> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let rec: PiSessionRecord = serde_json::from_str(&raw)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    struct Binding<'a> {
        record: &'a PiSessionRecord,
        model: &'a str,
        mode: &'a str,
        cwd: &'a str,
        provider: &'a str,
        readonly: bool,
    }
    let facts = Binding {
        record: &rec,
        model,
        mode: prompt_mode,
        cwd,
        provider,
        readonly,
    };
    let admitted = appsdk_table_engine::eval_deny_guards(
        &facts,
        &[
            (|f| f.record.session_id.trim().is_empty(), "empty session"),
            (|f| f.record.session_dir.trim().is_empty(), "empty session dir"),
            (|f| !f.record.model.eq_ignore_ascii_case(f.model), "model changed"),
            (|f| f.record.prompt_mode != f.mode, "prompt mode changed"),
            (|f| f.record.cwd != f.cwd, "workspace changed"),
            (|f| f.record.provider_id != f.provider, "provider changed"),
            (|f| f.record.readonly != f.readonly, "access changed"),
        ],
    );
    Ok(admitted.is_ok().then_some(rec))
}

pub fn clear_pi_session(data_root: &Path, scope: PiSessionScope<'_>) {
    let _ = std::fs::remove_file(pi_session_meta_path(data_root, scope));
    let _ = std::fs::remove_dir_all(pi_session_dir(data_root, scope));
}

#[derive(Debug, Clone)]
pub struct PiTurnOutput {
    pub response_text: String,
    pub session_id: Option<String>,
    pub effective_model: String,
    pub file_changes: Vec<ha_types::FileChangeRecord>,
    /// True when Mode 1 (`humanagent` checkpoint RPC) already executed a terminal kernel exit tool
    /// (`turn.end`, `ask.user`, or `permission.request`) during the live run.
    pub terminal_outcome_committed: bool,
}

pub fn resolve_pi_binary() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("HUMANAGENT_PI_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        for rel in [
            PathBuf::from(&home).join("bin").join("pi"),
            PathBuf::from(&home)
                .join(".pi")
                .join("agent")
                .join("bin")
                .join("pi"),
        ] {
            if rel.is_file() {
                return Ok(rel);
            }
        }
    }
    for cand in ["/opt/homebrew/bin/pi", "/usr/local/bin/pi"] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err("未找到本机 pi CLI 可执行文件（期望 ~/bin/pi、~/.pi/agent/bin/pi、/opt/homebrew/bin/pi、/usr/local/bin/pi 或设置 HUMANAGENT_PI_BIN）".to_string())
}

/// Calls `pi --offline --no-extensions --no-mcp --list-models` and parses `<provider>/<model>` IDs.
pub async fn list_pi_models() -> Result<Vec<String>, String> {
    let bin = resolve_pi_binary()?;
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        Command::new(&bin)
            .args(["--offline", "--no-extensions", "--no-mcp", "--list-models"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| "pi --list-models 超时（>20s）".to_string())?
    .map_err(|e| format!("执行 pi --list-models 失败：{e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "pi --list-models 返回非零退出码：{}",
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut models = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("provider") {
            continue;
        }
        let mut cols = trimmed.split_whitespace();
        let Some(provider) = cols.next() else {
            continue;
        };
        let Some(model_id) = cols.next() else {
            continue;
        };
        let combined = format!("{provider}/{model_id}");
        if !models.iter().any(|m| m == &combined) {
            models.push(combined);
        }
    }
    if models.is_empty() {
        return Err("pi --list-models 返回空模型目录".to_string());
    }
    Ok(models)
}

/// Extracts text content from a Pi `AssistantMessage` JSON object.
pub(crate) fn extract_pi_message_text(msg: &Value) -> String {
    let Some(content) = msg.get("content") else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    let mut out = String::new();
    for block in arr {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                if !t.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(t);
                }
            }
        }
    }
    out
}

/// Minimal single-turn probe against `pi` CLI (`--mode json -p --no-session --no-tools`).
pub async fn probe_pi_model(model: &str, effort: Option<&str>) -> Result<(String, u64), String> {
    let bin = resolve_pi_binary()?;
    let started = std::time::Instant::now();
    let mut args = build_pi_single_turn_args(model, effort, None);
    args.push("--".to_string());
    args.push("Reply with exactly: OK".to_string());

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 pi 探针失败：{e}"))?;
    let out = tokio::time::timeout(std::time::Duration::from_secs(45), child.wait_with_output())
        .await
        .map_err(|_| "pi 探针超时（>45s）".to_string())?
        .map_err(|e| format!("等待 pi 探针退出失败：{e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut reply_preview = String::new();
    let mut err_detail: Option<String> = None;
    let mut settled_ok = false;

    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("message_end") => {
                if let Some(msg) = v.get("message") {
                    if msg.get("role").and_then(Value::as_str) == Some("assistant") {
                        let stop = msg.get("stopReason").and_then(Value::as_str).unwrap_or("");
                        if stop == "error" || stop == "aborted" {
                            err_detail = msg
                                .get("errorMessage")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                                .or_else(|| Some(format!("pi stopReason={stop}")));
                        } else {
                            let text = extract_pi_message_text(msg);
                            if !text.trim().is_empty() {
                                reply_preview = text.chars().take(120).collect();
                            }
                        }
                    }
                }
            }
            Some("agent_settled") => {
                let aborted = v.get("aborted").and_then(Value::as_bool).unwrap_or(false);
                if aborted && err_detail.is_none() {
                    err_detail = Some("pi 探针被中止".to_string());
                } else if err_detail.is_none() {
                    settled_ok = true;
                }
            }
            _ => {}
        }
    }

    if let Some(err) = err_detail {
        return Err(err);
    }
    if settled_ok && out.status.success() && !reply_preview.is_empty() {
        return Ok((reply_preview, started.elapsed().as_millis() as u64));
    }
    let fallback = stderr.trim();
    if !fallback.is_empty() {
        Err(fallback.to_string())
    } else {
        Err(format!("pi 探针未返回有效响应（exit={:?}）", out.status.code()))
    }
}
