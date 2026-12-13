use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::fsm::dispatch_policy_op::{
    dispatch_next_action_hint, evaluate_dispatch_kind_admission,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    lookup_subagent_role_dispatch, validate_dispatch_archive_facts, DispatchBugFact,
    SwarmTopologyRoute, MAX_TASK_DERIVATION_DEPTH,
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

pub(super) fn op_task_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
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

        // 3. Authoritative Task Classification Admission (`SWARM_DISPATCH_ADMISSION_TABLE`)
        let raw_task_kind = ctx.args.alias_trimmed(&["taskKind", "kind"]);
        let raw_gate_tier = ctx
            .args
            .alias_trimmed(&["gateTier", "taskTier", "complexity"]);
        let inherited_parent_kind = if parsed_subagent_role.is_some() {
            ctx.snap.task_kind
        } else {
            None
        };
        let admission = evaluate_dispatch_kind_admission(
            raw_task_kind,
            raw_gate_tier,
            parsed_subagent_role,
            inherited_parent_kind,
            explicit_ticket.as_ref().map(|t| t.kind.as_str()),
        )?;

        // 4. Authoritative Business Archive (`Bug` / `Feature`) Admission & Subtask Inheritance
        let raw_bug_ids: Vec<String> = ctx
            .args
            .str_vec("bugIds")
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let explicit_caller_has_bugs = !raw_bug_ids.is_empty();

        let candidate_bug_ids: Vec<String> = if explicit_caller_has_bugs {
            raw_bug_ids
        } else if let Some(ref tkt) = explicit_ticket {
            tkt.bug_ids.clone()
        } else if !is_cross_project && parsed_subagent_role.is_some() {
            // Only internal subtasks (`Implicit -> Planner / Worker / Reviewer / Auditor`) inherit
            // parent archive lineage; top-level dispatches from shared Explicit/CEO sessions must
            // never inherit unrelated historical `from_task_id` ticket archives.
            ctx.rt.resolve_bug_ids_for_task(ctx.task_id)
        } else {
            Vec::new()
        };

        let coupled_ticket_for_kind = explicit_ticket.clone().or_else(|| {
            if !is_cross_project && !explicit_caller_has_bugs {
                ctx.snap.ticket_id.as_deref().and_then(|ptid| {
                    ctx.rt.get_structured_ticket(ptid).filter(|t| {
                        is_active_ticket_status(t.status)
                            && ha_types::canonical_project_id(&t.project_id)
                                == ha_types::canonical_project_id(&dispatch_proj)
                    })
                })
            } else {
                None
            }
        });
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
        // Prevent Explicit/CEO from splitting the same active engineering archive (`bugIds`) or
        // active `ticketId` across multiple concurrent `Implicit` Swarm Leaders.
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

        // 6. Subagent Circuit Breaker, Reviewer Singleton & WriteScope Sanitization
        let mut depends_on = ctx.args.str_vec("dependsOn");
        let mut dependency_requirements = std::collections::BTreeMap::new();
        if let Some(requirements) = ctx.call.arguments.get("dependencyRequirements").and_then(Value::as_object) {
            for (dependency_id, raw_requirement) in requirements {
                let requirement = match raw_requirement.as_str() {
                    Some("submitted") => ha_types::DependencyRequirement::Submitted,
                    Some("accepted") => ha_types::DependencyRequirement::Accepted,
                    Some("verified") => ha_types::DependencyRequirement::Verified,
                    _ => return Err(format_agent_error(AgentErrorCode::InvalidInput,
                        &format!("dependencyRequirements[{dependency_id}] must be submitted, accepted, or verified"))),
                };
                if !depends_on.iter().any(|id| id == dependency_id) {
                    return Err(format_agent_error(AgentErrorCode::InvalidInput,
                        &format!("dependencyRequirements references `{dependency_id}` outside dependsOn")));
                }
                dependency_requirements.insert(dependency_id.clone(), requirement);
            }
        }
        let requires_manager_acceptance = ctx.args.bool_or("requiresManagerAcceptance", false);
        let mut write_scope = ctx.args.str_vec("writeScope");
        let mut write_scope_stripped_for_readonly = false;
        let explicit_worktree_cwd = ctx
            .args
            .alias_trimmed(&["workspaceCwd", "workspace_cwd"])
            .map(ToString::to_string);

        if is_cross_project || parsed_subagent_role.is_none() {
            // Control-plane handoff (`-> Explicit` or `Explicit -> Implicit Leader`):
            // leaf `writeScope` belongs to `Worker` subtasks, not to top-level leaders.
            if is_cross_project {
                depends_on.clear();
                dependency_requirements.clear();
            }
            write_scope.clear();
        } else if let Some(sub_role) = parsed_subagent_role {
            if let Some(sub_row) = lookup_subagent_role_dispatch(sub_role) {
                if !sub_row.allows_write_scope && !write_scope.is_empty() {
                    write_scope.clear();
                    write_scope_stripped_for_readonly = true;
                }
            }

            let rejected_rounds = ctx
                .snap
                .review_receipts
                .iter()
                .filter(|r| r.verdict != "ok")
                .count();
            if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS
                && matches!(
                    sub_role,
                    SubagentRole::Planner | SubagentRole::Worker | SubagentRole::Reviewer
                )
            {
                return Err(format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!(
                        "审查打回次数熔断（已达 {} 轮上限）：禁止继续自动重派子任务自旋。请立即调用 turn.end(outcome=\"failed\", summary=\"...\") 或 ask.agent(question=\"...\") 交回上级裁决。",
                        ha_types::MAX_REVIEW_REJECT_ROUNDS
                    ),
                ));
            }

            if sub_role == SubagentRole::Reviewer {
                let has_live_reviewer = ctx.rt.read_state().tasks.values().any(|t| {
                    !t.archived
                        && t.parent_task_id.as_deref() == Some(ctx.task_id)
                        && t.subagent_role == Some(SubagentRole::Reviewer)
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(
                            t.status,
                            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                        )
                });
                if has_live_reviewer {
                    return Err(format_agent_error(
                        AgentErrorCode::LiveChildrenBlockClose,
                        "审查去重熔断：当前任务下已存在正在执行的 Reviewer，禁止并发重复派发第二个 Reviewer。",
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
                    return ok_json(json!({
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

        // 7. Delivery Mode (`steer` / `queue` / `parallel`) & Pre-Write Unified Wait-Graph Validation
        let delivery_mode = ctx
            .args
            .alias_trimmed(&["deliveryMode", "delivery_mode"])
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "parallel".into());
        let steer_target_tid = ctx.args.alias_trimmed(&["targetTaskId", "target_task_id"]);
        let after_task_id = ctx.args.alias_trimmed(&["afterTaskId", "after_task_id"]);

        if delivery_mode == "steer" {
            let resolved_target = steer_target_tid.map(String::from).or_else(|| {
                ctx.rt
                    .list_tasks_for_agent(Some(&assignee_agent_key))
                    .into_iter()
                    .find(|t| {
                        matches!(t.snapshot.status, TaskStatus::Running | TaskStatus::Waiting)
                    })
                    .map(|t| t.snapshot.task_id)
            });
            if let Some(target_tid) = resolved_target {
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
                return ok_json(json!({
                    "steered": true,
                    "deliveryMode": "steer",
                    "taskId": target_tid,
                    "task": steered,
                }));
            }
        }

        if delivery_mode == "queue" {
            let queue_after = after_task_id.map(String::from).or_else(|| {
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
            });
            if let Some(prev_tid) = queue_after {
                if !depends_on.iter().any(|d| d == &prev_tid) {
                    depends_on.push(prev_tid);
                }
            }
        }

        // Cross-project delegation NEVER binds `parent_task_id`; same-project execution binds parent lineage.
        let effective_parent_task_id: Option<String> = if is_cross_project {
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
        } else {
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

        let target_cwd = if is_cross_project {
            ctx.rt.find_project_cwd(&dispatch_proj)
        } else {
            explicit_worktree_cwd
                .or_else(|| ctx.snap.workspace_cwd.clone())
                .or_else(|| {
                    target_proj_id
                        .as_deref()
                        .and_then(|pid| ctx.rt.find_project_cwd(pid))
                })
        };
        let role_has_configured_provider = parsed_subagent_role
            .and_then(lookup_subagent_role_dispatch)
            .is_some_and(|row| ctx.rt.subagent_role_has_provider(row.provider_role_key));
        let effective_provider_id = if role_has_configured_provider {
            None
        } else {
            ctx.args.trimmed("providerId").map(String::from)
        };
        let deferred = ctx.args.bool_or("deferred", false);

        // 8. Persist Ticket (ONLY for cross-project delegation) + Create/Deliver Task with Truthful Error Propagation
        let (bound_ticket_id, newly_minted_cross_ticket) = if is_cross_project {
            if let Some(t) = explicit_ticket {
                (Some(t.ticket_id), false)
            } else {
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
                        true, // suppress internal wakeup so we deliver once below and propagate any error!
                    )
                    .map_err(|e| e.to_string())?;
                (Some(created_tkt.ticket_id), true)
            }
        } else if parsed_subagent_role.is_some() {
            // Internal leaf subagents (`Planner`, `Worker`, `Reviewer`, `Auditor`) NEVER hold or
            // inherit parent's inbound Ticket (`snap.ticket_id == None`); they inherit business
            // archive association (`bugIds`) via the parent task, keeping inbound Ticket execution
            // and closing identity exclusively on the standalone `Implicit` Leader.
            (None, false)
        } else if let Some(t) = explicit_ticket {
            (Some(t.ticket_id), false)
        } else if !explicit_caller_has_bugs {
            // Standalone same-project Implicit Leader inherits an existing active inbound Ticket
            // if present on caller, NEVER minting a synthetic ticket or subticket.
            let inherited_tkt = ctx.snap.ticket_id.as_deref().and_then(|ptid| {
                ctx.rt.get_structured_ticket(ptid).filter(|t| {
                    is_active_ticket_status(t.status)
                        && ha_types::canonical_project_id(&t.project_id)
                            == ha_types::canonical_project_id(&dispatch_proj)
                })
            });
            (inherited_tkt.map(|t| t.ticket_id), false)
        } else {
            (None, false)
        };

        let explicit_delivery_id = ctx
            .args
            .alias_trimmed(&["deliveryEventId", "deliveryId", "eventId"])
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let persisted_bug_ids = if is_cross_project {
            Vec::new()
        } else {
            bug_ids.clone()
        };

        // Determine whether an inbound same-project ticket must be bound BEFORE enqueueing a
        // newly created dedicated Implicit Leader task (preventing unowned queued execution if
        // `update_structured_ticket` fails!).
        let requires_inbound_ticket_bind =
            !is_cross_project && parsed_subagent_role.is_none() && bound_ticket_id.is_some();
        let has_reusable_implicit_for_ticket = requires_inbound_ticket_bind && {
            let st = ctx.rt.read_state();
            bound_ticket_id.as_deref().is_some_and(|tkt| {
                st.tasks.values().any(|t| {
                    !t.archived
                        && t.subagent_role.is_none()
                        && t.agent_key.as_deref() == Some(assignee_agent_key.as_str())
                        && t.stage != Some(TaskStage::Closed)
                        && !matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked)
                        && t.ticket_id.as_deref() == Some(tkt)
                })
            })
        };
        let hold_enqueue_until_ticket_bound =
            requires_inbound_ticket_bind && !deferred && !has_reusable_implicit_for_ticket;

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
                initial_owner: Some(assignee_agent_key.clone()),
                agent_key: Some(assignee_agent_key.clone()),
                workspace_cwd: target_cwd,
                subagent_role: parsed_subagent_role,
                task_kind: Some(admission.task_kind),
                provider_id: effective_provider_id,
                depends_on,
                dependency_requirements,
                requires_manager_acceptance,
                write_scope,
                bug_ids: persisted_bug_ids,
                canonical_dispatch_kind: Some(admission.wire_name.to_string()),
                delivery_event_id: explicit_delivery_id,
                ..Default::default()
            },
            !deferred && !hold_enqueue_until_ticket_bound,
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
        ok_json(out_val)
    })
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
