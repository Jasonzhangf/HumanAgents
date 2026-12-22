// @chip:circuit-pure
//! S11 Session 3-Zone Settlement, Subagent Milestone Visibility & Structured Live Tool Step Chips
//! (`S11_SESSION_LIVE_PROJECTION`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and declarative
//! `appsdk_table_engine::find_rule` tables for:
//! 1. `S11LiveToolStepPlan`:
//!    `ClassifyLiveToolFamily -> BuildStructuredLiveToolStep`
//!    Replaces bare `完成工具：ls -> echo -> cat -> shasum` strings with structured `LiveToolStep`
//!    records carrying action badge, human intent, target file/symbol/query/command, and file delta.
//! 2. `S11SubagentMilestonePlan`:
//!    `ResolveSubagentMilestoneState -> AssembleMilestoneSummaryAndHandoff`
//!    Projects `TaskMilestoneProjection` for every subagent (Problem -> Active -> Handoff ->
//!    Completed), ignoring mechanical `progressNote` boilerplate so real summaries surface.
//! 3. `S11SessionZoneSettlementPlan`:
//!    `ClassifySessionZoneContent -> FormatSettledZoneOutput`
//!    Unifies Static / Stable / Dynamic zone membership, parent child-outcome progress labels, and
//!    conclusion-deduplicated settled prose updates.

use crate::shared_chips::{shared_actor_role_identity, shared_task_lifecycle_flags};
use crate::status_projection_op::{resolve_task_semantic_stage, WaitingSemanticFacts};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    CallChainStallDiagnosis, DeliveryOutcome, LiveToolPhase, LiveToolStep, MilestoneKind,
    ParsedShellTool, TaskLiveStats, TaskMilestoneProjection, TaskProseUpdate,
    TaskSnapshot, TaskStage, TaskStatus, ToolCall, ToolSemantic,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, mux};
use serde_json::Value;

// ---------------------------------------------------------------------------
// 1. Live Tool Step Projection Table & Pure Circuit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolLiveFamily {
    FileRead,
    FileWrite,
    CodeSearch,
    ShellCommand,
    SwarmDispatch,
    ReviewAction,
    BrowserOrRemote,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLiveStepProjectionRow {
    pub tool_prefix: Option<&'static str>,
    pub exact_tool: Option<&'static str>,
    pub family: ToolLiveFamily,
    pub action_label: &'static str,
    pub default_intent: &'static str,
}

const fn tool_step_row(
    tool_prefix: Option<&'static str>,
    exact_tool: Option<&'static str>,
    family: ToolLiveFamily,
    action_label: &'static str,
    default_intent: &'static str,
) -> ToolLiveStepProjectionRow {
    ToolLiveStepProjectionRow {
        tool_prefix,
        exact_tool,
        family,
        action_label,
        default_intent,
    }
}

// @table:decisions object=ToolLiveStepProjection module=s11_session_live_projection
pub const TOOL_LIVE_STEP_PROJECTION_TABLE: &[ToolLiveStepProjectionRow] = &[
    tool_step_row(None, Some("read_file"), ToolLiveFamily::FileRead, "读取", "读取文件内容"),
    tool_step_row(None, Some("file.read"), ToolLiveFamily::FileRead, "读取", "读取文件内容"),
    tool_step_row(None, Some("edit_file"), ToolLiveFamily::FileWrite, "编辑", "修改代码或文档"),
    tool_step_row(None, Some("file.edit"), ToolLiveFamily::FileWrite, "编辑", "修改代码或文档"),
    tool_step_row(None, Some("apply_patch"), ToolLiveFamily::FileWrite, "编辑", "应用代码补丁"),
    tool_step_row(None, Some("write_file"), ToolLiveFamily::FileWrite, "写入", "写入目标文件"),
    tool_step_row(None, Some("file.write"), ToolLiveFamily::FileWrite, "写入", "写入目标文件"),
    tool_step_row(None, Some("list_dir"), ToolLiveFamily::CodeSearch, "浏览", "列出目录内容"),
    tool_step_row(None, Some("find_by_name"), ToolLiveFamily::CodeSearch, "查找", "按名称查找文件"),
    tool_step_row(None, Some("grep"), ToolLiveFamily::CodeSearch, "检索", "检索文本或符号"),
    tool_step_row(None, Some("rg"), ToolLiveFamily::CodeSearch, "检索", "检索文本或符号"),
    tool_step_row(None, Some("nn_code"), ToolLiveFamily::CodeSearch, "检索", "代码语义检索"),
    tool_step_row(Some("code."), None, ToolLiveFamily::CodeSearch, "检索", "代码与符号检索"),
    tool_step_row(None, Some("exec_command"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(None, Some("run_command"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(None, Some("shell"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(None, Some("bash"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(None, Some("sh"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(None, Some("zsh"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(None, Some("exec"), ToolLiveFamily::ShellCommand, "执行", "执行终端命令"),
    tool_step_row(Some("swarm."), None, ToolLiveFamily::SwarmDispatch, "协作", "调度或同步子任务"),
    tool_step_row(Some("task."), None, ToolLiveFamily::SwarmDispatch, "任务", "推进或收口任务"),
    tool_step_row(Some("ticket."), None, ToolLiveFamily::SwarmDispatch, "工单", "更新协作 Ticket"),
    tool_step_row(Some("bug."), None, ToolLiveFamily::SwarmDispatch, "档案", "登记或更新 Bug/Feature"),
    tool_step_row(Some("comm."), None, ToolLiveFamily::SwarmDispatch, "通讯", "收发成员消息"),
    tool_step_row(Some("ask."), None, ToolLiveFamily::SwarmDispatch, "请示", "向交互方发起请示"),
    tool_step_row(Some("review."), None, ToolLiveFamily::ReviewAction, "审查", "提交独立审查结论"),
    tool_step_row(Some("browser."), None, ToolLiveFamily::BrowserOrRemote, "浏览器", "执行浏览器检查"),
    tool_step_row(Some("zterm."), None, ToolLiveFamily::BrowserOrRemote, "远端", "操作远端节点"),
    tool_step_row(Some("remote."), None, ToolLiveFamily::BrowserOrRemote, "远端", "操作远端节点"),
    tool_step_row(None, None, ToolLiveFamily::Generic, "工具", "执行工具调用"),
];

pub const SHELL_NOISE_COMMANDS: &[&str] = &[
    "echo", "printf", "true", "false", "cd", "pwd", "export", "unset", "set", "source", "cat",
    "head", "tail", "wc", "sort", "uniq", "tr", "cut", "xargs", "ls", "sleep",
];

pub struct LiveToolStepPlanContext<'a> {
    pub call: &'a ToolCall,
    pub parsed_shell: Option<&'a ParsedShellTool>,
    pub semantic: Option<&'a ToolSemantic>,
    pub output: Option<&'a str>,
    pub event_ts: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveToolStepPlanRequest {
    pub phase: LiveToolPhase,
    pub duration_ms: Option<u64>,
    pub step_label_max_chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedToolStepSpec {
    pub family: ToolLiveFamily,
    pub action_label: String,
    pub default_intent: String,
    pub phase: LiveToolPhase,
    pub duration_ms: Option<u64>,
    pub step_label_max_chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveToolStepPlanOutput {
    pub step: LiveToolStep,
    pub formatted_label: String,
}

fn match_tool_step_row(raw_name: &str) -> &'static ToolLiveStepProjectionRow {
    let lower = raw_name.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(TOOL_LIVE_STEP_PROJECTION_TABLE, |r| {
        r.exact_tool.is_some_and(|ex| ex == lower)
            || (r.exact_tool.is_none()
                && r.tool_prefix.is_some_and(|pref| lower.starts_with(pref)))
    })
    .ok()
    .flatten()
    .unwrap_or_else(|| {
        appsdk_table_engine::find_rule(TOOL_LIVE_STEP_PROJECTION_TABLE, |r| {
            r.exact_tool.is_none() && r.tool_prefix.is_none()
        })
        .expect("TOOL_LIVE_STEP_PROJECTION_TABLE generic row must be unique")
        .expect("TOOL_LIVE_STEP_PROJECTION_TABLE generic row must exist")
    })
}

fn clip_clean_line(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = normalized.trim();
    let count = trimmed.chars().count();
    let sealed: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    mux::mux2_owned(
        cmp::le(count, max_chars),
        trimmed.to_string(),
        format!("{sealed}…"),
    )
}

fn shorten_path_tail(raw: &str) -> String {
    let clean = raw.trim().trim_matches('"').trim_matches('\'');
    let parts: Vec<&str> = clean.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let tail = parts
        .iter()
        .skip(parts.len().saturating_sub(2))
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    mux::mux2_owned(cmp::le(parts.len(), 2), clean.to_string(), tail)
}

fn arg_str(args: &std::collections::BTreeMap<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        let val = args.get(*key)?;
        val.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let joined: Vec<&str> = val
                    .as_array()?
                    .iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .take(3)
                    .collect();
                (!joined.is_empty()).then(|| joined.join(", "))
            })
    })
}

fn pick_primary_shell_tool(sh: &ParsedShellTool) -> String {
    let chain_hit = sh.chain.iter().find_map(|tok| {
        let base = tok
            .trim()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches('"')
            .to_ascii_lowercase();
        (!base.is_empty() && !SHELL_NOISE_COMMANDS.contains(&base.as_str()))
            .then(|| tok.trim().to_string())
    });
    let tool_lower = sh.tool.trim().to_ascii_lowercase();
    let tool_hit = (!tool_lower.is_empty() && !SHELL_NOISE_COMMANDS.contains(&tool_lower.as_str()))
        .then(|| {
            let sub = sh
                .subcommand
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            sub.map(|sub| format!("{} {}", sh.tool.trim(), sub))
                .unwrap_or_else(|| sh.tool.trim().to_string())
        });
    let display_hit = (!sh.display_name.trim().is_empty() && !sh.display_name.contains("->"))
        .then(|| sh.display_name.trim().to_string());
    chain_hit
        .or(tool_hit)
        .or(display_hit)
        .unwrap_or_else(|| "终端命令".to_string())
}

fn classify_live_tool_family(
    ctx: &LiveToolStepPlanContext<'_>,
    req: LiveToolStepPlanRequest,
) -> Result<ClassifiedToolStepSpec, String> {
    let row = match_tool_step_row(&ctx.call.name);
    Ok(ClassifiedToolStepSpec {
        family: row.family,
        action_label: row.action_label.to_string(),
        default_intent: row.default_intent.to_string(),
        phase: req.phase,
        duration_ms: req.duration_ms,
        step_label_max_chars: req.step_label_max_chars.max(24),
    })
}

fn file_read_fields(
    ctx: &LiveToolStepPlanContext<'_>,
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let path = arg_str(args, &["path", "filePath", "targetFile"]).map(|p| shorten_path_tail(&p));
    let lines = ctx
        .output
        .filter(|o| !o.is_empty() && spec.phase == LiveToolPhase::Ok)
        .map(|o| format!("{} 行", o.lines().count()));
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            path.as_deref()
                .map(|p| format!("读取 {p}"))
                .unwrap_or_else(|| spec.default_intent.clone())
        });
    (intent, path, lines)
}

fn file_write_fields(
    ctx: &LiveToolStepPlanContext<'_>,
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let fc = ctx.semantic.and_then(|s| s.file_changes.first());
    let path = fc
        .map(|f| shorten_path_tail(&f.path))
        .or_else(|| {
            arg_str(args, &["path", "filePath", "targetFile"]).map(|p| shorten_path_tail(&p))
        });
    let delta = fc.map(|f| format!("+{}/-{}", f.added, f.removed));
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            path.as_deref()
                .map(|p| format!("{} {p}", spec.action_label))
                .unwrap_or_else(|| spec.default_intent.clone())
        });
    (intent, path, delta)
}

fn code_search_fields(
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let query = arg_str(args, &["query", "symbol", "symbols", "pattern", "Query", "Pattern"]);
    let scope =
        arg_str(args, &["scope", "path", "dir", "SearchPath"]).map(|p| shorten_path_tail(&p));
    let combined = query
        .clone()
        .zip(scope.clone())
        .filter(|(q, s)| q != s)
        .map(|(q, s)| format!("{q} ({s})"));
    let target = combined.or_else(|| query.clone()).or(scope);
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| spec.default_intent.clone());
    (intent, target, None)
}

fn shell_fields(
    ctx: &LiveToolStepPlanContext<'_>,
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let badge = ctx
        .parsed_shell
        .map(pick_primary_shell_tool)
        .unwrap_or_else(|| spec.action_label.clone());
    let target = ctx
        .parsed_shell
        .and_then(|sh| {
            sh.args_preview
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| {
                    let dc = sh.display_command.trim();
                    (!dc.is_empty() && dc != badge).then(|| dc.to_string())
                })
        })
        .or_else(|| arg_str(args, &["command", "cmd", "CommandLine"]));
    let intent = explicit_intent
        .map(ToString::to_string)
        .or_else(|| {
            ctx.semantic
                .map(|s| s.title.trim())
                .filter(|s| !s.is_empty() && *s != ctx.call.name)
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| spec.default_intent.clone());
    (intent, target, None)
}

fn swarm_dispatch_fields(
    ctx: &LiveToolStepPlanContext<'_>,
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let target = arg_str(
        args,
        &["title", "taskId", "ticketId", "bugId", "to", "agentKey", "question"],
    );
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            ctx.call
                .name
                .strip_prefix("swarm.")
                .or_else(|| ctx.call.name.strip_prefix("task."))
                .map(|sub| format!("{} {sub}", spec.action_label))
                .unwrap_or_else(|| spec.default_intent.clone())
        });
    (intent, target, None)
}

fn review_action_fields(
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let verdict = arg_str(args, &["verdict"]);
    let report = arg_str(args, &["reportPath", "path"]).map(|p| shorten_path_tail(&p));
    let combined = verdict
        .clone()
        .zip(report.clone())
        .map(|(v, r)| format!("{v} · {r}"));
    let target = combined.or_else(|| verdict.clone()).or(report);
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| spec.default_intent.clone());
    (intent, target, None)
}

fn browser_or_remote_fields(
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let target = arg_str(args, &["url", "device", "selector", "goal", "command"]);
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| spec.default_intent.clone());
    (intent, target, None)
}

fn generic_tool_fields(
    spec: &ClassifiedToolStepSpec,
    args: &std::collections::BTreeMap<String, Value>,
    explicit_intent: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let target = arg_str(args, &["path", "filePath", "query", "url", "taskId", "name"]);
    let intent = explicit_intent
        .map(ToString::to_string)
        .unwrap_or_else(|| spec.default_intent.clone());
    (intent, target, None)
}

fn build_structured_live_tool_step(
    ctx: &LiveToolStepPlanContext<'_>,
    spec: ClassifiedToolStepSpec,
) -> Result<LiveToolStepPlanOutput, String> {
    let args = &ctx.call.arguments;
    let explicit_intent = arg_str(args, &["purpose", "toolSummary", "title", "summary", "reason"]);
    let explicit_ref = explicit_intent.as_deref();

    let read = file_read_fields(ctx, &spec, args, explicit_ref);
    let write = file_write_fields(ctx, &spec, args, explicit_ref);
    let search = code_search_fields(&spec, args, explicit_ref);
    let shell = shell_fields(ctx, &spec, args, explicit_ref);
    let swarm = swarm_dispatch_fields(ctx, &spec, args, explicit_ref);
    let review = review_action_fields(&spec, args, explicit_ref);
    let browser = browser_or_remote_fields(&spec, args, explicit_ref);
    let generic = generic_tool_fields(&spec, args, explicit_ref);
    let (intent, target, file_delta) = mux::mux2_owned(
        spec.family == ToolLiveFamily::FileRead,
        read,
        mux::mux2_owned(
            spec.family == ToolLiveFamily::FileWrite,
            write,
            mux::mux2_owned(
                spec.family == ToolLiveFamily::CodeSearch,
                search,
                mux::mux2_owned(
                    spec.family == ToolLiveFamily::ShellCommand,
                    shell,
                    mux::mux2_owned(
                        spec.family == ToolLiveFamily::SwarmDispatch,
                        swarm,
                        mux::mux2_owned(
                            spec.family == ToolLiveFamily::ReviewAction,
                            review,
                            mux::mux2_owned(
                                spec.family == ToolLiveFamily::BrowserOrRemote,
                                browser,
                                generic,
                            ),
                        ),
                    ),
                ),
            ),
        ),
    );
    let shell_badge = ctx
        .parsed_shell
        .map(pick_primary_shell_tool)
        .unwrap_or_else(|| spec.action_label.clone());
    let tool_badge = mux::mux2_owned(
        spec.family == ToolLiveFamily::ShellCommand,
        shell_badge,
        spec.action_label.clone(),
    );

    let clean_tool = clip_clean_line(&tool_badge, 24);
    let clean_intent = clip_clean_line(&intent, 64);
    let clean_target = target
        .map(|t| clip_clean_line(&t, 72))
        .filter(|t| !t.is_empty() && *t != clean_intent && *t != clean_tool);
    let clean_delta = file_delta.map(|d| clip_clean_line(&d, 20));

    let prefix = mux::mux2(spec.phase == LiveToolPhase::Failed, "失败：", "");
    let mut parts = vec![clean_tool.clone()];
    parts.extend((!clean_intent.is_empty() && clean_intent != clean_tool).then(|| clean_intent.clone()));
    parts.extend(clean_target.iter().cloned());
    let formatted_label = clip_clean_line(&format!("{prefix}{}", parts.join(" · ")), spec.step_label_max_chars);

    let step = LiveToolStep {
        call_id: (!ctx.call.call_id.trim().is_empty()).then(|| ctx.call.call_id.clone()),
        tool: clean_tool,
        raw_tool: ctx.call.name.clone(),
        phase: spec.phase,
        intent: clean_intent,
        target: clean_target,
        file_delta: clean_delta,
        duration_ms: spec.duration_ms,
        at: ctx.event_ts.to_string(),
    };

    Ok(LiveToolStepPlanOutput {
        step,
        formatted_label,
    })
}

#[compile_chips(typed)]
pub fn s11_live_tool_step_plan<'a>(
) -> impl CompositeChip<LiveToolStepPlanContext<'a>, LiveToolStepPlanRequest, LiveToolStepPlanOutput>
{
    StaticChain::bind_chips(
        "S11LiveToolStepPlan",
        "tool_step_request",
        "live_tool_step_output",
        [
            Chip::new(
                "ClassifyLiveToolFamily",
                "tool_step_request",
                "classified_tool_step_spec",
                Effect::Pure,
                classify_live_tool_family,
            ),
            Chip::new(
                "BuildStructuredLiveToolStep",
                "classified_tool_step_spec",
                "live_tool_step_output",
                Effect::Pure,
                build_structured_live_tool_step,
            ),
        ],
    )
}

/// Updates `TaskLiveStats.current_tool`, `recent_tools` (capped), and `last_step_label`.
pub fn advance_task_live_tool_step(
    entry: &mut TaskLiveStats,
    step: LiveToolStep,
    max_recent: usize,
    max_label_chars: usize,
    formatted_label: &str,
) {
    entry.last_step_label = mux::mux2_owned(
        !formatted_label.trim().is_empty(),
        Some(clip_clean_line(formatted_label, max_label_chars)),
        entry.last_step_label.take(),
    );
    let is_running = step.phase == LiveToolPhase::Running;
    let matches_current = entry.current_tool.as_ref().is_some_and(|cur| {
        let id_match = cur
            .call_id
            .as_ref()
            .zip(step.call_id.as_ref())
            .map(|(a, b)| a == b);
        id_match.unwrap_or(cur.raw_tool == step.raw_tool)
    });
    let terminal_current = mux::mux2_owned(matches_current, None, entry.current_tool.clone());
    entry.current_tool = mux::mux2_owned(is_running, Some(step.clone()), terminal_current);
    (!is_running).then(|| {
        let cid = step.call_id.as_deref();
        entry
            .recent_tools
            .retain(|prev| cid.map_or(true, |cid| prev.call_id.as_deref() != Some(cid)));
        entry.recent_tools.push(step);
        let cap = max_recent.max(1);
        let overflow = entry.recent_tools.len().saturating_sub(cap);
        entry.recent_tools.drain(0..overflow);
    });
}

// ---------------------------------------------------------------------------
// 2. Subagent Milestone Visibility Table & Pure Circuit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentMilestoneRuleRow {
    pub problem_bucket: Option<bool>,
    pub delivery_outcome: Option<DeliveryOutcome>,
    pub status: Option<TaskStatus>,
    pub stage: Option<TaskStage>,
    pub has_live_reviewer: Option<bool>,
    pub kind: MilestoneKind,
    pub priority: u8,
    pub headline: &'static str,
    pub handoff_to: Option<&'static str>,
}

const fn milestone_row(
    problem_bucket: Option<bool>,
    delivery_outcome: Option<DeliveryOutcome>,
    status: Option<TaskStatus>,
    stage: Option<TaskStage>,
    has_live_reviewer: Option<bool>,
    kind: MilestoneKind,
    priority: u8,
    headline: &'static str,
    handoff_to: Option<&'static str>,
) -> SubagentMilestoneRuleRow {
    SubagentMilestoneRuleRow {
        problem_bucket,
        delivery_outcome,
        status,
        stage,
        has_live_reviewer,
        kind,
        priority,
        headline,
        handoff_to,
    }
}

// @table:decisions object=SubagentMilestoneVisibility module=s11_session_live_projection
pub const SUBAGENT_MILESTONE_VISIBILITY_TABLE: &[SubagentMilestoneRuleRow] = &[
    // 1. Problem / Blocked / Failed / Stalled / Rejected (highest priority = 0)
    milestone_row(
        Some(true),
        Some(DeliveryOutcome::Rejected),
        None,
        None,
        None,
        MilestoneKind::Problem,
        0,
        "审查驳回返修",
        Some("已退回原执行方修改"),
    ),
    milestone_row(
        Some(true),
        None,
        Some(TaskStatus::Failed),
        None,
        None,
        MilestoneKind::Problem,
        0,
        "执行异常失败",
        Some("需要 Lead / 显式确认处理"),
    ),
    milestone_row(
        Some(true),
        None,
        Some(TaskStatus::Blocked),
        None,
        None,
        MilestoneKind::Problem,
        0,
        "任务受阻等待",
        Some("等待解除阻塞或上级介入"),
    ),
    milestone_row(
        Some(true),
        None,
        Some(TaskStatus::Waiting),
        None,
        None,
        MilestoneKind::Problem,
        0,
        "等待外部确认",
        Some("等待上游或人类确认"),
    ),
    milestone_row(
        Some(true),
        None,
        None,
        None,
        None,
        MilestoneKind::Problem,
        0,
        "疑似停滞或异常",
        Some("建议检查或一键唤醒"),
    ),
    // 2. Handoff / Pending Review (priority = 2)
    milestone_row(
        Some(false),
        None,
        None,
        Some(TaskStage::ReadyForReview),
        None,
        MilestoneKind::Handoff,
        2,
        "已交付待验收",
        Some("已交回 Lead / 显式验收"),
    ),
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::ReadyForReview),
        None,
        None,
        MilestoneKind::Handoff,
        2,
        "已交付待验收",
        Some("已交回 Lead / 显式验收"),
    ),
    milestone_row(
        Some(false),
        Some(DeliveryOutcome::ExecutedPendingReview),
        None,
        None,
        Some(true),
        MilestoneKind::Handoff,
        2,
        "独立审查中",
        Some("已移交独立 Reviewer"),
    ),
    milestone_row(
        Some(false),
        Some(DeliveryOutcome::ExecutedPendingReview),
        None,
        None,
        Some(false),
        MilestoneKind::Handoff,
        2,
        "已执行待审查",
        Some("等待独立 Reviewer 或 Lead 验收"),
    ),
    milestone_row(
        Some(false),
        Some(DeliveryOutcome::HandedOff),
        None,
        None,
        None,
        MilestoneKind::Handoff,
        2,
        "已交接推进",
        Some("已移交下一处理方"),
    ),
    // 3. Active Running / Queued (priority = 1)
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::Running),
        None,
        Some(true),
        MilestoneKind::Active,
        1,
        "独立审查进行中",
        Some("等待独立 Reviewer 给出结论"),
    ),
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::Running),
        None,
        Some(false),
        MilestoneKind::Active,
        1,
        "正在执行",
        None,
    ),
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::Queued),
        None,
        None,
        MilestoneKind::Active,
        1,
        "排队等待执行",
        None,
    ),
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::Created),
        None,
        None,
        MilestoneKind::Active,
        1,
        "已派发待启动",
        None,
    ),
    // 4. Completed / Closed / Stopped (priority = 3)
    milestone_row(
        Some(false),
        Some(DeliveryOutcome::VerifiedDelivered),
        None,
        None,
        None,
        MilestoneKind::Completed,
        3,
        "已验收交付",
        Some("已交回发起方并验收"),
    ),
    milestone_row(
        Some(false),
        Some(DeliveryOutcome::InvestigatedOnly),
        None,
        None,
        None,
        MilestoneKind::Completed,
        3,
        "只读调研完成",
        Some("调研结论已交回发起方"),
    ),
    milestone_row(
        Some(false),
        Some(DeliveryOutcome::PlanProposed),
        None,
        None,
        None,
        MilestoneKind::Completed,
        3,
        "方案已提交",
        Some("方案已交回发起方"),
    ),
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::Succeeded),
        None,
        None,
        MilestoneKind::Completed,
        3,
        "已完成",
        Some("结果已交回上级"),
    ),
    milestone_row(
        Some(false),
        None,
        Some(TaskStatus::Stopped),
        None,
        None,
        MilestoneKind::Completed,
        3,
        "已停止收拢",
        None,
    ),
    milestone_row(
        Some(false),
        None,
        None,
        None,
        None,
        MilestoneKind::Completed,
        3,
        "已处理",
        None,
    ),
];

pub struct SubagentMilestonePlanContext<'a> {
    pub snap: &'a TaskSnapshot,
    pub live_stats: &'a TaskLiveStats,
    pub stall_diagnosis: Option<&'a CallChainStallDiagnosis>,
    pub semantic_stage: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentMilestonePlanRequest {
    pub has_live_reviewer: bool,
    pub waiting_on_timer: bool,
    pub summary_max_chars: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMilestoneState {
    pub kind: MilestoneKind,
    pub priority: u8,
    pub headline: String,
    pub handoff_to: Option<String>,
    pub summary_max_chars: usize,
}

pub fn is_mechanical_progress_note(note: &str) -> bool {
    let t = note.trim();
    t.is_empty()
        || t.starts_with("子任务 task-")
        || t.starts_with("完成工具：")
        || t.starts_with("完成工具:")
        || t.starts_with("执行工具：")
        || t.starts_with("执行工具:")
        || t.starts_with("等待模型推理")
}

fn first_meaningful_prose_text(snap: &TaskSnapshot) -> Option<String> {
    snap.prose_updates
        .iter()
        .rev()
        .map(|u| u.text.trim())
        .find(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn resolve_subagent_milestone_state(
    ctx: &SubagentMilestonePlanContext<'_>,
    req: SubagentMilestonePlanRequest,
) -> Result<ResolvedMilestoneState, String> {
    let lifecycle_flags = shared_task_lifecycle_flags(ctx.snap.status);
    let is_problem = ctx.snap.delivery_outcome == Some(DeliveryOutcome::Rejected)
        || (lifecycle_flags.is_failed_or_cancelled && ctx.snap.status == TaskStatus::Failed)
        || lifecycle_flags.is_waiting_or_paused
        || ctx.stall_diagnosis.is_some_and(|d| d.suspected)
        || ctx.snap.pending_approval.is_some()
        || ctx.snap.error.is_some();

    let problem_row = appsdk_table_engine::find_rule(SUBAGENT_MILESTONE_VISIBILITY_TABLE, |r| {
        r.problem_bucket == Some(true)
            && r.delivery_outcome
                .is_none_or(|d| Some(d) == ctx.snap.delivery_outcome)
            && r.status.is_none_or(|s| s == ctx.snap.status)
            && !(r.delivery_outcome.is_none() && r.status.is_none())
    })
    .unwrap_or(None)
    .or_else(|| {
        appsdk_table_engine::find_rule(SUBAGENT_MILESTONE_VISIBILITY_TABLE, |r| {
            r.problem_bucket == Some(true) && r.delivery_outcome.is_none() && r.status.is_none()
        })
        .expect("problem fallback rule must be unique")
    });
    let non_problem_row = appsdk_table_engine::find_rule(SUBAGENT_MILESTONE_VISIBILITY_TABLE, |r| {
        r.problem_bucket == Some(false)
            && (r.delivery_outcome.is_some() || r.stage.is_some())
            && r.delivery_outcome
                .is_none_or(|d| Some(d) == ctx.snap.delivery_outcome)
            && r.stage.is_none_or(|st| Some(st) == ctx.snap.stage)
            && r.has_live_reviewer.is_none_or(|rev| rev == req.has_live_reviewer)
    })
    .unwrap_or(None)
    .or_else(|| {
        appsdk_table_engine::find_rule(SUBAGENT_MILESTONE_VISIBILITY_TABLE, |r| {
            r.problem_bucket == Some(false)
                && r.delivery_outcome.is_none()
                && r.stage.is_none()
                && r.status.is_some()
                && r.status == Some(ctx.snap.status)
                && r.has_live_reviewer.is_none_or(|rev| rev == req.has_live_reviewer)
        })
        .unwrap_or(None)
    })
    .or_else(|| {
        appsdk_table_engine::find_rule(SUBAGENT_MILESTONE_VISIBILITY_TABLE, |r| {
            r.problem_bucket == Some(false)
                && r.delivery_outcome.is_none()
                && r.status.is_none()
                && r.stage.is_none()
                && r.has_live_reviewer.is_none()
        })
        .expect("completed fallback rule must be unique")
    });
    let row = mux::mux2_owned(is_problem, problem_row, non_problem_row)
        .expect("SUBAGENT_MILESTONE_VISIBILITY_TABLE must resolve every task state");

    let snap_role = shared_actor_role_identity(
        ctx.snap.agent_key.as_deref().unwrap_or(""),
        ctx.snap.subagent_role,
        ctx.snap.is_design_member(),
    );
    let review_override = (snap_role.is_reviewer && row.kind == MilestoneKind::Completed)
        .then(|| "独立审查结论已交回 Lead".to_string());
    let timer_override = (req.waiting_on_timer && row.kind == MilestoneKind::Active)
        .then(|| "等待后台命令或定时器恢复".to_string());
    let handoff_to = review_override
        .or(timer_override)
        .or_else(|| row.handoff_to.map(ToString::to_string));

    let semantic_stage = ctx.semantic_stage.trim();
    let use_semantic_stage = row.headline == "正在执行" && !semantic_stage.is_empty();
    let headline = mux::mux2_owned(
        use_semantic_stage,
        semantic_stage.to_string(),
        row.headline.to_string(),
    );

    Ok(ResolvedMilestoneState {
        kind: row.kind,
        priority: row.priority,
        headline,
        handoff_to,
        summary_max_chars: req.summary_max_chars.max(80),
    })
}

fn assemble_milestone_summary_and_handoff(
    ctx: &SubagentMilestonePlanContext<'_>,
    state: ResolvedMilestoneState,
) -> Result<TaskMilestoneProjection, String> {
    let snap = ctx.snap;
    let problem_text = snap
        .pending_approval
        .as_ref()
        .map(|p| p.reason.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            snap.manager_rejection_reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            snap.error
                .as_ref()
                .map(|e| e.message.trim())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            snap.waiting_question
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            ctx.stall_diagnosis
                .filter(|d| d.suspected)
                .map(|d| d.stuck_step.trim())
                .filter(|s| !s.is_empty())
        });
    let problem_reason = mux::mux2_owned(
        state.kind == MilestoneKind::Problem,
        problem_text.map(|s| clip_clean_line(s, state.summary_max_chars)),
        None,
    );

    let ckpt_result = snap
        .checkpoint
        .as_ref()
        .and_then(|c| c.compressed.as_ref())
        .and_then(|cc| cc.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let ckpt_summary = snap
        .checkpoint
        .as_ref()
        .map(|c| c.summary.trim())
        .filter(|s| !s.is_empty());
    let non_mech_note = snap
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !is_mechanical_progress_note(s));
    let latest_prose_raw = first_meaningful_prose_text(snap);

    let chosen_raw = problem_reason
        .as_deref()
        .or(ckpt_summary)
        .or(ckpt_result)
        .or(latest_prose_raw.as_deref())
        .or(non_mech_note)
        .or_else(|| {
            ctx.live_stats
                .last_step_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(state.headline.as_str());

    let summary = clip_clean_line(chosen_raw, state.summary_max_chars);
    let latest_prose = latest_prose_raw
        .map(|p| clip_clean_line(&p, state.summary_max_chars))
        .filter(|p| !p.is_empty() && *p != summary);
    let has_full_result = ckpt_result
        .is_some_and(|r| r.chars().count() > state.summary_max_chars || r.contains("...(truncated)"));

    let updated_at = ctx
        .live_stats
        .last_activity_at
        .as_deref()
        .or(snap.checkpoint.as_ref().map(|c| c.created_at.as_str()))
        .unwrap_or(snap.updated_at.as_str())
        .to_string();

    Ok(TaskMilestoneProjection {
        kind: state.kind,
        priority: state.priority,
        headline: state.headline,
        summary,
        handoff_to: state.handoff_to,
        problem_reason,
        latest_prose,
        has_full_result,
        updated_at,
    })
}

#[compile_chips(typed)]
pub fn s11_subagent_milestone_plan<'a>(
) -> impl CompositeChip<SubagentMilestonePlanContext<'a>, SubagentMilestonePlanRequest, TaskMilestoneProjection>
{
    StaticChain::bind_chips(
        "S11SubagentMilestonePlan",
        "milestone_request",
        "milestone_projection",
        [
            Chip::new(
                "ResolveSubagentMilestoneState",
                "milestone_request",
                "resolved_milestone_state",
                Effect::Pure,
                resolve_subagent_milestone_state,
            ),
            Chip::new(
                "AssembleMilestoneSummaryAndHandoff",
                "resolved_milestone_state",
                "milestone_projection",
                Effect::Pure,
                assemble_milestone_summary_and_handoff,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. Session 3-Zone Settlement Table & Helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionZoneKind {
    Static,
    Stable,
    Dynamic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionZoneSettlementRow {
    pub event_kind: Option<&'static str>,
    pub zone: SessionZoneKind,
    pub persist_to_chat: bool,
}

// @table:decisions object=SessionZoneSettlement module=s11_session_live_projection
pub const SESSION_ZONE_SETTLEMENT_TABLE: &[SessionZoneSettlementRow] = &[
    SessionZoneSettlementRow { event_kind: Some("task.directive"), zone: SessionZoneKind::Static, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: Some("chat.user"), zone: SessionZoneKind::Stable, persist_to_chat: true },
    SessionZoneSettlementRow { event_kind: Some("model.text"), zone: SessionZoneKind::Stable, persist_to_chat: true },
    SessionZoneSettlementRow { event_kind: Some("checkpoint"), zone: SessionZoneKind::Stable, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: Some("task.conclusion"), zone: SessionZoneKind::Stable, persist_to_chat: true },
    SessionZoneSettlementRow { event_kind: Some("subagent.milestone"), zone: SessionZoneKind::Dynamic, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: Some("tool.call"), zone: SessionZoneKind::Dynamic, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: Some("tool.result"), zone: SessionZoneKind::Dynamic, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: Some("model.reasoning"), zone: SessionZoneKind::Dynamic, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: Some("task.retry"), zone: SessionZoneKind::Dynamic, persist_to_chat: false },
    SessionZoneSettlementRow { event_kind: None, zone: SessionZoneKind::Dynamic, persist_to_chat: false },
];

pub fn classify_session_zone(event_kind: &str) -> SessionZoneKind {
    let key = event_kind.trim();
    appsdk_table_engine::find_rule(SESSION_ZONE_SETTLEMENT_TABLE, |r| r.event_kind == Some(key))
        .ok()
        .flatten()
        .map(|r| r.zone)
        .unwrap_or(SessionZoneKind::Dynamic)
}

/// Formats parent task's `progressNote` when a child returns an outcome, carrying the child's
/// human-readable title and summary instead of opaque `子任务 task-xxxx 已完成`.
pub fn build_parent_child_outcome_progress_note(
    child_title: &str,
    status_label: &str,
    detail: &str,
    handoff_label: Option<&str>,
) -> String {
    let clean_title = clip_clean_line(child_title, 36);
    let clean_detail = clip_clean_line(detail, 96);
    let base = mux::mux2_owned(
        clean_title.is_empty(),
        format!("{status_label}：{clean_detail}"),
        mux::mux2_owned(
            clean_detail.is_empty() || clean_detail == "无附加摘要",
            format!("{status_label}「{clean_title}」"),
            format!("{status_label}「{clean_title}」：{clean_detail}"),
        ),
    );
    let base = handoff_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|hl| format!("{base}（{hl}）"))
        .unwrap_or(base);
    clip_clean_line(&base, 140)
}

/// Selects settled `model.text` prose updates for stable zone display without repeating the final
/// conclusion verbatim.
pub fn select_settled_prose_updates(
    prose_updates: &[TaskProseUpdate],
    conclusion_body: Option<&str>,
    max_items: usize,
) -> Vec<TaskProseUpdate> {
    let conclusion_trimmed = conclusion_body.map(str::trim).unwrap_or("");
    let filtered: Vec<TaskProseUpdate> = prose_updates
        .iter()
        .filter(|u| {
            let txt = u.text.trim();
            !txt.is_empty() && (conclusion_trimmed.is_empty() || txt != conclusion_trimmed)
        })
        .cloned()
        .collect();
    let start = filtered.len().saturating_sub(max_items);
    filtered.into_iter().skip(start).collect()
}

pub fn derive_milestone_waiting_facts(snap: &TaskSnapshot) -> WaitingSemanticFacts {
    let _ = resolve_task_semantic_stage(snap.status, snap.stage);
    WaitingSemanticFacts::default()
}

#[cfg(test)]
use ha_types::SubagentRole;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mk_snap(id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        TaskSnapshot {
            task_id: id.to_string(),
            title: "Audit projection flow".to_string(),
            directive: "Inspect liveStats".to_string(),
            goal_patches: Vec::new(),
            active_goal_patch_seq: 0,
            project_id: Some("humanagent".to_string()),
            parent_task_id: Some("root-1".to_string()),
            session_id: None,
            ticket_id: None,
            bug_ids: Vec::new(),
            canonical_dispatch_kind: None,
            delivery_outcome: None,
            delivery_version: 0,
            requires_manager_acceptance: false,
            accounted_delivery_sources: Vec::new(),
            consumed_delivery_ids: Vec::new(),
            creator_id: Some("humanagent:implicit".to_string()),
            manager_id: None,
            leader_agent_key: None,
            current_owner: Some("humanagent:implicit".to_string()),
            proxy_agent: None,
            owner_epoch: 1,
            stage,
            resume_checkpoint_id: None,
            participants: Vec::new(),
            progress_note: None,
            closed_by: None,
            closed_at: None,
            requires_creator_close: false,
            subagent_role: Some(SubagentRole::Worker),
            task_kind: None,
            task_category: ha_types::TaskCategory::Standard,
            dispatch_purpose: None,
            provider_id: None,
            model_override: None,
            provider_override_pinned: false,
            depends_on: Vec::new(),
            dependency_requirements: Default::default(),
            accepted_delivery_event_id: None,
            accepted_delivery_version: None,
            manager_rejection_reason: None,
            write_scope: Vec::new(),
            images: Vec::new(),
            agent_key: Some("humanagent:implicit".to_string()),
            workspace_cwd: None,
            status,
            output: String::new(),
            turn_count: 1,
            retry_count: 0,
            created_at: "2026-12-18T00:00:00Z".to_string(),
            updated_at: "2026-12-18T00:01:00Z".to_string(),
            checkpoint: None,
            checkpoints: Vec::new(),
            active_checkpoint_id: None,
            branch_epoch: 0,
            parent_branch_epoch: None,
            memory_scanned_at: None,
            memory_audit_source_task_ids: Vec::new(),
            error: None,
            waiting_question: None,
            executor_notice: None,
            pending_ask: None,
            pending_approval: None,
            archived: false,
            plan_steps: Vec::new(),
            review_receipts: Vec::new(),
            approved_extra_paths: Vec::new(),
            enabled_mcp_servers: Vec::new(),
            last_input_is_human_origin: false,
            last_board_seq: None,
            wake_on_board: None,
            changed_files: Vec::new(),
            latest_verification: None,
            prose_updates: Vec::new(),
        }
    }

    #[test]
    fn live_tool_step_chip_extracts_intent_and_target_and_filters_shell_noise() {
        let mut args = std::collections::BTreeMap::new();
        args.insert(
            "command".to_string(),
            json!("cd repo && ls && cargo test -p ha-operators"),
        );
        args.insert("purpose".to_string(), json!("验证投影纯芯片单测"));
        let call = ToolCall {
            call_id: "c-1".into(),
            name: "exec_command".into(),
            arguments: args,
        };
        let sh = ParsedShellTool {
            tool: "cargo".into(),
            subcommand: Some("test".into()),
            flags: vec!["-p".into()],
            args: vec!["ha-operators".into()],
            display_name: "ls -> echo -> cat -> cargo test".into(),
            args_preview: Some("-p ha-operators".into()),
            display_command: "cargo test -p ha-operators".into(),
            chain: vec!["ls".into(), "echo".into(), "cat".into(), "cargo test".into()],
        };
        let ctx = LiveToolStepPlanContext {
            call: &call,
            parsed_shell: Some(&sh),
            semantic: None,
            output: Some("ok"),
            event_ts: "2026-12-18T00:01:00Z",
        };
        let out = s11_live_tool_step_plan()
            .run(
                &ctx,
                LiveToolStepPlanRequest {
                    phase: LiveToolPhase::Ok,
                    duration_ms: Some(420),
                    step_label_max_chars: 120,
                },
            )
            .expect("live tool step chip");
        assert_eq!(out.step.tool, "cargo test");
        assert_eq!(out.step.intent, "验证投影纯芯片单测");
        assert_eq!(out.step.target.as_deref(), Some("-p ha-operators"));
        assert!(!out.formatted_label.contains("完成工具"));
        assert!(out.formatted_label.contains("验证投影纯芯片单测"));

        let mut stats = TaskLiveStats::default();
        advance_task_live_tool_step(&mut stats, out.step, 3, 120, &out.formatted_label);
        assert!(stats.current_tool.is_none());
        assert_eq!(stats.recent_tools.len(), 1);
    }

    #[test]
    fn subagent_milestone_ignores_mechanical_note_and_surfaces_summary_and_handoff() {
        let mut snap = mk_snap("w-1", TaskStatus::Succeeded, Some(TaskStage::Closed));
        snap.delivery_outcome = Some(DeliveryOutcome::VerifiedDelivered);
        snap.progress_note = Some("子任务 w-1 已完成".into());
        snap.checkpoint = Some(ha_types::CheckpointData {
            checkpoint_id: "ckpt-1".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "Audit complete".into(),
            summary: "已定位两处 UI 卡片丢失与工具意图丢弃根因".into(),
            detail: String::new(),
            compressed: None,
            recovery_state: None,
            created_at: "2026-12-18T00:01:00Z".into(),
            ..Default::default()
        });
        let stats = TaskLiveStats::default();
        let ctx = SubagentMilestonePlanContext {
            snap: &snap,
            live_stats: &stats,
            stall_diagnosis: None,
            semantic_stage: "已完成",
        };
        let milestone = s11_subagent_milestone_plan()
            .run(
                &ctx,
                SubagentMilestonePlanRequest {
                    has_live_reviewer: false,
                    waiting_on_timer: false,
                    summary_max_chars: 240,
                },
            )
            .expect("milestone chip");
        assert_eq!(milestone.kind, MilestoneKind::Completed);
        assert_eq!(milestone.headline, "已验收交付");
        assert!(milestone.summary.contains("已定位两处 UI 卡片丢失"));
        assert!(!milestone.summary.contains("子任务 w-1"));
        assert_eq!(milestone.handoff_to.as_deref(), Some("已交回发起方并验收"));
    }

    #[test]
    fn settled_prose_updates_filter_out_exact_duplicate_conclusion() {
        let updates = vec![
            TaskProseUpdate {
                seq: 2,
                ts: "2026-12-18T00:00:10Z".into(),
                text: "我先排查 liveStats 的写入点与前端过滤条件。".into(),
                turn_count: 1,
            },
            TaskProseUpdate {
                seq: 8,
                ts: "2026-12-18T00:01:00Z".into(),
                text: "全部修复已完成并验证通过。".into(),
                turn_count: 2,
            },
        ];
        let picked = select_settled_prose_updates(&updates, Some("全部修复已完成并验证通过。"), 8);
        assert_eq!(picked.len(), 1);
        assert!(picked[0].text.contains("我先排查 liveStats"));

        let note = build_parent_child_outcome_progress_note(
            "修复工具意图投影",
            "已完成",
            "已写入 currentTool 与 recentTools",
            Some("已交回 Lead"),
        );
        assert!(note.contains("修复工具意图投影"));
        assert!(!note.contains("子任务 task-"));
    }
}
