//! S2 Archive (`Bug` / `Feature`): pure compile-time-typed `CompositeChip` pipelines.
//!
//! Three chips cover the S2 archive lifecycle:
//! - `S2_BUG_CREATE`: `ValidateBugCreateScope -> NormalizeBugCreate` -> `AdmittedBugCreate`
//! - `S2_BUG_TRANSITION`: `CheckBugCloseGuard -> EvaluateBugFsmTransition` -> `AdmittedBugTransition`
//! - `S2_BUG_DISPATCH`: `CheckBugDispatchEnabled -> AdmitBugDispatchKind -> AdjudicateBugDispatchReuse`
//!   -> `AdmittedBugDispatch`
//!
//! All discrete decisions evaluate the shared `bug_fsm_op` / `dispatch_policy_op` tables via
//! `appsdk_table_engine::find_rule` (`Mode::Unique`). Runtime persistence lives solely in
//! `ha_runtime::subjects::s2_archive`.

use crate::bug_op::normalize_bug_severity;
use crate::chip::{Chain2, Chain3, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::fsm::bug_fsm_op::{
    adjudicate_bug_close, evaluate_bug_dispatch_reuse, evaluate_bug_transition, is_bug_op_enabled,
    BugCloseAdjudicationAction, BugCloseAdjudicationFacts, BugCloseTargetKind, BugDispatchReuseAction,
    BugDispatchReuseFacts, BugOp,
};
use crate::fsm::{
    evaluate_dispatch_kind_admission, format_agent_error, validate_dispatch_archive_facts,
    AgentErrorCode, DispatchBugFact,
};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, is_global_project,
    AdmittedBugCreate, AdmittedBugDispatch, AdmittedBugTransition, BugArchiveRef, BugKind,
    BugRecord, BugStatus, ProjectScopeId, TaskKind, DEFAULT_GLOBAL_PROJECT_ID,
};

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

/// Validates non-empty title and target project scope before normalization.
pub struct ValidateBugCreateScope;

impl TypedChip<(), BugCreateRequest, ValidatedBugCreate, String> for ValidateBugCreateScope {
    fn run(&self, _: &(), request: BugCreateRequest) -> Result<ValidatedBugCreate, String> {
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
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let project = ProjectScopeId::parse(pid)?;
        if !is_global_project(project.as_str()) && !request.project_exists {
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateBugCreateScope",
            "bug_create_request",
            "validated_bug_create",
            ChipEffect::Pure,
        )]
    }
}

/// Normalizes severity (`p0`..`p3`), description fallback, and constructs `AdmittedBugCreate`.
pub struct NormalizeBugCreate;

impl TypedChip<(), ValidatedBugCreate, AdmittedBugCreate, String> for NormalizeBugCreate {
    fn run(&self, _: &(), validated: ValidatedBugCreate) -> Result<AdmittedBugCreate, String> {
        let description = if validated.description.is_empty() {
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "NormalizeBugCreate",
            "validated_bug_create",
            "admitted_bug_create",
            ChipEffect::Pure,
        )]
    }
}

pub type S2BugCreateChip =
    Composite<Chain2<ValidateBugCreateScope, NormalizeBugCreate, ValidatedBugCreate>>;

/// Single authoritative S2 Bug/Feature creation chip.
pub static S2_BUG_CREATE: S2BugCreateChip = Composite::new(
    "S2BugCreate",
    Chain2::new(ValidateBugCreateScope, NormalizeBugCreate),
);

// ---------------------------------------------------------------------------
// 2. S2BugTransitionChip: CheckBugCloseGuard -> EvaluateBugFsmTransition
// ---------------------------------------------------------------------------

/// Raw Bug/Feature update/close request plus runtime active-work facts.
#[derive(Debug, Clone, PartialEq)]
pub struct BugTransitionRequest {
    pub existing: BugRecord,
    pub target_status: Option<BugStatus>,
    pub discard: bool,
    pub resolution: Option<String>,
    pub active_ticket_ids: Vec<String>,
    pub live_task_ids: Vec<String>,
    pub has_verified_delivery_after_reopen: bool,
    pub from_zombie_ticket_reject: bool,
}

/// Intermediate port after `adjudicate_bug_close` admits the write.
#[derive(Debug, Clone, PartialEq)]
pub struct BugCloseChecked {
    pub bug_ref: BugArchiveRef,
    pub existing: BugRecord,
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
pub struct CheckBugCloseGuard;

impl TypedChip<(), BugTransitionRequest, BugCloseChecked, String> for CheckBugCloseGuard {
    fn run(&self, _: &(), request: BugTransitionRequest) -> Result<BugCloseChecked, String> {
        let project = ProjectScopeId::parse(&request.existing.project_id)?;
        let bug_ref = BugArchiveRef::new(&request.existing.bug_id, project)?;
        let action = adjudicate_bug_close(BugCloseAdjudicationFacts {
            target_kind: BugCloseTargetKind::from_status(request.target_status),
            discard: request.discard,
            has_active_tickets: !request.active_ticket_ids.is_empty(),
            has_live_tasks: !request.live_task_ids.is_empty(),
            has_verified_delivery_after_reopen: request.has_verified_delivery_after_reopen,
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
                        request.existing.bug_id,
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
                        request.existing.bug_id,
                        request.live_task_ids.join(", ")
                    ),
                ));
            }
            BugCloseAdjudicationAction::DenyMissingVerifiedDelivery => {
                return Err(format_agent_error(
                    AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "拒绝将业务档案 `{}` 标为已解决/关闭：关联工程任务的结构化结果尚未取得 verified_delivered 验收交付。",
                        request.existing.bug_id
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
            existing: request.existing,
            target_status: request.target_status,
            resolution: request.resolution,
            allow_resolution: action != BugCloseAdjudicationAction::AllowDiscardClose,
            closes_record,
            discard: request.discard,
            from_zombie_ticket_reject: request.from_zombie_ticket_reject,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "CheckBugCloseGuard",
            "bug_transition_request",
            "bug_close_checked",
            ChipEffect::Pure,
        )]
    }
}

/// Evaluates `BUG_TRANSITIONS` via `evaluate_bug_transition` and emits `AdmittedBugTransition`.
pub struct EvaluateBugFsmTransition;

impl EvaluateBugFsmTransition {
    fn evaluate_with_plan(
        checked: BugCloseChecked,
    ) -> Result<(AdmittedBugTransition, BugTransitionExecutionPlan), String> {
        let plan = if let Some(target) = checked.target_status {
            Some(evaluate_bug_transition(
                &checked.existing,
                target,
                checked.from_zombie_ticket_reject,
            )?)
        } else {
            None
        };
        let next_status = plan
            .as_ref()
            .map(|p| p.next_status)
            .unwrap_or(checked.existing.status);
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
                checked.existing.status,
                next_status,
                resolution,
            ),
            exec_plan,
        ))
    }
}

impl TypedChip<(), BugCloseChecked, AdmittedBugTransition, String> for EvaluateBugFsmTransition {
    fn run(&self, _: &(), checked: BugCloseChecked) -> Result<AdmittedBugTransition, String> {
        Self::evaluate_with_plan(checked).map(|(admitted, _)| admitted)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "EvaluateBugFsmTransition",
            "bug_close_checked",
            "admitted_bug_transition",
            ChipEffect::Pure,
        )]
    }
}

pub type S2BugTransitionChip =
    Composite<Chain2<CheckBugCloseGuard, EvaluateBugFsmTransition, BugCloseChecked>>;

/// Single authoritative S2 Bug/Feature state-transition chip.
pub static S2_BUG_TRANSITION: S2BugTransitionChip = Composite::new(
    "S2BugTransition",
    Chain2::new(CheckBugCloseGuard, EvaluateBugFsmTransition),
);

/// Runs the `S2_BUG_TRANSITION` steps once and returns both `AdmittedBugTransition` and
/// `BugTransitionExecutionPlan` so runtime persistence performs zero redundant re-checks.
pub fn run_bug_transition_with_plan(
    request: BugTransitionRequest,
) -> Result<(AdmittedBugTransition, BugTransitionExecutionPlan), String> {
    let checked = CheckBugCloseGuard.run(&(), request)?;
    EvaluateBugFsmTransition::evaluate_with_plan(checked)
}

// ---------------------------------------------------------------------------
// 3. S2BugDispatchChip:
//    CheckBugDispatchEnabled -> AdmitBugDispatchKind -> AdjudicateBugDispatchReuse
// ---------------------------------------------------------------------------

/// Input port for dispatching one Bug/Feature archive.
#[derive(Debug, Clone, PartialEq)]
pub struct BugDispatchRequest {
    pub bug: BugRecord,
    pub to_implicit: bool,
    pub has_active_ticket: bool,
    pub has_existing_open_task: bool,
}

/// Port emitted after confirming `BugOp::DispatchTicket` is enabled.
#[derive(Debug, Clone, PartialEq)]
pub struct DispatchableBug {
    pub bug_ref: BugArchiveRef,
    pub bug: BugRecord,
    pub to_implicit: bool,
    pub has_active_ticket: bool,
    pub has_existing_open_task: bool,
}

/// Port emitted after `evaluate_dispatch_kind_admission` and archive fact validation succeed.
#[derive(Debug, Clone, PartialEq)]
pub struct BugDispatchKindAdmitted {
    pub bug_ref: BugArchiveRef,
    pub bug: BugRecord,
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
pub struct CheckBugDispatchEnabled;

impl TypedChip<(), BugDispatchRequest, DispatchableBug, String> for CheckBugDispatchEnabled {
    fn run(&self, _: &(), request: BugDispatchRequest) -> Result<DispatchableBug, String> {
        if !is_bug_op_enabled(request.bug.status, BugOp::DispatchTicket) {
            return Err("该单据已关闭/解决，请先重新打开后再派发".to_string());
        }
        let project = ProjectScopeId::parse(&request.bug.project_id)?;
        let bug_ref = BugArchiveRef::new(&request.bug.bug_id, project)?;
        Ok(DispatchableBug {
            bug_ref,
            bug: request.bug,
            to_implicit: request.to_implicit,
            has_active_ticket: request.has_active_ticket,
            has_existing_open_task: request.has_existing_open_task,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "CheckBugDispatchEnabled",
            "bug_dispatch_request",
            "dispatchable_bug",
            ChipEffect::Pure,
        )]
    }
}

/// Evaluates `SWARM_DISPATCH_ADMISSION_TABLE` and archive invariants for the Bug/Feature.
pub struct AdmitBugDispatchKind;

impl TypedChip<(), DispatchableBug, BugDispatchKindAdmitted, String> for AdmitBugDispatchKind {
    fn run(&self, _: &(), dispatchable: DispatchableBug) -> Result<BugDispatchKindAdmitted, String> {
        let admission = evaluate_dispatch_kind_admission(
            Some(dispatchable.bug.kind.as_str()),
            None,
            None,
            None,
            None,
        )?;
        validate_dispatch_archive_facts(
            &dispatchable.bug.project_id,
            admission,
            &[DispatchBugFact {
                bug_id: dispatchable.bug.bug_id.clone(),
                project_id: dispatchable.bug.project_id.clone(),
                kind: dispatchable.bug.kind.clone(),
                is_closed_like: dispatchable.bug.status.is_closed_like(),
            }],
            &[],
        )?;
        Ok(BugDispatchKindAdmitted {
            bug_ref: dispatchable.bug_ref,
            bug: dispatchable.bug,
            task_kind: admission.task_kind,
            canonical_kind: admission.canonical_kind.as_str(),
            to_implicit: dispatchable.to_implicit,
            has_active_ticket: dispatchable.has_active_ticket,
            has_existing_open_task: dispatchable.has_existing_open_task,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdmitBugDispatchKind",
            "dispatchable_bug",
            "bug_dispatch_kind_admitted",
            ChipEffect::Pure,
        )]
    }
}

/// Evaluates `BUG_DISPATCH_REUSE_TABLE` and binds the target principal agent key.
pub struct AdjudicateBugDispatchReuse;

impl AdjudicateBugDispatchReuse {
    fn adjudicate_with_plan(
        admitted: BugDispatchKindAdmitted,
    ) -> Result<(AdmittedBugDispatch, BugDispatchExecutionPlan), String> {
        let reuse_action = evaluate_bug_dispatch_reuse(BugDispatchReuseFacts {
            to_implicit: admitted.to_implicit,
            has_active_ticket: admitted.has_active_ticket,
            has_existing_open_task: admitted.has_existing_open_task,
        })?;
        let target_agent_key = if admitted.to_implicit {
            default_implicit_agent_for_project(&admitted.bug.project_id)
        } else {
            default_explicit_agent_for_project(&admitted.bug.project_id)
        };
        let plan = BugDispatchExecutionPlan {
            reuse_action,
            task_kind: admitted.task_kind,
            canonical_kind: admitted.canonical_kind,
        };
        Ok((AdmittedBugDispatch::new(admitted.bug_ref, &target_agent_key)?, plan))
    }
}

impl TypedChip<(), BugDispatchKindAdmitted, AdmittedBugDispatch, String>
    for AdjudicateBugDispatchReuse
{
    fn run(&self, _: &(), admitted: BugDispatchKindAdmitted) -> Result<AdmittedBugDispatch, String> {
        Self::adjudicate_with_plan(admitted).map(|(dispatched, _)| dispatched)
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdjudicateBugDispatchReuse",
            "bug_dispatch_kind_admitted",
            "admitted_bug_dispatch",
            ChipEffect::Pure,
        )]
    }
}

pub type S2BugDispatchChip = Composite<
    Chain3<
        CheckBugDispatchEnabled,
        AdmitBugDispatchKind,
        AdjudicateBugDispatchReuse,
        DispatchableBug,
        BugDispatchKindAdmitted,
    >,
>;

/// Single authoritative S2 Bug/Feature dispatch admission chip.
pub static S2_BUG_DISPATCH: S2BugDispatchChip = Composite::new(
    "S2BugDispatch",
    Chain3::new(
        CheckBugDispatchEnabled,
        AdmitBugDispatchKind,
        AdjudicateBugDispatchReuse,
    ),
);

/// Runs the `S2_BUG_DISPATCH` steps once and returns both `AdmittedBugDispatch` and
/// `BugDispatchExecutionPlan` so runtime persistence performs zero redundant re-checks.
pub fn run_bug_dispatch_with_plan(
    request: BugDispatchRequest,
) -> Result<(AdmittedBugDispatch, BugDispatchExecutionPlan), String> {
    let dispatchable = CheckBugDispatchEnabled.run(&(), request)?;
    let kind_admitted = AdmitBugDispatchKind.run(&(), dispatchable)?;
    AdjudicateBugDispatchReuse::adjudicate_with_plan(kind_admitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};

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
        let create_steps = S2_BUG_CREATE.inspect();
        let create_names: Vec<_> = create_steps.iter().map(|s| s.name).collect();
        assert_eq!(create_names, ["ValidateBugCreateScope", "NormalizeBugCreate"]);
        verify_port_wiring(&create_steps).unwrap();
        assert_eq!(S2_BUG_CREATE.name(), "S2BugCreate");

        let transition_steps = S2_BUG_TRANSITION.inspect();
        let transition_names: Vec<_> = transition_steps.iter().map(|s| s.name).collect();
        assert_eq!(
            transition_names,
            ["CheckBugCloseGuard", "EvaluateBugFsmTransition"]
        );
        verify_port_wiring(&transition_steps).unwrap();
        assert_eq!(S2_BUG_TRANSITION.name(), "S2BugTransition");

        let dispatch_steps = S2_BUG_DISPATCH.inspect();
        let dispatch_names: Vec<_> = dispatch_steps.iter().map(|s| s.name).collect();
        assert_eq!(
            dispatch_names,
            [
                "CheckBugDispatchEnabled",
                "AdmitBugDispatchKind",
                "AdjudicateBugDispatchReuse"
            ]
        );
        verify_port_wiring(&dispatch_steps).unwrap();
        assert_eq!(S2_BUG_DISPATCH.name(), "S2BugDispatch");
    }

    #[test]
    fn dagpipe_graph_arcs_match_s2_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s2-bug-lifecycle.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(nodes.len(), 9);
        assert_eq!(edges.len(), 8);

        // Verify every SESE edge connects consecutive nodes cleanly by matching port IDs.
        for (idx, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[idx]["id"]);
            assert_eq!(edge["to"], nodes[idx + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx]["output"]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx + 1]["inputs"][0]);
        }

        // Verify Create, Dispatch, and Transition chip steps align port-for-port with graph segments.
        let create_steps = S2_BUG_CREATE.inspect();
        for (node, step) in nodes[0..2].iter().zip(&create_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let dispatch_steps = S2_BUG_DISPATCH.inspect();
        for (node, step) in nodes[3..6].iter().zip(&dispatch_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let transition_steps = S2_BUG_TRANSITION.inspect();
        for (node, step) in nodes[7..9].iter().zip(&transition_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
    }

    #[test]
    fn create_chip_normalizes_and_rejects_invalid_inputs() {
        let admitted = S2_BUG_CREATE
            .run(
                &(),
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

        let blank_title = S2_BUG_CREATE
            .run(
                &(),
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

        let missing_proj = S2_BUG_CREATE
            .run(
                &(),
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
    }

    #[test]
    fn transition_chip_blocks_invalid_closes_and_clears_resolution_on_reopen() {
        let in_progress = sample_bug(BugStatus::InProgress, BugKind::Bug);
        let err_active = S2_BUG_TRANSITION
            .run(
                &(),
                BugTransitionRequest {
                    existing: in_progress.clone(),
                    target_status: Some(BugStatus::Resolved),
                    discard: false,
                    resolution: Some("fixed".into()),
                    active_ticket_ids: vec!["TKT-1".into()],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: true,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap_err();
        assert!(err_active.contains("TKT-1"), "{err_active}");

        let err_unverified = S2_BUG_TRANSITION
            .run(
                &(),
                BugTransitionRequest {
                    existing: in_progress.clone(),
                    target_status: Some(BugStatus::Closed),
                    discard: false,
                    resolution: Some("fixed".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap_err();
        assert!(err_unverified.contains("verified_delivered"), "{err_unverified}");

        // Closing via discard strips resolution and succeeds without verified delivery.
        let discarded = S2_BUG_TRANSITION
            .run(
                &(),
                BugTransitionRequest {
                    existing: in_progress,
                    target_status: Some(BugStatus::Closed),
                    discard: true,
                    resolution: Some("should strip".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap();
        assert_eq!(discarded.to, BugStatus::Closed);
        assert_eq!(discarded.resolution, None);

        // Reopening a closed bug via target Open clears resolution and maps to Reopened.
        let mut closed = sample_bug(BugStatus::Closed, BugKind::Bug);
        closed.resolution = Some("old fix".into());
        let (reopened, plan) = run_bug_transition_with_plan(BugTransitionRequest {
            existing: closed.clone(),
            target_status: Some(BugStatus::Open),
            discard: false,
            resolution: Some("stale".into()),
            active_ticket_ids: vec![],
            live_task_ids: vec![],
            has_verified_delivery_after_reopen: false,
            from_zombie_ticket_reject: false,
        })
        .unwrap();
        assert_eq!(reopened.to, BugStatus::Reopened);
        assert_eq!(reopened.resolution, None);
        assert!(plan.clear_resolution);
        assert!(plan.increment_reopen_count);

        let reopened_via_chip = S2_BUG_TRANSITION
            .run(
                &(),
                BugTransitionRequest {
                    existing: closed,
                    target_status: Some(BugStatus::Open),
                    discard: false,
                    resolution: Some("stale".into()),
                    active_ticket_ids: vec![],
                    live_task_ids: vec![],
                    has_verified_delivery_after_reopen: false,
                    from_zombie_ticket_reject: false,
                },
            )
            .unwrap();
        assert_eq!(reopened_via_chip, reopened);
    }

    #[test]
    fn dispatch_chip_rejects_closed_redispatch_and_records_reuse_plan() {
        let closed = sample_bug(BugStatus::Closed, BugKind::Bug);
        let closed_err = S2_BUG_DISPATCH
            .run(
                &(),
                BugDispatchRequest {
                    bug: closed,
                    to_implicit: false,
                    has_active_ticket: false,
                    has_existing_open_task: false,
                },
            )
            .unwrap_err();
        assert!(closed_err.contains("已关闭/解决"), "{closed_err}");

        let open_feature = sample_bug(BugStatus::Open, BugKind::Feature);
        let (admitted, plan) = run_bug_dispatch_with_plan(BugDispatchRequest {
            bug: open_feature.clone(),
            to_implicit: true,
            has_active_ticket: false,
            has_existing_open_task: false,
        })
        .unwrap();
        assert_eq!(admitted.target_agent_key, "p1:implicit");
        assert_eq!(plan.reuse_action, BugDispatchReuseAction::CreateImplicitExecutionTask);
        assert_eq!(plan.task_kind, TaskKind::Coding);
        assert_eq!(plan.canonical_kind, "feature");

        let via_chip = S2_BUG_DISPATCH
            .run(
                &(),
                BugDispatchRequest {
                    bug: open_feature,
                    to_implicit: true,
                    has_active_ticket: false,
                    has_existing_open_task: false,
                },
            )
            .unwrap();
        assert_eq!(via_chip, admitted);
    }
}
