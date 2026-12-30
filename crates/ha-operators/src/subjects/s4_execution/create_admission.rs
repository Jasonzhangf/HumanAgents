use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use std::sync::Arc;
// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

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
    let role_error = logic::not(is_external_inbound_role_allowed(canonical.role)).then(|| {
        Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!(
                "{field}：外部入口仅允许项目显式主角色与 {DEFAULT_CEO_AGENT_KEY} 目标"
            ),
        })
    });
    let scope_error = logic::and(
        cmp::eq(canonical.role, ConsoleAgentRole::Ceo),
        logic::not(canonical.is_global),
    )
    .then(|| {
        Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!(
                "{field}：ceo 目标必须是全局作用域 {DEFAULT_CEO_AGENT_KEY}，禁止项目级寻址"
            ),
        })
    });
    role_error.or(scope_error).unwrap_or(Ok(()))
}

/// Step 1 of `s4_task_create_admission`: enforces `CreateTrustLevel::External` role boundaries.
fn validate_inbound_trust(
    _: &HashMap<String, Arc<TaskSnapshot>>,
    req: TaskCreateAdmissionRequest,
) -> Result<Result<ValidatedTaskCreateTrust, KernelError>, String> {
    let is_external = cmp::eq(req.trust, TaskCreateTrust::External);
    let checked: Result<(), KernelError> = [
        ("agent_key", req.input.agent_key.as_deref()),
        ("initial_owner", req.input.initial_owner.as_deref()),
    ]
    .into_iter()
    .filter_map(|(field, raw_target)| {
        logic::and(is_external, raw_target.is_some()).then(|| {
            assert_external_target_field(field, raw_target.unwrap_or(""))
        })
    })
    .collect();
    let err = checked.err();
    mux::mux2_lazy(
        err.is_some(),
        err,
        |err| Ok(Err(err.expect("external trust error"))),
        |_| {
            Ok(Ok(ValidatedTaskCreateTrust {
                input: *req.input,
                auto_dispatch: req.auto_dispatch,
                pending_cross_ticket: req.pending_cross_ticket,
                fallback_task_id: req.fallback_task_id,
                reviewer_parent_snapshot: req.reviewer_parent_snapshot.map(|b| *b),
                bound_ticket: req.bound_ticket.map(|b| *b),
            }))
        },
    )
}

fn expand_colon_key(key: Option<&str>, project: Option<&str>) -> Option<String> {
    let original = key.map(ToString::to_string);
    let should_expand = logic::and(project.is_some(), key.is_some_and(|k| k.starts_with(':')));
    mux::mux2_owned(
        should_expand,
        project.map(|proj| format!("{proj}{}", key.unwrap_or(""))),
        original,
    )
}

fn is_engineering_task_kind(task_kind: Option<TaskKind>) -> bool {
    logic::or3(
        cmp::eq(task_kind, Some(TaskKind::Coding)),
        cmp::eq(task_kind, Some(TaskKind::Debug)),
        cmp::eq(task_kind, Some(TaskKind::Work)),
    )
}

fn normalize_reviewer_delivery_version(
    inp: &mut TaskCreateInput,
    reviewer_parent_snapshot: Option<&TaskSnapshot>,
) -> Result<(), KernelError> {
    let is_reviewer =
        crate::shared_chips::shared_actor_role_identity("", inp.subagent_role, false).is_reviewer;
    let has_parent = inp.parent_task_id.is_some();
    let parent_id = inp.parent_task_id.clone().unwrap_or_default();
    let engineering_kind = is_engineering_task_kind(inp.task_kind);
    let reviewer_result: Result<(), KernelError> = mux::mux2_lazy(
        has_parent,
        (),
        |_| {
            let parent = reviewer_parent_snapshot.ok_or_else(|| {
                KernelError::Invalid(format!("Reviewer parent task `{parent_id}` is unavailable"))
            });
            parent.map(|parent| {
                inp.reviewed_delivery_version = Some(parent.delivery_version);
            })
        },
        |_| {
            engineering_kind
                .then(|| {
                    Err(KernelError::Invalid(
                        "independent engineering Reviewer task requires a parent task".into(),
                    ))
                })
                .unwrap_or(Ok(()))
        },
    );
    mux::mux2_lazy(is_reviewer, reviewer_result, |res| res, |_| Ok(()))
}

fn normalize_ticket_and_dispatch(
    inp: &mut TaskCreateInput,
    bound_ticket: Option<&BoundTicketFacts>,
    effective_category: TaskCategory,
) -> Result<(), KernelError> {
    bound_ticket
        .map(|tkt| -> Result<(), KernelError> {
            let resolved_kind = mux::mux2_lazy(
                inp.task_kind.is_none(),
                (),
                |_| {
                    default_task_kind_for_ticket(&tkt.kind)
                        .map(Some)
                        .map_err(KernelError::Invalid)
                },
                |_| Ok(inp.task_kind),
            );
            inp.task_kind = resolved_kind?;
            validate_task_ticket_kind_coupling(
                effective_category,
                inp.task_kind,
                Some(&tkt.kind),
                tkt.has_bugs,
            )
            .map_err(KernelError::Invalid)?;
            Ok(())
        })
        .transpose()?;
    let raw_ck = inp
        .canonical_dispatch_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    raw_ck
        .map(|raw_ck| -> Result<(), KernelError> {
            let admission = evaluate_dispatch_kind_admission(Some(raw_ck.as_str()), None, None, None, None)
                .map_err(KernelError::Invalid)?;
            inp.canonical_dispatch_kind = Some(admission.wire_name.to_string());
            Ok(())
        })
        .transpose()?;
    Ok(())
}

fn validate_write_scope_if_present(
    inp: &TaskCreateInput,
    effective_category: TaskCategory,
) -> Result<(), KernelError> {
    logic::not(inp.write_scope.is_empty())
        .then(|| -> Result<(), KernelError> {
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
            let is_design = logic::or(
                cmp::eq(effective_category, TaskCategory::DesignMember),
                is_design_agent_key(eff_holder),
            );
            validate_write_scope_authority(
                eff_holder,
                ha_types::policy_subagent_role_for(inp.interactive_mode, inp.subagent_role),
                is_design,
                &inp.write_scope,
            )
            .map_err(KernelError::Invalid)?;
            Ok(())
        })
        .transpose()?;
    Ok(())
}

fn normalize_task_identity_with_candidate(
    mut validated: ValidatedTaskCreateTrust,
    candidate_task_id: String,
) -> Result<NormalizedTaskCreate, KernelError> {
    let inp = &mut validated.input;
    inp.task_id = Some(candidate_task_id.clone());
    let project = ProjectScopeId::parse_optional(inp.project_id.as_deref());
    let proj_id = project.as_ref().map(|p| p.as_str());
    inp.agent_key = expand_colon_key(inp.agent_key.as_deref(), proj_id);
    inp.initial_owner = expand_colon_key(inp.initial_owner.as_deref(), proj_id);

    let effective_category = inp.task_category.unwrap_or(TaskCategory::Standard);
    normalize_ticket_and_dispatch(inp, validated.bound_ticket.as_ref(), effective_category)?;
    validate_write_scope_if_present(inp, effective_category)?;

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
}

fn normalize_task_identity_core(
    mut validated: ValidatedTaskCreateTrust,
) -> Result<NormalizedTaskCreate, KernelError> {
    let inp = &mut validated.input;
    normalize_reviewer_delivery_version(inp, validated.reviewer_parent_snapshot.as_ref())?;

    let candidate_task_id = inp
        .task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| validated.fallback_task_id.clone());
    let empty_candidate = candidate_task_id
        .trim()
        .is_empty()
        .then(|| KernelError::Invalid("taskId must not be empty".into()));
    empty_candidate.map_or_else(
        || normalize_task_identity_with_candidate(validated, candidate_task_id),
        Err,
    )
}

/// Step 2 of `s4_task_create_admission`: captures Reviewer delivery version, assigns candidate
/// `taskId`, expands bare `:role` keys, validates Ticket/Task kind coupling, and enforces write scope.
fn normalize_task_identity_and_lineage(
    _: &HashMap<String, Arc<TaskSnapshot>>,
    validated_res: Result<ValidatedTaskCreateTrust, KernelError>,
) -> Result<Result<NormalizedTaskCreate, KernelError>, String> {
    validated_res.map_or_else(
        |err| Ok(Err(err)),
        |validated| Ok(normalize_task_identity_core(validated)),
    )
}

/// Step 3 of `s4_task_create_admission`: adjudicates unified Wait-For graph cycles, closed-parent
/// lineage rejection, and session reuse vs replay vs fresh creation.
fn adjudicate_wait_graph_admission(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    normalized_res: Result<NormalizedTaskCreate, KernelError>,
) -> Result<Result<AdmittedTaskCreate, KernelError>, String> {
    normalized_res.map_or_else(
        |err| Ok(Err(err)),
        |normalized| {
            Ok((|| -> Result<AdmittedTaskCreate, KernelError> {
                let inp = &normalized.input;
                validate_task_wait_graph_admission(
                    &normalized.candidate_task_id,
                    inp.parent_task_id.as_deref(),
                    &inp.depends_on,
                    existing_tasks,
                )
                .map_err(|msg| {
                    KernelError::Invalid(format_agent_error(AgentErrorCode::InvalidInput, &msg))
                })?;

                inp.parent_task_id
                    .as_deref()
                    .and_then(|pid| existing_tasks.get(pid).map(|parent| (pid, parent)))
                    .filter(|(_, parent)| {
                        logic::or3(
                            parent.archived,
                            cmp::eq(parent.stage, Some(TaskStage::Closed)),
                            crate::shared_chips::shared_task_lifecycle_flags(parent.status)
                                .is_terminal,
                        )
                    })
                    .map(|(pid, parent)| -> Result<(), KernelError> {
                        Err(KernelError::Invalid(format_agent_error(
                            AgentErrorCode::TaskTerminalMutationForbidden,
                            &format!(
                                "父任务 {pid} 已终态/关闭（status={:?}），拒绝派生新子任务",
                                parent.status
                            ),
                        )))
                    })
                    .transpose()?;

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
        },
    )
}

fn control_plane_reuse_route(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    inp: &TaskCreateInput,
    target_key: &str,
    target_proj: Option<&str>,
    pending_cross_ticket: bool,
) -> Result<Option<TaskCreateRoute>, KernelError> {
    let sole_main = ha_types::is_sole_main_session_agent_key(target_key);
    let target_sid = mux::mux2_owned(
        sole_main,
        ha_types::DEFAULT_MAIN_SESSION_ID.to_string(),
        ha_types::normalize_session_id(inp.session_id.as_deref()),
    );
    let is_human_create = logic::and(
        cmp::eq(inp.creator_id.as_deref(), Some("user")),
        inp.task_category.unwrap_or(TaskCategory::Standard).is_standard(),
    );
    let matches_base = |t: &&Arc<TaskSnapshot>| {
        !t.archived
            && !t.is_design_member()
            && !t.is_memory_background()
            && !t.is_system_wakeup_or_diagnostic()
            && t.subagent_role.is_none()
            && t.parent_task_id.is_none()
            && t.agent_key.as_deref() == Some(target_key)
            && logic::or(
                sole_main,
                cmp::eq(
                    ha_types::normalize_session_id(t.session_id.as_deref()),
                    target_sid.clone(),
                ),
            )
            && target_proj
                .map(|p| t.project_id.as_deref() == Some(p))
                .unwrap_or(true)
    };
    let is_exact_mode = |t: &&Arc<TaskSnapshot>| {
        matches_base(t) && cmp::eq(t.interactive_mode, inp.interactive_mode)
    };
    let existing_main = existing_tasks
        .values()
        .filter(|t| is_exact_mode(t) && t.stage != Some(TaskStage::Closed))
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .or_else(|| {
            logic::not(is_human_create)
                .then(|| {
                    existing_tasks
                        .values()
                        .filter(|t| matches_base(t) && t.stage != Some(TaskStage::Closed))
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                })
                .flatten()
        })
        .or_else(|| {
            existing_tasks
                .values()
                .filter(is_exact_mode)
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        })
        .or_else(|| {
            logic::not(is_human_create)
                .then(|| {
                    existing_tasks
                        .values()
                        .filter(matches_base)
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                })
                .flatten()
        });
    existing_main
        .map(|existing| -> Result<TaskCreateRoute, KernelError> {
            let reuse_src = mux::mux2_owned(
                is_human_create,
                "chat_reuse",
                mux::mux2_owned(
                    logic::or(inp.ticket_id.is_some(), pending_cross_ticket),
                    "ticket_wakeup",
                    "comm_send",
                ),
            );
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
            Ok(TaskCreateRoute::ReuseExisting {
                target,
                existing_status: existing.status,
                existing_closed: existing.stage == Some(TaskStage::Closed),
                reuse_source: reuse_src.to_string(),
                delivery_event_id: delivery_eid,
                banner_tag: "复用唯一显式主 Session".to_string(),
            })
        })
        .transpose()
}

fn implicit_reuse_route(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    inp: &TaskCreateInput,
    target_key: &str,
    target_proj: Option<&str>,
    bound_ticket: Option<&BoundTicketFacts>,
) -> Result<Option<TaskCreateRoute>, KernelError> {
    let same_implicit = |t: &&Arc<TaskSnapshot>| {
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
                                    && logic::or3(
                                        cmp::eq(ticket.status, TicketStatus::Open),
                                        cmp::eq(ticket.status, TicketStatus::Triaged),
                                        cmp::eq(ticket.status, TicketStatus::InProgress),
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
    reusable
        .map(|existing| -> Result<TaskCreateRoute, KernelError> {
            let reuse_src = mux::mux2_owned(
                inp.ticket_id.is_some(),
                "ticket_wakeup",
                "comm_send",
            );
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
            Ok(TaskCreateRoute::ReuseExisting {
                target,
                existing_status: existing.status,
                existing_closed: existing.stage == Some(TaskStage::Closed),
                reuse_source: reuse_src.to_string(),
                delivery_event_id: delivery_eid,
                banner_tag: "复用/唤醒隐式 Session".to_string(),
            })
        })
        .transpose()
}

fn auto_dispatch_reuse_route(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    inp: &TaskCreateInput,
    auto_dispatch: bool,
    pending_cross_ticket: bool,
    bound_ticket: Option<&BoundTicketFacts>,
) -> Result<Option<TaskCreateRoute>, KernelError> {
    let eligible = logic::and3(
        auto_dispatch,
        inp.subagent_role.is_none(),
        inp.depends_on.is_empty(),
    );
    mux::mux2_lazy(
        eligible,
        (),
        |_| {
            let raw_target_key = inp
                .agent_key
                .as_deref()
                .or(inp.initial_owner.as_deref())
                .unwrap_or(DEFAULT_CEO_AGENT_KEY);
            let remote_override = inp
                .project_id
                .as_deref()
                .filter(|p| !p.trim().is_empty() && *p != DEFAULT_GLOBAL_PROJECT_ID)
                .map(default_explicit_agent_for_project)
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
            let canonical_target_owned = mux::mux2_owned(
                raw_target_key.starts_with("remote:"),
                remote_override,
                raw_target_key.to_string(),
            );
            let target_key = canonical_target_owned.as_str();
            let target_policy = lookup_role_policy_for_key(
                target_key,
                ha_types::policy_subagent_role_for(inp.interactive_mode, inp.subagent_role),
                false,
            );
            let _dispatch_policy = lookup_task_dispatch_policy(target_policy.profile);

            let target_proj = inp.project_id.as_deref().or_else(|| {
                let p = project_id_from_agent_key(target_key);
                (!p.is_empty()).then_some(p)
            });

            let is_control_plane = crate::shared_chips::shared_actor_role_identity(
                target_key,
                ha_types::policy_subagent_role_for(inp.interactive_mode, inp.subagent_role),
                false,
            )
            .is_control_plane;
            let control_route = mux::mux2_lazy(
                is_control_plane,
                (),
                |_| {
                    control_plane_reuse_route(
                        existing_tasks,
                        inp,
                        target_key,
                        target_proj,
                        pending_cross_ticket,
                    )
                },
                |_| Ok(None),
            )?;
            let implicit_route = mux::mux2_lazy(
                logic::and(
                    logic::not(is_control_plane),
                    cmp::eq(target_policy.profile, RoleProfileId::Implicit),
                ),
                (),
                |_| implicit_reuse_route(existing_tasks, inp, target_key, target_proj, bound_ticket),
                |_| Ok(None),
            )?;
            Ok(control_route.or(implicit_route))
        },
        |_| Ok(None),
    )
}

fn replay_route(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    inp: &TaskCreateInput,
) -> Result<Option<TaskCreateRoute>, KernelError> {
    let delivery_eid = inp
        .delivery_event_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    delivery_eid
        .map(|eid| -> Result<Option<TaskCreateRoute>, KernelError> {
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
                        && cmp::eq(t.interactive_mode, inp.interactive_mode)
                        && t.parent_task_id == inp.parent_task_id
                        && target_key
                            .map(|k| t.agent_key.as_deref() == Some(k))
                            .unwrap_or(true)
                        && target_proj
                            .map(|p| t.project_id.as_deref() == Some(p))
                            .unwrap_or(true)
                        && t.consumed_delivery_ids.iter().any(|x| x == &eid)
                })
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at));
            replay
                .map(|existing| -> Result<TaskCreateRoute, KernelError> {
                    let target = TaskExecutionRef::new(
                        &existing.task_id,
                        ProjectScopeId::parse_optional(existing.project_id.as_deref()),
                    )
                    .map_err(KernelError::Invalid)?;
                    Ok(TaskCreateRoute::ReplayExisting { target })
                })
                .transpose()
        })
        .transpose()
        .map(Option::flatten)
}

fn resolve_task_create_route(
    existing_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    inp: &TaskCreateInput,
    auto_dispatch: bool,
    pending_cross_ticket: bool,
    bound_ticket: Option<&BoundTicketFacts>,
) -> Result<TaskCreateRoute, KernelError> {
    let auto_route = auto_dispatch_reuse_route(
        existing_tasks,
        inp,
        auto_dispatch,
        pending_cross_ticket,
        bound_ticket,
    )?;
    auto_route.map_or_else(
        || {
            replay_route(existing_tasks, inp)
                .map(|route| route.unwrap_or(TaskCreateRoute::CreateNew))
        },
        Ok,
    )
}

pub const CHIP_CHAIN_S4_TASK_CREATE_ADMISSION: ChipChainSpec<3> = ChipChainSpec::new(
    "S4TaskCreateAdmission",
    "task_create_request",
    "admitted_task_create",
    [
        ChipStepSpec::new("ValidateInboundTrust", "task_create_request", "validated_task_create_trust", Effect::Pure),
        ChipStepSpec::new("NormalizeTaskIdentityAndLineage", "validated_task_create_trust", "normalized_task_create", Effect::Pure),
        ChipStepSpec::new("AdjudicateWaitGraphAdmission", "normalized_task_create", "admitted_task_create", Effect::Pure),
    ],
);

/// Compile-time wired S4 Task create admission chip (`S4TaskCreateAdmission`).

pub fn s4_task_create_admission() -> impl CompositeChip<HashMap<String, Arc<TaskSnapshot>>, TaskCreateAdmissionRequest, Result<AdmittedTaskCreate, KernelError>, > {
    Chain3::new(
        &CHIP_CHAIN_S4_TASK_CREATE_ADMISSION,
        validate_inbound_trust,
        normalize_task_identity_and_lineage,
        adjudicate_wait_graph_admission,
    )
}
