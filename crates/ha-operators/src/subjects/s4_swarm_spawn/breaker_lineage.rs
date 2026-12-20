use super::*;

#[derive(Debug, Clone)]
pub enum EnrichedSwarmDirectiveBody {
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
        write_scope_stripped_for_readonly: bool,
        explicit_worktree_cwd: Option<String>,
        explicit_provider_arg: Option<String>,
        resolved_steer_target: Option<String>,
        deferred: bool,
        auto_reopen_bug_ids: Vec<String>,
    },
}

/// Stage 3 -> Stage 4 port (`8B`).
#[derive(Debug, Clone)]
pub struct EnrichedSwarmDirectivePort(pub Box<EnrichedSwarmDirectiveBody>);

/// Step 3 (`s4_swarm_task_spawn`): applies write-scope & dependency policies, enforces the
/// subtask review circuit breaker, and enriches `effective_directive` with origin anchor,
/// Reviewer worker evidence, Bug context, and `forkFromTaskId` lineage.
pub(super) fn enforce_breaker_lineage_and_directive(
    ctx: &SwarmSpawnContext<'_>,
    adj_box: AdjudicatedSwarmArchivePort,
) -> Result<EnrichedSwarmDirectivePort, String> {
    let (
        arguments,
        candidate_task_id,
        title,
        mut effective_directive,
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
        mut depends_on,
        dependency_requirements,
        requires_manager_acceptance,
        mut write_scope,
        explicit_worktree_cwd,
        explicit_provider_arg,
        resolved_steer_target,
        queue_order_predecessor,
        deferred,
        auto_reopen_bug_ids,
    ) = match *adj_box.0 {
        AdjudicatedSwarmArchiveBody::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            return Ok(EnrichedSwarmDirectivePort(Box::new(
                EnrichedSwarmDirectiveBody::ReplayExisting {
                    existing_task_id,
                    swarm_role_label,
                    next_action_hint,
                },
            )));
        }
        AdjudicatedSwarmArchiveBody::CoalesceIntoLiveLeader(plan) => {
            return Ok(EnrichedSwarmDirectivePort(Box::new(
                EnrichedSwarmDirectiveBody::CoalesceIntoLiveLeader(plan),
            )));
        }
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
            explicit_worktree_cwd,
            explicit_provider_arg,
            resolved_steer_target,
            queue_order_predecessor,
            deferred,
            auto_reopen_bug_ids,
        ),
    };

    let write_scope_stripped_for_readonly = match dispatch_plan.write_scope_policy {
        WriteScopePolicy::KeepSoftHint => false,
        WriteScopePolicy::ClearForControlPlaneHandoff | WriteScopePolicy::KeepEmpty => {
            write_scope.clear();
            false
        }
        WriteScopePolicy::StripForReadonlyRoleAndFlag => {
            write_scope.clear();
            true
        }
    };

    match dispatch_plan.dependency_policy {
        DependencyPolicy::PreserveExplicit => {}
        DependencyPolicy::PreserveAndAppendQueueOrder => {
            if let Some(prev_tid) = queue_order_predecessor {
                if !depends_on.iter().any(|d| d == &prev_tid) {
                    depends_on.push(prev_tid);
                }
            }
        }
    }

    if let Some(sub_role) = parsed_subagent_role {
        let summary =
            summarize_valid_review_round(&ctx.caller_snap.review_receipts, Some(ctx.caller_task_id));
        let requires_engineering_review = (ctx.check_caller_requires_engineering_review)()?;
        let subject_to_breaker = matches!(sub_role, SubagentRole::Worker | SubagentRole::Reviewer);
        let ticket_issuer = ctx
            .caller_snap
            .ticket_id
            .as_deref()
            .and_then(|tid| (ctx.lookup_ticket)(tid))
            .map(|t| t.from_agent_key);
        let parent_agent = ctx
            .caller_snap
            .parent_task_id
            .as_deref()
            .and_then(|pid| ctx.tasks.get(pid))
            .and_then(|p| p.agent_key.clone().or_else(|| p.current_owner.clone()));
        let has_valid_escalation_recipient = has_valid_review_escalation_recipient(
            ctx.caller_snap,
            ctx.holder,
            ticket_issuer.as_deref(),
            parent_agent.as_deref(),
        );
        let action = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
            surface: ReviewCircuitBreakerSurface::TaskCreateSubtask,
            current_delivery_version: ctx.caller_snap.delivery_version,
            latest_reviewed_delivery_version: summary.latest_reviewed_delivery_version,
            latest_valid_verdict: summary.latest_valid_verdict,
            valid_rejection_count: summary.valid_rejection_count,
            requires_engineering_review,
            subject_to_breaker,
            has_valid_escalation_recipient,
        })?;
        if action != ReviewCircuitBreakerAction::Allow {
            return Err(format_review_circuit_breaker_error(
                action,
                summary.valid_rejection_count,
            ));
        }
    }

    if let Some(sub_role) = parsed_subagent_role {
        if let Some(reference) = (ctx.load_caller_origin_reference)() {
            effective_directive.push_str(&format!("\n\n{reference}"));
        }
        if !bug_ids.is_empty() {
            effective_directive.push_str(&format!("\nBug/Feature IDs: {}", bug_ids.join(", ")));
        }
        if crate::shared_chips::shared_actor_role_identity("", Some(sub_role), false).is_reviewer {
            let reviewed_version = (ctx.load_reviewer_parent_delivery_version)().ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::OperationFailed,
                    "Reviewer 派发无法从 Organ Journal 读取被审任务当前交付版本。",
                )
            })?;
            let evidence = format_reviewer_worker_evidence_from_tasks(
                ctx.caller_task_id,
                reviewed_version,
                &depends_on,
                ctx.tasks.values(),
            );
            effective_directive.push_str(&format!("\n{evidence}"));
        }
    } else if !bug_ids.is_empty() {
        let bug_ctx = (ctx.format_bugs_context)(&bug_ids);
        if !bug_ctx.is_empty() {
            effective_directive = format!("{effective_directive}{bug_ctx}");
        }
    }

    let args = JsonOpArgs(&arguments);
    let fork_from_task_id = args.alias_trimmed(&["forkFromTaskId", "fork_from_task_id"]);
    if let Some(fork_id) = fork_from_task_id {
        let src_task = ctx.tasks.get(fork_id).ok_or_else(|| {
            format_agent_error(
                AgentErrorCode::ResourceNotFound,
                &format!("forkFromTaskId 源任务不存在：{fork_id}"),
            )
        })?;
        if canonical_project_id(src_task.project_id.as_deref().unwrap_or(""))
            != canonical_project_id(&dispatch_proj)
        {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "forkFromTaskId 拒绝跨项目继承上下文：源任务 `{fork_id}` 属于项目 `{}`，目标项目为 `{dispatch_proj}`。",
                    src_task.project_id.as_deref().unwrap_or("global")
                ),
            ));
        }
        effective_directive.push_str(&format!(
            "\n\nSource: swarm.read(taskId=\"{fork_id}\", includeTranscript=false)"
        ));
    }

    Ok(EnrichedSwarmDirectivePort(Box::new(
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
        },
    )))
}
