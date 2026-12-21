use super::*;
use super::policy::is_active_ticket_status;

#[derive(Debug, Clone)]
pub struct CoalesceIntoLiveLeaderPlan {
    pub live_task_id: String,
    pub conflict_bug_id: String,
    pub assignee_agent_key: String,
    pub coalesced_text: String,
    pub auto_reopen_bug_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum AdjudicatedSwarmArchiveBody {
    ReplayExisting {
        existing_task_id: String,
        swarm_role_label: &'static str,
        next_action_hint: Option<&'static str>,
    },
    CoalesceIntoLiveLeader(Box<CoalesceIntoLiveLeaderPlan>),
    Proceed {
        arguments: BTreeMap<String, Value>,
        candidate_task_id: String,
        title: String,
        effective_directive: String,
        route: SwarmTopologyRoute,
        dispatch_proj: String,
        assignee_agent_key: String,
        parsed_subagent_role: Option<SubagentRole>,
        target_proj_id: Option<String>,
        explicit_delivery_id: Option<String>,
        admission: &'static SwarmDispatchAdmissionRow,
        dispatch_plan: TaskCreateDispatchPlan,
        explicit_ticket: Option<TicketRecord>,
        inheritable_parent_ticket: Option<TicketRecord>,
        bug_ids: Vec<String>,
        depends_on: Vec<String>,
        dependency_requirements: BTreeMap<String, DependencyRequirement>,
        requires_manager_acceptance: bool,
        write_scope: Vec<String>,
        explicit_worktree_cwd: Option<String>,
        explicit_provider_arg: Option<String>,
        resolved_steer_target: Option<String>,
        queue_order_predecessor: Option<String>,
        deferred: bool,
        auto_reopen_bug_ids: Vec<String>,
    },
}

/// Stage 2 -> Stage 3 port (`8B`).
#[derive(Debug, Clone)]
pub struct AdjudicatedSwarmArchivePort(pub Box<AdjudicatedSwarmArchiveBody>);

/// Step 2 (`s4_swarm_task_spawn`): validates explicit/inherited Tickets, classifies `TaskKind` via
/// `SWARM_DISPATCH_ADMISSION_TABLE`, evaluates `evaluate_task_create_dispatch_plan`, validates
/// Bug/Feature archive coupling, and enforces Contract 2 (Single Implicit Swarm Leader Guard).
fn resolve_explicit_and_inherited_tickets(
    ctx: &SwarmSpawnContext<'_>,
    args: &JsonOpArgs<'_, BTreeMap<String, Value>>,
    dispatch_proj: &str,
    is_cross_project: bool,
    explicit_caller_has_bugs: bool,
) -> Result<(Option<TicketRecord>, Option<TicketRecord>), String> {
    let explicit_ticket_arg = args
        .alias_trimmed(&["ticketId", "ticket_id"])
        .filter(|s| !s.is_empty());
    let explicit_ticket = if let Some(req_tid) = explicit_ticket_arg {
        let t = (ctx.lookup_ticket)(req_tid).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("派发契约拒绝：指定的 ticketId `{req_tid}` 不存在。"),
            )
        })?;
        if canonical_project_id(&t.project_id) != canonical_project_id(dispatch_proj) {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：ticketId `{req_tid}` 归属项目 `{}`，与目标项目 `{dispatch_proj}` 不一致。",
                    t.project_id
                ),
            ));
        }
        if !is_active_ticket_status(t.status) {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：ticketId `{req_tid}` 已处于终态（{:?}），禁止继续绑定新派发任务。",
                    t.status
                ),
            ));
        }
        Some(t)
    } else {
        None
    };

    let inheritable_parent_ticket = if !is_cross_project && !explicit_caller_has_bugs {
        ctx.caller_snap.ticket_id.as_deref().and_then(|ptid| {
            (ctx.lookup_ticket)(ptid).filter(|t| {
                is_active_ticket_status(t.status)
                    && canonical_project_id(&t.project_id) == canonical_project_id(dispatch_proj)
            })
        })
    } else {
        None
    };
    Ok((explicit_ticket, inheritable_parent_ticket))
}

fn parse_swarm_dependency_requirements(
    args: &JsonOpArgs<'_, BTreeMap<String, Value>>,
    arguments: &BTreeMap<String, Value>,
) -> Result<(Vec<String>, BTreeMap<String, DependencyRequirement>), String> {
    let depends_on = args.str_vec("dependsOn");
    let mut dependency_requirements = BTreeMap::new();
    if let Some(requirements) = arguments
        .get("dependencyRequirements")
        .and_then(Value::as_object)
    {
        for (dependency_id, raw_requirement) in requirements {
            let requirement = match raw_requirement.as_str() {
                Some("submitted") => DependencyRequirement::Submitted,
                Some("accepted") => DependencyRequirement::Accepted,
                Some("verified") => DependencyRequirement::Verified,
                _ => {
                    return Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!(
                            "dependencyRequirements[{dependency_id}] must be submitted, accepted, or verified"
                        ),
                    ))
                }
            };
            if !depends_on.iter().any(|id| id == dependency_id) {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "dependencyRequirements references `{dependency_id}` outside dependsOn"
                    ),
                ));
            }
            dependency_requirements.insert(dependency_id.clone(), requirement);
        }
    }
    Ok((depends_on, dependency_requirements))
}

fn resolve_and_validate_dispatch_bugs(
    ctx: &SwarmSpawnContext<'_>,
    dispatch_proj: &str,
    admission: &'static SwarmDispatchAdmissionRow,
    candidate_bug_ids: &[String],
    explicit_caller_has_bugs: bool,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut resolved_bug_facts = Vec::new();
    let mut missing_bug_ids = Vec::new();
    let mut auto_reopen_bug_ids = Vec::new();
    let canon_dispatch_proj = canonical_project_id(dispatch_proj);
    for bid in candidate_bug_ids {
        match (ctx.lookup_bug)(bid) {
            Some(b) => {
                let mut is_closed_like = b.status.is_closed_like();
                if is_closed_like && canonical_project_id(&b.project_id) == canon_dispatch_proj {
                    auto_reopen_bug_ids.push(b.bug_id.clone());
                    is_closed_like = false;
                }
                resolved_bug_facts.push(DispatchBugFact {
                    bug_id: b.bug_id,
                    project_id: b.project_id,
                    kind: b.kind,
                    is_closed_like,
                });
            }
            None if explicit_caller_has_bugs => {
                missing_bug_ids.push(bid.clone());
            }
            None => {}
        }
    }
    let bug_ids = validate_dispatch_archive_facts(
        dispatch_proj,
        admission,
        &resolved_bug_facts,
        &missing_bug_ids,
    )?;
    Ok((bug_ids, auto_reopen_bug_ids))
}

#[allow(clippy::too_many_arguments)]
fn find_coalescing_live_implicit_leader(
    ctx: &SwarmSpawnContext<'_>,
    route: &SwarmTopologyRoute,
    assignee_agent_key: &str,
    explicit_ticket: Option<&TicketRecord>,
    bug_ids: &[String],
    title: &str,
    effective_directive: &str,
    auto_reopen_bug_ids: &[String],
) -> Option<CoalesceIntoLiveLeaderPlan> {
    let is_same_project_implicit_handoff = matches!(
        route,
        SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
    );
    if !is_same_project_implicit_handoff || bug_ids.is_empty() {
        return None;
    }
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    for t in ctx.tasks.values() {
        let candidate_is_live_implicit = !t.archived
            && t.subagent_role.is_none()
            && t.agent_key.as_deref() == Some(assignee_agent_key)
            && t.stage != Some(TaskStage::Closed)
            && !(ctx.is_task_effectively_terminal)(t);
        let matches_explicit_ticket = explicit_ticket
            .is_some_and(|req_tkt| t.ticket_id.as_deref() == Some(req_tkt.ticket_id.as_str()));
        let conflict_bid = (candidate_is_live_implicit && !matches_explicit_ticket)
            .then(|| {
                let live_bugs = (ctx.resolve_task_bug_ids)(&t.task_id);
                bug_ids
                    .iter()
                    .find(|bid| live_bugs.iter().any(|lb| lb.eq_ignore_ascii_case(bid.as_str())))
            })
            .flatten();
        let should_coalesce = appsdk_table_engine::find_rule(
            IMPLICIT_LEADER_CONFLICT_DECISION_TABLE,
            |r| {
                m(
                    r.is_same_project_implicit_handoff,
                    is_same_project_implicit_handoff,
                ) && m(
                    r.candidate_is_live_implicit_for_assignee,
                    candidate_is_live_implicit,
                ) && m(r.matches_explicit_ticket, matches_explicit_ticket)
                    && m(r.has_overlapping_bug, conflict_bid.is_some())
            },
        )
        .expect("IMPLICIT_LEADER_CONFLICT_DECISION_TABLE rules must be disjoint")
        .expect("IMPLICIT_LEADER_CONFLICT_DECISION_TABLE must be exhaustive")
        .should_coalesce;

        if should_coalesce {
            let conflict_bug_id = conflict_bid.expect("checked overlapping bug").clone();
            let trimmed = effective_directive.trim();
            let coalesced_text = if trimmed.is_empty() {
                title.to_string()
            } else {
                trimmed.to_string()
            };
            return Some(CoalesceIntoLiveLeaderPlan {
                live_task_id: t.task_id.clone(),
                conflict_bug_id,
                assignee_agent_key: assignee_agent_key.to_string(),
                coalesced_text,
                auto_reopen_bug_ids: auto_reopen_bug_ids.to_vec(),
            });
        }
    }
    None
}

pub(super) fn adjudicate_swarm_classification_and_archive(
    ctx: &SwarmSpawnContext<'_>,
    resolved_box: ResolvedSwarmRoutePort,
) -> Result<AdjudicatedSwarmArchivePort, String> {
    let (
        arguments,
        candidate_task_id,
        title,
        effective_directive,
        route,
        is_cross_project,
        dispatch_proj,
        assignee_agent_key,
        parsed_subagent_role,
        target_proj_id,
        explicit_delivery_id,
    ) = match *resolved_box.0 {
        ResolvedSwarmRouteBody::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            return Ok(AdjudicatedSwarmArchivePort(Box::new(
                AdjudicatedSwarmArchiveBody::ReplayExisting {
                    existing_task_id,
                    swarm_role_label,
                    next_action_hint,
                },
            )));
        }
        ResolvedSwarmRouteBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            is_cross_project,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
        } => (
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            is_cross_project,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
        ),
    };

    let args = JsonOpArgs(&arguments);
    let raw_bug_ids: Vec<String> = args
        .str_vec("bugIds")
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let explicit_caller_has_bugs = !raw_bug_ids.is_empty();
    let (explicit_ticket, inheritable_parent_ticket) = resolve_explicit_and_inherited_tickets(
        ctx,
        &args,
        &dispatch_proj,
        is_cross_project,
        explicit_caller_has_bugs,
    )?;

    let scope = DispatchScopeKind::from_route(&route)?;
    let inherited_parent_kind = parsed_subagent_role.and(
        ctx.caller_snap.task_kind.or_else(|| {
            ha_types::is_tech_master_agent_key(ctx.holder).then_some(ha_types::TaskKind::Simple)
        }),
    );
    let resolved_kind = evaluate_dispatch_kind_admission_with_source(
        args.alias_trimmed(&["taskKind", "kind"]),
        args.alias_trimmed(&["gateTier", "taskTier", "complexity"]),
        parsed_subagent_role,
        inherited_parent_kind,
        explicit_ticket.as_ref().map(|t| t.kind.as_str()),
    )?;
    let admission = resolved_kind.admission;

    let (depends_on, dependency_requirements) =
        parse_swarm_dependency_requirements(&args, &arguments)?;

    let requires_manager_acceptance = args.bool_or("requiresManagerAcceptance", false);
    let write_scope = args.str_vec("writeScope");
    let explicit_worktree_cwd = args
        .alias_trimmed(&["workspaceCwd", "workspace_cwd"])
        .map(ToString::to_string);
    let explicit_provider_arg = args.trimmed("providerId").map(String::from);
    let delivery_mode =
        parse_dispatch_delivery_mode(args.alias_trimmed(&["deliveryMode", "delivery_mode"]))?;
    let steer_target_tid = args.alias_trimmed(&["targetTaskId", "target_task_id"]);
    let after_task_id = args.alias_trimmed(&["afterTaskId", "after_task_id"]);
    let deferred = args.bool_or("deferred", false);

    let resolved_steer_target = if delivery_mode == DispatchDeliveryMode::Steer {
        steer_target_tid.map(String::from).or_else(|| {
            (ctx.list_agent_tasks)(&assignee_agent_key)
                .into_iter()
                .find(|t| matches!(t.status, TaskStatus::Running | TaskStatus::Waiting))
                .map(|t| t.task_id)
        })
    } else {
        None
    };
    let queue_order_predecessor = if delivery_mode == DispatchDeliveryMode::Queue {
        after_task_id.map(String::from).or_else(|| {
            (ctx.list_agent_tasks)(&assignee_agent_key)
                .into_iter()
                .find(|t| {
                    t.task_id != ctx.caller_task_id
                        && matches!(
                            t.status,
                            TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                        )
                })
                .map(|t| t.task_id)
        })
    } else {
        None
    };
    let role_has_configured_provider = parsed_subagent_role
        .and_then(lookup_subagent_role_dispatch)
        .is_some_and(|row| (ctx.subagent_role_has_provider)(row.provider_role_key));

    let candidate_inbound_ticket_id = explicit_ticket
        .as_ref()
        .map(|t| t.ticket_id.as_str())
        .or_else(|| inheritable_parent_ticket.as_ref().map(|t| t.ticket_id.as_str()));
    let has_reusable_implicit_for_ticket = !is_cross_project
        && parsed_subagent_role.is_none()
        && candidate_inbound_ticket_id.is_some_and(|tkt| {
            ctx.tasks.values().any(|t| {
                !t.archived
                    && t.subagent_role.is_none()
                    && t.agent_key.as_deref() == Some(assignee_agent_key.as_str())
                    && t.stage != Some(TaskStage::Closed)
                    && !crate::shared_chips::shared_task_lifecycle_flags(t.status)
                        .is_waiting_or_paused
                    && t.ticket_id.as_deref() == Some(tkt)
            })
        });
    let will_have_dependencies = !depends_on.is_empty()
        || (delivery_mode == DispatchDeliveryMode::Queue && queue_order_predecessor.is_some());

    let dispatch_plan = evaluate_task_create_dispatch_plan(TaskCreateDispatchFacts {
        scope,
        caller_is_shared_main_session: ctx.caller_is_shared_main_session,
        task_kind_source: resolved_kind.source,
        delivery_mode,
        has_explicit_bug_ids: explicit_caller_has_bugs,
        has_explicit_ticket: explicit_ticket.is_some(),
        has_inheritable_parent_ticket: inheritable_parent_ticket.is_some(),
        has_explicit_worktree_cwd: explicit_worktree_cwd.is_some(),
        has_parent_worktree_cwd: ctx
            .caller_snap
            .workspace_cwd
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty()),
        has_requested_write_scope: !write_scope.is_empty(),
        role_has_configured_provider,
        has_explicit_provider_id: explicit_provider_arg.is_some(),
        has_live_steer_target: resolved_steer_target.is_some(),
        deferred,
        has_reusable_implicit_for_ticket,
        has_dependencies: will_have_dependencies,
    })?;

    let candidate_bug_ids: Vec<String> = match dispatch_plan.archive_source {
        ArchiveSource::ExplicitBugIds => raw_bug_ids,
        ArchiveSource::ExplicitTicketBugs => explicit_ticket
            .as_ref()
            .map(|t| t.bug_ids.clone())
            .unwrap_or_default(),
        ArchiveSource::ParentTaskLineage => (ctx.resolve_task_bug_ids)(ctx.caller_task_id),
        ArchiveSource::NoneRequiredOrEmpty => Vec::new(),
    };

    let coupled_ticket_for_kind = explicit_ticket
        .clone()
        .or_else(|| inheritable_parent_ticket.clone());
    if let Some(ref coupled_tkt) = coupled_ticket_for_kind {
        validate_task_ticket_kind_coupling(
            TaskCategory::Standard,
            Some(admission.task_kind),
            Some(coupled_tkt.kind.as_str()),
            !candidate_bug_ids.is_empty(),
        )?;
    }

    let (bug_ids, auto_reopen_bug_ids) = resolve_and_validate_dispatch_bugs(
        ctx,
        &dispatch_proj,
        admission,
        &candidate_bug_ids,
        explicit_caller_has_bugs,
    )?;

    if let Some(coalesce_plan) = find_coalescing_live_implicit_leader(
        ctx,
        &route,
        &assignee_agent_key,
        explicit_ticket.as_ref(),
        &bug_ids,
        &title,
        &effective_directive,
        &auto_reopen_bug_ids,
    ) {
        return Ok(AdjudicatedSwarmArchivePort(Box::new(
            AdjudicatedSwarmArchiveBody::CoalesceIntoLiveLeader(Box::new(coalesce_plan)),
        )));
    }

    Ok(AdjudicatedSwarmArchivePort(Box::new(
        AdjudicatedSwarmArchiveBody::Proceed {
            arguments,
            candidate_task_id,
            title,
            effective_directive,
            route,
            dispatch_proj,
            assignee_agent_key,
            parsed_subagent_role,
            target_proj_id,
            explicit_delivery_id,
            admission,
            dispatch_plan,
            explicit_ticket,
            inheritable_parent_ticket,
            bug_ids,
            depends_on,
            dependency_requirements,
            requires_manager_acceptance,
            write_scope,
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            queue_order_predecessor,
            deferred,
            auto_reopen_bug_ids,
        },
    )))
}
