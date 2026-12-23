use ha_types::{
    default_explicit_agent_for_project, is_ceo_agent, is_global_project, project_id_from_agent_key,
    sibling_agent_key, ApprovalKind, ConsoleAgentRole, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HumanApprovalFieldSpec {
    pub arg_key: &'static str,
    pub aliases: &'static [&'static str],
    pub label_zh: &'static str,
}

// @table:protocols object=HumanApprovalBrief module=escalation
pub const HUMAN_APPROVAL_BRIEF_FIELDS_TABLE: &[HumanApprovalFieldSpec] = &[
    HumanApprovalFieldSpec {
        arg_key: "approvalItem",
        aliases: &["approval_item", "target", "goal"],
        label_zh: "1. 审批项目",
    },
    HumanApprovalFieldSpec {
        arg_key: "background",
        aliases: &["context"],
        label_zh: "2. 背景",
    },
    HumanApprovalFieldSpec {
        arg_key: "doneSoFar",
        aliases: &["done_so_far", "completed", "tried"],
        label_zh: "3. 已做工作",
    },
    HumanApprovalFieldSpec {
        arg_key: "blocker",
        aliases: &["blockedBy", "blocked_by", "difficulty"],
        label_zh: "4. 当前阻塞",
    },
    HumanApprovalFieldSpec {
        arg_key: "whyHumanRequired",
        aliases: &["why_human_required", "whyHuman", "why_human"],
        label_zh: "5. 为何必须人类审批",
    },
    HumanApprovalFieldSpec {
        arg_key: "whyAgentCannotDo",
        aliases: &["why_agent_cannot_do", "whyCannotSelfResolve", "why_agent_cannot"],
        label_zh: "6. 为何 Agent 做不了",
    },
];

// @table:protocols object=SpecConfirmBrief module=escalation
pub const SPEC_CONFIRM_BRIEF_FIELDS_TABLE: &[HumanApprovalFieldSpec] = &[
    HumanApprovalFieldSpec {
        arg_key: "specSummary",
        aliases: &["spec_summary", "approvalItem", "approval_item", "goal", "target"],
        label_zh: "1. 需求规格复述",
    },
    HumanApprovalFieldSpec {
        arg_key: "executionPlan",
        aliases: &["execution_plan", "technicalDecisions", "technical_decisions", "doneSoFar", "done_so_far"],
        label_zh: "2. 执行方案与关键决策",
    },
    HumanApprovalFieldSpec {
        arg_key: "acceptanceCriteria",
        aliases: &["acceptance_criteria", "background", "context"],
        label_zh: "3. 验收标准与边界",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskUserBriefMode {
    ApprovalBlocker,
    SpecConfirm,
}

#[derive(Debug, Clone, Copy)]
pub struct AskUserBriefModeRule {
    pub mode: AskUserBriefMode,
    pub canonical_wire: &'static str,
    pub aliases: &'static [&'static str],
    pub header_zh: Option<&'static str>,
    pub required_fields: &'static [HumanApprovalFieldSpec],
    pub missing_hint_zh: &'static str,
}

// @table:decisions object=AskUserBriefMode module=escalation
pub const ASK_USER_BRIEF_MODE_TABLE: &[AskUserBriefModeRule] = &[
    AskUserBriefModeRule {
        mode: AskUserBriefMode::ApprovalBlocker,
        canonical_wire: "approval_blocker",
        aliases: &["", "blocker", "approval"],
        header_zh: None,
        required_fields: HUMAN_APPROVAL_BRIEF_FIELDS_TABLE,
        missing_hint_zh: "请明确填写审批项目、背景、已做工作、当前阻塞、为何必须人类审批、为何 Agent 做不了，以及具体可执行的 options。",
    },
    AskUserBriefModeRule {
        mode: AskUserBriefMode::SpecConfirm,
        canonical_wire: "spec_confirm",
        aliases: &["spec", "requirement_confirm"],
        header_zh: Some("[需求规格与开工确认]"),
        required_fields: SPEC_CONFIRM_BRIEF_FIELDS_TABLE,
        missing_hint_zh: "派发需求任务前确认规格（mode=\"spec_confirm\"）必须填写 specSummary（需求规格复述）、executionPlan（执行方案与关键决策）、acceptanceCriteria（验收标准与边界）及具体 options。",
    },
];

fn extract_trimmed_arg<'a>(args: &'a BTreeMap<String, Value>, primary: &str, aliases: &[&str]) -> Option<&'a str> {
    std::iter::once(primary)
        .chain(aliases.iter().copied())
        .find_map(|k| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

/// Single-track validator and formatter for `ask.user` covering both `approval_blocker` (default)
/// and `spec_confirm` (pre-dispatch requirement spec confirmation) via `ASK_USER_BRIEF_MODE_TABLE`.
pub fn validate_and_format_human_approval_brief(
    args: &BTreeMap<String, Value>,
) -> Result<String, String> {
    let raw_mode = args
        .get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    let rule = appsdk_table_engine::find_rule(ASK_USER_BRIEF_MODE_TABLE, |r| {
        r.canonical_wire == raw_mode || r.aliases.contains(&raw_mode.as_str())
    })
    .map_err(|code| format!("ASK_USER_BRIEF_MODE_TABLE 规则冲突（{code}）"))?
    .ok_or_else(|| {
        format!(
            "ask.user 不支持的 mode=`{raw_mode}`：仅允许 `spec_confirm`（派单前需求规格确认）或 `approval_blocker`（默认，执行受阻/权限审批）。"
        )
    })?;

    let mut sections: Vec<String> = Vec::with_capacity(rule.required_fields.len() + 2);
    let mut missing: Vec<String> = Vec::new();
    for spec in rule.required_fields {
        match extract_trimmed_arg(args, spec.arg_key, spec.aliases) {
            Some(v) => sections.push(format!("{}：{v}", spec.label_zh)),
            None => missing.push(format!("{} ({})", spec.label_zh, spec.arg_key)),
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "ask.user（mode={}）缺少必填的结构化要素（共 {} 项，禁止提交笼统模糊的请求）：{}。{}",
            rule.canonical_wire,
            rule.required_fields.len(),
            missing.join("、"),
            rule.missing_hint_zh
        ));
    }
    if rule.mode == AskUserBriefMode::SpecConfirm {
        if let Some(open_q) = extract_trimmed_arg(args, "openQuestions", &["open_questions", "uncertainties"]) {
            sections.push(format!("4. 待拍板分歧：{open_q}"));
        }
        if let Some(rec) = extract_trimmed_arg(args, "recommended", &["recommendedOption", "recommended_option"]) {
            sections.push(format!("推荐方案：{rec}"));
        }
    }
    let headline = extract_trimmed_arg(args, "question", &[]);
    let body = sections.join("\n");
    Ok(match (rule.header_zh, headline) {
        (Some(hdr), Some(q)) => format!("{hdr} {q}\n\n{body}"),
        (Some(hdr), None) => format!("{hdr}\n\n{body}"),
        (None, Some(q)) => format!("{q}\n\n{body}"),
        (None, None) => body,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalNoticeTemplateRow {
    pub requires_human: bool,
    pub kind: ApprovalKind,
    pub prefix: &'static str,
    pub action_verb: &'static str,
}

// @table:protocols object=ApprovalNoticeTemplate module=escalation
pub const APPROVAL_NOTICE_TEMPLATE_TABLE: &[ApprovalNoticeTemplateRow] = &[
    ApprovalNoticeTemplateRow {
        requires_human: false,
        kind: ApprovalKind::Permission,
        prefix: "[Agent 内部权限申请 · 非人工]",
        action_verb: "请求授权",
    },
    ApprovalNoticeTemplateRow {
        requires_human: false,
        kind: ApprovalKind::Feedback,
        prefix: "[Agent 内部裁决 · 非人工]",
        action_verb: "请求确认",
    },
    ApprovalNoticeTemplateRow {
        requires_human: true,
        kind: ApprovalKind::Permission,
        prefix: "[需人类审批]",
        action_verb: "权限受阻待审批",
    },
    ApprovalNoticeTemplateRow {
        requires_human: true,
        kind: ApprovalKind::Feedback,
        prefix: "[需人类确认]",
        action_verb: "等待确认",
    },
];

pub fn format_approval_notice(
    requires_human: bool,
    kind: &ApprovalKind,
    requester_label: &str,
    approver_label: &str,
    task_title: &str,
    task_id: &str,
    reason: &str,
    opts_suffix: &str,
) -> String {
    let row = appsdk_table_engine::find_rule(APPROVAL_NOTICE_TEMPLATE_TABLE, |r| {
        r.requires_human == requires_human && &r.kind == kind
    }).expect("unique table rule")
        .expect("APPROVAL_NOTICE_TEMPLATE_TABLE must cover all (requires_human, ApprovalKind) pairs");
    format!(
        "{} {requester_label} → {approver_label}：任务「{task_title}」({task_id}) {}：{reason}{opts_suffix}",
        row.prefix, row.action_verb
    )
}

// ---------------------------------------------------------------------------
// 1. Declarative Manager Approver & Origin Hub Normalization Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerApproverAction {
    KeepHuman,
    KeepCandidate,
    CandidateProjectExplicit,
    FallbackProjectExplicit,
    GlobalCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerApproverFacts {
    pub is_human_literal: bool,
    pub is_scoped_non_framework_agent: bool,
    pub candidate_is_explicit_or_ceo: bool,
    pub candidate_has_non_global_project: bool,
    pub has_non_global_fallback_project: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerApproverRule {
    pub is_human_literal: Option<bool>,
    pub is_scoped_non_framework_agent: Option<bool>,
    pub candidate_is_explicit_or_ceo: Option<bool>,
    pub candidate_has_non_global_project: Option<bool>,
    pub has_non_global_fallback_project: Option<bool>,
    pub action: ManagerApproverAction,
}

// @table:decisions object=ManagerApproverNormalization module=escalation
pub const MANAGER_APPROVER_NORMALIZATION_TABLE: &[ManagerApproverRule] = &[
    ManagerApproverRule {
        is_human_literal: Some(true),
        is_scoped_non_framework_agent: None,
        candidate_is_explicit_or_ceo: None,
        candidate_has_non_global_project: None,
        has_non_global_fallback_project: None,
        action: ManagerApproverAction::KeepHuman,
    },
    ManagerApproverRule {
        is_human_literal: Some(false),
        is_scoped_non_framework_agent: Some(true),
        candidate_is_explicit_or_ceo: Some(true),
        candidate_has_non_global_project: None,
        has_non_global_fallback_project: None,
        action: ManagerApproverAction::KeepCandidate,
    },
    ManagerApproverRule {
        is_human_literal: Some(false),
        is_scoped_non_framework_agent: Some(true),
        candidate_is_explicit_or_ceo: Some(false),
        candidate_has_non_global_project: Some(true),
        has_non_global_fallback_project: None,
        action: ManagerApproverAction::CandidateProjectExplicit,
    },
    ManagerApproverRule {
        is_human_literal: Some(false),
        is_scoped_non_framework_agent: None,
        candidate_is_explicit_or_ceo: None,
        candidate_has_non_global_project: None,
        has_non_global_fallback_project: Some(true),
        action: ManagerApproverAction::FallbackProjectExplicit,
    },
    ManagerApproverRule {
        is_human_literal: None,
        is_scoped_non_framework_agent: None,
        candidate_is_explicit_or_ceo: None,
        candidate_has_non_global_project: None,
        has_non_global_fallback_project: None,
        action: ManagerApproverAction::GlobalCeo,
    },
];

/// Normalizes any internal approver/initiator candidate to a real Manager agent
/// (`<projectId>:explicit`, `<projectId>:tech_master`, `global:ceo`, or `"human"`), driven strictly by
/// `MANAGER_APPROVER_NORMALIZATION_TABLE`.
pub fn normalize_manager_approver(candidate: &str, project_id: Option<&str>) -> String {
    let c = candidate.trim();
    let is_human_literal = c == "human";
    let is_scoped_non_framework = c.contains(':') && !c.starts_with("framework-");
    let role = ConsoleAgentRole::from_agent_key(c);
    let candidate_is_explicit_or_ceo = matches!(
        role,
        ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo | ConsoleAgentRole::TechMaster
    );
    let cand_pid = if is_scoped_non_framework {
        project_id_from_agent_key(c)
    } else {
        ""
    };
    let candidate_has_non_global_project = !cand_pid.is_empty() && !is_global_project(cand_pid);
    let fallback_pid = project_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && !is_global_project(p));
    let facts = ManagerApproverFacts {
        is_human_literal,
        is_scoped_non_framework_agent: is_scoped_non_framework,
        candidate_is_explicit_or_ceo,
        candidate_has_non_global_project,
        has_non_global_fallback_project: fallback_pid.is_some(),
    };
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let action = appsdk_table_engine::decide(&MANAGER_APPROVER_NORMALIZATION_TABLE.iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        m(r.is_human_literal, facts.is_human_literal)
            && m(
                r.is_scoped_non_framework_agent,
                facts.is_scoped_non_framework_agent,
            )
            && m(
                r.candidate_is_explicit_or_ceo,
                facts.candidate_is_explicit_or_ceo,
            )
            && m(
                r.candidate_has_non_global_project,
                facts.candidate_has_non_global_project,
            )
            && m(
                r.has_non_global_fallback_project,
                facts.has_non_global_fallback_project,
            )
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .map(|r| r.action)
        .expect("MANAGER_APPROVER_NORMALIZATION_TABLE must cover every candidate");

    match action {
        ManagerApproverAction::KeepHuman => "human".to_string(),
        ManagerApproverAction::KeepCandidate => c.to_string(),
        ManagerApproverAction::CandidateProjectExplicit => {
            default_explicit_agent_for_project(cand_pid)
        }
        ManagerApproverAction::FallbackProjectExplicit => {
            default_explicit_agent_for_project(fallback_pid.unwrap())
        }
        ManagerApproverAction::GlobalCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
    }
}

/// Normalizes an origin ticket issuer agent key to its user-facing Explicit/CEO hub.
pub fn normalize_origin_to_explicit_hub(agent: &str) -> String {
    let trimmed = agent.trim();
    if trimmed.is_empty() || trimmed == "user" || is_ceo_agent(trimmed) {
        return DEFAULT_CEO_AGENT_KEY.to_string();
    }
    match ConsoleAgentRole::from_agent_key(trimmed) {
        ConsoleAgentRole::Ceo => DEFAULT_CEO_AGENT_KEY.to_string(),
        ConsoleAgentRole::Explicit
        | ConsoleAgentRole::Patrol
        | ConsoleAgentRole::Auditor
        | ConsoleAgentRole::TechMaster => {
            trimmed.to_string()
        }
        ConsoleAgentRole::Implicit | ConsoleAgentRole::Memory => {
            let pid = project_id_from_agent_key(trimmed);
            if pid.is_empty() || is_global_project(pid) {
                DEFAULT_CEO_AGENT_KEY.to_string()
            } else {
                default_explicit_agent_for_project(pid)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginInitiatorSource {
    RootTicketIssuer,
    RootTaskCreator,
    RootTaskManager,
    RootTaskAgentKey,
    RootTaskCurrentOwner,
    MissingResponsibilityFacts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginInitiatorFacts<'a> {
    pub root_ticket_issuer: Option<&'a str>,
    pub root_task_creator: Option<&'a str>,
    pub root_task_manager: Option<&'a str>,
    pub root_task_agent_key: Option<&'a str>,
    pub root_task_current_owner: Option<&'a str>,
    pub root_task_project_id: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OriginInitiatorRule {
    pub has_root_ticket_issuer: Option<bool>,
    pub has_root_task_creator: Option<bool>,
    pub has_root_task_manager: Option<bool>,
    pub has_root_task_agent_key: Option<bool>,
    pub has_root_task_current_owner: Option<bool>,
    pub source: OriginInitiatorSource,
}

// @table:decisions object=OriginInitiatorResolution module=escalation
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Strictly resolves from persisted responsibility facts with zero string-prefix guessing
// and explicit failure when responsibility facts are absent.
pub const ORIGIN_INITIATOR_RESOLUTION_TABLE: &[OriginInitiatorRule] = &[
    OriginInitiatorRule {
        has_root_ticket_issuer: Some(true),
        has_root_task_creator: None,
        has_root_task_manager: None,
        has_root_task_agent_key: None,
        has_root_task_current_owner: None,
        source: OriginInitiatorSource::RootTicketIssuer,
    },
    OriginInitiatorRule {
        has_root_ticket_issuer: Some(false),
        has_root_task_creator: Some(true),
        has_root_task_manager: None,
        has_root_task_agent_key: None,
        has_root_task_current_owner: None,
        source: OriginInitiatorSource::RootTaskCreator,
    },
    OriginInitiatorRule {
        has_root_ticket_issuer: Some(false),
        has_root_task_creator: Some(false),
        has_root_task_manager: Some(true),
        has_root_task_agent_key: None,
        has_root_task_current_owner: None,
        source: OriginInitiatorSource::RootTaskManager,
    },
    OriginInitiatorRule {
        has_root_ticket_issuer: Some(false),
        has_root_task_creator: Some(false),
        has_root_task_manager: Some(false),
        has_root_task_agent_key: Some(true),
        has_root_task_current_owner: None,
        source: OriginInitiatorSource::RootTaskAgentKey,
    },
    OriginInitiatorRule {
        has_root_ticket_issuer: Some(false),
        has_root_task_creator: Some(false),
        has_root_task_manager: Some(false),
        has_root_task_agent_key: Some(false),
        has_root_task_current_owner: Some(true),
        source: OriginInitiatorSource::RootTaskCurrentOwner,
    },
    OriginInitiatorRule {
        has_root_ticket_issuer: Some(false),
        has_root_task_creator: Some(false),
        has_root_task_manager: Some(false),
        has_root_task_agent_key: Some(false),
        has_root_task_current_owner: Some(false),
        source: OriginInitiatorSource::MissingResponsibilityFacts,
    },
];

fn normalize_persisted_task_actor(candidate: Option<&str>, project_id: Option<&str>) -> Option<String> {
    let c = candidate?.trim();
    if c.is_empty()
        || c == "user"
        || c == "human"
        || c == "auto-dispatch"
        || c.starts_with("framework-")
        || !c.contains(':')
    {
        return None;
    }
    let normalized = normalize_manager_approver(c, project_id);
    (normalized != "human").then_some(normalized)
}

fn normalize_persisted_ticket_issuer(candidate: Option<&str>) -> Option<String> {
    let c = candidate?.trim();
    if c.is_empty()
        || c == "user"
        || c == "human"
        || c == "auto-dispatch"
        || c.starts_with("framework-")
    {
        return None;
    }
    Some(normalize_origin_to_explicit_hub(c))
}

/// Resolves the root user-facing initiator strictly from persisted responsibility facts via
/// `ORIGIN_INITIATOR_RESOLUTION_TABLE` (`appsdk_table_engine::find_rule`).
/// Returns `Err(...)` when no persisted responsibility fact exists; never guesses from ID prefixes
/// and never fabricates `"human"` approval.
pub fn resolve_origin_initiator_from_facts(
    facts: OriginInitiatorFacts<'_>,
) -> Result<(OriginInitiatorSource, String), String> {
    let ticket_issuer = normalize_persisted_ticket_issuer(facts.root_ticket_issuer);
    let task_creator =
        normalize_persisted_task_actor(facts.root_task_creator, facts.root_task_project_id);
    let task_manager =
        normalize_persisted_task_actor(facts.root_task_manager, facts.root_task_project_id);
    let task_agent =
        normalize_persisted_task_actor(facts.root_task_agent_key, facts.root_task_project_id);
    let task_owner =
        normalize_persisted_task_actor(facts.root_task_current_owner, facts.root_task_project_id);

    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(ORIGIN_INITIATOR_RESOLUTION_TABLE, |r| {
        m(r.has_root_ticket_issuer, ticket_issuer.is_some())
            && m(r.has_root_task_creator, task_creator.is_some())
            && m(r.has_root_task_manager, task_manager.is_some())
            && m(r.has_root_task_agent_key, task_agent.is_some())
            && m(r.has_root_task_current_owner, task_owner.is_some())
    })
    .map_err(|code| format!("ORIGIN_INITIATOR_RESOLUTION_TABLE conflict ({code})"))?
    .ok_or_else(|| "ORIGIN_INITIATOR_RESOLUTION_TABLE no matching row".to_string())?;

    let resolved = match row.source {
        OriginInitiatorSource::RootTicketIssuer => ticket_issuer,
        OriginInitiatorSource::RootTaskCreator => task_creator,
        OriginInitiatorSource::RootTaskManager => task_manager,
        OriginInitiatorSource::RootTaskAgentKey => task_agent,
        OriginInitiatorSource::RootTaskCurrentOwner => task_owner,
        OriginInitiatorSource::MissingResponsibilityFacts => None,
    };
    match resolved {
        Some(agent) => Ok((row.source, agent)),
        None => Err(
            "缺少持久化责任归属事实（root ticket issuer / creator / manager / agentKey / currentOwner），拒绝猜测发起方或伪造人类审批"
                .to_string(),
        ),
    }
}

// ---------------------------------------------------------------------------
// 2. Unified Single-Source Lineage Return-Target & Issuer Priority Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineageReturnTierKind {
    LiveParentAgent,
    TicketIssuerAgent,
    TaskCreatorAgent,
    OriginInitiatorAgent,
    SameProjectExplicitAgent,
    GlobalCeoFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineageReturnTierRule {
    pub tier: LineageReturnTierKind,
    pub allow_unregistered_explicit_or_ceo: bool,
    pub rationale: &'static str,
}

// @table:decisions object=LineageReturnTarget module=escalation
pub const LINEAGE_RETURN_TARGET_TABLE: &[LineageReturnTierRule] = &[
    LineageReturnTierRule {
        tier: LineageReturnTierKind::LiveParentAgent,
        allow_unregistered_explicit_or_ceo: false,
        rationale: "优先交回直属父任务执行侧 agent_key",
    },
    LineageReturnTierRule {
        tier: LineageReturnTierKind::TaskCreatorAgent,
        allow_unregistered_explicit_or_ceo: true,
        rationale: "其次交回同作用域的 creator_id（严禁被跨项目 CEO Ticket 签发方劫持）",
    },
    LineageReturnTierRule {
        tier: LineageReturnTierKind::SameProjectExplicitAgent,
        allow_unregistered_explicit_or_ceo: true,
        rationale: "非全局项目兜底交回本项目显式入口 Agent，绝不绕过显式 Agent 直通 CEO",
    },
    LineageReturnTierRule {
        tier: LineageReturnTierKind::TicketIssuerAgent,
        allow_unregistered_explicit_or_ceo: false,
        rationale: "仅全局作用域允许回流关联 Ticket 的签发方 from_agent_key",
    },
    LineageReturnTierRule {
        tier: LineageReturnTierKind::OriginInitiatorAgent,
        allow_unregistered_explicit_or_ceo: false,
        rationale: "仅全局作用域允许回溯至血缘根发起显式/CEO Agent",
    },
    LineageReturnTierRule {
        tier: LineageReturnTierKind::GlobalCeoFallback,
        allow_unregistered_explicit_or_ceo: true,
        rationale: "仅全局作用域最终兜底交回全局 CEO",
    },
];

#[derive(Debug, Clone, Default)]
pub struct LineageReturnCandidates<'a> {
    pub parent_agent_key: Option<&'a str>,
    pub ticket_issuer_key: Option<&'a str>,
    pub creator_id: Option<&'a str>,
    pub origin_initiator_key: Option<&'a str>,
    pub project_id: Option<&'a str>,
}

/// Evaluates `LINEAGE_RETURN_TARGET_TABLE` top-to-bottom to resolve the registered upward
/// receiver for a completed non-explicit task. Non-global project tasks strictly stay inside
/// their owning project and NEVER bypass `<project>:explicit` to return directly to `global:ceo`.
pub fn resolve_lineage_return_target(
    candidates: &LineageReturnCandidates<'_>,
    holder: &str,
    registered_agents: &HashSet<String>,
) -> String {
    let non_global_proj = candidates
        .project_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && !is_global_project(p))
        .or_else(|| {
            let hp = project_id_from_agent_key(holder.trim());
            (!hp.is_empty() && !is_global_project(hp)).then_some(hp)
        });
    let proj_explicit = non_global_proj.map(default_explicit_agent_for_project);

    let candidate_for_tier = |tier: LineageReturnTierKind| match tier {
        LineageReturnTierKind::LiveParentAgent => candidates.parent_agent_key,
        LineageReturnTierKind::TicketIssuerAgent => candidates.ticket_issuer_key,
        LineageReturnTierKind::TaskCreatorAgent => candidates.creator_id,
        LineageReturnTierKind::OriginInitiatorAgent => candidates.origin_initiator_key,
        LineageReturnTierKind::SameProjectExplicitAgent => proj_explicit.as_deref(),
        LineageReturnTierKind::GlobalCeoFallback => None,
    };
    let candidate_allowed_in_scope = |tier: LineageReturnTierKind, candidate: &str| -> bool {
        if let Some(proj) = non_global_proj {
            if matches!(
                tier,
                LineageReturnTierKind::TicketIssuerAgent
                    | LineageReturnTierKind::OriginInitiatorAgent
                    | LineageReturnTierKind::GlobalCeoFallback
            ) {
                return false;
            }
            if is_ceo_agent(candidate) {
                return false;
            }
            let cand_proj = project_id_from_agent_key(candidate);
            if !cand_proj.is_empty()
                && ha_types::canonical_project_id(cand_proj) != ha_types::canonical_project_id(proj)
            {
                return false;
            }
        }
        true
    };
    let row = appsdk_table_engine::decide(&LINEAGE_RETURN_TARGET_TABLE.iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
        if row.tier == LineageReturnTierKind::GlobalCeoFallback {
            return true;
        }
        let Some(candidate) = candidate_for_tier(row.tier) else {
            return false;
        };
        let candidate = candidate.trim();
        !candidate.is_empty()
            && candidate != "user"
            && candidate != holder
            && candidate_allowed_in_scope(row.tier, candidate)
            && (registered_agents.contains(candidate)
                || (row.allow_unregistered_explicit_or_ceo
                    && ha_types::is_user_facing_agent_key(candidate)))
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .expect("LINEAGE_RETURN_TARGET_TABLE must include its terminal CEO row");
    match candidate_for_tier(row.tier) {
        Some(candidate) => candidate.trim().to_string(),
        None if row.tier == LineageReturnTierKind::GlobalCeoFallback => {
            proj_explicit.unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string())
        }
        None => unreachable!("non-terminal lineage tier must have a candidate"),
    }
}

/// Resolves the sole legal immediate upstream agent for `ask.agent`
/// (`parent_agent` -> `creator` -> `ticket_issuer` -> `origin`).
/// Non-global internal tasks never bypass `<project>:explicit` to return `global:ceo`.
pub fn resolve_ticket_issuer_target(
    ticket_from_agent: Option<&str>,
    parent_agent: Option<&str>,
    creator_id: Option<&str>,
    origin_initiator: &str,
) -> String {
    let scoped_proj = [parent_agent, creator_id]
        .into_iter()
        .flatten()
        .find_map(|cand| {
            let p = project_id_from_agent_key(cand.trim());
            (!p.is_empty() && !is_global_project(p)).then_some(p)
        });
    for cand in [parent_agent, creator_id, ticket_from_agent]
        .into_iter()
        .flatten()
    {
        let c = cand.trim();
        if c.is_empty() || c == "user" {
            continue;
        }
        if let Some(proj) = scoped_proj {
            if is_ceo_agent(c) {
                continue;
            }
            let cp = project_id_from_agent_key(c);
            if !cp.is_empty()
                && ha_types::canonical_project_id(cp) != ha_types::canonical_project_id(proj)
            {
                continue;
            }
        }
        return c.to_string();
    }
    if let Some(proj) = scoped_proj {
        return default_explicit_agent_for_project(proj);
    }
    origin_initiator.to_string()
}

// ---------------------------------------------------------------------------
// 2b. Declarative Approval Owning-Project & Visibility Tables (CEO vs Project Explicit vs Role)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOwningProjectSource {
    RegisteredTaskProjectId,
    RegisteredTaskAgentKeyPrefix,
    RegisteredTaskCurrentOwnerPrefix,
    RegisteredRequestedByPrefix,
    RegisteredTicketProjectId,
    RegisteredCreatorTaskProjectId,
    RegisteredCreatorTaskAgentKeyPrefix,
    RegisteredWorkspaceCwdProjectId,
    UnregisteredTaskProjectId,
    UnregisteredTaskAgentKeyPrefix,
    GlobalProjectFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalOwningProjectRule {
    pub source: ApprovalOwningProjectSource,
    pub rationale: &'static str,
}

// @table:decisions object=ApprovalOwningProject module=escalation
// Non-global project ownership ALWAYS wins over a `global` root ticket so CEO-dispatched
// tasks inside concrete local projects never lose their owning project in the inbox.
pub const APPROVAL_OWNING_PROJECT_SOURCE_TABLE: &[ApprovalOwningProjectRule] = &[
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredTaskProjectId,
        rationale: "优先使用任务自身已注册的非全局 projectId",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredTaskAgentKeyPrefix,
        rationale: "其次使用任务 agentKey 前缀对应的已注册非全局项目",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredTaskCurrentOwnerPrefix,
        rationale: "其次使用任务 currentOwner 前缀对应的已注册非全局项目",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredRequestedByPrefix,
        rationale: "其次使用发起方 requestedBy 前缀对应的已注册非全局项目",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredTicketProjectId,
        rationale: "其次使用工单自身的已注册非全局 projectId",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredCreatorTaskProjectId,
        rationale: "其次使用创建者父任务已注册的非全局 projectId（覆盖历史 global 标记的 Dry-Run 子任务）",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredCreatorTaskAgentKeyPrefix,
        rationale: "其次使用创建者父任务 agentKey 前缀对应的已注册非全局项目",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::RegisteredWorkspaceCwdProjectId,
        rationale: "其次使用任务 workspaceCwd 匹配的已注册非全局项目",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::UnregisteredTaskProjectId,
        rationale: "回退使用非空非全局的任务 projectId",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::UnregisteredTaskAgentKeyPrefix,
        rationale: "回退使用非空非全局的任务 agentKey 项目前缀",
    },
    ApprovalOwningProjectRule {
        source: ApprovalOwningProjectSource::GlobalProjectFallback,
        rationale: "最终归入全局项目 global",
    },
];

#[derive(Debug, Clone, Copy)]
pub struct ApprovalOwningProjectFacts<'a> {
    pub task_project_id: Option<&'a str>,
    pub task_agent_key: Option<&'a str>,
    pub task_current_owner: Option<&'a str>,
    pub requested_by: Option<&'a str>,
    pub ticket_project_id: Option<&'a str>,
    pub creator_task_project_id: Option<&'a str>,
    pub creator_task_agent_key: Option<&'a str>,
    pub workspace_cwd_project_id: Option<&'a str>,
    pub registered_projects: &'a HashSet<String>,
}

pub fn resolve_approval_owning_project(facts: ApprovalOwningProjectFacts<'_>) -> String {
    fn non_global<'a>(raw: Option<&'a str>) -> Option<&'a str> {
        let p = raw?.trim();
        (!p.is_empty() && !is_global_project(p)).then_some(p)
    }
    fn non_global_prefix<'a>(agent: Option<&'a str>) -> Option<&'a str> {
        let p = project_id_from_agent_key(agent?.trim());
        (!p.is_empty() && !is_global_project(p)).then_some(p)
    }
    let candidate = |src: ApprovalOwningProjectSource| -> Option<&str> {
        match src {
            ApprovalOwningProjectSource::RegisteredTaskProjectId => {
                non_global(facts.task_project_id).filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredTaskAgentKeyPrefix => {
                non_global_prefix(facts.task_agent_key)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredTaskCurrentOwnerPrefix => {
                non_global_prefix(facts.task_current_owner)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredRequestedByPrefix => {
                non_global_prefix(facts.requested_by)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredTicketProjectId => {
                non_global(facts.ticket_project_id)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredCreatorTaskProjectId => {
                non_global(facts.creator_task_project_id)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredCreatorTaskAgentKeyPrefix => {
                non_global_prefix(facts.creator_task_agent_key)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::RegisteredWorkspaceCwdProjectId => {
                non_global(facts.workspace_cwd_project_id)
                    .filter(|p| facts.registered_projects.contains(*p))
            }
            ApprovalOwningProjectSource::UnregisteredTaskProjectId => {
                non_global(facts.task_project_id)
            }
            ApprovalOwningProjectSource::UnregisteredTaskAgentKeyPrefix => {
                non_global_prefix(facts.task_agent_key)
            }
            ApprovalOwningProjectSource::GlobalProjectFallback => {
                Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
            }
        }
    };
    match appsdk_table_engine::decide(
        &APPROVAL_OWNING_PROJECT_SOURCE_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| candidate((*__r).source).is_some(),
        |__r| Ok(*__r),
    ) {
        Ok(rows) => rows
            .into_iter()
            .next()
            .and_then(|row| candidate(row.source))
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
            .to_string(),
        Err(_) => ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalVisibilityFacts {
    pub viewer_is_ceo: bool,
    pub viewer_is_project_explicit: bool,
    pub task_is_global_project: bool,
    pub requires_human: bool,
    pub viewer_matches_approval_chain: bool,
    pub viewer_matches_direct_actor: bool,
    pub viewer_matches_task_project: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalVisibilityRule {
    pub viewer_is_ceo: Option<bool>,
    pub viewer_is_project_explicit: Option<bool>,
    pub task_is_global_project: Option<bool>,
    pub requires_human: Option<bool>,
    pub viewer_matches_approval_chain: Option<bool>,
    pub viewer_matches_direct_actor: Option<bool>,
    pub viewer_matches_task_project: Option<bool>,
    pub visible: bool,
}

// @table:decisions object=ApprovalAgentVisibility module=escalation
// Mutually-ordered visibility rules evaluated via appsdk_table_engine::decide.
// Human approvals of concrete local projects belong strictly to the owning project and
// MUST NOT move into `global:ceo`, even when CEO dispatched the cross-project task.
pub const APPROVAL_AGENT_VISIBILITY_TABLE: &[ApprovalVisibilityRule] = &[
    // 0. Non-global project human approvals stay owned by their project, NEVER leaked to CEO.
    ApprovalVisibilityRule {
        viewer_is_ceo: Some(true),
        viewer_is_project_explicit: None,
        task_is_global_project: Some(false),
        requires_human: Some(true),
        viewer_matches_approval_chain: None,
        viewer_matches_direct_actor: None,
        viewer_matches_task_project: None,
        visible: false,
    },
    // 1. Explicit approval-chain involvement (origin / current_approver / escalation_chain / root ticket issuer)
    ApprovalVisibilityRule {
        viewer_is_ceo: None,
        viewer_is_project_explicit: None,
        task_is_global_project: None,
        requires_human: None,
        viewer_matches_approval_chain: Some(true),
        viewer_matches_direct_actor: None,
        viewer_matches_task_project: None,
        visible: true,
    },
    // 2. Direct task actor (agent_key / current_owner / creator_id)
    ApprovalVisibilityRule {
        viewer_is_ceo: None,
        viewer_is_project_explicit: None,
        task_is_global_project: None,
        requires_human: None,
        viewer_matches_approval_chain: None,
        viewer_matches_direct_actor: Some(true),
        viewer_matches_task_project: None,
        visible: true,
    },
    // 3. CEO sees global-project approvals (not arbitrary non-global project approvals)
    ApprovalVisibilityRule {
        viewer_is_ceo: Some(true),
        viewer_is_project_explicit: None,
        task_is_global_project: Some(true),
        requires_human: None,
        viewer_matches_approval_chain: None,
        viewer_matches_direct_actor: None,
        viewer_matches_task_project: None,
        visible: true,
    },
    // 4. Project explicit agent sees all approvals belonging to its own project
    ApprovalVisibilityRule {
        viewer_is_ceo: Some(false),
        viewer_is_project_explicit: Some(true),
        task_is_global_project: None,
        requires_human: None,
        viewer_matches_approval_chain: None,
        viewer_matches_direct_actor: None,
        viewer_matches_task_project: Some(true),
        visible: true,
    },
    // 5. Default deny (non-global project approvals are hidden from CEO and unrelated agents)
    ApprovalVisibilityRule {
        viewer_is_ceo: None,
        viewer_is_project_explicit: None,
        task_is_global_project: None,
        requires_human: None,
        viewer_matches_approval_chain: None,
        viewer_matches_direct_actor: None,
        viewer_matches_task_project: None,
        visible: false,
    },
];

pub fn is_approval_visible_to_agent(facts: ApprovalVisibilityFacts) -> bool {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &APPROVAL_AGENT_VISIBILITY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            m(r.viewer_is_ceo, facts.viewer_is_ceo)
                && m(
                    r.viewer_is_project_explicit,
                    facts.viewer_is_project_explicit,
                )
                && m(r.task_is_global_project, facts.task_is_global_project)
                && m(r.requires_human, facts.requires_human)
                && m(
                    r.viewer_matches_approval_chain,
                    facts.viewer_matches_approval_chain,
                )
                && m(
                    r.viewer_matches_direct_actor,
                    facts.viewer_matches_direct_actor,
                )
                && m(
                    r.viewer_matches_task_project,
                    facts.viewer_matches_task_project,
                )
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.visible)
    .expect("APPROVAL_AGENT_VISIBILITY_TABLE must include a terminal rule")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingApprovalCandidateRule {
    pub is_blocked: Option<bool>,
    pub is_waiting: Option<bool>,
    pub is_waiting_user_stage: Option<bool>,
    pub has_pending_approval: Option<bool>,
    pub has_pending_ask: Option<bool>,
    pub has_waiting_question: Option<bool>,
    pub eligible: bool,
}

// @table:decisions object=PendingApprovalCandidate module=escalation
pub const PENDING_APPROVAL_CANDIDATE_TABLE: &[PendingApprovalCandidateRule] = &[
    PendingApprovalCandidateRule {
        is_blocked: Some(true),
        is_waiting: None,
        is_waiting_user_stage: None,
        has_pending_approval: None,
        has_pending_ask: None,
        has_waiting_question: None,
        eligible: true,
    },
    PendingApprovalCandidateRule {
        is_blocked: Some(false),
        is_waiting: Some(true),
        is_waiting_user_stage: Some(true),
        has_pending_approval: None,
        has_pending_ask: None,
        has_waiting_question: None,
        eligible: true,
    },
    PendingApprovalCandidateRule {
        is_blocked: Some(false),
        is_waiting: Some(true),
        is_waiting_user_stage: Some(false),
        has_pending_approval: Some(true),
        has_pending_ask: None,
        has_waiting_question: None,
        eligible: true,
    },
    PendingApprovalCandidateRule {
        is_blocked: Some(false),
        is_waiting: Some(true),
        is_waiting_user_stage: Some(false),
        has_pending_approval: Some(false),
        has_pending_ask: Some(true),
        has_waiting_question: None,
        eligible: true,
    },
    PendingApprovalCandidateRule {
        is_blocked: Some(false),
        is_waiting: Some(true),
        is_waiting_user_stage: Some(false),
        has_pending_approval: Some(false),
        has_pending_ask: Some(false),
        has_waiting_question: Some(true),
        eligible: true,
    },
    PendingApprovalCandidateRule {
        is_blocked: None,
        is_waiting: None,
        is_waiting_user_stage: None,
        has_pending_approval: None,
        has_pending_ask: None,
        has_waiting_question: None,
        eligible: false,
    },
];

pub fn is_pending_approval_candidate(
    is_blocked: bool,
    is_waiting: bool,
    is_waiting_user_stage: bool,
    has_pending_approval: bool,
    has_pending_ask: bool,
    has_waiting_question: bool,
) -> bool {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &PENDING_APPROVAL_CANDIDATE_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            m(r.is_blocked, is_blocked)
                && m(r.is_waiting, is_waiting)
                && m(r.is_waiting_user_stage, is_waiting_user_stage)
                && m(r.has_pending_approval, has_pending_approval)
                && m(r.has_pending_ask, has_pending_ask)
                && m(r.has_waiting_question, has_waiting_question)
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.eligible)
    .expect("PENDING_APPROVAL_CANDIDATE_TABLE must include a terminal rule")
}

// ---------------------------------------------------------------------------
// 3. Declarative Escalation Approver Routing & Triage Hint Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscalationApproverSource {
    HumanDirect,
    GlobalCeoDirect,
    SiblingExplicitNormalized,
    RawApproverNormalized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscalationApproverFacts {
    pub agent_only: bool,
    pub has_human_only_capability: bool,
    pub requester_is_user_facing: bool,
    pub raw_approver_is_self_or_human: bool,
    pub requester_is_explicit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscalationApproverRule {
    pub agent_only: Option<bool>,
    pub has_human_only_capability: Option<bool>,
    pub requester_is_user_facing: Option<bool>,
    pub raw_approver_is_self_or_human: Option<bool>,
    pub requester_is_explicit: Option<bool>,
    pub source: EscalationApproverSource,
    pub requires_human: bool,
}

// @table:decisions object=EscalationApproverRouting module=escalation
pub const ESCALATION_APPROVER_DECISION_TABLE: &[EscalationApproverRule] = &[
    // 1. `ask.agent` (`agent_only == true`) when raw approver is self or human and requester is Explicit -> CEO.
    EscalationApproverRule {
        agent_only: Some(true),
        has_human_only_capability: None,
        requester_is_user_facing: None,
        raw_approver_is_self_or_human: Some(true),
        requester_is_explicit: Some(true),
        source: EscalationApproverSource::GlobalCeoDirect,
        requires_human: false,
    },
    // 2. `ask.agent` (`agent_only == true`) when raw approver is self or human and requester is non-Explicit -> sibling Explicit.
    EscalationApproverRule {
        agent_only: Some(true),
        has_human_only_capability: None,
        requester_is_user_facing: None,
        raw_approver_is_self_or_human: Some(true),
        requester_is_explicit: Some(false),
        source: EscalationApproverSource::SiblingExplicitNormalized,
        requires_human: false,
    },
    // 3. `ask.agent` (`agent_only == true`) with distinct upstream agent approver -> normalize raw approver.
    EscalationApproverRule {
        agent_only: Some(true),
        has_human_only_capability: None,
        requester_is_user_facing: None,
        raw_approver_is_self_or_human: Some(false),
        requester_is_explicit: None,
        source: EscalationApproverSource::RawApproverNormalized,
        requires_human: false,
    },
    // 4. Human-only capability (e.g. `BulkDelete`) routes straight to `"human"`.
    EscalationApproverRule {
        agent_only: Some(false),
        has_human_only_capability: Some(true),
        requester_is_user_facing: None,
        raw_approver_is_self_or_human: None,
        requester_is_explicit: None,
        source: EscalationApproverSource::HumanDirect,
        requires_human: true,
    },
    // 5. User-facing Explicit/CEO calling `ask.user` routes straight to `"human"`.
    EscalationApproverRule {
        agent_only: Some(false),
        has_human_only_capability: Some(false),
        requester_is_user_facing: Some(true),
        raw_approver_is_self_or_human: None,
        requester_is_explicit: None,
        source: EscalationApproverSource::HumanDirect,
        requires_human: true,
    },
    // 6. Internal agent permission/feedback escalation routes to normalized Manager approver (`requires_human = false`).
    EscalationApproverRule {
        agent_only: Some(false),
        has_human_only_capability: Some(false),
        requester_is_user_facing: Some(false),
        raw_approver_is_self_or_human: None,
        requester_is_explicit: None,
        source: EscalationApproverSource::RawApproverNormalized,
        requires_human: false,
    },
];

pub fn resolve_escalation_approver_decision(
    requested_by: &str,
    requester_role: ConsoleAgentRole,
    project_id: Option<&str>,
    raw_approver: &str,
    agent_only: bool,
    has_human_only_capability: bool,
) -> (String, bool) {
    let facts = EscalationApproverFacts {
        agent_only,
        has_human_only_capability,
        requester_is_user_facing: !agent_only
            && crate::stats_op::is_user_facing_role(requester_role),
        raw_approver_is_self_or_human: raw_approver == requested_by || raw_approver == "human",
        requester_is_explicit: requester_role == ConsoleAgentRole::Explicit,
    };
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(ESCALATION_APPROVER_DECISION_TABLE, |r| {
        m(r.agent_only, facts.agent_only)
            && m(
                r.has_human_only_capability,
                facts.has_human_only_capability,
            )
            && m(r.requester_is_user_facing, facts.requester_is_user_facing)
            && m(
                r.raw_approver_is_self_or_human,
                facts.raw_approver_is_self_or_human,
            )
            && m(r.requester_is_explicit, facts.requester_is_explicit)
    }).expect("unique table rule")
        .expect("ESCALATION_APPROVER_DECISION_TABLE must cover all boolean combinations");

    let non_global_proj = project_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && !is_global_project(p))
        .or_else(|| {
            let rp = project_id_from_agent_key(requested_by);
            (!rp.is_empty() && !is_global_project(rp)).then_some(rp)
        });
    let clamp_non_explicit = |mgr: String| -> String {
        if let Some(proj) = non_global_proj {
            if requester_role != ConsoleAgentRole::Explicit && is_ceo_agent(&mgr) {
                return default_explicit_agent_for_project(proj);
            }
        }
        if mgr == requested_by {
            if let Some(proj) = non_global_proj {
                if requester_role != ConsoleAgentRole::Explicit {
                    return default_explicit_agent_for_project(proj);
                }
            }
            return DEFAULT_CEO_AGENT_KEY.to_string();
        }
        mgr
    };
    let resolved = match rule.source {
        EscalationApproverSource::HumanDirect => "human".to_string(),
        EscalationApproverSource::GlobalCeoDirect => {
            let mut mgr = normalize_manager_approver(DEFAULT_CEO_AGENT_KEY, project_id);
            if mgr == requested_by {
                mgr = DEFAULT_CEO_AGENT_KEY.to_string();
            }
            mgr
        }
        EscalationApproverSource::SiblingExplicitNormalized => {
            let cand = sibling_agent_key(requested_by, ConsoleAgentRole::Explicit);
            let mgr = normalize_manager_approver(&cand, project_id);
            clamp_non_explicit(mgr)
        }
        EscalationApproverSource::RawApproverNormalized => {
            let mgr = normalize_manager_approver(raw_approver, project_id);
            clamp_non_explicit(mgr)
        }
    };
    (resolved, rule.requires_human)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxTriageHintRow {
    pub explicit_auto_approves_necessary_ops: Option<bool>,
    pub non_critical_paths_writable: Option<bool>,
    pub hint: &'static str,
}

// @table:protocols object=SandboxTriageHint module=escalation
pub const SANDBOX_TRIAGE_HINT_TABLE: &[SandboxTriageHintRow] = &[
    SandboxTriageHintRow {
        explicit_auto_approves_necessary_ops: Some(true),
        non_critical_paths_writable: None,
        hint: "Re-Auto 安全审批模式铁律：\n1. 请安全审查下游申请的操作对当前任务是否**必要且安全**；\n2. 若确认必要且安全，立即调用 `approval.approve(taskId=..., note=...)` 自动批准放行；\n3. 若认为不必要、存在风险或你拿不准，调用 `approval.reject(...)` 拒绝或调用 `approval.escalate(taskId=..., note=...)` / `ask.user` 询问用户。\n4. 严禁静默停摆，裁决后简洁知会用户进度。",
    },
    SandboxTriageHintRow {
        explicit_auto_approves_necessary_ops: Some(false),
        non_critical_paths_writable: Some(true),
        hint: "TURBO 模式自主裁决与零静默失败铁律：\n1. 非关键路径默认可读可写，仅拦截关键路径的批量删除与危险操作（关键路径允许单文件删除）；\n2. 所有只读与项目内工程动作在你能自主判断与处理时一律不问用户：符合目标则立刻 `approval.approve`，不符合则立刻 `approval.reject`；\n3. 裁决完成后直接落地并收口（仍有在途委派时调用 `turn.end` 待命，本裁决任务已无后续动作时调用 `task.close` 关闭），随后简洁知会用户进度；\n4. 严禁因“禁止重复提问/不要问用户”而把你无法解决的阻塞静默吞掉或停摆！当你也无法解决该阻塞（或涉及高危不可逆操作、外部凭据/人工决策缺失）时，必须立刻调用 `approval.escalate(taskId=..., note=...)` 或 `ask.user` 继续向上升级（直达人类审批）。",
    },
    SandboxTriageHintRow {
        explicit_auto_approves_necessary_ops: None,
        non_critical_paths_writable: None,
        hint: "自主裁决与零静默失败铁律：所有只读与可自主裁决的项目内工程事项直接批准（`approval.approve`）或拒绝（`approval.reject`）；严禁把你无法解决的阻塞静默停摆，若下游已连续升级且你也无法自行解决（或涉及高危不可逆操作），必须立刻调用 `approval.escalate` 或 `ask.user` 继续向上升级。",
    },
];

pub fn lookup_sandbox_triage_mode_hint(
    explicit_auto_approves_necessary_ops: bool,
    non_critical_paths_writable: bool,
) -> &'static str {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(&SANDBOX_TRIAGE_HINT_TABLE.iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        m(
            r.explicit_auto_approves_necessary_ops,
            explicit_auto_approves_necessary_ops,
        ) && m(r.non_critical_paths_writable, non_critical_paths_writable)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .map(|r| r.hint)
        .expect("SANDBOX_TRIAGE_HINT_TABLE must cover every sandbox mode combination")
}

/// Extracts the root `tkt-...` identifier from arbitrary text (stripping any `.1`/`.2` sub-ticket suffix).
pub fn extract_ticket_id_from_text(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if &bytes[i..i + 4] == b"tkt-" {
            let mut end = i + 4;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_' | b'.'))
            {
                end += 1;
            }
            if end > i + 4 {
                let raw = &text[i..end];
                let root = raw.split('.').next().unwrap_or(raw);
                if root.len() > 4 {
                    return Some(root.to_string());
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    None
}

/// Strips a leading `Ticket [...] ` prefix for clean UI display titles.
pub fn clean_ticket_display_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Ticket [") {
        if let Some(idx) = rest.find(']') {
            let after = rest[idx + 1..].trim();
            if !after.is_empty() {
                return after.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Pure Explicit-First escalation chain builder.
pub fn build_escalation_chain_for_origin(
    requested_by: &str,
    project_id: Option<&str>,
    origin: &str,
    _kind: &ApprovalKind,
) -> (Vec<String>, String, bool) {
    let mut chain: Vec<String> = Vec::new();
    let mut push_uniq = |s: String| {
        if !s.is_empty() && !chain.contains(&s) {
            chain.push(s);
        }
    };

    let non_global_proj = project_id
        .map(str::trim)
        .filter(|p| !p.is_empty() && !is_global_project(p))
        .or_else(|| {
            let rp = project_id_from_agent_key(requested_by);
            (!rp.is_empty() && !is_global_project(rp)).then_some(rp)
        });
    push_uniq(requested_by.to_string());
    if ConsoleAgentRole::from_agent_key(requested_by) == ConsoleAgentRole::Implicit {
        push_uniq(sibling_agent_key(requested_by, ConsoleAgentRole::Explicit));
    } else if let Some(proj) = non_global_proj {
        push_uniq(default_explicit_agent_for_project(proj));
    }
    if let Some(proj) = non_global_proj {
        let origin_proj = project_id_from_agent_key(origin);
        if !is_ceo_agent(origin)
            && !origin_proj.is_empty()
            && ha_types::canonical_project_id(origin_proj) == ha_types::canonical_project_id(proj)
        {
            push_uniq(origin.to_string());
        }
    } else {
        push_uniq(origin.to_string());
        push_uniq(DEFAULT_CEO_AGENT_KEY.to_string());
    }
    push_uniq("human".to_string());

    let requester_role = ConsoleAgentRole::from_agent_key(requested_by);
    let (route_target, requires_human) = crate::fsm::resolve_escalation_route(
        requester_role,
        if crate::stats_op::is_user_facing_role(requester_role) {
            crate::fsm::ApprovalTrigger::AskUser
        } else {
            crate::fsm::ApprovalTrigger::AskAgent
        },
    );
    let current_approver = match route_target {
        crate::fsm::ApprovalRouteTarget::Human => "human".to_string(),
        crate::fsm::ApprovalRouteTarget::GlobalCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
        _ => {
            let requester_proj = project_id
                .filter(|p| !p.trim().is_empty() && !is_global_project(p))
                .or_else(|| ha_types::actor_project_attribution([Some(requested_by)], is_global_project));
            if let Some(proj) = requester_proj {
                default_explicit_agent_for_project(proj)
            } else if ConsoleAgentRole::from_agent_key(origin) == ConsoleAgentRole::Explicit
                || origin == DEFAULT_CEO_AGENT_KEY
            {
                origin.to_string()
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        }
    };
    (chain, current_approver, requires_human)
}

/// Strictly passive pass-through normalizer for caller-supplied approval/feedback options.
pub fn normalize_approval_options(_kind: &ApprovalKind, options: &[String]) -> Vec<String> {
    let mut opts: Vec<String> = Vec::new();
    for raw in options {
        let s = raw.trim();
        if !s.is_empty() && !opts.iter().any(|x| x == s) {
            opts.push(s.to_string());
        }
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::default_implicit_agent_for_project;

    #[test]
    fn extracts_root_ticket_id_and_cleans_title() {
        assert_eq!(
            extract_ticket_id_from_text("Ticket [tkt-proj-a-0003.2] fix bug").as_deref(),
            Some("tkt-proj-a-0003")
        );
        assert_eq!(
            clean_ticket_display_title("Ticket [tkt-proj-a-0003] Fix bug"),
            "Fix bug"
        );
    }

    #[test]
    fn implicit_requester_routes_to_explicit_without_human_escalation() {
        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");
        let (chain, approver, req_human) =
            build_escalation_chain_for_origin(&imp, Some("proj-a"), &exp, &ApprovalKind::Permission);
        assert_eq!(approver, exp);
        assert!(!req_human);
        assert!(chain.contains(&exp));
        assert_eq!(chain.last().map(String::as_str), Some("human"));
        assert_eq!(
            resolve_escalation_approver_decision(
                &imp,
                ConsoleAgentRole::Implicit,
                Some("proj-a"),
                &approver,
                true,
                false,
            ),
            (exp, false),
            "ask.agent must remain an internal Explicit handoff"
        );
    }

    #[test]
    fn explicit_and_ceo_requesters_route_directly_to_human_even_when_origin_is_ceo() {
        let exp = default_explicit_agent_for_project("proj-a");
        for (req_by, origin, kind) in [
            (exp.as_str(), DEFAULT_CEO_AGENT_KEY, ApprovalKind::Permission),
            (exp.as_str(), DEFAULT_CEO_AGENT_KEY, ApprovalKind::Feedback),
            (exp.as_str(), exp.as_str(), ApprovalKind::Permission),
            (DEFAULT_CEO_AGENT_KEY, DEFAULT_CEO_AGENT_KEY, ApprovalKind::Permission),
        ] {
            let (_chain, approver, req_human) =
                build_escalation_chain_for_origin(req_by, Some("proj-a"), origin, &kind);
            assert_eq!(approver, "human", "req_by={req_by} origin={origin} kind={kind:?}");
            assert!(req_human, "req_by={req_by} origin={origin} kind={kind:?}");
        }

        let imp = default_implicit_agent_for_project("proj-a");
        assert_eq!(
            resolve_escalation_approver_decision(
                &imp,
                ConsoleAgentRole::Implicit,
                Some("proj-a"),
                &exp,
                false,
                true,
            ),
            ("human".to_string(), true),
            "a human-only capability must override an internal approver candidate"
        );
    }

    #[test]
    fn manager_normalization_and_lineage_return_target_tables_follow_priority_order() {
        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");
        assert_eq!(normalize_manager_approver("human", Some("proj-a")), "human");
        assert_eq!(
            normalize_manager_approver("proj-a:tech_master", Some("proj-a")),
            "proj-a:tech_master"
        );
        assert_eq!(normalize_manager_approver(&imp, None), exp);
        assert_eq!(
            normalize_manager_approver("auto-dispatch", Some("proj-a")),
            exp
        );
        assert_eq!(
            normalize_manager_approver("framework-monitor", None),
            DEFAULT_CEO_AGENT_KEY
        );

        let reg: HashSet<String> = [exp.clone(), DEFAULT_CEO_AGENT_KEY.to_string()]
            .into_iter()
            .collect();
        // Unregistered orphan implicit creator == holder falls back to project's registered explicit
        let cands = LineageReturnCandidates {
            parent_agent_key: None,
            ticket_issuer_key: None,
            creator_id: Some(&imp),
            origin_initiator_key: None,
            project_id: Some("proj-a"),
        };
        assert_eq!(resolve_lineage_return_target(&cands, &imp, &reg), exp);

        // Unregistered non-global project stays on `<project>:explicit` (NEVER bypasses to Global CEO)
        let orphan_imp = default_implicit_agent_for_project("proj-orphan");
        let orphan_exp = default_explicit_agent_for_project("proj-orphan");
        let orphan_cands = LineageReturnCandidates {
            parent_agent_key: None,
            ticket_issuer_key: None,
            creator_id: Some(&orphan_imp),
            origin_initiator_key: None,
            project_id: Some("proj-orphan"),
        };
        assert_eq!(
            resolve_lineage_return_target(&orphan_cands, &orphan_imp, &reg),
            orphan_exp
        );

        let exp_b = default_explicit_agent_for_project("proj-b");
        let tm_a = "proj-a:tech_master".to_string();
        let unregistered_explicit = default_explicit_agent_for_project("proj-unregistered");
        let all_registered: HashSet<String> = [
            exp.clone(),
            tm_a.clone(),
            exp_b.clone(),
            DEFAULT_CEO_AGENT_KEY.to_string(),
        ]
        .into_iter()
        .collect();
        let competing_candidates = LineageReturnCandidates {
            parent_agent_key: Some(&tm_a),
            ticket_issuer_key: Some(DEFAULT_CEO_AGENT_KEY),
            creator_id: Some(&exp),
            origin_initiator_key: Some(DEFAULT_CEO_AGENT_KEY),
            project_id: Some("proj-a"),
        };
        assert_eq!(
            resolve_lineage_return_target(&competing_candidates, &imp, &all_registered),
            tm_a,
            "a registered same-project live parent must keep priority over creator and ticket issuer"
        );

        let skipped_parent_candidates = LineageReturnCandidates {
            parent_agent_key: Some(&unregistered_explicit),
            ticket_issuer_key: Some(&exp_b),
            creator_id: Some(&exp),
            origin_initiator_key: None,
            project_id: Some("proj-b"),
        };
        assert_eq!(
            resolve_lineage_return_target(&skipped_parent_candidates, &imp, &all_registered),
            exp_b,
            "an ineligible parent must not displace the owning project explicit hub"
        );

        let unregistered_implicit = default_implicit_agent_for_project("proj-unregistered");
        let unregistered_creator_candidates = LineageReturnCandidates {
            parent_agent_key: None,
            ticket_issuer_key: None,
            creator_id: Some(&unregistered_explicit),
            origin_initiator_key: None,
            project_id: None,
        };
        assert_eq!(
            resolve_lineage_return_target(
                &unregistered_creator_candidates,
                &unregistered_implicit,
                &all_registered
            ),
            unregistered_explicit,
            "the creator tier retains its explicit unregistered-agent exception within the same project"
        );
    }

    #[test]
    fn feedback_options_are_strictly_passthrough_without_fabricated_defaults() {
        assert!(normalize_approval_options(&ApprovalKind::Feedback, &[]).is_empty());
        let opts = normalize_approval_options(
            &ApprovalKind::Feedback,
            &[
                " 方案 A ".to_string(),
                "".to_string(),
                "方案 A".to_string(),
                "方案 B".to_string(),
            ],
        );
        assert_eq!(opts, vec!["方案 A".to_string(), "方案 B".to_string()]);
    }

    #[test]
    fn human_approval_brief_table_rejects_vague_calls_and_formats_six_fields() {
        let mut partial = BTreeMap::new();
        partial.insert("question".into(), Value::String("请裁决".into()));
        let err = validate_and_format_human_approval_brief(&partial).unwrap_err();
        assert!(err.contains("approvalItem") && err.contains("whyAgentCannotDo"));

        let mut full = BTreeMap::new();
        full.insert("question".into(), Value::String("是否允许清理旧 Worktree？".into()));
        full.insert("approvalItem".into(), Value::String("授权清理 3 个已合入的历史 Worktree".into()));
        full.insert("background".into(), Value::String("磁盘空间接近上限，主干已合入相关提交".into()));
        full.insert("doneSoFar".into(), Value::String("已逐一核对 git merge-base 均已在 origin/main 祖先链上".into()));
        full.insert("blocker".into(), Value::String("删除工作树属于跨任务工作区变更，按规则需人类确认".into()));
        full.insert("whyHumanRequired".into(), Value::String("涉及永久移除本地工作目录，需由用户拍板".into()));
        full.insert("whyAgentCannotDo".into(), Value::String("按安全规则 Agent 无权擅自删除流程外工作区目录".into()));
        let formatted = validate_and_format_human_approval_brief(&full).unwrap();
        assert!(formatted.contains("1. 审批项目：授权清理 3 个已合入的历史 Worktree"));
        assert!(formatted.contains("6. 为何 Agent 做不了：按安全规则 Agent 无权擅自删除流程外工作区目录"));

        // Single-track `mode="spec_confirm"` validates 3 spec fields without fake blocker fields.
        let mut spec_missing = BTreeMap::new();
        spec_missing.insert("mode".into(), Value::String("spec_confirm".into()));
        spec_missing.insert("question".into(), Value::String("是否按该规格开工？".into()));
        let spec_err = validate_and_format_human_approval_brief(&spec_missing).unwrap_err();
        assert!(spec_err.contains("specSummary") && spec_err.contains("executionPlan"), "{spec_err}");

        let mut spec_ok = BTreeMap::new();
        spec_ok.insert("mode".into(), Value::String("spec_confirm".into()));
        spec_ok.insert("question".into(), Value::String("确认按单轨异步中断架构开工？".into()));
        spec_ok.insert("specSummary".into(), Value::String("统一 exec_command/remote.exec 为 5s 短快窗 + 超窗无损转托管异步中断投递".into()));
        spec_ok.insert("executionPlan".into(), Value::String("消融同步与托管双轨代码，收敛至 managed_exec.rs 单表引擎".into()));
        spec_ok.insert("acceptanceCriteria".into(), Value::String("全量单测与 chip-freeze-gate 零回归通过".into()));
        spec_ok.insert("openQuestions".into(), Value::String("默认快窗采用 5s 还是 10s".into()));
        spec_ok.insert("recommended".into(), Value::String("采用 5s 快窗立即开工".into()));
        let spec_fmt = validate_and_format_human_approval_brief(&spec_ok).unwrap();
        assert!(spec_fmt.starts_with("[需求规格与开工确认] 确认按单轨异步中断架构开工？"), "{spec_fmt}");
        assert!(spec_fmt.contains("1. 需求规格复述："));
        assert!(spec_fmt.contains("4. 待拍板分歧：默认快窗采用 5s 还是 10s"));
        assert!(spec_fmt.contains("推荐方案：采用 5s 快窗立即开工"));

        let mut bad_mode = BTreeMap::new();
        bad_mode.insert("mode".into(), Value::String("unknown_mode".into()));
        assert!(validate_and_format_human_approval_brief(&bad_mode).is_err());
    }

    #[test]
    fn origin_initiator_resolution_table_is_exhaustive_and_fails_explicitly_when_facts_missing() {
        let (src, agent) = resolve_origin_initiator_from_facts(OriginInitiatorFacts {
            root_ticket_issuer: Some("global:ceo"),
            root_task_creator: Some("p1:explicit"),
            root_task_manager: None,
            root_task_agent_key: Some("p1:implicit"),
            root_task_current_owner: None,
            root_task_project_id: Some("p1"),
        })
        .unwrap();
        assert_eq!(src, OriginInitiatorSource::RootTicketIssuer);
        assert_eq!(agent, DEFAULT_CEO_AGENT_KEY);

        // Missing all persisted responsibility facts returns explicit error (never guesses CEO or human).
        let err = resolve_origin_initiator_from_facts(OriginInitiatorFacts {
            root_ticket_issuer: None,
            root_task_creator: Some("user"),
            root_task_manager: Some("framework-reconcile"),
            root_task_agent_key: None,
            root_task_current_owner: Some("human"),
            root_task_project_id: Some("p1"),
        })
        .unwrap_err();
        assert!(err.contains("缺少持久化责任归属事实"), "{err}");

        // Root task implicit agent normalizes to that project's explicit hub via persisted fact.
        let (src_imp, agent_imp) = resolve_origin_initiator_from_facts(OriginInitiatorFacts {
            root_ticket_issuer: None,
            root_task_creator: Some("user"),
            root_task_manager: None,
            root_task_agent_key: Some("p1:implicit"),
            root_task_current_owner: None,
            root_task_project_id: Some("p1"),
        })
        .unwrap();
        assert_eq!(src_imp, OriginInitiatorSource::RootTaskAgentKey);
        assert_eq!(agent_imp, "p1:explicit");
    }

    #[test]
    fn approval_visibility_table_scopes_project_approvals_away_from_ceo() {
        // Non-global project approval initiated by project explicit agent: visible to project, hidden from CEO.
        assert!(!is_approval_visible_to_agent(ApprovalVisibilityFacts {
            viewer_is_ceo: true,
            viewer_is_project_explicit: false,
            task_is_global_project: false,
            requires_human: true,
            viewer_matches_approval_chain: false,
            viewer_matches_direct_actor: false,
            viewer_matches_task_project: false,
        }));
        assert!(is_approval_visible_to_agent(ApprovalVisibilityFacts {
            viewer_is_ceo: false,
            viewer_is_project_explicit: true,
            task_is_global_project: false,
            requires_human: true,
            viewer_matches_approval_chain: false,
            viewer_matches_direct_actor: false,
            viewer_matches_task_project: true,
        }));
        // Non-global project human approval MUST stay hidden from CEO even if CEO issued the ticket/task.
        assert!(!is_approval_visible_to_agent(ApprovalVisibilityFacts {
            viewer_is_ceo: true,
            viewer_is_project_explicit: false,
            task_is_global_project: false,
            requires_human: true,
            viewer_matches_approval_chain: true,
            viewer_matches_direct_actor: true,
            viewer_matches_task_project: false,
        }));
        // Internal CEO-initiated cross-project ask.agent (requires_human = false) stays visible to CEO.
        assert!(is_approval_visible_to_agent(ApprovalVisibilityFacts {
            viewer_is_ceo: true,
            viewer_is_project_explicit: false,
            task_is_global_project: false,
            requires_human: false,
            viewer_matches_approval_chain: true,
            viewer_matches_direct_actor: false,
            viewer_matches_task_project: false,
        }));
        // Global project approval stays visible to CEO.
        assert!(is_approval_visible_to_agent(ApprovalVisibilityFacts {
            viewer_is_ceo: true,
            viewer_is_project_explicit: false,
            task_is_global_project: true,
            requires_human: true,
            viewer_matches_approval_chain: false,
            viewer_matches_direct_actor: false,
            viewer_matches_task_project: false,
        }));
        // Unrelated explicit agent cannot see another project's approval.
        assert!(!is_approval_visible_to_agent(ApprovalVisibilityFacts {
            viewer_is_ceo: false,
            viewer_is_project_explicit: true,
            task_is_global_project: false,
            requires_human: true,
            viewer_matches_approval_chain: false,
            viewer_matches_direct_actor: false,
            viewer_matches_task_project: false,
        }));
    }

    #[test]
    fn approval_owning_project_table_prefers_concrete_project_over_global_ticket() {
        let registered: HashSet<String> = ["global", "proj-alpha", "proj-beta"]
            .into_iter()
            .map(String::from)
            .collect();
        // Local project task linked to a `global` root ticket keeps `proj-alpha`.
        assert_eq!(
            resolve_approval_owning_project(ApprovalOwningProjectFacts {
                task_project_id: Some("proj-alpha"),
                task_agent_key: Some("proj-alpha:explicit"),
                task_current_owner: Some("proj-alpha:explicit"),
                requested_by: Some("proj-alpha:explicit"),
                ticket_project_id: Some("global"),
                creator_task_project_id: None,
                creator_task_agent_key: None,
                workspace_cwd_project_id: None,
                registered_projects: &registered,
            }),
            "proj-alpha"
        );
        // Missing task.project_id falls back to registered agent_key prefix before ticket.
        assert_eq!(
            resolve_approval_owning_project(ApprovalOwningProjectFacts {
                task_project_id: None,
                task_agent_key: Some("proj-beta:implicit"),
                task_current_owner: None,
                requested_by: Some("global:ceo"),
                ticket_project_id: Some("global"),
                creator_task_project_id: None,
                creator_task_agent_key: None,
                workspace_cwd_project_id: None,
                registered_projects: &registered,
            }),
            "proj-beta"
        );
        // Pure global task falls back to `global`.
        assert_eq!(
            resolve_approval_owning_project(ApprovalOwningProjectFacts {
                task_project_id: Some("global"),
                task_agent_key: Some("global:ceo"),
                task_current_owner: Some("global:ceo"),
                requested_by: Some("global:ceo"),
                ticket_project_id: Some("global"),
                creator_task_project_id: None,
                creator_task_agent_key: None,
                workspace_cwd_project_id: None,
                registered_projects: &registered,
            }),
            "global"
        );
    }

    #[test]
    fn approval_owning_project_resolves_from_creator_task_and_workspace_cwd() {
        let registered: HashSet<String> = ["global", "proj-43ed7fd5"]
            .into_iter()
            .map(String::from)
            .collect();
        // Legacy global-stamped Dry-Run child spawned by a local creator task with matching cwd.
        assert_eq!(
            resolve_approval_owning_project(ApprovalOwningProjectFacts {
                task_project_id: Some("global"),
                task_agent_key: Some("global:tech_master"),
                task_current_owner: Some("user"),
                requested_by: Some("global:tech_master"),
                ticket_project_id: None,
                creator_task_project_id: Some("proj-43ed7fd5"),
                creator_task_agent_key: Some("proj-43ed7fd5:tech_master"),
                workspace_cwd_project_id: Some("proj-43ed7fd5"),
                registered_projects: &registered,
            }),
            "proj-43ed7fd5"
        );
        // Creator task missing project_id falls back to creator task agent_key prefix.
        assert_eq!(
            resolve_approval_owning_project(ApprovalOwningProjectFacts {
                task_project_id: Some("global"),
                task_agent_key: Some("global:tech_master"),
                task_current_owner: None,
                requested_by: Some("global:tech_master"),
                ticket_project_id: None,
                creator_task_project_id: None,
                creator_task_agent_key: Some("proj-43ed7fd5:tech_master"),
                workspace_cwd_project_id: None,
                registered_projects: &registered,
            }),
            "proj-43ed7fd5"
        );
        // Missing creator task falls back to workspace_cwd match.
        assert_eq!(
            resolve_approval_owning_project(ApprovalOwningProjectFacts {
                task_project_id: Some("global"),
                task_agent_key: Some("global:tech_master"),
                task_current_owner: Some("user"),
                requested_by: Some("global:tech_master"),
                ticket_project_id: None,
                creator_task_project_id: None,
                creator_task_agent_key: None,
                workspace_cwd_project_id: Some("proj-43ed7fd5"),
                registered_projects: &registered,
            }),
            "proj-43ed7fd5"
        );
    }
}
