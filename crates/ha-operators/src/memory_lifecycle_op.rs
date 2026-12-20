//! Single-Source Declarative Memory Lifecycle, Journal Fold, Independent Review & Reconcile Tables.
//!
//! Centralizes all pure decision tables, metadata specs, journal reducers, and markdown block
//! transformations for HumanAgent's two-layer memory system (`memory/{mod,approval,curation,reconcile,scan}.rs`).

use crate::fsm::{evaluate_memory_approval_transition, MemoryApprovalOp};
use ha_types::{
    ConsoleAgentRole, JournalEntry, MemoryEntry, MemoryReconcileConflict,
    MemoryReconcileRun, MemoryReviewAdvice, MemoryTargetScope, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// 1. Memory Scope Metadata Table (`MEMORY_SCOPE_SPEC_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryScopeSpecRow {
    pub scope: MemoryTargetScope,
    pub wire_code: &'static str,
    pub context_label: &'static str,
    pub grouped_label: &'static str,
    pub audit_label: &'static str,
    pub stored_fallback_title: &'static str,
    pub global_rel_file: Option<&'static str>,
    pub is_project_scoped: bool,
}

// @table:protocols object=MemoryScopeSpec module=memory_lifecycle_op dir=spec
pub const MEMORY_SCOPE_SPEC_TABLE: &[MemoryScopeSpecRow] = &[
    MemoryScopeSpecRow {
        scope: MemoryTargetScope::UserPreference,
        wire_code: "user_preference",
        context_label: "用户偏好",
        grouped_label: "用户喜好与偏好",
        audit_label: "用户偏好 (user_preference)",
        stored_fallback_title: "用户偏好与习惯画像",
        global_rel_file: Some("user-preferences.md"),
        is_project_scoped: false,
    },
    MemoryScopeSpecRow {
        scope: MemoryTargetScope::GlobalMemory,
        wire_code: "global_memory",
        context_label: "全局记忆",
        grouped_label: "全局记忆",
        audit_label: "全局记忆 (global_memory)",
        stored_fallback_title: "全局架构与工程记忆",
        global_rel_file: Some("global-memory.md"),
        is_project_scoped: false,
    },
    MemoryScopeSpecRow {
        scope: MemoryTargetScope::ProjectMemory,
        wire_code: "project_memory",
        context_label: "项目记忆",
        grouped_label: "项目记忆",
        audit_label: "项目记忆 (project_memory)",
        stored_fallback_title: "项目语义记忆文档",
        global_rel_file: None,
        is_project_scoped: true,
    },
    MemoryScopeSpecRow {
        scope: MemoryTargetScope::ErpSkill,
        wire_code: "erp_skill",
        context_label: "ERP 流程与 Skill 优化",
        grouped_label: "ERP 流程与 Skill 优化",
        audit_label: "ERP 流程与 Skill 优化 (erp_skill)",
        stored_fallback_title: "ERP 流程与 Skill 演进记录",
        global_rel_file: Some("erp-improvements.md"),
        is_project_scoped: false,
    },
];

pub fn lookup_memory_scope_spec(scope: MemoryTargetScope) -> &'static MemoryScopeSpecRow {
    appsdk_table_engine::find_rule(MEMORY_SCOPE_SPEC_TABLE, |r| r.scope == scope)
        .expect("MEMORY_SCOPE_SPEC_TABLE must have unique scopes")
        .expect("MEMORY_SCOPE_SPEC_TABLE covers every MemoryTargetScope variant")
}

pub fn lookup_memory_scope_by_wire(wire: &str) -> Option<&'static MemoryScopeSpecRow> {
    appsdk_table_engine::find_rule(MEMORY_SCOPE_SPEC_TABLE, |r| r.wire_code == wire)
        .expect("MEMORY_SCOPE_SPEC_TABLE must have unique wire codes")
}

pub fn sanitize_project_memory_stem(project_id: &str) -> String {
    project_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn resolve_memory_target_file_path(
    data_root: &Path,
    scope: MemoryTargetScope,
    project_id: Option<&str>,
) -> PathBuf {
    let root = data_root.join("memory");
    let spec = lookup_memory_scope_spec(scope);
    if let Some(rel) = spec.global_rel_file {
        root.join(rel)
    } else {
        let pid = project_id.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let safe = sanitize_project_memory_stem(pid);
        root.join("projects").join(format!("{safe}.md"))
    }
}

// ---------------------------------------------------------------------------
// 2. Meta-Reflection Detection Table (`META_REFLECTION_TITLE_PREFIX_TABLE`)
// ---------------------------------------------------------------------------

pub const META_REFLECTION_TITLE_PREFIX_TABLE: &[&str] =
    &["用户对记忆 Agent", "用户记忆筛选偏好"];

pub fn has_meta_reflection_title_prefix(title: &str) -> bool {
    let trimmed = title.trim();
    appsdk_table_engine::decide(&(META_REFLECTION_TITLE_PREFIX_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let prefix = *__r; {
        trimmed.starts_with(prefix)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

pub fn is_meta_reflection_proposal(
    task_creator_id: Option<&str>,
    is_meta_flag: bool,
    title: &str,
) -> bool {
    is_meta_flag
        || task_creator_id == Some("framework-memory-auditor")
        || has_meta_reflection_title_prefix(title)
}

// ---------------------------------------------------------------------------
// 3. Memory Scope & Project Resolution Table (`MEMORY_SCOPE_RESOLUTION_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScopeResolutionAction {
    KeepUserPreference,
    KeepErpSkill,
    RouteExplicitProject,
    RouteSingleLineageProject,
    RouteSingleContentMatchedProject,
    KeepRequestedWithFallbackProject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryScopeResolutionRule {
    pub is_user_preference: Option<bool>,
    pub is_erp_skill: Option<bool>,
    pub has_valid_explicit_project: Option<bool>,
    pub has_single_lineage_project: Option<bool>,
    pub has_single_content_project: Option<bool>,
    pub action: MemoryScopeResolutionAction,
}

// @table:decisions object=MemoryScopeResolutionRule module=memory_lifecycle_op
pub const MEMORY_SCOPE_RESOLUTION_TABLE: &[MemoryScopeResolutionRule] = &[
    MemoryScopeResolutionRule {
        is_user_preference: Some(true),
        is_erp_skill: None,
        has_valid_explicit_project: None,
        has_single_lineage_project: None,
        has_single_content_project: None,
        action: MemoryScopeResolutionAction::KeepUserPreference,
    },
    MemoryScopeResolutionRule {
        is_user_preference: Some(false),
        is_erp_skill: Some(true),
        has_valid_explicit_project: None,
        has_single_lineage_project: None,
        has_single_content_project: None,
        action: MemoryScopeResolutionAction::KeepErpSkill,
    },
    MemoryScopeResolutionRule {
        is_user_preference: Some(false),
        is_erp_skill: Some(false),
        has_valid_explicit_project: Some(true),
        has_single_lineage_project: None,
        has_single_content_project: None,
        action: MemoryScopeResolutionAction::RouteExplicitProject,
    },
    MemoryScopeResolutionRule {
        is_user_preference: Some(false),
        is_erp_skill: Some(false),
        has_valid_explicit_project: Some(false),
        has_single_lineage_project: Some(true),
        has_single_content_project: None,
        action: MemoryScopeResolutionAction::RouteSingleLineageProject,
    },
    MemoryScopeResolutionRule {
        is_user_preference: Some(false),
        is_erp_skill: Some(false),
        has_valid_explicit_project: Some(false),
        has_single_lineage_project: Some(false),
        has_single_content_project: Some(true),
        action: MemoryScopeResolutionAction::RouteSingleContentMatchedProject,
    },
    MemoryScopeResolutionRule {
        is_user_preference: Some(false),
        is_erp_skill: Some(false),
        has_valid_explicit_project: Some(false),
        has_single_lineage_project: Some(false),
        has_single_content_project: Some(false),
        action: MemoryScopeResolutionAction::KeepRequestedWithFallbackProject,
    },
];

pub fn decide_memory_scope_and_project(
    requested_scope: MemoryTargetScope,
    requested_project_id: Option<&str>,
    explicit_project_exists: bool,
    single_lineage_project: Option<&str>,
    single_content_project: Option<&str>,
) -> (MemoryTargetScope, String) {
    let req_pid = requested_project_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let fallback_pid = req_pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID).to_string();
    let is_user_pref = requested_scope == MemoryTargetScope::UserPreference;
    let is_erp = requested_scope == MemoryTargetScope::ErpSkill;
    let has_valid_explicit = req_pid
        .is_some_and(|pid| pid != DEFAULT_GLOBAL_PROJECT_ID && explicit_project_exists);
    let has_lineage = single_lineage_project.is_some();
    let has_content = single_content_project.is_some();

    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let action = appsdk_table_engine::find_rule(MEMORY_SCOPE_RESOLUTION_TABLE, |r| {
        m(r.is_user_preference, is_user_pref)
            && m(r.is_erp_skill, is_erp)
            && m(r.has_valid_explicit_project, has_valid_explicit)
            && m(r.has_single_lineage_project, has_lineage)
            && m(r.has_single_content_project, has_content)
    })
    .expect("MEMORY_SCOPE_RESOLUTION_TABLE rules must be disjoint")
    .expect("MEMORY_SCOPE_RESOLUTION_TABLE must be exhaustive")
    .action;

    match action {
        MemoryScopeResolutionAction::KeepUserPreference => {
            (MemoryTargetScope::UserPreference, fallback_pid)
        }
        MemoryScopeResolutionAction::KeepErpSkill => (MemoryTargetScope::ErpSkill, fallback_pid),
        MemoryScopeResolutionAction::RouteExplicitProject => (
            MemoryTargetScope::ProjectMemory,
            req_pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID).to_string(),
        ),
        MemoryScopeResolutionAction::RouteSingleLineageProject => (
            MemoryTargetScope::ProjectMemory,
            single_lineage_project
                .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
                .to_string(),
        ),
        MemoryScopeResolutionAction::RouteSingleContentMatchedProject => (
            MemoryTargetScope::ProjectMemory,
            single_content_project
                .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
                .to_string(),
        ),
        MemoryScopeResolutionAction::KeepRequestedWithFallbackProject => {
            (requested_scope, fallback_pid)
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Role Core-Memory & Persona Policy Table (`MEMORY_PERSONA_ROLE_POLICY_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryPersonaRolePolicyRow {
    pub role: ConsoleAgentRole,
    pub force_global_core_memory: bool,
    pub inject_soul_and_user_persona: bool,
}

// @table:decisions object=MemoryPersonaRolePolicy module=memory_lifecycle_op
pub const MEMORY_PERSONA_ROLE_POLICY_TABLE: &[MemoryPersonaRolePolicyRow] = &[
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::Ceo,
        force_global_core_memory: true,
        inject_soul_and_user_persona: true,
    },
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::Explicit,
        force_global_core_memory: false,
        inject_soul_and_user_persona: true,
    },
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::Implicit,
        force_global_core_memory: false,
        inject_soul_and_user_persona: false,
    },
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::Memory,
        force_global_core_memory: false,
        inject_soul_and_user_persona: false,
    },
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::Patrol,
        force_global_core_memory: false,
        inject_soul_and_user_persona: false,
    },
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::Auditor,
        force_global_core_memory: false,
        inject_soul_and_user_persona: false,
    },
    MemoryPersonaRolePolicyRow {
        role: ConsoleAgentRole::TechMaster,
        force_global_core_memory: false,
        inject_soul_and_user_persona: false,
    },
];

pub fn lookup_memory_persona_role_policy(
    role: ConsoleAgentRole,
) -> &'static MemoryPersonaRolePolicyRow {
    appsdk_table_engine::find_rule(MEMORY_PERSONA_ROLE_POLICY_TABLE, |r| r.role == role)
        .expect("MEMORY_PERSONA_ROLE_POLICY_TABLE must have unique roles")
        .expect("MEMORY_PERSONA_ROLE_POLICY_TABLE covers every ConsoleAgentRole variant")
}

// ---------------------------------------------------------------------------
// 5. Pending Memory Ledger Event Fold (`PENDING_MEMORY_JOURNAL_EVENT_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingMemoryJournalEventKind {
    PendingProposed,
    Approved,
    Removed,
    Reviewed,
    RejectionReflected,
}

// @table:protocols object=PendingMemoryJournalEvent module=memory_lifecycle_op dir=event
pub const PENDING_MEMORY_JOURNAL_EVENT_TABLE: &[(&str, PendingMemoryJournalEventKind)] = &[
    ("memory.pending", PendingMemoryJournalEventKind::PendingProposed),
    ("memory.approved", PendingMemoryJournalEventKind::Approved),
    ("memory.removed", PendingMemoryJournalEventKind::Removed),
    ("memory.reviewed", PendingMemoryJournalEventKind::Reviewed),
    (
        "memory.rejection_reflected",
        PendingMemoryJournalEventKind::RejectionReflected,
    ),
];

#[derive(Debug, Default)]
pub struct PendingMemoryLedgerProjection {
    pub raw_entries: Vec<MemoryEntry>,
    pub by_id: HashMap<String, MemoryEntry>,
    pub approved_ids_set: HashSet<String>,
    pub approved_ids_ordered: Vec<String>,
    pub removed_ids_set: HashSet<String>,
    pub tracked_removed_ids_ordered: Vec<String>,
    pub reflected_ids_set: HashSet<String>,
    pub review_by_id: HashMap<String, MemoryReviewAdvice>,
}

impl PendingMemoryLedgerProjection {
    pub fn into_active_memories(self, project_id: Option<&str>) -> Vec<MemoryEntry> {
        let Self {
            raw_entries,
            approved_ids_set,
            removed_ids_set,
            review_by_id,
            ..
        } = self;
        raw_entries
            .into_iter()
            .filter(|m| !removed_ids_set.contains(&m.id))
            .filter(|m| {
                project_id.is_none()
                    || m.scope != MemoryTargetScope::ProjectMemory
                    || m.project_id.as_deref() == project_id
            })
            .map(|mut m| {
                if approved_ids_set.contains(&m.id) {
                    if let Ok(next_status) = evaluate_memory_approval_transition(
                        &m,
                        MemoryApprovalOp::HumanApprove,
                        true,
                    ) {
                        m = MemoryEntry {
                            approved: true,
                            status: next_status,
                            ..m
                        };
                    }
                }
                if let Some(advice) = review_by_id.get(&m.id) {
                    m.review_advice = Some(advice.clone());
                }
                m
            })
            .collect()
    }

    pub fn extract_rejection_reflection_batch(
        mut self,
        max_approved_samples: usize,
    ) -> (Vec<String>, Vec<MemoryEntry>) {
        let approved_samples: Vec<String> = self
            .approved_ids_ordered
            .iter()
            .rev()
            .filter_map(|id| self.by_id.get(id))
            .take(max_approved_samples)
            .enumerate()
            .map(|(idx, e)| {
                let snippet: String = e.content.chars().take(180).collect();
                format!(
                    "{}. [{} | {:?} | 项目:{}] 标题：{}\n   内容摘要：{}",
                    idx + 1,
                    e.id,
                    e.scope,
                    e.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                    e.title,
                    snippet.replace('\n', " ")
                )
            })
            .collect();

        let batch: Vec<MemoryEntry> = self
            .tracked_removed_ids_ordered
            .into_iter()
            .filter(|id| !self.reflected_ids_set.contains(id))
            .filter_map(|id| self.by_id.remove(&id))
            .filter(|e| !has_meta_reflection_title_prefix(&e.title))
            .collect();

        (approved_samples, batch)
    }
}

pub fn fold_pending_memory_journal(entries: Vec<JournalEntry>) -> PendingMemoryLedgerProjection {
    let mut proj = PendingMemoryLedgerProjection::default();
    let mut seen_tracked_removed = HashSet::new();

    for e in entries {
        let Some((_, kind)) =
            appsdk_table_engine::find_rule(PENDING_MEMORY_JOURNAL_EVENT_TABLE, |(k, _)| {
                *k == e.kind.as_str()
            })
            .expect("PENDING_MEMORY_JOURNAL_EVENT_TABLE must have unique kinds")
        else {
            continue;
        };
        match kind {
            PendingMemoryJournalEventKind::PendingProposed => {
                if let Ok(item) = serde_json::from_value::<MemoryEntry>(json!(e.data)) {
                    proj.by_id.insert(item.id.clone(), item.clone());
                    proj.raw_entries.push(item);
                }
            }
            PendingMemoryJournalEventKind::Approved => {
                if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                    if proj.approved_ids_set.insert(id.to_string()) {
                        proj.approved_ids_ordered.push(id.to_string());
                    }
                }
            }
            PendingMemoryJournalEventKind::Removed => {
                if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                    proj.removed_ids_set.insert(id.to_string());
                    let tracked = e
                        .data
                        .get("trackReflection")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if tracked && seen_tracked_removed.insert(id.to_string()) {
                        proj.tracked_removed_ids_ordered.push(id.to_string());
                    }
                }
            }
            PendingMemoryJournalEventKind::Reviewed => {
                if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                    if let Some(advice_val) = e.data.get("reviewAdvice") {
                        if let Ok(advice) =
                            serde_json::from_value::<MemoryReviewAdvice>(advice_val.clone())
                        {
                            proj.review_by_id.insert(id.to_string(), advice);
                        }
                    }
                }
            }
            PendingMemoryJournalEventKind::RejectionReflected => {
                if let Some(arr) = e.data.get("ids").and_then(|v| v.as_array()) {
                    for id in arr.iter().filter_map(|v| v.as_str()) {
                        proj.reflected_ids_set.insert(id.to_string());
                    }
                }
            }
        }
    }

    proj
}

// ---------------------------------------------------------------------------
// 6. ERP Friction Signal Extraction Table (`ERP_FRICTION_JOURNAL_RULE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErpFrictionExtractorKind {
    FailedToolResult,
    RejectedReviewReceipt,
}

// @table:protocols object=ErpFrictionJournalRule module=memory_lifecycle_op dir=event
pub const ERP_FRICTION_JOURNAL_RULE_TABLE: &[(&str, ErpFrictionExtractorKind)] = &[
    ("tool.result", ErpFrictionExtractorKind::FailedToolResult),
    (
        "review.receipt",
        ErpFrictionExtractorKind::RejectedReviewReceipt,
    ),
];

pub fn extract_erp_friction_signal_from_entry(
    task_id: &str,
    entry: &JournalEntry,
) -> Option<(String, String)> {
    let (_, kind) = appsdk_table_engine::find_rule(ERP_FRICTION_JOURNAL_RULE_TABLE, |(k, _)| {
        *k == entry.kind.as_str()
    })
    .expect("ERP_FRICTION_JOURNAL_RULE_TABLE must have unique kinds")?;
    match kind {
        ErpFrictionExtractorKind::FailedToolResult => {
            let ok_flag = entry
                .data
                .get("ok")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if ok_flag {
                return None;
            }
            let tool_name = entry
                .data
                .get("name")
                .or_else(|| entry.data.get("tool"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let first_line: String = entry
                .data
                .get("output")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(180)
                .collect();
            if first_line.is_empty() {
                return None;
            }
            Some((
                format!("{tool_name}:{first_line}"),
                format!("- [工具拒收 `{tool_name}` @ {task_id}] {first_line}"),
            ))
        }
        ErpFrictionExtractorKind::RejectedReviewReceipt => {
            let verdict = entry
                .data
                .get("verdict")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if verdict != "rejected" {
                return None;
            }
            let summary: String = entry
                .data
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(180)
                .collect();
            Some((
                format!("review_rej:{summary}"),
                format!("- [Review 打回 @ {task_id}] {summary}"),
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// 7. Memory Independent Review Verdict Table (`MEMORY_REVIEW_VERDICT_DECISION_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryReviewParsedToken {
    Approve,
    Revise,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReviewVerdictRule {
    pub outcome_failed: Option<bool>,
    pub parsed_token: Option<MemoryReviewParsedToken>,
    pub auto_reject_enabled: Option<bool>,
    pub verdict_code: &'static str,
    pub advice_status: &'static str,
    pub should_auto_reject: bool,
    pub empty_fallback_reason: &'static str,
}

// @table:decisions object=MemoryReviewVerdictRule module=memory_lifecycle_op
pub const MEMORY_REVIEW_VERDICT_DECISION_TABLE: &[MemoryReviewVerdictRule] = &[
    MemoryReviewVerdictRule {
        outcome_failed: Some(true),
        parsed_token: None,
        auto_reject_enabled: Some(true),
        verdict_code: "reject",
        advice_status: "auto_rejected",
        should_auto_reject: true,
        empty_fallback_reason: "独立审计建议直接拒绝该提案（无长期复用价值或属流水账）。",
    },
    MemoryReviewVerdictRule {
        outcome_failed: Some(true),
        parsed_token: None,
        auto_reject_enabled: Some(false),
        verdict_code: "reject",
        advice_status: "recommend_reject",
        should_auto_reject: false,
        empty_fallback_reason: "独立审计建议直接拒绝该提案（无长期复用价值或属流水账）。",
    },
    MemoryReviewVerdictRule {
        outcome_failed: Some(false),
        parsed_token: Some(MemoryReviewParsedToken::Reject),
        auto_reject_enabled: Some(true),
        verdict_code: "reject",
        advice_status: "auto_rejected",
        should_auto_reject: true,
        empty_fallback_reason: "独立审计建议直接拒绝该提案（无长期复用价值或属流水账）。",
    },
    MemoryReviewVerdictRule {
        outcome_failed: Some(false),
        parsed_token: Some(MemoryReviewParsedToken::Reject),
        auto_reject_enabled: Some(false),
        verdict_code: "reject",
        advice_status: "recommend_reject",
        should_auto_reject: false,
        empty_fallback_reason: "独立审计建议直接拒绝该提案（无长期复用价值或属流水账）。",
    },
    MemoryReviewVerdictRule {
        outcome_failed: Some(false),
        parsed_token: Some(MemoryReviewParsedToken::Revise),
        auto_reject_enabled: None,
        verdict_code: "revise",
        advice_status: "recommend_revise",
        should_auto_reject: false,
        empty_fallback_reason: "独立审计建议打回记忆 Agent 重新抽象与精简后再提交。",
    },
    // Hard safety invariant: APPROVE NEVER auto-approves, even when auto_reject_enabled == true!
    MemoryReviewVerdictRule {
        outcome_failed: Some(false),
        parsed_token: Some(MemoryReviewParsedToken::Approve),
        auto_reject_enabled: None,
        verdict_code: "approve",
        advice_status: "recommend_approve",
        should_auto_reject: false,
        empty_fallback_reason: "独立审计建议通过，待人工确认入库。",
    },
];

pub fn parse_memory_review_token(summary_note: &str) -> MemoryReviewParsedToken {
    let trimmed = summary_note.trim();
    let upper = trimmed.to_ascii_uppercase();
    let first_line = trimmed
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let is_reject = first_line.contains("VERDICT: REJECT")
        || first_line.starts_with("REJECT")
        || (upper.contains("VERDICT: REJECT")
            && !upper.contains("VERDICT: APPROVE")
            && !upper.contains("VERDICT: REVISE"));
    if is_reject {
        return MemoryReviewParsedToken::Reject;
    }
    let is_revise = first_line.contains("VERDICT: REVISE")
        || first_line.starts_with("REVISE")
        || (upper.contains("VERDICT: REVISE") && !upper.contains("VERDICT: APPROVE"));
    if is_revise {
        MemoryReviewParsedToken::Revise
    } else {
        MemoryReviewParsedToken::Approve
    }
}

pub fn evaluate_memory_review_verdict(
    outcome: &str,
    summary_note: &str,
    auto_reject_enabled: bool,
) -> (&'static MemoryReviewVerdictRule, String) {
    let outcome_failed = outcome.eq_ignore_ascii_case("failed");
    let token = parse_memory_review_token(summary_note);
    let rule = appsdk_table_engine::find_rule(MEMORY_REVIEW_VERDICT_DECISION_TABLE, |r| {
        r.outcome_failed.is_none_or(|v| v == outcome_failed)
            && r.parsed_token.is_none_or(|v| v == token)
            && r.auto_reject_enabled.is_none_or(|v| v == auto_reject_enabled)
    })
    .expect("MEMORY_REVIEW_VERDICT_DECISION_TABLE rules must be disjoint")
    .expect("MEMORY_REVIEW_VERDICT_DECISION_TABLE must be exhaustive");
    let trimmed = summary_note.trim();
    let reason = if trimmed.is_empty() {
        rule.empty_fallback_reason.to_string()
    } else {
        trimmed.to_string()
    };
    (rule, reason)
}

// ---------------------------------------------------------------------------
// 8. Memory Reconcile Journal Fold & Conflict Normalization Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileJournalEventKind {
    Started,
    Completed,
    Resolved,
}

// @table:protocols object=ReconcileJournalEvent module=memory_lifecycle_op dir=event
pub const RECONCILE_JOURNAL_EVENT_TABLE: &[(&str, ReconcileJournalEventKind)] = &[
    ("reconcile.started", ReconcileJournalEventKind::Started),
    ("reconcile.completed", ReconcileJournalEventKind::Completed),
    ("reconcile.resolved", ReconcileJournalEventKind::Resolved),
];

pub fn fold_reconcile_journal(
    entries: Vec<JournalEntry>,
) -> (Vec<MemoryReconcileRun>, Vec<MemoryReconcileConflict>) {
    let mut runs: HashMap<String, MemoryReconcileRun> = HashMap::new();
    let mut run_order: Vec<String> = Vec::new();
    let mut conflicts: HashMap<String, MemoryReconcileConflict> = HashMap::new();
    let mut conflict_order: Vec<String> = Vec::new();

    for e in entries {
        let Some((_, kind)) =
            appsdk_table_engine::find_rule(RECONCILE_JOURNAL_EVENT_TABLE, |(k, _)| {
                *k == e.kind.as_str()
            })
            .expect("RECONCILE_JOURNAL_EVENT_TABLE must have unique kinds")
        else {
            continue;
        };
        match kind {
            ReconcileJournalEventKind::Started => {
                if let Ok(run) = serde_json::from_value::<MemoryReconcileRun>(Value::Object(
                    e.data.into_iter().collect(),
                )) {
                    if !runs.contains_key(&run.run_id) {
                        run_order.push(run.run_id.clone());
                    }
                    runs.insert(run.run_id.clone(), run);
                }
            }
            ReconcileJournalEventKind::Completed => {
                let run_id = e
                    .data
                    .get("runId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(run) = runs.get_mut(&run_id) {
                    if let Some(s) = e.data.get("status").and_then(|v| v.as_str()) {
                        *run = MemoryReconcileRun {
                            status: s.to_string(),
                            ..run.clone()
                        };
                    }
                    if let Some(s) = e.data.get("summary").and_then(|v| v.as_str()) {
                        run.summary = s.to_string();
                    }
                    if let Some(n) = e.data.get("checkedCount").and_then(|v| v.as_u64()) {
                        run.checked_count = n as usize;
                    }
                    if let Some(n) = e.data.get("conflictCount").and_then(|v| v.as_u64()) {
                        run.conflict_count = n as usize;
                    }
                    if let Some(ts) = e.data.get("finishedAt").and_then(|v| v.as_str()) {
                        run.finished_at = Some(ts.to_string());
                    }
                }
                if let Some(arr) = e.data.get("conflicts").and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Ok(c) =
                            serde_json::from_value::<MemoryReconcileConflict>(item.clone())
                        {
                            if !conflicts.contains_key(&c.id) {
                                conflict_order.push(c.id.clone());
                            }
                            conflicts.insert(c.id.clone(), c);
                        }
                    }
                }
            }
            ReconcileJournalEventKind::Resolved => {
                if let Some(cid) = e.data.get("id").and_then(|v| v.as_str()) {
                    if let Some(c) = conflicts.get_mut(cid) {
                        if let Some(s) = e.data.get("status").and_then(|v| v.as_str()) {
                            *c = MemoryReconcileConflict {
                                status: s.to_string(),
                                ..c.clone()
                            };
                        }
                        if let Some(note) = e.data.get("resolutionNote").and_then(|v| v.as_str()) {
                            c.resolution_note = Some(note.to_string());
                        }
                        if let Some(bid) = e.data.get("linkedBugId").and_then(|v| v.as_str()) {
                            c.linked_bug_id = Some(bid.to_string());
                        }
                        if let Some(tid) = e.data.get("linkedTaskId").and_then(|v| v.as_str()) {
                            c.linked_task_id = Some(tid.to_string());
                        }
                        if let Some(ts) = e.data.get("resolvedAt").and_then(|v| v.as_str()) {
                            c.resolved_at = Some(ts.to_string());
                        }
                    }
                }
            }
        }
    }

    let ordered_runs = run_order
        .into_iter()
        .filter_map(|id| runs.remove(&id))
        .collect();
    let ordered_conflicts = conflict_order
        .into_iter()
        .filter_map(|id| conflicts.remove(&id))
        .collect();
    (ordered_runs, ordered_conflicts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileSeveritySpecRow {
    pub canonical_severity: &'static str,
    pub aliases: &'static [&'static str],
    pub bug_priority_code: &'static str,
}

// @table:decisions object=ReconcileSeverityMap module=memory_lifecycle_op
pub const RECONCILE_SEVERITY_MAP_TABLE: &[ReconcileSeveritySpecRow] = &[
    ReconcileSeveritySpecRow {
        canonical_severity: "high",
        aliases: &["high", "p0", "p1"],
        bug_priority_code: "P1",
    },
    ReconcileSeveritySpecRow {
        canonical_severity: "low",
        aliases: &["low", "p3"],
        bug_priority_code: "P3",
    },
    ReconcileSeveritySpecRow {
        canonical_severity: "medium",
        aliases: &["medium", "p2"],
        bug_priority_code: "P2",
    },
];

pub fn normalize_reconcile_severity(raw: &str) -> &'static ReconcileSeveritySpecRow {
    let lower = raw.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(RECONCILE_SEVERITY_MAP_TABLE, |r| {
        r.aliases.contains(&lower.as_str())
    })
    .expect("RECONCILE_SEVERITY_MAP_TABLE must have unique aliases")
    .unwrap_or(&RECONCILE_SEVERITY_MAP_TABLE[2])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileSuggestionAliasRow {
    pub canonical_suggestion: &'static str,
    pub aliases: &'static [&'static str],
}

// @table:protocols object=ReconcileSuggestionAlias module=memory_lifecycle_op dir=alias
pub const RECONCILE_SUGGESTION_ALIAS_TABLE: &[ReconcileSuggestionAliasRow] = &[
    ReconcileSuggestionAliasRow {
        canonical_suggestion: "fix_code",
        aliases: &["fix_code", "bug", "code"],
    },
    ReconcileSuggestionAliasRow {
        canonical_suggestion: "update_memory",
        aliases: &["update_memory", "memory", "rule"],
    },
];

pub fn normalize_reconcile_suggestion(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(RECONCILE_SUGGESTION_ALIAS_TABLE, |r| {
        r.aliases.contains(&lower.as_str())
    })
    .expect("RECONCILE_SUGGESTION_ALIAS_TABLE must have unique aliases")
    .map(|r| r.canonical_suggestion)
    .unwrap_or("uncertain")
}

pub const ONTOLOGY_RULE_FILE_EXT_TABLE: &[&str] = &["md", "json", "yaml", "yml"];

pub fn is_supported_ontology_rule_ext(ext: &str) -> bool {
    ONTOLOGY_RULE_FILE_EXT_TABLE.contains(&ext)
}

pub fn matches_reconcile_scope(item_proj: Option<&str>, filter_proj: Option<&str>) -> bool {
    let f = filter_proj
        .map(str::trim)
        .filter(|s| !s.is_empty() && !ha_types::is_global_project(s));
    let p = item_proj
        .map(str::trim)
        .filter(|s| !s.is_empty() && !ha_types::is_global_project(s));
    match f {
        Some(target) => p == Some(target),
        None => p.is_none(),
    }
}

pub fn extract_embedded_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }
    let mut search = trimmed;
    while let Some(start) = search.find("```") {
        let rest = &search[start + 3..];
        let body_start = rest.find('\n').map(|i| i + 1).unwrap_or(0);
        let after_lang = &rest[body_start..];
        if let Some(end) = after_lang.find("```") {
            let candidate = after_lang[..end].trim();
            if let Ok(v) = serde_json::from_str::<Value>(candidate) {
                if v.is_object() {
                    return Some(v);
                }
            }
            search = &after_lang[end + 3..];
        } else {
            break;
        }
    }
    if let (Some(l), Some(r)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if r > l {
            if let Ok(v) = serde_json::from_str::<Value>(&trimmed[l..=r]) {
                if v.is_object() {
                    return Some(v);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 9. Pure Markdown Block Upsert / Strip / Parse Helpers (`<!-- mem:id -->`)
// ---------------------------------------------------------------------------

pub fn upsert_marked_markdown_bullet(
    existing: &str,
    mem_id: &str,
    prefix_tag: &str,
    title: &str,
    content: &str,
) -> Option<String> {
    let marker = format!("<!-- mem:{mem_id} -->");
    if existing.contains(&marker) {
        return None;
    }
    let end_tag = format!("<!-- /mem:{mem_id} -->");
    let block = format!("\n{marker}\n- [已审批] {prefix_tag}{title}: {content}\n{end_tag}\n");
    Some(format!("{existing}{block}"))
}

pub fn upsert_erp_skill_markdown_section(
    existing_opt: Option<&str>,
    slug: &str,
    approved_updates_marker: &str,
    mem_id: &str,
    title: &str,
    content: &str,
) -> Option<String> {
    let mut existing = existing_opt.map(ToString::to_string).unwrap_or_else(|| {
        format!(
            "---\nname: {slug}\ndescription: HumanAgent ERP workflow & Skill rules curated by Memory Agent.\n---\n\n# {slug}\n"
        )
    });
    let marker = format!("<!-- mem:{mem_id} -->");
    if existing.contains(&marker) {
        return None;
    }
    let end_tag = format!("<!-- /mem:{mem_id} -->");
    if !existing.contains(approved_updates_marker) {
        existing = format!(
            "{}\n\n{}\n\n## 已审批 ERP 流程演进规则（由记忆 Agent 沉淀）\n",
            existing.trim_end(),
            approved_updates_marker
        );
    }
    let block = format!("\n{marker}\n### {title}\n\n{content}\n{end_tag}\n");
    Some(format!("{}{block}", existing.trim_end()))
}

pub fn strip_marked_markdown_block(existing: &str, mem_id: &str) -> Option<String> {
    let marker = format!("<!-- mem:{mem_id} -->");
    let end_tag = format!("<!-- /mem:{mem_id} -->");
    let (s, e) = (existing.find(&marker)?, existing.find(&end_tag)?);
    if e < s {
        return None;
    }
    let mut cleaned = String::with_capacity(existing.len());
    cleaned.push_str(&existing[..s]);
    cleaned.push_str(&existing[e + end_tag.len()..]);
    Some(cleaned)
}

pub fn parse_stored_memory_markdown_entries(
    raw: &str,
    scope_wire: &str,
    project_id: Option<&str>,
    source_file: &str,
) -> Vec<Value> {
    let mut items = Vec::new();
    let mut rest = raw;
    while let Some(start_idx) = rest.find("<!-- mem:") {
        let after_open = &rest[start_idx + "<!-- mem:".len()..];
        let Some(end_tag_idx) = after_open.find("-->") else {
            break;
        };
        let mem_id = after_open[..end_tag_idx].trim();
        let body_start = &after_open[end_tag_idx + "-->".len()..];
        let close_marker = format!("<!-- /mem:{mem_id} -->");
        let (block, next_rest) = if let Some(close_idx) = body_start.find(&close_marker) {
            (
                &body_start[..close_idx],
                &body_start[close_idx + close_marker.len()..],
            )
        } else {
            (body_start, "")
        };
        let block_trimmed = block.trim();
        if !block_trimmed.is_empty() {
            let stripped = block_trimmed
                .strip_prefix("- [已审批]")
                .or_else(|| block_trimmed.strip_prefix("- "))
                .unwrap_or(block_trimmed)
                .trim();
            let (title, content) = if let Some((t, c)) = stripped.split_once(": ") {
                (t.trim().to_string(), c.trim().to_string())
            } else if let Some((t, c)) = stripped.split_once('\n') {
                (t.trim().to_string(), c.trim().to_string())
            } else {
                (stripped.chars().take(60).collect(), stripped.to_string())
            };
            items.push(json!({
                "id": mem_id,
                "scope": scope_wire,
                "projectId": project_id,
                "title": title,
                "content": content,
                "sourceFile": source_file,
                "status": "approved",
            }));
        }
        rest = next_rest;
    }
    if items.is_empty() && !raw.trim().is_empty() {
        let fallback_title = lookup_memory_scope_by_wire(scope_wire)
            .map(|r| r.stored_fallback_title)
            .unwrap_or("项目语义记忆文档");
        items.push(json!({
            "id": format!("doc-{}", source_file.replace(['/', '.'], "-")),
            "scope": scope_wire,
            "projectId": project_id,
            "title": fallback_title,
            "content": raw.trim(),
            "sourceFile": source_file,
            "status": "approved",
        }));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_scope_and_review_verdict_tables_are_exhaustive() {
        for scope in [
            MemoryTargetScope::UserPreference,
            MemoryTargetScope::GlobalMemory,
            MemoryTargetScope::ProjectMemory,
            MemoryTargetScope::ErpSkill,
        ] {
            let spec = lookup_memory_scope_spec(scope);
            assert_eq!(lookup_memory_scope_by_wire(spec.wire_code), Some(spec));
        }

        for role in [
            ConsoleAgentRole::Ceo,
            ConsoleAgentRole::Explicit,
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Auditor,
        ] {
            let pol = lookup_memory_persona_role_policy(role);
            assert_eq!(pol.role, role);
        }

        // Verify APPROVE never auto-approves, while REJECT respects auto_reject_enabled
        let (r_app, _) = evaluate_memory_review_verdict("succeeded", "VERDICT: APPROVE\nok", true);
        assert_eq!(r_app.verdict_code, "approve");
        assert_eq!(r_app.advice_status, "recommend_approve");
        assert!(!r_app.should_auto_reject);

        let (r_rej_auto, _) =
            evaluate_memory_review_verdict("succeeded", "VERDICT: REJECT\nspam", true);
        assert_eq!(r_rej_auto.verdict_code, "reject");
        assert_eq!(r_rej_auto.advice_status, "auto_rejected");
        assert!(r_rej_auto.should_auto_reject);

        let (r_rej_man, _) =
            evaluate_memory_review_verdict("succeeded", "VERDICT: REJECT\nspam", false);
        assert_eq!(r_rej_man.advice_status, "recommend_reject");
        assert!(!r_rej_man.should_auto_reject);
    }

    #[test]
    fn memory_scope_resolution_table_covers_all_boolean_combinations() {
        for u in [false, true] {
            for erp in [false, true] {
                for exp in [false, true] {
                    for lin in [false, true] {
                        for cnt in [false, true] {
                            let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
                            assert!(
                                MEMORY_SCOPE_RESOLUTION_TABLE.iter().any(|r| {
                                    m(r.is_user_preference, u)
                                        && m(r.is_erp_skill, erp)
                                        && m(r.has_valid_explicit_project, exp)
                                        && m(r.has_single_lineage_project, lin)
                                        && m(r.has_single_content_project, cnt)
                                }),
                                "missing rule for ({u}, {erp}, {exp}, {lin}, {cnt})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn markdown_block_upsert_and_strip_roundtrips_cleanly() {
        let updated = upsert_marked_markdown_bullet(
            "# Global\n",
            "mem-1234",
            "",
            "单入口规则",
            "所有编排请求走唯一入口",
        )
        .expect("should insert new block");
        assert!(upsert_marked_markdown_bullet(
            &updated,
            "mem-1234",
            "",
            "单入口规则",
            "所有编排请求走唯一入口"
        )
        .is_none());
        let entries = parse_stored_memory_markdown_entries(
            &updated,
            "global_memory",
            None,
            "memory/global-memory.md",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], "mem-1234");
        assert_eq!(entries[0]["title"], "单入口规则");

        let stripped = strip_marked_markdown_block(&updated, "mem-1234").expect("should strip");
        assert!(!stripped.contains("mem-1234"));
    }
}
