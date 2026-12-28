// @chip:circuit-pure
use super::policy::is_active_ticket_status;
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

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
    let explicit_ticket = explicit_ticket_arg
        .map(|req_tid| -> Result<TicketRecord, String> {
            let t = (ctx.lookup_ticket)(req_tid).ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!("派发契约拒绝：指定的 ticketId `{req_tid}` 不存在。"),
                )
            })?;
            let same_project = cmp::eq(
                canonical_project_id(&t.project_id),
                canonical_project_id(dispatch_proj),
            );
            let Some(()) = same_project.then_some(()) else {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "派发契约拒绝：ticketId `{req_tid}` 归属项目 `{}`，与目标项目 `{dispatch_proj}` 不一致。",
                        t.project_id
                    ),
                ));
            };
            let Some(()) = is_active_ticket_status(t.status).then_some(()) else {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "派发契约拒绝：ticketId `{req_tid}` 已处于终态（{:?}），禁止继续绑定新派发任务。",
                        t.status
                    ),
                ));
            };
            Ok(t)
        })
        .transpose()?;

    let inheritable_parent_ticket = logic::and(!is_cross_project, !explicit_caller_has_bugs)
        .then(|| {
            ctx.caller_snap.ticket_id.as_deref().and_then(|ptid| {
                (ctx.lookup_ticket)(ptid).filter(|t| {
                    logic::and(
                        is_active_ticket_status(t.status),
                        cmp::eq(
                            canonical_project_id(&t.project_id),
                            canonical_project_id(dispatch_proj),
                        ),
                    )
                })
            })
        })
        .flatten();
    Ok((explicit_ticket, inheritable_parent_ticket))
}

fn parse_swarm_dependency_requirements(
    args: &JsonOpArgs<'_, BTreeMap<String, Value>>,
    arguments: &BTreeMap<String, Value>,
) -> Result<(Vec<String>, BTreeMap<String, DependencyRequirement>), String> {
    let depends_on = args.str_vec("dependsOn");
    let mut dependency_requirements = BTreeMap::new();
    let Some(requirements) = arguments
        .get("dependencyRequirements")
        .and_then(Value::as_object)
    else {
        return Ok((depends_on, dependency_requirements));
    };
    for (dependency_id, raw_requirement) in requirements {
        let raw = raw_requirement.as_str();
        let requirement = 'req: {
            let Some("submitted") = raw else {
                let Some("accepted") = raw else {
                    let Some("verified") = raw else {
                        return Err(format_agent_error(
                            AgentErrorCode::InvalidInput,
                            &format!(
                                "dependencyRequirements[{dependency_id}] must be submitted, accepted, or verified"
                            ),
                        ));
                    };
                    break 'req DependencyRequirement::Verified;
                };
                break 'req DependencyRequirement::Accepted;
            };
            break 'req DependencyRequirement::Submitted;
        };
        let Some(()) = depends_on
            .iter()
            .any(|id| id == dependency_id)
            .then_some(())
        else {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("dependencyRequirements references `{dependency_id}` outside dependsOn"),
            ));
        };
        dependency_requirements.insert(dependency_id.clone(), requirement);
    }
    Ok((depends_on, dependency_requirements))
}

fn resolve_and_validate_dispatch_bugs(
    ctx: &SwarmSpawnContext<'_>,
    dispatch_proj: &str,
    admission: &'static SwarmDispatchAdmissionRow,
    candidate_bug_ids: &[String],
    explicit_caller_has_bugs: bool,
    is_inherited_lineage: bool,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut resolved_bug_facts = Vec::new();
    let mut missing_bug_ids = Vec::new();
    let mut auto_reopen_bug_ids = Vec::new();
    let canon_dispatch_proj = canonical_project_id(dispatch_proj);
    for bid in candidate_bug_ids {
        let Some(b) = (ctx.lookup_bug)(bid) else {
            explicit_caller_has_bugs.then(|| missing_bug_ids.push(bid.clone()));
            continue;
        };
        let bug_belongs_to_dispatch_proj =
            cmp::eq(canonical_project_id(&b.project_id), canon_dispatch_proj);
        let skip_cross_project_inherited =
            logic::and(is_inherited_lineage, logic::not(bug_belongs_to_dispatch_proj));
        let Some(()) = logic::not(skip_cross_project_inherited).then_some(()) else {
            continue;
        };
        let closed_like = b.status.is_closed_like();
        let auto_reopen = logic::and(closed_like, bug_belongs_to_dispatch_proj);
        auto_reopen.then(|| auto_reopen_bug_ids.push(b.bug_id.clone()));
        let is_closed_like = logic::and(closed_like, logic::not(auto_reopen));
        resolved_bug_facts.push(DispatchBugFact {
            bug_id: b.bug_id,
            project_id: b.project_id,
            kind: b.kind,
            is_closed_like,
        });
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
    let SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. } = route else {
        return None;
    };
    let is_same_project_implicit_handoff = true;
    let Some(()) = logic::not(bug_ids.is_empty()).then_some(()) else {
        return None;
    };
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
                bug_ids.iter().find(|bid| {
                    live_bugs
                        .iter()
                        .any(|lb| lb.eq_ignore_ascii_case(bid.as_str()))
                })
            })
            .flatten();
        let should_coalesce =
            appsdk_table_engine::find_rule(IMPLICIT_LEADER_CONFLICT_DECISION_TABLE, |r| {
                m(
                    r.is_same_project_implicit_handoff,
                    is_same_project_implicit_handoff,
                ) && m(
                    r.candidate_is_live_implicit_for_assignee,
                    candidate_is_live_implicit,
                ) && m(r.matches_explicit_ticket, matches_explicit_ticket)
                    && m(r.has_overlapping_bug, conflict_bid.is_some())
            })
            .expect("IMPLICIT_LEADER_CONFLICT_DECISION_TABLE rules must be disjoint")
            .expect("IMPLICIT_LEADER_CONFLICT_DECISION_TABLE must be exhaustive")
            .should_coalesce;

        let Some(coalesce_plan) = should_coalesce.then(|| {
            let conflict_bug_id = conflict_bid.expect("checked overlapping bug").clone();
            let trimmed = effective_directive.trim();
            let coalesced_text =
                mux::mux2_owned(trimmed.is_empty(), title.to_string(), trimmed.to_string());
            CoalesceIntoLiveLeaderPlan {
                live_task_id: t.task_id.clone(),
                conflict_bug_id,
                assignee_agent_key: assignee_agent_key.to_string(),
                coalesced_text,
                auto_reopen_bug_ids: auto_reopen_bug_ids.to_vec(),
            }
        }) else {
            continue;
        };
        return Some(coalesce_plan);
    }
    None
}

fn route_replay_payload(
    body: &ResolvedSwarmRouteBody,
) -> Option<(String, &'static str, Option<&'static str>)> {
    let ResolvedSwarmRouteBody::ReplayExisting {
        existing_task_id,
        swarm_role_label,
        next_action_hint,
    } = body
    else {
        return None;
    };
    Some((
        existing_task_id.clone(),
        *swarm_role_label,
        *next_action_hint,
    ))
}

pub(super) fn adjudicate_swarm_classification_and_archive(
    ctx: &SwarmSpawnContext<'_>,
    resolved_box: ResolvedSwarmRoutePort,
) -> Result<AdjudicatedSwarmArchivePort, String> {
    let body = *resolved_box.0;
    let replay = route_replay_payload(&body);
    let is_replay = replay.is_some();
    let Some(()) = logic::not(is_replay).then_some(()) else {
        let (existing_task_id, swarm_role_label, next_action_hint) =
            replay.expect("replay payload checked");
        return Ok(AdjudicatedSwarmArchivePort(Box::new(
            AdjudicatedSwarmArchiveBody::ReplayExisting {
                existing_task_id,
                swarm_role_label,
                next_action_hint,
            },
        )));
    };
    let ResolvedSwarmRouteBody::Proceed {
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
    } = body
    else {
        return Err("classification_archive: expected Proceed route body".to_string());
    };

    let args = JsonOpArgs(&arguments);
    let explicit_bug_ids_field_present = arguments.get("bugIds").is_some_and(Value::is_array);
    let raw_bug_ids: Vec<String> = args
        .str_vec("bugIds")
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let explicit_caller_has_bugs = !raw_bug_ids.is_empty();
    let explicit_clear_bug_ids =
        logic::and(explicit_bug_ids_field_present, raw_bug_ids.is_empty());
    let (explicit_ticket, inheritable_parent_ticket) = resolve_explicit_and_inherited_tickets(
        ctx,
        &args,
        &dispatch_proj,
        is_cross_project,
        logic::or(explicit_caller_has_bugs, explicit_clear_bug_ids),
    )?;

    let scope = DispatchScopeKind::from_route(&route)?;
    let inherited_parent_kind = parsed_subagent_role.and(ctx.caller_snap.task_kind.or_else(|| {
        ha_types::is_tech_master_agent_key(ctx.holder).then_some(ha_types::TaskKind::Simple)
    }));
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

    let resolved_steer_target = cmp::eq(delivery_mode, DispatchDeliveryMode::Steer)
        .then(|| {
            steer_target_tid.map(String::from).or_else(|| {
                (ctx.list_agent_tasks)(&assignee_agent_key)
                    .into_iter()
                    .find(|t| {
                        logic::or(
                            cmp::eq(t.status, TaskStatus::Running),
                            cmp::eq(t.status, TaskStatus::Waiting),
                        )
                    })
                    .map(|t| t.task_id)
            })
        })
        .flatten();
    let queue_order_predecessor = cmp::eq(delivery_mode, DispatchDeliveryMode::Queue)
        .then(|| {
            after_task_id.map(String::from).or_else(|| {
                (ctx.list_agent_tasks)(&assignee_agent_key)
                    .into_iter()
                    .find(|t| {
                        logic::and(
                            cmp::ne(t.task_id.as_str(), ctx.caller_task_id),
                            logic::or3(
                                cmp::eq(t.status, TaskStatus::Running),
                                cmp::eq(t.status, TaskStatus::Queued),
                                cmp::eq(t.status, TaskStatus::Created),
                            ),
                        )
                    })
                    .map(|t| t.task_id)
            })
        })
        .flatten();
    let role_has_configured_provider = parsed_subagent_role
        .and_then(lookup_subagent_role_dispatch)
        .is_some_and(|row| (ctx.subagent_role_has_provider)(row.provider_role_key));

    let candidate_inbound_ticket_id = explicit_ticket
        .as_ref()
        .map(|t| t.ticket_id.as_str())
        .or_else(|| {
            inheritable_parent_ticket
                .as_ref()
                .map(|t| t.ticket_id.as_str())
        });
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
        has_explicit_bug_ids: logic::or(
            explicit_caller_has_bugs,
            logic::and(explicit_clear_bug_ids, explicit_ticket.is_none()),
        ),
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

    let candidate_bug_ids: Vec<String> = 'archive: {
        let ArchiveSource::ExplicitBugIds = dispatch_plan.archive_source else {
            let ArchiveSource::ExplicitTicketBugs = dispatch_plan.archive_source else {
                let ArchiveSource::ParentTaskLineage = dispatch_plan.archive_source else {
                    break 'archive Vec::new();
                };
                break 'archive (ctx.resolve_task_bug_ids)(ctx.caller_task_id);
            };
            break 'archive explicit_ticket
                .as_ref()
                .map(|t| t.bug_ids.clone())
                .unwrap_or_default();
        };
        break 'archive raw_bug_ids;
    };

    let coupled_ticket_for_kind = explicit_ticket
        .clone()
        .or_else(|| inheritable_parent_ticket.clone());
    coupled_ticket_for_kind
        .as_ref()
        .map(|coupled_tkt| -> Result<(), String> {
            validate_task_ticket_kind_coupling(
                TaskCategory::Standard,
                Some(admission.task_kind),
                Some(coupled_tkt.kind.as_str()),
                !candidate_bug_ids.is_empty(),
            )
        })
        .transpose()?;

    let (bug_ids, auto_reopen_bug_ids) = resolve_and_validate_dispatch_bugs(
        ctx,
        &dispatch_proj,
        admission,
        &candidate_bug_ids,
        explicit_caller_has_bugs,
        cmp::eq(dispatch_plan.archive_source, ArchiveSource::ParentTaskLineage),
    )?;

    let coalesce_plan = find_coalescing_live_implicit_leader(
        ctx,
        &route,
        &assignee_agent_key,
        explicit_ticket.as_ref(),
        &bug_ids,
        &title,
        &effective_directive,
        &auto_reopen_bug_ids,
    );
    let out = 'out: {
        let Some(coalesce_plan) = coalesce_plan else {
            break 'out AdjudicatedSwarmArchiveBody::Proceed {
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
            };
        };
        break 'out AdjudicatedSwarmArchiveBody::CoalesceIntoLiveLeader(Box::new(coalesce_plan));
    };
    Ok(AdjudicatedSwarmArchivePort(Box::new(out)))
}
