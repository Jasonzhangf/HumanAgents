//! Pure zero-IO Two-Tier Project Charter & Habit-Driven Autonomy operator (`charter_op`).
//!
//! Tier 1 (`L1-A Base` + `L1-B Sovereign Card`):
//! - `L1-A`: `~/.humanagent/charters/base_charter.md` (universal inter-project collaboration law; CEO mutable).
//! - `L1-B`: `<workspace>/.agents/CHARTER.md` frontmatter (Sovereign Card + `CharterAutonomyProfile` SSOT).
//!   Always visible to `global:ceo` across all registered projects.
//!
//! Tier 2 (`L2 Project Delta`):
//! - `<workspace>/.agents/CHARTER.md` Markdown body (project-unique development, evolution, bug attribution,
//!   and inbound gatekeeping rules; Delta-Only over `L1-A`).

use appsdk_table_engine::find_rule;
use ha_types::ConsoleAgentRole;
use serde::{Deserialize, Serialize};

/// 24-hour cooldown window (`<= 1/day`) for interactive charter exploration nudges.
pub const CHARTER_EXPLORE_COOLDOWN_MS: i64 = 24 * 60 * 60 * 1000;

/// Maximum L2 body character budget injected inline before truncation pointer.
pub const CHARTER_L2_INLINE_MAX_CHARS: usize = 3_200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CharterStatus {
    #[default]
    TemplateDefault,
    Customized,
    Muted,
}

// @table:protocols object=CharterStatusAlias module=charter_op dir=alias protocol=charter-status
pub const CHARTER_STATUS_ALIAS_TABLE: &[(&str, CharterStatus)] = &[
    ("template_default", CharterStatus::TemplateDefault),
    ("default", CharterStatus::TemplateDefault),
    ("template", CharterStatus::TemplateDefault),
    ("customized", CharterStatus::Customized),
    ("custom", CharterStatus::Customized),
    ("active", CharterStatus::Customized),
    ("muted", CharterStatus::Muted),
    ("silent", CharterStatus::Muted),
    ("manual_only", CharterStatus::Muted),
];

impl CharterStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TemplateDefault => "template_default",
            Self::Customized => "customized",
            Self::Muted => "muted",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        find_rule(CHARTER_STATUS_ALIAS_TABLE, |row| row.0 == normalized.as_str())
            .expect("CHARTER_STATUS_ALIAS_TABLE aliases must be unique")
            .map(|row| row.1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CrossProjectSyncMode {
    #[default]
    ManualConfirm,
    AutoTicketAndRegression,
}

// @table:protocols object=CrossProjectSyncModeAlias module=charter_op dir=alias protocol=cross-project-sync-mode
const CROSS_PROJECT_SYNC_MODE_ALIAS_TABLE: &[(&str, CrossProjectSyncMode)] = &[
    ("manual_confirm", CrossProjectSyncMode::ManualConfirm),
    ("manual", CrossProjectSyncMode::ManualConfirm),
    ("auto_ticket_and_regression", CrossProjectSyncMode::AutoTicketAndRegression),
    ("auto", CrossProjectSyncMode::AutoTicketAndRegression),
];

impl CrossProjectSyncMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ManualConfirm => "manual_confirm",
            Self::AutoTicketAndRegression => "auto_ticket_and_regression",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        find_rule(CROSS_PROJECT_SYNC_MODE_ALIAS_TABLE, |row| row.0 == normalized.as_str())
            .expect("CROSS_PROJECT_SYNC_MODE_ALIAS_TABLE aliases must be unique")
            .map(|row| row.1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStopPolicy {
    #[default]
    CandidateBranchOrPr,
    AutoCloseWhenGatesGreen,
}

// @table:protocols object=DeliveryStopPolicyAlias module=charter_op dir=alias protocol=delivery-stop-policy
const DELIVERY_STOP_POLICY_ALIAS_TABLE: &[(&str, DeliveryStopPolicy)] = &[
    ("candidate_branch_or_pr", DeliveryStopPolicy::CandidateBranchOrPr),
    ("pr", DeliveryStopPolicy::CandidateBranchOrPr),
    ("candidate", DeliveryStopPolicy::CandidateBranchOrPr),
    ("auto_close_when_gates_green", DeliveryStopPolicy::AutoCloseWhenGatesGreen),
    ("auto_close", DeliveryStopPolicy::AutoCloseWhenGatesGreen),
    ("auto_merge", DeliveryStopPolicy::AutoCloseWhenGatesGreen),
];

impl DeliveryStopPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CandidateBranchOrPr => "candidate_branch_or_pr",
            Self::AutoCloseWhenGatesGreen => "auto_close_when_gates_green",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        find_rule(DELIVERY_STOP_POLICY_ALIAS_TABLE, |row| row.0 == normalized.as_str())
            .expect("DELIVERY_STOP_POLICY_ALIAS_TABLE aliases must be unique")
            .map(|row| row.1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CharterAutonomyProfile {
    /// SSOT synced with `ProjectNode::auto_audit_enabled`.
    pub auto_discover_bugs: bool,
    /// SSOT synced with `ProjectNode::auto_dispatch_bugs_enabled`.
    pub auto_heal_bugs: bool,
    pub cross_project_sync: CrossProjectSyncMode,
    pub delivery_stop: DeliveryStopPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCharterCard {
    pub project_id: String,
    pub project_name: String,
    pub charter_status: CharterStatus,
    pub summary: String,
    pub non_goals: Vec<String>,
    pub exports: Vec<String>,
    pub upstreams: Vec<String>,
    pub downstreams: Vec<String>,
    pub inbound_gate: String,
    pub autonomy: CharterAutonomyProfile,
    pub last_explore_prompt_at_ms: Option<i64>,
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCharterDoc {
    pub card: ProjectCharterCard,
    pub body_l2: String,
}

#[derive(Debug, Clone, Default)]
pub struct CharterPatchInput {
    pub charter_status: Option<CharterStatus>,
    pub summary: Option<String>,
    pub non_goals: Option<Vec<String>>,
    pub exports: Option<Vec<String>>,
    pub upstreams: Option<Vec<String>>,
    pub downstreams: Option<Vec<String>>,
    pub inbound_gate: Option<String>,
    pub auto_discover_bugs: Option<bool>,
    pub auto_heal_bugs: Option<bool>,
    pub cross_project_sync: Option<CrossProjectSyncMode>,
    pub delivery_stop: Option<DeliveryStopPolicy>,
    pub body_l2: Option<String>,
    pub stamp_explore_prompt_at_ms: Option<i64>,
    pub updated_by: Option<String>,
}

// ---------------------------------------------------------------------------
// 1. Declarative Dual-Authority Mutation Table (`@table:decisions`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharterMutationVerdict {
    Allow,
    DenySubagent,
    DenyRedlineWeakeningRequiresHuman,
    DenyBaseCharterCeoOnly,
    DenyCrossProjectWrite,
    DenyRoleReadOnly,
}

impl CharterMutationVerdict {
    pub fn denial_reason(self) -> Option<&'static str> {
        match self {
            Self::Allow => None,
            Self::DenySubagent => Some(
                "宪章权限拒绝：叶节点或子任务（Worker/Reviewer/Auditor）无权直接修改协作宪章，请通过 escalate.op(action=\"ask_agent\") 向本域 Explicit 提议。",
            ),
            Self::DenyRedlineWeakeningRequiresHuman => Some(
                "宪章防自降红线门禁：削弱既有架构/安全/测试硬红线（mutationKind=\"weaken_redline\"）必须先经 ask.user 获得用户明确批准并传 humanApproved=true。",
            ),
            Self::DenyBaseCharterCeoOnly => Some(
                "宪章分层权限拒绝：L1 全局基础宪章（scope=\"base\"）仅允许 global:ceo 修改；项目 Manager 仅维护本项目的 L1 名片与 L2 独立规则。",
            ),
            Self::DenyCrossProjectWrite => Some(
                "跨项目主权隔离拒绝：项目 Explicit 仅允许更新本项目自身的 .agents/CHARTER.md，严禁跨项目改写兄弟项目宪章。",
            ),
            Self::DenyRoleReadOnly => Some(
                "宪章权限拒绝：仅 global:ceo 与目标项目主会话（Explicit / TechMaster）拥有宪章写入权；后台角色只读遵守。",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharterMutationAuthFacts {
    pub is_subagent: bool,
    pub actor_is_ceo: bool,
    pub actor_is_explicit: bool,
    pub target_is_base: bool,
    pub targets_own_project: bool,
    pub weakens_redline_unapproved: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct CharterMutationAuthRule {
    pub is_subagent: Option<bool>,
    pub weakens_redline_unapproved: Option<bool>,
    pub actor_is_ceo: Option<bool>,
    pub actor_is_explicit: Option<bool>,
    pub target_is_base: Option<bool>,
    pub targets_own_project: Option<bool>,
    pub verdict: CharterMutationVerdict,
}

// @table:decisions object=CharterMutationAuth module=charter_op
pub const CHARTER_MUTATION_AUTH_TABLE: &[CharterMutationAuthRule] = &[
    CharterMutationAuthRule {
        is_subagent: Some(true),
        weakens_redline_unapproved: None,
        actor_is_ceo: None,
        actor_is_explicit: None,
        target_is_base: None,
        targets_own_project: None,
        verdict: CharterMutationVerdict::DenySubagent,
    },
    CharterMutationAuthRule {
        is_subagent: Some(false),
        weakens_redline_unapproved: Some(true),
        actor_is_ceo: Some(false),
        actor_is_explicit: None,
        target_is_base: None,
        targets_own_project: None,
        verdict: CharterMutationVerdict::DenyRedlineWeakeningRequiresHuman,
    },
    CharterMutationAuthRule {
        is_subagent: Some(false),
        weakens_redline_unapproved: None,
        actor_is_ceo: Some(true),
        actor_is_explicit: None,
        target_is_base: None,
        targets_own_project: None,
        verdict: CharterMutationVerdict::Allow,
    },
    CharterMutationAuthRule {
        is_subagent: Some(false),
        weakens_redline_unapproved: Some(false),
        actor_is_ceo: Some(false),
        actor_is_explicit: Some(true),
        target_is_base: Some(true),
        targets_own_project: None,
        verdict: CharterMutationVerdict::DenyBaseCharterCeoOnly,
    },
    CharterMutationAuthRule {
        is_subagent: Some(false),
        weakens_redline_unapproved: Some(false),
        actor_is_ceo: Some(false),
        actor_is_explicit: Some(true),
        target_is_base: Some(false),
        targets_own_project: Some(true),
        verdict: CharterMutationVerdict::Allow,
    },
    CharterMutationAuthRule {
        is_subagent: Some(false),
        weakens_redline_unapproved: Some(false),
        actor_is_ceo: Some(false),
        actor_is_explicit: Some(true),
        target_is_base: Some(false),
        targets_own_project: Some(false),
        verdict: CharterMutationVerdict::DenyCrossProjectWrite,
    },
    CharterMutationAuthRule {
        is_subagent: Some(false),
        weakens_redline_unapproved: None,
        actor_is_ceo: Some(false),
        actor_is_explicit: Some(false),
        target_is_base: None,
        targets_own_project: None,
        verdict: CharterMutationVerdict::DenyRoleReadOnly,
    },
];

pub fn evaluate_charter_mutation_auth(facts: CharterMutationAuthFacts) -> CharterMutationVerdict {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    find_rule(CHARTER_MUTATION_AUTH_TABLE, |r| {
        m(r.is_subagent, facts.is_subagent)
            && m(r.weakens_redline_unapproved, facts.weakens_redline_unapproved)
            && m(r.actor_is_ceo, facts.actor_is_ceo)
            && m(r.actor_is_explicit, facts.actor_is_explicit)
            && m(r.target_is_base, facts.target_is_base)
            && m(r.targets_own_project, facts.targets_own_project)
    })
    .ok()
    .flatten()
    .map_or(CharterMutationVerdict::DenyRoleReadOnly, |r| r.verdict)
}

// ---------------------------------------------------------------------------
// 2. Declarative `<= 1/24h` Exploration Cooldown Table (`@table:decisions`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct CharterExploreCooldownRule {
    pub is_explicit_project_manager: Option<bool>,
    pub status: Option<CharterStatus>,
    pub cooldown_elapsed: Option<bool>,
    pub emit_nudge: bool,
}

// @table:decisions object=CharterExploreCooldown module=charter_op
pub const CHARTER_EXPLORE_COOLDOWN_TABLE: &[CharterExploreCooldownRule] = &[
    CharterExploreCooldownRule {
        is_explicit_project_manager: Some(false),
        status: None,
        cooldown_elapsed: None,
        emit_nudge: false,
    },
    CharterExploreCooldownRule {
        is_explicit_project_manager: Some(true),
        status: Some(CharterStatus::Customized),
        cooldown_elapsed: None,
        emit_nudge: false,
    },
    CharterExploreCooldownRule {
        is_explicit_project_manager: Some(true),
        status: Some(CharterStatus::Muted),
        cooldown_elapsed: None,
        emit_nudge: false,
    },
    CharterExploreCooldownRule {
        is_explicit_project_manager: Some(true),
        status: Some(CharterStatus::TemplateDefault),
        cooldown_elapsed: Some(false),
        emit_nudge: false,
    },
    CharterExploreCooldownRule {
        is_explicit_project_manager: Some(true),
        status: Some(CharterStatus::TemplateDefault),
        cooldown_elapsed: Some(true),
        emit_nudge: true,
    },
];

pub fn should_emit_charter_explore_nudge(
    role: ConsoleAgentRole,
    is_concrete_project: bool,
    status: CharterStatus,
    last_prompt_at_ms: Option<i64>,
    now_ms: i64,
) -> bool {
    let is_explicit_mgr = role == ConsoleAgentRole::Explicit && is_concrete_project;
    let cooldown_elapsed = match last_prompt_at_ms {
        None => true,
        Some(ts) => now_ms.saturating_sub(ts) >= CHARTER_EXPLORE_COOLDOWN_MS,
    };
    find_rule(CHARTER_EXPLORE_COOLDOWN_TABLE, |r| {
        r.is_explicit_project_manager.is_none_or(|v| v == is_explicit_mgr)
            && r.status.is_none_or(|s| s == status)
            && r.cooldown_elapsed.is_none_or(|c| c == cooldown_elapsed)
    })
    .ok()
    .flatten()
    .is_some_and(|r| r.emit_nudge)
}

// ---------------------------------------------------------------------------
// 3. Declarative Progressive Disclosure Visibility Table (`@table:decisions`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct CharterContextVisibilityRow {
    pub role: ConsoleAgentRole,
    pub include_l1_base: bool,
    pub include_l1_cards_directory: bool,
    pub include_own_l2_body: bool,
    pub allow_explore_nudge: bool,
}

// @table:decisions object=CharterContextVisibility module=charter_op
pub const CHARTER_CONTEXT_VISIBILITY_TABLE: &[CharterContextVisibilityRow] = &[
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::Ceo,
        include_l1_base: true,
        include_l1_cards_directory: true,
        include_own_l2_body: false,
        allow_explore_nudge: false,
    },
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::Explicit,
        include_l1_base: true,
        include_l1_cards_directory: true,
        include_own_l2_body: true,
        allow_explore_nudge: true,
    },
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::Implicit,
        include_l1_base: false,
        include_l1_cards_directory: false,
        include_own_l2_body: true,
        allow_explore_nudge: false,
    },
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::TechMaster,
        include_l1_base: false,
        include_l1_cards_directory: false,
        include_own_l2_body: true,
        allow_explore_nudge: false,
    },
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::Auditor,
        include_l1_base: false,
        include_l1_cards_directory: false,
        include_own_l2_body: true,
        allow_explore_nudge: false,
    },
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::Patrol,
        include_l1_base: false,
        include_l1_cards_directory: true,
        include_own_l2_body: false,
        allow_explore_nudge: false,
    },
    CharterContextVisibilityRow {
        role: ConsoleAgentRole::Memory,
        include_l1_base: false,
        include_l1_cards_directory: false,
        include_own_l2_body: false,
        allow_explore_nudge: false,
    },
];

pub fn lookup_charter_context_visibility(role: ConsoleAgentRole) -> CharterContextVisibilityRow {
    find_rule(CHARTER_CONTEXT_VISIBILITY_TABLE, |r| r.role == role)
        .ok()
        .flatten()
        .copied()
        .unwrap_or(CharterContextVisibilityRow {
            role,
            include_l1_base: false,
            include_l1_cards_directory: false,
            include_own_l2_body: false,
            allow_explore_nudge: false,
        })
}

// ---------------------------------------------------------------------------
// 4. Declarative Spontaneous Cross-Project Sync & Delivery Stop Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharterCrossSyncAction {
    SkipNoDownstreams,
    SkipInternalOnly,
    ConfirmBeforeDownstreamTickets,
    AutoDispatchDownstreamTickets,
}

#[derive(Debug, Clone, Copy)]
pub struct CharterCrossSyncDecisionRule {
    pub has_downstreams: Option<bool>,
    pub exports_changed: Option<bool>,
    pub mode: Option<CrossProjectSyncMode>,
    pub action: CharterCrossSyncAction,
}

// @table:decisions object=CharterCrossSyncDecision module=charter_op
pub const CHARTER_CROSS_SYNC_DECISION_TABLE: &[CharterCrossSyncDecisionRule] = &[
    CharterCrossSyncDecisionRule {
        has_downstreams: Some(false),
        exports_changed: None,
        mode: None,
        action: CharterCrossSyncAction::SkipNoDownstreams,
    },
    CharterCrossSyncDecisionRule {
        has_downstreams: Some(true),
        exports_changed: Some(false),
        mode: None,
        action: CharterCrossSyncAction::SkipInternalOnly,
    },
    CharterCrossSyncDecisionRule {
        has_downstreams: Some(true),
        exports_changed: Some(true),
        mode: Some(CrossProjectSyncMode::ManualConfirm),
        action: CharterCrossSyncAction::ConfirmBeforeDownstreamTickets,
    },
    CharterCrossSyncDecisionRule {
        has_downstreams: Some(true),
        exports_changed: Some(true),
        mode: Some(CrossProjectSyncMode::AutoTicketAndRegression),
        action: CharterCrossSyncAction::AutoDispatchDownstreamTickets,
    },
];

pub fn evaluate_charter_cross_sync_action(
    has_downstreams: bool,
    exports_changed: bool,
    mode: CrossProjectSyncMode,
) -> CharterCrossSyncAction {
    find_rule(CHARTER_CROSS_SYNC_DECISION_TABLE, |r| {
        r.has_downstreams.is_none_or(|v| v == has_downstreams)
            && r.exports_changed.is_none_or(|v| v == exports_changed)
            && r.mode.is_none_or(|m| m == mode)
    })
    .ok()
    .flatten()
    .map_or(CharterCrossSyncAction::SkipNoDownstreams, |r| r.action)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharterDeliveryStopAction {
    HoldForRemediation,
    StopAtCandidateBranchOrPr,
    AutoSettleAndClose,
}

#[derive(Debug, Clone, Copy)]
pub struct CharterDeliveryStopDecisionRule {
    pub gates_and_review_green: Option<bool>,
    pub policy: Option<DeliveryStopPolicy>,
    pub action: CharterDeliveryStopAction,
}

// @table:decisions object=CharterDeliveryStopDecision module=charter_op
pub const CHARTER_DELIVERY_STOP_DECISION_TABLE: &[CharterDeliveryStopDecisionRule] = &[
    CharterDeliveryStopDecisionRule {
        gates_and_review_green: Some(false),
        policy: None,
        action: CharterDeliveryStopAction::HoldForRemediation,
    },
    CharterDeliveryStopDecisionRule {
        gates_and_review_green: Some(true),
        policy: Some(DeliveryStopPolicy::CandidateBranchOrPr),
        action: CharterDeliveryStopAction::StopAtCandidateBranchOrPr,
    },
    CharterDeliveryStopDecisionRule {
        gates_and_review_green: Some(true),
        policy: Some(DeliveryStopPolicy::AutoCloseWhenGatesGreen),
        action: CharterDeliveryStopAction::AutoSettleAndClose,
    },
];

pub fn evaluate_charter_delivery_stop(
    policy: DeliveryStopPolicy,
    gates_and_review_green: bool,
) -> CharterDeliveryStopAction {
    find_rule(CHARTER_DELIVERY_STOP_DECISION_TABLE, |r| {
        r.gates_and_review_green
            .is_none_or(|v| v == gates_and_review_green)
            && r.policy.is_none_or(|p| p == policy)
    })
    .ok()
    .flatten()
    .map_or(CharterDeliveryStopAction::StopAtCandidateBranchOrPr, |r| {
        r.action
    })
}

pub fn is_charter_explore_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("charter")
        || trimmed.contains("宪章")
        || trimmed.contains("协作规则")
        || trimmed.contains("项目规则")
        || trimmed.contains("专属规则")
        || trimmed.contains("开发规范")
        || trimmed.contains("边界规则")
}

pub fn normalize_project_display_stem<'a>(project_id: &'a str, project_name: &'a str) -> &'a str {
    let raw = if project_name.trim().is_empty() {
        project_id.trim()
    } else {
        project_name.trim()
    };
    for suffix in [" 项目", " project", " Project"] {
        if let Some(stripped) = raw.strip_suffix(suffix) {
            let clean = stripped.trim();
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    raw
}

// ---------------------------------------------------------------------------
// 5. Default Template, Parser, Serializer & Progressive Context Renderer
// ---------------------------------------------------------------------------

pub fn build_default_project_charter(
    project_id: &str,
    project_name: &str,
    auto_discover_bugs: bool,
    auto_heal_bugs: bool,
) -> ProjectCharterDoc {
    let display_name = if project_name.trim().is_empty() {
        project_id
    } else {
        project_name.trim()
    };
    let stem = normalize_project_display_stem(project_id, display_name);
    let card = ProjectCharterCard {
        project_id: project_id.to_string(),
        project_name: display_name.to_string(),
        charter_status: CharterStatus::TemplateDefault,
        summary: format!("{stem} autonomous bounded context (pending co-created L2 specialization)."),
        non_goals: vec!["Out-of-scope domain logic belonging to peer repositories".to_string()],
        exports: Vec::new(),
        upstreams: Vec::new(),
        downstreams: Vec::new(),
        inbound_gate: "Require commit SHA, minimal reproduction or concrete contract use-case before accepting inbound Tickets.".to_string(),
        autonomy: CharterAutonomyProfile {
            auto_discover_bugs,
            auto_heal_bugs,
            cross_project_sync: CrossProjectSyncMode::ManualConfirm,
            delivery_stop: DeliveryStopPolicy::CandidateBranchOrPr,
        },
        last_explore_prompt_at_ms: None,
        updated_by: Some("system:bootstrap".to_string()),
    };
    let body_l2 = format!(
        "# {stem} — L2 Project Collaboration Charter\n\
\n\
## 1. Bounded Context & Development Gates\n\
- Enforce single-owner module boundaries and run project verification gates before delivery.\n\
- Reject cross-project requests that inject peer business special-cases into this repository.\n\
\n\
## 2. Contract Evolution Policy\n\
- Keep `exports`, `upstreams`, and `downstreams` synchronized via `tool.call(name=\"charter.update\", ...)` when public interfaces change.\n\
- Coordinate breaking contract modifications with `downstreams` prior to merge.\n\
\n\
## 3. Defect Attribution & Root-Cause Policy\n\
- Require deterministic reproduction and `file:line` root-cause evidence.\n\
- File upstream SLA Tickets for verified upstream defects rather than landing local band-aid fallbacks.\n\
\n\
## 4. Inbound Collaboration Triage\n\
- Adjudicate every inbound Ticket via `Accept`, `Counter-Propose`, `Bounce`, or `Reject` before spawning Swarm Workers."
    );
    ProjectCharterDoc { card, body_l2 }
}

fn format_json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s.replace('"', "'")))
}

fn format_json_list(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_string())
}

pub fn serialize_project_charter_md(doc: &ProjectCharterDoc) -> String {
    let c = &doc.card;
    let last_prompt = c
        .last_explore_prompt_at_ms
        .map_or_else(|| "null".to_string(), |v| v.to_string());
    let updated_by = c
        .updated_by
        .as_deref()
        .map_or_else(|| "null".to_string(), format_json_str);
    format!(
        "---\nproject_id: {}\nproject_name: {}\ncharter_status: {}\nsummary: {}\nnon_goals: {}\nexports: {}\nupstreams: {}\ndownstreams: {}\ninbound_gate: {}\nauto_discover_bugs: {}\nauto_heal_bugs: {}\ncross_project_sync: {}\ndelivery_stop: {}\nlast_explore_prompt_at_ms: {}\nupdated_by: {}\n---\n\n{}\n",
        format_json_str(&c.project_id),
        format_json_str(&c.project_name),
        c.charter_status.as_str(),
        format_json_str(&c.summary),
        format_json_list(&c.non_goals),
        format_json_list(&c.exports),
        format_json_list(&c.upstreams),
        format_json_list(&c.downstreams),
        format_json_str(&c.inbound_gate),
        c.autonomy.auto_discover_bugs,
        c.autonomy.auto_heal_bugs,
        c.autonomy.cross_project_sync.as_str(),
        c.autonomy.delivery_stop.as_str(),
        last_prompt,
        updated_by,
        doc.body_l2.trim()
    )
}

fn parse_scalar_str(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(val) = serde_json::from_str::<String>(trimmed) {
        return val;
    }
    trimmed
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string()
}

fn parse_str_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if let Ok(list) = serde_json::from_str::<Vec<String>>(trimmed) {
        return list
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if inner.trim().is_empty() {
        return Vec::new();
    }
    inner
        .split(',')
        .map(parse_scalar_str)
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn parse_project_charter_md(
    raw: &str,
    fallback_project_id: &str,
    fallback_project_name: &str,
    fallback_auto_discover: bool,
    fallback_auto_heal: bool,
) -> ProjectCharterDoc {
    let mut doc = build_default_project_charter(
        fallback_project_id,
        fallback_project_name,
        fallback_auto_discover,
        fallback_auto_heal,
    );
    let trimmed = raw.trim_start();
    let Some(after_open) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n")) else {
        if !trimmed.is_empty() {
            doc.body_l2 = trimmed.to_string();
        }
        return doc;
    };
    let Some((fm_block, rest)) = after_open
        .split_once("\n---\n")
        .or_else(|| after_open.split_once("\r\n---\r\n"))
        .or_else(|| after_open.split_once("\n---"))
    else {
        doc.body_l2 = trimmed.to_string();
        return doc;
    };

    for line in fm_block.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "project_id" => {
                let s = parse_scalar_str(val);
                if !s.is_empty() {
                    doc.card.project_id = s;
                }
            }
            "project_name" => {
                let s = parse_scalar_str(val);
                if !s.is_empty() {
                    doc.card.project_name = s;
                }
            }
            "charter_status" => {
                if let Some(st) = CharterStatus::parse_str(&parse_scalar_str(val)) {
                    doc.card.charter_status = st;
                }
            }
            "summary" => doc.card.summary = parse_scalar_str(val),
            "non_goals" => doc.card.non_goals = parse_str_list(val),
            "exports" => doc.card.exports = parse_str_list(val),
            "upstreams" => doc.card.upstreams = parse_str_list(val),
            "downstreams" => doc.card.downstreams = parse_str_list(val),
            "inbound_gate" => doc.card.inbound_gate = parse_scalar_str(val),
            "auto_discover_bugs" => {
                if let Ok(b) = val.parse::<bool>() {
                    doc.card.autonomy.auto_discover_bugs = b;
                }
            }
            "auto_heal_bugs" => {
                if let Ok(b) = val.parse::<bool>() {
                    doc.card.autonomy.auto_heal_bugs = b;
                }
            }
            "cross_project_sync" => {
                if let Some(m) = CrossProjectSyncMode::parse_str(&parse_scalar_str(val)) {
                    doc.card.autonomy.cross_project_sync = m;
                }
            }
            "delivery_stop" => {
                if let Some(d) = DeliveryStopPolicy::parse_str(&parse_scalar_str(val)) {
                    doc.card.autonomy.delivery_stop = d;
                }
            }
            "last_explore_prompt_at_ms" => {
                doc.card.last_explore_prompt_at_ms = if val == "null" || val.is_empty() {
                    None
                } else {
                    val.parse::<i64>().ok()
                };
            }
            "updated_by" => {
                doc.card.updated_by = if val == "null" || val.is_empty() {
                    None
                } else {
                    Some(parse_scalar_str(val))
                };
            }
            _ => {}
        }
    }

    let clean_body = rest.trim();
    if !clean_body.is_empty() {
        doc.body_l2 = clean_body.to_string();
    }
    doc
}

pub fn apply_charter_patch(doc: &mut ProjectCharterDoc, patch: CharterPatchInput) {
    let mut substantive_rule_change = false;
    if let Some(summary) = patch.summary {
        doc.card.summary = summary.trim().to_string();
        substantive_rule_change = true;
    }
    if let Some(ng) = patch.non_goals {
        doc.card.non_goals = ng;
        substantive_rule_change = true;
    }
    if let Some(ex) = patch.exports {
        doc.card.exports = ex;
        substantive_rule_change = true;
    }
    if let Some(up) = patch.upstreams {
        doc.card.upstreams = up;
        substantive_rule_change = true;
    }
    if let Some(down) = patch.downstreams {
        doc.card.downstreams = down;
        substantive_rule_change = true;
    }
    if let Some(gate) = patch.inbound_gate {
        doc.card.inbound_gate = gate.trim().to_string();
        substantive_rule_change = true;
    }
    if let Some(ad) = patch.auto_discover_bugs {
        doc.card.autonomy.auto_discover_bugs = ad;
    }
    if let Some(ah) = patch.auto_heal_bugs {
        doc.card.autonomy.auto_heal_bugs = ah;
    }
    if let Some(sync) = patch.cross_project_sync {
        doc.card.autonomy.cross_project_sync = sync;
    }
    if let Some(stop) = patch.delivery_stop {
        doc.card.autonomy.delivery_stop = stop;
    }
    if let Some(body) = patch.body_l2 {
        let trimmed = body.trim();
        if !trimmed.is_empty() {
            doc.body_l2 = trimmed.to_string();
            substantive_rule_change = true;
        }
    }
    if let Some(st) = patch.charter_status {
        doc.card.charter_status = st;
    } else if substantive_rule_change && doc.card.charter_status == CharterStatus::TemplateDefault {
        doc.card.charter_status = CharterStatus::Customized;
    }
    if let Some(ts) = patch.stamp_explore_prompt_at_ms {
        doc.card.last_explore_prompt_at_ms = Some(ts);
    }
    if let Some(actor) = patch.updated_by {
        doc.card.updated_by = Some(actor);
    }
}

pub fn format_l1_cards_directory(cards: &[ProjectCharterCard]) -> Option<String> {
    if cards.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(cards.len() + 3);
    lines.push("# 跨项目 L1 主权名片与自治状态目录 (Sovereign Charter Directory)".to_string());
    lines.push(
        "（仅走 `<projectId>:explicit` SLA Ticket 协作；通过 `tool.call(name=\"charter.read\"|\"charter.update\", ...)` 按权限读取/演进）"
            .to_string(),
    );
    for c in cards {
        let exports = if c.exports.is_empty() {
            "none".to_string()
        } else {
            c.exports.join(", ")
        };
        let upstreams = if c.upstreams.is_empty() {
            "none".to_string()
        } else {
            c.upstreams.join(", ")
        };
        let downstreams = if c.downstreams.is_empty() {
            "none".to_string()
        } else {
            c.downstreams.join(", ")
        };
        lines.push(format!(
            "- `{}` ({}) [status={} | autoDiscover={} | autoHeal={} | crossSync={} | stop={}]: {}\n  exports=[{}] | upstreams=[{}] | downstreams=[{}] | inboundGate=\"{}\"",
            c.project_id,
            c.project_name,
            c.charter_status.as_str(),
            c.autonomy.auto_discover_bugs,
            c.autonomy.auto_heal_bugs,
            c.autonomy.cross_project_sync.as_str(),
            c.autonomy.delivery_stop.as_str(),
            c.summary,
            exports,
            upstreams,
            downstreams,
            c.inbound_gate
        ));
    }
    Some(lines.join("\n"))
}

pub fn render_charter_context_section(
    role: ConsoleAgentRole,
    base_charter_path: &str,
    base_charter_md: &str,
    all_cards: &[ProjectCharterCard],
    own_project_doc: Option<(&str, &ProjectCharterDoc)>,
    emit_explore_nudge: bool,
) -> Option<String> {
    let vis = lookup_charter_context_visibility(role);
    let mut blocks = Vec::new();

    if vis.include_l1_base && !base_charter_md.trim().is_empty() {
        blocks.push(format!(
            "# L1 全局基础协作宪章 (base_charter.md)\n路径：`{base_charter_path}`\n\n{}",
            base_charter_md.trim()
        ));
    }

    if vis.include_l1_cards_directory {
        if let Some(dir_block) = format_l1_cards_directory(all_cards) {
            blocks.push(dir_block);
        }
    }

    if vis.include_own_l2_body {
        if let Some((charter_path, doc)) = own_project_doc {
            let c = &doc.card;
            let list_or_none = |items: &[String]| {
                if items.is_empty() {
                    "none".to_string()
                } else {
                    items.join(", ")
                }
            };
            let body = doc.body_l2.trim();
            let char_count = body.chars().count();
            let clipped: String = body.chars().take(CHARTER_L2_INLINE_MAX_CHARS).collect();
            let mut l2_block = format!(
                "# 本项目 L2 独立协作宪章 (.agents/CHARTER.md)\n路径：`{charter_path}`（status=`{}` | autoDiscover=`{}` | autoHeal=`{}` | crossSync=`{}` | deliveryStop=`{}`；本域 Explicit/TechMaster 可经 `tool.call(name=\"charter.update\", ...)` 自主维护）\n主权边界：summary=\"{}\" | nonGoals=[{}] | exports=[{}] | upstreams=[{}] | downstreams=[{}] | inboundGate=\"{}\"",
                c.charter_status.as_str(),
                c.autonomy.auto_discover_bugs,
                c.autonomy.auto_heal_bugs,
                c.autonomy.cross_project_sync.as_str(),
                c.autonomy.delivery_stop.as_str(),
                c.summary,
                list_or_none(&c.non_goals),
                list_or_none(&c.exports),
                list_or_none(&c.upstreams),
                list_or_none(&c.downstreams),
                c.inbound_gate,
            );
            if !clipped.is_empty() {
                l2_block.push_str("\n\n");
                l2_block.push_str(&clipped);
            }
            if char_count > CHARTER_L2_INLINE_MAX_CHARS {
                l2_block.push_str(&format!(
                    "\n\n[CHARTER.md 已按预算截断；完整内容请用 `read_file(path=\"{charter_path}\")` 查看]"
                ));
            }
            match evaluate_charter_cross_sync_action(
                !c.downstreams.is_empty(),
                true,
                c.autonomy.cross_project_sync,
            ) {
                CharterCrossSyncAction::AutoDispatchDownstreamTickets => {
                    l2_block.push_str(&format!(
                        "\n\n<charter-cross-sync-policy mode=\"auto_ticket_and_regression\" downstreams=\"{}\" stop=\"{}\">\n自发跨项目契约同步已启用：凡本次改动触及 `exports` 公共接口/契约，结单前必须由本域 Explicit 自发向各下游 `<downstreamId>:explicit` 创建 `ledger.op(action=\"ticket_create\")` 契约联调单（无需等待用户要求）；终验全绿后按 `deliveryStop={}` 收口。\n</charter-cross-sync-policy>",
                        c.downstreams.join(","),
                        c.autonomy.delivery_stop.as_str(),
                        c.autonomy.delivery_stop.as_str(),
                    ));
                }
                CharterCrossSyncAction::ConfirmBeforeDownstreamTickets => {
                    l2_block.push_str(&format!(
                        "\n\n<charter-cross-sync-policy mode=\"manual_confirm\" downstreams=\"{}\" stop=\"{}\">\n凡本次改动触及 `exports` 公共接口/契约，本域 Explicit 须在交付总结中列出受影响的 `downstreams` 并先向用户确认是否派发跨项目 SLA Ticket；终验全绿后按 `deliveryStop={}` 收口。\n</charter-cross-sync-policy>",
                        c.downstreams.join(","),
                        c.autonomy.delivery_stop.as_str(),
                        c.autonomy.delivery_stop.as_str(),
                    ));
                }
                CharterCrossSyncAction::SkipNoDownstreams
                | CharterCrossSyncAction::SkipInternalOnly => {}
            }
            blocks.push(l2_block);
        }
    }

    if vis.allow_explore_nudge && emit_explore_nudge {
        if let Some((charter_path, doc)) = own_project_doc {
            blocks.push(format!(
                "<charter-exploration-nudge projectId=\"{}\" path=\"{charter_path}\" frequency=\"max_once_per_24h\">\n本项目当前使用默认协作宪章模板（`charter_status=template_default`），且今日尚未提醒。请先正常完成并收口用户当前核心诉求（勿因宪章提醒把已完成任务挂起为 `ask.user` 阻塞态）；仅在收尾回复（`task.op(action=\"close\", userReply=...)` / `turn.end(userSummary=...)` / `user.reply`）末尾附一句轻量询问：是否需要一起定制本项目的专属协作宪章（开发边界与 Non-Goals、演进契约、解 Bug 归因与自治开关）。待用户下一轮确认同意后，再按 `grill-me` 通过 `ask.user` 逐项定规并调 `tool.call(name=\"charter.update\", arguments={{\"charterStatus\":\"customized\", ...}})` 落盘；若用户明确永久不再提醒，调 `charter.update` 设 `charterStatus=\"muted\"`。\n</charter-exploration-nudge>",
                doc.card.project_id
            ));
        }
    }

    if blocks.is_empty() {
        None
    } else {
        Some(blocks.join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charter_roundtrip_and_patch_promote_template_to_customized() {
        let mut doc = build_default_project_charter("proj-zterm", "ZTerm", false, false);
        assert_eq!(doc.card.charter_status, CharterStatus::TemplateDefault);

        apply_charter_patch(
            &mut doc,
            CharterPatchInput {
                summary: Some("Terminal & cross-machine transport daemon.".to_string()),
                non_goals: Some(vec!["Speech ASR segmentation".to_string()]),
                exports: Some(vec!["/v1/transport/*".to_string()]),
                downstreams: Some(vec!["evo-audio-input".to_string()]),
                auto_discover_bugs: Some(true),
                auto_heal_bugs: Some(true),
                cross_project_sync: Some(CrossProjectSyncMode::AutoTicketAndRegression),
                updated_by: Some("proj-zterm:explicit".to_string()),
                ..Default::default()
            },
        );
        assert_eq!(doc.card.charter_status, CharterStatus::Customized);
        let md = serialize_project_charter_md(&doc);
        let parsed = parse_project_charter_md(&md, "proj-zterm", "ZTerm", false, false);
        assert_eq!(parsed.card, doc.card);
        assert_eq!(parsed.body_l2, doc.body_l2);
    }

    #[test]
    fn dual_authority_charter_mutation_table_enforces_scope_and_redline_guard() {
        // CEO can mutate base and any project
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: false,
                actor_is_ceo: true,
                actor_is_explicit: false,
                target_is_base: true,
                targets_own_project: false,
                weakens_redline_unapproved: false,
            }),
            CharterMutationVerdict::Allow
        );
        // Project Explicit can mutate own project
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: false,
                actor_is_ceo: false,
                actor_is_explicit: true,
                target_is_base: false,
                targets_own_project: true,
                weakens_redline_unapproved: false,
            }),
            CharterMutationVerdict::Allow
        );
        // Project Explicit blocked from mutating peer project, base charter, or unapproved redline weakening
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: false,
                actor_is_ceo: false,
                actor_is_explicit: true,
                target_is_base: false,
                targets_own_project: false,
                weakens_redline_unapproved: false,
            }),
            CharterMutationVerdict::DenyCrossProjectWrite
        );
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: false,
                actor_is_ceo: false,
                actor_is_explicit: true,
                target_is_base: true,
                targets_own_project: true,
                weakens_redline_unapproved: false,
            }),
            CharterMutationVerdict::DenyBaseCharterCeoOnly
        );
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: false,
                actor_is_ceo: false,
                actor_is_explicit: true,
                target_is_base: false,
                targets_own_project: true,
                weakens_redline_unapproved: true,
            }),
            CharterMutationVerdict::DenyRedlineWeakeningRequiresHuman
        );
        // Subagents and Implicit denied
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: true,
                actor_is_ceo: false,
                actor_is_explicit: true,
                target_is_base: false,
                targets_own_project: true,
                weakens_redline_unapproved: false,
            }),
            CharterMutationVerdict::DenySubagent
        );
        assert_eq!(
            evaluate_charter_mutation_auth(CharterMutationAuthFacts {
                is_subagent: false,
                actor_is_ceo: false,
                actor_is_explicit: false,
                target_is_base: false,
                targets_own_project: true,
                weakens_redline_unapproved: false,
            }),
            CharterMutationVerdict::DenyRoleReadOnly
        );
    }

    #[test]
    fn explore_cooldown_table_caps_nudge_to_once_per_24h_on_template_default() {
        let now = 1_700_000_000_000i64;
        assert!(should_emit_charter_explore_nudge(
            ConsoleAgentRole::Explicit,
            true,
            CharterStatus::TemplateDefault,
            None,
            now
        ));
        assert!(!should_emit_charter_explore_nudge(
            ConsoleAgentRole::Explicit,
            true,
            CharterStatus::TemplateDefault,
            Some(now - CHARTER_EXPLORE_COOLDOWN_MS + 1),
            now
        ));
        assert!(should_emit_charter_explore_nudge(
            ConsoleAgentRole::Explicit,
            true,
            CharterStatus::TemplateDefault,
            Some(now - CHARTER_EXPLORE_COOLDOWN_MS),
            now
        ));
        assert!(!should_emit_charter_explore_nudge(
            ConsoleAgentRole::Explicit,
            true,
            CharterStatus::Customized,
            None,
            now
        ));
        assert!(!should_emit_charter_explore_nudge(
            ConsoleAgentRole::Explicit,
            true,
            CharterStatus::Muted,
            None,
            now
        ));
        assert!(!should_emit_charter_explore_nudge(
            ConsoleAgentRole::Ceo,
            false,
            CharterStatus::TemplateDefault,
            None,
            now
        ));
    }

    #[test]
    fn implicit_and_reviewer_projection_includes_l1_card_cross_sync_and_deduped_stem() {
        let mut doc = build_default_project_charter("proj-ha", "humanagent 项目", true, false);
        assert!(
            doc.body_l2.starts_with("# humanagent — L2 Project Collaboration Charter"),
            "duplicate trailing `项目` must be stripped in L2 heading: {}",
            doc.body_l2
        );
        assert!(
            doc.card.summary.starts_with("humanagent autonomous bounded context"),
            "duplicate trailing `项目` must be stripped in default summary: {}",
            doc.card.summary
        );
        apply_charter_patch(
            &mut doc,
            CharterPatchInput {
                non_goals: Some(vec!["No UI business logic".to_string()]),
                exports: Some(vec!["ha-rpc/v2".to_string()]),
                downstreams: Some(vec!["proj-zterm".to_string()]),
                cross_project_sync: Some(CrossProjectSyncMode::AutoTicketAndRegression),
                delivery_stop: Some(DeliveryStopPolicy::AutoCloseWhenGatesGreen),
                ..Default::default()
            },
        );
        let rendered = render_charter_context_section(
            ConsoleAgentRole::Implicit,
            "",
            "",
            &[],
            Some(("/repo/.agents/CHARTER.md", &doc)),
            false,
        )
        .expect("Implicit/Reviewer charter projection");
        assert!(rendered.contains("nonGoals=[No UI business logic]"));
        assert!(rendered.contains("exports=[ha-rpc/v2]"));
        assert!(rendered.contains("downstreams=[proj-zterm]"));
        assert!(rendered.contains("deliveryStop=`auto_close_when_gates_green`"));
        assert!(rendered.contains(r#"<charter-cross-sync-policy mode="auto_ticket_and_regression""#));
        assert_eq!(
            evaluate_charter_delivery_stop(DeliveryStopPolicy::AutoCloseWhenGatesGreen, true),
            CharterDeliveryStopAction::AutoSettleAndClose
        );
        assert!(is_charter_explore_text("另外，需要一起定一下本项目的专属规则和开发规范吗？"));
    }
}
