//! S4 Execution (`Task` create admission, wakeup routing, and mutation planning).
//!
//! Six typed `CompositeChip`s backed by `appsdk_table_engine` operators:
//! - `S4_TASK_CREATE_ADMISSION`:
//!   `ValidateInboundTrust -> NormalizeTaskIdentityAndLineage -> AdjudicateWaitGraphAdmission`
//!   -> `AdmittedTaskCreate`
//! - `S4_TASK_WAKEUP`:
//!   `CheckWakeupIdempotency -> PlanTaskWakeupRoute` -> `AdmittedTaskWakeup`
//! - `S4_TASK_MUTATION`:
//!   `ValidateTaskMutationTarget -> PlanRunningDeliveryOrPatch` -> `AdmittedTaskMutation`
//! - `S4_TASK_CLOSE_TURN`: `AdmittedCloseTurn`
//! - `S4_DEAD_UPSTREAM_AUDIT_DISPATCH`:
//!   `ResolveDeadUpstreamAuditScope -> PlanDeadUpstreamAuditDispatch` -> `AdmittedDeadUpstreamAuditDispatch`
//! - `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF`:
//!   `EvaluateDeadUpstreamCleanupGate -> BuildDeadUpstreamCleanupTask` -> `AdmittedDeadUpstreamCleanupHandoff`
//!
//! All steps are 100% IO-free; persistence and scheduling execute in `ha-runtime`.

use crate::l0_shared::{L0IdempotencyGate, l0_idempotency_gate};
use crate::dag_sched_op::validate_task_wait_graph_admission;
use crate::fsm::dispatch_policy_op::resolve_collab_delivery_event_id;
use crate::fsm::object_coupling_table::TurnEndEffect;
use crate::fsm::task_fsm_op::{evaluate_turn_end_standby, task_waits_for_approval};
use crate::fsm::{
    classify_task_conclusion_chat_source, classify_task_input_source, default_task_kind_for_ticket,
    evaluate_dispatch_kind_admission, evaluate_task_close_ticket_conservation_table,
    evaluate_task_stage_update, evaluate_task_ticket_reuse, evaluate_task_transition,
    evaluate_turn_end_conservation_table, evaluate_user_facing_task_close_delivery,
    format_agent_error, is_external_inbound_role_allowed, lookup_dispatch_purpose_policy,
    lookup_role_policy_for_key, lookup_task_dispatch_policy, validate_task_ticket_kind_coupling,
    validate_write_scope_authority, AgentErrorCode, RoleProfileId, SessionChatSource,
    TaskCloseAuthorityScope, TaskCloseTicketConservationFacts, TaskOp, TaskOpContext,
    TaskTicketReuseAction, TaskTicketReuseFacts, TurnEndConservationFacts,
    UserFacingTaskCloseDeliveryFacts, UserFacingTaskCloseDeliveryVerdict,
};
use crate::intake_op::derive_auto_project_name;
use crate::project_center_op::{
    evaluate_dead_upstream_cleanup_handoff, evaluate_hybrid_board_handoff,
    evaluate_task_upstream_deps_shared, find_cleanup_task_for_dead_audit,
    format_dead_upstream_cleanup_event_id, project_dead_upstream_audit_entry,
    summarize_dead_upstream_task_text, DeadUpstreamCleanupHandoffAction,
    DeadUpstreamCleanupHandoffFacts, HybridBoardHandoffAction, HybridBoardHandoffFacts,
    HybridHandoffActorRole, HybridReviewVerdict,
};
use crate::shared_chips::shared_task_in_project_scope;
use crate::review_op::{
    adjudicate_engineering_delivery_acceptance, evaluate_review_circuit_breaker,
    format_review_circuit_breaker_error, resolve_dispatch_review_policy, resolve_review_verdict,
    summarize_valid_review_round, AcceptanceConsumer, DelegatedChildrenAcceptanceFact,
    EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceFacts,
    EngineeringDeliveryAcceptanceVerdict, ReceiptVerificationFact, ReviewCircuitBreakerAction,
    ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface, ReviewReportFileFact,
};
use crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE;
use crate::task_ops::{can_actor_close_task, TaskCreateInput};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    agent_key_for_project, canonical_project_id, default_explicit_agent_for_project,
    is_design_agent_key, is_global_project, parse_canonical_agent_key, project_id_from_agent_key,
    AdjudicatedCloseTurnConservation, AdmittedCloseTurn, AdmittedDeadUpstreamAuditDispatch,
    AdmittedDeadUpstreamCleanupHandoff, AdmittedTaskCreate, AdmittedTaskMutation,
    AdmittedTaskWakeup, AgentKeyParseReason, CloseTurnContext, CloseTurnDelegatedChildrenFact,
    CloseTurnEffectKind, CloseTurnHybridHandoffAction, CloseTurnMode, CloseTurnReportFileFact,
    CloseTurnRequest, ConsoleAgentRole, DeadUpstreamAuditDispatchContext,
    DeadUpstreamAuditDispatchRequest, DeadUpstreamCleanupHandoffContext,
    DeadUpstreamCleanupHandoffRequest, DeadUpstreamCleanupPlan, DeliveryOutcome, DispatchPurpose,
    DispatchPurposeKind, ReusedDeadUpstreamAuditPlan, SpawnDeadUpstreamAuditPlan,
    KernelError, ProjectScopeId, ReviewAcceptanceFailureKind, TaskAuthorityRole,
    TaskCategory, TaskCreateRoute, TaskCreateTrust, TaskExecutionRef, TaskKind, TaskMutationMode,
    TaskSnapshot, TaskStage, TaskStatus, TaskWakeupRoute, TicketStatus, ValidatedCloseTurnOwnership,
    DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::collections::{HashMap, HashSet};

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
    pub input: Box<TaskCreateInput>,
    pub trust: TaskCreateTrust,
    pub auto_dispatch: bool,
    pub pending_cross_ticket: bool,
    pub fallback_task_id: String,
    pub reviewer_parent_snapshot: Option<Box<TaskSnapshot>>,
    pub bound_ticket: Option<Box<BoundTicketFacts>>,
}

/// Intermediate port emitted after verifying caller trust boundary (`External` vs `Internal`).
#[derive(Debug, Clone)]
pub struct ValidatedTaskCreateTrust {
    pub input: TaskCreateInput,
    pub auto_dispatch: bool,
    pub pending_cross_ticket: bool,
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
    pub pending_cross_ticket: bool,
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

/// Step 1 of `s4_task_create_admission`: enforces `CreateTrustLevel::External` role boundaries.
fn validate_inbound_trust(
    _: &HashMap<String, TaskSnapshot>,
    req: TaskCreateAdmissionRequest,
) -> Result<Result<ValidatedTaskCreateTrust, KernelError>, String> {
    if req.trust == TaskCreateTrust::External {
        for (field, raw_target) in [
            ("agent_key", req.input.agent_key.as_deref()),
            ("initial_owner", req.input.initial_owner.as_deref()),
        ] {
            if let Some(raw) = raw_target {
                if let Err(err) = assert_external_target_field(field, raw) {
                    return Ok(Err(err));
                }
            }
        }
    }
    Ok(Ok(ValidatedTaskCreateTrust {
        input: *req.input,
        auto_dispatch: req.auto_dispatch,
        pending_cross_ticket: req.pending_cross_ticket,
        fallback_task_id: req.fallback_task_id,
        reviewer_parent_snapshot: req.reviewer_parent_snapshot.map(|b| *b),
        bound_ticket: req.bound_ticket.map(|b| *b),
    }))
}

/// Step 2 of `s4_task_create_admission`: captures Reviewer delivery version, assigns candidate
/// `taskId`, expands bare `:role` keys, validates Ticket/Task kind coupling, and enforces write scope.
fn normalize_task_identity_and_lineage(
    _: &HashMap<String, TaskSnapshot>,
    validated_res: Result<ValidatedTaskCreateTrust, KernelError>,
) -> Result<Result<NormalizedTaskCreate, KernelError>, String> {
    let mut validated = match validated_res {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<NormalizedTaskCreate, KernelError> {
        let inp = &mut validated.input;
        if crate::shared_chips::shared_actor_role_identity("", inp.subagent_role, false).is_reviewer {
            if let Some(parent_id) = inp.parent_task_id.as_deref() {
                let parent = validated.reviewer_parent_snapshot.as_ref().ok_or_else(|| {
                    KernelError::Invalid(format!("Reviewer parent task `{parent_id}` is unavailable"))
                })?;
                inp.reviewed_delivery_version = Some(parent.delivery_version);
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
            pending_cross_ticket: validated.pending_cross_ticket,
            bound_ticket: validated.bound_ticket,
            worktree_path,
        })
    })())
}

/// Step 3 of `s4_task_create_admission`: adjudicates unified Wait-For graph cycles, closed-parent
/// lineage rejection, and session reuse vs replay vs fresh creation.
fn adjudicate_wait_graph_admission(
    existing_tasks: &HashMap<String, TaskSnapshot>,
    normalized_res: Result<NormalizedTaskCreate, KernelError>,
) -> Result<Result<AdmittedTaskCreate, KernelError>, String> {
    let normalized = match normalized_res {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdmittedTaskCreate, KernelError> {
        let inp = &normalized.input;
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
        if let Some(ref pid) = inp.parent_task_id {
            if let Some(parent) = existing_tasks.get(pid) {
                if parent.archived
                    || parent.stage == Some(TaskStage::Closed)
                    || crate::shared_chips::shared_task_lifecycle_flags(parent.status).is_terminal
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
            normalized.pending_cross_ticket,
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
    })())
}

fn resolve_task_create_route(
    existing_tasks: &HashMap<String, TaskSnapshot>,
    inp: &TaskCreateInput,
    auto_dispatch: bool,
    pending_cross_ticket: bool,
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

        if crate::shared_chips::shared_actor_role_identity(target_key, inp.subagent_role, false).is_control_plane {
            let is_for_target = |t: &&TaskSnapshot| {
                !t.archived
                    && !t.is_design_member()
                    && !t.is_memory_background()
                    && !t.is_system_wakeup_or_diagnostic()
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
                } else if inp.ticket_id.is_some() || pending_cross_ticket {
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

/// Compile-time wired S4 Task create admission chip (`S4TaskCreateAdmission`).
#[compile_chips(typed)]
pub fn s4_task_create_admission() -> impl CompositeChip<HashMap<String, TaskSnapshot>, TaskCreateAdmissionRequest, Result<AdmittedTaskCreate, KernelError>, > {
    StaticChain::bind_chips(
        "S4TaskCreateAdmission",
        "task_create_request",
        "admitted_task_create",
        [
            Chip::new(
                "ValidateInboundTrust",
                "task_create_request",
                "validated_task_create_trust",
                Effect::Pure,
                validate_inbound_trust,
            ),
            Chip::new(
                "NormalizeTaskIdentityAndLineage",
                "validated_task_create_trust",
                "normalized_task_create",
                Effect::Pure,
                normalize_task_identity_and_lineage,
            ),
            Chip::new(
                "AdjudicateWaitGraphAdmission",
                "normalized_task_create",
                "admitted_task_create",
                Effect::Pure,
                adjudicate_wait_graph_admission,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S4_TASK_WAKEUP
//    CheckWakeupIdempotency -> PlanTaskWakeupRoute -> AdmittedTaskWakeup
// ---------------------------------------------------------------------------

/// Cold task & persistence state supplied to `S4_TASK_WAKEUP` via `&TaskWakeupContext`.
#[derive(Debug, Clone, Copy)]
pub struct TaskWakeupContext<'a> {
    pub snapshot: Option<&'a TaskSnapshot>,
    pub is_active: bool,
    pub already_persisted_in_input: bool,
    pub delivery_event_id: Option<&'a str>,
}

/// Compact hot-port request (`<= 64B`) entering `S4_TASK_WAKEUP`.
#[derive(Debug, Clone, Copy)]
pub struct TaskWakeupRequest<'a> {
    pub task_id: &'a str,
    pub reopen_reason: &'a str,
    pub progress_note: Option<&'a str>,
    pub source: &'a str,
}

/// Intermediate port emitted after verifying correlated `deliveryEventId` idempotency and source policy.
#[derive(Debug, Clone)]
pub struct WakeupIdempotencyChecked {
    pub task_id: String,
    pub is_duplicate: bool,
    pub source: &'static str,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
    pub delivery_event_id: Option<String>,
}

/// Step 1 of `s4_task_wakeup`: validates input source policy and detects duplicate delivery events.
impl<'a> L0IdempotencyGate<TaskWakeupContext<'a>> for TaskWakeupRequest<'a> {
    type Output = WakeupIdempotencyChecked;
    fn decide(ctx: &TaskWakeupContext<'a>, req: Self) -> Result<Self::Output, String> {
    let spec = classify_task_input_source(
        Some(req.source),
        req.source == "steer",
        req.source == "answer",
    )
    .map_err(|e| e.to_string())?;
    let clean_ev = ctx
        .delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let is_duplicate = clean_ev.as_deref().is_some_and(|ev_id| {
        ctx.already_persisted_in_input
            || ctx
                .snapshot
                .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == ev_id))
    });
    Ok(WakeupIdempotencyChecked {
        task_id: req.task_id.to_string(),
        is_duplicate,
        source: spec.source,
        reopen_reason: req.reopen_reason.to_string(),
        progress_note: req.progress_note.map(ToString::to_string),
        delivery_event_id: clean_ev,
    })
}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskWakeupRouteRule {
    pub is_duplicate: Option<bool>,
    pub has_snapshot: Option<bool>,
    pub is_archived_or_closed: Option<bool>,
    pub is_terminal: Option<bool>,
    pub is_active: Option<bool>,
    pub route: TaskWakeupRoute,
}

// @table:decisions object=TaskWakeupRouteDecision module=s4_execution
pub const TASK_WAKEUP_ROUTE_DECISION_TABLE: &[TaskWakeupRouteRule] = &[
    TaskWakeupRouteRule {
        is_duplicate: Some(true),
        has_snapshot: None,
        is_archived_or_closed: None,
        is_terminal: None,
        is_active: None,
        route: TaskWakeupRoute::SkipDuplicate,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(false),
        is_archived_or_closed: None,
        is_terminal: None,
        is_active: None,
        route: TaskWakeupRoute::SkipDuplicate,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(true),
        is_terminal: None,
        is_active: None,
        route: TaskWakeupRoute::SkipDuplicate,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(false),
        is_terminal: Some(true),
        is_active: None,
        route: TaskWakeupRoute::ReopenAndEnqueue,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(false),
        is_terminal: Some(false),
        is_active: Some(true),
        route: TaskWakeupRoute::DeferWhileActive,
    },
    TaskWakeupRouteRule {
        is_duplicate: Some(false),
        has_snapshot: Some(true),
        is_archived_or_closed: Some(false),
        is_terminal: Some(false),
        is_active: Some(false),
        route: TaskWakeupRoute::EnqueueDirectly,
    },
];

/// Step 2 of `s4_task_wakeup`: evaluates Task FSM eligibility and chooses wakeup route
/// strictly via `TASK_WAKEUP_ROUTE_DECISION_TABLE`.
fn plan_task_wakeup_route<'a>(
    ctx: &TaskWakeupContext<'a>,
    checked: WakeupIdempotencyChecked,
) -> Result<AdmittedTaskWakeup, String> {
    let task_ref = ctx.snapshot.and_then(|snap| {
        TaskExecutionRef::new(
            &checked.task_id,
            ProjectScopeId::parse_optional(snap.project_id.as_deref()),
        )
        .ok()
    });
    let is_archived_or_closed = ctx
        .snapshot
        .is_some_and(|s| s.archived || s.stage == Some(TaskStage::Closed));
    let is_terminal = ctx
        .snapshot
        .is_some_and(|s| crate::shared_chips::shared_task_lifecycle_flags(s.status).is_terminal);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let route = appsdk_table_engine::find_rule(TASK_WAKEUP_ROUTE_DECISION_TABLE, |r| {
        m(r.is_duplicate, checked.is_duplicate)
            && m(r.has_snapshot, ctx.snapshot.is_some())
            && m(r.is_archived_or_closed, is_archived_or_closed)
            && m(r.is_terminal, is_terminal)
            && m(r.is_active, ctx.is_active)
    })
    .expect("TASK_WAKEUP_ROUTE_DECISION_TABLE rules must be disjoint")
    .expect("TASK_WAKEUP_ROUTE_DECISION_TABLE must be exhaustive")
    .route;

    if route == TaskWakeupRoute::ReopenAndEnqueue {
        if let Some(snap) = ctx.snapshot {
            evaluate_task_transition(snap, TaskOp::Reopen, &TaskOpContext::default())?;
        }
    }

    Ok(AdmittedTaskWakeup {
        task: task_ref,
        route,
        source: checked.source,
        delivery_event_id: checked.delivery_event_id,
        reopen_reason: checked.reopen_reason,
        progress_note: checked.progress_note,
    })
}

/// Compile-time wired S4 Task wakeup routing chip (`S4TaskWakeup`).
#[compile_chips(typed)]
pub fn s4_task_wakeup<'a>(
) -> impl CompositeChip<TaskWakeupContext<'a>, TaskWakeupRequest<'a>, AdmittedTaskWakeup> {
    StaticChain::bind_chips(
        "S4TaskWakeup",
        "task_wakeup_request",
        "admitted_task_wakeup",
        [
            Chip::new("L0IdempotencyGate",
                "task_wakeup_request",
                "wakeup_idempotency_checked",
                Effect::Pure,
                l0_idempotency_gate,
            ),
            Chip::new(
                "PlanTaskWakeupRoute",
                "wakeup_idempotency_checked",
                "admitted_task_wakeup",
                Effect::Pure,
                plan_task_wakeup_route,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. S4_TASK_MUTATION
//    ValidateTaskMutationTarget -> PlanRunningDeliveryOrPatch -> AdmittedTaskMutation
// ---------------------------------------------------------------------------

/// Cold target snapshot & caller/origin scope supplied to `S4_TASK_MUTATION` via `&TaskMutationContext`.
#[derive(Debug, Clone, Copy)]
pub struct TaskMutationContext<'a> {
    pub target_snapshot: Option<&'a TaskSnapshot>,
    pub target_task_id: &'a str,
    pub caller_task_id: &'a str,
    pub caller_agent_key: &'a str,
    pub origin_anchor: Option<&'a str>,
    pub existing_queued_followup_id: Option<&'a str>,
    pub delivery_mode: Option<&'a str>,
}

/// Compact hot-port request (`<= 64B`) entering `S4_TASK_MUTATION`.
#[derive(Debug, Clone, Copy)]
pub struct TaskMutationRequest<'a> {
    pub title: Option<&'a str>,
    pub progress_note: Option<&'a str>,
    pub directive: Option<&'a str>,
    pub stage: Option<&'a str>,
}

/// Intermediate port emitted after confirming target existence and aligning directive with origin anchor.
#[derive(Debug, Clone)]
pub struct ValidatedTaskMutationTarget {
    pub task: TaskExecutionRef,
    pub title: Option<String>,
    pub progress_note: Option<String>,
    pub raw_directive: Option<String>,
    pub aligned_directive: Option<String>,
    pub stage: Option<String>,
    pub delivery_mode: Option<String>,
}

/// Step 1 of `s4_task_mutation`: validates target task existence and aligns directive with origin anchor.
fn validate_task_mutation_target<'a>(
    ctx: &TaskMutationContext<'a>,
    req: TaskMutationRequest<'a>,
) -> Result<ValidatedTaskMutationTarget, String> {
    let Some(snap) = ctx.target_snapshot else {
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {}", ctx.target_task_id),
        ));
    };
    let task = TaskExecutionRef::new(
        &snap.task_id,
        ProjectScopeId::parse_optional(snap.project_id.as_deref()),
    )?;
    let aligned_directive = req.directive.map(|d| {
        if d.contains("[原始需求锚点 · Origin Anchor") {
            d.to_string()
        } else if let Some(anchor) = ctx.origin_anchor {
            format!(
                "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
            )
        } else {
            d.to_string()
        }
    });
    let delivery_mode = ctx
        .delivery_mode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    Ok(ValidatedTaskMutationTarget {
        task,
        title: req.title.map(ToString::to_string),
        progress_note: req.progress_note.map(ToString::to_string),
        raw_directive: req.directive.map(ToString::to_string),
        aligned_directive,
        stage: req.stage.map(ToString::to_string),
        delivery_mode,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskMutationDeliveryRule {
    pub is_currently_running: Option<bool>,
    pub is_cross_task: Option<bool>,
    pub has_aligned_directive: Option<bool>,
    pub is_queue_mode: Option<bool>,
    pub mode: TaskMutationMode,
}

// @table:decisions object=TaskMutationDeliveryDecision module=s4_execution
pub const TASK_MUTATION_DELIVERY_DECISION_TABLE: &[TaskMutationDeliveryRule] = &[
    TaskMutationDeliveryRule {
        is_currently_running: Some(false),
        is_cross_task: None,
        has_aligned_directive: None,
        is_queue_mode: None,
        mode: TaskMutationMode::PatchInPlace,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(false),
        has_aligned_directive: None,
        is_queue_mode: None,
        mode: TaskMutationMode::PatchInPlace,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(true),
        has_aligned_directive: Some(false),
        is_queue_mode: None,
        mode: TaskMutationMode::PatchInPlace,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(true),
        has_aligned_directive: Some(true),
        is_queue_mode: Some(true),
        mode: TaskMutationMode::QueueFollowup,
    },
    TaskMutationDeliveryRule {
        is_currently_running: Some(true),
        is_cross_task: Some(true),
        has_aligned_directive: Some(true),
        is_queue_mode: Some(false),
        mode: TaskMutationMode::SteerActive,
    },
];

/// Step 2 of `s4_task_mutation`: plans running cross-task `queue`/`steer` delivery vs in-place
/// patch via `TASK_MUTATION_DELIVERY_DECISION_TABLE` and validates stage updates via `evaluate_task_stage_update`.
fn plan_running_delivery_or_patch<'a>(
    ctx: &TaskMutationContext<'a>,
    validated: ValidatedTaskMutationTarget,
) -> Result<AdmittedTaskMutation, String> {
    let Some(snap) = ctx.target_snapshot else {
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown task: {}", validated.task.task_id()),
        ));
    };
    let is_currently_running = matches!(snap.status, TaskStatus::Running | TaskStatus::Waiting);
    let is_cross_task = snap.task_id != ctx.caller_task_id;
    let is_queue_mode = validated.delivery_mode.as_deref() == Some("queue");
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let delivery_mode = appsdk_table_engine::find_rule(TASK_MUTATION_DELIVERY_DECISION_TABLE, |r| {
        m(r.is_currently_running, is_currently_running)
            && m(r.is_cross_task, is_cross_task)
            && m(r.has_aligned_directive, validated.aligned_directive.is_some())
            && m(r.is_queue_mode, is_queue_mode)
    })
    .expect("TASK_MUTATION_DELIVERY_DECISION_TABLE rules must be disjoint")
    .expect("TASK_MUTATION_DELIVERY_DECISION_TABLE must be exhaustive")
    .mode;

    match delivery_mode {
        TaskMutationMode::QueueFollowup => {
            let dir_text = validated.aligned_directive.as_deref().unwrap_or("");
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
                dedupe_followup_task_id: ctx.existing_queued_followup_id.map(ToString::to_string),
                patch_stage: None,
                unarchive_before_patch: false,
                reopen_before_patch: false,
                edited_in_queue: false,
            });
        }
        TaskMutationMode::SteerActive => {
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
        TaskMutationMode::PatchInPlace => {}
    }

    let edited_in_queue = matches!(snap.status, TaskStatus::Queued | TaskStatus::Created);
    let mut patch_stage = None;
    let mut unarchive_before_patch = false;
    let mut reopen_before_patch = false;
    if let Some(ref raw_stage) = validated.stage {
        let is_manager =
            lookup_role_policy_for_key(ctx.caller_agent_key, None, false)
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

/// Compile-time wired S4 Task mutation planning chip (`S4TaskMutation`).
#[compile_chips(typed)]
pub fn s4_task_mutation<'a>(
) -> impl CompositeChip<TaskMutationContext<'a>, TaskMutationRequest<'a>, AdmittedTaskMutation> {
    StaticChain::bind_chips(
        "S4TaskMutation",
        "task_mutation_request",
        "admitted_task_mutation",
        [
            Chip::new(
                "ValidateTaskMutationTarget",
                "task_mutation_request",
                "validated_task_mutation_target",
                Effect::Pure,
                validate_task_mutation_target,
            ),
            Chip::new(
                "PlanRunningDeliveryOrPatch",
                "validated_task_mutation_target",
                "admitted_task_mutation",
                Effect::Pure,
                plan_running_delivery_or_patch,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. S4_TASK_CLOSE_TURN
//    ValidateCloseTurnOwnership -> AdjudicateCloseTurnConservation -> PlanCloseTurnSideEffects
// ---------------------------------------------------------------------------

fn parse_close_turn_delivery_outcome(
    raw: Option<&str>,
) -> Result<Option<DeliveryOutcome>, KernelError> {
    raw.map(|value| {
        DeliveryOutcome::parse_loose(value).ok_or_else(|| {
            KernelError::Invalid(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "非法 deliveryOutcome `{value}`：仅允许 investigated_only | plan_proposed | executed_pending_review | verified_delivered | rejected | handed_off。"
                ),
            ))
        })
    })
    .transpose()
}

fn map_report_file_fact(fact: CloseTurnReportFileFact) -> ReviewReportFileFact {
    match fact {
        CloseTurnReportFileFact::Valid { path, bytes } => {
            ReviewReportFileFact::Valid { path, bytes }
        }
        CloseTurnReportFileFact::MissingPath => ReviewReportFileFact::MissingPath,
        CloseTurnReportFileFact::NotMarkdown { path } => ReviewReportFileFact::NotMarkdown { path },
        CloseTurnReportFileFact::PathMismatch { path, receipt_path } => {
            ReviewReportFileFact::PathMismatch { path, receipt_path }
        }
        CloseTurnReportFileFact::FileMissing { path } => ReviewReportFileFact::FileMissing { path },
        CloseTurnReportFileFact::TooShort { path, bytes } => {
            ReviewReportFileFact::TooShort { path, bytes }
        }
        CloseTurnReportFileFact::ReadError { path, error } => {
            ReviewReportFileFact::ReadError { path, error }
        }
    }
}

fn map_failure_kind(kind: ReviewAcceptanceFailureKind) -> EngineeringAcceptanceFailureKind {
    match kind {
        ReviewAcceptanceFailureKind::MissingReviewGateFacts => {
            EngineeringAcceptanceFailureKind::MissingReviewGateFacts
        }
        ReviewAcceptanceFailureKind::DecisionTableMismatch => {
            EngineeringAcceptanceFailureKind::DecisionTableMismatch
        }
        ReviewAcceptanceFailureKind::LiveChildrenInFlight => {
            EngineeringAcceptanceFailureKind::LiveChildrenInFlight
        }
        ReviewAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve => {
            EngineeringAcceptanceFailureKind::NonDeliveryOutcomeCannotResolve
        }
        ReviewAcceptanceFailureKind::MissingReceipt => {
            EngineeringAcceptanceFailureKind::MissingReceipt
        }
        ReviewAcceptanceFailureKind::SelfSignedReceipt => {
            EngineeringAcceptanceFailureKind::SelfSignedReceipt
        }
        ReviewAcceptanceFailureKind::MismatchedReviewedTask => {
            EngineeringAcceptanceFailureKind::MismatchedReviewedTask
        }
        ReviewAcceptanceFailureKind::CircuitBreakerTripped => {
            EngineeringAcceptanceFailureKind::CircuitBreakerTripped
        }
        ReviewAcceptanceFailureKind::LatestVerdictRejected => {
            EngineeringAcceptanceFailureKind::LatestVerdictRejected
        }
        ReviewAcceptanceFailureKind::StaleDeliveryVersion => {
            EngineeringAcceptanceFailureKind::StaleDeliveryVersion
        }
        ReviewAcceptanceFailureKind::InvalidReportFile => {
            EngineeringAcceptanceFailureKind::InvalidReportFile
        }
    }
}

fn map_turn_end_effect(effect: TurnEndEffect) -> CloseTurnEffectKind {
    match effect {
        TurnEndEffect::Rollback => CloseTurnEffectKind::Rollback,
        TurnEndEffect::Wait => CloseTurnEffectKind::Wait,
        TurnEndEffect::Close => CloseTurnEffectKind::Close,
        TurnEndEffect::Idle => CloseTurnEffectKind::Idle,
        TurnEndEffect::Return => CloseTurnEffectKind::Return,
    }
}

/// Step 1 of `s4_task_close_turn`: validates target identity, turn ownership epoch,
/// close authority (`can_actor_close_task`), and Reviewer report contracts.
fn validate_close_turn_ownership<'a>(
    ctx: &CloseTurnContext,
    req: CloseTurnRequest<'a>,
) -> Result<Result<ValidatedCloseTurnOwnership, KernelError>, String> {
    Ok((|| -> Result<ValidatedCloseTurnOwnership, KernelError> {
        let target = match ctx.target_task.as_ref() {
            Some(t) => t,
            None => {
                return Err(match req.mode {
                    CloseTurnMode::TaskClose => KernelError::Invalid(format_agent_error(
                        AgentErrorCode::ResourceNotFound,
                        &format!("unknown task: {}", req.target_task_id),
                    )),
                    CloseTurnMode::AdmitClose | CloseTurnMode::TurnEnd => {
                        KernelError::UnknownTask(req.target_task_id.to_string())
                    }
                });
            }
        };

        let closing_self = target.task_id == req.caller_task_id;
        if req.mode == CloseTurnMode::TurnEnd {
            let allow_review_handoff_resume = ctx.has_committed_review_handoff
                && closing_self
                && crate::shared_chips::shared_actor_role_identity("", target.subagent_role, false).is_reviewer;
            if let Some(ref expected) = ctx.expected_turn_snapshot {
                if expected.task_id != target.task_id {
                    return Err(KernelError::Invalid(
                        "turn snapshot belongs to another task".into(),
                    ));
                }
                if !allow_review_handoff_resume {
                    if target.owner_epoch != expected.owner_epoch {
                        return Err(KernelError::CasConflict {
                            task_id: target.task_id.clone(),
                            expected: expected.owner_epoch,
                            actual: target.owner_epoch,
                        });
                    }
                    if target.current_owner != expected.current_owner {
                        return Err(KernelError::Invalid(format!(
                            "任务 {} 的执行权已变更。",
                            target.task_id
                        )));
                    }
                }
            }
        }

        let task = TaskExecutionRef::new(
            &target.task_id,
            ProjectScopeId::parse_optional(target.project_id.as_deref()),
        )
        .map_err(KernelError::Invalid)?;
        let outcome = req.outcome.trim().to_string();

        match req.mode {
            CloseTurnMode::TaskClose => {
                if appsdk_table_engine::find_rule(TASK_OUTCOME_CLASSIFICATION_TABLE, |row| {
                    row.outcome == outcome
                })
                .map_err(|code| KernelError::Invalid(format!("TASK_OUTCOME_CLASSIFICATION_TABLE error: {code}")))?
                .is_none()
                {
                    return Err(KernelError::Invalid(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("非法 task.close outcome: {outcome}"),
                    )));
                }
                let summary = req.raw_summary
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。",
                        ))
                    })?;

                let holder_policy = lookup_role_policy_for_key(req.holder, None, false);
                let has_manager_authority = match holder_policy.close_authority_scope {
                    TaskCloseAuthorityScope::GlobalAdmin => true,
                    TaskCloseAuthorityScope::ProjectAdmin => {
                        !project_id_from_agent_key(req.holder).is_empty()
                            && ctx.target_belongs_to_holder_project
                    }
                    TaskCloseAuthorityScope::SelfOrCreatorOnly => false,
                };
                let close_roles = if has_manager_authority {
                    vec![TaskAuthorityRole::Admin]
                } else {
                    Vec::new()
                };
                if !can_actor_close_task(target, req.holder, &close_roles) {
                    return Err(KernelError::TaskCloseForbidden {
                        task_id: target.task_id.clone(),
                        caller_id: req.holder.to_string(),
                    });
                }

                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
                let effective_delivery_outcome = if outcome == "succeeded" {
                    parsed_delivery_outcome.or(target.delivery_outcome)
                } else {
                    Some(DeliveryOutcome::Rejected)
                };

                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder.to_string(),
                    outcome,
                    summary: summary.clone(),
                    user_summary: summary,
                    user_reply: req.user_reply
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    parsed_delivery_outcome,
                    effective_delivery_outcome,
                    checkpoint_title: req.checkpoint_title.map(ToString::to_string),
                    should_rollback: false,
                    explicit_verdict: None,
                    verified_review_report_path: None,
                    reviewed_delivery_version: None,
                    wait_since_board_seq: None,
                    wake_on_board: None,
                    is_shared_main_session: ctx.is_shared_main_session,
                    close_roles,
                    unsettled_inbound_ticket_id: ctx.unsettled_inbound_ticket_id.clone(),
                    has_inflight_delegations: ctx.has_inflight_delegations,
                    requires_engineering_review: ctx.requires_engineering_review,
                    has_valid_review_escalation_recipient: ctx.has_valid_review_escalation_recipient,
                    delivery_facts: ctx.delivery_facts.clone(),
                    delivery_facts_error: ctx.delivery_facts_error.clone(),
                    parent_prior_valid_rejection_count: ctx.parent_prior_valid_rejection_count,
                })
            }
            CloseTurnMode::AdmitClose => {
                let summary = req.raw_summary
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
                let effective_delivery_outcome = parsed_delivery_outcome.or(target.delivery_outcome);
                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder.to_string(),
                    outcome,
                    summary: summary.clone(),
                    user_summary: summary,
                    user_reply: req.user_reply.map(ToString::to_string),
                    parsed_delivery_outcome,
                    effective_delivery_outcome,
                    checkpoint_title: req.checkpoint_title.map(ToString::to_string),
                    should_rollback: false,
                    explicit_verdict: None,
                    verified_review_report_path: None,
                    reviewed_delivery_version: None,
                    wait_since_board_seq: None,
                    wake_on_board: None,
                    is_shared_main_session: ctx.is_shared_main_session,
                    close_roles: Vec::new(),
                    unsettled_inbound_ticket_id: ctx.unsettled_inbound_ticket_id.clone(),
                    has_inflight_delegations: ctx.has_inflight_delegations,
                    requires_engineering_review: ctx.requires_engineering_review,
                    has_valid_review_escalation_recipient: ctx.has_valid_review_escalation_recipient,
                    delivery_facts: ctx.delivery_facts.clone(),
                    delivery_facts_error: ctx.delivery_facts_error.clone(),
                    parent_prior_valid_rejection_count: ctx.parent_prior_valid_rejection_count,
                })
            }
            CloseTurnMode::TurnEnd => {
                let explicit_verdict = req.explicit_verdict
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                let is_reviewer_turn =
                    crate::shared_chips::shared_actor_role_identity("", target.subagent_role, false)
                        .is_reviewer;
                let requires_review_report = target
                    .dispatch_purpose
                    .as_ref()
                    .map(|dp| lookup_dispatch_purpose_policy(dp.kind).requires_review_report)
                    .unwrap_or(true);
                let mut verified_review_report_path: Option<String> = None;
                let mut reviewed_delivery_version: Option<u64> = None;

                if is_reviewer_turn
                    && requires_review_report
                    && outcome == "succeeded"
                    && !ctx.has_inflight_delegations
                {
                    let has_explicit_verdict =
                        resolve_review_verdict(explicit_verdict.as_deref(), &outcome)
                            .map_err(KernelError::Invalid)?
                            .is_some();
                    if !has_explicit_verdict {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::InvalidInput,
                            "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须显式传入 verdict=\"ok\" 或 verdict=\"rejected\"。",
                        )));
                    }
                    let report_event = ctx.report_event.as_ref().ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            "独立 Review 契约拒绝：严禁内联文本或引用无关文档代替审查报告！请先调用 review.write_report(content=\"...\") 生成独立 .md 审查报告文件，再在 turn.end 中传入 reportPath。",
                        ))
                    })?;
                    let _rp = report_event.report_path.as_deref().ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            "review.report_written 缺少报告路径。",
                        ))
                    })?;
                    reviewed_delivery_version = report_event.reviewed_delivery_version;
                    if report_event.reviewed_task_id.as_deref() != target.parent_task_id.as_deref()
                        || reviewed_delivery_version.is_none()
                    {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            "review.report_written 缺少与 Reviewer 父任务匹配的交付版本绑定。",
                        )));
                    }
                    let verified = match ctx.probed_report_file.clone() {
                        Some(Ok(path)) => path,
                        Some(Err(err)) => {
                            return Err(KernelError::Invalid(format_agent_error(
                                AgentErrorCode::ErpReviewReceiptMissing,
                                &err,
                            )));
                        }
                        None => {
                            return Err(KernelError::Invalid(format_agent_error(
                                AgentErrorCode::ErpReviewReceiptMissing,
                                "review.report_written 缺少报告校验事实。",
                            )));
                        }
                    };
                    verified_review_report_path = Some(verified);
                }

                let summary = req.raw_summary
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。",
                        ))
                    })?;
                let user_summary = req.user_reply
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&summary)
                    .to_string();
                let wake_on_board = match req.raw_wake_on_board
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(v) => match v.to_ascii_lowercase().as_str() {
                        "mentions" | "mentions_only" => Some("mentions".to_string()),
                        "any" | "all" => Some("any".to_string()),
                        _ => {
                            return Err(KernelError::Invalid(format_agent_error(
                                AgentErrorCode::InvalidInput,
                                &format!("wakeOn 仅支持 mentions 或 any，收到 `{v}`。"),
                            )));
                        }
                    },
                    None => None,
                };
                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome)?;
                let effective_delivery_outcome = parsed_delivery_outcome.or(target.delivery_outcome);

                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder.to_string(),
                    outcome,
                    summary,
                    user_summary,
                    user_reply: req.user_reply.map(ToString::to_string),
                    parsed_delivery_outcome,
                    effective_delivery_outcome,
                    checkpoint_title: req.checkpoint_title.map(ToString::to_string),
                    should_rollback: req.should_rollback,
                    explicit_verdict,
                    verified_review_report_path,
                    reviewed_delivery_version,
                    wait_since_board_seq: req.wait_since_board_seq,
                    wake_on_board,
                    is_shared_main_session: ctx.is_shared_main_session,
                    close_roles: Vec::new(),
                    unsettled_inbound_ticket_id: ctx.unsettled_inbound_ticket_id.clone(),
                    has_inflight_delegations: ctx.has_inflight_delegations,
                    requires_engineering_review: ctx.requires_engineering_review,
                    has_valid_review_escalation_recipient: ctx.has_valid_review_escalation_recipient,
                    delivery_facts: ctx.delivery_facts.clone(),
                    delivery_facts_error: ctx.delivery_facts_error.clone(),
                    parent_prior_valid_rejection_count: ctx.parent_prior_valid_rejection_count,
                })
            }
        }
    })())
}

fn evaluate_close_conservation(
    target: &TaskSnapshot,
    is_self_shared_main_session: bool,
    outcome: &str,
    effective_delivery_outcome: Option<DeliveryOutcome>,
    unsettled_inbound_ticket_id: Option<&str>,
    live_child_ids: &[String],
    live_outgoing_ticket_ids: &[String],
    delivery_facts: Option<ha_types::CloseTurnDeliveryFacts>,
    delivery_facts_error: Option<&str>,
) -> Result<Option<String>, KernelError> {
    evaluate_task_close_ticket_conservation_table(TaskCloseTicketConservationFacts {
        outcome_is_succeeded: outcome == "succeeded",
        is_self_shared_main_session,
        has_unsettled_unlinked_inbound_ticket: unsettled_inbound_ticket_id.is_some(),
        active_ticket_id: unsettled_inbound_ticket_id,
    })
    .map_err(KernelError::Invalid)?;

    if outcome != "succeeded" {
        return Ok(None);
    }

    if !live_child_ids.is_empty() || !live_outgoing_ticket_ids.is_empty() {
        let mut parts = Vec::new();
        if !live_child_ids.is_empty() {
            parts.push(format!(
                "{} 个在途子任务（{}）",
                live_child_ids.len(),
                live_child_ids.join(", ")
            ));
        }
        if !live_outgoing_ticket_ids.is_empty() {
            parts.push(format!(
                "{} 个未结案跨项目 Ticket（{}）",
                live_outgoing_ticket_ids.len(),
                live_outgoing_ticket_ids.join(", ")
            ));
        }
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::LiveChildrenBlockClose,
            &format!(
                "拒绝过早关闭任务 {}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                target.task_id,
                parts.join("、")
            ),
        )));
    }

    if let Some(err) = delivery_facts_error {
        return Err(KernelError::Invalid(
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason: err.to_string(),
            }
            .into_result()
            .unwrap_err(),
        ));
    }

    let Some(facts) = delivery_facts else {
        return Ok(None);
    };
    let dispatch_review_policy = resolve_dispatch_review_policy(
        target.canonical_dispatch_kind.as_deref(),
        target.task_kind,
        facts.ticket_kind.as_deref(),
    )
    .map_err(|reason| {
        KernelError::Invalid(
            EngineeringDeliveryAcceptanceVerdict::Deny {
                kind: EngineeringAcceptanceFailureKind::DecisionTableMismatch,
                reason,
            }
            .into_result()
            .unwrap_err(),
        )
    })?;

    let delegated_children = match facts.delegated_children {
        CloseTurnDelegatedChildrenFact::NotApplicable => {
            DelegatedChildrenAcceptanceFact::NotApplicable
        }
        CloseTurnDelegatedChildrenFact::AllPassed { verified_receipt } => {
            DelegatedChildrenAcceptanceFact::AllPassed { verified_receipt }
        }
        CloseTurnDelegatedChildrenFact::Failed { kind, reason } => {
            DelegatedChildrenAcceptanceFact::Failed {
                kind: map_failure_kind(kind),
                reason,
            }
        }
    };
    let round_summary =
        summarize_valid_review_round(&target.review_receipts, Some(target.task_id.as_str()));
    let latest_receipt = facts.latest_receipt.map(|receipt| ReceiptVerificationFact {
        receipt,
        report_fact: map_report_file_fact(facts.latest_receipt_report_fact),
    });
    let label = format!("任务 `{}`", target.task_id);
    let verdict = adjudicate_engineering_delivery_acceptance(&EngineeringDeliveryAcceptanceFacts {
        consumer: AcceptanceConsumer::TaskCloseSucceeded,
        subject_label: &label,
        target_task_id: Some(target.task_id.as_str()),
        requires_engineering_review: facts.requires_engineering_review,
        review_tier: facts.review_tier,
        dispatch_review_policy,
        delivery_outcome: effective_delivery_outcome,
        has_code_or_file_changes: facts.has_code_or_file_changes,
        has_live_children_or_delegations: facts.has_live_children_or_delegations,
        current_delivery_version: target.delivery_version,
        rejected_rounds: round_summary.valid_rejection_count,
        latest_receipt,
        delegated_children,
    });
    verdict
        .into_result()
        .map(|receipt| receipt.map(|r| r.receipt_id))
        .map_err(KernelError::Invalid)
}

/// Step 2 of `s4_task_close_turn`: adjudicates `CROSS_OBJECT_EXIT_TABLE` (user-facing close
/// delivery, ticket conservation, review circuit breaker, turn-end conservation) and
/// `adjudicate_engineering_delivery_acceptance`.
fn adjudicate_close_turn_conservation(
    ctx: &CloseTurnContext,
    validated_res: Result<ValidatedCloseTurnOwnership, KernelError>,
) -> Result<Result<AdjudicatedCloseTurnConservation, KernelError>, String> {
    let v = match validated_res {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdjudicatedCloseTurnConservation, KernelError> {
        let target = ctx
            .target_task
            .as_ref()
            .ok_or_else(|| KernelError::UnknownTask(v.task.task_id().to_string()))?;
        match v.mode {
            CloseTurnMode::TaskClose => {
                let is_internal_ticket_task = target.is_internal_ticket_task();
                let has_parent = target
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                let target_owner_key = target
                    .agent_key
                    .as_deref()
                    .or(target.current_owner.as_deref())
                    .unwrap_or(&v.holder);
                let target_role = ConsoleAgentRole::from_agent_key(target_owner_key);
                let chat_source = classify_task_conclusion_chat_source(
                    target_role,
                    target.subagent_role.is_some(),
                    has_parent,
                    is_internal_ticket_task,
                );
                let is_user_facing_top_level = v.closing_self
                    && !target.is_design_member()
                    && !target.is_memory_background()
                    && !target.is_system_diagnostic()
                    && chat_source == SessionChatSource::ExplicitUserFacingConclusion;
                match evaluate_user_facing_task_close_delivery(UserFacingTaskCloseDeliveryFacts {
                    is_user_facing_top_level,
                    outcome_is_succeeded: v.outcome == "succeeded",
                    has_user_reply: v.user_reply.is_some(),
                }) {
                    UserFacingTaskCloseDeliveryVerdict::Allow => {}
                    UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "显式 Agent / CEO 正式结案（task.close succeeded）必须提供完整 userReply：按固定结案格式向用户交代【结论摘要】【执行来龙去脉（含委派/协作情况）】【核心结果与证据】【遗留问题与下一步】，严禁仅传简短 summary 静默结束。",
                        )));
                    }
                    UserFacingTaskCloseDeliveryVerdict::RejectUserReplyOnNonUserFacingTask => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::InvalidInput,
                            &format!(
                                "禁止向非用户顶层任务（{}）传递 userReply，避免面向用户的交付正文被写入内部 checkpoint 而用户不可见；如需向用户交付并结束本轮，请直接调用 task.close(taskId=\"\", outcome=\"succeeded\", summary=\"...\", userReply=\"...\") 一次性关闭显式/CEO 主会话（系统会自动级联关闭已交付子任务）；如仅需关闭内部子任务，请不要传 userReply。",
                                target.task_id
                            ),
                        )));
                    }
                }
                let verified_review_receipt_id = evaluate_close_conservation(
                    target,
                    v.closing_self && v.is_shared_main_session,
                    &v.outcome,
                    v.effective_delivery_outcome,
                    v.unsettled_inbound_ticket_id.as_deref(),
                    &ctx.live_child_ids,
                    &ctx.live_outgoing_ticket_ids,
                    v.delivery_facts,
                    v.delivery_facts_error.as_deref(),
                )?;
                let derived_delivery_outcome = if v.outcome == "succeeded"
                    && verified_review_receipt_id.is_some()
                    && v.effective_delivery_outcome != Some(DeliveryOutcome::Rejected)
                {
                    Some(DeliveryOutcome::VerifiedDelivered)
                } else {
                    v.effective_delivery_outcome
                };
                Ok(AdjudicatedCloseTurnConservation {
                    mode: v.mode,
                    task: v.task,
                    closing_self: v.closing_self,
                    holder: v.holder,
                    effect: CloseTurnEffectKind::Close,
                    outcome: v.outcome,
                    summary: v.summary,
                    user_summary: v.user_summary,
                    user_reply: v.user_reply,
                    parsed_delivery_outcome: v.parsed_delivery_outcome,
                    effective_delivery_outcome: derived_delivery_outcome,
                    checkpoint_title: v.checkpoint_title,
                    close_roles: v.close_roles,
                    turn_end_task_status: Some(TaskStatus::Succeeded),
                    review_breaker_escalated: false,
                    explicit_verdict: v.explicit_verdict,
                    verified_review_report_path: v.verified_review_report_path,
                    reviewed_delivery_version: v.reviewed_delivery_version,
                    verified_review_receipt_id,
                    wait_since_board_seq: v.wait_since_board_seq,
                    wake_on_board: v.wake_on_board,
                    parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
                })
            }
            CloseTurnMode::AdmitClose => {
                let verified_review_receipt_id = evaluate_close_conservation(
                    target,
                    v.closing_self && v.is_shared_main_session,
                    &v.outcome,
                    v.effective_delivery_outcome,
                    v.unsettled_inbound_ticket_id.as_deref(),
                    &ctx.live_child_ids,
                    &ctx.live_outgoing_ticket_ids,
                    v.delivery_facts,
                    v.delivery_facts_error.as_deref(),
                )?;
                let derived_delivery_outcome = if v.outcome == "succeeded"
                    && verified_review_receipt_id.is_some()
                    && v.effective_delivery_outcome != Some(DeliveryOutcome::Rejected)
                {
                    Some(DeliveryOutcome::VerifiedDelivered)
                } else {
                    v.effective_delivery_outcome
                };
                Ok(AdjudicatedCloseTurnConservation {
                    mode: v.mode,
                    task: v.task,
                    closing_self: v.closing_self,
                    holder: v.holder,
                    effect: CloseTurnEffectKind::Close,
                    outcome: v.outcome,
                    summary: v.summary,
                    user_summary: v.user_summary,
                    user_reply: v.user_reply,
                    parsed_delivery_outcome: v.parsed_delivery_outcome,
                    effective_delivery_outcome: derived_delivery_outcome,
                    checkpoint_title: v.checkpoint_title,
                    close_roles: v.close_roles,
                    turn_end_task_status: Some(TaskStatus::Succeeded),
                    review_breaker_escalated: false,
                    explicit_verdict: v.explicit_verdict,
                    verified_review_report_path: v.verified_review_report_path,
                    reviewed_delivery_version: v.reviewed_delivery_version,
                    verified_review_receipt_id,
                    wait_since_board_seq: v.wait_since_board_seq,
                    wake_on_board: v.wake_on_board,
                    parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
                })
            }
            CloseTurnMode::TurnEnd => {
                let is_design_agent = target.is_design_member();
                let holder_turn_policy = lookup_role_policy_for_key(
                    &v.holder,
                    target.subagent_role,
                    is_design_agent,
                );
                let effect = map_turn_end_effect(TurnEndEffect::resolve(
                    v.should_rollback,
                    v.has_inflight_delegations,
                    holder_turn_policy.self_closes_on_turn_end,
                    v.is_shared_main_session,
                ));
                let mut outcome = v.outcome;
                let mut summary = v.summary;
                let mut user_summary = v.user_summary;
                let mut review_breaker_escalated = false;

                let review_round = summarize_valid_review_round(
                    &target.review_receipts,
                    Some(target.task_id.as_str()),
                );
                let subject_to_breaker = !v.should_rollback
                    && outcome == "succeeded"
                    && !v.has_inflight_delegations;
                match evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
                    surface: ReviewCircuitBreakerSurface::TurnEnd,
                    current_delivery_version: target.delivery_version,
                    latest_reviewed_delivery_version: review_round
                        .latest_reviewed_delivery_version,
                    latest_valid_verdict: review_round.latest_valid_verdict,
                    valid_rejection_count: review_round.valid_rejection_count,
                    requires_engineering_review: v.requires_engineering_review && subject_to_breaker,
                    subject_to_breaker,
                    has_valid_escalation_recipient: v.has_valid_review_escalation_recipient,
                })
                .map_err(KernelError::Invalid)?
                {
                    ReviewCircuitBreakerAction::Allow => {}
                    ReviewCircuitBreakerAction::EscalateTurnEndAsFailed => {
                        review_breaker_escalated = true;
                        outcome = "failed".to_string();
                        let tag = format!(
                            "[审查满 {} 轮熔断上交裁决] ",
                            review_round.valid_rejection_count
                        );
                        if !summary.contains("熔断") {
                            summary = format!("{tag}{summary}");
                        }
                        if !user_summary.contains("熔断") {
                            user_summary = format!("{tag}{user_summary}");
                        }
                    }
                    action @ ReviewCircuitBreakerAction::DenyTurnEndNoRecipient => {
                        return Err(KernelError::Invalid(format_review_circuit_breaker_error(
                            action,
                            review_round.valid_rejection_count,
                        )));
                    }
                    unexpected => {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::OperationFailed,
                            &format!(
                                "unexpected review circuit-breaker action on turn.end: {unexpected:?}"
                            ),
                        )));
                    }
                }

                let is_memory_background = target
                    .dispatch_purpose
                    .as_ref()
                    .is_some_and(|dp| lookup_dispatch_purpose_policy(dp.kind).is_memory_background)
                    || holder_turn_policy.self_closes_on_turn_end;
                let has_agent_creator = target
                    .creator_id
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty() && c != v.holder && c != "user")
                    || is_memory_background;
                let has_parent_task = target
                    .parent_task_id
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty())
                    || target.subagent_role.is_some();
                let turn_end_task_status = evaluate_turn_end_standby(
                    &outcome,
                    v.has_inflight_delegations,
                    target.requires_manager_acceptance,
                );
                evaluate_turn_end_conservation_table(TurnEndConservationFacts {
                    should_rollback: v.should_rollback,
                    is_design_agent,
                    is_closed: target.stage == Some(TaskStage::Closed),
                    has_parent_or_subagent: has_parent_task,
                    has_agent_creator,
                    has_inflight_delegations: v.has_inflight_delegations,
                })
                .map_err(KernelError::Invalid)?;

                let verified_review_receipt_id = if effect == CloseTurnEffectKind::Close {
                    evaluate_close_conservation(
                        target,
                        v.is_shared_main_session,
                        &outcome,
                        v.effective_delivery_outcome,
                        v.unsettled_inbound_ticket_id.as_deref(),
                        &ctx.live_child_ids,
                        &ctx.live_outgoing_ticket_ids,
                        v.delivery_facts,
                        v.delivery_facts_error.as_deref(),
                    )?
                } else {
                    None
                };

                Ok(AdjudicatedCloseTurnConservation {
                    mode: v.mode,
                    task: v.task,
                    closing_self: v.closing_self,
                    holder: v.holder,
                    effect,
                    outcome,
                    summary,
                    user_summary,
                    user_reply: v.user_reply,
                    parsed_delivery_outcome: v.parsed_delivery_outcome,
                    effective_delivery_outcome: v.effective_delivery_outcome,
                    checkpoint_title: v.checkpoint_title,
                    close_roles: v.close_roles,
                    turn_end_task_status,
                    review_breaker_escalated,
                    explicit_verdict: v.explicit_verdict,
                    verified_review_report_path: v.verified_review_report_path,
                    reviewed_delivery_version: v.reviewed_delivery_version,
                    verified_review_receipt_id,
                    wait_since_board_seq: v.wait_since_board_seq,
                    wake_on_board: v.wake_on_board,
                    parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
                })
            }
        }
    })())
}

/// Step 3 of `s4_task_close_turn`: plans delegation returns, hybrid Swarm-Board peer handoffs,
/// project auto-naming, queue retention, and user chat notification side effects.
fn plan_close_turn_side_effects(
    ctx: &CloseTurnContext,
    adj_res: Result<AdjudicatedCloseTurnConservation, KernelError>,
) -> Result<Result<AdmittedCloseTurn, KernelError>, String> {
    let a = match adj_res {
        Ok(a) => a,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdmittedCloseTurn, KernelError> {
        let target = ctx
            .target_task
            .as_ref()
            .ok_or_else(|| KernelError::UnknownTask(a.task.task_id().to_string()))?;
        match a.mode {
            CloseTurnMode::TaskClose | CloseTurnMode::AdmitClose => {
                let effective_user_delivery = a
                    .user_reply
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&a.summary)
                    .to_string();
                Ok(AdmittedCloseTurn {
                    mode: a.mode,
                    task: a.task,
                    closing_self: a.closing_self,
                    effect: a.effect,
                    outcome: a.outcome,
                    summary: a.summary,
                    user_summary: a.user_summary,
                    effective_user_delivery,
                    parsed_delivery_outcome: a.parsed_delivery_outcome,
                    effective_delivery_outcome: a.effective_delivery_outcome,
                    close_roles: a.close_roles,
                    turn_end_task_status: a.turn_end_task_status,
                    review_breaker_escalated: false,
                    explicit_verdict: a.explicit_verdict,
                    verified_review_report_path: a.verified_review_report_path,
                    reviewed_delivery_version: a.reviewed_delivery_version,
                    verified_review_receipt_id: a.verified_review_receipt_id,
                    wait_since_board_seq: None,
                    wake_on_board: None,
                    hybrid_handoff: CloseTurnHybridHandoffAction::NotApplicable,
                    auto_project_name: None,
                    emit_user_chat: false,
                    update_in_memory_task: true,
                    retain_from_queue: false,
                    check_board_lost_wakeup: false,
                    post_review_ok_board_message: false,
                })
            }
            CloseTurnMode::TurnEnd => {
                let holder_turn_policy = lookup_role_policy_for_key(
                    &a.holder,
                    target.subagent_role,
                    target.is_design_member(),
                );
                let hybrid_handoff = if a.effect == CloseTurnEffectKind::Return {
                    let actor_role = HybridHandoffActorRole::from_subagent_role(target.subagent_role);
                    if actor_role == HybridHandoffActorRole::Other {
                        CloseTurnHybridHandoffAction::NotApplicable
                    } else {
                        let parent_tid = target
                            .parent_task_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string);
                        let adds_valid_rejection = actor_role == HybridHandoffActorRole::Reviewer
                            && parent_tid.is_some()
                            && a.outcome == "succeeded"
                            && a.explicit_verdict.as_deref() == Some("rejected")
                            && a.verified_review_report_path.is_some();
                        let rejection_breaker_tripped = (a.parent_prior_valid_rejection_count
                            + usize::from(adds_valid_rejection))
                            >= ha_types::MAX_REVIEW_REJECT_ROUNDS;
                        let action = evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                            actor_role,
                            outcome_succeeded: a.outcome == "succeeded",
                            delivery_outcome_pending_review: a.effective_delivery_outcome
                                == Some(DeliveryOutcome::ExecutedPendingReview),
                            review_verdict: HybridReviewVerdict::from_opt(
                                a.explicit_verdict.as_deref(),
                            ),
                            rejection_breaker_tripped,
                        })
                        .map_err(KernelError::Invalid)?;

                        match action {
                            HybridBoardHandoffAction::NotApplicable => {
                                CloseTurnHybridHandoffAction::NotApplicable
                            }
                            HybridBoardHandoffAction::WakeLeader => {
                                CloseTurnHybridHandoffAction::WakeLeader {
                                    target_task_id: parent_tid,
                                    rejection_breaker_tripped,
                                }
                            }
                        }
                    }
                } else {
                    CloseTurnHybridHandoffAction::NotApplicable
                };

                let ckpt_title = a.checkpoint_title.as_deref().or(Some(a.summary.as_str()));
                let auto_project_name = target
                    .project_id
                    .as_deref()
                    .and_then(|_| derive_auto_project_name(ckpt_title, None, &target.title));
                let user_summary = if holder_turn_policy.can_emit_user_chat {
                    a.user_summary
                } else {
                    a.summary.clone()
                };
                let emit_user_chat =
                    !user_summary.trim().is_empty() && holder_turn_policy.can_emit_user_chat;
                let update_in_memory_task = matches!(
                    a.effect,
                    CloseTurnEffectKind::Close
                        | CloseTurnEffectKind::Wait
                        | CloseTurnEffectKind::Idle
                );
                let retain_from_queue = a.effect == CloseTurnEffectKind::Idle;
                let check_board_lost_wakeup =
                    matches!(a.effect, CloseTurnEffectKind::Wait | CloseTurnEffectKind::Idle);
                let post_review_ok_board_message = a.effect == CloseTurnEffectKind::Return
                    && a.explicit_verdict.as_deref() == Some("ok");

                Ok(AdmittedCloseTurn {
                    mode: a.mode,
                    task: a.task,
                    closing_self: a.closing_self,
                    effect: a.effect,
                    outcome: a.outcome,
                    summary: a.summary,
                    user_summary: user_summary.clone(),
                    effective_user_delivery: user_summary,
                    parsed_delivery_outcome: a.parsed_delivery_outcome,
                    effective_delivery_outcome: a.effective_delivery_outcome,
                    close_roles: a.close_roles,
                    turn_end_task_status: a.turn_end_task_status,
                    review_breaker_escalated: a.review_breaker_escalated,
                    explicit_verdict: a.explicit_verdict,
                    verified_review_report_path: a.verified_review_report_path,
                    reviewed_delivery_version: a.reviewed_delivery_version,
                    verified_review_receipt_id: a.verified_review_receipt_id,
                    wait_since_board_seq: a.wait_since_board_seq,
                    wake_on_board: a.wake_on_board,
                    hybrid_handoff,
                    auto_project_name,
                    emit_user_chat,
                    update_in_memory_task,
                    retain_from_queue,
                    check_board_lost_wakeup,
                    post_review_ok_board_message,
                })
            }
        }
    })())
}

/// Compile-time wired S4 Task close / turn-end / delegation-return chip (`S4TaskCloseTurn`).
#[compile_chips(typed)]
pub fn s4_task_close_turn<'a>(
) -> impl CompositeChip<CloseTurnContext, CloseTurnRequest<'a>, Result<AdmittedCloseTurn, KernelError>> {
    StaticChain::bind_chips(
        "S4TaskCloseTurn",
        "close_turn_request",
        "admitted_close_turn",
        [
            Chip::new(
                "ValidateCloseTurnOwnership",
                "close_turn_request",
                "validated_close_turn_ownership",
                Effect::Pure,
                validate_close_turn_ownership,
            ),
            Chip::new(
                "AdjudicateCloseTurnConservation",
                "validated_close_turn_ownership",
                "adjudicated_close_turn_conservation",
                Effect::Pure,
                adjudicate_close_turn_conservation,
            ),
            Chip::new(
                "PlanCloseTurnSideEffects",
                "adjudicated_close_turn_conservation",
                "admitted_close_turn",
                Effect::Pure,
                plan_close_turn_side_effects,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 5. S4_DEAD_UPSTREAM_AUDIT_DISPATCH:
//    ResolveDeadUpstreamAuditScope -> PlanDeadUpstreamAuditDispatch -> AdmittedDeadUpstreamAuditDispatch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDeadUpstreamAuditScopeBody {
    pub project_id: String,
    pub focus: Option<String>,
    pub existing_audit_task_id: Option<String>,
    pub existing_covered_ids: Vec<String>,
    pub audited_task_ids: Vec<String>,
    pub dead_upstream_ids: Vec<String>,
    pub downstream_lines: Vec<String>,
    pub upstream_lines: Vec<String>,
}

/// Boxed intermediate port between `ResolveDeadUpstreamAuditScope` and `PlanDeadUpstreamAuditDispatch` (`<= 128B`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDeadUpstreamAuditScope(pub Box<ResolvedDeadUpstreamAuditScopeBody>);

fn resolve_dead_upstream_audit_scope(
    ctx: &DeadUpstreamAuditDispatchContext<'_>,
    req: DeadUpstreamAuditDispatchRequest,
) -> Result<ResolvedDeadUpstreamAuditScope, String> {
    let tasks = ctx.tasks;
    let pid = canonical_project_id(&req.project_id).trim().to_string();
    if pid.is_empty() {
        return Err("projectId 不能为空".into());
    }
    let requested_filter: HashSet<String> = req
        .requested_task_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut scanned_count = 0usize;
    let mut matched: Vec<(&TaskSnapshot, Vec<String>, Option<String>, Option<String>)> = tasks
        .values()
        .filter(|t| {
            !t.archived
                && !t.is_design_member()
                && !t.is_memory_background()
                && !t.is_system_wakeup_or_diagnostic()
                && shared_task_in_project_scope(t, &pid)
        })
        .inspect(|_| {
            scanned_count += 1;
        })
        .filter_map(|snap| {
            if !requested_filter.is_empty() && !requested_filter.contains(&snap.task_id) {
                return None;
            }
            let eval = evaluate_task_upstream_deps_shared(snap, tasks, false, false);
            if !eval.dead_producer {
                return None;
            }
            Some((snap, eval.dead_dep_ids, eval.waiting_reason, eval.recovery_owner))
        })
        .collect();
    matched.sort_by(|a, b| a.0.task_id.cmp(&b.0.task_id));

    if matched.is_empty() {
        return Err(format!(
            "项目 `{pid}` 当前不存在需要审计的死上游阻塞任务（已扫描 {scanned_count} 个项目任务）。",
        ));
    }

    let audited_task_ids: Vec<String> = matched.iter().map(|(s, _, _, _)| s.task_id.clone()).collect();
    let mut dead_upstream_ids: Vec<String> = matched
        .iter()
        .flat_map(|(_, deps, _, _)| deps.iter().cloned())
        .collect();
    dead_upstream_ids.sort();
    dead_upstream_ids.dedup();

    let existing_audit = tasks
        .values()
        .filter(|t| {
            !t.archived
                && t.stage != Some(TaskStage::Closed)
                && crate::shared_chips::shared_task_lifecycle_flags(t.status).is_live
                && !t.is_design_member()
                && !t.is_memory_background()
                && !t.is_system_wakeup_or_diagnostic()
                && shared_task_in_project_scope(t, &pid)
        })
        .find_map(|t| {
            let dp = t.dispatch_purpose.as_ref()?;
            if dp.kind == DispatchPurposeKind::DeadUpstreamAudit
                && dp.target_id.as_deref() == Some(pid.as_str())
                && audited_task_ids
                    .iter()
                    .all(|id| dp.scope_ids.iter().any(|c| c == id))
            {
                Some((t.task_id.clone(), dp.scope_ids.clone()))
            } else {
                None
            }
        });

    if let Some((existing_id, covered)) = existing_audit {
        return Ok(ResolvedDeadUpstreamAuditScope(Box::new(
            ResolvedDeadUpstreamAuditScopeBody {
                project_id: pid,
                focus: req.focus,
                existing_audit_task_id: Some(existing_id),
                existing_covered_ids: covered,
                audited_task_ids,
                dead_upstream_ids,
                downstream_lines: Vec::new(),
                upstream_lines: Vec::new(),
            },
        )));
    }

    let downstream_lines: Vec<String> = matched
        .iter()
        .map(|(s, dead_deps, waiting_reason, recovery_owner)| {
            let err_info = s
                .error
                .as_ref()
                .map(|e| format!("{}: {}", e.code, e.message))
                .unwrap_or_else(|| "无错误记录".into());
            let bugs = if s.bug_ids.is_empty() {
                "无".into()
            } else {
                s.bug_ids.join(", ")
            };
            format!(
                "- **{}**（`{}`）\n  - 状态：`{:?}` / stage=`{:?}` · parent=`{}` · ticket=`{}` · bugIds=`{}`\n  - 死上游依赖：`{}` · 原因：`{}` · 恢复责任人：`{}`\n  - 错误：`{}`",
                s.title,
                s.task_id,
                s.status,
                s.stage,
                s.parent_task_id.as_deref().unwrap_or("无"),
                s.ticket_id.as_deref().unwrap_or("无"),
                bugs,
                dead_deps.join(", "),
                waiting_reason.as_deref().unwrap_or("上游依赖失效"),
                recovery_owner.as_deref().unwrap_or("未指定"),
                err_info,
            )
        })
        .collect();

    let upstream_lines: Vec<String> = dead_upstream_ids
        .iter()
        .map(|uid| match tasks.get(uid) {
            Some(u) => {
                let err_info = u
                    .error
                    .as_ref()
                    .map(|e| format!("{}: {}", e.code, e.message))
                    .unwrap_or_else(|| "无错误记录".into());
                let summary = summarize_dead_upstream_task_text(u, false, 200);
                let tail = if summary.is_empty() { "无摘要" } else { summary.as_str() };
                format!(
                    "- **{}**（`{}`）\n  - 状态：`{:?}` / stage=`{:?}` · owner=`{}` · parent=`{}`\n  - 错误：`{}` · 摘要：{}",
                    u.title,
                    u.task_id,
                    u.status,
                    u.stage,
                    u.agent_key
                        .as_deref()
                        .or(u.current_owner.as_deref())
                        .unwrap_or("无"),
                    u.parent_task_id.as_deref().unwrap_or("无"),
                    err_info,
                    tail,
                )
            }
            None => format!("- `{uid}`（任务记录缺失，已被移除或未持久化）"),
        })
        .collect();

    Ok(ResolvedDeadUpstreamAuditScope(Box::new(
        ResolvedDeadUpstreamAuditScopeBody {
            project_id: pid,
            focus: req.focus,
            existing_audit_task_id: None,
            existing_covered_ids: Vec::new(),
            audited_task_ids,
            dead_upstream_ids,
            downstream_lines,
            upstream_lines,
        },
    )))
}

fn plan_dead_upstream_audit_dispatch(
    ctx: &DeadUpstreamAuditDispatchContext<'_>,
    scope_box: ResolvedDeadUpstreamAuditScope,
) -> Result<AdmittedDeadUpstreamAuditDispatch, String> {
    let scope = *scope_box.0;
    let tasks = ctx.tasks;
    if let Some(existing_id) = scope.existing_audit_task_id {
        let existing_snap = tasks
            .get(&existing_id)
            .ok_or_else(|| format!("unknown audit task {existing_id}"))?;
        let cleanup_snap = find_cleanup_task_for_dead_audit(tasks, &existing_snap.task_id);
        let covered = if scope.existing_covered_ids.is_empty() {
            scope.audited_task_ids.clone()
        } else {
            scope.existing_covered_ids
        };
        let projection =
            project_dead_upstream_audit_entry(existing_snap, cleanup_snap, ctx.active_ids, &covered)?;
        return Ok(AdmittedDeadUpstreamAuditDispatch::ReuseExisting(Box::new(
            ReusedDeadUpstreamAuditPlan {
                existing_task_id: existing_id,
                audited_task_ids: scope.audited_task_ids,
                dead_upstream_ids: scope.dead_upstream_ids,
                projection,
            },
        )));
    }

    let auditor_key = agent_key_for_project(&scope.project_id, ConsoleAgentRole::Auditor);
    let title = if scope.audited_task_ids.len() == 1 {
        let single = tasks
            .get(&scope.audited_task_ids[0])
            .map(|s| s.title.as_str())
            .unwrap_or(scope.audited_task_ids[0].as_str());
        format!("[深度审计 · 死上游] {single}")
    } else {
        format!(
            "[深度审计 · 死上游] 审计与清理 {} 个阻塞节点",
            scope.audited_task_ids.len()
        )
    };
    let focus_block = scope
        .focus
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|f| format!("\n\n## 补充审计要求\n{f}"))
        .unwrap_or_default();
    let directive = ctx
        .audit_prompt_template
        .replace("{{auditor_key}}", &auditor_key)
        .replace("{{project_id}}", &scope.project_id)
        .replace(
            "{{downstream_count}}",
            &scope.audited_task_ids.len().to_string(),
        )
        .replace("{{downstream_lines}}", &scope.downstream_lines.join("\n"))
        .replace(
            "{{upstream_count}}",
            &scope.dead_upstream_ids.len().to_string(),
        )
        .replace("{{upstream_lines}}", &scope.upstream_lines.join("\n"))
        .replace("{{focus_block}}", &focus_block);

    Ok(AdmittedDeadUpstreamAuditDispatch::SpawnAudit(Box::new(
        SpawnDeadUpstreamAuditPlan {
            project_id: scope.project_id.clone(),
            auditor_key,
            title,
            directive,
            dispatch_purpose: DispatchPurpose {
                kind: DispatchPurposeKind::DeadUpstreamAudit,
                source_task_id: None,
                target_id: Some(scope.project_id),
                scope_ids: scope.audited_task_ids.clone(),
            },
            audited_task_ids: scope.audited_task_ids,
            dead_upstream_ids: scope.dead_upstream_ids,
        },
    )))
}

/// Authoritative S4 compile-time-typed dead-upstream read-only audit dispatch chip.
#[compile_chips(typed)]
pub fn s4_dead_upstream_audit_dispatch<'a>(
) -> impl CompositeChip<DeadUpstreamAuditDispatchContext<'a>, DeadUpstreamAuditDispatchRequest, AdmittedDeadUpstreamAuditDispatch, > {
    StaticChain::bind_chips(
        "S4DeadUpstreamAuditDispatch",
        "dead_upstream_audit_dispatch_request",
        "admitted_dead_upstream_audit_dispatch",
        [
            Chip::new(
                "ResolveDeadUpstreamAuditScope",
                "dead_upstream_audit_dispatch_request",
                "resolved_dead_upstream_audit_scope",
                Effect::Pure,
                resolve_dead_upstream_audit_scope,
            ),
            Chip::new(
                "PlanDeadUpstreamAuditDispatch",
                "resolved_dead_upstream_audit_scope",
                "admitted_dead_upstream_audit_dispatch",
                Effect::Pure,
                plan_dead_upstream_audit_dispatch,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 6. S4_DEAD_UPSTREAM_CLEANUP_HANDOFF:
//    EvaluateDeadUpstreamCleanupGate -> BuildDeadUpstreamCleanupTask -> AdmittedDeadUpstreamCleanupHandoff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedDeadUpstreamCleanupGate {
    pub audit_task_id: String,
    pub action: DeadUpstreamCleanupHandoffAction,
    pub project_id: String,
    pub scope_ids: Vec<String>,
}

fn evaluate_dead_upstream_cleanup_gate(
    ctx: &DeadUpstreamCleanupHandoffContext<'_>,
    req: DeadUpstreamCleanupHandoffRequest,
) -> Result<EvaluatedDeadUpstreamCleanupGate, String> {
    let tasks = ctx.tasks;
    let audit_snap = match tasks.get(&req.audit_task_id) {
        Some(s) => s,
        None => {
            return Ok(EvaluatedDeadUpstreamCleanupGate {
                audit_task_id: req.audit_task_id,
                action: DeadUpstreamCleanupHandoffAction::SkipNotEligible,
                project_id: String::new(),
                scope_ids: Vec::new(),
            });
        }
    };
    let audit_succeeded =
        crate::shared_chips::shared_task_lifecycle_flags(audit_snap.status).is_closed_success;
    let dead_purpose = audit_snap
        .dispatch_purpose
        .as_ref()
        .filter(|dp| dp.kind == DispatchPurposeKind::DeadUpstreamAudit);
    let pid = dead_purpose
        .and_then(|dp| dp.target_id.as_deref())
        .or(audit_snap.project_id.as_deref())
        .map(|p| canonical_project_id(p).to_string())
        .unwrap_or_default();
    let is_dead_upstream_audit_purpose = dead_purpose.is_some() && !pid.is_empty();
    let already_handed_off = find_cleanup_task_for_dead_audit(tasks, &audit_snap.task_id).is_some();
    let action = evaluate_dead_upstream_cleanup_handoff(DeadUpstreamCleanupHandoffFacts {
        audit_succeeded,
        is_dead_upstream_audit_purpose,
        already_handed_off,
        is_global_project: !pid.is_empty() && is_global_project(&pid),
    })?;
    Ok(EvaluatedDeadUpstreamCleanupGate {
        audit_task_id: audit_snap.task_id.clone(),
        action,
        project_id: pid,
        scope_ids: dead_purpose.map(|dp| dp.scope_ids.clone()).unwrap_or_default(),
    })
}

fn build_dead_upstream_cleanup_task(
    ctx: &DeadUpstreamCleanupHandoffContext<'_>,
    gate: EvaluatedDeadUpstreamCleanupGate,
) -> Result<AdmittedDeadUpstreamCleanupHandoff, String> {
    let tasks = ctx.tasks;
    let target_agent_key = match gate.action {
        DeadUpstreamCleanupHandoffAction::SkipNotEligible => {
            return Ok(AdmittedDeadUpstreamCleanupHandoff::Skip {
                reason: "not_eligible_dead_upstream_audit",
            });
        }
        DeadUpstreamCleanupHandoffAction::SkipAlreadyHandedOff => {
            return Ok(AdmittedDeadUpstreamCleanupHandoff::Skip {
                reason: "already_handed_off",
            });
        }
        DeadUpstreamCleanupHandoffAction::HandoffToGlobalCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
        DeadUpstreamCleanupHandoffAction::HandoffToProjectExplicit => {
            default_explicit_agent_for_project(&gate.project_id)
        }
    };

    let audit_snap = tasks
        .get(&gate.audit_task_id)
        .ok_or_else(|| format!("audit task disappeared: {}", gate.audit_task_id))?;
    let report = {
        let text = summarize_dead_upstream_task_text(audit_snap, true, 4_000);
        if text.is_empty() {
            "（审计任务未生成正文报告，请查看审计任务详情后决定清理）".to_string()
        } else {
            text
        }
    };
    let delivery_event_id = format_dead_upstream_cleanup_event_id(&gate.audit_task_id);
    let targets = gate.scope_ids.join(", ");
    let directive = ctx
        .cleanup_prompt_template
        .replace("{{audit_task_id}}", &gate.audit_task_id)
        .replace("{{target_ids}}", &targets)
        .replace("{{project_id}}", &gate.project_id)
        .replace("{{audit_report}}", &report);
    let title = format!(
        "[死上游清理执行] 按审计 {} 关闭已确认过时节点",
        gate.audit_task_id
    );

    Ok(AdmittedDeadUpstreamCleanupHandoff::DispatchCleanup(
        Box::new(DeadUpstreamCleanupPlan {
            project_id: gate.project_id.clone(),
            target_agent_key,
            title,
            directive,
            delivery_event_id,
            dispatch_purpose: DispatchPurpose {
                kind: DispatchPurposeKind::DeadUpstreamCleanup,
                source_task_id: Some(gate.audit_task_id.clone()),
                target_id: Some(gate.project_id),
                scope_ids: gate.scope_ids,
            },
            audit_task_id: gate.audit_task_id,
        }),
    ))
}

/// Authoritative S4 compile-time-typed Stage-2 dead-upstream cleanup handoff chip.
#[compile_chips(typed)]
pub fn s4_dead_upstream_cleanup_handoff<'a>(
) -> impl CompositeChip<DeadUpstreamCleanupHandoffContext<'a>, DeadUpstreamCleanupHandoffRequest, AdmittedDeadUpstreamCleanupHandoff, > {
    StaticChain::bind_chips(
        "S4DeadUpstreamCleanupHandoff",
        "dead_upstream_cleanup_handoff_request",
        "admitted_dead_upstream_cleanup_handoff",
        [
            Chip::new(
                "EvaluateDeadUpstreamCleanupGate",
                "dead_upstream_cleanup_handoff_request",
                "evaluated_dead_upstream_cleanup_gate",
                Effect::Pure,
                evaluate_dead_upstream_cleanup_gate,
            ),
            Chip::new(
                "BuildDeadUpstreamCleanupTask",
                "evaluated_dead_upstream_cleanup_gate",
                "admitted_dead_upstream_cleanup_handoff",
                Effect::Pure,
                build_dead_upstream_cleanup_task,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::SubagentRole;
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
        let create_insp = s4_task_create_admission().inspect();
        assert_eq!(
            create_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateInboundTrust",
                "NormalizeTaskIdentityAndLineage",
                "AdjudicateWaitGraphAdmission",
            ]
        );
        pipeline_runtime::graph_topology(&create_insp.graph).unwrap();
        assert_eq!(create_insp.graph.id, "S4TaskCreateAdmission");

        let wakeup_insp = s4_task_wakeup().inspect();
        assert_eq!(
            wakeup_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["L0IdempotencyGate", "PlanTaskWakeupRoute"]
        );
        pipeline_runtime::graph_topology(&wakeup_insp.graph).unwrap();
        assert_eq!(wakeup_insp.graph.id, "S4TaskWakeup");

        let mutate_insp = s4_task_mutation().inspect();
        assert_eq!(
            mutate_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ValidateTaskMutationTarget", "PlanRunningDeliveryOrPatch"]
        );
        pipeline_runtime::graph_topology(&mutate_insp.graph).unwrap();
        assert_eq!(mutate_insp.graph.id, "S4TaskMutation");

        let audit_insp = s4_dead_upstream_audit_dispatch().inspect();
        assert_eq!(
            audit_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ResolveDeadUpstreamAuditScope", "PlanDeadUpstreamAuditDispatch"]
        );
        pipeline_runtime::graph_topology(&audit_insp.graph).unwrap();
        assert_eq!(audit_insp.graph.id, "S4DeadUpstreamAuditDispatch");

        let handoff_insp = s4_dead_upstream_cleanup_handoff().inspect();
        assert_eq!(
            handoff_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["EvaluateDeadUpstreamCleanupGate", "BuildDeadUpstreamCleanupTask"]
        );
        pipeline_runtime::graph_topology(&handoff_insp.graph).unwrap();
        assert_eq!(handoff_insp.graph.id, "S4DeadUpstreamCleanupHandoff");
    }

    #[test]
    fn create_admission_chip_enforces_external_trust_normalization_and_wait_graph() {
        let tasks = HashMap::new();
        let err = s4_task_create_admission()
            .run(
                &tasks,
                TaskCreateAdmissionRequest {
                    input: Box::new(TaskCreateInput {
                        title: "External".into(),
                        directive: "bypass".into(),
                        project_id: Some("p1".into()),
                        agent_key: Some("p1:implicit".into()),
                        ..Default::default()
                    }),
                    trust: TaskCreateTrust::External,
                    auto_dispatch: false,
                    pending_cross_ticket: false,
                    fallback_task_id: "task-ext-1".into(),
                    reviewer_parent_snapshot: None,
                    bound_ticket: None,
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, KernelError::InboundRoleForbidden { .. }));

        // Bare `:implicit` expands using projectId, and Reviewer captures parent's delivery version.
        let mut parent = snap("parent-1", TaskStatus::Running, Some(TaskStage::Executing));
        parent.task_kind = Some(TaskKind::Coding);
        parent.delivery_version = 7;
        let mut tasks_with_parent = HashMap::new();
        tasks_with_parent.insert(parent.task_id.clone(), parent.clone());

        let admitted = s4_task_create_admission()
            .run(
                &tasks_with_parent,
                TaskCreateAdmissionRequest {
                    input: Box::new(TaskCreateInput {
                        title: "Review".into(),
                        directive: "review code".into(),
                        project_id: Some("p1".into()),
                        parent_task_id: Some("parent-1".into()),
                        agent_key: Some(":implicit".into()),
                        initial_owner: Some(":implicit".into()),
                        subagent_role: Some(SubagentRole::Reviewer),
                        task_kind: Some(TaskKind::Search),
                        ..Default::default()
                    }),
                    trust: TaskCreateTrust::Internal,
                    auto_dispatch: false,
                    pending_cross_ticket: false,
                    fallback_task_id: "task-rev-1".into(),
                    reviewer_parent_snapshot: Some(Box::new(parent)),
                    bound_ticket: None,
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(admitted.task.task_id(), "task-rev-1");
        assert_eq!(admitted.agent_key.as_deref(), Some("p1:implicit"));
        assert_eq!(admitted.initial_owner.as_deref(), Some("p1:implicit"));
        assert_eq!(admitted.reviewed_delivery_version, Some(7));
        assert_eq!(admitted.route, TaskCreateRoute::CreateNew);

        // Self-dependency wait-graph cycle is rejected cleanly.
        let cycle_err = s4_task_create_admission()
            .run(
                &tasks_with_parent,
                TaskCreateAdmissionRequest {
                    input: Box::new(TaskCreateInput {
                        task_id: Some("task-cycle".into()),
                        title: "Cycle".into(),
                        directive: "loop".into(),
                        depends_on: vec!["task-cycle".into()],
                        ..Default::default()
                    }),
                    trust: TaskCreateTrust::Internal,
                    auto_dispatch: false,
                    pending_cross_ticket: false,
                    fallback_task_id: "task-cycle".into(),
                    reviewer_parent_snapshot: None,
                    bound_ticket: None,
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(cycle_err.to_string().contains("等待图"), "{cycle_err}");
    }

    #[test]
    fn wakeup_chip_covers_all_four_routes() {
        let s_dup = snap("t-1", TaskStatus::Succeeded, None);
        let duplicate = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_dup),
                    is_active: false,
                    already_persisted_in_input: true,
                    delivery_event_id: Some("ev-1"),
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(duplicate.route, TaskWakeupRoute::SkipDuplicate);

        let s_closed = snap("t-1", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let closed = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_closed),
                    is_active: false,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(closed.route, TaskWakeupRoute::SkipDuplicate);

        let s_reopen = snap("t-1", TaskStatus::Succeeded, Some(TaskStage::Executing));
        let reopen = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_reopen),
                    is_active: false,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: Some("note"),
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(reopen.route, TaskWakeupRoute::ReopenAndEnqueue);

        let s_defer = snap("t-1", TaskStatus::Running, Some(TaskStage::Executing));
        let defer = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_defer),
                    is_active: true,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(defer.route, TaskWakeupRoute::DeferWhileActive);

        let s_direct = snap("t-1", TaskStatus::Waiting, Some(TaskStage::Executing));
        let direct = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_direct),
                    is_active: false,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(direct.route, TaskWakeupRoute::EnqueueDirectly);
    }

    #[test]
    fn mutation_chip_plans_steer_queue_and_rejects_terminal_revival() {
        let running = snap("t-run", TaskStatus::Running, Some(TaskStage::Executing));
        let steer = s4_task_mutation()
            .run(
                &TaskMutationContext {
                    target_snapshot: Some(&running),
                    target_task_id: "t-run",
                    caller_task_id: "t-caller",
                    caller_agent_key: "p1:explicit",
                    origin_anchor: Some("[原始需求锚点 · Origin Anchor]"),
                    existing_queued_followup_id: None,
                    delivery_mode: None,
                },
                TaskMutationRequest {
                    title: None,
                    progress_note: None,
                    directive: Some("pivot now"),
                    stage: None,
                },
            )
            .unwrap();
        assert_eq!(steer.mode, TaskMutationMode::SteerActive);
        assert!(steer.aligned_directive.unwrap().contains("原始需求锚点"));

        let queued = s4_task_mutation()
            .run(
                &TaskMutationContext {
                    target_snapshot: Some(&running),
                    target_task_id: "t-run",
                    caller_task_id: "t-caller",
                    caller_agent_key: "p1:explicit",
                    origin_anchor: None,
                    existing_queued_followup_id: Some("t-dup"),
                    delivery_mode: Some("queue"),
                },
                TaskMutationRequest {
                    title: None,
                    progress_note: None,
                    directive: Some("next task"),
                    stage: None,
                },
            )
            .unwrap();
        assert_eq!(queued.mode, TaskMutationMode::QueueFollowup);
        assert_eq!(queued.dedupe_followup_task_id.as_deref(), Some("t-dup"));
        assert_eq!(queued.followup_title.as_deref(), Some("后续排队：next task"));

        let closed = snap("t-closed", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let revive_err = s4_task_mutation()
            .run(
                &TaskMutationContext {
                    target_snapshot: Some(&closed),
                    target_task_id: "t-closed",
                    caller_task_id: "t-closed",
                    caller_agent_key: "p1:implicit",
                    origin_anchor: None,
                    existing_queued_followup_id: None,
                    delivery_mode: None,
                },
                TaskMutationRequest {
                    title: None,
                    progress_note: None,
                    directive: None,
                    stage: Some("executing"),
                },
            )
            .unwrap_err();
        assert!(revive_err.contains("已关闭任务不可再置为 stage=executing"), "{revive_err}");
    }

    #[test]
    fn close_turn_chip_wiring_and_conservation_decisions() {
        let insp = s4_task_close_turn().inspect();
        assert_eq!(insp.graph.id, "S4TaskCloseTurn");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ValidateCloseTurnOwnership",
                "AdjudicateCloseTurnConservation",
                "PlanCloseTurnSideEffects",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();

        let base_close_ctx = |target: TaskSnapshot| CloseTurnContext {
            target_task: Some(target),
            is_shared_main_session: true,
            target_belongs_to_holder_project: true,
            ..Default::default()
        };
        let base_close_body = |task_id: &'static str| ha_types::CloseTurnRequestBody {
            mode: CloseTurnMode::TaskClose,
            target_task_id: task_id,
            caller_task_id: task_id,
            holder: "p1:explicit",
            outcome: "succeeded",
            raw_summary: Some("Done cleanly"),
            user_reply: Some("### 结论摘要\nDone cleanly"),
            raw_delivery_outcome: None,
            checkpoint_title: None,
            should_rollback: false,
            explicit_verdict: None,
            raw_report_path: None,
            wait_since_board_seq: None,
            raw_wake_on_board: None,
        };

        // 1. Unauthorized actor yields exact KernelError::TaskCloseForbidden
        let mut foreign_task = snap("t-close-1", TaskStatus::Running, Some(TaskStage::Executing));
        foreign_task.creator_id = Some("p2:explicit".into());
        foreign_task.agent_key = Some("p2:implicit".into());
        let forbidden = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    target_belongs_to_holder_project: false,
                    ..base_close_ctx(foreign_task)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    holder: "p1:implicit",
                    ..base_close_body("t-close-1")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(forbidden, KernelError::TaskCloseForbidden { .. }));

        // 2. Explicit user-facing close without userReply falls back cleanly to summary
        let mut own_top = snap("t-top", TaskStatus::Running, Some(TaskStage::Executing));
        own_top.creator_id = Some("user".into());
        own_top.agent_key = Some("p1:explicit".into());
        let summary_close = s4_task_close_turn()
            .run(
                &base_close_ctx(own_top.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    user_reply: None,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(summary_close.effective_user_delivery, "Done cleanly");

        // 2b. Passing userReply on a delegated child / non-user-facing task is rejected cleanly
        let mut child_task = snap("t-child", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        child_task.creator_id = Some("p1:explicit".into());
        child_task.agent_key = Some("p1:implicit".into());
        let child_with_reply_err = s4_task_close_turn()
            .run(
                &base_close_ctx(child_task.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    caller_task_id: "t-top",
                    ..base_close_body("t-child")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            child_with_reply_err.to_string().contains("HA-ERR-INPUT-002"),
            "child task.close with userReply must fail explicitly: {child_with_reply_err}"
        );
        let child_without_reply = s4_task_close_turn()
            .run(
                &base_close_ctx(child_task),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    caller_task_id: "t-top",
                    user_reply: None,
                    ..base_close_body("t-child")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(child_without_reply.effect, ha_types::CloseTurnEffectKind::Close);

        // 3. Live children block task.close(succeeded)
        let live_child_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    live_child_ids: vec!["child-1".into()],
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(base_close_body("t-top")),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            live_child_err.to_string().contains("HA-ERR-FSM-001"),
            "{live_child_err}"
        );

        // 4. Unsettled inbound ticket blocks shared main session close
        let ticket_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    unsettled_inbound_ticket_id: Some("tkt-9".into()),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(base_close_body("t-top")),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            ticket_err.to_string().contains("HA-ERR-GATE-004"),
            "{ticket_err}"
        );

        // 5. Engineering delivery acceptance via adjudicate_engineering_delivery_acceptance
        own_top.task_kind = Some(TaskKind::Coding);
        own_top.delivery_version = 2;
        let receipt = ha_types::ReviewReceipt {
            receipt_id: "rcpt-ok".into(),
            review_ticket_id: None,
            reviewer_task_id: "rev-1".into(),
            reviewed_task_id: Some("t-top".into()),
            reviewed_delivery_version: Some(2),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "ok".into(),
            summary: "verified".into(),
            report_path: Some("/tmp/review.md".into()),
            issued_at: "2026-12-15T00:00:00Z".into(),
        };
        let admitted_close = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    delivery_facts: Some(ha_types::CloseTurnDeliveryFacts {
                        requires_engineering_review: true,
                        review_tier: ha_types::ReviewTier::L1ConsolidatedRoot,
                        ticket_kind: None,
                        has_code_or_file_changes: true,
                        has_live_children_or_delegations: false,
                        latest_receipt: Some(receipt),
                        latest_receipt_report_fact: ha_types::CloseTurnReportFileFact::Valid {
                            path: "/tmp/review.md".into(),
                            bytes: 512,
                        },
                        delegated_children: ha_types::CloseTurnDelegatedChildrenFact::NotApplicable,
                    }),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    raw_delivery_outcome: Some("verified_delivered"),
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(admitted_close.effect, ha_types::CloseTurnEffectKind::Close);
        assert_eq!(
            admitted_close.verified_review_receipt_id.as_deref(),
            Some("rcpt-ok")
        );

        // 6. TurnEnd: CasConflict preserved, shared session yields Idle, Worker -> Reviewer handoff
        let mut stale_expected = own_top.clone();
        stale_expected.owner_epoch = 99;
        let cas_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(stale_expected),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(cas_err, KernelError::CasConflict { .. }));

        // Top-level user task with no inflight delegations yields cleanly to Idle standby
        let standby_turn = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(own_top.clone()),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(standby_turn.effect, ha_types::CloseTurnEffectKind::Idle);

        // Top-level user task with inflight delegations enters Wait
        let wait_turn = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(own_top.clone()),
                    has_inflight_delegations: true,
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(wait_turn.effect, ha_types::CloseTurnEffectKind::Wait);
        assert!(wait_turn.check_board_lost_wakeup);

        // Shared main session with non-user agent creator yields Idle
        let mut shared_idle_snap = own_top;
        shared_idle_snap.creator_id = Some("p2:explicit".into());
        let idle_turn = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(shared_idle_snap.clone()),
                    ..base_close_ctx(shared_idle_snap)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    raw_wake_on_board: Some("mentions_only"),
                    wait_since_board_seq: Some(12),
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(idle_turn.effect, ha_types::CloseTurnEffectKind::Idle);
        assert!(idle_turn.retain_from_queue);
        assert!(idle_turn.check_board_lost_wakeup);
        assert_eq!(idle_turn.wake_on_board.as_deref(), Some("mentions"));
        assert!(idle_turn.emit_user_chat);

        let mut worker = snap("wrk-1", TaskStatus::Running, Some(TaskStage::Executing));
        worker.parent_task_id = Some("lead-1".into());
        worker.creator_id = Some("p1:implicit".into());
        worker.agent_key = Some("p1:implicit".into());
        worker.subagent_role = Some(SubagentRole::Worker);
        let worker_return = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    is_shared_main_session: false,
                    ..base_close_ctx(worker)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    raw_delivery_outcome: Some("executed_pending_review"),
                    ..base_close_body("wrk-1")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(worker_return.effect, ha_types::CloseTurnEffectKind::Return);
        assert_eq!(
            worker_return.hybrid_handoff,
            ha_types::CloseTurnHybridHandoffAction::WakeLeader {
                target_task_id: Some("lead-1".into()),
                rejection_breaker_tripped: false,
            }
        );

        // 7. TurnEnd: 2 rejections do NOT trip the 10-round breaker; MAX_REVIEW_REJECT_ROUNDS (10)
        //    escalates outcome to failed
        let mk_rej = |idx: usize| ha_types::ReviewReceipt {
            receipt_id: format!("r{idx}"),
            review_ticket_id: None,
            reviewer_task_id: format!("rev-{idx}"),
            reviewed_task_id: Some("imp-1".into()),
            reviewed_delivery_version: Some(1),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "rejected".into(),
            summary: format!("bad {idx}"),
            report_path: Some(format!("/tmp/r{idx}.md")),
            issued_at: "2026-12-15T00:00:00Z".into(),
        };
        let mut two_rej_task = snap("imp-1", TaskStatus::Running, Some(TaskStage::Executing));
        two_rej_task.creator_id = Some("p1:explicit".into());
        two_rej_task.agent_key = Some("p1:implicit".into());
        two_rej_task.task_kind = Some(TaskKind::Coding);
        two_rej_task.delivery_version = 1;
        two_rej_task.review_receipts = vec![mk_rej(1), mk_rej(2)];
        let under_limit = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    is_shared_main_session: false,
                    requires_engineering_review: true,
                    has_valid_review_escalation_recipient: true,
                    ..base_close_ctx(two_rej_task.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    ..base_close_body("imp-1")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(under_limit.outcome, "succeeded");
        assert!(!under_limit.review_breaker_escalated);

        let mut breaker_task = two_rej_task;
        for idx in 3..=ha_types::MAX_REVIEW_REJECT_ROUNDS {
            breaker_task.review_receipts.push(mk_rej(idx));
        }
        let breaker_escalated = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    is_shared_main_session: false,
                    requires_engineering_review: true,
                    has_valid_review_escalation_recipient: true,
                    ..base_close_ctx(breaker_task)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    ..base_close_body("imp-1")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(breaker_escalated.outcome, "failed");
        assert!(breaker_escalated.review_breaker_escalated);
        assert!(breaker_escalated.summary.contains("熔断"));

        // 8. Reviewer TurnEnd allows sleep (`Wait`) when inflight managed exec/delegation exists,
        //    and still enforces mandatory `verdict` + `reportPath` when no inflight work remains.
        let mut rev = snap("rev-managed-1", TaskStatus::Running, Some(TaskStage::Executing));
        rev.project_id = Some("p1".into());
        rev.parent_task_id = Some("parent-1".into());
        rev.creator_id = Some("p1:implicit".into());
        rev.agent_key = Some("p1:implicit".into());
        rev.current_owner = Some("p1:implicit".into());
        rev.subagent_role = Some(SubagentRole::Reviewer);

        let sleep_admitted = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    has_inflight_delegations: true,
                    is_shared_main_session: false,
                    ..base_close_ctx(rev.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    raw_summary: Some("已发起托管测试，休眠等待结果投递"),
                    ..base_close_body("rev-managed-1")
                }),
            )
            .expect("chip ok")
            .expect("reviewer sleeping on inflight managed command must succeed");
        assert_eq!(sleep_admitted.effect, ha_types::CloseTurnEffectKind::Wait);
        assert_eq!(sleep_admitted.turn_end_task_status, Some(TaskStatus::Waiting));

        let err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    has_inflight_delegations: false,
                    is_shared_main_session: false,
                    ..base_close_ctx(rev)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    raw_summary: Some("结束"),
                    ..base_close_body("rev-managed-1")
                }),
            )
            .expect("chip ok")
            .expect_err("reviewer finishing without inflight work must provide verdict");
        assert!(err.to_string().contains("verdict"));
    }

    #[test]
    fn s4_dead_upstream_audit_dispatch_and_cleanup_handoff_chips_work_without_directive_markers() {
        let mut up = snap("task-up-1", TaskStatus::Stopped, Some(TaskStage::Closed));
        up.project_id = Some("p1".into());
        up.agent_key = Some("p1:implicit".into());
        let mut down = snap("task-down-1", TaskStatus::Waiting, Some(TaskStage::Executing));
        down.project_id = Some("p1".into());
        down.agent_key = Some("p1:implicit".into());
        down.depends_on = vec!["task-up-1".into()];

        let mut tasks = HashMap::from([
            (up.task_id.clone(), up),
            (down.task_id.clone(), down),
        ]);

        let active_ids = HashSet::new();
        let dispatch_ctx = DeadUpstreamAuditDispatchContext {
            tasks: &tasks,
            active_ids: &active_ids,
            audit_prompt_template: ha_config::DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE,
        };
        assert!(std::mem::size_of::<ResolvedDeadUpstreamAuditScope>() <= 128);
        assert!(std::mem::size_of::<EvaluatedDeadUpstreamCleanupGate>() <= 128);

        // 1. Fresh dispatch spawns a typed DeadUpstreamAudit targeting p1:auditor
        let plan = s4_dead_upstream_audit_dispatch()
            .run(
                &dispatch_ctx,
                DeadUpstreamAuditDispatchRequest {
                    project_id: "p1".into(),
                    requested_task_ids: Vec::new(),
                    focus: Some("重点排查重复节点".into()),
                },
            )
            .expect("chip run ok");
        let (spawn_dir, spawn_dp) = match plan {
            AdmittedDeadUpstreamAuditDispatch::SpawnAudit(plan) => {
                assert_eq!(plan.auditor_key, "p1:auditor");
                assert_eq!(plan.audited_task_ids, vec!["task-down-1".to_string()]);
                assert_eq!(plan.dead_upstream_ids, vec!["task-up-1".to_string()]);
                assert_eq!(plan.dispatch_purpose.kind, DispatchPurposeKind::DeadUpstreamAudit);
                assert_eq!(plan.dispatch_purpose.target_id.as_deref(), Some("p1"));
                assert_eq!(plan.dispatch_purpose.scope_ids, vec!["task-down-1".to_string()]);
                assert!(plan.directive.contains("重点排查重复节点"));
                assert!(!plan.directive.contains("dead-upstream-audit:"));
                (plan.directive, plan.dispatch_purpose)
            }
            other => panic!("expected SpawnAudit, got {other:?}"),
        };

        // 2. Inserting live audit triggers typed ReuseExisting on second call
        let mut audit = snap("audit-chip-1", TaskStatus::Queued, Some(TaskStage::Dispatching));
        audit.project_id = Some("p1".into());
        audit.agent_key = Some("p1:auditor".into());
        audit.subagent_role = Some(SubagentRole::Auditor);
        audit.task_category = TaskCategory::DeepAudit;
        audit.directive = spawn_dir;
        audit.dispatch_purpose = Some(spawn_dp);
        tasks.insert(audit.task_id.clone(), audit.clone());

        let dispatch_ctx2 = DeadUpstreamAuditDispatchContext {
            tasks: &tasks,
            active_ids: &active_ids,
            audit_prompt_template: ha_config::DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE,
        };
        let reused = s4_dead_upstream_audit_dispatch()
            .run(
                &dispatch_ctx2,
                DeadUpstreamAuditDispatchRequest {
                    project_id: "p1".into(),
                    requested_task_ids: Vec::new(),
                    focus: None,
                },
            )
            .expect("chip run ok");
        match reused {
            AdmittedDeadUpstreamAuditDispatch::ReuseExisting(plan) => {
                assert_eq!(plan.existing_task_id, "audit-chip-1");
                assert_eq!(plan.projection.phase, "audit_queued");
                assert_eq!(plan.projection.step1_cls, "is-active");
            }
            other => panic!("expected ReuseExisting, got {other:?}"),
        }

        // 3. Stage-2 cleanup handoff skips queued/failed audits, dispatches once on Succeeded
        let handoff_ctx1 = DeadUpstreamCleanupHandoffContext {
            tasks: &tasks,
            cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
        };
        let skip_queued = s4_dead_upstream_cleanup_handoff()
            .run(
                &handoff_ctx1,
                DeadUpstreamCleanupHandoffRequest {
                    audit_task_id: "audit-chip-1".into(),
                },
            )
            .expect("handoff chip ok");
        assert!(matches!(skip_queued, AdmittedDeadUpstreamCleanupHandoff::Skip { .. }));

        audit.status = TaskStatus::Succeeded;
        audit.stage = Some(TaskStage::Closed);
        audit.output = "| task-up-1 | 可关闭清理 | 已失效 |".into();
        tasks.insert("audit-chip-1".into(), audit);

        let handoff_ctx2 = DeadUpstreamCleanupHandoffContext {
            tasks: &tasks,
            cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
        };
        let handoff = s4_dead_upstream_cleanup_handoff()
            .run(
                &handoff_ctx2,
                DeadUpstreamCleanupHandoffRequest {
                    audit_task_id: "audit-chip-1".into(),
                },
            )
            .expect("handoff chip ok");
        let cleanup_dp = match handoff {
            AdmittedDeadUpstreamCleanupHandoff::DispatchCleanup(plan) => {
                assert_eq!(plan.target_agent_key, "p1:explicit");
                assert_eq!(plan.delivery_event_id, "dead-upstream-cleanup:audit-chip-1");
                assert_eq!(plan.dispatch_purpose.kind, DispatchPurposeKind::DeadUpstreamCleanup);
                assert_eq!(plan.dispatch_purpose.source_task_id.as_deref(), Some("audit-chip-1"));
                assert!(plan.directive.contains("可关闭清理"));
                plan.dispatch_purpose
            }
            other => panic!("expected DispatchCleanup, got {other:?}"),
        };

        // 4. Existing Stage-2 cleanup task triggers idempotent Skip via DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE
        let mut cleanup = snap("task-cln-1", TaskStatus::Queued, Some(TaskStage::Dispatching));
        cleanup.project_id = Some("p1".into());
        cleanup.agent_key = Some("p1:explicit".into());
        cleanup.dispatch_purpose = Some(cleanup_dp);
        tasks.insert(cleanup.task_id.clone(), cleanup);

        let handoff_ctx3 = DeadUpstreamCleanupHandoffContext {
            tasks: &tasks,
            cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
        };
        let skip_dup = s4_dead_upstream_cleanup_handoff()
            .run(
                &handoff_ctx3,
                DeadUpstreamCleanupHandoffRequest {
                    audit_task_id: "audit-chip-1".into(),
                },
            )
            .expect("handoff chip ok");
        assert!(matches!(
            skip_dup,
            AdmittedDeadUpstreamCleanupHandoff::Skip { reason: "already_handed_off" }
        ));
    }
}

pub use super::s4_swarm_spawn::*;

// ---------------------------------------------------------------------------
// Managed execution spawn failure + child exit code planning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedSpawnFailureAction {
    SurfaceError,
    RegisterFailedBackgroundJob,
}

/// Remote managed spawn failure degrades into a failed background job only when the
/// requested wait mode already detached immediately; all other modes surface the error.
pub fn plan_managed_spawn_failure(
    wait_mode: crate::fsm::managed_exec_fsm_op::ExecWaitMode,
) -> ManagedSpawnFailureAction {
    match wait_mode {
        crate::fsm::managed_exec_fsm_op::ExecWaitMode::ImmediateAsyncDetach => {
            ManagedSpawnFailureAction::RegisterFailedBackgroundJob
        }
        _ => ManagedSpawnFailureAction::SurfaceError,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedChildExitPlan {
    pub status: ha_types::ManagedExecStatus,
    pub exit_code: Option<i32>,
    pub failed: bool,
}

/// Maps a child process exit success flag and optional exit code into managed exec status.
pub fn plan_managed_child_exit(
    success: bool,
    exit_code: Option<i32>,
) -> ManagedChildExitPlan {
    if success {
        ManagedChildExitPlan {
            status: ha_types::ManagedExecStatus::Succeeded,
            exit_code,
            failed: false,
        }
    } else {
        ManagedChildExitPlan {
            status: ha_types::ManagedExecStatus::Failed,
            exit_code: Some(exit_code.unwrap_or(-1)),
            failed: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedPhase1Plan {
    ExitedSync,
    GraceElapsedDetach,
    TurnAborted,
    TimedOut,
    WaitError,
}

/// Maps phase-1 wait outcome to the managed execution state-machine disposition.
pub fn plan_managed_phase1_outcome(exited: bool, grace_elapsed: bool, aborted: bool) -> ManagedPhase1Plan {
    if aborted {
        ManagedPhase1Plan::TurnAborted
    } else if exited {
        ManagedPhase1Plan::ExitedSync
    } else if grace_elapsed {
        ManagedPhase1Plan::GraceElapsedDetach
    } else {
        ManagedPhase1Plan::TimedOut
    }
}

/// S4TimerWakeSettlementChip: pure timer-fire admission decision.
pub fn timer_wake_settlement_action(
    timer_present: bool,
    target_inactive_or_delivered: bool,
    agent_paused: bool,
    agent_busy: bool,
    idle_debounce_satisfied: bool,
) -> Result<crate::fsm::TimerFireAdmissionAction, String> {
    crate::fsm::evaluate_timer_fire_admission(crate::fsm::TimerFireAdmissionFacts {
        timer_present,
        target_inactive_or_delivered,
        agent_paused,
        agent_busy,
        idle_debounce_satisfied,
    })
}

/// S4DependencyDependentsSelectorChip: pure dependent candidate filter (queue readiness checked by caller).
pub fn dependency_dependent_candidate(
    archived: bool,
    status: ha_types::TaskStatus,
    paused: bool,
    depends_on_task_id: bool,
    active: bool,
    queued: bool,
) -> bool {
    !archived
        && matches!(status, ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created)
        && !paused
        && depends_on_task_id
        && !active
        && !queued
}
