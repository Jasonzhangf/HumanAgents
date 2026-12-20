use super::*;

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

/// Step 4 (`s4_swarm_task_spawn`): adjudicates `SteerExistingLiveTask`, parent lineage binding,
/// dead dependency-edge validation, workspace/provider/ticket resolution, and constructs the
/// complete `AdmittedSwarmSpawnPlan`.
pub(super) fn build_admitted_swarm_spawn_plan(
    ctx: &SwarmSpawnContext<'_>,
    enriched_box: EnrichedSwarmDirectivePort,
) -> Result<AdmittedSwarmSpawnPlan, String> {
    let (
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
    ) = match *enriched_box.0 {
        EnrichedSwarmDirectiveBody::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            return Ok(AdmittedSwarmSpawnPlan::ReplayExisting {
                existing_task_id,
                swarm_role_label,
                next_action_hint,
            });
        }
        EnrichedSwarmDirectiveBody::CoalesceIntoLiveLeader(plan) => {
            return Ok(AdmittedSwarmSpawnPlan::CoalesceIntoLiveLeader(plan));
        }
        EnrichedSwarmDirectiveBody::Proceed {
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
        } => (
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
        ),
    };

    if dispatch_plan.start_condition == StartConditionPolicy::SteerExistingLiveTask {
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
            target_snap,
            Some("steer"),
            !effective_directive.trim().is_empty(),
            true,
        )?;
        return Ok(AdmittedSwarmSpawnPlan::SteerExisting {
            target_task_id: target_tid,
            directive: effective_directive,
        });
    }

    let args = JsonOpArgs(&arguments);
    let effective_parent_task_id: Option<String> = match dispatch_plan.parent_binding {
        ParentBindingPolicy::ForbiddenOnCrossProject => {
            if args
                .alias_trimmed(&["parentTaskId", "parent_task_id"])
                .is_some()
            {
                return Err(format_agent_error(
                    AgentErrorCode::CrossProjectAccessDenied,
                    "跨项目封装红线：跨项目协作严禁绑定跨项目 `parentTaskId`；跨项目边界统一通过 Ticket 回执跟踪。",
                ));
            }
            None
        }
        ParentBindingPolicy::DetachedPeerFromSharedSession => {
            if let Some(explicit_pid) = args
                .alias_trimmed(&["parentTaskId", "parent_task_id"])
                .filter(|pid| *pid != ctx.caller_task_id)
            {
                let (parent_proj, parent_is_shared) = match ctx.tasks.get(explicit_pid) {
                    Some(p) => (p.project_id.clone(), (ctx.is_shared_main_session)(p)),
                    None => {
                        return Err(format_agent_error(
                            AgentErrorCode::ResourceNotFound,
                            &format!("父任务 `{explicit_pid}` 不存在，拒绝创建孤儿子任务。"),
                        ));
                    }
                };
                if parent_is_shared {
                    None
                } else {
                    if let Some(parent_proj) = parent_proj {
                        if !is_global_project(&dispatch_proj)
                            && !is_global_project(&parent_proj)
                            && canonical_project_id(&parent_proj)
                                != canonical_project_id(&dispatch_proj)
                        {
                            return Err(format_agent_error(
                                AgentErrorCode::CrossProjectAccessDenied,
                                &format!(
                                    "跨项目封装红线：禁止将项目 `{dispatch_proj}` 的任务挂载到其他项目父任务 `{explicit_pid}`（{parent_proj}）之下。"
                                ),
                            ));
                        }
                    }
                    Some(explicit_pid.to_string())
                }
            } else {
                None
            }
        }
        ParentBindingPolicy::BindSameProjectParent => {
            let pid = args
                .alias_trimmed(&["parentTaskId", "parent_task_id"])
                .unwrap_or(ctx.caller_task_id);
            if let Some(parent_proj) = ctx.tasks.get(pid).and_then(|p| p.project_id.clone()) {
                if !is_global_project(&dispatch_proj)
                    && !is_global_project(&parent_proj)
                    && canonical_project_id(&parent_proj) != canonical_project_id(&dispatch_proj)
                {
                    return Err(format_agent_error(
                        AgentErrorCode::CrossProjectAccessDenied,
                        &format!(
                            "跨项目封装红线：禁止将项目 `{dispatch_proj}` 的任务挂载到其他项目父任务 `{pid}`（{parent_proj}）之下。"
                        ),
                    ));
                }
            }
            Some(pid.to_string())
        }
    };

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
    if is_worker_role && !has_unsatisfied_live_dep {
        let policy_proj = target_proj_id.as_deref().unwrap_or(&dispatch_proj);
        let policy = (ctx.project_swarm_policy)(policy_proj);
        let canon_target = canonical_project_id(policy_proj);
        let live_unblocked_workers = ctx
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && crate::shared_chips::shared_actor_role_identity("", t.subagent_role, false)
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
        if evaluate_swarm_fanout_admission(
            true,
            false,
            live_unblocked_workers >= policy.max_parallel_fanout,
        ) == SwarmFanoutAdmissionDecision::RejectExceedsProjectSwarmCap
        {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "项目 Swarm 并发受限：项目 {} 当前已有 {} 路活跃 Worker，达到并发扇出上限 {}（总并发={}，Swarm 并行={}）。请等待当前活跃 Worker 完成并唤醒后再派发下一路任务，或调高项目 Swarm 并发上限。",
                    policy_proj,
                    live_unblocked_workers,
                    policy.max_parallel_fanout,
                    policy.max_concurrency,
                    if policy.allow_multi_worker_fanout {
                        "开"
                    } else {
                        "关"
                    },
                ),
            ));
        }
    }

    let target_cwd = match dispatch_plan.workspace_source {
        WorkspaceSource::TargetProjectDefault => (ctx.find_project_cwd)(&dispatch_proj),
        WorkspaceSource::ExplicitWorktreeCwd => explicit_worktree_cwd,
        WorkspaceSource::InheritParentWorktree => ctx.caller_snap.workspace_cwd.clone(),
        WorkspaceSource::FallbackProjectCwd => target_proj_id
            .as_deref()
            .and_then(|pid| (ctx.find_project_cwd)(pid)),
    };
    let effective_provider_id = match dispatch_plan.provider_source {
        ProviderSource::SubagentRoleConfiguredDefault | ProviderSource::RuntimeRoleDefault => None,
        ProviderSource::ExplicitProviderArg => explicit_provider_arg,
    };
    let persisted_bug_ids = if dispatch_plan.persist_bug_ids_on_task {
        bug_ids.clone()
    } else {
        Vec::new()
    };

    let pre_existing_ticket_id = match dispatch_plan.ticket_binding {
        DispatchTicketBindingPolicy::ReuseExplicitCrossTicket
        | DispatchTicketBindingPolicy::BindExistingInboundTicket => {
            explicit_ticket.map(|t| t.ticket_id)
        }
        DispatchTicketBindingPolicy::InheritActiveParentTicket => {
            inheritable_parent_ticket.map(|t| t.ticket_id)
        }
        DispatchTicketBindingPolicy::MintCrossProjectTicket
        | DispatchTicketBindingPolicy::NoTicket => None,
    };

    let requires_inbound_ticket_bind = matches!(
        dispatch_plan.ticket_binding,
        DispatchTicketBindingPolicy::BindExistingInboundTicket
            | DispatchTicketBindingPolicy::InheritActiveParentTicket
    ) && pre_existing_ticket_id.is_some();
    let hold_enqueue_until_ticket_bound =
        dispatch_plan.start_condition == StartConditionPolicy::HoldEnqueueUntilInboundTicketBound;
    let auto_dispatch_on_create = matches!(
        dispatch_plan.start_condition,
        StartConditionPolicy::EnqueueImmediate | StartConditionPolicy::EnqueueWaitingDependencies
    );
    let mint_cross_project_ticket =
        dispatch_plan.ticket_binding == DispatchTicketBindingPolicy::MintCrossProjectTicket;

    let explicit_leader_agent_key = args
        .alias_trimmed(&["leaderAgentKey", "leader_agent_key"])
        .map(ToString::to_string)
        .or_else(|| {
            if parsed_subagent_role.is_some() {
                ctx.caller_snap.leader_agent_key.clone()
            } else if matches!(
                route,
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
            ) {
                Some(assignee_agent_key.clone())
            } else {
                None
            }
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

    let post_swarm_board_brief = parsed_subagent_role.is_some()
        || matches!(
            route,
            SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
        );
    let caller_board_author_role = if ctx.caller_snap.subagent_role.is_none() {
        "leader"
    } else {
        "member"
    };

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
