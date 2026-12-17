//! S2 Archive (`Bug` / `Feature`): pure compile-time-typed `CompositeChip` pipelines.
//!
//! Three compile-time wired circuits cover the S2 archive lifecycle:
//! - `s2_bug_create()`: `ValidateBugCreateScope -> NormalizeBugCreate` -> `AdmittedBugCreate`
//! - `s2_bug_transition()`: `CheckBugCloseGuard -> EvaluateBugFsmTransition` -> `AdmittedBugTransition`
//! - `s2_bug_dispatch()`: `CheckBugDispatchEnabled -> AdmitBugDispatchKind -> AdjudicateBugDispatchReuse`
//!   -> `AdmittedBugDispatch`
//!
//! All discrete decisions evaluate the shared `bug_fsm_op` / `dispatch_policy_op` tables via
//! `appsdk_table_engine::find_rule` (`Mode::Unique`). Runtime persistence lives solely in
//! `ha_runtime::subjects::s2_archive`.

use crate::bug_op::normalize_bug_severity;
use crate::fsm::bug_fsm_op::{
    adjudicate_bug_close, evaluate_bug_dispatch_reuse, evaluate_bug_transition, is_bug_op_enabled,
    BugCloseAdjudicationAction, BugCloseAdjudicationFacts, BugCloseTargetKind, BugDispatchReuseAction,
    BugDispatchReuseFacts, BugOp,
};
use crate::fsm::{
    evaluate_dispatch_kind_admission, format_agent_error, validate_dispatch_archive_facts,
    AgentErrorCode, DispatchBugFact,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, is_global_project,
    AdmittedBugCreate, AdmittedBugDispatch, AdmittedBugTransition, BugArchiveRef, BugKind,
    BugRecord, BugStatus, ProjectScopeId, TaskKind, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

// ---------------------------------------------------------------------------
// 1. S2BugCreateChip: ValidateBugCreateScope -> NormalizeBugCreate
// ---------------------------------------------------------------------------

/// Raw Bug/Feature creation input received at the S2 boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugCreateRequest {
    pub project_id: Option<String>,
    pub project_exists: bool,
    pub kind: BugKind,
    pub title: String,
    pub description: String,
    pub severity: Option<String>,
    pub created_by: String,
}

/// Intermediate port after title and project scope validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBugCreate {
    pub project: ProjectScopeId,
    pub kind: BugKind,
    pub title: String,
    pub description: String,
    pub severity: Option<String>,
    pub created_by: String,
}

/// Cold policy table injected into `s2_bug_create` via `&S2BugCreatePolicyTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S2BugCreatePolicyTable {
    pub default_project_id: &'static str,
    pub require_registered_non_global_project: bool,
    pub fallback_description_to_title: bool,
}

pub const DEFAULT_S2_BUG_CREATE_POLICY_TABLE: S2BugCreatePolicyTable = S2BugCreatePolicyTable {
    default_project_id: DEFAULT_GLOBAL_PROJECT_ID,
    require_registered_non_global_project: true,
    fallback_description_to_title: true,
};

/// Validates non-empty title and target project scope before normalization.
fn validate_bug_create_scope(
    policy: &S2BugCreatePolicyTable,
    request: BugCreateRequest,
) -> Result<ValidatedBugCreate, String> {
    let title_trimmed = request.title.trim();
    if title_trimmed.is_empty() {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "title is required for bug.create（请提供非空标题）",
        ));
    }
    let pid = request
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(policy.default_project_id);
    let project = ProjectScopeId::parse(pid)?;
    if policy.require_registered_non_global_project
        && !is_global_project(project.as_str())
        && !request.project_exists
    {
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("目标项目不存在：{}，无法创建 Bug/Feature", project.as_str()),
        ));
    }
    Ok(ValidatedBugCreate {
        project,
        kind: request.kind,
        title: title_trimmed.to_string(),
        description: request.description.trim().to_string(),
        severity: request.severity,
        created_by: request.created_by,
    })
}

/// Normalizes severity (`p0`..`p3`), description fallback, and constructs `AdmittedBugCreate`.
fn normalize_bug_create(
    policy: &S2BugCreatePolicyTable,
    validated: ValidatedBugCreate,
) -> Result<AdmittedBugCreate, String> {
    let description = if validated.description.is_empty() && policy.fallback_description_to_title {
        validated.title.as_str()
    } else {
        validated.description.as_str()
    };
    let mut admitted = AdmittedBugCreate::new(
        validated.project,
        validated.kind,
        &validated.title,
        description,
        validated.severity.as_deref(),
        &validated.created_by,
    )?;
    admitted.severity = normalize_bug_severity(validated.severity.as_deref(), &admitted.title);
    Ok(admitted)
}

/// Compile-time wired S2 Bug/Feature creation chip (`S2BugCreate`).
#[compile_chips(typed)]
pub fn s2_bug_create(
) -> impl CompositeChip<S2BugCreatePolicyTable, BugCreateRequest, AdmittedBugCreate> {
    StaticChain::bind_chips(
        "S2BugCreate",
        "bug_create_request",
        "admitted_bug_create",
        [
            Chip::new(
                "ValidateBugCreateScope",
                "bug_create_request",
                "validated_bug_create",
                Effect::Pure,
                validate_bug_create_scope,
            ),
            Chip::new(
                "NormalizeBugCreate",
                "validated_bug_create",
                "admitted_bug_create",
                Effect::Pure,
                normalize_bug_create,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S2BugTransitionChip: CheckBugCloseGuard -> EvaluateBugFsmTransition
// ---------------------------------------------------------------------------

/// Raw Bug/Feature update/close request plus runtime active-work facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugTransitionRequest {
    pub target_status: Option<BugStatus>,
    pub discard: bool,
    pub resolution: Option<String>,
    pub active_ticket_ids: Vec<String>,
    pub live_task_ids: Vec<String>,
    pub has_verified_delivery_after_reopen: bool,
    pub has_unverified_code_delivery: bool,
    pub from_zombie_ticket_reject: bool,
}

/// Intermediate port after `adjudicate_bug_close` admits the write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugCloseChecked {
    pub bug_ref: BugArchiveRef,
    pub target_status: Option<BugStatus>,
    pub resolution: Option<String>,
    pub allow_resolution: bool,
    pub closes_record: bool,
    pub discard: bool,
    pub from_zombie_ticket_reject: bool,
}

/// Execution metadata observed by runtime callers without wrapping `AdmittedBugTransition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugTransitionExecutionPlan {
    pub emit_status: bool,
    pub closes_record: bool,
    pub discard: bool,
    pub clear_resolution: bool,
    pub increment_reopen_count: bool,
}

/// Evaluates `BUG_CLOSE_ADJUDICATION_TABLE` via `adjudicate_bug_close`.
fn check_bug_close_guard(
    existing: &BugRecord,
    request: BugTransitionRequest,
) -> Result<BugCloseChecked, String> {
    let project = ProjectScopeId::parse(&existing.project_id)?;
    let bug_ref = BugArchiveRef::new(&existing.bug_id, project)?;
    let has_explicit_resolution = request
        .resolution
        .as_deref()
        .is_some_and(|r| !r.trim().is_empty())
        || existing
            .resolution
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty());
    let action = adjudicate_bug_close(BugCloseAdjudicationFacts {
        target_kind: BugCloseTargetKind::from_status(request.target_status),
        discard: request.discard,
        has_active_tickets: !request.active_ticket_ids.is_empty(),
        has_live_tasks: !request.live_task_ids.is_empty(),
        has_verified_delivery_after_reopen: request.has_verified_delivery_after_reopen,
        has_unverified_code_delivery: request.has_unverified_code_delivery,
        has_explicit_resolution,
    })?;
    match action {
        BugCloseAdjudicationAction::DenyDiscardRequiresClosed => {
            return Err("explicit discard requires status=\"closed\"".to_string());
        }
        BugCloseAdjudicationAction::DenyActiveTickets => {
            return Err(format_agent_error(
                AgentErrorCode::ActiveTicketBlocksTurnEnd,
                &format!(
                    "[ERP Bug 状态机拒绝] Bug/Feature `{}` 下仍有 {} 张未结案活跃 Ticket（{}），请先调用 ticket.resolve / ticket.reject 结案所有活跃 Ticket 后再关闭 Bug/Feature。",
                    existing.bug_id,
                    request.active_ticket_ids.len(),
                    request.active_ticket_ids.join(", ")
                ),
            ));
        }
        BugCloseAdjudicationAction::DenyLiveTasks => {
            return Err(format_agent_error(
                AgentErrorCode::LiveChildrenBlockClose,
                &format!(
                    "拒绝过早关闭业务档案 `{}`：仍有在途工程任务（{}）正在处理该档案。",
                    existing.bug_id,
                    request.live_task_ids.join(", ")
                ),
            ));
        }
        BugCloseAdjudicationAction::DenyMissingVerifiedDelivery => {
            return Err(format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "拒绝将业务档案 `{}` 标为已解决/关闭：关联工程任务的结构化结果尚未取得 verified_delivered 验收交付。",
                    existing.bug_id
                ),
            ));
        }
        BugCloseAdjudicationAction::AllowNonClosing
        | BugCloseAdjudicationAction::AllowDiscardClose
        | BugCloseAdjudicationAction::AllowVerifiedClose => {}
    }
    let closes_record = request.target_status.is_some_and(|st| st.is_closed_like());
    Ok(BugCloseChecked {
        bug_ref,
        target_status: request.target_status,
        resolution: request.resolution,
        allow_resolution: action != BugCloseAdjudicationAction::AllowDiscardClose,
        closes_record,
        discard: request.discard,
        from_zombie_ticket_reject: request.from_zombie_ticket_reject,
    })
}

fn evaluate_bug_fsm_transition_with_plan(
    existing: &BugRecord,
    checked: BugCloseChecked,
) -> Result<(AdmittedBugTransition, BugTransitionExecutionPlan), String> {
    let plan = if let Some(target) = checked.target_status {
        Some(evaluate_bug_transition(
            existing,
            target,
            checked.from_zombie_ticket_reject,
        )?)
    } else {
        None
    };
    let next_status = plan
        .as_ref()
        .map(|p| p.next_status)
        .unwrap_or(existing.status);
    let clear_resolution = plan.as_ref().is_some_and(|p| p.clear_resolution);
    let resolution = if checked.allow_resolution && !clear_resolution {
        checked.resolution.as_deref()
    } else {
        None
    };
    let exec_plan = BugTransitionExecutionPlan {
        emit_status: plan.is_some(),
        closes_record: checked.closes_record,
        discard: checked.discard,
        clear_resolution,
        increment_reopen_count: plan.as_ref().is_some_and(|p| p.increment_reopen_count),
    };
    Ok((
        AdmittedBugTransition::new(
            checked.bug_ref,
            existing.status,
            next_status,
            resolution,
        ),
        exec_plan,
    ))
}

fn evaluate_bug_fsm_transition_step(
    existing: &BugRecord,
    checked: BugCloseChecked,
) -> Result<AdmittedBugTransition, String> {
    evaluate_bug_fsm_transition_with_plan(existing, checked).map(|(admitted, _)| admitted)
}

/// Compile-time wired S2 Bug/Feature state-transition chip (`S2BugTransition`).
#[compile_chips(typed)]
pub fn s2_bug_transition(
) -> impl CompositeChip<BugRecord, BugTransitionRequest, AdmittedBugTransition> {
    StaticChain::bind_chips(
        "S2BugTransition",
        "bug_transition_request",
        "admitted_bug_transition",
        [
            Chip::new(
                "CheckBugCloseGuard",
                "bug_transition_request",
                "bug_close_checked",
                Effect::Pure,
                check_bug_close_guard,
            ),
            Chip::new(
                "EvaluateBugFsmTransition",
                "bug_close_checked",
                "admitted_bug_transition",
                Effect::Pure,
                evaluate_bug_fsm_transition_step,
            ),
        ],
    )
}

/// Runs the `s2_bug_transition` steps once and returns both `AdmittedBugTransition` and
/// `BugTransitionExecutionPlan` so runtime persistence performs zero redundant re-checks.
pub fn run_bug_transition_with_plan(
    existing: &BugRecord,
    request: BugTransitionRequest,
) -> Result<(AdmittedBugTransition, BugTransitionExecutionPlan), String> {
    let checked = check_bug_close_guard(existing, request)?;
    evaluate_bug_fsm_transition_with_plan(existing, checked)
}

// ---------------------------------------------------------------------------
// 3. S2BugDispatchChip:
//    CheckBugDispatchEnabled -> AdmitBugDispatchKind -> AdjudicateBugDispatchReuse
// ---------------------------------------------------------------------------

/// Input port for dispatching one Bug/Feature archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugDispatchRequest {
    pub to_implicit: bool,
    pub has_active_ticket: bool,
    pub has_existing_open_task: bool,
}

/// Port emitted after confirming `BugOp::DispatchTicket` is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchableBug {
    pub bug_ref: BugArchiveRef,
    pub to_implicit: bool,
    pub has_active_ticket: bool,
    pub has_existing_open_task: bool,
}

/// Port emitted after `evaluate_dispatch_kind_admission` and archive fact validation succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugDispatchKindAdmitted {
    pub bug_ref: BugArchiveRef,
    pub task_kind: TaskKind,
    pub canonical_kind: &'static str,
    pub to_implicit: bool,
    pub has_active_ticket: bool,
    pub has_existing_open_task: bool,
}

/// Execution plan observed by runtime callers without wrapping `AdmittedBugDispatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugDispatchExecutionPlan {
    pub reuse_action: BugDispatchReuseAction,
    pub task_kind: TaskKind,
    pub canonical_kind: &'static str,
}

/// Rejects closed/resolved archives before touching admission or reuse tables.
fn check_bug_dispatch_enabled(
    bug: &BugRecord,
    request: BugDispatchRequest,
) -> Result<DispatchableBug, String> {
    if !is_bug_op_enabled(bug.status, BugOp::DispatchTicket) {
        return Err("该单据已关闭/解决，请先重新打开后再派发".to_string());
    }
    let project = ProjectScopeId::parse(&bug.project_id)?;
    let bug_ref = BugArchiveRef::new(&bug.bug_id, project)?;
    Ok(DispatchableBug {
        bug_ref,
        to_implicit: request.to_implicit,
        has_active_ticket: request.has_active_ticket,
        has_existing_open_task: request.has_existing_open_task,
    })
}

/// Evaluates `SWARM_DISPATCH_ADMISSION_TABLE` and archive invariants for the Bug/Feature.
fn admit_bug_dispatch_kind(
    bug: &BugRecord,
    dispatchable: DispatchableBug,
) -> Result<BugDispatchKindAdmitted, String> {
    let admission = evaluate_dispatch_kind_admission(
        Some(bug.kind.as_str()),
        None,
        None,
        None,
        None,
    )?;
    validate_dispatch_archive_facts(
        &bug.project_id,
        admission,
        &[DispatchBugFact {
            bug_id: bug.bug_id.clone(),
            project_id: bug.project_id.clone(),
            kind: bug.kind.clone(),
            is_closed_like: bug.status.is_closed_like(),
        }],
        &[],
    )?;
    Ok(BugDispatchKindAdmitted {
        bug_ref: dispatchable.bug_ref,
        task_kind: admission.task_kind,
        canonical_kind: admission.canonical_kind.as_str(),
        to_implicit: dispatchable.to_implicit,
        has_active_ticket: dispatchable.has_active_ticket,
        has_existing_open_task: dispatchable.has_existing_open_task,
    })
}

fn adjudicate_bug_dispatch_reuse_with_plan(
    bug: &BugRecord,
    admitted: BugDispatchKindAdmitted,
) -> Result<(AdmittedBugDispatch, BugDispatchExecutionPlan), String> {
    let reuse_action = evaluate_bug_dispatch_reuse(BugDispatchReuseFacts {
        to_implicit: admitted.to_implicit,
        has_active_ticket: admitted.has_active_ticket,
        has_existing_open_task: admitted.has_existing_open_task,
    })?;
    let target_agent_key = if admitted.to_implicit {
        default_implicit_agent_for_project(&bug.project_id)
    } else {
        default_explicit_agent_for_project(&bug.project_id)
    };
    let plan = BugDispatchExecutionPlan {
        reuse_action,
        task_kind: admitted.task_kind,
        canonical_kind: admitted.canonical_kind,
    };
    Ok((AdmittedBugDispatch::new(admitted.bug_ref, &target_agent_key)?, plan))
}

fn adjudicate_bug_dispatch_reuse_step(
    bug: &BugRecord,
    admitted: BugDispatchKindAdmitted,
) -> Result<AdmittedBugDispatch, String> {
    adjudicate_bug_dispatch_reuse_with_plan(bug, admitted).map(|(dispatched, _)| dispatched)
}

/// Compile-time wired S2 Bug/Feature dispatch admission chip (`S2BugDispatch`).
#[compile_chips(typed)]
pub fn s2_bug_dispatch(
) -> impl CompositeChip<BugRecord, BugDispatchRequest, AdmittedBugDispatch> {
    StaticChain::bind_chips(
        "S2BugDispatch",
        "bug_dispatch_request",
        "admitted_bug_dispatch",
        [
            Chip::new(
                "CheckBugDispatchEnabled",
                "bug_dispatch_request",
                "dispatchable_bug",
                Effect::Pure,
                check_bug_dispatch_enabled,
            ),
            Chip::new(
                "AdmitBugDispatchKind",
                "dispatchable_bug",
                "bug_dispatch_kind_admitted",
                Effect::Pure,
                admit_bug_dispatch_kind,
            ),
            Chip::new(
                "AdjudicateBugDispatchReuse",
                "bug_dispatch_kind_admitted",
                "admitted_bug_dispatch",
                Effect::Pure,
                adjudicate_bug_dispatch_reuse_step,
            ),
        ],
    )
}

/// Runs the `s2_bug_dispatch` steps once and returns both `AdmittedBugDispatch` and
/// `BugDispatchExecutionPlan` so runtime persistence performs zero redundant re-checks.
pub fn run_bug_dispatch_with_plan(
    bug: &BugRecord,
    request: BugDispatchRequest,
) -> Result<(AdmittedBugDispatch, BugDispatchExecutionPlan), String> {
    let dispatchable = check_bug_dispatch_enabled(bug, request)?;
    let kind_admitted = admit_bug_dispatch_kind(bug, dispatchable)?;
    adjudicate_bug_dispatch_reuse_with_plan(bug, kind_admitted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bug(status: BugStatus, kind: BugKind) -> BugRecord {
        BugRecord {
            bug_id: "BUG-p1-0001".into(),
            project_id: "p1".into(),
            kind,
            title: "Sample bug".into(),
            description: "Repro".into(),
            status,
            severity: Some("p1".into()),
            source: "user".into(),
            reopen_count: 0,
            reopened_at: None,
            discarded: false,
            tags: vec![],
            evidence: vec![],
            linked_ticket_ids: vec![],
            resolution: None,
            created_by: "user".into(),
            created_at: "2026-12-14T00:00:00Z".into(),
            updated_at: "2026-12-14T00:00:00Z".into(),
        }
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s2_chips() {
        let create_insp = s2_bug_create().inspect();
        let create_names: Vec<_> = create_insp.execution.iter().map(|s| s.chip.as_str()).collect();
        assert_eq!(create_names, ["ValidateBugCreateScope", "NormalizeBugCreate"]);
        pipeline_runtime::graph_topology(&create_insp.graph).unwrap();
        assert_eq!(create_insp.graph.id, "S2BugCreate");

        let transition_insp = s2_bug_transition().inspect();
        let transition_names: Vec<_> = transition_insp.execution.iter().map(|s| s.chip.as_str()).collect();
        assert_eq!(
            transition_names,
            ["CheckBugCloseGuard", "EvaluateBugFsmTransition"]
        );
        pipeline_runtime::graph_topology(&transition_insp.graph).unwrap();
        assert_eq!(transition_insp.graph.id, "S2BugTransition");

        let dispatch_insp = s2_bug_dispatch().inspect();
        let dispatch_names: Vec<_> = dispatch_insp.execution.iter().map(|s| s.chip.as_str()).collect();
        assert_eq!(
            dispatch_names,
            [
                "CheckBugDispatchEnabled",
                "AdmitBugDispatchKind",
                "AdjudicateBugDispatchReuse"
            ]
        );
        pipeline_runtime::graph_topology(&dispatch_insp.graph).unwrap();
        assert_eq!(dispatch_insp.graph.id, "S2BugDispatch");
    }

    #[test]
    fn create_chip_normalizes_and_rejects_invalid_inputs() {
        let admitted = s2_bug_create()
            .run(
                &DEFAULT_S2_BUG_CREATE_POLICY_TABLE,
                BugCreateRequest {
                    project_id: Some(" p1 ".into()),
                    project_exists: true,
                    kind: BugKind::Bug,
                    title: " [P0] Crash on boot ".into(),
                    description: "   ".into(),
                    severity: None,
                    created_by: "user".into(),
                },
            )
            .unwrap();
        assert_eq!(admitted.project.as_str(), "p1");
        assert_eq!(admitted.title, "[P0] Crash on boot");
        assert_eq!(admitted.description, "[P0] Crash on boot");
        assert_eq!(admitted.severity, "p0");

        let blank_title = s2_bug_create()
            .run(
                &DEFAULT_S2_BUG_CREATE_POLICY_TABLE,
                BugCreateRequest {
                    project_id: Some("p1".into()),
                    project_exists: true,
                    kind: BugKind::Bug,
                    title: "  ".into(),
                    description: "desc".into(),
                    severity: None,
                    created_by: "user".into(),
                },
            )
            .unwrap_err();
        assert!(blank_title.contains("title is required"), "{blank_title}");

        let missing_proj = s2_bug_create()
            .run(
                &DEFAULT_S2_BUG_CREATE_POLICY_TABLE,
                BugCreateRequest {
                    project_id: Some("missing-proj".into()),
                    project_exists: false,
                    kind: BugKind::Feature,
                    title: "Valid".into(),
                    description: "desc".into(),
                    severity: Some("p1".into()),
                    created_by: "user".into(),
                },
            )
            .unwrap_err();
        assert!(missing_proj.contains("目标项目不存在"), "{missing_proj}");

        let relaxed = S2BugCreatePolicyTable {
            require_registered_non_global_project: false,
            fallback_description_to_title: false,
            ..DEFAULT_S2_BUG_CREATE_POLICY_TABLE
        };
        let admitted_relaxed = s2_bug_create()
            .run(
                &relaxed,
                BugCreateRequest {
                    project_id: Some("unregistered-proj".into()),
                    project_exists: false,
                    kind: BugKind::Feature,
                    title: "Valid".into(),
                    description: "   ".into(),
                    severity: Some("p2".into()),
                    created_by: "user".into(),
                },
            )
            .unwrap();
        assert_eq!(admitted_relaxed.project.as_str(), "unregistered-proj");
        assert_eq!(admitted_relaxed.description, "");
    }

    #[test]
    fn transition_chip_blocks_invalid_closes_and_clears_resolution_on_reopen() {
        let in_progress = sample_bug(BugStatus::InProgress, BugKind::Bug);
        let err_active = s2_bug_transition()
            .run(
                &in_progress,
                BugTransitionRequest {
                    target_status: Some(BugStatus::Resolved),
                    discard: false,
                    resolution: Some("fixed".into()),
                    active_ticket_ids: vec!["TKT-1".into()],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: true,
                    has_unverified_code_delivery: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap_err();
        assert!(err_active.contains("TKT-1"), "{err_active}");

        let err_unverified = s2_bug_transition()
            .run(
                &in_progress,
                BugTransitionRequest {
                    target_status: Some(BugStatus::Closed),
                    discard: false,
                    resolution: Some("fixed".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    has_unverified_code_delivery: true,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap_err();
        assert!(err_unverified.contains("verified_delivered"), "{err_unverified}");

        // Zero-write / external-merge closure with explicit resolution succeeds without verified_delivered.
        let external_closed = s2_bug_transition()
            .run(
                &in_progress,
                BugTransitionRequest {
                    target_status: Some(BugStatus::Resolved),
                    discard: false,
                    resolution: Some("already fixed on origin/main".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    has_unverified_code_delivery: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap();
        assert_eq!(external_closed.to, BugStatus::Resolved);
        assert_eq!(
            external_closed.resolution.as_deref(),
            Some("already fixed on origin/main")
        );

        // Closing via discard strips resolution and succeeds without verified delivery.
        let discarded = s2_bug_transition()
            .run(
                &in_progress,
                BugTransitionRequest {
                    target_status: Some(BugStatus::Closed),
                    discard: true,
                    resolution: Some("should strip".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    has_unverified_code_delivery: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap();
        assert_eq!(discarded.to, BugStatus::Closed);
        assert_eq!(discarded.resolution, None);

        // Reopening a closed bug via target Open clears resolution and maps to Reopened.
        let mut closed = sample_bug(BugStatus::Closed, BugKind::Bug);
        closed.resolution = Some("old fix".into());
        let (reopened, plan) = run_bug_transition_with_plan(
            &closed,
            BugTransitionRequest {
                target_status: Some(BugStatus::Open),
                discard: false,
                resolution: Some("stale".into()),
                active_ticket_ids: vec![],
                live_task_ids: vec![],
                has_verified_delivery_after_reopen: false,
                has_unverified_code_delivery: false,
                from_zombie_ticket_reject: false,
            },
        )
        .unwrap();
        assert_eq!(reopened.to, BugStatus::Reopened);
        assert_eq!(reopened.resolution, None);
        assert!(plan.clear_resolution);
        assert!(plan.increment_reopen_count);

        let reopened_via_chip = s2_bug_transition()
            .run(
                &closed,
                BugTransitionRequest {
                    target_status: Some(BugStatus::Open),
                    discard: false,
                    resolution: Some("stale".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    has_unverified_code_delivery: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap();
        assert_eq!(reopened_via_chip, reopened);
    }

    #[test]
    fn dispatch_chip_rejects_closed_redispatch_and_records_reuse_plan() {
        let closed = sample_bug(BugStatus::Closed, BugKind::Bug);
        let closed_err = s2_bug_dispatch()
            .run(
                &closed,
                BugDispatchRequest {
                    to_implicit: false,
                    has_active_ticket: false,
                    has_existing_open_task: false,
                },
            )
            .unwrap_err();
        assert!(closed_err.contains("已关闭/解决"), "{closed_err}");

        let open_feature = sample_bug(BugStatus::Open, BugKind::Feature);
        let (admitted, plan) = run_bug_dispatch_with_plan(
            &open_feature,
            BugDispatchRequest {
                to_implicit: true,
                has_active_ticket: false,
                has_existing_open_task: false,
            },
        )
        .unwrap();
        assert_eq!(admitted.target_agent_key, "p1:implicit");
        assert_eq!(plan.reuse_action, BugDispatchReuseAction::CreateImplicitExecutionTask);
        assert_eq!(plan.task_kind, TaskKind::Coding);
        assert_eq!(plan.canonical_kind, "feature");

        let via_chip = s2_bug_dispatch()
            .run(
                &open_feature,
                BugDispatchRequest {
                    to_implicit: true,
                    has_active_ticket: false,
                    has_existing_open_task: false,
                },
            )
            .unwrap();
        assert_eq!(via_chip, admitted);
    }
}
