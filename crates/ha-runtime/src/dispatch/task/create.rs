use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::fsm::dispatch_policy_op::{
    dispatch_next_action_hint, evaluate_dispatch_kind_admission_with_source,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    evaluate_task_create_dispatch_plan, lookup_subagent_role_dispatch,
    parse_dispatch_delivery_mode, validate_dispatch_archive_facts, ArchiveSource,
    DependencyPolicy, DispatchBugFact, DispatchDeliveryMode, DispatchScopeKind,
    DispatchTicketBindingPolicy, ParentBindingPolicy, ProviderSource, StartConditionPolicy,
    SwarmTopologyRoute, TaskCreateDispatchFacts, WorkspaceSource, WriteScopePolicy,
    MAX_TASK_DERIVATION_DEPTH,
};
use ha_operators::fsm::{format_agent_error, AgentErrorCode};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{ConsoleAgentRole, SubagentRole, TaskStage, TaskStatus, TicketStatus};
use serde_json::{json, Value};

// Authoritative archive lineage is folded directly into `TaskSnapshot.bug_ids` from `task.created`
// and resolved via `KernelRuntime::resolve_bug_ids_for_task` without any bounded journal tail scan.

fn is_active_ticket_status(status: TicketStatus) -> bool {
    matches!(
        status,
        TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
    )
}

fn check_subtask_review_circuit_breaker(
    ctx: &KernelToolCtx<'_>,
    sub_role: SubagentRole,
) -> Result<(), String> {
    use ha_operators::review_op::{
        evaluate_review_circuit_breaker, format_review_circuit_breaker_error,
        has_valid_review_escalation_recipient, summarize_valid_review_round,
        ReviewCircuitBreakerAction, ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
    };

    let summary = summarize_valid_review_round(&ctx.snap.review_receipts, Some(ctx.task_id));
    let requires_engineering_review = ctx
        .rt
        .task_requires_plan_and_review(ctx.task_id)
        .map_err(|e| e.to_string())?;
    let subject_to_breaker = matches!(
        sub_role,
        SubagentRole::Planner | SubagentRole::Worker | SubagentRole::Reviewer
    );
    let ticket_issuer = ctx
        .snap
        .ticket_id
        .as_deref()
        .and_then(|tid| ctx.rt.get_structured_ticket(tid))
        .map(|t| t.from_agent_key);
    let parent_agent = ctx
        .snap
        .parent_task_id
        .as_deref()
        .and_then(|pid| ctx.rt.get_task(pid))
        .and_then(|p| p.snapshot.agent_key.or(p.snapshot.current_owner));
    let has_valid_escalation_recipient = has_valid_review_escalation_recipient(
        ctx.snap,
        ctx.holder,
        ticket_issuer.as_deref(),
        parent_agent.as_deref(),
    );

    let action = evaluate_review_circuit_breaker(ReviewCircuitBreakerFacts {
        surface: ReviewCircuitBreakerSurface::TaskCreateSubtask,
        current_delivery_version: ctx.snap.delivery_version,
        latest_reviewed_delivery_version: summary.latest_reviewed_delivery_version,
        latest_valid_verdict: summary.latest_valid_verdict,
        valid_rejection_count: summary.valid_rejection_count,
        requires_engineering_review,
        subject_to_breaker,
        has_valid_escalation_recipient,
    })?;

    match action {
        ReviewCircuitBreakerAction::Allow => Ok(()),
        other => Err(format_review_circuit_breaker_error(
            other,
            summary.valid_rejection_count,
        )),
    }
}

pub(super) fn op_task_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        if let Some(shards) = ctx.call.arguments.get("shards").and_then(Value::as_array) {
            if !shards.is_empty() {
                if shards.len() > 16 {
                    return Err(format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("shards 批量派发最多支持 16 个分片（当前 {} 个）。", shards.len()),
                    ));
                }
                let base_title = ctx.args.trimmed_or("title", "子任务");
                let mut results = Vec::with_capacity(shards.len());
                for (idx, shard) in shards.iter().enumerate() {
                    let shard_obj = shard.as_object().ok_or_else(|| {
                        format_agent_error(
                            AgentErrorCode::InvalidInput,
                            &format!("shards[{idx}] 必须是 JSON 对象。"),
                        )
                    })?;
                    let mut shard_args = ctx.call.arguments.clone();
                    shard_args.remove("shards");
                    for (k, v) in shard_obj {
                        shard_args.insert(k.clone(), v.clone());
                    }
                    if !shard_obj.contains_key("title") {
                        shard_args.insert(
                            "title".into(),
                            Value::String(format!("{base_title} #{}", idx + 1)),
                        );
                    }
                    let mut shard_call = ctx.call.clone();
                    shard_call.call_id = format!("{}:shard:{idx}", ctx.call.call_id);
                    shard_call.arguments = shard_args;
                    let shard_ctx = KernelToolCtx {
                        rt: ctx.rt,
                        task_id: ctx.task_id,
                        snap: ctx.snap,
                        holder: ctx.holder,
                        call: &shard_call,
                        args: ha_types::JsonOpArgs(&shard_call.arguments),
                        turn_file_changes: ctx.turn_file_changes,
                    };
                    results.push(execute_single_swarm_spawn(shard_ctx).await?);
                }
                return ok_json(json!({
                    "ok": true,
                    "sharded": true,
                    "count": results.len(),
                    "tasks": results,
                }));
            }
        }
        let val = execute_single_swarm_spawn(ctx).await?;
        ok_json(val)
    })
}

async fn execute_single_swarm_spawn(ctx: KernelToolCtx<'_>) -> Result<Value, String> {
        let title = ctx.args.trimmed_or("title", "子任务").to_string();
        let mut effective_directive = ctx.args.str_or("directive", "").to_string();

        // 1. Authoritative Role, Single-Swarm-Leader & Cross-Project Encapsulation Verdict
        let explicit_to_agent = ctx.args.trimmed("toAgentKey");
        let raw_requested_role = ctx
            .args
            .alias_trimmed(&["role", "subagentRole", "subagent_role"]);
        let route = evaluate_swarm_role_and_target_admission(
            ctx.holder,
            ctx.snap.subagent_role,
            ctx.snap.is_design_member(),
            ctx.snap.project_id.as_deref(),
            explicit_to_agent,
            raw_requested_role,
        )?;

        let ancestor_depth = ctx.rt.task_ancestor_depth(ctx.snap);
        if ancestor_depth >= MAX_TASK_DERIVATION_DEPTH {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "递归深度安全熔断（当前深度 {ancestor_depth} 已达上限 {MAX_TASK_DERIVATION_DEPTH}）：禁止继续向下拆分子任务。"
                ),
            ));
        }

        let (is_cross_project, dispatch_proj, assignee_agent_key, parsed_subagent_role) =
            match &route {
                SwarmTopologyRoute::CrossProjectToTargetExplicit {
                    target_project_id,
                    target_explicit_key,
                } => {
                    if !ha_types::is_global_project(target_project_id)
                        && !ctx.rt.project_exists(target_project_id)
                    {
                        return Err(format_agent_error(
                            AgentErrorCode::ResourceNotFound,
                            &format!(
                                "目标项目不存在：{target_project_id}，拒绝跨项目派发（请先通过 swarm.list 核对已注册项目）。"
                            ),
                        ));
                    }
                    (
                        true,
                        target_project_id.clone(),
                        target_explicit_key.clone(),
                        None,
                    )
                }
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                    project_id,
                    implicit_leader_key,
                } => (false, project_id.clone(), implicit_leader_key.clone(), None),
                SwarmTopologyRoute::SameProjectSpawnSubagent {
                    project_id,
                    assignee_agent_key,
                    subagent_role,
                } => (
                    false,
                    project_id.clone(),
                    assignee_agent_key.clone(),
                    Some(*subagent_role),
                ),
            };

        let target_proj_id = if ha_types::is_global_project(&dispatch_proj) {
            ctx.snap
                .project_id
                .clone()
                .filter(|p| !is_cross_project && !p.trim().is_empty())
                .or_else(|| Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()))
        } else {
            Some(dispatch_proj.clone())
        };

        // 2. Explicit Ticket Validation (Never auto-mint synthetic tickets on same-project execution!)
        let explicit_ticket_arg = ctx
            .args
            .alias_trimmed(&["ticketId", "ticket_id"])
            .filter(|s| !s.is_empty());
        let explicit_ticket = if let Some(req_tid) = explicit_ticket_arg {
            let t = ctx.rt.get_structured_ticket(req_tid).ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!("派发契约拒绝：指定的 ticketId `{req_tid}` 不存在。"),
                )
            })?;
            if ha_types::canonical_project_id(&t.project_id)
                != ha_types::canonical_project_id(&dispatch_proj)
            {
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

        let scope = DispatchScopeKind::from_route(&route)?;

        // 3. Authoritative Task Classification Admission (`TASK_KIND_SOURCE_TABLE` + `SWARM_DISPATCH_ADMISSION_TABLE`)
        let raw_task_kind = ctx.args.alias_trimmed(&["taskKind", "kind"]);
        let raw_gate_tier = ctx
            .args
            .alias_trimmed(&["gateTier", "taskTier", "complexity"]);
        let inherited_parent_kind = if parsed_subagent_role.is_some() {
            ctx.snap.task_kind
        } else {
            None
        };
        let resolved_kind = evaluate_dispatch_kind_admission_with_source(
            raw_task_kind,
            raw_gate_tier,
            parsed_subagent_role,
            inherited_parent_kind,
            explicit_ticket.as_ref().map(|t| t.kind.as_str()),
        )?;
        let admission = resolved_kind.admission;

        // 4. Collect pure dispatch facts and evaluate the unified static Dispatch Plan via `appsdk_table_engine`
        let raw_bug_ids: Vec<String> = ctx
            .args
            .str_vec("bugIds")
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let explicit_caller_has_bugs = !raw_bug_ids.is_empty();
        let inheritable_parent_ticket = if !is_cross_project && !explicit_caller_has_bugs {
            ctx.snap.ticket_id.as_deref().and_then(|ptid| {
                ctx.rt.get_structured_ticket(ptid).filter(|t| {
                    is_active_ticket_status(t.status)
                        && ha_types::canonical_project_id(&t.project_id)
                            == ha_types::canonical_project_id(&dispatch_proj)
                })
            })
        } else {
            None
        };

        let mut depends_on = ctx.args.str_vec("dependsOn");
        let mut dependency_requirements = std::collections::BTreeMap::new();
        if let Some(requirements) = ctx
            .call
            .arguments
            .get("dependencyRequirements")
            .and_then(Value::as_object)
        {
            for (dependency_id, raw_requirement) in requirements {
                let requirement = match raw_requirement.as_str() {
                    Some("submitted") => ha_types::DependencyRequirement::Submitted,
                    Some("accepted") => ha_types::DependencyRequirement::Accepted,
                    Some("verified") => ha_types::DependencyRequirement::Verified,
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
        let requires_manager_acceptance = ctx.args.bool_or("requiresManagerAcceptance", false);
        let mut write_scope = ctx.args.str_vec("writeScope");
        let explicit_worktree_cwd = ctx
            .args
            .alias_trimmed(&["workspaceCwd", "workspace_cwd"])
            .map(ToString::to_string);
        let explicit_provider_arg = ctx.args.trimmed("providerId").map(String::from);
        let delivery_mode = parse_dispatch_delivery_mode(
            ctx.args.alias_trimmed(&["deliveryMode", "delivery_mode"]),
        )?;
        let steer_target_tid = ctx.args.alias_trimmed(&["targetTaskId", "target_task_id"]);
        let after_task_id = ctx.args.alias_trimmed(&["afterTaskId", "after_task_id"]);
        let deferred = ctx.args.bool_or("deferred", false);

        let resolved_steer_target = if delivery_mode == DispatchDeliveryMode::Steer {
            steer_target_tid.map(String::from).or_else(|| {
                ctx.rt
                    .list_tasks_for_agent(Some(&assignee_agent_key))
                    .into_iter()
                    .find(|t| {
                        matches!(t.snapshot.status, TaskStatus::Running | TaskStatus::Waiting)
                    })
                    .map(|t| t.snapshot.task_id)
            })
        } else {
            None
        };
        let queue_order_predecessor = if delivery_mode == DispatchDeliveryMode::Queue {
            after_task_id.map(String::from).or_else(|| {
                ctx.rt
                    .list_tasks_for_agent(Some(&assignee_agent_key))
                    .into_iter()
                    .find(|t| {
                        t.snapshot.task_id != ctx.task_id
                            && matches!(
                                t.snapshot.status,
                                TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                            )
                    })
                    .map(|t| t.snapshot.task_id)
            })
        } else {
            None
        };
        let role_has_configured_provider = parsed_subagent_role
            .and_then(lookup_subagent_role_dispatch)
            .is_some_and(|row| ctx.rt.subagent_role_has_provider(row.provider_role_key));
        let candidate_inbound_ticket_id = explicit_ticket
            .as_ref()
            .map(|t| t.ticket_id.as_str())
            .or_else(|| inheritable_parent_ticket.as_ref().map(|t| t.ticket_id.as_str()));
        let has_reusable_implicit_for_ticket = !is_cross_project
            && parsed_subagent_role.is_none()
            && candidate_inbound_ticket_id.is_some_and(|tkt| {
                let st = ctx.rt.read_state();
                st.tasks.values().any(|t| {
                    !t.archived
                        && t.subagent_role.is_none()
                        && t.agent_key.as_deref() == Some(assignee_agent_key.as_str())
                        && t.stage != Some(TaskStage::Closed)
                        && !matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked)
                        && t.ticket_id.as_deref() == Some(tkt)
                })
            });
        let will_have_dependencies = !depends_on.is_empty()
            || (delivery_mode == DispatchDeliveryMode::Queue && queue_order_predecessor.is_some());

        let dispatch_plan = evaluate_task_create_dispatch_plan(TaskCreateDispatchFacts {
            scope,
            caller_is_shared_main_session: crate::KernelRuntime::is_shared_main_session_task(ctx.snap),
            task_kind_source: resolved_kind.source,
            delivery_mode,
            has_explicit_bug_ids: explicit_caller_has_bugs,
            has_explicit_ticket: explicit_ticket.is_some(),
            has_inheritable_parent_ticket: inheritable_parent_ticket.is_some(),
            has_explicit_worktree_cwd: explicit_worktree_cwd.is_some(),
            has_parent_worktree_cwd: ctx
                .snap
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

        // Execute archive source verdict from `dispatch_plan`
        let candidate_bug_ids: Vec<String> = match dispatch_plan.archive_source {
            ArchiveSource::ExplicitBugIds => raw_bug_ids,
            ArchiveSource::ExplicitTicketBugs => explicit_ticket
                .as_ref()
                .map(|t| t.bug_ids.clone())
                .unwrap_or_default(),
            ArchiveSource::ParentTaskLineage => ctx.rt.resolve_bug_ids_for_task(ctx.task_id),
            ArchiveSource::NoneRequiredOrEmpty => Vec::new(),
        };

        let coupled_ticket_for_kind = explicit_ticket
            .clone()
            .or_else(|| inheritable_parent_ticket.clone());
        if let Some(ref coupled_tkt) = coupled_ticket_for_kind {
            ha_operators::fsm::validate_task_ticket_kind_coupling(
                ha_types::TaskCategory::Standard,
                Some(admission.task_kind),
                Some(coupled_tkt.kind.as_str()),
                !candidate_bug_ids.is_empty(),
            )?;
        }

        let mut resolved_bug_facts = Vec::new();
        let mut missing_bug_ids = Vec::new();
        for bid in &candidate_bug_ids {
            match ctx.rt.get_bug(bid) {
                Some(b) => resolved_bug_facts.push(DispatchBugFact {
                    bug_id: b.bug_id.clone(),
                    project_id: b.project_id.clone(),
                    kind: b.kind,
                    is_closed_like: b.status.is_closed_like(),
                }),
                None => {
                    if explicit_caller_has_bugs {
                        missing_bug_ids.push(bid.clone());
                    }
                }
            }
        }
        let bug_ids = validate_dispatch_archive_facts(
            &dispatch_proj,
            admission,
            &resolved_bug_facts,
            &missing_bug_ids,
        )?;

        // 5. Contract 2: Single Implicit Swarm Leader Guard
        if matches!(
            route,
            SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
        ) && ((!bug_ids.is_empty() && admission.archive_requirement.requires_archive())
            || explicit_ticket.is_some())
        {
            let live_implicit_ids: Vec<(String, Option<String>)> = {
                let st = ctx.rt.read_state();
                st.tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && t.subagent_role.is_none()
                            && t.agent_key.as_deref() == Some(assignee_agent_key.as_str())
                            && t.stage != Some(TaskStage::Closed)
                            && !crate::KernelRuntime::effective_task_status_in_state(&st, t)
                                .is_terminal()
                    })
                    .map(|t| (t.task_id.clone(), t.ticket_id.clone()))
                    .collect()
            };
            for (live_tid, live_tkt) in live_implicit_ids {
                if let Some(ref req_tkt) = explicit_ticket {
                    if live_tkt.as_deref() == Some(req_tkt.ticket_id.as_str()) {
                        continue;
                    }
                }
                if !bug_ids.is_empty() {
                    let live_bugs = ctx.rt.resolve_bug_ids_for_task(&live_tid);
                    if let Some(conflict_bid) = bug_ids.iter().find(|bid| {
                        live_bugs
                            .iter()
                            .any(|lb| lb.eq_ignore_ascii_case(bid.as_str()))
                    }) {
                        return Err(format_agent_error(
                            AgentErrorCode::LiveChildrenBlockClose,
                            &format!(
                                "唯一执行负责人红线：业务档案 `{conflict_bid}` 已由活跃 Implicit Swarm Leader（{live_tid}）唯一负责编排，严禁将同一工程任务并行拆给多个 Implicit Leader；请使用 swarm.send(taskId=\"{live_tid}\", ...) 协作或等待其收口。"
                            ),
                        ));
                    }
                }
            }
        }

        // 6. Execute writeScope policy, dependency policy & subagent circuit breaker from `dispatch_plan`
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
            check_subtask_review_circuit_breaker(&ctx, sub_role)?;

            if sub_role == SubagentRole::Reviewer {
                let conflicting_live_reviewer = ctx.rt.read_state().tasks.values().any(|t| {
                    if t.archived
                        || t.parent_task_id.as_deref() != Some(ctx.task_id)
                        || t.subagent_role != Some(SubagentRole::Reviewer)
                        || t.stage == Some(TaskStage::Closed)
                        || !matches!(
                            t.status,
                            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                        )
                    {
                        return false;
                    }
                    // Allow parallel Reviewers with disjoint explicit `dependsOn` targets;
                    // block only when either lacks `dependsOn` or their `dependsOn` sets overlap.
                    if t.depends_on.is_empty() || depends_on.is_empty() {
                        return true;
                    }
                    t.depends_on
                        .iter()
                        .any(|d| depends_on.iter().any(|nd| nd == d))
                });
                if conflicting_live_reviewer {
                    return Err(format_agent_error(
                        AgentErrorCode::LiveChildrenBlockClose,
                        "审查去重熔断：当前任务下已存在覆盖重叠目标（或未声明 dependsOn）的活跃 Reviewer，禁止并发重复派发冲突 Reviewer。",
                    ));
                }
            }

            let norm_new_title = title.trim().to_lowercase();
            if !norm_new_title.is_empty() {
                let dup_child = ctx.rt.read_state().tasks.values().find_map(|t| {
                    (!t.archived
                        && t.parent_task_id.as_deref() == Some(ctx.task_id)
                        && t.subagent_role == Some(sub_role)
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(
                            t.status,
                            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                        )
                        && t.title.trim().to_lowercase() == norm_new_title)
                        .then(|| (t.task_id.clone(), t.status))
                });
                if let Some((dup_id, dup_status)) = dup_child {
                    return Ok(json!({
                        "taskId": dup_id,
                        "status": dup_status,
                        "reused": true,
                        "inheritedBugIds": bug_ids,
                        "note": "已存在同名活跃子任务，直接复用以避免重复派发克隆。",
                    }));
                }
            }
        }

        // Enrich directive context deterministically (structured metadata drives control flow; text is context-only)
        if let Some(sub_role) = parsed_subagent_role {
            if matches!(sub_role, SubagentRole::Planner | SubagentRole::Reviewer) {
                if let Some(anchor) = ctx.rt.resolve_origin_anchor_for_task(ctx.task_id) {
                    effective_directive = format!("{anchor}\n\n{effective_directive}");
                }
                if sub_role == SubagentRole::Reviewer {
                    let reviewed_version = ctx
                        .rt
                        .store
                        .rebuild_task_snapshot(ctx.task_id)
                        .map(|parent| parent.delivery_version)
                        .ok_or_else(|| {
                            format_agent_error(
                                AgentErrorCode::OperationFailed,
                                "Reviewer 派发无法从 Organ Journal 读取被审任务当前交付版本。",
                            )
                        })?;
                    if let Some(evidence) = format_reviewer_worker_evidence(
                        ctx.rt,
                        ctx.task_id,
                        reviewed_version,
                    ) {
                        effective_directive = format!("{effective_directive}\n\n{evidence}");
                    }
                }
            } else if sub_role == SubagentRole::Worker {
                let (planner_contract, _) = ctx.rt.planner_dispatch_evidence(ctx.task_id);
                if let Some((pid_task, ptitle, psummary)) = planner_contract {
                    effective_directive = format!(
                        "[Planner Evidence · {pid_task} ({ptitle})]\n{psummary}\n\n{effective_directive}"
                    );
                }
            }
        }
        if !bug_ids.is_empty() {
            let bug_ctx = ctx.rt.format_bugs_context_for_ticket(&bug_ids);
            if !bug_ctx.is_empty() {
                effective_directive = format!("{effective_directive}{bug_ctx}");
            }
        }
        let fork_from_task_id = ctx
            .args
            .alias_trimmed(&["forkFromTaskId", "fork_from_task_id"])
            .map(ToString::to_string);
        if let Some(ref fork_id) = fork_from_task_id {
            let src_task = ctx.rt.get_task(fork_id).ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!("forkFromTaskId 源任务不存在：{fork_id}"),
                )
            })?;
            if ha_types::canonical_project_id(src_task.snapshot.project_id.as_deref().unwrap_or(""))
                != ha_types::canonical_project_id(&dispatch_proj)
            {
                return Err(format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!(
                        "forkFromTaskId 拒绝跨项目继承上下文：源任务 `{fork_id}` 属于项目 `{}`，目标项目为 `{dispatch_proj}`。",
                        src_task.snapshot.project_id.as_deref().unwrap_or("global")
                    ),
                ));
            }
            let digest = format_fork_context_digest(ctx.rt, &src_task.snapshot);
            if !digest.is_empty() {
                effective_directive = format!(
                    "<inherited-context from_task_id=\"{fork_id}\" title=\"{}\">\n{digest}\n</inherited-context>\n\n{effective_directive}",
                    src_task.snapshot.title
                );
            }
        }

        // 7. Execute StartCondition (`SteerExistingLiveTask`) & Pre-Write Unified Wait-Graph Validation
        if dispatch_plan.start_condition == StartConditionPolicy::SteerExistingLiveTask {
            let target_tid = resolved_steer_target.expect("SteerExistingLiveTask requires target");
            let target_snap = ctx
                .rt
                .get_task(&target_tid)
                .ok_or_else(|| {
                    format_agent_error(
                        AgentErrorCode::ResourceNotFound,
                        &format!("steer 目标任务不存在：{target_tid}"),
                    )
                })?
                .snapshot;
            evaluate_swarm_send_task_admission(
                ctx.holder,
                ctx.task_id,
                &target_snap,
                Some("steer"),
                !effective_directive.trim().is_empty(),
                true,
            )?;
            let steered = ctx
                .rt
                .steer_task(&target_tid, &effective_directive, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            return Ok(json!({
                "steered": true,
                "deliveryMode": "steer",
                "taskId": target_tid,
                "task": steered,
            }));
        }

        // Execute parent binding verdict from `dispatch_plan`
        let effective_parent_task_id: Option<String> = match dispatch_plan.parent_binding {
            ParentBindingPolicy::ForbiddenOnCrossProject => {
                if ctx
                    .args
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
                if let Some(explicit_pid) = ctx
                    .args
                    .alias_trimmed(&["parentTaskId", "parent_task_id"])
                    .filter(|pid| *pid != ctx.task_id)
                {
                    let (parent_proj, parent_is_shared) = {
                        let st = ctx.rt.read_state();
                        match st.tasks.get(explicit_pid) {
                            Some(p) => (
                                p.project_id.clone(),
                                crate::KernelRuntime::is_shared_main_session_task(p),
                            ),
                            None => (None, false),
                        }
                    };
                    if parent_is_shared {
                        None
                    } else {
                        if let Some(parent_proj) = parent_proj {
                            if !ha_types::is_global_project(&dispatch_proj)
                                && !ha_types::is_global_project(&parent_proj)
                                && ha_types::canonical_project_id(&parent_proj)
                                    != ha_types::canonical_project_id(&dispatch_proj)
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
                let pid = ctx
                    .args
                    .alias_trimmed(&["parentTaskId", "parent_task_id"])
                    .unwrap_or(ctx.task_id);
                if let Some(parent_proj) = ctx
                    .rt
                    .read_state()
                    .tasks
                    .get(pid)
                    .and_then(|p| p.project_id.clone())
                {
                    if !ha_types::is_global_project(&dispatch_proj)
                        && !ha_types::is_global_project(&parent_proj)
                        && ha_types::canonical_project_id(&parent_proj)
                            != ha_types::canonical_project_id(&dispatch_proj)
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

        // Pre-write Wait-For Graph cycle check BEFORE any ticket creation or task persistence!
        let candidate_new_tid = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        {
            let st = ctx.rt.read_state();
            ha_operators::dag_sched_op::validate_task_wait_graph_admission(
                &candidate_new_tid,
                effective_parent_task_id.as_deref(),
                &depends_on,
                &st.tasks,
            )
            .map_err(|msg| format_agent_error(AgentErrorCode::InvalidInput, &msg))?;
        }

        // Execute workspace & provider source verdicts from `dispatch_plan`
        let target_cwd = match dispatch_plan.workspace_source {
            WorkspaceSource::TargetProjectDefault => ctx.rt.find_project_cwd(&dispatch_proj),
            WorkspaceSource::ExplicitWorktreeCwd => explicit_worktree_cwd,
            WorkspaceSource::InheritParentWorktree => ctx.snap.workspace_cwd.clone(),
            WorkspaceSource::FallbackProjectCwd => target_proj_id
                .as_deref()
                .and_then(|pid| ctx.rt.find_project_cwd(pid)),
        };
        let effective_provider_id = match dispatch_plan.provider_source {
            ProviderSource::SubagentRoleConfiguredDefault | ProviderSource::RuntimeRoleDefault => {
                None
            }
            ProviderSource::ExplicitProviderArg => explicit_provider_arg,
        };

        // 8. Execute Ticket Binding & Start Condition verdicts with Truthful Error Propagation
        let (bound_ticket_id, newly_minted_cross_ticket) = match dispatch_plan.ticket_binding {
            DispatchTicketBindingPolicy::ReuseExplicitCrossTicket
            | DispatchTicketBindingPolicy::BindExistingInboundTicket => (
                explicit_ticket.map(|t| t.ticket_id),
                false,
            ),
            DispatchTicketBindingPolicy::MintCrossProjectTicket => {
                let created_tkt = ctx
                    .rt
                    .create_structured_ticket_with_wakeup_opt(
                        &dispatch_proj,
                        admission.wire_name,
                        &title,
                        &effective_directive,
                        Some(&assignee_agent_key),
                        ctx.holder,
                        Some(ctx.task_id),
                        &bug_ids,
                        None,
                        true,
                    )
                    .map_err(|e| e.to_string())?;
                (Some(created_tkt.ticket_id), true)
            }
            DispatchTicketBindingPolicy::InheritActiveParentTicket => (
                inheritable_parent_ticket.map(|t| t.ticket_id),
                false,
            ),
            DispatchTicketBindingPolicy::NoTicket => (None, false),
        };

        let explicit_delivery_id = ctx
            .args
            .alias_trimmed(&["deliveryEventId", "deliveryId", "eventId"])
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let persisted_bug_ids = if dispatch_plan.persist_bug_ids_on_task {
            bug_ids.clone()
        } else {
            Vec::new()
        };

        let requires_inbound_ticket_bind = matches!(
            dispatch_plan.ticket_binding,
            DispatchTicketBindingPolicy::BindExistingInboundTicket
                | DispatchTicketBindingPolicy::InheritActiveParentTicket
        ) && bound_ticket_id.is_some();
        let hold_enqueue_until_ticket_bound = dispatch_plan.start_condition
            == StartConditionPolicy::HoldEnqueueUntilInboundTicketBound;
        let auto_dispatch_on_create = matches!(
            dispatch_plan.start_condition,
            StartConditionPolicy::EnqueueImmediate
                | StartConditionPolicy::EnqueueWaitingDependencies
        );

        let explicit_leader_agent_key = ctx
            .args
            .alias_trimmed(&["leaderAgentKey", "leader_agent_key"])
            .map(ToString::to_string)
            .or_else(|| {
                if parsed_subagent_role.is_some() {
                    ctx.snap.leader_agent_key.clone()
                } else if matches!(
                    route,
                    SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
                ) {
                    Some(assignee_agent_key.clone())
                } else {
                    None
                }
            });
        let explicit_model_override = ctx
            .args
            .alias_trimmed(&["modelOverride", "model_override"])
            .map(ToString::to_string);

        let mut created_task = match ctx.rt.create_task(
            TaskCreateInput {
                task_id: Some(candidate_new_tid.clone()),
                title: title.clone(),
                directive: effective_directive.clone(),
                project_id: target_proj_id,
                parent_task_id: effective_parent_task_id,
                ticket_id: bound_ticket_id.clone(),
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
                bug_ids: persisted_bug_ids,
                canonical_dispatch_kind: Some(admission.wire_name.to_string()),
                delivery_event_id: explicit_delivery_id,
                ..Default::default()
            },
            auto_dispatch_on_create,
            CreateTrustLevel::Internal,
        ) {
            Ok(c) => c,
            Err(e) => {
                if newly_minted_cross_ticket {
                    if let Some(ref tkt_id) = bound_ticket_id {
                        if let Err(comp_err) = ctx.rt.close_sub_ticket(
                            tkt_id,
                            ctx.holder,
                            true,
                            &format!("跨项目任务投递失败，自动回滚新建工单：{e}"),
                        ) {
                            return Err(format_agent_error(
                                AgentErrorCode::OperationFailed,
                                &format!(
                                    "跨项目任务投递失败（{e}），且新建工单 `{tkt_id}` 回滚补偿失败（{comp_err}）；工单 `{tkt_id}` 仍未回滚关闭，保留恢复责任，严禁视为已回滚。"
                                ),
                            ));
                        }
                    }
                }
                return Err(e.to_string());
            }
        };

        // Only bind `linked_task_id` for a dedicated same-project Implicit Leader handling an
        // already-existing inbound Ticket; NEVER bind a shared Explicit Main Session or leaf subagent!
        if requires_inbound_ticket_bind {
            if let Some(ref tid_str) = bound_ticket_id {
                if !crate::KernelRuntime::is_shared_main_session_task(&created_task.snapshot) {
                    if let Err(bind_err) = ctx.rt.update_structured_ticket(
                        tid_str,
                        ctx.holder,
                        Some(TicketStatus::InProgress),
                        Some(created_task.snapshot.task_id.as_str()),
                        None,
                    ) {
                        if hold_enqueue_until_ticket_bound
                            && created_task.snapshot.task_id == candidate_new_tid
                        {
                            let reason = format!(
                                "绑定入站工单 `{tid_str}` 失败，终止未入队任务：{bind_err}"
                            );
                            if let Err(abort_err) = ctx.rt.abort_persisted_created_task(
                                &candidate_new_tid,
                                ctx.holder,
                                "dispatch_ticket_bind_failed",
                                &reason,
                            ) {
                                return Err(format_agent_error(
                                    AgentErrorCode::OperationFailed,
                                    &format!(
                                        "入站工单 `{tid_str}` 绑定失败（{bind_err}），且任务 `{candidate_new_tid}` 终态失败落盘亦失败（{abort_err}）；任务 `{candidate_new_tid}` 仍以 Created 保留在磁盘与内存快照中待恢复，严禁视为已回滚。"
                                    ),
                                ));
                            }
                        }
                        return Err(bind_err.to_string());
                    }
                }
            }
        }

        if hold_enqueue_until_ticket_bound {
            if let Err(enq_err) = ctx
                .rt
                .enqueue_created_task_verified(&created_task.snapshot.task_id, ctx.holder)
            {
                if let Some(ref tid_str) = bound_ticket_id {
                    if let Err(rb_err) = ctx.rt.update_structured_ticket(
                        tid_str,
                        ctx.holder,
                        Some(TicketStatus::Open),
                        None,
                        Some(&format!(
                            "任务 `{}` 入队失败，回退入站工单状态：{enq_err}",
                            created_task.snapshot.task_id
                        )),
                    ) {
                        return Err(format_agent_error(
                            AgentErrorCode::OperationFailed,
                            &format!(
                                "{enq_err}；且入站工单 `{tid_str}` 状态回退失败（{rb_err}），保留恢复责任。"
                            ),
                        ));
                    }
                }
                return Err(enq_err.to_string());
            }
            if let Some(refreshed) = ctx.rt.get_task(&created_task.snapshot.task_id) {
                created_task = refreshed;
            }
        }

        if deferred {
            if let Some(ref target_ak) = created_task.snapshot.agent_key {
                if let Err(ibx_err) = ctx.rt.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: target_ak.clone(),
                    project_id: created_task.snapshot.project_id.clone(),
                    category: ha_types::InboxCategory::Task,
                    priority: ha_types::InboxPriority::P1,
                    title: created_task.snapshot.title.clone(),
                    summary: created_task.snapshot.directive.chars().take(240).collect(),
                    source: ctx.holder.to_string(),
                    dedupe_key: Some(format!("task:{}", created_task.snapshot.task_id)),
                    ref_task_id: Some(created_task.snapshot.task_id.clone()),
                    ref_ticket_id: bound_ticket_id.clone(),
                }) {
                    let reason = format!("延迟排队任务写入优先级任务栏失败：{ibx_err}");
                    let mut extra_err = String::new();
                    if created_task.snapshot.task_id == candidate_new_tid {
                        if let Err(abort_err) = ctx.rt.abort_persisted_created_task(
                            &candidate_new_tid,
                            ctx.holder,
                            "dispatch_deferred_inbox_failed",
                            &reason,
                        ) {
                            extra_err.push_str(&format!("；且任务 `{candidate_new_tid}` 终态失败落盘亦失败（{abort_err}），保留 Created 待恢复"));
                        }
                    }
                    if newly_minted_cross_ticket {
                        if let Some(ref tkt_id) = bound_ticket_id {
                            if let Err(comp_err) = ctx.rt.close_sub_ticket(
                                tkt_id,
                                ctx.holder,
                                true,
                                &format!("延迟投递任务栏失败，回滚新建工单：{ibx_err}"),
                            ) {
                                extra_err.push_str(&format!(
                                    "；且新建工单 `{tkt_id}` 回滚失败（{comp_err}），保留恢复责任"
                                ));
                            }
                        }
                    } else if requires_inbound_ticket_bind {
                        if let Some(ref tid_str) = bound_ticket_id {
                            if let Err(rb_err) = ctx.rt.update_structured_ticket(
                                tid_str,
                                ctx.holder,
                                Some(TicketStatus::Open),
                                None,
                                Some(&reason),
                            ) {
                                extra_err.push_str(&format!("；且入站工单 `{tid_str}` 状态回退失败（{rb_err}），保留恢复责任"));
                            }
                        }
                    }
                    return Err(format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &format!("{reason}{extra_err}"),
                    ));
                }
            }
        }

        ctx.rt.record_dispatch_event(
            &created_task.snapshot.task_id,
            created_task.snapshot.parent_task_id.as_deref(),
            bound_ticket_id.as_deref(),
            ctx.holder,
            created_task.snapshot.agent_key.as_deref(),
            created_task.snapshot.subagent_role,
            created_task.snapshot.task_kind,
            "swarm.spawn",
            "queued",
            None,
            Some(&created_task.snapshot.title),
        );

        let swarm_role_label = match created_task.snapshot.subagent_role {
            Some(SubagentRole::Worker) => "worker",
            Some(SubagentRole::Planner) => "planner",
            Some(SubagentRole::Reviewer) => "reviewer",
            Some(SubagentRole::Auditor) => "auditor",
            None => "lead",
        };
        let mut out_val = json!(created_task);
        if let Some(obj) = out_val.as_object_mut() {
            obj.insert("snapshot".into(), json!(created_task.snapshot));
            obj.insert("swarmRole".into(), Value::String(swarm_role_label.into()));
            obj.insert(
                "canonicalDispatchKind".into(),
                Value::String(admission.wire_name.into()),
            );
            if parsed_subagent_role.is_some()
                || matches!(
                    route,
                    SwarmTopologyRoute::SameProjectHandoffToImplicitLeader { .. }
                )
            {
                let swarm_root = ctx
                    .rt
                    .resolve_swarm_root_task_id(&created_task.snapshot.task_id);
                let brief_excerpt: String = effective_directive.chars().take(420).collect();
                let scope_note = if created_task.snapshot.write_scope.is_empty() {
                    String::new()
                } else {
                    format!(" | scope=[{}]", created_task.snapshot.write_scope.join(", "))
                };
                let dep_note = if created_task.snapshot.depends_on.is_empty() {
                    String::new()
                } else {
                    format!(
                        " | dependsOn=[{}]",
                        created_task.snapshot.depends_on.join(", ")
                    )
                };
                let mirror_text = format!(
                    "[brief] 派发 {swarm_role_label} target={} ({}{scope_note}{dep_note})\n{}",
                    created_task.snapshot.task_id, created_task.snapshot.title, brief_excerpt
                );
                // Leave explicit_mentions empty so the newly spawned task isn't double-injected with `task.input`.
                if let Err(err) = ctx.rt.post_swarm_board_message(
                    &swarm_root,
                    Some(ctx.task_id),
                    &ctx.snap.title,
                    if ctx.snap.subagent_role.is_none() {
                        "leader"
                    } else {
                        "member"
                    },
                    "brief",
                    &mirror_text,
                    &[],
                ) {
                    eprintln!("[swarm-board] post spawn brief {swarm_root}: {err}");
                }
            }
            obj.insert("inheritedBugIds".into(), json!(bug_ids));
            if write_scope_stripped_for_readonly {
                obj.insert(
                    "writeScopeStrippedForReadonlyRole".into(),
                    Value::Bool(true),
                );
            }
            if let Some(hint) =
                dispatch_next_action_hint(ConsoleAgentRole::from_agent_key(ctx.holder))
            {
                obj.insert("nextActionHint".into(), Value::String(hint.into()));
            }
        }
        Ok(out_val)
}

fn format_fork_context_digest(
    rt: &crate::KernelRuntime,
    src: &ha_types::TaskSnapshot,
) -> String {
    let mut parts = Vec::new();
    let dir: String = src.directive.chars().take(800).collect();
    if !dir.trim().is_empty() {
        parts.push(format!("原任务指令摘要：\n{}", dir.trim()));
    }
    if let Some(ref cp) = src.checkpoint {
        if !cp.summary.trim().is_empty() {
            let trimmed: String = cp.summary.trim().chars().take(600).collect();
            parts.push(format!("最近交付摘要：\n{trimmed}"));
        }
    }
    let cp_tail: Vec<String> = src
        .checkpoints
        .iter()
        .rev()
        .take(3)
        .filter_map(|cp| {
            let summary = cp.summary.trim();
            if summary.is_empty() {
                None
            } else {
                let s: String = summary.chars().take(240).collect();
                Some(format!("- [turn {} | {}] {}", cp.turn_count, cp.outcome, s))
            }
        })
        .collect();
    if !cp_tail.is_empty() {
        let ordered: Vec<String> = cp_tail.into_iter().rev().collect();
        parts.push(format!("最近 Checkpoint：\n{}", ordered.join("\n")));
    }
    let entries = rt.store.replay(&rt.store.journal_path(&src.task_id));
    if !entries.is_empty() {
        let mut msg_lines = Vec::new();
        for entry in entries.iter().rev() {
            if entry.kind != "chat.message" {
                continue;
            }
            let role = entry.data.get("role").and_then(Value::as_str).unwrap_or("unknown");
            let content = entry
                .data
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                continue;
            }
            let excerpt: String = content.chars().take(360).collect();
            msg_lines.push(format!("- [{role}] {excerpt}"));
            if msg_lines.len() >= 4 {
                break;
            }
        }
        if !msg_lines.is_empty() {
            msg_lines.reverse();
            parts.push(format!("最近会话上下文：\n{}", msg_lines.join("\n")));
        }
    }
    let joined = parts.join("\n\n");
    joined.chars().take(3000).collect()
}

fn format_reviewer_worker_evidence(
    rt: &crate::KernelRuntime,
    parent_task_id: &str,
    reviewed_delivery_version: u64,
) -> Option<String> {
    let child_ids: Vec<String> = rt
        .read_state()
        .tasks
        .values()
        .filter(|task| {
            task.parent_task_id.as_deref() == Some(parent_task_id)
                && task.subagent_role == Some(SubagentRole::Worker)
        })
        .map(|task| task.task_id.clone())
        .collect();

    let snapshots = child_ids
        .iter()
        .filter_map(|task_id| rt.get_task_full(task_id).map(|task| task.snapshot))
        .collect::<Vec<_>>();
    format_reviewer_worker_evidence_from_tasks(parent_task_id, reviewed_delivery_version, snapshots)
}

fn format_reviewer_worker_evidence_from_tasks(
    parent_task_id: &str,
    reviewed_delivery_version: u64,
    snapshots: impl IntoIterator<Item = ha_types::TaskSnapshot>,
) -> Option<String> {
    let mut deliveries = Vec::new();
    for snapshot in snapshots {
        if snapshot.parent_task_id.as_deref() != Some(parent_task_id)
            || snapshot.subagent_role != Some(SubagentRole::Worker)
            || !matches!(
                snapshot.status,
                TaskStatus::Succeeded | TaskStatus::ReadyForReview
            )
        {
            continue;
        }
        let checkpoint = snapshot.checkpoints.last().or(snapshot.checkpoint.as_ref());
        let Some(checkpoint) = checkpoint else {
            continue;
        };
        let mut block = format!(
            "- Worker `{}`: status={:?}, deliveryOutcome={:?}, deliveryVersion={}.\n  Latest checkpoint `{}`: {}",
            snapshot.task_id,
            snapshot.status,
            snapshot.delivery_outcome,
            snapshot.delivery_version,
            checkpoint.checkpoint_id,
            checkpoint.summary
        );
        if !checkpoint.detail.trim().is_empty() {
            block.push_str(&format!(
                "\n  Details and verification evidence: {}",
                checkpoint.detail
            ));
        }
        if let Some(compressed) = &checkpoint.compressed {
            if !compressed.artifacts.is_empty() {
                block.push_str(&format!(
                    "\n  Evidence/artifacts: {}",
                    compressed.artifacts.join(", ")
                ));
            }
            if !compressed.file_changes.is_empty() {
                let paths = compressed
                    .file_changes
                    .iter()
                    .map(|change| change.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                block.push_str(&format!("\n  Changed paths: {paths}"));
            }
        }
        deliveries.push(block);
    }

    (!deliveries.is_empty()).then(|| {
        format!(
            "[Current Worker Delivery Evidence]\nReviewed task `{parent_task_id}` is at deliveryVersion={reviewed_delivery_version}. These are the latest persisted checkpoints from its completed Worker children. Use them to locate the current result and verification evidence. Confirm applicability to the reviewed version; do not repeat completed checks unless a concrete gap requires it.\n{}",
            deliveries.join("\n")
        )
    })
}

#[cfg(test)]
mod reviewer_context_tests {
    use super::format_reviewer_worker_evidence_from_tasks;

    #[test]
    fn reviewer_context_includes_current_worker_checkpoint_and_verification_evidence() {
        let worker: ha_types::TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "worker-current",
            "title": "Build release preflight",
            "directive": "Create and run the package",
            "parentTaskId": "manager-1",
            "subagentRole": "worker",
            "deliveryOutcome": "executed_pending_review",
            "deliveryVersion": 3,
            "ownerEpoch": 1,
            "status": "succeeded",
            "createdAt": "2026-12-12T00:00:00Z",
            "updatedAt": "2026-12-12T00:01:00Z",
            "checkpoints": [{
                "checkpointId": "checkpoint-3",
                "outcome": "succeeded",
                "summary": "Created and ran the release preflight",
                "detail": "Command: ./preflight.sh; result: all checks passed",
                "compressed": {
                    "summary": "Release checks passed",
                    "artifacts": ["deliverables/release/README.md", "preflight.log"],
                    "fileChanges": [{"path": "deliverables/release/preflight.sh", "added": 18, "removed": 0}]
                }
            }]
        }))
        .expect("valid worker snapshot fixture");

        let context = format_reviewer_worker_evidence_from_tasks("manager-1", 7, [worker])
            .expect("worker checkpoint should be included");
        for evidence in [
            "worker-current",
            "manager-1` is at deliveryVersion=7",
            "deliveryVersion=3",
            "checkpoint-3",
            "./preflight.sh",
            "preflight.log",
            "deliverables/release/preflight.sh",
        ] {
            assert!(
                context.contains(evidence),
                "missing reviewer evidence: {evidence}"
            );
        }
    }
}
