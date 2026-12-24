// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

/// Full host execution specification for creating & binding a new Swarm task.
#[derive(Debug, Clone)]
pub struct SwarmCreateExecutionPlan {
    pub candidate_new_tid: String,
    pub dispatch_proj: String,
    pub assignee_agent_key: String,
    pub title: String,
    pub effective_directive: String,
    pub task_input: TaskCreateInput,
    pub admission: &'static SwarmDispatchAdmissionRow,
    pub mint_cross_project_ticket: bool,
    pub pre_existing_ticket_id: Option<String>,
    pub requires_inbound_ticket_bind: bool,
    pub hold_enqueue_until_ticket_bound: bool,
    pub auto_dispatch_on_create: bool,
    pub deferred: bool,
    pub bug_ids: Vec<String>,
    pub auto_reopen_bug_ids: Vec<String>,
    pub write_scope_stripped_for_readonly: bool,
    pub swarm_role_label: &'static str,
    pub post_swarm_board_brief: bool,
    pub caller_board_author_role: &'static str,
    pub next_action_hint: Option<&'static str>,
}

/// Admitted execution plan emitted by `S4SwarmTaskSpawn`.
#[derive(Debug, Clone)]
pub enum AdmittedSwarmSpawnPlan {
    ReplayExisting {
        existing_task_id: String,
        swarm_role_label: &'static str,
        next_action_hint: Option<&'static str>,
    },
    CoalesceIntoLiveLeader(Box<CoalesceIntoLiveLeaderPlan>),
    SteerExisting {
        target_task_id: String,
        directive: String,
    },
    CreateTask(Box<SwarmCreateExecutionPlan>),
}

fn replay_payload(body: &EnrichedSwarmDirectiveBody) -> Option<(String, &'static str, Option<&'static str>)> {
    let EnrichedSwarmDirectiveBody::ReplayExisting {
        existing_task_id,
        swarm_role_label,
        next_action_hint,
    } = body
    else {
        return None;
    };
    Some((existing_task_id.clone(), *swarm_role_label, *next_action_hint))
}

fn coalesce_payload(body: &EnrichedSwarmDirectiveBody) -> Option<Box<CoalesceIntoLiveLeaderPlan>> {
    let EnrichedSwarmDirectiveBody::CoalesceIntoLiveLeader(plan) = body else {
        return None;
    };
    Some(plan.clone())
}

fn route_is_same_project_handoff(route: &SwarmTopologyRoute) -> bool {
    let SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. } = route else {
        return false;
    };
    true
}

fn parent_project_crosses_boundary(dispatch_proj: &str, parent_proj: &str) -> bool {
    !is_global_project(dispatch_proj)
        && !is_global_project(parent_proj)
        && canonical_project_id(parent_proj) != canonical_project_id(dispatch_proj)
}

struct FanoutOverflowInfo {
    policy_proj: String,
    live_unblocked_workers: usize,
    max_parallel_fanout: usize,
    max_concurrency: usize,
    allow_multi_worker_fanout: bool,
}

/// Step 4 (`s4_swarm_task_spawn`): adjudicates `SteerExistingLiveTask`, parent lineage binding,
/// dead dependency-edge validation, workspace/provider/ticket resolution, and constructs the
/// complete `AdmittedSwarmSpawnPlan`.
pub(super) fn build_admitted_swarm_spawn_plan(
    ctx: &SwarmSpawnContext<'_>,
    enriched_box: EnrichedSwarmDirectivePort,
) -> Result<AdmittedSwarmSpawnPlan, String> {
    let body = *enriched_box.0;
    let replay = replay_payload(&body);
    let coalesce = coalesce_payload(&body);
    let is_replay = replay.is_some();
    let is_coalesce = coalesce.is_some();
    let Some(()) = logic::not(logic::or(is_replay, is_coalesce))
        .then_some(())
    else {
        return Ok(mux::mux2_lazy(
            is_replay,
            (replay, coalesce),
            |(replay, _)| {
                let (existing_task_id, swarm_role_label, next_action_hint) =
                    replay.expect("replay payload checked");
                AdmittedSwarmSpawnPlan::ReplayExisting {
                    existing_task_id,
                    swarm_role_label,
                    next_action_hint,
                }
            },
            |(_, coalesce)| {
                AdmittedSwarmSpawnPlan::CoalesceIntoLiveLeader(
                    coalesce.expect("coalesce payload checked"),
                )
            },
        ));
    };

    let EnrichedSwarmDirectiveBody::Proceed {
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
        write_scope_stripped_for_readonly,
        explicit_worktree_cwd,
        explicit_provider_arg,
        resolved_steer_target,
        deferred,
        auto_reopen_bug_ids,
    } = body
    else {
        return Err("admitted_plan: expected Proceed body after replay/coalesce handling".to_string());
    };

    let steer_live_branch =
        cmp::eq(dispatch_plan.start_condition, StartConditionPolicy::SteerExistingLiveTask);
    let Some(()) = logic::not(steer_live_branch).then_some(()) else {
        let target_tid = resolved_steer_target.expect("SteerExistingLiveTask requires target");
        let target_snap = ctx.tasks.get(&target_tid).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("steer 目标任务不存在：{target_tid}"),
            )
        })?;
        evaluate_swarm_send_task_admission(
            ctx.holder,
            ctx.caller_task_id,
            ctx.caller_snap.policy_subagent_role().is_some(),
            target_snap,
            Some("steer"),
            !effective_directive.trim().is_empty(),
            true,
        )?;
        return Ok(AdmittedSwarmSpawnPlan::SteerExisting {
            target_task_id: target_tid,
            directive: effective_directive,
        });
    };

    let args = JsonOpArgs(&arguments);
    let parent_arg = args.alias_trimmed(&["parentTaskId", "parent_task_id"]);
    let parent_binding = dispatch_plan.parent_binding;
    let forbid_cross = cmp::eq(parent_binding, ParentBindingPolicy::ForbiddenOnCrossProject);
    let detached = cmp::eq(
        parent_binding,
        ParentBindingPolicy::DetachedPeerFromSharedSession,
    );
    let bind_same = cmp::eq(parent_binding, ParentBindingPolicy::BindSameProjectParent);

    let forbid_violation = logic::and(forbid_cross, parent_arg.is_some());
    let Some(()) = logic::not(forbid_violation).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            "跨项目封装红线：跨项目协作严禁绑定跨项目 `parentTaskId`；跨项目边界统一通过 Ticket 回执跟踪。",
        ));
    };

    let explicit_pid = parent_arg.filter(|pid| *pid != ctx.caller_task_id);
    let detached_missing_parent =
        logic::and(detached, explicit_pid.is_some_and(|pid| !ctx.tasks.contains_key(pid)));
    let Some(()) = logic::not(detached_missing_parent).then_some(()) else {
        let explicit_pid = explicit_pid.expect("detached missing parent checked");
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("父任务 `{explicit_pid}` 不存在，拒绝创建孤儿子任务。"),
        ));
    };
    let detached_parent =
        mux::mux2_lazy(detached, explicit_pid, |pid| pid.and_then(|p| ctx.tasks.get(p)), |_| None);
    let detached_parent_proj = detached_parent.and_then(|p| p.project_id.clone());
    let detached_parent_shared = detached_parent.is_some_and(|p| (ctx.is_shared_main_session)(p));
    let detached_cross_violation = logic::and3(
        detached,
        logic::and(explicit_pid.is_some(), logic::not(detached_parent_shared)),
        detached_parent_proj
            .as_deref()
            .is_some_and(|pp| parent_project_crosses_boundary(&dispatch_proj, pp)),
    );
    let Some(()) = logic::not(detached_cross_violation).then_some(()) else {
        let explicit_pid = explicit_pid.expect("detached cross violation checked");
        let parent_proj = detached_parent_proj.expect("detached cross violation checked");
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "跨项目封装红线：禁止将项目 `{dispatch_proj}` 的任务挂载到其他项目父任务 `{explicit_pid}`（{parent_proj}）之下。"
            ),
        ));
    };

    let same_pid = parent_arg.unwrap_or(ctx.caller_task_id);
    let same_parent_proj = ctx.tasks.get(same_pid).and_then(|p| p.project_id.clone());
    let same_cross_violation = logic::and(
        bind_same,
        same_parent_proj
            .as_deref()
            .is_some_and(|pp| parent_project_crosses_boundary(&dispatch_proj, pp)),
    );
    let Some(()) = logic::not(same_cross_violation).then_some(()) else {
        let parent_proj = same_parent_proj.expect("same parent cross violation checked");
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "跨项目封装红线：禁止将项目 `{dispatch_proj}` 的任务挂载到其他项目父任务 `{same_pid}`（{parent_proj}）之下。"
            ),
        ));
    };

    let detached_value = mux::mux2_owned(
        detached_parent_shared,
        None,
        explicit_pid.map(ToString::to_string),
    );
    let same_value = mux::mux2_owned(bind_same, Some(same_pid.to_string()), None);
    let effective_parent_task_id =
        mux::mux2_owned(detached, detached_value, same_value);

    validate_task_wait_graph_admission(
        "",
        effective_parent_task_id.as_deref(),
        &depends_on,
        ctx.tasks,
    )
    .map_err(|msg| format_agent_error(AgentErrorCode::InvalidInput, &msg))?;
    validate_dependency_edges_for_dispatch(&depends_on, &dependency_requirements, ctx.tasks)
        .map_err(|msg| format_agent_error(AgentErrorCode::InvalidInput, &msg))?;

    let is_worker_role =
        crate::shared_chips::shared_actor_role_identity("", parsed_subagent_role, false).is_worker;
    let has_unsatisfied_live_dep = depends_on.iter().any(|dep_id| {
        ctx.tasks
            .get(dep_id)
            .is_some_and(|dep| !(ctx.is_task_effectively_terminal)(dep))
    });
    let fanout_branch = logic::and(is_worker_role, logic::not(has_unsatisfied_live_dep));
    let fanout_overflow: Option<FanoutOverflowInfo> = mux::mux2_lazy(
        fanout_branch,
        (),
        |_| {
            let policy_proj = target_proj_id.as_deref().unwrap_or(&dispatch_proj);
            let policy = (ctx.project_swarm_policy)(policy_proj);
            let canon_target = canonical_project_id(policy_proj);
            let live_unblocked_workers = ctx
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && crate::shared_chips::shared_actor_role_identity(
                            "",
                            t.subagent_role,
                            false,
                        )
                        .is_worker
                        && canonical_project_id(
                            t.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                        ) == canon_target
                        && !(ctx.is_task_effectively_terminal)(t)
                        && t.depends_on.iter().all(|dep_id| {
                            ctx.tasks
                                .get(dep_id)
                                .is_none_or(|dep| (ctx.is_task_effectively_terminal)(dep))
                        })
                })
                .count();
            cmp::eq(
                evaluate_swarm_fanout_admission(
                    true,
                    false,
                    live_unblocked_workers >= policy.max_parallel_fanout,
                ),
                SwarmFanoutAdmissionDecision::RejectExceedsProjectSwarmCap,
            )
            .then(|| FanoutOverflowInfo {
                policy_proj: policy_proj.to_string(),
                live_unblocked_workers,
                max_parallel_fanout: policy.max_parallel_fanout,
                max_concurrency: policy.max_concurrency,
                allow_multi_worker_fanout: policy.allow_multi_worker_fanout,
            })
        },
        |_| None,
    );
    let Some(()) = logic::not(fanout_overflow.is_some()).then_some(()) else {
        let info = fanout_overflow.expect("fanout overflow checked");
        let fanout_label = mux::mux2(info.allow_multi_worker_fanout, "开", "关");
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "项目 Swarm 并发受限：项目 {} 当前已有 {} 路活跃 Worker，达到并发扇出上限 {}（总并发={}，Swarm 并行={}）。请等待当前活跃 Worker 完成并唤醒后再派发下一路任务，或调高项目 Swarm 并发上限。",
                info.policy_proj,
                info.live_unblocked_workers,
                info.max_parallel_fanout,
                info.max_concurrency,
                fanout_label,
            ),
        ));
    };

    let target_cwd = mux::mux2_lazy(
        cmp::eq(
            dispatch_plan.workspace_source,
            WorkspaceSource::TargetProjectDefault,
        ),
        (),
        |_| (ctx.find_project_cwd)(&dispatch_proj),
        |_| {
            mux::mux2_owned(
                cmp::eq(
                    dispatch_plan.workspace_source,
                    WorkspaceSource::ExplicitWorktreeCwd,
                ),
                explicit_worktree_cwd,
                mux::mux2_owned(
                    cmp::eq(
                        dispatch_plan.workspace_source,
                        WorkspaceSource::InheritParentWorktree,
                    ),
                    ctx.caller_snap.workspace_cwd.clone(),
                    target_proj_id
                        .as_deref()
                        .and_then(|pid| (ctx.find_project_cwd)(pid)),
                ),
            )
        },
    );
    let effective_provider_id = mux::mux2_owned(
        cmp::eq(
            dispatch_plan.provider_source,
            ProviderSource::ExplicitProviderArg,
        ),
        explicit_provider_arg,
        None,
    );
    let persisted_bug_ids = mux::mux2_owned(
        dispatch_plan.persist_bug_ids_on_task,
        bug_ids.clone(),
        Vec::new(),
    );

    let ticket_binding = dispatch_plan.ticket_binding;
    let reuse_explicit_ticket = logic::or(
        cmp::eq(
            ticket_binding,
            DispatchTicketBindingPolicy::ReuseExplicitCrossTicket,
        ),
        cmp::eq(
            ticket_binding,
            DispatchTicketBindingPolicy::BindExistingInboundTicket,
        ),
    );
    let inherit_parent_ticket = cmp::eq(
        ticket_binding,
        DispatchTicketBindingPolicy::InheritActiveParentTicket,
    );
    let pre_existing_ticket_id = mux::mux2_owned(
        reuse_explicit_ticket,
        explicit_ticket.map(|t| t.ticket_id),
        mux::mux2_owned(
            inherit_parent_ticket,
            inheritable_parent_ticket.map(|t| t.ticket_id),
            None,
        ),
    );

    let requires_inbound_ticket_bind = logic::and(
        logic::or(
            cmp::eq(
                ticket_binding,
                DispatchTicketBindingPolicy::BindExistingInboundTicket,
            ),
            inherit_parent_ticket,
        ),
        pre_existing_ticket_id.is_some(),
    );
    let hold_enqueue_until_ticket_bound = cmp::eq(
        dispatch_plan.start_condition,
        StartConditionPolicy::HoldEnqueueUntilInboundTicketBound,
    );
    let auto_dispatch_on_create = logic::or(
        cmp::eq(
            dispatch_plan.start_condition,
            StartConditionPolicy::EnqueueImmediate,
        ),
        cmp::eq(
            dispatch_plan.start_condition,
            StartConditionPolicy::EnqueueWaitingDependencies,
        ),
    );
    let mint_cross_project_ticket = cmp::eq(
        ticket_binding,
        DispatchTicketBindingPolicy::MintCrossProjectTicket,
    );

    let route_handoff = route_is_same_project_handoff(&route);
    let explicit_leader_agent_key = args
        .alias_trimmed(&["leaderAgentKey", "leader_agent_key"])
        .map(ToString::to_string)
        .or_else(|| {
            mux::mux2_owned(
                parsed_subagent_role.is_some(),
                ctx.caller_snap.leader_agent_key.clone(),
                mux::mux2_owned(route_handoff, Some(assignee_agent_key.clone()), None),
            )
        });
    let explicit_model_override = args
        .alias_trimmed(&["modelOverride", "model_override"])
        .map(ToString::to_string);

    let task_input = TaskCreateInput {
        task_id: Some(candidate_task_id.clone()),
        title: title.clone(),
        directive: effective_directive.clone(),
        project_id: target_proj_id,
        parent_task_id: effective_parent_task_id,
        ticket_id: pre_existing_ticket_id.clone(),
        creator_id: Some(ctx.holder.to_string()),
        manager_id: Some(ctx.holder.to_string()),
        leader_agent_key: explicit_leader_agent_key,
        initial_owner: Some(assignee_agent_key.clone()),
        agent_key: Some(assignee_agent_key.clone()),
        workspace_cwd: target_cwd,
        subagent_role: parsed_subagent_role,
        task_kind: Some(admission.task_kind),
        provider_id: effective_provider_id,
        model_override: explicit_model_override,
        depends_on,
        dependency_requirements,
        requires_manager_acceptance,
        write_scope,
        enabled_mcp_servers: ctx.caller_snap.enabled_mcp_servers.clone(),
        bug_ids: persisted_bug_ids,
        canonical_dispatch_kind: Some(admission.wire_name.to_string()),
        delivery_event_id: explicit_delivery_id,
        ..Default::default()
    };

    let post_swarm_board_brief =
        logic::or(parsed_subagent_role.is_some(), route_handoff);
    let caller_board_author_role =
        mux::mux2(ctx.caller_snap.subagent_role.is_none(), "leader", "member");

    Ok(AdmittedSwarmSpawnPlan::CreateTask(Box::new(
        SwarmCreateExecutionPlan {
            candidate_new_tid: candidate_task_id,
            dispatch_proj,
            assignee_agent_key,
            title,
            effective_directive,
            task_input,
            admission,
            mint_cross_project_ticket,
            pre_existing_ticket_id,
            requires_inbound_ticket_bind,
            hold_enqueue_until_ticket_bound,
            auto_dispatch_on_create,
            deferred,
            bug_ids,
            auto_reopen_bug_ids,
            write_scope_stripped_for_readonly,
            swarm_role_label: swarm_role_label_for(parsed_subagent_role),
            post_swarm_board_brief,
            caller_board_author_role,
            next_action_hint: dispatch_next_action_hint(ConsoleAgentRole::from_agent_key(
                ctx.holder,
            )),
        },
    )))
}
