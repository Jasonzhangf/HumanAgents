use super::stream_parse::AgyUsage;
use ha_types::{ConsoleAgentRole, FileChangeRecord, SubagentRole};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::Command;
pub const AGY_SESSION_COMPACT_TOKEN_LIMIT: u64 = 180_000;

/// Persistence scope for AGY CLI `--conversation` reuse:
/// - CEO and Project Explicit agents share ONE persistent conversational session per `agent_key`
///   across consecutive tasks (`~/.humanagent/agents/<sanitized_agent_key>/agy-session.json`).
/// - Implicit and Subagent tasks stay isolated per `task_id` (`~/.humanagent/tasks/<task_id>/agy-session.json`)
///   so parallel workers never collide on each other's conversation state.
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
    if ha_types::is_design_agent_key(holder) {
        // AGY (ACP) keeps reusing the member's --conversation ID across rounds to preserve server-side KV cache.
        return AgySessionScope::Agent(holder);
    }
    if !has_parent_task
        && subagent_role.is_none()
        && matches!(
            ConsoleAgentRole::from_agent_key(holder),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
        )
    {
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

/// Returns true when the AGY model name already embeds its reasoning effort tier
/// (e.g. `gemini-4-neon-medium`, `gemini-4-hydrogen-low`), in which case `agy` CLI rejects `--effort`.
fn agy_model_has_embedded_effort(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.ends_with("-minimal")
        || m.ends_with("-low")
        || m.ends_with("-medium")
        || m.ends_with("-high")
        || m.ends_with("-max")
}

/// Builds CLI arguments for minimal single-turn `agy` probe.
pub(crate) fn build_agy_probe_args(model: &str, effort: Option<&str>) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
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
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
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
        Some(SubagentRole::Auditor) => format!(
            "[HumanAgent 深度审计 Auditor 角色交付合同]\n你正在作为 HumanAgent 的独立只读深度审计子代理（Auditor）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读源码、git diff/log、配置与只读测试输出，严禁修改任何生产代码。\n- 必查四项：1) 架构符合度（唯一 owner、分层收口、骨架+算子+配置）；2) 硬编码/补丁/绕过/静默吞错排查；3) 真实完成度核验（对照原始任务描述与真实证据）；4) 潜在边界/并发/安全/回归风险。\n- 单轮直出：不要反问用户，直接输出结构化 Markdown 深度审计报告（包含最终结论[通过/有风险/需返工]、文件:行号证据与最小修复建议）。\n\n审计目标与上下文：\n{user_context_prompt}"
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
