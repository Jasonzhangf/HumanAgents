use std::sync::Arc;
// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::cmp;

pub const DEAD_UPSTREAM_CLEANUP_MARKER_PREFIX: &str = "dead-upstream-cleanup:";

/// Shared dead-upstream & dependency-edge evaluator delegated to `S11UpstreamDepReadinessPlan`.
pub fn evaluate_task_upstream_deps_shared(
    s: &ha_types::TaskSnapshot,
    snaps_by_id: &std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>>,
    has_live_non_reviewer_child: bool,
    boot_check: bool,
) -> EvaluatedTaskUpstreamDeps {
    use crate::subjects::s11_graph_semantic_plan::{
        s11_upstream_dep_readiness_plan, UpstreamDepReadinessContext, UpstreamDepReadinessRequest,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let ctx = UpstreamDepReadinessContext {
        task: s,
        snaps_by_id,
    };
    s11_upstream_dep_readiness_plan()
        .run(
            &ctx,
            UpstreamDepReadinessRequest {
                has_live_non_reviewer_child,
                boot_check,
            },
        )
        .expect("S11UpstreamDepReadinessPlan is infallible")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadUpstreamAuditUiPhase {
    Idle,
    AuditQueued,
    AuditRunning,
    CleanupRunning,
    Completed,
    Failed,
}

impl DeadUpstreamAuditUiPhase {
    pub fn as_str(self) -> &'static str {
        cmp::eq(self, Self::Idle)
            .then_some("idle")
            .or_else(|| cmp::eq(self, Self::AuditQueued).then_some("audit_queued"))
            .or_else(|| cmp::eq(self, Self::AuditRunning).then_some("audit_running"))
            .or_else(|| cmp::eq(self, Self::CleanupRunning).then_some("cleanup_running"))
            .or_else(|| cmp::eq(self, Self::Completed).then_some("completed"))
            .unwrap_or("failed")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamAuditPhaseFacts {
    pub has_audit: bool,
    pub audit_live: bool,
    pub audit_running: bool,
    pub audit_succeeded: bool,
    pub cleanup_live: bool,
    pub cleanup_succeeded: bool,
    pub cleanup_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamAuditPhaseDecision {
    pub phase: DeadUpstreamAuditUiPhase,
    pub label: &'static str,
    pub badge_cls: &'static str,
    pub cta_label: &'static str,
    pub step1_cls: &'static str,
    pub step2_cls: &'static str,
    pub is_live: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamAuditPhaseRule {
    pub has_audit: bool,
    pub audit_live: Option<bool>,
    pub audit_running: Option<bool>,
    pub audit_succeeded: Option<bool>,
    pub cleanup_live: Option<bool>,
    pub cleanup_succeeded: Option<bool>,
    pub cleanup_failed: Option<bool>,
    pub condition: &'static str,
    pub action: &'static str,
    pub rationale: &'static str,
    pub decision: DeadUpstreamAuditPhaseDecision,
}

// @table:decisions object=DeadUpstreamAuditPhase module=project_center_op
pub const DEAD_UPSTREAM_AUDIT_PHASE_TABLE: &[DeadUpstreamAuditPhaseRule] = &[
    DeadUpstreamAuditPhaseRule {
        has_audit: false,
        audit_live: None,
        audit_running: None,
        audit_succeeded: None,
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "!has_audit",
        action: "Idle",
        rationale: "尚未派发死上游深度审计任务",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Idle,
            label: "未发起审计",
            badge_cls: "pc-biz-idle",
            cta_label: "一键派发深度审计并清理死上游",
            step1_cls: "",
            step2_cls: "",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(true),
        audit_running: Some(true),
        audit_succeeded: None,
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && audit_live && audit_running",
        action: "AuditRunning",
        rationale: "深度审计 Auditor 正在只读核查死上游阻塞节点",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::AuditRunning,
            label: "深度审计中",
            badge_cls: "pc-biz-executing",
            cta_label: "深度审计 Auditor 运行中 · 查看进度",
            step1_cls: "is-active",
            step2_cls: "",
            is_live: true,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(true),
        audit_running: Some(false),
        audit_succeeded: None,
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && audit_live && !audit_running",
        action: "AuditQueued",
        rationale: "深度审计 Auditor 任务已入队或暂停待运行",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::AuditQueued,
            label: "审计排队中",
            badge_cls: "pc-biz-waiting",
            cta_label: "深度审计 Auditor 排队中 · 查看进度",
            step1_cls: "is-active",
            step2_cls: "",
            is_live: true,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(true),
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && !audit_live && audit_succeeded && cleanup_live",
        action: "CleanupRunning",
        rationale: "Auditor 只读核查已通过，交互 Agent 正在执行二阶段清理",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::CleanupRunning,
            label: "执行清理中",
            badge_cls: "pc-biz-executing",
            cta_label: "交互 Agent 清理中 · 查看进度",
            step1_cls: "is-done",
            step2_cls: "is-active",
            is_live: true,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(false),
        cleanup_succeeded: Some(true),
        cleanup_failed: Some(false),
        condition: "has_audit && !audit_live && audit_succeeded && !cleanup_live && cleanup_succeeded",
        action: "CompletedCleanup",
        rationale: "深度审计与二阶段显式清理均已成功完成",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Completed,
            label: "清理已完成",
            badge_cls: "pc-biz-completed",
            cta_label: "重新审计死上游",
            step1_cls: "is-done",
            step2_cls: "is-done",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(false),
        cleanup_succeeded: Some(false),
        cleanup_failed: Some(false),
        condition: "has_audit && !audit_live && audit_succeeded && !cleanup_live && !cleanup_succeeded && !cleanup_failed",
        action: "CompletedAuditOnly",
        rationale: "深度审计已完成，当前无待执行的清理子任务",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Completed,
            label: "审计已完成",
            badge_cls: "pc-biz-completed",
            cta_label: "重新审计死上游",
            step1_cls: "is-done",
            step2_cls: "",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(false),
        cleanup_succeeded: None,
        cleanup_failed: Some(true),
        condition: "has_audit && !audit_live && audit_succeeded && !cleanup_live && cleanup_failed",
        action: "FailedCleanup",
        rationale: "一阶段审计已完成，但二阶段显式清理任务失败或被中止",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Failed,
            label: "清理失败/中止",
            badge_cls: "pc-biz-failed",
            cta_label: "重新发起深度审计并清理",
            step1_cls: "is-done",
            step2_cls: "is-failed",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(false),
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && !audit_live && !audit_succeeded",
        action: "FailedAudit",
        rationale: "一阶段深度审计失败或被停止",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Failed,
            label: "审计已中止",
            badge_cls: "pc-biz-failed",
            cta_label: "重新发起深度审计",
            step1_cls: "is-failed",
            step2_cls: "",
            is_live: false,
        },
    },
];

pub fn evaluate_dead_upstream_audit_phase(
    facts: DeadUpstreamAuditPhaseFacts,
) -> Result<DeadUpstreamAuditPhaseDecision, String> {
    let row = appsdk_table_engine::find_rule(DEAD_UPSTREAM_AUDIT_PHASE_TABLE, |r| {
        r.has_audit == facts.has_audit
            && opt_eq(r.audit_live, facts.audit_live)
            && opt_eq(r.audit_running, facts.audit_running)
            && opt_eq(r.audit_succeeded, facts.audit_succeeded)
            && opt_eq(r.cleanup_live, facts.cleanup_live)
            && opt_eq(r.cleanup_succeeded, facts.cleanup_succeeded)
            && opt_eq(r.cleanup_failed, facts.cleanup_failed)
    })
    .map_err(|code| format!("DEAD_UPSTREAM_AUDIT_PHASE_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "DEAD_UPSTREAM_AUDIT_PHASE_TABLE missing rule for {:?}",
            facts
        )
    })?;
    Ok(row.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadUpstreamCleanupHandoffAction {
    SkipNotEligible,
    SkipAlreadyHandedOff,
    HandoffToProjectExplicit,
    HandoffToGlobalCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamCleanupHandoffFacts {
    pub audit_succeeded: bool,
    pub is_dead_upstream_audit_purpose: bool,
    pub already_handed_off: bool,
    pub is_global_project: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamCleanupHandoffRule {
    pub audit_succeeded: Option<bool>,
    pub is_dead_upstream_audit_purpose: Option<bool>,
    pub already_handed_off: Option<bool>,
    pub is_global_project: Option<bool>,
    pub condition: &'static str,
    pub action: DeadUpstreamCleanupHandoffAction,
    pub rationale: &'static str,
}

// @table:decisions object=DeadUpstreamCleanupHandoff module=project_center_op
pub const DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE: &[DeadUpstreamCleanupHandoffRule] = &[
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(false),
        is_dead_upstream_audit_purpose: None,
        already_handed_off: None,
        is_global_project: None,
        condition: "!audit_succeeded",
        action: DeadUpstreamCleanupHandoffAction::SkipNotEligible,
        rationale: "未以 Succeeded 结案的审计任务严禁触发二阶段清理移交",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(false),
        already_handed_off: None,
        is_global_project: None,
        condition: "audit_succeeded && !is_dead_upstream_audit_purpose",
        action: DeadUpstreamCleanupHandoffAction::SkipNotEligible,
        rationale: "非 DeadUpstreamAudit 目的任务不走死上游二阶段清理移交",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(true),
        already_handed_off: Some(true),
        is_global_project: None,
        condition: "audit_succeeded && is_dead_upstream_audit_purpose && already_handed_off",
        action: DeadUpstreamCleanupHandoffAction::SkipAlreadyHandedOff,
        rationale: "同一死上游审计只允许创建一次二阶段清理任务（幂等门禁）",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(true),
        already_handed_off: Some(false),
        is_global_project: Some(true),
        condition: "audit_succeeded && is_dead_upstream_audit_purpose && !already_handed_off && is_global_project",
        action: DeadUpstreamCleanupHandoffAction::HandoffToGlobalCeo,
        rationale: "全局项目死上游审计通过后移交 global:ceo 执行 task.close 清理",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(true),
        already_handed_off: Some(false),
        is_global_project: Some(false),
        condition: "audit_succeeded && is_dead_upstream_audit_purpose && !already_handed_off && !is_global_project",
        action: DeadUpstreamCleanupHandoffAction::HandoffToProjectExplicit,
        rationale: "普通项目死上游审计通过后移交 <project>:explicit 执行 task.close 清理",
    },
];

pub fn evaluate_dead_upstream_cleanup_handoff(
    facts: DeadUpstreamCleanupHandoffFacts,
) -> Result<DeadUpstreamCleanupHandoffAction, String> {
    let row = appsdk_table_engine::find_rule(DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE, |r| {
        opt_eq(r.audit_succeeded, facts.audit_succeeded)
            && opt_eq(
                r.is_dead_upstream_audit_purpose,
                facts.is_dead_upstream_audit_purpose,
            )
            && opt_eq(r.already_handed_off, facts.already_handed_off)
            && opt_eq(r.is_global_project, facts.is_global_project)
    })
    .map_err(|code| format!("DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE missing rule for {:?}",
            facts
        )
    })?;
    Ok(row.action)
}

/// Shared pure single-entry projection builder delegated to `s11_graph_semantic_plan`.
pub fn project_dead_upstream_audit_entry(
    audit_snap: &TaskSnapshot,
    cleanup_snap: Option<&TaskSnapshot>,
    active_ids: &HashSet<String>,
    covered_task_ids: &[String],
) -> Result<DeadUpstreamAuditProjection, String> {
    crate::subjects::s11_graph_semantic_plan::project_dead_upstream_audit_entry_with_policy(
        audit_snap,
        cleanup_snap,
        active_ids,
        covered_task_ids,
        &crate::subjects::s11_graph_semantic_plan::DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE,
    )
}
