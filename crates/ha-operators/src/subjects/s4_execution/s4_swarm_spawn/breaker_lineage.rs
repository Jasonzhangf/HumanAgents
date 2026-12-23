// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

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

fn archive_replay_payload(
    body: &AdjudicatedSwarmArchiveBody,
) -> Option<(String, &'static str, Option<&'static str>)> {
    let AdjudicatedSwarmArchiveBody::ReplayExisting {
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

fn archive_coalesce_payload(
    body: &AdjudicatedSwarmArchiveBody,
) -> Option<Box<CoalesceIntoLiveLeaderPlan>> {
    let AdjudicatedSwarmArchiveBody::CoalesceIntoLiveLeader(plan) = body else {
        return None;
    };
    Some(plan.clone())
}

/// Step 3 (`s4_swarm_task_spawn`): applies write-scope & dependency policies, enforces the
/// subtask review circuit breaker, and enriches `effective_directive` with origin anchor,
/// Reviewer worker evidence, Bug context, and `forkFromTaskId` lineage.
pub(super) fn enforce_breaker_lineage_and_directive(
    ctx: &SwarmSpawnContext<'_>,
    adj_box: AdjudicatedSwarmArchivePort,
) -> Result<EnrichedSwarmDirectivePort, String> {
    let body = *adj_box.0;
    let replay = archive_replay_payload(&body);
    let coalesce = archive_coalesce_payload(&body);
    let is_replay = replay.is_some();
    let is_coalesce = coalesce.is_some();
    let Some(()) = logic::not(logic::or(is_replay, is_coalesce)).then_some(()) else {
        return Ok(EnrichedSwarmDirectivePort(Box::new(mux::mux2_lazy(
            is_replay,
            (replay, coalesce),
            |(replay, _)| {
                let (existing_task_id, swarm_role_label, next_action_hint) =
                    replay.expect("replay payload checked");
                EnrichedSwarmDirectiveBody::ReplayExisting {
                    existing_task_id,
                    swarm_role_label,
                    next_action_hint,
                }
            },
            |(_, coalesce)| {
                EnrichedSwarmDirectiveBody::CoalesceIntoLiveLeader(
                    coalesce.expect("coalesce payload checked"),
                )
            },
        ))));
    };
    let AdjudicatedSwarmArchiveBody::Proceed {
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
    } = body
    else {
        return Err(
            "breaker_lineage: expected Proceed body after replay/coalesce handling".to_string(),
        );
    };

    let strip_readonly = cmp::eq(
        dispatch_plan.write_scope_policy,
        WriteScopePolicy::StripForReadonlyRoleAndFlag,
    );
    let clear_scope = logic::or3(
        cmp::eq(
            dispatch_plan.write_scope_policy,
            WriteScopePolicy::ClearForControlPlaneHandoff,
        ),
        cmp::eq(
            dispatch_plan.write_scope_policy,
            WriteScopePolicy::KeepEmpty,
        ),
        strip_readonly,
    );
    clear_scope.then(|| write_scope.clear()).unwrap_or(());
    let write_scope_stripped_for_readonly = strip_readonly;

    let append_queue_order = cmp::eq(
        dispatch_plan.dependency_policy,
        DependencyPolicy::PreserveAndAppendQueueOrder,
    );
    queue_order_predecessor
        .filter(|prev_tid| {
            logic::and(
                append_queue_order,
                !depends_on.iter().any(|d| d == prev_tid),
            )
        })
        .map(|prev_tid| depends_on.push(prev_tid));

    parsed_subagent_role
        .map(|sub_role| -> Result<(), String> {
            let summary = summarize_valid_review_round(
                &ctx.caller_snap.review_receipts,
                Some(ctx.caller_task_id),
            );
            let requires_engineering_review = (ctx.check_caller_requires_engineering_review)()?;
            let subject_to_breaker = logic::or(
                cmp::eq(sub_role, SubagentRole::Worker),
                cmp::eq(sub_role, SubagentRole::Reviewer),
            );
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
            let Some(()) = cmp::eq(action, ReviewCircuitBreakerAction::Allow).then_some(()) else {
                return Err(format_review_circuit_breaker_error(
                    action,
                    summary.valid_rejection_count,
                ));
            };
            Ok(())
        })
        .transpose()?;

    parsed_subagent_role
        .map(|sub_role| -> Result<(), String> {
            (ctx.load_caller_origin_reference)().map(|reference| {
                effective_directive.push_str(&format!("\n\n{reference}"));
            });
            (!bug_ids.is_empty()).then(|| {
                effective_directive.push_str(&format!("\nBug/Feature IDs: {}", bug_ids.join(", ")));
            });
            let is_reviewer =
                crate::shared_chips::shared_actor_role_identity("", Some(sub_role), false)
                    .is_reviewer;
            let Some(()) = is_reviewer.then_some(()) else {
                return Ok(());
            };
            let reviewed_version =
                (ctx.load_reviewer_parent_delivery_version)().ok_or_else(|| {
                    format_agent_error(
                        AgentErrorCode::OperationFailed,
                        "Reviewer 派发无法从 Organ Journal 读取被审任务当前交付版本。",
                    )
                })?;
            let evidence = format_reviewer_worker_evidence_from_tasks(
                ctx.caller_task_id,
                reviewed_version,
                &depends_on,
                ctx.tasks.values().map(|v| v.as_ref()),
            );
            effective_directive.push_str(&format!("\n{evidence}"));
            Ok(())
        })
        .transpose()?;

    let bug_ctx = logic::and(parsed_subagent_role.is_none(), !bug_ids.is_empty())
        .then(|| (ctx.format_bugs_context)(&bug_ids))
        .unwrap_or_default();
    logic::not(bug_ctx.is_empty())
        .then(|| {
            effective_directive = format!("{effective_directive}{bug_ctx}");
        })
        .unwrap_or(());

    let args = JsonOpArgs(&arguments);
    let fork_from_task_id = args.alias_trimmed(&["forkFromTaskId", "fork_from_task_id"]);
    fork_from_task_id
        .map(|fork_id| -> Result<(), String> {
            let src_task = ctx.tasks.get(fork_id).ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!("forkFromTaskId 源任务不存在：{fork_id}"),
                )
            })?;
            let cross_project = cmp::ne(
                canonical_project_id(src_task.project_id.as_deref().unwrap_or("")),
                canonical_project_id(&dispatch_proj),
            );
            let Some(()) = logic::not(cross_project).then_some(()) else {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "forkFromTaskId 拒绝跨项目继承上下文：源任务 `{fork_id}` 属于项目 `{}`，目标项目为 `{dispatch_proj}`。",
                        src_task.project_id.as_deref().unwrap_or("global")
                    ),
                ));
            };
            effective_directive.push_str(&format!(
                "\n\nSource: swarm.read(taskId=\"{fork_id}\", includeTranscript=false)"
            ));
            Ok(())
        })
        .transpose()?;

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
