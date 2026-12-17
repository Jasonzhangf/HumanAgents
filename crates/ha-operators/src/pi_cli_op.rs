//! Pi CLI subprocess policy tables, arg builders, usage normalization, and error classification.
//! Pure deterministic operators with zero filesystem or network side effects.

use crate::provider_routing_op::normalize_thinking_effort;
use crate::retry_op::RetryError;
use ha_types::table_select::{ordered, select};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiThinkingEffortRule {
    pub canonical: &'static str,
    pub pi_flag_value: &'static str,
}

// @table:protocols object=PiThinkingEffort module=pi_cli_op
pub const PI_THINKING_EFFORT_TABLE: &[PiThinkingEffortRule] = &[
    PiThinkingEffortRule { canonical: "off", pi_flag_value: "off" },
    PiThinkingEffortRule { canonical: "minimal", pi_flag_value: "minimal" },
    PiThinkingEffortRule { canonical: "low", pi_flag_value: "low" },
    PiThinkingEffortRule { canonical: "medium", pi_flag_value: "medium" },
    PiThinkingEffortRule { canonical: "high", pi_flag_value: "high" },
    PiThinkingEffortRule { canonical: "xhigh", pi_flag_value: "xhigh" },
    PiThinkingEffortRule { canonical: "max", pi_flag_value: "max" },
];

pub fn map_pi_thinking_effort(effort: &str) -> Option<&'static str> {
    let trimmed = effort.trim().to_ascii_lowercase();
    let canonical = if trimmed == "minimal" {
        "minimal"
    } else {
        normalize_thinking_effort(Some(&trimmed))?
    };
    appsdk_table_engine::find_rule(PI_THINKING_EFFORT_TABLE, |r| r.canonical == canonical)
        .expect("unique PI thinking effort")
        .map(|r| r.pi_flag_value)
        .filter(|v| *v != "off")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiToolPolicyRule {
    pub is_readonly_role: bool,
    pub tools_allowlist: &'static str,
    pub checkpoint_tools_allowlist: &'static str,
}

// @table:decisions object=PiToolPolicy module=pi_cli_op
pub const PI_TOOL_POLICY_TABLE: &[PiToolPolicyRule] = &[
    PiToolPolicyRule {
        is_readonly_role: true,
        tools_allowlist: "read,grep,find,ls",
        checkpoint_tools_allowlist: "read,grep,find,ls,ha_*",
    },
    PiToolPolicyRule {
        is_readonly_role: false,
        tools_allowlist: "read,bash,edit,write,grep,find,ls",
        checkpoint_tools_allowlist: "read,bash,edit,write,grep,find,ls,ha_*",
    },
];

pub fn resolve_pi_tools_allowlist(is_readonly_role: bool) -> &'static str {
    appsdk_table_engine::find_rule(PI_TOOL_POLICY_TABLE, |r| r.is_readonly_role == is_readonly_role)
        .expect("unique PI tool policy")
        .expect("both readonly states covered")
        .tools_allowlist
}

pub fn resolve_pi_checkpoint_tools_allowlist(is_readonly_role: bool) -> &'static str {
    appsdk_table_engine::find_rule(PI_TOOL_POLICY_TABLE, |r| r.is_readonly_role == is_readonly_role)
        .expect("unique PI checkpoint tool policy")
        .expect("both readonly states covered")
        .checkpoint_tools_allowlist
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiGuardToolMappingRow {
    pub pi_tool_name: &'static str,
    pub ha_wire_name: &'static str,
}

// @table:routes object=PiGuardToolMapping module=pi_cli_op
pub const PI_GUARD_TOOL_MAPPING_TABLE: &[PiGuardToolMappingRow] = &[
    PiGuardToolMappingRow {
        pi_tool_name: "read",
        ha_wire_name: "file.read",
    },
    PiGuardToolMappingRow {
        pi_tool_name: "write",
        ha_wire_name: "file.write",
    },
    PiGuardToolMappingRow {
        pi_tool_name: "edit",
        ha_wire_name: "file.edit",
    },
    PiGuardToolMappingRow {
        pi_tool_name: "bash",
        ha_wire_name: "shell",
    },
    PiGuardToolMappingRow {
        pi_tool_name: "powershell",
        ha_wire_name: "shell",
    },
];

pub fn map_pi_tool_for_sandbox_guard(pi_tool_name: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(PI_GUARD_TOOL_MAPPING_TABLE, |r| {
        r.pi_tool_name == pi_tool_name
    })
    .expect("unique Pi sandbox guard mapping")
    .map(|r| r.ha_wire_name)
}

/// Encodes a HumanAgent dotted kernel tool name (e.g. `turn.end`) into an API-safe
/// wire name matching the `ha_*` allowlist pattern (`ha_turn_end`).
pub fn encode_pi_kernel_tool_name(kernel_name: &str) -> String {
    let mut out = String::from("ha_");
    for ch in kernel_name.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiSessionScopeRule {
    pub is_design_agent: Option<bool>,
    pub has_parent_task: Option<bool>,
    pub has_subagent_role: Option<bool>,
    pub is_user_facing_role: Option<bool>,
    pub use_agent_scope: bool,
}

// @table:decisions object=PiSessionScopeRule module=pi_cli_op
pub const PI_SESSION_SCOPE_TABLE: &[PiSessionScopeRule] = &[
    PiSessionScopeRule {
        is_design_agent: Some(true),
        has_parent_task: None,
        has_subagent_role: None,
        is_user_facing_role: None,
        use_agent_scope: true,
    },
    PiSessionScopeRule {
        is_design_agent: Some(false),
        has_parent_task: Some(false),
        has_subagent_role: Some(false),
        is_user_facing_role: Some(true),
        use_agent_scope: true,
    },
    PiSessionScopeRule {
        is_design_agent: None,
        has_parent_task: None,
        has_subagent_role: None,
        is_user_facing_role: None,
        use_agent_scope: false,
    },
];

pub fn should_use_agent_pi_session_scope(
    is_design_agent: bool,
    has_parent_task: bool,
    has_subagent_role: bool,
    role: ConsoleAgentRole,
) -> bool {
    let is_user_facing = matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    ordered(PI_SESSION_SCOPE_TABLE, |r| {
        m(r.is_design_agent, is_design_agent)
            && m(r.has_parent_task, has_parent_task)
            && m(r.has_subagent_role, has_subagent_role)
            && m(r.is_user_facing_role, is_user_facing)
    })
    .expect("PI session scope includes a catch-all row")
    .use_agent_scope
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiPromptTemplateKind {
    HumanAgentFullSystem,
    NativeReviewer,
    NativeAuditor,
    NativeWorker,
    NativeReadonlyGeneric,
    NativeOrchestratorWithKernelBridge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiPromptTemplateRule {
    pub is_native_mode: Option<bool>,
    pub subagent_role: Option<Option<SubagentRole>>,
    pub is_readonly_role: Option<bool>,
    pub template: PiPromptTemplateKind,
}

// @table:protocols object=PiPromptTemplate module=pi_cli_op
pub const PI_PROMPT_TEMPLATE_TABLE: &[PiPromptTemplateRule] = &[
    PiPromptTemplateRule {
        is_native_mode: Some(false),
        subagent_role: None,
        is_readonly_role: None,
        template: PiPromptTemplateKind::HumanAgentFullSystem,
    },
    PiPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Reviewer)),
        is_readonly_role: None,
        template: PiPromptTemplateKind::NativeReviewer,
    },
    PiPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Auditor)),
        is_readonly_role: None,
        template: PiPromptTemplateKind::NativeAuditor,
    },
    PiPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Worker)),
        is_readonly_role: None,
        template: PiPromptTemplateKind::NativeWorker,
    },
    PiPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(None),
        is_readonly_role: Some(true),
        template: PiPromptTemplateKind::NativeReadonlyGeneric,
    },
    PiPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(None),
        is_readonly_role: Some(false),
        template: PiPromptTemplateKind::NativeOrchestratorWithKernelBridge,
    },
];

pub fn pi_prompt_template(
    mode: &str,
    role: Option<SubagentRole>,
    readonly: bool,
) -> PiPromptTemplateKind {
    select(PI_PROMPT_TEMPLATE_TABLE, |r| {
        r.is_native_mode.is_none_or(|v| v == (mode == "native"))
            && r.subagent_role.is_none_or(|v| v == role)
            && r.is_readonly_role.is_none_or(|v| v == readonly)
    })
    .expect("PI prompt requires one template per mode and role")
    .template
}

#[allow(clippy::too_many_arguments)]
pub fn build_pi_prompt_payload(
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
    match pi_prompt_template(prompt_mode, subagent_role, is_readonly_role) {
        PiPromptTemplateKind::HumanAgentFullSystem => {
            if system_prompt.trim().is_empty() {
                user_context_prompt.to_string()
            } else {
                format!(
                    "[HumanAgent 角色系统提示词与执行合同]\n{system_prompt}\n\n[HumanAgent 压缩上下文与任务指令]\n{user_context_prompt}"
                )
            }
        }
        PiPromptTemplateKind::NativeReviewer => format!(
            "[HumanAgent Reviewer 角色交付合同]\n你正在作为 HumanAgent 的独立只读审查子代理（Reviewer）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读代码与变更证据，严禁修改文件或执行命令。\n- 结构化交回契约（强制）：回答的第一行非空文本必须精确写明结论头 `HA_REVIEW_VERDICT: ok`（通过）或 `HA_REVIEW_VERDICT: rejected`（驳回），紧接着输出完整 Markdown 审查报告（包含逐项检查结果、文件:行号证据、阻断项与非阻断建议），不要反问用户。内核将自动按该结论头写入独立 `.md` 报告并签发内核 `ReviewReceipt`。\n\n审查目标与上下文：\n{user_context_prompt}"
        ),
        PiPromptTemplateKind::NativeAuditor => format!(
            "[HumanAgent 深度审计 Auditor 角色交付合同]\n你正在作为 HumanAgent 的独立只读深度审计子代理（Auditor）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读源码、git diff/log、配置与只读测试输出，严禁修改任何生产代码。\n- 必查四项：1) 架构符合度（唯一 owner、分层收口、骨架+算子+配置）；2) 硬编码/补丁/绕过/静默吞错排查；3) 真实完成度核验（对照原始任务描述与真实证据）；4) 潜在边界/并发/安全/回归风险。\n- 单轮直出：不要反问用户，直接输出结构化 Markdown 深度审计报告（包含最终结论[通过/有风险/需返工]、文件:行号证据与最小修复建议）。\n\n审计目标与上下文：\n{user_context_prompt}"
        ),
        PiPromptTemplateKind::NativeWorker => format!(
            "[HumanAgent Worker 角色交付合同]\n你正在作为 HumanAgent 的执行子代理（Worker）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 专注交付：在分配的工作目录与写域内完成实现和验证；不要越权创建跨项目工单或外部任务。\n- 单轮直出：不要反问用户（确遇外部阻塞时直接说明卡点与已试路径），完成后输出清晰的 Markdown 交付总结（包含：目标、改动文件、验证命令与结果、剩余风险）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        PiPromptTemplateKind::NativeReadonlyGeneric => format!(
            "[HumanAgent 只读角色交付合同]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：严禁修改文件或执行命令。\n- 单轮直出：完成后直接输出清晰的 Markdown 总结（包含目标、依据、结论与下一步建议）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        PiPromptTemplateKind::NativeOrchestratorWithKernelBridge => format!(
            "[HumanAgent 内置编排与上下文工具桥接]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。你可以使用你自身的默认系统提示词与原生工具完成工作；如需调用 HumanAgent 的内置编排或上下文管理工具（`scope.status`、`task.create`、`ticket.create`、`checkpoint.read`、`board.read`、`ask.agent`、`memory.propose_approval`），请直接通过本地 HTTP POST 调用：\n`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"<工具名>\",\"arguments\":{{...}}}}'`\n\n任务目标与上下文：\n{user_context_prompt}\n\n完成后请给出清晰的 Markdown 总结（包含目标、过程、结果与下一步建议）。"
        ),
    }
}

pub fn parse_pi_endpoint_marker(base_url: &str) -> Option<(String, Option<String>)> {
    let rest = base_url.trim().strip_prefix("pi://")?;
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

fn push_model_and_thinking(args: &mut Vec<String>, model: &str, effort: Option<&str>) {
    args.push("--model".to_string());
    args.push(model.to_string());
    if let Some(eff) = effort.and_then(map_pi_thinking_effort) {
        args.push("--thinking".to_string());
        args.push(eff.to_string());
    }
}

fn push_hermetic_isolation_flags(args: &mut Vec<String>, disable_context_files: bool) {
    args.extend(
        [
            "--no-extensions",
            "--no-mcp",
            "--no-themes",
            "--no-prompt-templates",
            "--no-approve",
            "--offline",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    if disable_context_files {
        args.push("--no-context-files".to_string());
        args.push("--no-skills".to_string());
    }
}

fn push_session_flags(
    args: &mut Vec<String>,
    session_id: Option<&str>,
    session_dir: Option<&str>,
) {
    match (
        session_id.map(str::trim).filter(|s| !s.is_empty()),
        session_dir.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(sid), Some(sdir)) => {
            args.push("--session-id".to_string());
            args.push(sid.to_string());
            args.push("--session-dir".to_string());
            args.push(sdir.to_string());
        }
        (None, Some(sdir)) => {
            args.push("--session-dir".to_string());
            args.push(sdir.to_string());
        }
        _ => {
            args.push("--no-session".to_string());
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_pi_checkpoint_rpc_args(
    model: &str,
    effort: Option<&str>,
    is_readonly_role: bool,
    controller_ext_path: &str,
    system_prompt_file: &str,
    session_id: Option<&str>,
    session_dir: Option<&str>,
) -> Vec<String> {
    let mut args = vec!["--mode".to_string(), "rpc".to_string()];
    push_hermetic_isolation_flags(&mut args, true);
    args.push("-e".to_string());
    args.push(controller_ext_path.to_string());
    args.push("--system-prompt".to_string());
    args.push(system_prompt_file.to_string());
    args.push("--tools".to_string());
    args.push(resolve_pi_checkpoint_tools_allowlist(is_readonly_role).to_string());
    push_model_and_thinking(&mut args, model, effort);
    push_session_flags(&mut args, session_id, session_dir);
    args
}

pub fn build_pi_native_turn_args(
    model: &str,
    effort: Option<&str>,
    is_readonly_role: bool,
    session_id: Option<&str>,
    session_dir: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--mode".to_string(),
        "json".to_string(),
        "-p".to_string(),
    ];
    push_hermetic_isolation_flags(&mut args, false);
    args.push("--tools".to_string());
    args.push(resolve_pi_tools_allowlist(is_readonly_role).to_string());
    push_model_and_thinking(&mut args, model, effort);
    push_session_flags(&mut args, session_id, session_dir);
    args
}

pub fn build_pi_single_turn_args(
    model: &str,
    effort: Option<&str>,
    system_prompt_file: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--mode".to_string(),
        "json".to_string(),
        "-p".to_string(),
        "--no-session".to_string(),
        "--no-tools".to_string(),
    ];
    push_hermetic_isolation_flags(&mut args, true);
    if let Some(sys_file) = system_prompt_file.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--system-prompt".to_string());
        args.push(sys_file.to_string());
    }
    push_model_and_thinking(&mut args, model, effort);
    args
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PiStepUsage {
    pub uncached_input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate: Option<f64>,
}

/// Normalizes Pi `pi-ai` `Usage` JSON into HumanAgent ledger totals.
///
/// In `pi-ai`, `usage.input` counts ONLY uncached input tokens while `cacheRead` and
/// `cacheWrite` track cached prefixes separately. HumanAgent's `UsageLedgerRecord` defines
/// `input_tokens` as total prompt input tokens (`uncached + cacheRead + cacheWrite`) so
/// `cache_hit_rate = cacheRead / input_tokens * 100.0` stays bounded in `[0, 100]`.
pub fn normalize_pi_usage(u: &Value) -> Option<PiStepUsage> {
    let uncached = u.get("input").and_then(Value::as_u64).unwrap_or(0);
    let cache_read = u.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
    let cache_write = u.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
    let output = u.get("output").and_then(Value::as_u64).unwrap_or(0);

    let input_tokens = uncached
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    if input_tokens == 0 && output == 0 {
        return None;
    }
    let total_tokens = input_tokens.saturating_add(output);
    let cache_hit_rate = if input_tokens > 0 {
        Some(((cache_read as f64 / input_tokens as f64) * 1000.0).round() / 10.0)
    } else {
        None
    };
    Some(PiStepUsage {
        uncached_input_tokens: uncached,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        input_tokens,
        output_tokens: output,
        cached_input_tokens: cache_read,
        total_tokens,
        cache_hit_rate,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PiErrorMarkerRow {
    pub pattern: &'static str,
    pub case_insensitive_ascii: bool,
}

// @table:decisions object=PiErrorMarker module=pi_cli_op
pub const PI_NON_RETRYABLE_ERROR_MARKER_TABLE: &[PiErrorMarkerRow] = &[
    PiErrorMarkerRow {
        pattern: "未找到本机 pi CLI",
        case_insensitive_ascii: false,
    },
    PiErrorMarkerRow {
        pattern: "Pi 任务已被",
        case_insensitive_ascii: false,
    },
    PiErrorMarkerRow {
        pattern: "停止 Pi 失败",
        case_insensitive_ascii: false,
    },
    PiErrorMarkerRow {
        pattern: "Pi 输出流缺少 agent_settled 结束事件",
        case_insensitive_ascii: false,
    },
    PiErrorMarkerRow {
        pattern: "Pi 未返回有效正文结果",
        case_insensitive_ascii: false,
    },
    PiErrorMarkerRow {
        pattern: "model not found",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "unknown option",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "invalid_api_key",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "unauthorized",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "authentication failed",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "status 401",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "status 403",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "no credentials",
        case_insensitive_ascii: true,
    },
    PiErrorMarkerRow {
        pattern: "context.budget",
        case_insensitive_ascii: true,
    },
];

pub fn classify_pi_error_message(msg: &str, aborted: bool) -> RetryError {
    const ERRORS: &[(bool, bool, &str, bool)] = &[
        (true, true, "task.aborted", false),
        (true, false, "task.aborted", false),
        (false, true, "pi.non_retryable", false),
        (false, false, "pi.transient", true),
    ];
    let lower = msg.to_ascii_lowercase();
    let marker = ordered(PI_NON_RETRYABLE_ERROR_MARKER_TABLE, |row| {
        if row.case_insensitive_ascii {
            lower.contains(row.pattern)
        } else {
            msg.contains(row.pattern)
        }
    });
    let (_, _, code, retryable) = *select(ERRORS, |r| {
        r.0 == aborted && r.1 == marker.is_some()
    })
    .expect("one PI error disposition per abort and marker state");
    RetryError {
        code: code.into(),
        message: msg.into(),
        retryable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pi_endpoint_marker_and_arg_builders_are_exact() {
        assert_eq!(
            parse_pi_endpoint_marker("pi://humanagent?effort=high"),
            Some(("humanagent".into(), Some("high".into())))
        );
        assert_eq!(
            parse_pi_endpoint_marker("pi://native"),
            Some(("native".into(), None))
        );
        assert_eq!(parse_pi_endpoint_marker("agy://native"), None);

        let rpc = build_pi_checkpoint_rpc_args(
            "rcc/gpt-5.5",
            Some("medium"),
            true,
            "/tmp/ctrl.mjs",
            "/tmp/sys.md",
            Some("task-1"),
            Some("/tmp/sessions"),
        );
        assert!(rpc.windows(2).any(|w| w == ["--mode", "rpc"]));
        assert!(rpc.contains(&"--no-extensions".to_string()));
        assert!(rpc.contains(&"--no-context-files".to_string()));
        assert!(rpc.contains(&"--no-skills".to_string()));
        assert!(rpc.windows(2).any(|w| w == ["-e", "/tmp/ctrl.mjs"]));
        assert!(rpc.windows(2).any(|w| w == ["--tools", "read,grep,find,ls,ha_*"]));
        assert!(rpc.windows(2).any(|w| w == ["--thinking", "medium"]));
        assert_eq!(encode_pi_kernel_tool_name("turn.end"), "ha_turn_end");

        let single = build_pi_single_turn_args("rcc/gpt-5.5", Some("low"), Some("/tmp/single-sys.md"));
        assert!(single.contains(&"--no-skills".to_string()));
        assert!(single.windows(2).any(|w| w == ["--system-prompt", "/tmp/single-sys.md"]));

        let native = build_pi_native_turn_args("rcc/gpt-5.5", Some("off"), false, None, None);
        assert!(native.windows(3).any(|w| w == ["--mode", "json", "-p"]));
        assert!(!native.contains(&"--thinking".to_string()));
        assert!(!native.contains(&"--no-context-files".to_string()));
        assert!(native.contains(&"--no-session".to_string()));
        assert!(native
            .windows(2)
            .any(|w| w == ["--tools", "read,bash,edit,write,grep,find,ls"]));
    }

    #[test]
    fn normalize_pi_usage_computes_total_input_and_cache_hit_rate() {
        let u = json!({
            "input": 200,
            "output": 50,
            "cacheRead": 700,
            "cacheWrite": 100
        });
        let norm = normalize_pi_usage(&u).unwrap();
        assert_eq!(norm.input_tokens, 1000);
        assert_eq!(norm.cached_input_tokens, 700);
        assert_eq!(norm.output_tokens, 50);
        assert_eq!(norm.total_tokens, 1050);
        assert_eq!(norm.cache_hit_rate, Some(70.0));

        // When uncached input is 0 and cacheRead > 0 (like cached replay), hit rate must be 100%, not divide-by-zero.
        let cached_only = json!({ "input": 0, "output": 10, "cacheRead": 500, "cacheWrite": 0 });
        let norm2 = normalize_pi_usage(&cached_only).unwrap();
        assert_eq!(norm2.input_tokens, 500);
        assert_eq!(norm2.cache_hit_rate, Some(100.0));
    }

    #[test]
    fn pi_prompt_template_table_covers_all_combinations() {
        for native in [false, true] {
            for sr in [
                None,
                Some(SubagentRole::Reviewer),
                Some(SubagentRole::Auditor),
                Some(SubagentRole::Worker),
            ] {
                for ro in [false, true] {
                    assert!(PI_PROMPT_TEMPLATE_TABLE.iter().any(|r| {
                        r.is_native_mode.is_none_or(|v| v == native)
                            && r.subagent_role.is_none_or(|v| v == sr)
                            && r.is_readonly_role.is_none_or(|v| v == ro)
                    }));
                }
            }
        }
    }
}
