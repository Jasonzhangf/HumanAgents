//! AGY CLI subprocess policy tables.

use crate::cli_backend_op::{
    classify_cli_error_message, parse_cli_endpoint_marker, should_use_agent_cli_session_scope,
    CliErrorMarkerRow,
};
use crate::retry_op::RetryError;
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde_json::{json, Value};
use pipeline_runtime::operators::parse_gate;

pub const AGY_READONLY_SETTINGS_JSON: &str =
    r#"{"permissions":{"allow":["read_file(*)"],"deny":["write_file(*)","command(*)"]}}"#;

fn lookup<T: Copy>(table: &[(&str, T)], key: &str) -> Option<T> {
    appsdk_table_engine::find_rule(table, |(k, _)| *k == key).expect("unique table rule").map(|(_, v)| *v)
}

// ---------------------------------------------------------------------------
// 3. AGY CLI Subprocess Policy, CLI Args, Prompt, Tool Step & Quota Tables
// ---------------------------------------------------------------------------

pub const AGY_EMBEDDED_EFFORT_SUFFIX_TABLE: &[&str] =
    &["-minimal", "-low", "-medium", "-high", "-max"];

pub fn agy_model_has_embedded_effort(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(AGY_EMBEDDED_EFFORT_SUFFIX_TABLE, |suf| m.ends_with(suf)).expect("unique table rule").is_some()
}

pub fn should_use_agent_agy_session_scope(
    is_design_agent: bool,
    has_parent_task: bool,
    has_subagent_role: bool,
    role: ConsoleAgentRole,
) -> bool {
    should_use_agent_cli_session_scope(is_design_agent, has_parent_task, has_subagent_role, role)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyPermissionFlagRule {
    pub is_readonly_role: Option<bool>,
    pub is_turbo: Option<bool>,
    pub flags: &'static [&'static str],
}

// @table:decisions object=AgyPermissionFlagRule module=stream_fold_op
pub const AGY_PERMISSION_FLAG_TABLE: &[AgyPermissionFlagRule] = &[
    AgyPermissionFlagRule {
        is_readonly_role: Some(true),
        is_turbo: None,
        flags: &["--settings", AGY_READONLY_SETTINGS_JSON],
    },
    AgyPermissionFlagRule {
        is_readonly_role: Some(false),
        is_turbo: Some(true),
        flags: &["--mode", "auto", "--dangerously-skip-permissions"],
    },
    AgyPermissionFlagRule {
        is_readonly_role: Some(false),
        is_turbo: Some(false),
        flags: &["--mode", "accept-edits"],
    },
];

pub fn build_agy_single_turn_args(
    model: &str,
    effort: Option<&str>,
    timeout_secs: u64,
) -> Vec<String> {
    let mut args = vec!["--model".to_string(), model.to_string()];
    if !agy_model_has_embedded_effort(model) {
        if let Some(eff) = parse_gate::first_non_empty(&[effort.as_deref()]) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
    }
    let timeout_arg = format!("{}s", timeout_secs.max(1));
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
            timeout_arg.as_str(),
            "--print=",
        ]
        .into_iter()
        .map(ToString::to_string),
    );
    args
}

pub fn build_agy_probe_args(model: &str, effort: Option<&str>) -> Vec<String> {
    build_agy_single_turn_args(model, effort, 30)
}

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
        if let Some(eff) = parse_gate::first_non_empty(&[effort.as_deref()]) {
            args.push("--effort".to_string());
            args.push(eff.to_string());
        }
    }
    if let Some(cid) = resume_conversation_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--conversation".to_string());
        args.push(cid.to_string());
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(AGY_PERMISSION_FLAG_TABLE, |r| {
        m(r.is_readonly_role, is_readonly_role) && m(r.is_turbo, is_turbo)
    }).expect("unique table rule")
    .expect("AGY permission flags require one rule per role and mode");
    args.extend(rule.flags.iter().map(|f| (*f).to_string()));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyPromptTemplateKind {
    HumanAgentFullSystem,
    NativeReviewer,
    NativeAuditor,
    NativeWorker,
    NativeReadonlyGeneric,
    NativeOrchestratorWithKernelBridge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyPromptTemplateRule {
    pub is_native_mode: Option<bool>,
    pub subagent_role: Option<Option<SubagentRole>>,
    pub is_readonly_role: Option<bool>,
    pub template: AgyPromptTemplateKind,
}

// @table:protocols object=AgyPromptTemplate module=stream_fold_op dir=out
pub const AGY_PROMPT_TEMPLATE_TABLE: &[AgyPromptTemplateRule] = &[
    AgyPromptTemplateRule {
        is_native_mode: Some(false),
        subagent_role: None,
        is_readonly_role: None,
        template: AgyPromptTemplateKind::HumanAgentFullSystem,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Reviewer)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeReviewer,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Auditor)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeAuditor,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::Worker)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeWorker,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(Some(SubagentRole::TechMaster)),
        is_readonly_role: None,
        template: AgyPromptTemplateKind::NativeWorker,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(None),
        is_readonly_role: Some(true),
        template: AgyPromptTemplateKind::NativeReadonlyGeneric,
    },
    AgyPromptTemplateRule {
        is_native_mode: Some(true),
        subagent_role: Some(None),
        is_readonly_role: Some(false),
        template: AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge,
    },
];

pub fn agy_prompt_template(
    mode: &str, role: Option<SubagentRole>, readonly: bool,
) -> AgyPromptTemplateKind {
    appsdk_table_engine::find_rule(AGY_PROMPT_TEMPLATE_TABLE, |r| {
        r.is_native_mode.is_none_or(|v| v == (mode == "native"))
            && r.subagent_role.is_none_or(|v| v == role)
            && r.is_readonly_role.is_none_or(|v| v == readonly)
    }).expect("unique table rule")
    .expect("AGY prompt requires one template per mode and role")
    .template
}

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
    match agy_prompt_template(prompt_mode, subagent_role, is_readonly_role) {
        AgyPromptTemplateKind::HumanAgentFullSystem => format!(
            "[HumanAgent 角色系统提示词与执行合同]\n{system_prompt}\n\n[HumanAgent 压缩上下文与任务指令]\n{user_context_prompt}\n\n[交付要求]\n请严格遵守上述角色边界与写域约束，完成后输出清晰的 Markdown 总结（包含：目标、过程、结果、下一步建议）。"
        ),
        AgyPromptTemplateKind::NativeReviewer => format!(
            "[HumanAgent Reviewer 角色交付合同]\n你正在作为 HumanAgent 的独立只读审查子代理（Reviewer）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读代码与变更证据，严禁修改文件或执行命令。\n- 结构化交回契约（强制）：回答的第一行非空文本必须精确写明结论头 `HA_REVIEW_VERDICT: ok`（通过）或 `HA_REVIEW_VERDICT: rejected`（驳回），紧接着输出完整 Markdown 审查报告（包含逐项检查结果、文件:行号证据、阻断项与非阻断建议），不要反问用户。内核将自动按该结论头写入独立 `.md` 报告并签发内核 `ReviewReceipt`。\n\n审查目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeAuditor => format!(
            "[HumanAgent 深度审计 Auditor 角色交付合同]\n你正在作为 HumanAgent 的独立只读深度审计子代理（Auditor）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：仅阅读源码、git diff/log、配置与只读测试输出，严禁修改任何生产代码。\n- 必查四项：1) 架构符合度（唯一 owner、分层收口、骨架+算子+配置）；2) 硬编码/补丁/绕过/静默吞错排查；3) 真实完成度核验（对照原始任务描述与真实证据）；4) 潜在边界/并发/安全/回归风险。\n- 单轮直出：不要反问用户，直接输出结构化 Markdown 深度审计报告（包含最终结论[通过/有风险/需返工]、文件:行号证据与最小修复建议）。\n\n审计目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeWorker => format!(
            "[HumanAgent Worker 角色交付合同]\n你正在作为 HumanAgent 的执行子代理（Worker）处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 专注交付：在分配的工作目录与写域内完成实现和验证；不要越权创建跨项目工单或外部任务。\n- 单轮直出：不要反问用户（确遇外部阻塞时直接说明卡点与已试路径），完成后输出清晰的 Markdown 交付总结（包含：目标、改动文件、验证命令与结果、剩余风险）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeReadonlyGeneric => format!(
            "[HumanAgent 只读角色交付合同]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。\n- 严格只读：严禁修改文件或执行命令。\n- 单轮直出：完成后直接输出清晰的 Markdown 总结（包含目标、依据、结论与下一步建议）。\n\n任务目标与上下文：\n{user_context_prompt}"
        ),
        AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge => format!(
            "[HumanAgent 内置编排与上下文工具桥接]\n你正在作为 HumanAgent 的托管执行单元处理任务 `{task_id}`（当前角色：`{holder}`，工作目录：`{cwd_display}`）。你可以使用你自身的默认系统提示词与原生工具完成工作；如需调用 HumanAgent 的内置编排或上下文管理工具（`scope.status`、`task.create`、`ticket.create`、`checkpoint.read`、`board.read`、`ask.agent`、`memory.propose_approval`），请直接通过本地 HTTP POST 调用：\n`curl -sS -X POST http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool -H 'content-type: application/json' -d '{{\"tool\":\"<工具名>\",\"arguments\":{{...}}}}'`\n\n任务目标与上下文：\n{user_context_prompt}\n\n完成后请给出清晰的 Markdown 总结（包含目标、过程、结果与下一步建议）。"
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgyJsonlEventKind {
    Init,
    StepUpdate,
    Result,
}

// @table:protocols object=AgyJsonlEvent module=stream_fold_op dir=in
pub const AGY_JSONL_EVENT_TABLE: &[(&str, AgyJsonlEventKind)] = &[
    ("init", AgyJsonlEventKind::Init),
    ("step_update", AgyJsonlEventKind::StepUpdate),
    ("result", AgyJsonlEventKind::Result),
];

pub fn classify_agy_jsonl_event(v: &Value) -> Option<AgyJsonlEventKind> {
    let ev = v.get("event")?.as_str()?;
    lookup(AGY_JSONL_EVENT_TABLE, ev)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

// @table:protocols object=AgyToolStepStateMap module=stream_fold_op protocol=agy_tool_step dir=in
pub const AGY_TOOL_STEP_STATE_TABLE: &[(&str, AgyToolStepState)] = &[
    ("ACTIVE", AgyToolStepState::Active),
    ("DONE", AgyToolStepState::Done),
    ("ERROR", AgyToolStepState::Error),
];

pub const AGY_WRITE_TOOL_NAME_TABLE: &[&str] = &[
    "write_file",
    "write_to_file",
    "edit_file",
    "replace_file_content",
    "multi_replace_file_content",
    "sed_file",
    "notebook_edit",
];

pub const AGY_FILE_PATH_PARAM_KEY_TABLE: &[&str] =
    &["Path", "path", "TargetFile", "target_file", "file_path"];

pub fn extract_agy_tool_step_event(su: &Value) -> Option<AgyToolStepEvent> {
    if su.get("step_type").and_then(|v| v.as_str()) != Some("tool") {
        return None;
    }
    let state_raw = su.get("state").and_then(|v| v.as_str())?;
    let state = lookup(AGY_TOOL_STEP_STATE_TABLE, state_raw)?;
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
        .and_then(|err| {
            err.get("message")
                .and_then(|v| v.as_str())
                .or_else(|| err.as_str())
        })
        .map(ToString::to_string);

    let file_change_path = appsdk_table_engine::find_rule(AGY_WRITE_TOOL_NAME_TABLE, |name| *name == tool_name).expect("unique table rule")
        .and_then(|_| {
            appsdk_table_engine::decide(&(AGY_FILE_PATH_PARAM_KEY_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let key = *__r; {
                state == AgyToolStepState::Done && parameters[*key].is_string()
            } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        })
        .and_then(|key| parameters[*key].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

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

// @table:decisions object=AgyErrorMarker module=stream_fold_op
pub const AGY_NON_RETRYABLE_ERROR_MARKER_TABLE: &[CliErrorMarkerRow] = &[
    CliErrorMarkerRow {
        pattern: "未找到本机 agy CLI",
        case_insensitive_ascii: false,
    },
    CliErrorMarkerRow {
        pattern: "AGY init.model 不一致",
        case_insensitive_ascii: false,
    },
    CliErrorMarkerRow {
        pattern: "AGY 任务已被中止",
        case_insensitive_ascii: false,
    },
    // An AGY process that already wrote files but never proved its completion must not be
    // replayed: a second run would duplicate the tool effects instead of settling them.
    CliErrorMarkerRow {
        pattern: "AGY 输出流缺少成功结束事件",
        case_insensitive_ascii: false,
    },
    CliErrorMarkerRow {
        pattern: "AGY 未返回有效正文结果",
        case_insensitive_ascii: false,
    },
    CliErrorMarkerRow {
        pattern: "停止 AGY 失败",
        case_insensitive_ascii: false,
    },
    CliErrorMarkerRow {
        pattern: "invalid value",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "flag provided but not defined",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "unknown model",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "not logged in",
        case_insensitive_ascii: true,
    },
];

pub fn classify_agy_error_message(msg: &str, aborted: bool) -> RetryError {
    classify_cli_error_message(
        msg,
        aborted,
        AGY_NON_RETRYABLE_ERROR_MARKER_TABLE,
        "agy.non_retryable",
        "agy.transient",
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgyQuotaFamilySpecRow {
    pub id: &'static str,
    pub family_label: &'static str,
    pub plan_type_label: &'static str,
    pub line_tokens: &'static [&'static str],
    pub model_tokens: &'static [&'static str],
}

// @table:protocols object=AgyQuotaFamilySpec module=stream_fold_op dir=spec
pub const AGY_QUOTA_FAMILY_SPEC_TABLE: &[AgyQuotaFamilySpecRow] = &[
    AgyQuotaFamilySpecRow {
        id: "gemini",
        family_label: "Gemini Models",
        plan_type_label: "AGY · Gemini",
        line_tokens: &["gemini"],
        model_tokens: &["gemini"],
    },
    AgyQuotaFamilySpecRow {
        id: "claude_gpt",
        family_label: "Claude and GPT models",
        plan_type_label: "AGY · Claude/GPT",
        line_tokens: &["claude", "gpt"],
        model_tokens: &["claude", "gpt", "opus", "sonnet"],
    },
];

pub fn parse_agy_usage_output(raw: &str, model: Option<&str>) -> Value {
    #[derive(Default, Clone)]
    struct BucketState {
        five_h_rem: Option<f64>,
        weekly_rem: Option<f64>,
        five_h_reset: Option<String>,
        weekly_reset: Option<String>,
    }

    let mut buckets: Vec<BucketState> =
        vec![BucketState::default(); AGY_QUOTA_FAMILY_SPEC_TABLE.len()];

    for raw_line in raw.lines() {
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line).trim();
        if line.is_empty() || !line.contains('%') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let Some(fam_idx) = AGY_QUOTA_FAMILY_SPEC_TABLE
            .iter()
            .position(|spec| spec.line_tokens.iter().any(|tok| lower.contains(tok)))
        else {
            continue;
        };
        const WINDOWS: &[(&str, bool)] = &[
            ("weekly", true),
            ("five hour", false),
            ("5 hour", false),
            ("5h", false),
        ];
        let Some(&(_, is_weekly)) = WINDOWS.iter().find(|r| lower.contains(r.0)) else {
            continue;
        };
        let Some(pct_idx) = line.find('%') else {
            continue;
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
        let reset_opt = if reset_text.is_empty()
            || reset_text.starts_with("1969-")
            || reset_text.starts_with("1970-")
        {
            None
        } else {
            Some(reset_text.to_string())
        };
        if is_weekly {
            buckets[fam_idx].weekly_rem = Some(rem_clamped);
            buckets[fam_idx].weekly_reset = reset_opt;
        } else {
            buckets[fam_idx].five_h_rem = Some(rem_clamped);
            buckets[fam_idx].five_h_reset = reset_opt;
        }
    }

    let preferred_idx = model
        .and_then(|m| {
            let l = m.to_ascii_lowercase();
            AGY_QUOTA_FAMILY_SPEC_TABLE
                .iter()
                .position(|spec| spec.model_tokens.iter().any(|tok| l.contains(tok)))
        })
        .filter(|&idx| buckets[idx].five_h_rem.is_some() || buckets[idx].weekly_rem.is_some())
        .unwrap_or(0);

    let chosen_spec = &AGY_QUOTA_FAMILY_SPEC_TABLE[preferred_idx];
    let chosen = &buckets[preferred_idx];

    let primary_window = chosen.five_h_rem.map(|rem| {
        json!({
            "usedPercent": ((100.0 - rem) * 10.0).round() / 10.0,
            "remainingPercent": rem,
            "windowSeconds": 18_000,
            "resetAtText": chosen.five_h_reset,
        })
    });
    let secondary_window = chosen.weekly_rem.map(|rem| {
        json!({
            "usedPercent": ((100.0 - rem) * 10.0).round() / 10.0,
            "remainingPercent": rem,
            "windowSeconds": 604_800,
            "resetAtText": chosen.weekly_reset,
        })
    });
    let limit_reached =
        chosen.five_h_rem.is_some_and(|r| r <= 0.0) || chosen.weekly_rem.is_some_and(|r| r <= 0.0);

    let mut agy_buckets = Vec::new();
    for (spec, b) in AGY_QUOTA_FAMILY_SPEC_TABLE.iter().zip(buckets.iter()) {
        if b.five_h_rem.is_some() || b.weekly_rem.is_some() {
            agy_buckets.push(json!({
                "family": spec.family_label,
                "fiveHourRemainingPercent": b.five_h_rem,
                "weeklyRemainingPercent": b.weekly_rem,
                "fiveHourResetAt": b.five_h_reset,
                "weeklyResetAt": b.weekly_reset,
            }));
        }
    }

    json!({
        "ok": true,
        "supported": primary_window.is_some() || secondary_window.is_some(),
        "planType": chosen_spec.plan_type_label,
        "limitReached": limit_reached,
        "primaryWindow": primary_window,
        "secondaryWindow": secondary_window,
        "agyBuckets": agy_buckets,
    })
}

pub fn parse_agy_endpoint_marker(base_url: &str) -> Option<(String, Option<String>)> {
    parse_cli_endpoint_marker("agy", base_url)
}

pub const MAX_DELEGATED_SELF_REPAIR_ATTEMPTS: u32 = 2;

/// Extracts a fail-closed structured review verdict ONLY when the model explicitly starts with
/// `HA_REVIEW_VERDICT: ok` or `HA_REVIEW_VERDICT: rejected` and provides a non-trivial report body.
/// Never guesses or infers a verdict from free-form prose.
pub fn parse_explicit_delegated_review_verdict(text: &str) -> Option<(&'static str, String)> {
    let mut lines = text.lines();
    let first_non_empty = lines.find(|l| !l.trim().is_empty())?;
    let cleaned_line = first_non_empty
        .trim()
        .trim_matches('`')
        .trim_matches('*')
        .trim();
    let (key, val) = cleaned_line.split_once(':')?;
    if !key.trim().eq_ignore_ascii_case("HA_REVIEW_VERDICT") {
        return None;
    }
    let normalized_val = val
        .trim()
        .trim_matches('`')
        .trim_matches('*')
        .trim()
        .to_ascii_lowercase();
    let verdict = match normalized_val.as_str() {
        "ok" => "ok",
        "rejected" => "rejected",
        _ => return None,
    };
    let rest: Vec<&str> = lines.collect();
    let body = rest.join("\n").trim().to_string();
    if body.chars().count() < 20 {
        return None;
    }
    Some((verdict, body))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegatedTurnReturnRecoveryAction {
    ResumeInPlaceWithRepairNudge,
    FailExplicitly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegatedTurnReturnRecoveryFacts {
    pub is_contract_error: bool,
    pub prior_self_repair_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedTurnReturnRecoveryRule {
    pub is_contract_error: Option<bool>,
    pub within_repair_budget: Option<bool>,
    pub action: DelegatedTurnReturnRecoveryAction,
}

/// @table:decisions object=DelegatedTurnReturnRecovery module=stream_fold_op
/// Resumes a delegated agent in-place (preserving conversation context) when it fails ONLY due
/// to a missing/invalid submission contract (e.g., Reviewer omitted verdict/report) within the
/// bounded `MAX_DELEGATED_SELF_REPAIR_ATTEMPTS` budget, avoiding costly full re-dispatches.
pub const DELEGATED_TURN_RETURN_RECOVERY_TABLE: &[DelegatedTurnReturnRecoveryRule] = &[
    DelegatedTurnReturnRecoveryRule {
        is_contract_error: Some(true),
        within_repair_budget: Some(true),
        action: DelegatedTurnReturnRecoveryAction::ResumeInPlaceWithRepairNudge,
    },
    DelegatedTurnReturnRecoveryRule {
        is_contract_error: None,
        within_repair_budget: None,
        action: DelegatedTurnReturnRecoveryAction::FailExplicitly,
    },
];

pub fn evaluate_delegated_turn_return_recovery(
    facts: DelegatedTurnReturnRecoveryFacts,
) -> DelegatedTurnReturnRecoveryAction {
    let within_repair_budget = facts.prior_self_repair_count < MAX_DELEGATED_SELF_REPAIR_ATTEMPTS;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let matched = appsdk_table_engine::decide(
        DELEGATED_TURN_RETURN_RECOVERY_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |r| m(r.is_contract_error, facts.is_contract_error) && m(r.within_repair_budget, within_repair_budget),
        |r| Ok(r.action),
    )
    .expect("complete delegated turn return recovery table");
    matched
        .into_iter()
        .next()
        .expect("catch-all rule in DELEGATED_TURN_RETURN_RECOVERY_TABLE")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegatedContractErrorMarkerRow {
    pub marker: &'static str,
}

// @table:decisions object=DelegatedTurnReturnRecovery module=stream_fold_op
pub const DELEGATED_CONTRACT_ERROR_MARKER_TABLE: &[DelegatedContractErrorMarkerRow] = &[
    DelegatedContractErrorMarkerRow { marker: "HA-ERR-INPUT-002" },
    DelegatedContractErrorMarkerRow { marker: "独立 Review 契约拒绝" },
    DelegatedContractErrorMarkerRow { marker: "缺少执行权接收方" },
];

pub fn is_delegated_contract_error(err: &str) -> bool {
    appsdk_table_engine::decide(&(DELEGATED_CONTRACT_ERROR_MARKER_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let marker = __r.marker; {
        err.contains(marker)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegatedRepairPromptKind {
    ReviewerContractSubmit,
    GenericDelegatedReturn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegatedRepairPromptRule {
    pub is_reviewer: bool,
    pub kind: DelegatedRepairPromptKind,
}

// @table:decisions object=DelegatedTurnReturnRecovery module=stream_fold_op
pub const DELEGATED_REPAIR_PROMPT_TABLE: &[DelegatedRepairPromptRule] = &[
    DelegatedRepairPromptRule {
        is_reviewer: true,
        kind: DelegatedRepairPromptKind::ReviewerContractSubmit,
    },
    DelegatedRepairPromptRule {
        is_reviewer: false,
        kind: DelegatedRepairPromptKind::GenericDelegatedReturn,
    },
];

pub fn build_delegated_repair_prompt(
    subagent_role: Option<SubagentRole>,
    next_attempt: u32,
    err: &str,
) -> String {
    let is_reviewer = subagent_role == Some(SubagentRole::Reviewer);
    let rule = appsdk_table_engine::find_rule(DELEGATED_REPAIR_PROMPT_TABLE, |r| {
        r.is_reviewer == is_reviewer
    })
    .expect("DELEGATED_REPAIR_PROMPT_TABLE must be mutually exclusive")
    .expect("DELEGATED_REPAIR_PROMPT_TABLE must cover all booleans");
    match rule.kind {
        DelegatedRepairPromptKind::ReviewerContractSubmit => format!(
            "[契约补交续推 · 第 {next_attempt}/{MAX_DELEGATED_SELF_REPAIR_ATTEMPTS} 次 · 请直接提交结论]\n上一轮已完成审查推理，但未按契约提交导致交回被拒：{err}\n请直接基于当前上下文保留的既有审查结论完成提交，禁止从头重读源码：\n- 若你在只读 AGY 模式（无内核工具）：请在回答第一行非空文本精确输出 `HA_REVIEW_VERDICT: ok` 或 `HA_REVIEW_VERDICT: rejected`，随后附上完整 Markdown 审查正文。\n- 若你可调用工具：请先调用 `review.write_report(content=\"...\")` 写独立报告，再调用 `turn.end(outcome=\"succeeded\", verdict=\"ok|rejected\", reportPath=\"...\", summary=\"...\")`。"
        ),
        DelegatedRepairPromptKind::GenericDelegatedReturn => format!(
            "[契约补交续推 · 第 {next_attempt}/{MAX_DELEGATED_SELF_REPAIR_ATTEMPTS} 次 · 请直接交回结果]\n上一轮产出尚未按执行权契约完成提交：{err}\n请直接基于已有成果完成合规收口/交回，不要重头重做。"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegated_contract_error_marker_rows_match_contract_failures() {
        assert!(is_delegated_contract_error("prefix HA-ERR-INPUT-002 suffix"));
        assert!(is_delegated_contract_error("独立 Review 契约拒绝：missing verdict"));
        assert!(is_delegated_contract_error("缺少执行权接收方"));
        assert!(!is_delegated_contract_error("provider timeout"));
    }

    #[test]
    fn explicit_delegated_review_verdict_parser_is_fail_closed() {
        assert_eq!(
            parse_explicit_delegated_review_verdict("没有声明头文件。\n结论：通过。"),
            None
        );
        assert_eq!(
            parse_explicit_delegated_review_verdict("HA_REVIEW_VERDICT: maybe\n# Report with enough length"),
            None
        );
        assert_eq!(
            parse_explicit_delegated_review_verdict("HA_REVIEW_VERDICT: ok\ntoo short"),
            None
        );
        let parsed = parse_explicit_delegated_review_verdict(
            "\n`HA_REVIEW_VERDICT: ok`\n# 独立只读审查\n所有 Gate 1/2 检查已逐行核验通过。",
        )
        .expect("valid ok header with body must parse");
        assert_eq!(parsed.0, "ok");
        assert!(parsed.1.contains("所有 Gate 1/2 检查已逐行核验通过"));

        let rejected = parse_explicit_delegated_review_verdict(
            "HA_REVIEW_VERDICT: rejected\n# 驳回\ncrates/ha-runtime/src/lib.rs:10 存在阻断缺陷。",
        )
        .expect("valid rejected header with body must parse");
        assert_eq!(rejected.0, "rejected");
    }

    #[test]
    fn delegated_turn_return_recovery_table_enforces_bounded_self_repair() {
        assert_eq!(
            evaluate_delegated_turn_return_recovery(DelegatedTurnReturnRecoveryFacts {
                is_contract_error: true,
                prior_self_repair_count: 0,
            }),
            DelegatedTurnReturnRecoveryAction::ResumeInPlaceWithRepairNudge
        );
        assert_eq!(
            evaluate_delegated_turn_return_recovery(DelegatedTurnReturnRecoveryFacts {
                is_contract_error: true,
                prior_self_repair_count: MAX_DELEGATED_SELF_REPAIR_ATTEMPTS - 1,
            }),
            DelegatedTurnReturnRecoveryAction::ResumeInPlaceWithRepairNudge
        );
        assert_eq!(
            evaluate_delegated_turn_return_recovery(DelegatedTurnReturnRecoveryFacts {
                is_contract_error: true,
                prior_self_repair_count: MAX_DELEGATED_SELF_REPAIR_ATTEMPTS,
            }),
            DelegatedTurnReturnRecoveryAction::FailExplicitly
        );
        assert_eq!(
            evaluate_delegated_turn_return_recovery(DelegatedTurnReturnRecoveryFacts {
                is_contract_error: false,
                prior_self_repair_count: 0,
            }),
            DelegatedTurnReturnRecoveryAction::FailExplicitly
        );
    }

    #[test]
    fn agy_permission_and_prompt_tables_cover_all_combinations() {
        for ro in [false, true] {
            for turbo in [false, true] {
                let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
                assert!(AGY_PERMISSION_FLAG_TABLE
                    .iter()
                    .any(|r| m(r.is_readonly_role, ro) && m(r.is_turbo, turbo)));
            }
        }
        for native in [false, true] {
            for sr in [
                None,
                Some(SubagentRole::Reviewer),
                Some(SubagentRole::Auditor),
                Some(SubagentRole::Worker),
            ] {
                for ro in [false, true] {
                    assert!(AGY_PROMPT_TEMPLATE_TABLE.iter().any(|r| {
                        r.is_native_mode.map_or(true, |v| v == native)
                            && r.subagent_role.map_or(true, |v| v == sr)
                            && r.is_readonly_role.map_or(true, |v| v == ro)
                    }));
                }
            }
        }
    }
}
