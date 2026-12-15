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
    evaluate_hybrid_board_handoff, HybridBoardHandoffAction, HybridBoardHandoffFacts,
    HybridHandoffActorRole, HybridReviewVerdict, PeerBindingCardinality,
};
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
    default_explicit_agent_for_project, is_design_agent_key, parse_canonical_agent_key,
    project_id_from_agent_key, AdjudicatedCloseTurnConservation, AdmittedCloseTurn,
    AdmittedTaskCreate, AdmittedTaskMutation, AdmittedTaskWakeup, AgentKeyParseReason,
    CloseTurnDelegatedChildrenFact, CloseTurnEffectKind, CloseTurnHybridHandoffAction,
    CloseTurnMode, CloseTurnReportFileFact, CloseTurnRequest, ConsoleAgentRole, DeliveryOutcome,
    KernelError, ProjectScopeId, ReviewAcceptanceFailureKind, SubagentRole, TaskAuthorityRole,
    TaskCategory, TaskCreateRoute, TaskCreateTrust, TaskExecutionRef, TaskKind, TaskMutationMode,
    TaskSnapshot, TaskStage, TaskStatus, TaskWakeupRoute, TicketStatus,
    ValidatedCloseTurnOwnership, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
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
    pub pending_cross_ticket: bool,
    pub fallback_task_id: String,
    pub reviewer_parent_snapshot: Option<TaskSnapshot>,
    pub bound_ticket: Option<BoundTicketFacts>,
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
        input: req.input,
        auto_dispatch: req.auto_dispatch,
        pending_cross_ticket: req.pending_cross_ticket,
        fallback_task_id: req.fallback_task_id,
        reviewer_parent_snapshot: req.reviewer_parent_snapshot,
        bound_ticket: req.bound_ticket,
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
pub fn s4_task_create_admission() -> impl CompositeChip<
    HashMap<String, TaskSnapshot>,
    TaskCreateAdmissionRequest,
    Result<AdmittedTaskCreate, KernelError>,
> {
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

/// Step 1 of `s4_task_wakeup`: validates input source policy and detects duplicate delivery events.
fn check_wakeup_idempotency(_: &(), req: TaskWakeupRequest) -> Result<WakeupIdempotencyChecked, String> {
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

/// Step 2 of `s4_task_wakeup`: evaluates Task FSM eligibility and chooses wakeup route.
fn plan_task_wakeup_route(
    _: &(),
    checked: WakeupIdempotencyChecked,
) -> Result<AdmittedTaskWakeup, String> {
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

/// Compile-time wired S4 Task wakeup routing chip (`S4TaskWakeup`).
#[compile_chips(typed)]
pub fn s4_task_wakeup() -> impl CompositeChip<(), TaskWakeupRequest, AdmittedTaskWakeup> {
    StaticChain::bind_chips(
        "S4TaskWakeup",
        "task_wakeup_request",
        "admitted_task_wakeup",
        [
            Chip::new(
                "CheckWakeupIdempotency",
                "task_wakeup_request",
                "wakeup_idempotency_checked",
                Effect::Pure,
                check_wakeup_idempotency,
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

/// Step 1 of `s4_task_mutation`: validates target task existence and aligns directive with origin anchor.
fn validate_task_mutation_target(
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

/// Step 2 of `s4_task_mutation`: plans running cross-task `queue`/`steer` delivery vs in-place
/// patch and validates stage updates via `evaluate_task_stage_update`.
fn plan_running_delivery_or_patch(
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

/// Compile-time wired S4 Task mutation planning chip (`S4TaskMutation`).
#[compile_chips(typed)]
pub fn s4_task_mutation() -> impl CompositeChip<(), TaskMutationRequest, AdmittedTaskMutation> {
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
fn validate_close_turn_ownership(
    _: &(),
    req: CloseTurnRequest,
) -> Result<Result<ValidatedCloseTurnOwnership, KernelError>, String> {
    Ok((|| -> Result<ValidatedCloseTurnOwnership, KernelError> {
        let target = match req.target_task {
            Some(t) => t,
            None => {
                return Err(match req.mode {
                    CloseTurnMode::TaskClose => KernelError::Invalid(format_agent_error(
                        AgentErrorCode::ResourceNotFound,
                        &format!("unknown task: {}", req.target_task_id),
                    )),
                    CloseTurnMode::AdmitClose | CloseTurnMode::TurnEnd => {
                        KernelError::UnknownTask(req.target_task_id.clone())
                    }
                });
            }
        };

        let closing_self = target.task_id == req.caller_task_id;
        if req.mode == CloseTurnMode::TurnEnd {
            let allow_review_handoff_resume = req.has_committed_review_handoff
                && closing_self
                && target.subagent_role == Some(SubagentRole::Reviewer);
            if let Some(ref expected) = req.expected_turn_snapshot {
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
                if !TASK_OUTCOME_CLASSIFICATION_TABLE
                    .iter()
                    .any(|row| row.outcome == outcome)
                {
                    return Err(KernelError::Invalid(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("非法 task.close outcome: {outcome}"),
                    )));
                }
                let summary = req
                    .raw_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。",
                        ))
                    })?;

                let holder_policy = lookup_role_policy_for_key(&req.holder, None, false);
                let has_manager_authority = match holder_policy.close_authority_scope {
                    TaskCloseAuthorityScope::GlobalAdmin => true,
                    TaskCloseAuthorityScope::ProjectAdmin => {
                        !project_id_from_agent_key(&req.holder).is_empty()
                            && req.target_belongs_to_holder_project
                    }
                    TaskCloseAuthorityScope::SelfOrCreatorOnly => false,
                };
                let close_roles = if has_manager_authority {
                    vec![TaskAuthorityRole::Admin]
                } else {
                    Vec::new()
                };
                if !can_actor_close_task(&target, &req.holder, &close_roles) {
                    return Err(KernelError::TaskCloseForbidden {
                        task_id: target.task_id.clone(),
                        caller_id: req.holder.clone(),
                    });
                }

                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome.as_deref())?;
                let effective_delivery_outcome = if outcome == "succeeded" {
                    parsed_delivery_outcome.or(target.delivery_outcome)
                } else {
                    Some(DeliveryOutcome::Rejected)
                };

                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder,
                    target_task: target,
                    outcome,
                    summary: summary.clone(),
                    user_summary: summary,
                    user_reply: req
                        .user_reply
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    parsed_delivery_outcome,
                    effective_delivery_outcome,
                    checkpoint_title: req.checkpoint_title,
                    should_rollback: false,
                    explicit_verdict: None,
                    verified_review_report_path: None,
                    reviewed_delivery_version: None,
                    wait_since_board_seq: None,
                    wake_on_board: None,
                    is_shared_main_session: req.is_shared_main_session,
                    close_roles,
                    unsettled_inbound_ticket_id: req.unsettled_inbound_ticket_id,
                    live_child_ids: req.live_child_ids,
                    live_outgoing_ticket_ids: req.live_outgoing_ticket_ids,
                    has_inflight_delegations: req.has_inflight_delegations,
                    requires_engineering_review: req.requires_engineering_review,
                    has_valid_review_escalation_recipient: req
                        .has_valid_review_escalation_recipient,
                    delivery_facts: req.delivery_facts,
                    delivery_facts_error: req.delivery_facts_error,
                    peer_reviewer_matches: req.peer_reviewer_matches,
                    peer_worker_matches: req.peer_worker_matches,
                    parent_prior_valid_rejection_count: req.parent_prior_valid_rejection_count,
                })
            }
            CloseTurnMode::AdmitClose => {
                let summary = req
                    .raw_summary
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                let parsed_delivery_outcome =
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome.as_deref())?;
                let effective_delivery_outcome = parsed_delivery_outcome.or(target.delivery_outcome);
                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder,
                    target_task: target,
                    outcome,
                    summary: summary.clone(),
                    user_summary: summary,
                    user_reply: req.user_reply,
                    parsed_delivery_outcome,
                    effective_delivery_outcome,
                    checkpoint_title: req.checkpoint_title,
                    should_rollback: false,
                    explicit_verdict: None,
                    verified_review_report_path: None,
                    reviewed_delivery_version: None,
                    wait_since_board_seq: None,
                    wake_on_board: None,
                    is_shared_main_session: req.is_shared_main_session,
                    close_roles: Vec::new(),
                    unsettled_inbound_ticket_id: req.unsettled_inbound_ticket_id,
                    live_child_ids: req.live_child_ids,
                    live_outgoing_ticket_ids: req.live_outgoing_ticket_ids,
                    has_inflight_delegations: req.has_inflight_delegations,
                    requires_engineering_review: req.requires_engineering_review,
                    has_valid_review_escalation_recipient: req
                        .has_valid_review_escalation_recipient,
                    delivery_facts: req.delivery_facts,
                    delivery_facts_error: req.delivery_facts_error,
                    peer_reviewer_matches: req.peer_reviewer_matches,
                    peer_worker_matches: req.peer_worker_matches,
                    parent_prior_valid_rejection_count: req.parent_prior_valid_rejection_count,
                })
            }
            CloseTurnMode::TurnEnd => {
                let explicit_verdict = req
                    .explicit_verdict
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                let is_reviewer_turn = target.subagent_role == Some(SubagentRole::Reviewer);
                let requires_review_report = target
                    .dispatch_purpose
                    .as_ref()
                    .map(|dp| lookup_dispatch_purpose_policy(dp.kind).requires_review_report)
                    .unwrap_or(true);
                let mut verified_review_report_path: Option<String> = None;
                let mut reviewed_delivery_version: Option<u64> = None;

                if is_reviewer_turn && requires_review_report && outcome == "succeeded" {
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
                    let report_event = req.report_event.as_ref().ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            "独立 Review 契约拒绝：严禁内联文本或引用无关文档代替审查报告！请先调用 review.write_report(content=\"...\") 生成独立 .md 审查报告文件，再在 turn.end 中传入 reportPath。",
                        ))
                    })?;
                    let rp = report_event.report_path.as_deref().ok_or_else(|| {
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
                    let passed = req.raw_report_path.as_deref().ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            "独立 Review 契约拒绝：Reviewer 调用 turn.end 必须传入 review.write_report 返回的 reportPath。",
                        ))
                    })?;
                    if passed.trim() != rp.trim() {
                        return Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::ErpReviewReceiptMissing,
                            &format!(
                                "独立 Review 契约拒绝：turn.end 传入的 reportPath（`{passed}`）与 review.write_report 实际生成的独立报告路径（`{rp}`）不一致。"
                            ),
                        )));
                    }
                    let verified = match req.probed_report_file {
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

                let summary = req
                    .raw_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .ok_or_else(|| {
                        KernelError::Invalid(format_agent_error(
                            AgentErrorCode::MissingRequiredSummary,
                            "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。",
                        ))
                    })?;
                let user_summary = req
                    .user_reply
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&summary)
                    .to_string();
                let wake_on_board = match req
                    .raw_wake_on_board
                    .as_deref()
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
                    parse_close_turn_delivery_outcome(req.raw_delivery_outcome.as_deref())?;
                let effective_delivery_outcome = parsed_delivery_outcome.or(target.delivery_outcome);

                Ok(ValidatedCloseTurnOwnership {
                    mode: req.mode,
                    task,
                    closing_self,
                    holder: req.holder,
                    target_task: target,
                    outcome,
                    summary,
                    user_summary,
                    user_reply: req.user_reply,
                    parsed_delivery_outcome,
                    effective_delivery_outcome,
                    checkpoint_title: req.checkpoint_title,
                    should_rollback: req.should_rollback,
                    explicit_verdict,
                    verified_review_report_path,
                    reviewed_delivery_version,
                    wait_since_board_seq: req.wait_since_board_seq,
                    wake_on_board,
                    is_shared_main_session: req.is_shared_main_session,
                    close_roles: Vec::new(),
                    unsettled_inbound_ticket_id: req.unsettled_inbound_ticket_id,
                    live_child_ids: req.live_child_ids,
                    live_outgoing_ticket_ids: req.live_outgoing_ticket_ids,
                    has_inflight_delegations: req.has_inflight_delegations,
                    requires_engineering_review: req.requires_engineering_review,
                    has_valid_review_escalation_recipient: req
                        .has_valid_review_escalation_recipient,
                    delivery_facts: req.delivery_facts,
                    delivery_facts_error: req.delivery_facts_error,
                    peer_reviewer_matches: req.peer_reviewer_matches,
                    peer_worker_matches: req.peer_worker_matches,
                    parent_prior_valid_rejection_count: req.parent_prior_valid_rejection_count,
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
    _: &(),
    validated_res: Result<ValidatedCloseTurnOwnership, KernelError>,
) -> Result<Result<AdjudicatedCloseTurnConservation, KernelError>, String> {
    let v = match validated_res {
        Ok(v) => v,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdjudicatedCloseTurnConservation, KernelError> {
        let target = &v.target_task;
        match v.mode {
            CloseTurnMode::TaskClose => {
                let is_internal_ticket_task = target.is_internal_ticket_task();
                let has_parent = target
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                let holder_role = ConsoleAgentRole::from_agent_key(&v.holder);
                let chat_source = classify_task_conclusion_chat_source(
                    holder_role,
                    target.subagent_role.is_some(),
                    has_parent,
                    is_internal_ticket_task,
                );
                let is_user_facing_top_level = v.closing_self
                    && !target.is_design_member()
                    && !target.is_memory_background()
                    && !target.is_system_diagnostic()
                    && chat_source == SessionChatSource::ExplicitUserFacingConclusion;
                if evaluate_user_facing_task_close_delivery(UserFacingTaskCloseDeliveryFacts {
                    is_user_facing_top_level,
                    outcome_is_succeeded: v.outcome == "succeeded",
                    has_user_reply: v.user_reply.is_some(),
                }) == UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply
                {
                    return Err(KernelError::Invalid(format_agent_error(
                        AgentErrorCode::MissingRequiredSummary,
                        "显式 Agent / CEO 正式结案（task.close succeeded）必须提供完整 userReply：按固定结案格式向用户交代【结论摘要】【执行来龙去脉（含委派/协作情况）】【核心结果与证据】【遗留问题与下一步】，严禁仅传简短 summary 静默结束。",
                    )));
                }
                let verified_review_receipt_id = evaluate_close_conservation(
                    target,
                    v.closing_self && v.is_shared_main_session,
                    &v.outcome,
                    v.effective_delivery_outcome,
                    v.unsettled_inbound_ticket_id.as_deref(),
                    &v.live_child_ids,
                    &v.live_outgoing_ticket_ids,
                    v.delivery_facts,
                    v.delivery_facts_error.as_deref(),
                )?;
                Ok(AdjudicatedCloseTurnConservation {
                    mode: v.mode,
                    task: v.task,
                    closing_self: v.closing_self,
                    holder: v.holder,
                    target_task: v.target_task,
                    effect: CloseTurnEffectKind::Close,
                    outcome: v.outcome,
                    summary: v.summary,
                    user_summary: v.user_summary,
                    user_reply: v.user_reply,
                    parsed_delivery_outcome: v.parsed_delivery_outcome,
                    effective_delivery_outcome: v.effective_delivery_outcome,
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
                    peer_reviewer_matches: v.peer_reviewer_matches,
                    peer_worker_matches: v.peer_worker_matches,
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
                    &v.live_child_ids,
                    &v.live_outgoing_ticket_ids,
                    v.delivery_facts,
                    v.delivery_facts_error.as_deref(),
                )?;
                Ok(AdjudicatedCloseTurnConservation {
                    mode: v.mode,
                    task: v.task,
                    closing_self: v.closing_self,
                    holder: v.holder,
                    target_task: v.target_task,
                    effect: CloseTurnEffectKind::Close,
                    outcome: v.outcome,
                    summary: v.summary,
                    user_summary: v.user_summary,
                    user_reply: v.user_reply,
                    parsed_delivery_outcome: v.parsed_delivery_outcome,
                    effective_delivery_outcome: v.effective_delivery_outcome,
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
                    peer_reviewer_matches: v.peer_reviewer_matches,
                    peer_worker_matches: v.peer_worker_matches,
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
                        &v.live_child_ids,
                        &v.live_outgoing_ticket_ids,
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
                    target_task: v.target_task,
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
                    peer_reviewer_matches: v.peer_reviewer_matches,
                    peer_worker_matches: v.peer_worker_matches,
                    parent_prior_valid_rejection_count: v.parent_prior_valid_rejection_count,
                })
            }
        }
    })())
}

/// Step 3 of `s4_task_close_turn`: plans delegation returns, hybrid Swarm-Board peer handoffs,
/// project auto-naming, queue retention, and user chat notification side effects.
fn plan_close_turn_side_effects(
    _: &(),
    adj_res: Result<AdjudicatedCloseTurnConservation, KernelError>,
) -> Result<Result<AdmittedCloseTurn, KernelError>, String> {
    let a = match adj_res {
        Ok(a) => a,
        Err(err) => return Ok(Err(err)),
    };
    Ok((|| -> Result<AdmittedCloseTurn, KernelError> {
        let target = &a.target_task;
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
                            peer_reviewer_cardinality: PeerBindingCardinality::from_count(
                                a.peer_reviewer_matches.len(),
                            ),
                            peer_worker_cardinality: PeerBindingCardinality::from_count(
                                a.peer_worker_matches.len(),
                            ),
                            rejection_breaker_tripped,
                        })
                        .map_err(KernelError::Invalid)?;

                        match action {
                            HybridBoardHandoffAction::WakeReviewerPeer => {
                                let target_task_id = (a.peer_reviewer_matches.len() == 1)
                                    .then(|| a.peer_reviewer_matches.into_iter().next())
                                    .flatten()
                                    .ok_or_else(|| {
                                        KernelError::Invalid(format_agent_error(
                                            AgentErrorCode::OperationFailed,
                                            "HYBRID_BOARD_HANDOFF_TABLE 命中 WakeReviewerPeer 但缺少唯一绑定 Reviewer taskId",
                                        ))
                                    })?;
                                CloseTurnHybridHandoffAction::WakeReviewerPeer { target_task_id }
                            }
                            HybridBoardHandoffAction::WakeWorkerPeerForRework => {
                                let target_task_id = (a.peer_worker_matches.len() == 1)
                                    .then(|| a.peer_worker_matches.into_iter().next())
                                    .flatten()
                                    .ok_or_else(|| {
                                        KernelError::Invalid(format_agent_error(
                                            AgentErrorCode::OperationFailed,
                                            "HYBRID_BOARD_HANDOFF_TABLE 命中 WakeWorkerPeerForRework 但缺少唯一绑定 Worker taskId",
                                        ))
                                    })?;
                                CloseTurnHybridHandoffAction::WakeWorkerPeerForRework {
                                    target_task_id,
                                }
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
                let emit_user_chat =
                    !a.user_summary.trim().is_empty() && holder_turn_policy.can_emit_user_chat;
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
                    user_summary: a.user_summary.clone(),
                    effective_user_delivery: a.user_summary,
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
pub fn s4_task_close_turn(
) -> impl CompositeChip<(), CloseTurnRequest, Result<AdmittedCloseTurn, KernelError>> {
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

#[cfg(test)]
mod tests {
    use super::*;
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
            ["CheckWakeupIdempotency", "PlanTaskWakeupRoute"]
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
    }

    #[test]
    fn create_admission_chip_enforces_external_trust_normalization_and_wait_graph() {
        let tasks = HashMap::new();
        let err = s4_task_create_admission()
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
                    pending_cross_ticket: false,
                    fallback_task_id: "task-rev-1".into(),
                    reviewer_parent_snapshot: Some(parent),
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
                    input: TaskCreateInput {
                        task_id: Some("task-cycle".into()),
                        title: "Cycle".into(),
                        directive: "loop".into(),
                        depends_on: vec!["task-cycle".into()],
                        ..Default::default()
                    },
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
        let duplicate = s4_task_wakeup()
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

        let closed = s4_task_wakeup()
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

        let reopen = s4_task_wakeup()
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

        let defer = s4_task_wakeup()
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

        let direct = s4_task_wakeup()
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
        let steer = s4_task_mutation()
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

        let queued = s4_task_mutation()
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
        let revive_err = s4_task_mutation()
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

        let base_close_req = |target: TaskSnapshot| CloseTurnRequest {
            mode: CloseTurnMode::TaskClose,
            target_task_id: target.task_id.clone(),
            caller_task_id: target.task_id.clone(),
            holder: "p1:explicit".into(),
            target_task: Some(target),
            expected_turn_snapshot: None,
            outcome: "succeeded".into(),
            raw_summary: Some("Done cleanly".into()),
            user_reply: Some("### 结论摘要\nDone cleanly".into()),
            raw_delivery_outcome: None,
            checkpoint_title: None,
            should_rollback: false,
            explicit_verdict: None,
            raw_report_path: None,
            report_event: None,
            probed_report_file: None,
            wait_since_board_seq: None,
            raw_wake_on_board: None,
            is_shared_main_session: true,
            target_belongs_to_holder_project: true,
            unsettled_inbound_ticket_id: None,
            live_child_ids: Vec::new(),
            live_outgoing_ticket_ids: Vec::new(),
            has_inflight_delegations: false,
            requires_engineering_review: false,
            has_valid_review_escalation_recipient: false,
            delivery_facts: None,
            delivery_facts_error: None,
            peer_reviewer_matches: Vec::new(),
            peer_worker_matches: Vec::new(),
            parent_prior_valid_rejection_count: 0,
            has_committed_review_handoff: false,
        };

        // 1. Unauthorized actor yields exact KernelError::TaskCloseForbidden
        let mut foreign_task = snap("t-close-1", TaskStatus::Running, Some(TaskStage::Executing));
        foreign_task.creator_id = Some("p2:explicit".into());
        foreign_task.agent_key = Some("p2:implicit".into());
        let forbidden = s4_task_close_turn()
            .run(
                &(),
                CloseTurnRequest {
                    holder: "p1:implicit".into(),
                    target_belongs_to_holder_project: false,
                    ..base_close_req(foreign_task)
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(forbidden, KernelError::TaskCloseForbidden { .. }));

        // 2. Explicit user-facing close requires userReply
        let mut own_top = snap("t-top", TaskStatus::Running, Some(TaskStage::Executing));
        own_top.creator_id = Some("user".into());
        own_top.agent_key = Some("p1:explicit".into());
        let missing_reply = s4_task_close_turn()
            .run(
                &(),
                CloseTurnRequest {
                    user_reply: None,
                    ..base_close_req(own_top.clone())
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(missing_reply.to_string().contains("userReply"), "{missing_reply}");

        // 3. Live children block task.close(succeeded)
        let live_child_err = s4_task_close_turn()
            .run(
                &(),
                CloseTurnRequest {
                    live_child_ids: vec!["child-1".into()],
                    ..base_close_req(own_top.clone())
                },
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
                &(),
                CloseTurnRequest {
                    unsettled_inbound_ticket_id: Some("tkt-9".into()),
                    ..base_close_req(own_top.clone())
                },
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
                &(),
                CloseTurnRequest {
                    raw_delivery_outcome: Some("verified_delivered".into()),
                    delivery_facts: Some(ha_types::CloseTurnDeliveryFacts {
                        requires_engineering_review: true,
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
                    ..base_close_req(own_top.clone())
                },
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
                &(),
                CloseTurnRequest {
                    mode: CloseTurnMode::TurnEnd,
                    expected_turn_snapshot: Some(stale_expected),
                    ..base_close_req(own_top.clone())
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(cas_err, KernelError::CasConflict { .. }));

        // Top-level user task with no inflight delegations is rejected by TURN_END_CONSERVATION_TABLE
        let no_receiver_err = s4_task_close_turn()
            .run(
                &(),
                CloseTurnRequest {
                    mode: CloseTurnMode::TurnEnd,
                    expected_turn_snapshot: Some(own_top.clone()),
                    ..base_close_req(own_top.clone())
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(
            no_receiver_err.to_string().contains("HA-ERR-GATE-005"),
            "{no_receiver_err}"
        );

        // Top-level user task with inflight delegations enters Wait
        let wait_turn = s4_task_close_turn()
            .run(
                &(),
                CloseTurnRequest {
                    mode: CloseTurnMode::TurnEnd,
                    expected_turn_snapshot: Some(own_top.clone()),
                    has_inflight_delegations: true,
                    ..base_close_req(own_top.clone())
                },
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
                &(),
                CloseTurnRequest {
                    mode: CloseTurnMode::TurnEnd,
                    expected_turn_snapshot: Some(shared_idle_snap.clone()),
                    raw_wake_on_board: Some("mentions_only".into()),
                    wait_since_board_seq: Some(12),
                    ..base_close_req(shared_idle_snap)
                },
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
                &(),
                CloseTurnRequest {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit".into(),
                    is_shared_main_session: false,
                    raw_delivery_outcome: Some("executed_pending_review".into()),
                    peer_reviewer_matches: vec!["rev-peer".into()],
                    ..base_close_req(worker)
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(worker_return.effect, ha_types::CloseTurnEffectKind::Return);
        assert_eq!(
            worker_return.hybrid_handoff,
            ha_types::CloseTurnHybridHandoffAction::WakeReviewerPeer {
                target_task_id: "rev-peer".into()
            }
        );

        // 7. TurnEnd: 2-round review rejection circuit breaker escalates outcome to failed
        let mut breaker_task = snap("imp-1", TaskStatus::Running, Some(TaskStage::Executing));
        breaker_task.creator_id = Some("p1:explicit".into());
        breaker_task.agent_key = Some("p1:implicit".into());
        breaker_task.task_kind = Some(TaskKind::Coding);
        breaker_task.delivery_version = 1;
        breaker_task.review_receipts = vec![
            ha_types::ReviewReceipt {
                receipt_id: "r1".into(),
                review_ticket_id: None,
                reviewer_task_id: "rev-a".into(),
                reviewed_task_id: Some("imp-1".into()),
                reviewed_delivery_version: Some(1),
                reviewer_agent_key: "p1:implicit".into(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "rejected".into(),
                summary: "bad 1".into(),
                report_path: Some("/tmp/r1.md".into()),
                issued_at: "2026-12-15T00:00:00Z".into(),
            },
            ha_types::ReviewReceipt {
                receipt_id: "r2".into(),
                review_ticket_id: None,
                reviewer_task_id: "rev-b".into(),
                reviewed_task_id: Some("imp-1".into()),
                reviewed_delivery_version: Some(1),
                reviewer_agent_key: "p1:implicit".into(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "rejected".into(),
                summary: "bad 2".into(),
                report_path: Some("/tmp/r2.md".into()),
                issued_at: "2026-12-15T00:00:01Z".into(),
            },
        ];
        let breaker_escalated = s4_task_close_turn()
            .run(
                &(),
                CloseTurnRequest {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit".into(),
                    is_shared_main_session: false,
                    requires_engineering_review: true,
                    has_valid_review_escalation_recipient: true,
                    ..base_close_req(breaker_task)
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(breaker_escalated.outcome, "failed");
        assert!(breaker_escalated.review_breaker_escalated);
        assert!(breaker_escalated.summary.contains("熔断"));
    }
}
