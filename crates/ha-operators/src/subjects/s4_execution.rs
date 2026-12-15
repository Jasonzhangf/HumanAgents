//! S4 Execution (`Task` create admission, wakeup routing, and mutation planning).
//!
//! Three typed `CompositeChip`s backed by `appsdk_table_engine` operators:
//! - `S4_TASK_CREATE_ADMISSION`:
//!   `ValidateInboundTrust -> NormalizeTaskIdentityAndLineage -> AdjudicateWaitGraphAdmission`
//!   -> `AdmittedTaskCreate`
//! - `S4_TASK_WAKEUP`:
//!   `CheckWakeupIdempotency -> PlanTaskWakeupRoute` -> `AdmittedTaskWakeup`
//! - `S4_TASK_MUTATION`:
//!   `ValidateTaskMutationTarget -> PlanRunningDeliveryOrPatch` -> `AdmittedTaskMutation`
//!
//! All steps are 100% IO-free; persistence and scheduling execute in `ha-runtime`.

use crate::chip::{Chain2, Chain3, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::dag_sched_op::validate_task_wait_graph_admission;
use crate::fsm::dispatch_policy_op::resolve_collab_delivery_event_id;
use crate::fsm::task_fsm_op::task_waits_for_approval;
use crate::fsm::{
    classify_task_input_source, default_task_kind_for_ticket, evaluate_dispatch_kind_admission,
    evaluate_task_stage_update, evaluate_task_ticket_reuse, evaluate_task_transition,
    format_agent_error, is_external_inbound_role_allowed, lookup_role_policy_for_key,
    lookup_task_dispatch_policy, validate_task_ticket_kind_coupling, validate_write_scope_authority,
    AgentErrorCode, RoleProfileId, TaskOp, TaskOpContext, TaskTicketReuseAction,
    TaskTicketReuseFacts,
};
use crate::task_ops::TaskCreateInput;
use ha_types::{
    default_explicit_agent_for_project, is_design_agent_key, parse_canonical_agent_key,
    project_id_from_agent_key, AdmittedTaskCreate, AdmittedTaskMutation, AdmittedTaskWakeup,
    AgentKeyParseReason, ConsoleAgentRole, KernelError, ProjectScopeId, SubagentRole,
    TaskCategory, TaskCreateRoute, TaskCreateTrust, TaskExecutionRef, TaskKind, TaskMutationMode,
    TaskSnapshot, TaskStage, TaskStatus, TaskWakeupRoute, TicketStatus, DEFAULT_CEO_AGENT_KEY,
    DEFAULT_GLOBAL_PROJECT_ID,
};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// 1. S4_TASK_CREATE_ADMISSION
//    ValidateInboundTrust -> NormalizeTaskIdentityAndLineage -> AdjudicateWaitGraphAdmission
// ---------------------------------------------------------------------------

/// Ticket coupling facts resolved at the S4 admission boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundTicketFacts {
    pub ticket_id: String,
    pub project_id: String,
    pub kind: String,
    pub status: TicketStatus,
    pub has_bugs: bool,
}

/// Raw Task creation admission request entering `S4_TASK_CREATE_ADMISSION`.
#[derive(Debug, Clone)]
pub struct TaskCreateAdmissionRequest {
    pub input: TaskCreateInput,
    pub trust: TaskCreateTrust,
    pub auto_dispatch: bool,
    pub wait_graph_prevalidated: bool,
    pub fallback_task_id: String,
    pub reviewer_parent_snapshot: Option<TaskSnapshot>,
    pub bound_ticket: Option<BoundTicketFacts>,
}

/// Intermediate port emitted after verifying caller trust boundary (`External` vs `Internal`).
#[derive(Debug, Clone)]
pub struct ValidatedTaskCreateTrust {
    pub input: TaskCreateInput,
    pub auto_dispatch: bool,
    pub wait_graph_prevalidated: bool,
    pub fallback_task_id: String,
    pub reviewer_parent_snapshot: Option<TaskSnapshot>,
    pub bound_ticket: Option<BoundTicketFacts>,
}

/// Intermediate port emitted after normalizing IDs, `:role` keys, ticket coupling, and write scope.
#[derive(Debug, Clone)]
pub struct NormalizedTaskCreate {
    pub candidate_task_id: String,
    pub project: Option<ProjectScopeId>,
    pub input: TaskCreateInput,
    pub auto_dispatch: bool,
    pub wait_graph_prevalidated: bool,
    pub bound_ticket: Option<BoundTicketFacts>,
    pub worktree_path: Option<String>,
}

fn describe_parse_reason(reason: AgentKeyParseReason) -> String {
    reason.to_string()
}

fn assert_external_target_field(field: &str, raw_target: &str) -> Result<(), KernelError> {
    let canonical = parse_canonical_agent_key(raw_target).map_err(|e| {
        KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!("{field}：{}", describe_parse_reason(e.reason)),
        }
    })?;
    if !is_external_inbound_role_allowed(canonical.role) {
        return Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!(
                "{field}：外部入口仅允许项目显式主角色与 {DEFAULT_CEO_AGENT_KEY} 目标"
            ),
        });
    }
    if canonical.role == ConsoleAgentRole::Ceo && !canonical.is_global {
        return Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!(
                "{field}：ceo 目标必须是全局作用域 {DEFAULT_CEO_AGENT_KEY}，禁止项目级寻址"
            ),
        });
    }
    Ok(())
}

/// Step 1 of `S4_TASK_CREATE_ADMISSION`: enforces `CreateTrustLevel::External` role boundaries.
pub struct ValidateInboundTrust;

impl TypedChip<HashMap<String, TaskSnapshot>, TaskCreateAdmissionRequest, ValidatedTaskCreateTrust, KernelError>
    for ValidateInboundTrust
{
    fn run(
        &self,
        _: &HashMap<String, TaskSnapshot>,
        req: TaskCreateAdmissionRequest,
    ) -> Result<ValidatedTaskCreateTrust, KernelError> {
        if req.trust == TaskCreateTrust::External {
            for (field, raw_target) in [
                ("agent_key", req.input.agent_key.as_deref()),
                ("initial_owner", req.input.initial_owner.as_deref()),
            ] {
                if let Some(raw) = raw_target {
                    assert_external_target_field(field, raw)?;
                }
            }
        }
        Ok(ValidatedTaskCreateTrust {
            input: req.input,
            auto_dispatch: req.auto_dispatch,
            wait_graph_prevalidated: req.wait_graph_prevalidated,
            fallback_task_id: req.fallback_task_id,
            reviewer_parent_snapshot: req.reviewer_parent_snapshot,
            bound_ticket: req.bound_ticket,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateInboundTrust",
            "task_create_request",
            "validated_task_create_trust",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 of `S4_TASK_CREATE_ADMISSION`: captures Reviewer delivery version, assigns candidate
/// `taskId`, expands bare `:role` keys, validates Ticket/Task kind coupling, and enforces write scope.
pub struct NormalizeTaskIdentityAndLineage;

impl TypedChip<HashMap<String, TaskSnapshot>, ValidatedTaskCreateTrust, NormalizedTaskCreate, KernelError>
    for NormalizeTaskIdentityAndLineage
{
    fn run(
        &self,
        _: &HashMap<String, TaskSnapshot>,
        mut validated: ValidatedTaskCreateTrust,
    ) -> Result<NormalizedTaskCreate, KernelError> {
        let inp = &mut validated.input;
        if inp.subagent_role == Some(SubagentRole::Reviewer) {
            if let Some(parent_id) = inp.parent_task_id.as_deref() {
                let parent = validated.reviewer_parent_snapshot.as_ref().ok_or_else(|| {
                    KernelError::Invalid(format!("Reviewer parent task `{parent_id}` is unavailable"))
                })?;
                if matches!(
                    parent.task_kind,
                    Some(TaskKind::Coding | TaskKind::Debug | TaskKind::Work)
                ) {
                    inp.reviewed_delivery_version = Some(parent.delivery_version);
                }
            } else if matches!(
                inp.task_kind,
                Some(TaskKind::Coding | TaskKind::Debug | TaskKind::Work)
            ) {
                return Err(KernelError::Invalid(
                    "independent engineering Reviewer task requires a parent task".into(),
                ));
            }
        }

        let candidate_task_id = inp
            .task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| validated.fallback_task_id.clone());
        if candidate_task_id.trim().is_empty() {
            return Err(KernelError::Invalid("taskId must not be empty".into()));
        }
        inp.task_id = Some(candidate_task_id.clone());

        let project = ProjectScopeId::parse_optional(inp.project_id.as_deref());
        if let Some(ref proj) = project {
            let proj_id = proj.as_str();
            if let Some(ak) = inp.agent_key.as_deref() {
                if ak.starts_with(':') {
                    inp.agent_key = Some(format!("{proj_id}{ak}"));
                }
            }
            if let Some(owner) = inp.initial_owner.as_deref() {
                if owner.starts_with(':') {
                    inp.initial_owner = Some(format!("{proj_id}{owner}"));
                }
            }
        }

        let effective_category = inp.task_category.unwrap_or(TaskCategory::Standard);
        if let Some(ref tkt) = validated.bound_ticket {
            if inp.task_kind.is_none() {
                inp.task_kind =
                    Some(default_task_kind_for_ticket(&tkt.kind).map_err(KernelError::Invalid)?);
            }
            validate_task_ticket_kind_coupling(
                effective_category,
                inp.task_kind,
                Some(&tkt.kind),
                tkt.has_bugs,
            )
            .map_err(KernelError::Invalid)?;
        }
        if let Some(raw_ck) = inp
            .canonical_dispatch_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let admission = evaluate_dispatch_kind_admission(Some(raw_ck), None, None, None, None)
                .map_err(KernelError::Invalid)?;
            inp.canonical_dispatch_kind = Some(admission.wire_name.to_string());
        }

        if !inp.write_scope.is_empty() {
            let eff_holder = inp
                .agent_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "user")
                .or_else(|| {
                    inp.initial_owner
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "user")
                })
                .unwrap_or(DEFAULT_CEO_AGENT_KEY);
            let is_design = effective_category == TaskCategory::DesignMember
                || is_design_agent_key(eff_holder);
            validate_write_scope_authority(
                eff_holder,
                inp.subagent_role,
                is_design,
                &inp.write_scope,
            )
            .map_err(KernelError::Invalid)?;
        }

        let worktree_path = project.as_ref().and_then(|_| {
            inp.workspace_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });

        Ok(NormalizedTaskCreate {
            candidate_task_id,
            project,
            input: validated.input,
            auto_dispatch: validated.auto_dispatch,
            wait_graph_prevalidated: validated.wait_graph_prevalidated,
            bound_ticket: validated.bound_ticket,
            worktree_path,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "NormalizeTaskIdentityAndLineage",
            "validated_task_create_trust",
            "normalized_task_create",
            ChipEffect::Pure,
        )]
    }
}

/// Step 3 of `S4_TASK_CREATE_ADMISSION`: adjudicates unified Wait-For graph cycles, closed-parent
/// lineage rejection, and session reuse vs replay vs fresh creation.
pub struct AdjudicateWaitGraphAdmission;

impl TypedChip<HashMap<String, TaskSnapshot>, NormalizedTaskCreate, AdmittedTaskCreate, KernelError>
    for AdjudicateWaitGraphAdmission
{
    fn run(
        &self,
        existing_tasks: &HashMap<String, TaskSnapshot>,
        normalized: NormalizedTaskCreate,
    ) -> Result<AdmittedTaskCreate, KernelError> {
        let inp = &normalized.input;
        if !normalized.wait_graph_prevalidated {
            if let Err(msg) = validate_task_wait_graph_admission(
                &normalized.candidate_task_id,
                inp.parent_task_id.as_deref(),
                &inp.depends_on,
                existing_tasks,
            ) {
                return Err(KernelError::Invalid(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &msg,
                )));
            }
        }
        if let Some(ref pid) = inp.parent_task_id {
            if let Some(parent) = existing_tasks.get(pid) {
                if parent.archived
                    || parent.stage == Some(TaskStage::Closed)
                    || parent.status.is_terminal()
                {
                    return Err(KernelError::Invalid(format_agent_error(
                        AgentErrorCode::TaskTerminalMutationForbidden,
                        &format!(
                            "父任务 {pid} 已终态/关闭（status={:?}），拒绝派生新子任务",
                            parent.status
                        ),
                    )));
                }
            }
        }

        let route = resolve_task_create_route(
            existing_tasks,
            inp,
            normalized.auto_dispatch,
            normalized.bound_ticket.as_ref(),
        )?;

        let task_ref = TaskExecutionRef::new(
            &normalized.candidate_task_id,
            normalized.project,
        )
        .map_err(KernelError::Invalid)?;

        Ok(AdmittedTaskCreate {
            task: task_ref,
            route,
            agent_key: inp.agent_key.clone(),
            initial_owner: inp.initial_owner.clone(),
            task_kind: inp.task_kind,
            canonical_dispatch_kind: inp.canonical_dispatch_kind.clone(),
            reviewed_delivery_version: inp.reviewed_delivery_version,
            worktree_path: normalized.worktree_path,
            auto_dispatch: normalized.auto_dispatch,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdjudicateWaitGraphAdmission",
            "normalized_task_create",
            "admitted_task_create",
            ChipEffect::Pure,
        )]
    }
}

fn resolve_task_create_route(
    existing_tasks: &HashMap<String, TaskSnapshot>,
    inp: &TaskCreateInput,
    auto_dispatch: bool,
    bound_ticket: Option<&BoundTicketFacts>,
) -> Result<TaskCreateRoute, KernelError> {
    if auto_dispatch && inp.subagent_role.is_none() && inp.depends_on.is_empty() {
        let raw_target_key = inp
            .agent_key
            .as_deref()
            .or(inp.initial_owner.as_deref())
            .unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let canonical_target_owned = if raw_target_key.starts_with("remote:") {
            inp.project_id
                .as_deref()
                .filter(|p| !p.trim().is_empty() && *p != DEFAULT_GLOBAL_PROJECT_ID)
                .map(default_explicit_agent_for_project)
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string())
        } else {
            raw_target_key.to_string()
        };
        let target_key = canonical_target_owned.as_str();
        let target_policy = lookup_role_policy_for_key(target_key, inp.subagent_role, false);
        let _dispatch_policy = lookup_task_dispatch_policy(target_policy.profile);

        let target_proj = inp.project_id.as_deref().or_else(|| {
            let p = project_id_from_agent_key(target_key);
            (!p.is_empty()).then_some(p)
        });

        if target_policy.is_control_plane_slot {
            let is_for_target = |t: &&TaskSnapshot| {
                !t.archived
                    && t.agent_key.as_deref() == Some(target_key)
                    && target_proj
                        .map(|p| t.project_id.as_deref() == Some(p))
                        .unwrap_or(true)
            };
            let existing_main = existing_tasks
                .values()
                .filter(|t| is_for_target(t) && t.stage != Some(TaskStage::Closed))
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .or_else(|| {
                    existing_tasks
                        .values()
                        .filter(|t| is_for_target(t))
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                });
            if let Some(existing) = existing_main {
                let is_human_create = inp.creator_id.as_deref() == Some("user")
                    && inp.task_category.unwrap_or(TaskCategory::Standard).is_standard();
                let reuse_src = if is_human_create {
                    "chat_reuse"
                } else if inp.ticket_id.is_some() {
                    "ticket_wakeup"
                } else {
                    "comm_send"
                };
                let delivery_eid = resolve_collab_delivery_event_id(
                    inp.delivery_event_id.as_deref(),
                    reuse_src,
                    inp.dispatch_purpose.as_ref(),
                );
                let target = TaskExecutionRef::new(
                    &existing.task_id,
                    ProjectScopeId::parse_optional(existing.project_id.as_deref()),
                )
                .map_err(KernelError::Invalid)?;
                return Ok(TaskCreateRoute::ReuseExisting {
                    target,
                    existing_status: existing.status,
                    existing_closed: existing.stage == Some(TaskStage::Closed),
                    reuse_source: reuse_src.to_string(),
                    delivery_event_id: delivery_eid,
                    banner_tag: "复用唯一显式主 Session".to_string(),
                });
            }
        } else if target_policy.profile == RoleProfileId::Implicit {
            let same_implicit = |t: &&TaskSnapshot| {
                !t.archived
                    && t.subagent_role.is_none()
                    && t.agent_key.as_deref() == Some(target_key)
                    && !task_waits_for_approval(t)
                    && target_proj
                        .map(|p| t.project_id.as_deref() == Some(p))
                        .unwrap_or(true)
            };
            let reusable = inp.ticket_id.as_deref().and_then(|tkt| {
                existing_tasks
                    .values()
                    .filter(|t| {
                        same_implicit(t)
                            && t.ticket_id.as_deref() == Some(tkt)
                            && evaluate_task_ticket_reuse(TaskTicketReuseFacts {
                                candidate_is_closed: t.stage == Some(TaskStage::Closed),
                                authorized_restart: t.status == TaskStatus::Stopped
                                    && t.creator_id == inp.creator_id
                                    && inp.creator_id.as_deref()
                                        == Some(
                                            default_explicit_agent_for_project(
                                                target_proj.unwrap_or(""),
                                            )
                                            .as_str(),
                                        )
                                    && inp.delivery_event_id.is_none()
                                    && inp.dispatch_purpose.is_none()
                                    && bound_ticket.is_some_and(|ticket| {
                                        ticket.ticket_id == tkt
                                            && ticket.project_id == target_proj.unwrap_or("")
                                            && matches!(
                                                ticket.status,
                                                TicketStatus::Open
                                                    | TicketStatus::Triaged
                                                    | TicketStatus::InProgress
                                            )
                                    }),
                                kind_mismatch: inp.task_kind.is_some()
                                    && t.task_kind.is_some()
                                    && t.task_kind != inp.task_kind,
                                parent_mismatch: t.parent_task_id.is_some()
                                    && t.parent_task_id != inp.parent_task_id,
                            }) == TaskTicketReuseAction::ReuseExisting
                    })
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
            });
            if let Some(existing) = reusable {
                let reuse_src = if inp.ticket_id.is_some() {
                    "ticket_wakeup"
                } else {
                    "comm_send"
                };
                let delivery_eid = resolve_collab_delivery_event_id(
                    inp.delivery_event_id.as_deref(),
                    reuse_src,
                    inp.dispatch_purpose.as_ref(),
                );
                let target = TaskExecutionRef::new(
                    &existing.task_id,
                    ProjectScopeId::parse_optional(existing.project_id.as_deref()),
                )
                .map_err(KernelError::Invalid)?;
                return Ok(TaskCreateRoute::ReuseExisting {
                    target,
                    existing_status: existing.status,
                    existing_closed: existing.stage == Some(TaskStage::Closed),
                    reuse_source: reuse_src.to_string(),
                    delivery_event_id: delivery_eid,
                    banner_tag: "复用/唤醒隐式 Session".to_string(),
                });
            }
        }
    }

    if let Some(eid) = inp
        .delivery_event_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let target_key = inp
            .agent_key
            .as_deref()
            .or(inp.initial_owner.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let target_proj = inp
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let replay = existing_tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.subagent_role == inp.subagent_role
                    && t.parent_task_id == inp.parent_task_id
                    && target_key
                        .map(|k| t.agent_key.as_deref() == Some(k))
                        .unwrap_or(true)
                    && target_proj
                        .map(|p| t.project_id.as_deref() == Some(p))
                        .unwrap_or(true)
                    && t.consumed_delivery_ids.iter().any(|x| x == eid)
            })
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at));
        if let Some(existing) = replay {
            let target = TaskExecutionRef::new(
                &existing.task_id,
                ProjectScopeId::parse_optional(existing.project_id.as_deref()),
            )
            .map_err(KernelError::Invalid)?;
            return Ok(TaskCreateRoute::ReplayExisting { target });
        }
    }

    Ok(TaskCreateRoute::CreateNew)
}

pub type S4TaskCreateAdmissionChip = Composite<
    Chain3<
        ValidateInboundTrust,
        NormalizeTaskIdentityAndLineage,
        AdjudicateWaitGraphAdmission,
        ValidatedTaskCreateTrust,
        NormalizedTaskCreate,
    >,
>;

/// Single authoritative S4 Task create admission chip.
pub static S4_TASK_CREATE_ADMISSION: S4TaskCreateAdmissionChip = Composite::new(
    "S4TaskCreateAdmission",
    Chain3::new(
        ValidateInboundTrust,
        NormalizeTaskIdentityAndLineage,
        AdjudicateWaitGraphAdmission,
    ),
);

// ---------------------------------------------------------------------------
// 2. S4_TASK_WAKEUP
//    CheckWakeupIdempotency -> PlanTaskWakeupRoute -> AdmittedTaskWakeup
// ---------------------------------------------------------------------------

/// Raw request entering `S4_TASK_WAKEUP`.
#[derive(Debug, Clone)]
pub struct TaskWakeupRequest {
    pub task_id: String,
    pub snapshot: Option<TaskSnapshot>,
    pub is_active: bool,
    pub already_persisted_in_input: bool,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
    pub source: String,
    pub delivery_event_id: Option<String>,
}

/// Intermediate port emitted after verifying correlated `deliveryEventId` idempotency and source policy.
#[derive(Debug, Clone)]
pub struct WakeupIdempotencyChecked {
    pub task_id: String,
    pub snapshot: Option<TaskSnapshot>,
    pub is_active: bool,
    pub is_duplicate: bool,
    pub source: &'static str,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
    pub delivery_event_id: Option<String>,
}

/// Step 1 of `S4_TASK_WAKEUP`: validates input source policy and detects duplicate delivery events.
pub struct CheckWakeupIdempotency;

impl TypedChip<(), TaskWakeupRequest, WakeupIdempotencyChecked, String> for CheckWakeupIdempotency {
    fn run(&self, _: &(), req: TaskWakeupRequest) -> Result<WakeupIdempotencyChecked, String> {
        let spec = classify_task_input_source(
            Some(req.source.as_str()),
            req.source == "steer",
            req.source == "answer",
        )
        .map_err(|e| e.to_string())?;
        let clean_ev = req
            .delivery_event_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_duplicate = clean_ev.as_deref().is_some_and(|ev_id| {
            req.already_persisted_in_input
                || req
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == ev_id))
        });
        Ok(WakeupIdempotencyChecked {
            task_id: req.task_id,
            snapshot: req.snapshot,
            is_active: req.is_active,
            is_duplicate,
            source: spec.source,
            reopen_reason: req.reopen_reason,
            progress_note: req.progress_note,
            delivery_event_id: clean_ev,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "CheckWakeupIdempotency",
            "task_wakeup_request",
            "wakeup_idempotency_checked",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 of `S4_TASK_WAKEUP`: evaluates Task FSM eligibility and chooses wakeup route.
pub struct PlanTaskWakeupRoute;

impl TypedChip<(), WakeupIdempotencyChecked, AdmittedTaskWakeup, String> for PlanTaskWakeupRoute {
    fn run(&self, _: &(), checked: WakeupIdempotencyChecked) -> Result<AdmittedTaskWakeup, String> {
        let task_ref = checked.snapshot.as_ref().and_then(|snap| {
            TaskExecutionRef::new(
                &checked.task_id,
                ProjectScopeId::parse_optional(snap.project_id.as_deref()),
            )
            .ok()
        });

        let route = if checked.is_duplicate {
            TaskWakeupRoute::SkipDuplicate
        } else if let Some(ref snap) = checked.snapshot {
            if snap.archived || snap.stage == Some(TaskStage::Closed) {
                TaskWakeupRoute::SkipDuplicate
            } else if snap.status.is_terminal() {
                evaluate_task_transition(snap, TaskOp::Reopen, &TaskOpContext::default())?;
                TaskWakeupRoute::ReopenAndEnqueue
            } else if checked.is_active {
                TaskWakeupRoute::DeferWhileActive
            } else {
                TaskWakeupRoute::EnqueueDirectly
            }
        } else {
            TaskWakeupRoute::SkipDuplicate
        };

        Ok(AdmittedTaskWakeup {
            task: task_ref,
            route,
            source: checked.source,
            delivery_event_id: checked.delivery_event_id,
            reopen_reason: checked.reopen_reason,
            progress_note: checked.progress_note,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "PlanTaskWakeupRoute",
            "wakeup_idempotency_checked",
            "admitted_task_wakeup",
            ChipEffect::Pure,
        )]
    }
}

pub type S4TaskWakeupChip =
    Composite<Chain2<CheckWakeupIdempotency, PlanTaskWakeupRoute, WakeupIdempotencyChecked>>;

/// Single authoritative S4 Task wakeup routing chip.
pub static S4_TASK_WAKEUP: S4TaskWakeupChip = Composite::new(
    "S4TaskWakeup",
    Chain2::new(CheckWakeupIdempotency, PlanTaskWakeupRoute),
);

// ---------------------------------------------------------------------------
// 3. S4_TASK_MUTATION
//    ValidateTaskMutationTarget -> PlanRunningDeliveryOrPatch -> AdmittedTaskMutation
// ---------------------------------------------------------------------------

/// Raw request entering `S4_TASK_MUTATION`.
#[derive(Debug, Clone)]
pub struct TaskMutationRequest {
    pub target_task_id: String,
    pub caller_task_id: String,
    pub caller_agent_key: String,
    pub target_snapshot: Option<TaskSnapshot>,
    pub origin_anchor: Option<String>,
    pub title: Option<String>,
    pub progress_note: Option<String>,
    pub directive: Option<String>,
    pub stage: Option<String>,
    pub delivery_mode: Option<String>,
    pub existing_queued_followup_id: Option<String>,
}

/// Intermediate port emitted after confirming target existence and aligning directive with origin anchor.
#[derive(Debug, Clone)]
pub struct ValidatedTaskMutationTarget {
    pub task: TaskExecutionRef,
    pub target_snapshot: TaskSnapshot,
    pub caller_task_id: String,
    pub caller_agent_key: String,
    pub title: Option<String>,
    pub progress_note: Option<String>,
    pub raw_directive: Option<String>,
    pub aligned_directive: Option<String>,
    pub stage: Option<String>,
    pub delivery_mode: Option<String>,
    pub existing_queued_followup_id: Option<String>,
}

/// Step 1 of `S4_TASK_MUTATION`: validates target task existence and aligns directive with origin anchor.
pub struct ValidateTaskMutationTarget;

impl TypedChip<(), TaskMutationRequest, ValidatedTaskMutationTarget, String>
    for ValidateTaskMutationTarget
{
    fn run(
        &self,
        _: &(),
        req: TaskMutationRequest,
    ) -> Result<ValidatedTaskMutationTarget, String> {
        let Some(snap) = req.target_snapshot else {
            return Err(format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("unknown task: {}", req.target_task_id),
            ));
        };
        let task = TaskExecutionRef::new(
            &snap.task_id,
            ProjectScopeId::parse_optional(snap.project_id.as_deref()),
        )?;
        let aligned_directive = req.directive.as_deref().map(|d| {
            if d.contains("[原始需求锚点 · Origin Anchor") {
                d.to_string()
            } else if let Some(anchor) = req.origin_anchor.as_deref() {
                format!(
                    "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
                )
            } else {
                d.to_string()
            }
        });
        let delivery_mode = req
            .delivery_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        Ok(ValidatedTaskMutationTarget {
            task,
            target_snapshot: snap,
            caller_task_id: req.caller_task_id,
            caller_agent_key: req.caller_agent_key,
            title: req.title,
            progress_note: req.progress_note,
            raw_directive: req.directive,
            aligned_directive,
            stage: req.stage,
            delivery_mode,
            existing_queued_followup_id: req.existing_queued_followup_id,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateTaskMutationTarget",
            "task_mutation_request",
            "validated_task_mutation_target",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 of `S4_TASK_MUTATION`: plans running cross-task `queue`/`steer` delivery vs in-place
/// patch and validates stage updates via `evaluate_task_stage_update`.
pub struct PlanRunningDeliveryOrPatch;

impl TypedChip<(), ValidatedTaskMutationTarget, AdmittedTaskMutation, String>
    for PlanRunningDeliveryOrPatch
{
    fn run(
        &self,
        _: &(),
        validated: ValidatedTaskMutationTarget,
    ) -> Result<AdmittedTaskMutation, String> {
        let snap = &validated.target_snapshot;
        let is_currently_running = matches!(snap.status, TaskStatus::Running | TaskStatus::Waiting);
        if is_currently_running && snap.task_id != validated.caller_task_id {
            if let Some(ref dir_text) = validated.aligned_directive {
                if validated.delivery_mode.as_deref() == Some("queue") {
                    let raw_for_title = validated.raw_directive.as_deref().unwrap_or(dir_text);
                    let followup_title = validated
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| {
                            let clean_line = raw_for_title
                                .lines()
                                .map(str::trim)
                                .find(|l| !l.is_empty() && !l.starts_with("[原始需求锚点"))
                                .unwrap_or(raw_for_title);
                            format!(
                                "后续排队：{}",
                                clean_line.chars().take(48).collect::<String>()
                            )
                        });
                    return Ok(AdmittedTaskMutation {
                        task: validated.task,
                        mode: TaskMutationMode::QueueFollowup,
                        aligned_directive: validated.aligned_directive,
                        title: validated.title,
                        progress_note: validated.progress_note,
                        followup_title: Some(followup_title),
                        dedupe_followup_task_id: validated.existing_queued_followup_id,
                        patch_stage: None,
                        unarchive_before_patch: false,
                        reopen_before_patch: false,
                        edited_in_queue: false,
                    });
                }
                return Ok(AdmittedTaskMutation {
                    task: validated.task,
                    mode: TaskMutationMode::SteerActive,
                    aligned_directive: validated.aligned_directive,
                    title: validated.title,
                    progress_note: validated.progress_note,
                    followup_title: None,
                    dedupe_followup_task_id: None,
                    patch_stage: None,
                    unarchive_before_patch: false,
                    reopen_before_patch: false,
                    edited_in_queue: false,
                });
            }
        }

        let edited_in_queue = matches!(snap.status, TaskStatus::Queued | TaskStatus::Created);
        let mut patch_stage = None;
        let mut unarchive_before_patch = false;
        let mut reopen_before_patch = false;
        if let Some(ref raw_stage) = validated.stage {
            let is_manager =
                lookup_role_policy_for_key(&validated.caller_agent_key, None, false)
                    .can_force_reopen_or_resume;
            match evaluate_task_stage_update(snap, raw_stage) {
                Ok(Some(stage_str)) => patch_stage = Some(stage_str),
                Ok(None) => {}
                Err(_) if is_manager => {
                    unarchive_before_patch = snap.archived;
                    reopen_before_patch = true;
                    patch_stage = Some(raw_stage.to_ascii_lowercase());
                }
                Err(msg) => return Err(msg),
            }
        }

        Ok(AdmittedTaskMutation {
            task: validated.task,
            mode: TaskMutationMode::PatchInPlace,
            aligned_directive: validated.aligned_directive,
            title: validated.title,
            progress_note: validated.progress_note,
            followup_title: None,
            dedupe_followup_task_id: None,
            patch_stage,
            unarchive_before_patch,
            reopen_before_patch,
            edited_in_queue,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "PlanRunningDeliveryOrPatch",
            "validated_task_mutation_target",
            "admitted_task_mutation",
            ChipEffect::Pure,
        )]
    }
}

pub type S4TaskMutationChip = Composite<
    Chain2<ValidateTaskMutationTarget, PlanRunningDeliveryOrPatch, ValidatedTaskMutationTarget>,
>;

/// Single authoritative S4 Task mutation planning chip.
pub static S4_TASK_MUTATION: S4TaskMutationChip = Composite::new(
    "S4TaskMutation",
    Chain2::new(ValidateTaskMutationTarget, PlanRunningDeliveryOrPatch),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};
    use serde_json::json;

    fn snap(task_id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        let mut s: TaskSnapshot = serde_json::from_value(json!({
            "taskId": task_id,
            "title": format!("Title {task_id}"),
            "directive": "do work",
            "projectId": "p1",
            "status": status,
            "ownerEpoch": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .unwrap();
        s.stage = stage;
        s
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s4_chips() {
        let create_steps = S4_TASK_CREATE_ADMISSION.inspect();
        assert_eq!(
            create_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            [
                "ValidateInboundTrust",
                "NormalizeTaskIdentityAndLineage",
                "AdjudicateWaitGraphAdmission",
            ]
        );
        verify_port_wiring(&create_steps).unwrap();
        assert_eq!(S4_TASK_CREATE_ADMISSION.name(), "S4TaskCreateAdmission");

        let wakeup_steps = S4_TASK_WAKEUP.inspect();
        assert_eq!(
            wakeup_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["CheckWakeupIdempotency", "PlanTaskWakeupRoute"]
        );
        verify_port_wiring(&wakeup_steps).unwrap();
        assert_eq!(S4_TASK_WAKEUP.name(), "S4TaskWakeup");

        let mutate_steps = S4_TASK_MUTATION.inspect();
        assert_eq!(
            mutate_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["ValidateTaskMutationTarget", "PlanRunningDeliveryOrPatch"]
        );
        verify_port_wiring(&mutate_steps).unwrap();
        assert_eq!(S4_TASK_MUTATION.name(), "S4TaskMutation");
    }

    #[test]
    fn dagpipe_graph_arcs_match_s4_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s4-task-execution.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(nodes.len(), 9);
        assert_eq!(edges.len(), 8);

        for (idx, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[idx]["id"]);
            assert_eq!(edge["to"], nodes[idx + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx]["output"]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx + 1]["inputs"][0]);
        }

        let create_steps = S4_TASK_CREATE_ADMISSION.inspect();
        for (node, step) in nodes[0..3].iter().zip(&create_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let wakeup_steps = S4_TASK_WAKEUP.inspect();
        for (node, step) in nodes[4..6].iter().zip(&wakeup_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let mutate_steps = S4_TASK_MUTATION.inspect();
        for (node, step) in nodes[7..9].iter().zip(&mutate_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
    }

    #[test]
    fn create_admission_chip_enforces_external_trust_normalization_and_wait_graph() {
        let tasks = HashMap::new();
        let err = S4_TASK_CREATE_ADMISSION
            .run(
                &tasks,
                TaskCreateAdmissionRequest {
                    input: TaskCreateInput {
                        title: "External".into(),
                        directive: "bypass".into(),
                        project_id: Some("p1".into()),
                        agent_key: Some("p1:implicit".into()),
                        ..Default::default()
                    },
                    trust: TaskCreateTrust::External,
                    auto_dispatch: false,
                    wait_graph_prevalidated: false,
                    fallback_task_id: "task-ext-1".into(),
                    reviewer_parent_snapshot: None,
                    bound_ticket: None,
                },
            )
            .unwrap_err();
        assert!(matches!(err, KernelError::InboundRoleForbidden { .. }));

        // Bare `:implicit` expands using projectId, and Reviewer captures parent's delivery version.
        let mut parent = snap("parent-1", TaskStatus::Running, Some(TaskStage::Executing));
        parent.task_kind = Some(TaskKind::Coding);
        parent.delivery_version = 7;
        let mut tasks_with_parent = HashMap::new();
        tasks_with_parent.insert(parent.task_id.clone(), parent.clone());

        let admitted = S4_TASK_CREATE_ADMISSION
            .run(
                &tasks_with_parent,
                TaskCreateAdmissionRequest {
                    input: TaskCreateInput {
                        title: "Review".into(),
                        directive: "review code".into(),
                        project_id: Some("p1".into()),
                        parent_task_id: Some("parent-1".into()),
                        agent_key: Some(":implicit".into()),
                        initial_owner: Some(":implicit".into()),
                        subagent_role: Some(SubagentRole::Reviewer),
                        task_kind: Some(TaskKind::Search),
                        ..Default::default()
                    },
                    trust: TaskCreateTrust::Internal,
                    auto_dispatch: false,
                    wait_graph_prevalidated: false,
                    fallback_task_id: "task-rev-1".into(),
                    reviewer_parent_snapshot: Some(parent),
                    bound_ticket: None,
                },
            )
            .unwrap();
        assert_eq!(admitted.task.task_id(), "task-rev-1");
        assert_eq!(admitted.agent_key.as_deref(), Some("p1:implicit"));
        assert_eq!(admitted.initial_owner.as_deref(), Some("p1:implicit"));
        assert_eq!(admitted.reviewed_delivery_version, Some(7));
        assert_eq!(admitted.route, TaskCreateRoute::CreateNew);

        // Self-dependency wait-graph cycle is rejected cleanly.
        let cycle_err = S4_TASK_CREATE_ADMISSION
            .run(
                &tasks_with_parent,
                TaskCreateAdmissionRequest {
                    input: TaskCreateInput {
                        task_id: Some("task-cycle".into()),
                        title: "Cycle".into(),
                        directive: "loop".into(),
                        depends_on: vec!["task-cycle".into()],
                        ..Default::default()
                    },
                    trust: TaskCreateTrust::Internal,
                    auto_dispatch: false,
                    wait_graph_prevalidated: false,
                    fallback_task_id: "task-cycle".into(),
                    reviewer_parent_snapshot: None,
                    bound_ticket: None,
                },
            )
            .unwrap_err();
        assert!(cycle_err.to_string().contains("等待图"), "{cycle_err}");
    }

    #[test]
    fn wakeup_chip_covers_all_four_routes() {
        let duplicate = S4_TASK_WAKEUP
            .run(
                &(),
                TaskWakeupRequest {
                    task_id: "t-1".into(),
                    snapshot: Some(snap("t-1", TaskStatus::Succeeded, None)),
                    is_active: false,
                    already_persisted_in_input: true,
                    reopen_reason: "wakeup".into(),
                    progress_note: None,
                    source: "comm_send".into(),
                    delivery_event_id: Some("ev-1".into()),
                },
            )
            .unwrap();
        assert_eq!(duplicate.route, TaskWakeupRoute::SkipDuplicate);

        let closed = S4_TASK_WAKEUP
            .run(
                &(),
                TaskWakeupRequest {
                    task_id: "t-1".into(),
                    snapshot: Some(snap("t-1", TaskStatus::Succeeded, Some(TaskStage::Closed))),
                    is_active: false,
                    already_persisted_in_input: false,
                    reopen_reason: "wakeup".into(),
                    progress_note: None,
                    source: "comm_send".into(),
                    delivery_event_id: None,
                },
            )
            .unwrap();
        assert_eq!(closed.route, TaskWakeupRoute::SkipDuplicate);

        let reopen = S4_TASK_WAKEUP
            .run(
                &(),
                TaskWakeupRequest {
                    task_id: "t-1".into(),
                    snapshot: Some(snap("t-1", TaskStatus::Succeeded, Some(TaskStage::Executing))),
                    is_active: false,
                    already_persisted_in_input: false,
                    reopen_reason: "wakeup".into(),
                    progress_note: Some("note".into()),
                    source: "comm_send".into(),
                    delivery_event_id: None,
                },
            )
            .unwrap();
        assert_eq!(reopen.route, TaskWakeupRoute::ReopenAndEnqueue);

        let defer = S4_TASK_WAKEUP
            .run(
                &(),
                TaskWakeupRequest {
                    task_id: "t-1".into(),
                    snapshot: Some(snap("t-1", TaskStatus::Running, Some(TaskStage::Executing))),
                    is_active: true,
                    already_persisted_in_input: false,
                    reopen_reason: "wakeup".into(),
                    progress_note: None,
                    source: "comm_send".into(),
                    delivery_event_id: None,
                },
            )
            .unwrap();
        assert_eq!(defer.route, TaskWakeupRoute::DeferWhileActive);

        let direct = S4_TASK_WAKEUP
            .run(
                &(),
                TaskWakeupRequest {
                    task_id: "t-1".into(),
                    snapshot: Some(snap("t-1", TaskStatus::Waiting, Some(TaskStage::Executing))),
                    is_active: false,
                    already_persisted_in_input: false,
                    reopen_reason: "wakeup".into(),
                    progress_note: None,
                    source: "comm_send".into(),
                    delivery_event_id: None,
                },
            )
            .unwrap();
        assert_eq!(direct.route, TaskWakeupRoute::EnqueueDirectly);
    }

    #[test]
    fn mutation_chip_plans_steer_queue_and_rejects_terminal_revival() {
        let running = snap("t-run", TaskStatus::Running, Some(TaskStage::Executing));
        let steer = S4_TASK_MUTATION
            .run(
                &(),
                TaskMutationRequest {
                    target_task_id: "t-run".into(),
                    caller_task_id: "t-caller".into(),
                    caller_agent_key: "p1:explicit".into(),
                    target_snapshot: Some(running.clone()),
                    origin_anchor: Some("[原始需求锚点 · Origin Anchor]".into()),
                    title: None,
                    progress_note: None,
                    directive: Some("pivot now".into()),
                    stage: None,
                    delivery_mode: None,
                    existing_queued_followup_id: None,
                },
            )
            .unwrap();
        assert_eq!(steer.mode, TaskMutationMode::SteerActive);
        assert!(steer.aligned_directive.unwrap().contains("原始需求锚点"));

        let queued = S4_TASK_MUTATION
            .run(
                &(),
                TaskMutationRequest {
                    target_task_id: "t-run".into(),
                    caller_task_id: "t-caller".into(),
                    caller_agent_key: "p1:explicit".into(),
                    target_snapshot: Some(running),
                    origin_anchor: None,
                    title: None,
                    progress_note: None,
                    directive: Some("next task".into()),
                    stage: None,
                    delivery_mode: Some("queue".into()),
                    existing_queued_followup_id: Some("t-dup".into()),
                },
            )
            .unwrap();
        assert_eq!(queued.mode, TaskMutationMode::QueueFollowup);
        assert_eq!(queued.dedupe_followup_task_id.as_deref(), Some("t-dup"));
        assert_eq!(queued.followup_title.as_deref(), Some("后续排队：next task"));

        let closed = snap("t-closed", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let revive_err = S4_TASK_MUTATION
            .run(
                &(),
                TaskMutationRequest {
                    target_task_id: "t-closed".into(),
                    caller_task_id: "t-closed".into(),
                    caller_agent_key: "p1:implicit".into(),
                    target_snapshot: Some(closed),
                    origin_anchor: None,
                    title: None,
                    progress_note: None,
                    directive: None,
                    stage: Some("executing".into()),
                    delivery_mode: None,
                    existing_queued_followup_id: None,
                },
            )
            .unwrap_err();
        assert!(revive_err.contains("已关闭任务不可再置为 stage=executing"), "{revive_err}");
    }
}
