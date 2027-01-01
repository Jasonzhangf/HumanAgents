// @chip:circuit-pure
//! S8 Memory Proposal, Curation Activation & Pending Projection Planner
//! (`S8_MEMORY_APPROVAL_PLAN`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! deterministic helpers separating closed-task memory audit activation, pending memory
//! projections, independent review verdict planning, and persona/context prompt composition
//! from `crates/ha-runtime/src/memory/approval.rs`.
//!
//! Compiled `Effect::Pure` circuits:
//! 1. `S8MemoryCurationActivationPlan`:
//!    `EvaluateClosedTaskCurationTrigger -> SynthesizeMemoryAuditInboxAndTaskPlan`
//! 2. `S8PendingMemoryProjectionAndReviewPlan`:
//!    `FilterPendingHumanApprovableMemories -> ProjectPendingMemoryViews`

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use std::sync::Arc;
use crate::context_op::build_persona_and_user_reference_message;
use crate::fsm::{
    enabled_memory_approval_operations, evaluate_memory_curation_trigger,
    is_memory_approval_op_enabled, MemoryApprovalOp, MemoryCurationTriggerFacts,
    MemoryCurationVerdict,
};
use crate::memory_lifecycle_op::{
    evaluate_memory_review_verdict, is_meta_reflection_proposal,
    lookup_memory_persona_role_policy, lookup_memory_scope_spec,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    agent_key_for_project, is_global_project, reviewer_agent_for_project, ConsoleAgentRole,
    DeliveryOutcome, DispatchPurpose, DispatchPurposeKind, MemoryApprovalStatus,
    MemoryAuditTriggerMode, MemoryEntry, MemoryReviewAdvice, MemoryReviewTrigger, MemoryTargetScope,
    TaskSnapshot, TaskStage, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::{cmp, fold, mux};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Cold tunable policy parameters for memory approval, audit activation, and prompt caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryApprovalPolicyTable {
    pub audit_title_max_chars: usize,
    pub inbox_summary_max_chars: usize,
    pub core_memory_max_chars: usize,
    pub core_memory_head_bytes: usize,
    pub core_memory_toc_max_items: usize,
    pub soul_max_chars: usize,
    pub user_max_chars: usize,
    pub approved_user_preferences_head_bytes: usize,
    pub proactive_max_chars: usize,
    pub context_stream_take: usize,
}

// Policy defaults for MemoryApprovalPolicy (single constant struct; not a row table).
pub const DEFAULT_MEMORY_APPROVAL_POLICY_TABLE: MemoryApprovalPolicyTable =
    MemoryApprovalPolicyTable {
        audit_title_max_chars: 40,
        inbox_summary_max_chars: 240,
        core_memory_max_chars: 4000,
        core_memory_head_bytes: 1000,
        core_memory_toc_max_items: 40,
        soul_max_chars: 4000,
        user_max_chars: 4000,
        approved_user_preferences_head_bytes: 2000,
        proactive_max_chars: 2000,
        context_stream_take: 24,
    };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryAuditDispatchDecision {
    Skip,
    SchedulePerTaskBackground,
    ScheduleDailyProjectWide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryAuditTriggerModeRow {
    pub mode: MemoryAuditTriggerMode,
    pub is_daily_tick: bool,
    pub decision: MemoryAuditDispatchDecision,
}

// @table:decisions object=MemoryAuditTriggerModePolicy module=s8_memory_approval_plan
pub const MEMORY_AUDIT_TRIGGER_MODE_TABLE: &[MemoryAuditTriggerModeRow] = &[
    MemoryAuditTriggerModeRow {
        mode: MemoryAuditTriggerMode::Daily,
        is_daily_tick: false,
        decision: MemoryAuditDispatchDecision::Skip,
    },
    MemoryAuditTriggerModeRow {
        mode: MemoryAuditTriggerMode::Daily,
        is_daily_tick: true,
        decision: MemoryAuditDispatchDecision::ScheduleDailyProjectWide,
    },
    MemoryAuditTriggerModeRow {
        mode: MemoryAuditTriggerMode::PerTask,
        is_daily_tick: false,
        decision: MemoryAuditDispatchDecision::SchedulePerTaskBackground,
    },
    MemoryAuditTriggerModeRow {
        mode: MemoryAuditTriggerMode::PerTask,
        is_daily_tick: true,
        decision: MemoryAuditDispatchDecision::Skip,
    },
];

pub fn evaluate_memory_audit_trigger_mode(
    mode: MemoryAuditTriggerMode,
    is_daily_tick: bool,
) -> Result<MemoryAuditDispatchDecision, String> {
    let row = appsdk_table_engine::find_rule(MEMORY_AUDIT_TRIGGER_MODE_TABLE, |r| {
        r.mode == mode && r.is_daily_tick == is_daily_tick
    })
    .map_err(|code| format!("MEMORY_AUDIT_TRIGGER_MODE_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!("MEMORY_AUDIT_TRIGGER_MODE_TABLE missing rule for ({mode:?}, is_daily_tick={is_daily_tick})")
    })?;
    Ok(row.decision)
}

/// Single canonical global memory agent key so all project & midnight memory audits drain serially.
pub fn canonical_memory_audit_agent_key() -> String {
    agent_key_for_project(DEFAULT_GLOBAL_PROJECT_ID, ConsoleAgentRole::Memory)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryAuditProjectChangeDecision {
    SkipNoChanges,
    RunAudit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryAuditProjectChangeRow {
    pub git_has_changes: bool,
    pub has_unscanned_closed_standard_tasks: bool,
    pub decision: MemoryAuditProjectChangeDecision,
}

// @table:decisions object=MemoryAuditProjectChangePolicy module=s8_memory_approval_plan
pub const MEMORY_AUDIT_PROJECT_CHANGE_TABLE: &[MemoryAuditProjectChangeRow] = &[
    MemoryAuditProjectChangeRow {
        git_has_changes: false,
        has_unscanned_closed_standard_tasks: false,
        decision: MemoryAuditProjectChangeDecision::SkipNoChanges,
    },
    MemoryAuditProjectChangeRow {
        git_has_changes: true,
        has_unscanned_closed_standard_tasks: false,
        decision: MemoryAuditProjectChangeDecision::RunAudit,
    },
    MemoryAuditProjectChangeRow {
        git_has_changes: false,
        has_unscanned_closed_standard_tasks: true,
        decision: MemoryAuditProjectChangeDecision::RunAudit,
    },
    MemoryAuditProjectChangeRow {
        git_has_changes: true,
        has_unscanned_closed_standard_tasks: true,
        decision: MemoryAuditProjectChangeDecision::RunAudit,
    },
];

pub fn evaluate_memory_audit_project_change_gate(
    git_has_changes: bool,
    has_unscanned_closed_standard_tasks: bool,
) -> Result<MemoryAuditProjectChangeDecision, String> {
    let row = appsdk_table_engine::find_rule(MEMORY_AUDIT_PROJECT_CHANGE_TABLE, |r| {
        r.git_has_changes == git_has_changes
            && r.has_unscanned_closed_standard_tasks == has_unscanned_closed_standard_tasks
    })
    .map_err(|code| format!("MEMORY_AUDIT_PROJECT_CHANGE_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "MEMORY_AUDIT_PROJECT_CHANGE_TABLE missing rule for (git_has_changes={git_has_changes}, unscanned={has_unscanned_closed_standard_tasks})"
        )
    })?;
    Ok(row.decision)
}

#[derive(Debug, Clone)]
pub struct DailyProjectMemoryAuditPlan {
    pub marker: String,
    pub task_title: String,
    pub directive: String,
    pub project_id: String,
    pub memory_agent_key: String,
    pub dispatch_purpose: DispatchPurpose,
    pub workspace_cwd: Option<String>,
}

pub fn build_daily_project_memory_audit_plan_pure(
    project_id: &str,
    project_name: &str,
    day_key: &str,
    recent_closed_summaries: &[String],
    workspace_cwd: Option<&str>,
    git_diff_summary: Option<&str>,
    recent_user_signals: &[String],
) -> DailyProjectMemoryAuditPlan {
    let marker = format!("[每日记忆审计:{day_key}]");
    let task_title = format!("{marker} {project_name} 全项目记忆与流程审计");
    let memory_agent_key = canonical_memory_audit_agent_key();
    let closed_block = mux::mux2_owned(
        recent_closed_summaries.is_empty(),
        "（暂无待审计的新结案顶层标准任务。）".to_string(),
        recent_closed_summaries.join("\n"),
    );
    let git_diff_block = git_diff_summary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n代码仓库自上次记忆审计以来的 git diff 摘要：\n{s}"))
        .unwrap_or_default();
    let user_signal_block = mux::mux2_owned(
        recent_user_signals.is_empty(),
        String::new(),
        format!(
            "\n\n[近期用户会话与纠偏信号（观察用户关注点、不关注点与高频纠偏）]\n{}",
            recent_user_signals.join("\n")
        ),
    );
    let scope_note = mux::mux2(
        is_global_project(project_id),
        "全局记忆（`global_memory`）、用户偏好（`user_preference`）与全局总控协作规范",
        "本项目记忆（`project_memory`）、用户偏好（`user_preference`）与跨项目通用规则",
    );
    let directive = format!(
        "[每日定时触发 · 全项目记忆审计（{day_key}）]\n目标项目：{project_name}（{project_id}）\n审计周期内待扫描的已结案任务摘要：\n{closed_block}{git_diff_block}{user_signal_block}\n\n请作为独立只读的记忆审计 Agent（{memory_agent_key}），严格遵循 `memory-curation` Skill 在后台完成每日全项目审计：\n1. 先结合上述 `git diff` 变化、近期用户会话与纠偏信号及已结案任务，核查{scope_note}是否存在新增、冲突或过时规则，仅当发现长期可复用的缺失规律或用户纠偏时，调用 `memory.propose_approval` 提交 CEO 代审（通过即默认自动入库，用户事后可剔除或修改）；\n2. 严禁提交单次任务流水账、状态核对、宿主机资源遥测或探测本机 daemon HTTP 接口；无真实增量则直接结束；\n3. 审计完成后调用 `turn.end` 输出简洁结论（说明是否发现漂移或提交了高价值记忆项）。"
    );
    DailyProjectMemoryAuditPlan {
        marker,
        task_title,
        directive,
        project_id: project_id.to_string(),
        memory_agent_key,
        dispatch_purpose: DispatchPurpose {
            kind: DispatchPurposeKind::MemoryAudit,
            source_task_id: None,
            target_id: Some(format!("daily:{project_id}:{day_key}")),
            scope_ids: vec![project_id.to_string()],
            memory_review_trigger: None,
            reconcile_scope: None,
        },
        workspace_cwd: workspace_cwd.map(ToString::to_string),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCorrectionMemoryAnalysisPlan {
    pub task_title: String,
    pub directive: String,
    pub project_id: String,
    pub memory_agent_key: String,
    pub dispatch_purpose: DispatchPurpose,
    pub workspace_cwd: Option<String>,
}

/// Pure event-driven planner waking `global:memory` immediately when a user-facing response
/// sets `needsUserCorrection=true` (1) upon user anger, dissatisfaction, correction, or praise.
pub struct UserCorrectionMemoryAnalysisInput<'a> {
    pub source_task_id: &'a str,
    pub project_id: &'a str,
    pub project_name: &'a str,
    pub triggering_agent: &'a str,
    pub trigger_tool: &'a str,
    pub task_directive_excerpt: &'a str,
    pub recent_user_signals: &'a [String],
    pub agent_reply_excerpt: Option<&'a str>,
    pub workspace_cwd: Option<&'a str>,
    pub trigger_nonce: &'a str,
}

pub fn build_user_correction_memory_analysis_plan_pure(
    input: UserCorrectionMemoryAnalysisInput<'_>,
) -> UserCorrectionMemoryAnalysisPlan {
    let UserCorrectionMemoryAnalysisInput {
        source_task_id,
        project_id,
        project_name,
        triggering_agent,
        trigger_tool,
        task_directive_excerpt,
        recent_user_signals,
        agent_reply_excerpt,
        workspace_cwd,
        trigger_nonce,
    } = input;
    let memory_agent_key = canonical_memory_audit_agent_key();
    let short_tid: String = source_task_id.chars().take(12).collect();
    let task_title = format!("[用户情绪与纠偏即时复盘] {project_name} ({short_tid})");
    let user_signal_block = mux::mux2_owned(
        recent_user_signals.is_empty(),
        "（未检索到近期用户聊天摘录，请结合来源任务指令与反馈内容核查。）".to_string(),
        recent_user_signals.join("\n"),
    );
    let reply_block = agent_reply_excerpt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("\n\n触发时的反馈摘要（{trigger_tool}）：\n{s}"))
        .unwrap_or_default();
    let directive_block = mux::mux2_owned(
        task_directive_excerpt.trim().is_empty(),
        "（无原始任务指令摘录）".to_string(),
        task_directive_excerpt.trim().to_string(),
    );
    let directive = format!(
        "[事件触发 · 用户情绪与纠偏即时复盘（needsUserCorrection=1）]\n来源任务：{source_task_id}\n目标项目：{project_name}（{project_id}）\n触发节点：{triggering_agent} via `{trigger_tool}`\n\n近期用户消息与情绪信号：\n{user_signal_block}\n\n来源任务指令摘录：\n{directive_block}{reply_block}\n\n请作为独立只读的记忆审计 Agent（{memory_agent_key}），严格遵循 `memory-curation` Skill 回答以下 5 个问题并采取最小必要动作：\n1. 为什么用户现在这次表达了这个情绪（愤怒 / 不满 / 纠偏 / 赞赏）？\n2. 这次交互里有什么值得学习或巩固的做法？\n3. 当前规则、流程或执行方式有什么需要修改的？\n4. 这些结论是否需要沉淀记下来（区分长期可复用规律 vs 一次性事件；若无长期价值直接 `turn.end`）？\n5. 如果要记下来，应该记在哪里（全局 `global_memory`、用户偏好 `user_preference`、项目记忆 `project_memory` 走 `memory.propose_approval` 经 CEO 代审默认入库；若属于极高优先级常驻精简规则需写入 `~/.humanagent/memory/memory.md` / `USER.md` 或项目 `<workspace>/AGENTS.md`，同步经 `comm.send(..., wake=false)` 向 `<projectId>:explicit` 或 `global:ceo` 附证据提出更新建议）？\n\n完成后调用 `turn.end` 输出简洁结论（说明原因归因、学习点、改进建议、是否入库及落盘位置）。"
    );
    UserCorrectionMemoryAnalysisPlan {
        task_title,
        directive,
        project_id: project_id.to_string(),
        memory_agent_key,
        dispatch_purpose: DispatchPurpose {
            kind: DispatchPurposeKind::MemoryAudit,
            source_task_id: Some(source_task_id.to_string()),
            target_id: Some(format!("user_correction:{source_task_id}:{trigger_nonce}")),
            scope_ids: vec![project_id.to_string()],
            memory_review_trigger: None,
            reconcile_scope: None,
        },
        workspace_cwd: workspace_cwd.map(ToString::to_string),
    }
}

// ---------------------------------------------------------------------------
// 1. Pure Proposal, Friction Fold, Two-Tier Doc, Persona & Review Helpers
// ---------------------------------------------------------------------------

/// Pure constructor for a proposed `MemoryEntry` ready for `memory.pending` persistence.
pub fn build_memory_proposal_entry_pure(
    (entry_id, effective_scope, effective_project_id): (String, MemoryTargetScope, String),
    (task_id, task_creator_id): (Option<&str>, Option<&str>),
    (title, content): (&str, &str),
    target_file_display: String,
    created_at_rfc3339: String,
) -> MemoryEntry {
    let is_meta_reflection = is_meta_reflection_proposal(task_creator_id, false, title);
    MemoryEntry {
        id: entry_id,
        scope: effective_scope,
        project_id: Some(effective_project_id),
        task_id: task_id.map(ToString::to_string),
        checkpoint_id: None,
        title: title.to_string(),
        content: content.trim().to_string(),
        target_file: target_file_display,
        status: MemoryApprovalStatus::Pending,
        approved: false,
        created_at: created_at_rfc3339,
        review_advice: None,
        is_meta_reflection,
    }
}

/// Pure character-capped Markdown clipper appending `\n...(truncated)` when truncated.
pub fn clip_markdown_chars_pure(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| {
        let clipped: String = trimmed.chars().take(max_chars).collect();
        mux::mux2_owned(
            cmp::gt(trimmed.chars().count(), max_chars),
            format!("{clipped}\n...(truncated)"),
            clipped,
        )
    })
}

/// Pure two-tier progressive Markdown renderer with UTF-8 char-boundary head + 1-based TOC index.
pub fn format_two_tier_memory_doc_pure(
    raw: &str,
    path_str: &str,
    label: &str,
    head_byte_limit: usize,
    toc_max_items: usize,
) -> Option<String> {
    let trimmed = raw.trim();
    let short_doc = format!("# {label}\n来源：`{path_str}`\n\n{trimmed}");
    let mut split_at = head_byte_limit.min(trimmed.len());
    split_at = (0..=split_at)
        .rev()
        .find(|&i| trimmed.is_char_boundary(i))
        .unwrap_or(0);
    let head = trimmed[..split_at].trim_end();
    let rest = &trimmed[split_at..];
    let head_lines = head.lines().count();
    let all_toc: Vec<String> = rest
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let ltrim = line.trim();
            let is_entry = ltrim.starts_with('#')
                || ltrim.starts_with("- [已审批]")
                || ltrim.starts_with("* [已审批]")
                || (ltrim.contains("](")
                    && (ltrim.starts_with('-') || ltrim.starts_with('*')));
            is_entry.then(|| {
                let clipped: String = ltrim.chars().take(140).collect();
                format!("- L{}: {clipped}", head_lines + idx + 1)
            })
        })
        .collect();
    let keep = toc_max_items.max(1);
    let mut toc: Vec<String> = all_toc.iter().take(keep).cloned().collect();
    (!all_toc.is_empty() && all_toc.len() >= keep)
        .then(|| toc.push("- ... (更多目录项请通过 read_file 展开)".to_string()));
    let toc_block = (!toc.is_empty())
        .then(|| format!("\n\n## 目录索引（按需使用 read_file 逐级展开）\n{}", toc.join("\n")))
        .unwrap_or_default();
    let long_doc = format!(
        "# {label}\n来源：`{path_str}`（首 {split_at} 字节核心摘要 + 目录索引，全文 {} 字节）\n\n{head}{toc_block}",
        trimmed.len()
    );
    (!trimmed.is_empty()).then(|| {
        mux::mux2_owned(cmp::le(trimmed.len(), head_byte_limit), short_doc, long_doc)
    })
}

const APPROVED_MEMORY_BULLET_PREFIXES: &[&str] = &["- [已审批]", "* [已审批]"];

const MEMORY_TEMPLATE_SUBHEADING_NOISE: &[&str] = &[
    "### 适用场景",
    "### 核心方法或抽象规则",
    "### 价值与边界",
];

fn extract_approved_memory_title_pure(line_trimmed: &str) -> Option<String> {
    let matched_prefix = APPROVED_MEMORY_BULLET_PREFIXES
        .iter()
        .copied()
        .find(|prefix| line_trimmed.starts_with(prefix))?;
    let body = line_trimmed
        .strip_prefix(matched_prefix)
        .unwrap_or(line_trimmed)
        .trim();
    let before_colon = body
        .split_once(':')
        .or_else(|| body.split_once('：'))
        .map(|(head, _)| head.trim())
        .unwrap_or(body);
    let clean = mux::mux2(before_colon.is_empty(), body, before_colon);
    let clipped: String = clean.chars().take(80).collect();
    (!clipped.is_empty()).then_some(clipped)
}

fn is_template_subheading_noise_pure(line_trimmed: &str) -> bool {
    MEMORY_TEMPLATE_SUBHEADING_NOISE
        .iter()
        .any(|noise| line_trimmed.starts_with(noise))
}

/// Pure Skills-style progressive index-only Markdown catalog renderer.
/// Always emits ONLY path metadata, 1-based line numbers, and entry titles (ZERO body prose),
/// regardless of document size.
pub fn format_memory_index_catalog_pure(
    raw: &str,
    path_str: &str,
    label: &str,
    toc_max_items: usize,
) -> Option<String> {
    let trimmed = raw.trim();
    let approved_toc: Vec<String> = trimmed
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            extract_approved_memory_title_pure(line.trim())
                .map(|title| format!("- L{}: {title}", idx + 1))
        })
        .collect();
    let heading_toc: Vec<String> = trimmed
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let ltrim = line.trim();
            let is_heading = ltrim.starts_with('#') && !is_template_subheading_noise_pure(ltrim);
            let is_link = ltrim.contains("](") && (ltrim.starts_with('-') || ltrim.starts_with('*'));
            (is_heading || is_link).then(|| {
                let clipped: String = ltrim.chars().take(140).collect();
                format!("- L{}: {clipped}", idx + 1)
            })
        })
        .collect();
    let first_line_fallback: Vec<String> = trimmed
        .lines()
        .enumerate()
        .find(|(_, line)| {
            let ltrim = line.trim();
            !ltrim.is_empty() && !ltrim.starts_with("<!--")
        })
        .map(|(idx, line)| {
            let clipped: String = line.trim().chars().take(80).collect();
            format!("- L{}: {clipped}", idx + 1)
        })
        .into_iter()
        .collect();
    let active_toc = mux::mux2_owned(
        !approved_toc.is_empty(),
        approved_toc,
        mux::mux2_owned(!heading_toc.is_empty(), heading_toc, first_line_fallback),
    );
    let total = active_toc.len();
    let keep = toc_max_items.max(1);
    let mut lines: Vec<String> = active_toc.into_iter().rev().take(keep).collect();
    cmp::gt(total, keep)
        .then(|| lines.push("- ... (更多历史条目请通过 read_file 展开)".to_string()));
    (!trimmed.is_empty() && !lines.is_empty()).then(|| {
        format!(
            "# {label}（按需加载目录索引）\n来源：`{path_str}`（全文 {} 字节，共 {total} 条索引项；正文不预加载，按需使用 `read_file` 按路径与行号展开）\n\n{}",
            trimmed.len(),
            lines.join("\n")
        )
    })
}

/// Pure persona + user reference prompt composer driven by `MEMORY_PERSONA_ROLE_POLICY_TABLE`.
/// - `SOUL.md` and `proactive-preferences.md` are strictly frontstage-only (`Ceo` / `Explicit`).
/// - Slim `USER.md` loads directly with its fixed path header across ALL roles.
/// - Extended `user-preferences.md` loads strictly as a Skills-style index catalog (zero body prose).
pub fn compose_explicit_persona_and_user_prompt_pure(
    policy: &MemoryApprovalPolicyTable,
    role: ConsoleAgentRole,
    raw_soul: Option<&str>,
    raw_user: Option<&str>,
    user_md_path: &str,
    raw_proactive: Option<&str>,
    raw_approved_preferences: Option<&str>,
    approved_preferences_path: &str,
) -> Option<String> {
    let include_frontstage = lookup_memory_persona_role_policy(role).inject_soul_and_user_persona;
    let soul = include_frontstage
        .then_some(raw_soul)
        .flatten()
        .and_then(|s| clip_markdown_chars_pure(s, policy.soul_max_chars));
    let user_md = raw_user
        .and_then(|s| clip_markdown_chars_pure(s, policy.user_max_chars))
        .map(|body| {
            format!(
                "# 用户常驻习惯与审批红线 (USER.md)\n路径：`{user_md_path}`（固定常驻文件，仅存最高优先级规则；可用 `user.habits_save(target=\"user\", ...)` 更新）\n\n{body}"
            )
        });
    let approved_prefs = raw_approved_preferences.and_then(|s| {
        format_memory_index_catalog_pure(
            s,
            approved_preferences_path,
            "已入库用户偏好 (user-preferences.md)",
            policy.core_memory_toc_max_items,
        )
    });
    let proactive = include_frontstage
        .then_some(raw_proactive)
        .flatten()
        .and_then(|s| clip_markdown_chars_pure(s, policy.proactive_max_chars))
        .map(|p| format!("## Proactive & Notification Preferences\n{p}"));
    let parts: Vec<String> = [user_md, approved_prefs, proactive]
        .into_iter()
        .flatten()
        .collect();
    let combined_user = (!parts.is_empty()).then(|| parts.join("\n\n"));
    build_persona_and_user_reference_message(soul.as_deref(), combined_user.as_deref())
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisePendingMemoryPlan {
    pub memory_id: String,
    pub project_id: String,
    pub memory_agent_key: String,
    pub task_title: String,
    pub directive: String,
}

/// Pure planner for `revise_pending_memory` validating non-empty feedback and synthesizing the
/// Memory Agent revision directive.
pub fn plan_revise_pending_memory_pure(
    id: &str,
    comment: &str,
    pending_entries: &[Value],
) -> Result<Option<RevisePendingMemoryPlan>, String> {
    let trimmed = comment.trim();
    (!trimmed.is_empty())
        .then(|| {
            let Some(entry) = pending_entries
                .iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(id))
            else {
                return Ok(None);
            };
            let pid = entry
                .get("projectId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
                .to_string();
            let mem_agent = canonical_memory_audit_agent_key();
            let scope_str = entry
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("project_memory");
            let orig_title = entry
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("未命名记忆提案");
            let orig_content = entry.get("content").and_then(Value::as_str).unwrap_or("");
            let directive = format!(
                "[记忆修订 · 按用户意见重新整理]\n用户对原待审批记忆提案给出了修改意见，请你按意见重新提炼并再次调用 `memory.propose_approval(scope=\"{scope_str}\", projectId=\"{pid}\", title=\"...\", content=\"...\")` 提交新版提案，完成后立即 `turn.end`。\n\n【原标题】{orig_title}\n【原内容】\n{orig_content}\n\n【用户修改意见】\n{trimmed}\n\n要求：\n1. 严格遵循用户修改意见；\n2. 只保留项目级抽象、有价值的方法或高价值规则，去除日常流水账；\n3. 使用清晰易读的 Markdown 结构（如 `### 适用场景`、`### 核心方法或抽象规则`、`### 价值与边界`）。"
            );
            Ok(Some(RevisePendingMemoryPlan {
                memory_id: id.to_string(),
                project_id: pid,
                memory_agent_key: mem_agent,
                task_title: format!("[记忆修订] {orig_title}"),
                directive,
            }))
        })
        .unwrap_or_else(|| Err("修改意见不能为空".into()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndependentMemoryReviewPlan {
    pub memory_id: String,
    pub project_id: String,
    pub reviewer_key: String,
    pub task_title: String,
    pub directive: String,
    pub dispatch_purpose: DispatchPurpose,
    pub initial_reason: String,
}

/// Pure planner for `request_memory_independent_review`.
pub fn plan_memory_independent_review_pure(
    id: &str,
    auto_reject: bool,
    active_memories: &[MemoryEntry],
) -> Option<IndependentMemoryReviewPlan> {
    let entry = active_memories.iter().find(|m| {
        m.id == id
            && !m.approved
            && is_memory_approval_op_enabled(m.status, MemoryApprovalOp::HumanApprove)
    })?;
    let pid = entry
        .project_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
        .to_string();
    let reviewer_key = reviewer_agent_for_project(&pid);
    let scope_label = lookup_memory_scope_spec(entry.scope.clone()).audit_label;
    let mode_header = mux::mux2(
        auto_reject,
        "[记忆提案 CEO 代审 · 默认审计通过即自动入库]",
        "[记忆提案独立审计 · 只读 Reviewer]",
    );
    let mode_note = mux::mux2(
        auto_reject,
        "本轮为 CEO 代审模式：`VERDICT: APPROVE` 将直接默认自动入库落盘（用户事后可在已入库记忆中随时剔除或修改）；`VERDICT: REJECT` 将自动拒绝；未给出可识别 `VERDICT` 或审核任务失败时不会自动入库/拒绝，将默认转 CEO 手动审计并保持待审批。",
        "请严格按四项标准执行只读核查：",
    );
    let directive = format!(
        "{mode_header}\n            {mode_note}\n            你是独立的只读 Reviewer，请核查下面这条待审批记忆提案（与项目显式 Agent / 隐式编排无关，严禁改代码或操作任何工单）：\n            - 提案 ID：{id}\n            - 目标项目：{pid}\n            - 归属：{scope_label}\n            - 标题：{}\n            - 内容：\n{}\n\n            请严格按四项标准执行只读核查：\n            1. 价值与高级抽象判定：必须属于可长期复用的高级抽象、架构不变量、边界规则、方法论或高价值防复发原则；凡是单次任务流水账、执行过程播报、票号/PR/commit/状态计数流水、或与现有记忆重复的冗余条目，一律判 REJECT；\n            2. 事实正确性核验：对照当前代码库与既有记忆，核对文件路径、符号、架构约束或规则是否真实存在且未过时，严禁虚构或过期结论入库；\n            3. 归属边界核验：特定项目实现细节不得混入全局记忆（global_memory），用户习惯偏好须归入 user_preference；\n            4. 严禁修改任何文件，严禁调用 ask.user / permission.request；核查完成后立即调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`。\n            5. `summary` 第一行必须严格以以下三者之一开头：\n               - `VERDICT: APPROVE`（高价值、高级抽象、事实正确、归属准确，CEO 代审模式下直接自动入库）\n               - `VERDICT: REVISE`（核心有价值但抽象度不够、表述夹杂流水或归属需修正，建议打回记忆 Agent 重整，并给出明确改写方向）\n               - `VERDICT: REJECT`（纯过程流水账、过时/虚构/重复、完全无长期价值，建议直接拒绝）\n               随后换行给出 2–4 句简洁、带真实代码/记忆证据的审计理由与修改建议。若无法给出明确结论，请保留 `VERDICT: REVISE` 或直接失败；系统不会把无法识别的结论当作通过。",
        entry.title, entry.content
    );
    let auto_suffix = mux::mux2(auto_reject, "（CEO 代审：通过即默认自动入库）", "");
    let initial_reason = format!("已并发派发独立 Reviewer 核查{auto_suffix}...");
    Some(IndependentMemoryReviewPlan {
        memory_id: id.to_string(),
        project_id: pid,
        reviewer_key,
        task_title: format!("[记忆独立审计] {}", entry.title),
        directive,
        dispatch_purpose: DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReview,
            source_task_id: None,
            target_id: Some(id.to_string()),
            scope_ids: Vec::new(),
            memory_review_trigger: Some(mux::mux2(
                auto_reject,
                MemoryReviewTrigger::Auto,
                MemoryReviewTrigger::Manual,
            )),
            reconcile_scope: None,
        },
        initial_reason,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedMemoryReviewPlan {
    pub memory_id: String,
    pub should_auto_reject: bool,
    pub should_auto_approve: bool,
    pub advice_status: &'static str,
    pub verdict_code: &'static str,
    pub reason: String,
    pub close_journal_data: BTreeMap<String, Value>,
}

/// Resolves `(memory_id, auto_reject)` for a `MemoryReview` dispatch purpose.
///
/// New dispatches carry `memory_review_trigger` and a colon-free `target_id`. Legacy journal
/// entries (written before the typed field existed) encoded the trigger as a `<id>:auto|manual`
/// suffix, so a missing typed field falls back to one explicit legacy parse. This is the single
/// compatibility point for that shape; nothing else may re-derive it.
fn resolve_memory_review_target(d: &DispatchPurpose) -> Option<(String, bool)> {
    let raw = d.target_id.as_deref().map(str::trim)?;
    let typed = d
        .memory_review_trigger
        .map(|t| (raw, t == MemoryReviewTrigger::Auto));
    let parsed = raw
        .split_once(':')
        .map(|(mem_id, trigger)| (mem_id.trim(), trigger.trim() == "auto"));
    let (mem_id, auto_reject) = typed.or(parsed)?;
    (!mem_id.is_empty()).then(|| (mem_id.to_string(), auto_reject))
}

/// Pure callback planner for `complete_memory_independent_review` driven by
/// `MEMORY_REVIEW_VERDICT_DECISION_TABLE`.
pub fn plan_complete_memory_independent_review_pure(
    snap: &TaskSnapshot,
    outcome: &str,
    summary_note: &str,
) -> Option<CompletedMemoryReviewPlan> {
    let (mem_id, auto_reject) = resolve_memory_review_target(
        snap.dispatch_purpose
            .as_ref()
            .filter(|d| d.kind == DispatchPurposeKind::MemoryReview)?,
    )?;
    Some({
        let (rule, reason) = evaluate_memory_review_verdict(outcome, summary_note, auto_reject);
        let mut close_journal_data = BTreeMap::new();
        close_journal_data.insert("outcome".into(), Value::String(outcome.to_string()));
        close_journal_data.insert(
            "summary".into(),
            Value::String(summary_note.trim().to_string()),
        );
        close_journal_data.insert(
            "closedBy".into(),
            Value::String("framework-memory-reviewer".into()),
        );
        CompletedMemoryReviewPlan {
            memory_id: mem_id,
            should_auto_reject: rule.should_auto_reject,
            should_auto_approve: rule.should_auto_approve,
            advice_status: rule.advice_status,
            verdict_code: rule.verdict_code,
            reason,
            close_journal_data,
        }
    })
}

/// Finalizes `MemoryReviewAdvice` once the optional `resolve_pending_memory(mem_id, false)` side effect completes.
pub fn build_completed_memory_review_advice_pure(
    plan: &CompletedMemoryReviewPlan,
    auto_rejected: bool,
    reviewer_task_id: &str,
    updated_at_rfc3339: String,
) -> MemoryReviewAdvice {
    MemoryReviewAdvice {
        status: plan.advice_status.to_string(),
        verdict: plan.verdict_code.to_string(),
        reason: plan.reason.clone(),
        auto_rejected,
        reviewer_task_id: Some(reviewer_task_id.to_string()),
        updated_at: updated_at_rfc3339,
    }
}

// ---------------------------------------------------------------------------
// 2. Circuit 1: S8MemoryCurationActivationPlan
//    EvaluateClosedTaskCurationTrigger -> SynthesizeMemoryAuditInboxAndTaskPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S8MemoryCurationActivationPlan` (`1B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryCurationActivationRequest {
    pub memory_agent_busy: bool,
}

/// Pre-collected zero-IO context for `S8MemoryCurationActivationPlan`.
pub struct MemoryCurationActivationContext<'a> {
    pub policy: &'a MemoryApprovalPolicyTable,
    pub closed: &'a TaskSnapshot,
    pub outcome: &'a str,
    pub existing_tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub resolved_cwd: Option<&'a str>,
    pub user_signals: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvaluatedCurationTrigger {
    Skip,
    Triggered {
        memory_agent_busy: bool,
        marker: String,
        project_id: String,
        memory_agent_key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAuditInboxPlan {
    pub target_agent_key: String,
    pub project_id: String,
    pub title: String,
    pub summary: String,
    pub dedupe_key: String,
    pub ref_task_id: String,
    pub ref_ticket_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCurationActivationPlan {
    Skip,
    EnqueueOnly {
        inbox: MemoryAuditInboxPlan,
    },
    EnqueueAndCreateTask {
        inbox: MemoryAuditInboxPlan,
        task_title: String,
        directive: String,
        project_id: String,
        memory_agent_key: String,
        dispatch_purpose: DispatchPurpose,
        workspace_cwd: Option<String>,
    },
}

fn evaluate_closed_task_curation_trigger(
    ctx: &MemoryCurationActivationContext<'_>,
    req: MemoryCurationActivationRequest,
) -> Result<EvaluatedCurationTrigger, String> {
    let closed = ctx.closed;
    let has_substantive_delivery = closed
        .checkpoint
        .as_ref()
        .is_some_and(|c| !c.summary.trim().is_empty())
        || !closed.output.trim().is_empty();
    let verdict = evaluate_memory_curation_trigger(MemoryCurationTriggerFacts {
        outcome_is_succeeded: ctx.outcome == "succeeded",
        stage_is_closed: closed.stage == Some(TaskStage::Closed),
        is_top_level_user_task: closed.parent_task_id.is_none()
            && closed.subagent_role.is_none()
            && closed.creator_id.as_deref() == Some("user"),
        skips_memory_curation: closed.skips_memory_curation(),
        has_substantive_delivery,
    });
    let marker = format!("[记忆审计:{}]", closed.task_id);
    let deduped = ctx
        .existing_tasks
        .values()
        .any(|t| !t.archived && t.title.starts_with(&marker));
    let project_id = closed
        .project_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_GLOBAL_PROJECT_ID.to_string());
    let memory_agent_key = canonical_memory_audit_agent_key();
    let should_trigger = verdict == MemoryCurationVerdict::AllowBackgroundSilent && !deduped;
    Ok(mux::mux2_owned(
        should_trigger,
        EvaluatedCurationTrigger::Triggered {
            memory_agent_busy: req.memory_agent_busy,
            marker,
            project_id,
            memory_agent_key,
        },
        EvaluatedCurationTrigger::Skip,
    ))
}

fn synthesize_memory_audit_inbox_and_task_plan(
    ctx: &MemoryCurationActivationContext<'_>,
    trig: EvaluatedCurationTrigger,
) -> Result<MemoryCurationActivationPlan, String> {
    let EvaluatedCurationTrigger::Triggered {
        memory_agent_busy,
        marker,
        project_id,
        memory_agent_key,
    } = trig
    else {
        return Ok(MemoryCurationActivationPlan::Skip);
    };

    let closed = ctx.closed;
    let summary = closed
        .checkpoint
        .as_ref()
        .map(|c| c.summary.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(closed.output.as_str());
    let clipped_title: String = closed
        .title
        .chars()
        .take(ctx.policy.audit_title_max_chars)
        .collect();
    let task_title = format!("{marker} {clipped_title}");

    let inbox = MemoryAuditInboxPlan {
        target_agent_key: memory_agent_key.clone(),
        project_id: project_id.clone(),
        title: task_title.clone(),
        summary: summary
            .chars()
            .take(ctx.policy.inbox_summary_max_chars)
            .collect(),
        dedupe_key: format!("memory_task:{}", closed.task_id),
        ref_task_id: closed.task_id.clone(),
        ref_ticket_id: closed.ticket_id.clone(),
    };
    let enqueue_only = MemoryCurationActivationPlan::EnqueueOnly { inbox: inbox.clone() };

    let user_signal_block = mux::mux2_owned(
        ctx.user_signals.is_empty(),
        String::new(),
        format!(
            "\n\n[本任务期用户会话信号（观察用户关注点、不关注点与高频纠偏）]\n{}",
            ctx.user_signals.join("\n")
        ),
    );
    let readonly_scope_block = mux::mux2(
        closed.delivery_outcome == Some(DeliveryOutcome::InvestigatedOnly),
        "\n\n[本次闭环范围] 原任务交付类型为只读调研（investigated_only），未修改源码或运行态服务；请跳过代码库漂移扫描与本地 daemon HTTP 探测，仅评估是否存在高价值长期记忆。",
        "",
    );
    let freshness_check_clause = mux::mux2(
        is_global_project(&project_id),
        "2. 全局总控处理中心记忆更新核查：对照现有 `global_memory` 与 `user_preference`，逐项检查「全局总控处理中心节点」的定位与职责、跨项目协作规范、工作区/多机环境拓扑及用户长期偏好是否有新增、变更或过时条目需要更新；仅当确有真实增量或纠偏时调用 `memory.propose_approval`（并写明更新/替代点），无变化则不重复提交；",
        "2. 项目记忆与全局总控记忆更新核查：对照现有 `project_memory`（本项目定位、唯一 owner、架构边界与核心流程）以及 `global_memory` / `user_preference`（跨项目通用原则、用户长期偏好与全局协作/拓扑变化），检查是否有需要新增、更新或替代过时条目的内容；仅当确有真实增量或纠偏时调用 `memory.propose_approval`，无变化则不重复提交；",
    );
    let directive = format!(
        "[任务结案触发 · 独立记忆审计]\n已关闭任务：「{}」（{}，结果：{}）\n结案摘要：{}{}{}\n\n请作为独立只读的记忆审计 Agent（{}），严格遵循 `memory-curation` Skill 与已审批用户偏好执行以下 5 项扫描：\n1. 语义与架构审计：若本次任务修改了源码或交付契约，核对改动是否符合项目架构、唯一 owner 与语义不变量；若仅做只读调研则跳过代码漂移全量重扫；\n{freshness_check_clause}\n3. 第一宝贵资产优先筛选（Ontology + 用户记忆习惯画像 + 重点防复发规则）：对照现有记忆与上方本任务期用户会话信号，仅当发现**现有记忆中缺失且高价值**的内容时，才将其**抽象为“在什么情况下做什么/禁做什么”的共有行为规则**并调用 `memory.propose_approval` 提交用户审批：\n   (a) 项目 Ontology、架构边界与流程真实规律（第一优先，经代码核实）；\n   (b) 用户在该项目中的关注点/不关注点、高频纠偏规律与筛选习惯（第一优先，结合会话对话）；\n   (c) 重点错误/痛苦记忆的抽象防复发规则。\n   (d) 项目记忆与全局记忆归属红线：即使任务由 CEO 发起，只要该记忆对应某个具体项目（或由 CEO 派发给具体项目执行的工单/子任务），必须使用 `scope=\"project_memory\"` 并填具体项目的 `projectId`，严禁归入 `global_memory`；只有跨所有项目通用的原则、全局总控协作规范与多机/工作区拓扑才归入 `global_memory`。\n4. 零过程流水账与无关探测禁令：严禁提交单次任务、票号、PR、分支或 commit 的具体执行过程描述，严禁提交启动诊断/自检、状态核对、常规交付摘要、宿主机 CPU/GPU/内存/磁盘遥测或探测本机 daemon HTTP 接口。若无法抽象为长期可复用的共有行为规则或真实记忆更新，不要调用 `memory.propose_approval`；\n5. 审计收口：完成后调用 turn.end 输出简洁审计结论（说明是否发现架构漂移以及是否提交了高价值审批项）。记忆 Agent 独立运行，不阻塞交付，也不替主任务宣称完成。",
        closed.title,
        closed.task_id,
        ctx.outcome,
        summary,
        user_signal_block,
        readonly_scope_block,
        memory_agent_key
    );
    let full_plan = MemoryCurationActivationPlan::EnqueueAndCreateTask {
        inbox,
        task_title,
        directive,
        project_id,
        memory_agent_key,
        dispatch_purpose: DispatchPurpose {
            kind: DispatchPurposeKind::MemoryAudit,
            source_task_id: Some(closed.task_id.clone()),
            target_id: Some(closed.task_id.clone()),
            scope_ids: Vec::new(),
            memory_review_trigger: None,
            reconcile_scope: None,
        },
        workspace_cwd: ctx.resolved_cwd.map(ToString::to_string),
    };
    Ok(mux::mux2_owned(memory_agent_busy, enqueue_only, full_plan))
}

pub const CHIP_CHAIN_S8_MEMORY_CURATION_ACTIVATION_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S8MemoryCurationActivationPlan",
    "memory_curation_activation_request",
    "memory_curation_activation_plan",
    [
        ChipStepSpec::new("EvaluateClosedTaskCurationTrigger", "memory_curation_activation_request", "evaluated_curation_trigger", Effect::Pure),
        ChipStepSpec::new("SynthesizeMemoryAuditInboxAndTaskPlan", "evaluated_curation_trigger", "memory_curation_activation_plan", Effect::Pure),
    ],
);

/// Compile-time wired S8 closed-task memory curation activation planner.

pub fn s8_memory_curation_activation_plan<'a>() -> impl CompositeChip<MemoryCurationActivationContext<'a>, MemoryCurationActivationRequest, MemoryCurationActivationPlan, > {
    Chain2::new(
        &CHIP_CHAIN_S8_MEMORY_CURATION_ACTIVATION_PLAN,
        evaluate_closed_task_curation_trigger,
        synthesize_memory_audit_inbox_and_task_plan,
    )
}

// ---------------------------------------------------------------------------
// 3. Circuit 2: S8PendingMemoryProjectionAndReviewPlan
//    FilterPendingHumanApprovableMemories -> ProjectPendingMemoryViews
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingMemoryProjectionMode {
    FlatList,
    GroupedWithOperations,
    SummaryBadgeCounts,
}

/// Compact hot-port request for `S8PendingMemoryProjectionAndReviewPlan` (`1B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingMemoryProjectionRequest {
    pub mode: PendingMemoryProjectionMode,
}

/// Read-only context for `S8PendingMemoryProjectionAndReviewPlan`.
pub struct PendingMemoryProjectionContext<'a> {
    pub active_memories: &'a [MemoryEntry],
}

#[derive(Debug, Clone)]
pub struct FilteredPendingMemories {
    pub mode: PendingMemoryProjectionMode,
    pub indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PendingMemoryProjectionOutput {
    Flat(Vec<Value>),
    Grouped(Value),
    Summary(Value),
}

fn project_pending_memory_filter(
    ctx: &PendingMemoryProjectionContext<'_>,
    req: PendingMemoryProjectionRequest,
) -> Result<FilteredPendingMemories, String> {
    let indices = fold::filter_rank_indices(&ctx.active_memories, |m| {
        !m.approved && is_memory_approval_op_enabled(m.status, MemoryApprovalOp::HumanApprove)
    }, |_| ());
    Ok(FilteredPendingMemories {
        mode: req.mode,
        indices,
    })
}

fn project_pending_memory_views(
    ctx: &PendingMemoryProjectionContext<'_>,
    filtered: FilteredPendingMemories,
) -> Result<PendingMemoryProjectionOutput, String> {
    let mode = filtered.mode;
    let flat: Vec<Value> = filtered
        .indices
        .iter()
        .filter_map(|&i| serde_json::to_value(&ctx.active_memories[i]).ok())
        .collect();
    let mut by_scope: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
    let mut items_json: Vec<Value> = Vec::with_capacity(filtered.indices.len());
    for &i in &filtered.indices {
        let item = &ctx.active_memories[i];
        let key = lookup_memory_scope_spec(item.scope.clone()).grouped_label;
        serde_json::to_value(item).ok().map(|mut v| {
            v.as_object_mut().map(|obj| {
                obj.insert(
                    "availableOperations".into(),
                    json!(enabled_memory_approval_operations(item)),
                );
            });
            items_json.push(v.clone());
            by_scope.entry(key).or_default().push(v);
        });
    }
    let grouped: Vec<Value> = by_scope
        .into_iter()
        .map(|(group, entries)| json!({ "group": group, "items": entries }))
        .collect();
    let mut by_project: BTreeMap<String, usize> = BTreeMap::new();
    let mut global_count = 0usize;
    let total = filtered.indices.len();
    for &i in &filtered.indices {
        let m = &ctx.active_memories[i];
        let project_id = (m.scope == MemoryTargetScope::ProjectMemory)
            .then(|| {
                m.project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .flatten();
        let counted = project_id
            .map(|pid| {
                *by_project.entry(pid.to_string()).or_insert(0) += 1;
                true
            })
            .unwrap_or(false);
        (!counted).then(|| global_count += 1);
    }
    let flat_out = PendingMemoryProjectionOutput::Flat(flat);
    let grouped_out = PendingMemoryProjectionOutput::Grouped(
        json!({ "items": items_json, "grouped": grouped }),
    );
    let summary_out = PendingMemoryProjectionOutput::Summary(json!({
        "ok": true,
        "summaryOnly": true,
        "total": total,
        "globalTotal": global_count,
        "byProject": by_project,
    }));
    Ok(mux::mux2_owned(
        mode == PendingMemoryProjectionMode::FlatList,
        flat_out,
        mux::mux2_owned(
            mode == PendingMemoryProjectionMode::GroupedWithOperations,
            grouped_out,
            summary_out,
        ),
    ))
}

pub const CHIP_CHAIN_S8_PENDING_MEMORY_PROJECTION_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S8PendingMemoryProjectionAndReviewPlan",
    "pending_memory_projection_request",
    "pending_memory_projection_output",
    [
        ChipStepSpec::new("L0FilterProjection", "pending_memory_projection_request", "filtered_pending_memories", Effect::Pure),
        ChipStepSpec::new("ProjectPendingMemoryViews", "filtered_pending_memories", "pending_memory_projection_output", Effect::Pure),
    ],
);

/// Compile-time wired S8 pending memory projection circuit (`S8PendingMemoryProjectionAndReviewPlan`).

pub fn s8_pending_memory_projection_plan<'a>() -> impl CompositeChip<PendingMemoryProjectionContext<'a>, PendingMemoryProjectionRequest, PendingMemoryProjectionOutput, > {
    Chain2::new(
        &CHIP_CHAIN_S8_PENDING_MEMORY_PROJECTION_PLAN,
        project_pending_memory_filter,
        project_pending_memory_views,
    )
}

