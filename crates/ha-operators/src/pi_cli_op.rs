//! Pi CLI subprocess policy tables, arg builders, usage normalization, and error classification.
//! Pure deterministic operators with zero filesystem or network side effects.

use crate::provider_routing_op::normalize_thinking_effort;
use crate::cli_backend_op::{classify_cli_error_message, parse_cli_endpoint_marker};
use crate::retry_op::RetryError;
use ha_types::SubagentRole;
use serde_json::Value;
use pipeline_runtime::operators::parse_gate;

pub fn map_pi_thinking_effort(effort: &str) -> Option<&'static str> {
    let trimmed = effort.trim().to_ascii_lowercase();
    normalize_thinking_effort(Some(&trimmed)).filter(|v| *v != "off")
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

// @table:protocols object=PiGuardToolMapping module=pi_cli_op dir=alias
pub const PI_GUARD_TOOL_MAPPING_TABLE: &[(&'static str, &'static str)] = &[
    ("read", "file.read"),
    ("write", "file.write"),
    ("edit", "file.edit"),
    ("bash", "shell"),
    ("powershell", "shell"),
];

pub fn map_pi_tool_for_sandbox_guard(pi_tool_name: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(PI_GUARD_TOOL_MAPPING_TABLE, |r| {
        r.0 == pi_tool_name
    })
    .expect("unique Pi sandbox guard mapping")
    .map(|r| r.1)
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
        subagent_role: Some(Some(SubagentRole::TechMaster)),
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
    appsdk_table_engine::find_rule(PI_PROMPT_TEMPLATE_TABLE, |r| {
        r.is_native_mode.is_none_or(|v| v == (mode == "native"))
            && r.subagent_role.is_none_or(|v| v == role)
            && r.is_readonly_role.is_none_or(|v| v == readonly)
    })
    .expect("unique table rule")
    .expect("PI prompt requires one template per mode and role")
    .template
}

/// Inputs for rendering one Pi turn prompt payload.
pub struct PiPromptPayloadInput<'a> {
    pub prompt_mode: &'a str,
    pub subagent_role: Option<SubagentRole>,
    pub is_readonly_role: bool,
    pub task_id: &'a str,
    pub holder: &'a str,
    pub cwd_display: &'a str,
    pub port: u16,
    pub system_prompt: &'a str,
    pub user_context_prompt: &'a str,
}

pub fn build_pi_prompt_payload(input: PiPromptPayloadInput<'_>) -> String {
    let PiPromptPayloadInput {
        prompt_mode,
        subagent_role,
        is_readonly_role,
        task_id,
        holder,
        cwd_display,
        port,
        system_prompt,
        user_context_prompt,
    } = input;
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
            "[HumanAgent 内置编排与上下文工具桥接]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。你可以使用你自身的默认系统提示词与原生工具完成工作；如需调用 HumanAgent 的内置编排或上下文管理工具（`swarm.spawn`、`swarm.send`、`swarm.stop`、`task.op`、`turn.end`、`escalate.op`、`checkpoint.op`、`ledger.op`、`schedule.op`、`user.reply`、`ask.user`、`tool.call`），请直接通过本地 HTTP POST 调用：\n`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"<工具名>\",\"arguments\":{{...}}}}'`\n\n[结案与交回契约]\n- 若全部目标已完成且已验证（涉及代码/文件改动须先有独立 Reviewer `ReviewReceipt` 或已验收子任务交付）：结束前调用 `/kernel-tool` 提交 `task.op`（`{{\"tool\":\"task.op\",\"arguments\":{{\"action\":\"close\",\"taskId\":\"\",\"outcome\":\"succeeded\",\"deliveryOutcome\":\"verified_delivered\"|\"investigated_only\"|\"plan_proposed\",\"summary\":\"...\",\"userReply\":\"...\"}}}}`）。\n- 若已派发在途子任务或已注册持久化定时器等待回调：严禁调用 `task.op(action=\"close\")`，直接结束本轮，内核会自动将任务置为 `Waiting` 并在回调到来时唤醒。\n\n任务目标与上下文：\n{user_context_prompt}\n\n完成后请给出清晰的 Markdown 总结（包含目标、过程、结果与下一步建议）。"
        ),
    }
}

pub fn parse_pi_endpoint_marker(base_url: &str) -> Option<(String, Option<String>)> {
    parse_cli_endpoint_marker("pi", base_url)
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
        parse_gate::first_non_empty(&[session_id]),
        parse_gate::first_non_empty(&[session_dir]),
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

/// Inputs for building Pi checkpoint RPC CLI arguments.
pub struct PiCheckpointRpcArgsInput<'a> {
    pub model: &'a str,
    pub effort: Option<&'a str>,
    pub is_readonly_role: bool,
    pub controller_ext_path: &'a str,
    pub system_prompt_file: &'a str,
    pub session_id: Option<&'a str>,
    pub session_dir: Option<&'a str>,
}

pub fn build_pi_checkpoint_rpc_args(input: PiCheckpointRpcArgsInput<'_>) -> Vec<String> {
    let PiCheckpointRpcArgsInput {
        model,
        effort,
        is_readonly_role,
        controller_ext_path,
        system_prompt_file,
        session_id,
        session_dir,
    } = input;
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
    if let Some(sys_file) = parse_gate::first_non_empty(&[system_prompt_file]) {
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

// @table:decisions object=PiErrorMarker module=pi_cli_op
pub const PI_NON_RETRYABLE_ERROR_MARKER_TABLE: &[(&'static str, bool)] = &[
    ("未找到本机 pi CLI", false),
    ("Pi 任务已被", false),
    ("停止 Pi 失败", false),
    ("Pi 输出流缺少 agent_settled 结束事件", false),
    ("Pi 未返回有效正文结果", false),
    ("model not found", true),
    ("unknown option", true),
    ("no credentials", true),
    ("context.budget", true),
];

pub fn classify_pi_error_message(msg: &str, aborted: bool) -> RetryError {
    classify_cli_error_message(
        msg,
        aborted,
        PI_NON_RETRYABLE_ERROR_MARKER_TABLE,
        "pi.non_retryable",
        "pi.transient",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiCtrlHttpHeader {
    ContentLength,
    CtrlToken,
}

// @table:protocols id=ha_operators.pi_ctrl_http_header object=PiCtrlHttpHeader module=pi_cli_op direction=inbound protocol=pi-ctrl-http-header
pub const PI_CTRL_HTTP_HEADER_TABLE: &[(&'static str, PiCtrlHttpHeader)] = &[
    ("content-length", PiCtrlHttpHeader::ContentLength),
    ("x-ha-ctrl-token", PiCtrlHttpHeader::CtrlToken),
];

pub fn parse_pi_ctrl_http_header(raw: &str) -> Option<PiCtrlHttpHeader> {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(PI_CTRL_HTTP_HEADER_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("PI_CTRL_HTTP_HEADER_TABLE must have unique header names")
    .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiCtrlHttpRoute {
    ToolGuard,
    KernelTool,
    StepEnd,
}

// @table:protocols id=ha_operators.pi_ctrl_http_route object=PiCtrlHttpRoute module=pi_cli_op direction=inbound protocol=pi-ctrl-http-route
pub const PI_CTRL_HTTP_ROUTE_TABLE: &[(&'static str, PiCtrlHttpRoute)] = &[
    ("/tool-guard", PiCtrlHttpRoute::ToolGuard),
    ("/kernel-tool", PiCtrlHttpRoute::KernelTool),
    ("/step-end", PiCtrlHttpRoute::StepEnd),
];

pub fn parse_pi_ctrl_http_route(path: &str) -> Option<PiCtrlHttpRoute> {
    appsdk_table_engine::find_rule(PI_CTRL_HTTP_ROUTE_TABLE, |r| r.0 == path)
        .expect("PI_CTRL_HTTP_ROUTE_TABLE must have unique paths")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.pi_failed_stop_reason object=PiFailedStopReason module=pi_cli_op direction=inbound protocol=pi-failed-stop-reason
pub const PI_FAILED_STOP_REASON_TABLE: &[(&'static str, bool)] = &[
    ("error", true),
    ("aborted", true),
];

pub fn is_pi_failed_stop_reason(raw: &str) -> bool {
    appsdk_table_engine::find_rule(PI_FAILED_STOP_REASON_TABLE, |r| r.0 == raw)
        .expect("PI_FAILED_STOP_REASON_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PiProbeEventKind {
    MessageEnd,
    AgentSettled,
}

// @table:protocols id=ha_operators.pi_probe_event_kind object=PiProbeEventKind module=pi_cli_op direction=inbound protocol=pi-probe-event-kind
pub const PI_PROBE_EVENT_KIND_TABLE: &[(&'static str, PiProbeEventKind)] = &[
    ("message_end", PiProbeEventKind::MessageEnd),
    ("agent_settled", PiProbeEventKind::AgentSettled),
];

pub fn parse_pi_probe_event_kind(raw: &str) -> Option<PiProbeEventKind> {
    appsdk_table_engine::find_rule(PI_PROBE_EVENT_KIND_TABLE, |r| r.0 == raw)
        .expect("PI_PROBE_EVENT_KIND_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.pi_superseded_builtin_tool object=PiSupersededBuiltinTool module=pi_cli_op direction=inbound protocol=pi-superseded-builtin-tool
pub const PI_SUPERSEDED_BUILTIN_TOOL_TABLE: &[(&'static str, bool)] = &[
    ("read_file", true),
    ("write_file", true),
    ("edit_file", true),
    ("run_command", true),
    ("list_dir", true),
    ("search_files", true),
    ("grep_files", true),
    ("find_files", true),
];

/// Built-in HumanAgent filesystem/shell tool names superseded by Pi's native tools.
pub fn is_pi_builtin_superseded_tool(name: &str) -> bool {
    appsdk_table_engine::find_rule(PI_SUPERSEDED_BUILTIN_TOOL_TABLE, |r| r.0 == name)
        .expect("PI_SUPERSEDED_BUILTIN_TOOL_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

