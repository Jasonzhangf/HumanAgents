use super::*;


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
