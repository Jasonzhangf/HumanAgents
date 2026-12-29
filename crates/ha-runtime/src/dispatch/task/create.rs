use super::{err_outcome, err_text, ok_payload, BoxToolFuture, DispatchArgsExt, KernelToolCtx};
use crate::tickets::StructuredTicketCreateInput;
use crate::{CreateTrustLevel, ProjectedTask};
use ha_operators::fsm::AgentErrorCode;
use ha_operators::subjects::s4_swarm_spawn::{
    expand_swarm_spawn_shards_with_online_budget, format_swarm_spawn_board_brief,
    s4_swarm_task_spawn, AdmittedSwarmSpawnPlan, SwarmSpawnContext, SwarmTaskSpawnRequest,
    SwarmTaskSpawnRequestBody,
};
use ha_types::{TaskSnapshot, TicketStatus};
use pipeline_runtime::ontology::CompositeChip;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShardedSpawnPayload {
    ok: bool,
    sharded: bool,
    count: usize,
    swarm_slots: Value,
    tasks: Vec<SwarmSpawnPayload>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum SwarmSpawnPayload {
    Replayed(Box<ReplayedSpawnPayload>),
    Steered(Box<SteeredSpawnPayload>),
    Coalesced(CoalescedSpawnPayload),
    Created(Box<CreatedSpawnPayload>),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayedSpawnPayload {
    #[serde(flatten)]
    task: ProjectedTask,
    snapshot: TaskSnapshot,
    swarm_role: &'static str,
    reused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_action_hint: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SteeredSpawnPayload {
    steered: bool,
    delivery_mode: &'static str,
    task_id: String,
    task: ProjectedTask,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CoalescedSpawnPayload {
    ok: bool,
    reused: bool,
    task_id: String,
    conflict_bug_id: String,
    agent_key: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreatedSpawnPayload {
    #[serde(flatten)]
    task: ProjectedTask,
    snapshot: TaskSnapshot,
    swarm_role: &'static str,
    canonical_dispatch_kind: &'static str,
    inherited_bug_ids: Vec<String>,
    swarm_slots: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_scope_stripped_for_readonly_role: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_action_hint: Option<&'static str>,
}

pub(super) fn op_task_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let target_pid = ctx
            .args
            .opt_str_any(&["projectId", "project_id"])
            .or(ctx.snap.project_id.as_deref())
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let (online_budget, _) = ctx.rt.compute_project_online_concurrency(target_pid);
        if let Some(mut shard_calls) =
            expand_swarm_spawn_shards_with_online_budget(ctx.call, online_budget)?
        {
            let parent_explicit_wake = ctx
                .call
                .arguments
                .get("wakePolicy")
                .or_else(|| ctx.call.arguments.get("wake_policy"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if shard_calls.len() > 1 {
                let default_wake = parent_explicit_wake.unwrap_or_else(|| "all".to_string());
                for sc in &mut shard_calls {
                    if !sc.arguments.contains_key("wakePolicy")
                        && !sc.arguments.contains_key("wake_policy")
                    {
                        sc.arguments
                            .insert("wakePolicy".into(), Value::String(default_wake.clone()));
                    }
                }
            }
            let mut results = Vec::with_capacity(shard_calls.len());
            for shard_call in &shard_calls {
                let shard_ctx = KernelToolCtx {
                    rt: ctx.rt,
                    task_id: ctx.task_id,
                    snap: ctx.snap,
                    holder: ctx.holder,
                    call: shard_call,
                    args: ha_types::JsonOpArgs(&shard_call.arguments),
                    turn_file_changes: ctx.turn_file_changes,
                    pre_save_messages: None,
                };
                results.push(execute_single_swarm_spawn(shard_ctx).await?);
            }
            return ok_payload(ShardedSpawnPayload {
                ok: true,
                sharded: true,
                count: results.len(),
                swarm_slots: ctx.rt.compute_project_swarm_slots_json(target_pid),
                tasks: results,
            });
        }
        let val = execute_single_swarm_spawn(ctx).await?;
        ok_payload(val)
    })
}

async fn execute_single_swarm_spawn(ctx: KernelToolCtx<'_>) -> Result<SwarmSpawnPayload, String> {
    let candidate_new_tid = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let admitted_plan = {
        let tasks_snap: std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>> = {
            let st = ctx.rt.read_scheduler();
            let mut map: std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>> = st
                .tasks
                .iter()
                .filter(|(_, t)| !t.archived)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut include_id = |id: &str| {
                let trimmed = id.trim();
                if !trimmed.is_empty() && !map.contains_key(trimmed) {
                    if let Some(t) = st.tasks.get(trimmed) {
                        map.insert(trimmed.to_string(), t.clone());
                    }
                }
            };
            include_id(ctx.task_id);
            for key in [
                "parentTaskId",
                "parent_task_id",
                "forkFromTaskId",
                "fork_from_task_id",
                "targetTaskId",
                "target_task_id",
            ] {
                if let Some(id) = ctx.args.opt_str(key) {
                    include_id(id);
                }
            }
            for key in ["dependsOn", "depends_on"] {
                for id in ctx.args.opt_str_vec(key) {
                    include_id(&id);
                }
            }
            for key in ["dependencyRequirements", "dependency_requirements"] {
                if let Some(arr) = ctx.args.raw(key).and_then(Value::as_array) {
                    for item in arr {
                        if let Some(obj) = item.as_object() {
                            for id_key in ["taskId", "task_id"] {
                                if let Some(id) = obj.get(id_key).and_then(Value::as_str) {
                                    include_id(id);
                                }
                            }
                        }
                    }
                }
            }
            map
        };
        let project_exists = |pid: &str| ctx.rt.project_exists(pid);
        let find_project_cwd = |pid: &str| ctx.rt.find_project_cwd(pid);
        let lookup_ticket = |tid: &str| ctx.rt.get_structured_ticket(tid);
        let lookup_bug = |bid: &str| ctx.rt.get_bug(bid);
        let resolve_task_bug_ids = |tid: &str| ctx.rt.resolve_bug_ids_for_task(tid);
        let format_bugs_context = |bids: &[String]| ctx.rt.format_bugs_context_for_ticket(bids);
        let subagent_role_has_provider = |rk: &str| ctx.rt.subagent_role_has_provider(rk);
        let is_task_effectively_terminal = |t: &ha_types::TaskSnapshot| {
            let st = ctx.rt.read_scheduler();
            crate::KernelRuntime::effective_task_status_in_state(&st, t).is_terminal()
        };
        let list_agent_tasks = |ak: &str| {
            ctx.rt
                .list_tasks_for_agent(Some(ak))
                .into_iter()
                .map(|t| t.snapshot)
                .collect()
        };
        let check_requires_review = || ctx.rt.task_requires_plan_and_review(ctx.task_id);
        let load_origin_ref = || ctx.rt.origin_reference(ctx.task_id);
        let load_rev_parent_ver = || {
            ctx.rt
                .store
                .rebuild_task_snapshot(ctx.task_id)
                .map(|p| p.delivery_version)
        };

        let spawn_ctx = SwarmSpawnContext {
            tasks: &tasks_snap,
            caller_snap: ctx.snap,
            caller_task_id: ctx.task_id,
            holder: ctx.holder,
            caller_is_shared_main_session: crate::KernelRuntime::is_shared_main_session_task(
                ctx.snap,
            ),
            project_exists: &project_exists,
            find_project_cwd: &find_project_cwd,
            lookup_ticket: &lookup_ticket,
            lookup_bug: &lookup_bug,
            resolve_task_bug_ids: &resolve_task_bug_ids,
            format_bugs_context: &format_bugs_context,
            subagent_role_has_provider: &subagent_role_has_provider,
            is_shared_main_session: &crate::KernelRuntime::is_shared_main_session_task,
            is_task_effectively_terminal: &is_task_effectively_terminal,
            list_agent_tasks: &list_agent_tasks,
            check_caller_requires_engineering_review: &check_requires_review,
            load_caller_origin_reference: &load_origin_ref,
            load_reviewer_parent_delivery_version: &load_rev_parent_ver,
            project_swarm_policy: &|pid: &str| {
                ha_operators::fsm::evaluate_project_swarm_concurrency_policy(
                    &ctx.rt.get_project_concurrency(Some(pid)),
                )
            },
            project_online_concurrency: &|pid: &str| {
                ctx.rt.compute_project_online_concurrency(pid).0
            },
        };
        let target_project_id = ctx
            .args
            .opt_str("projectId")
            .or_else(|| ctx.args.opt_str("project_id"))
            .or_else(|| ctx.snap.project_id.as_deref())
            .unwrap_or("");
        let plan = s4_swarm_task_spawn()
            .run(
                &spawn_ctx,
                SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                    arguments: ctx.call.arguments.clone(),
                    candidate_task_id: candidate_new_tid,
                })),
            )
            .map_err(|err| {
                enrich_swarm_concurrency_cap_error(
                    err,
                    ctx.task_id,
                    target_project_id,
                    &tasks_snap,
                    &is_task_effectively_terminal,
                )
            })?;
        plan
    };

    match admitted_plan {
        AdmittedSwarmSpawnPlan::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            let existing_task = ctx.rt.get_task(&existing_task_id).ok_or_else(|| {
                err_text(
                    AgentErrorCode::ResourceNotFound,
                    &format!("重放目标任务不存在：{existing_task_id}"),
                )
            })?;
            let snapshot = existing_task.snapshot.clone();
            Ok(SwarmSpawnPayload::Replayed(Box::new(ReplayedSpawnPayload {
                task: existing_task,
                snapshot,
                swarm_role: swarm_role_label,
                reused: true,
                next_action_hint,
            })))
        }
        AdmittedSwarmSpawnPlan::SteerExisting {
            target_task_id,
            directive,
        } => {
            let steered = ctx
                .rt
                .steer_task(&target_task_id, &directive, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            Ok(SwarmSpawnPayload::Steered(Box::new(SteeredSpawnPayload {
                steered: true,
                delivery_mode: "steer",
                task_id: target_task_id,
                task: steered,
            })))
        }
        AdmittedSwarmSpawnPlan::CoalesceIntoLiveLeader(plan) => {
            for bid in &plan.auto_reopen_bug_ids {
                ctx.rt
                    .reopen_bug(
                        bid,
                        "关联新任务自动重开历史档案",
                        None,
                        None,
                        ctx.holder,
                    )
                    .map_err(|e| e.to_string())?;
            }
            let ev_id = ha_operators::fsm::build_collab_delivery_event_id(
                "swarm_spawn_reuse",
                ctx.holder,
                ctx.task_id,
                &ctx.call.call_id,
            );
            ctx.rt
                .deliver_and_wake_task(crate::task_lifecycle::SessionDeliveryRequest {
                    task_id: &plan.live_task_id,
                    title: "",
                    directive: &plan.coalesced_text,
                    formatted_text: Some(&plan.coalesced_text),
                    raw_user_text: None,
                    ticket_id: None,
                    images: &[],
                    banner_tag: "",
                    reopen_reason: "",
                    input_source: "swarm_send",
                    delivery_event_id: Some(&ev_id),
                    wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::ActorLifecycle {
                        actor_id: ctx.holder,
                    },
                })
                .map_err(|e| e.to_string())?;
            Ok(SwarmSpawnPayload::Coalesced(CoalescedSpawnPayload {
                ok: true,
                reused: true,
                task_id: plan.live_task_id,
                conflict_bug_id: plan.conflict_bug_id,
                agent_key: plan.assignee_agent_key,
            }))
        }
        AdmittedSwarmSpawnPlan::CreateTask(mut plan) => {
            if let Some(raw_wake) = ctx
                .args
                .opt_str_any(&["wakePolicy", "wake_policy"])
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let parsed = ha_operators::fsm::parse_managed_exec_wake_policy(Some(raw_wake))
                    .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
                plan.task_input.parent_wake_policy = Some(parsed);
            }
            let caller_profile = ha_operators::fsm::resolve_role_profile_id(
                ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                ctx.snap.policy_subagent_role(),
                ctx.snap.is_design_member(),
                false,
            );
            if caller_profile == ha_operators::fsm::RoleProfileId::TechMasterRole
                && !plan.mint_cross_project_ticket
                && plan.task_input.provider_id.is_none()
                && plan.task_input.model_override.is_none()
            {
                let resolved_tm_model = crate::provider_router::admit_provider_select(
                    ctx.rt,
                    ha_types::ProviderSelectMode::TaskTurn,
                    (Some(ctx.snap), Some(ctx.holder)),
                    (None, None),
                    (true, true, false),
                )
                .ok()
                .filter(|admitted| !admitted.selected_provider_id.trim().is_empty())
                .map(|admitted| (Some(admitted.selected_provider_id), admitted.selected_model))
                .or_else(|| {
                    (ctx.snap.provider_id.is_some() || ctx.snap.model_override.is_some())
                        .then(|| (ctx.snap.provider_id.clone(), ctx.snap.model_override.clone()))
                });
                if let Some((tm_provider, tm_model)) = resolved_tm_model {
                    plan.task_input.provider_id = tm_provider;
                    plan.task_input.model_override = tm_model;
                }
            }
            for bid in &plan.auto_reopen_bug_ids {
                ctx.rt
                    .reopen_bug(
                        bid,
                        "关联新任务自动重开历史档案",
                        None,
                        None,
                        ctx.holder,
                    )
                    .map_err(|e| e.to_string())?;
            }
            let child_sid_empty = plan
                .task_input
                .session_id
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty);
            let same_project = !plan.mint_cross_project_ticket
                && plan.task_input.project_id.as_deref() == ctx.snap.project_id.as_deref();
            if child_sid_empty && same_project {
                if let Some(parent_sid) = ctx
                    .snap
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    plan.task_input.session_id = Some(parent_sid.to_string());
                }
            }
            let (bound_ticket_id, newly_minted_cross_ticket, mut created_task) = if plan
                .mint_cross_project_ticket
            {
                let _pre_admitted = crate::task_lifecycle::admit_task_create_via_chip(
                    ctx.rt,
                    &plan.task_input,
                    plan.auto_dispatch_on_create,
                    CreateTrustLevel::Internal,
                    true,
                )
                .map_err(|e| e.to_string())?;
                let (created_tkt, newly_created) = ctx
                    .rt
                    .create_structured_ticket_with_wakeup_status_admitted(
                        StructuredTicketCreateInput {
                            target_proj: &plan.dispatch_proj,
                            kind: plan.admission.wire_name,
                            title: &plan.title,
                            description: &plan.effective_directive,
                            requested_assignee: Some(&plan.assignee_agent_key),
                            from_agent_key: ctx.holder,
                            from_task_id: Some(ctx.task_id),
                            bug_ids: &plan.bug_ids,
                            remote_origin: None,
                            suppress_explicit_wakeup: true,
                            pre_admitted: Some((plan.admission, plan.bug_ids.clone())),
                        },
                    )
                    .map_err(|e| e.to_string())?;
                let minted_tid = created_tkt.ticket_id;
                let target_sid = ctx
                    .rt
                    .resolve_external_ingress_session_id(&plan.assignee_agent_key);
                plan.task_input.ticket_id = Some(minted_tid.clone());
                plan.task_input.session_id = Some(target_sid);
                // Re-run admission with the target role's unique external-ingress session ID so
                // routing coalesces into the single interactive Agent session instead of spawning
                // a separate sub-session per ticket.
                let admitted = match crate::task_lifecycle::admit_task_create_via_chip(
                    ctx.rt,
                    &plan.task_input,
                    plan.auto_dispatch_on_create,
                    CreateTrustLevel::Internal,
                    true,
                ) {
                    Ok(a) => a,
                    Err(e) => {
                        if newly_created {
                            if let Err(comp_err) = ctx.rt.close_sub_ticket(
                                &minted_tid,
                                ctx.holder,
                                true,
                                &format!("跨项目任务准入失败，自动回滚新建工单：{e}"),
                            ) {
                                return err_outcome(
                                        AgentErrorCode::OperationFailed,
                                        &format!(
                                            "跨项目任务准入失败（{e}），且新建工单 `{minted_tid}` 回滚补偿失败（{comp_err}）；工单 `{minted_tid}` 仍未回滚关闭，保留恢复责任，严禁视为已回滚。"
                                        ),
                                    );
                            }
                        }
                        return Err(e.to_string());
                    }
                };
                match ctx
                    .rt
                    .persist_admitted_task_create(plan.task_input, &admitted)
                {
                    Ok(c) => (Some(minted_tid), newly_created, c),
                    Err(e) => {
                        if newly_created {
                            if let Err(comp_err) = ctx.rt.close_sub_ticket(
                                &minted_tid,
                                ctx.holder,
                                true,
                                &format!("跨项目任务投递失败，自动回滚新建工单：{e}"),
                            ) {
                                return err_outcome(
                                        AgentErrorCode::OperationFailed,
                                        &format!(
                                            "跨项目任务投递失败（{e}），且新建工单 `{minted_tid}` 回滚补偿失败（{comp_err}）；工单 `{minted_tid}` 仍未回滚关闭，保留恢复责任，严禁视为已回滚。"
                                        ),
                                    );
                            }
                        }
                        return Err(e.to_string());
                    }
                }
            } else {
                if let Some(ref target_proj) = plan.task_input.project_id {
                    ctx.rt
                        .clear_project_internal_subrole_pauses(target_proj, true);
                }
                let created = ctx
                    .rt
                    .create_task(
                        plan.task_input,
                        plan.auto_dispatch_on_create,
                        CreateTrustLevel::Internal,
                    )
                    .map_err(|e| e.to_string())?;
                (plan.pre_existing_ticket_id.clone(), false, created)
            };

            if plan.requires_inbound_ticket_bind {
                if let Some(ref tid_str) = bound_ticket_id {
                    if !crate::KernelRuntime::is_shared_main_session_task(&created_task.snapshot) {
                        if let Err(bind_err) = ctx.rt.update_structured_ticket(
                            tid_str,
                            ctx.holder,
                            Some(TicketStatus::InProgress),
                            Some(created_task.snapshot.task_id.as_str()),
                            None,
                        ) {
                            if plan.hold_enqueue_until_ticket_bound
                                && created_task.snapshot.task_id == plan.candidate_new_tid
                            {
                                let reason = format!(
                                    "绑定入站工单 `{tid_str}` 失败，终止未入队任务：{bind_err}"
                                );
                                if let Err(abort_err) = ctx.rt.abort_persisted_created_task(
                                    &plan.candidate_new_tid,
                                    ctx.holder,
                                    "dispatch_ticket_bind_failed",
                                    &reason,
                                ) {
                                    return err_outcome(
                                        AgentErrorCode::OperationFailed,
                                        &format!(
                                            "入站工单 `{tid_str}` 绑定失败（{bind_err}），且任务 `{}` 终态失败落盘亦失败（{abort_err}）；任务 `{}` 仍以 Created 保留在磁盘与内存快照中待恢复，严禁视为已回滚。",
                                            plan.candidate_new_tid, plan.candidate_new_tid
                                        ),
                                    );
                                }
                            }
                            return Err(bind_err.to_string());
                        }
                    }
                }
            }

            if plan.hold_enqueue_until_ticket_bound {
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
                            return err_outcome(
                                AgentErrorCode::OperationFailed,
                                &format!(
                                    "{enq_err}；且入站工单 `{tid_str}` 状态回退失败（{rb_err}），保留恢复责任。"
                                ),
                            );
                        }
                    }
                    return Err(enq_err.to_string());
                }
                if let Some(refreshed) = ctx.rt.get_task(&created_task.snapshot.task_id) {
                    created_task = refreshed;
                }
            }

            if plan.deferred {
                if let Some(ref target_ak) = created_task.snapshot.agent_key {
                    if let Err(ibx_err) =
                        ctx.rt.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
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
                        })
                    {
                        let reason = format!("延迟排队任务写入优先级任务栏失败：{ibx_err}");
                        let mut extra_err = String::new();
                        if created_task.snapshot.task_id == plan.candidate_new_tid {
                            if let Err(abort_err) = ctx.rt.abort_persisted_created_task(
                                &plan.candidate_new_tid,
                                ctx.holder,
                                "dispatch_deferred_inbox_failed",
                                &reason,
                            ) {
                                extra_err.push_str(&format!(
                                    "；且任务 `{}` 终态失败落盘亦失败（{abort_err}），保留 Created 待恢复",
                                    plan.candidate_new_tid
                                ));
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
                        } else if plan.requires_inbound_ticket_bind {
                            if let Some(ref tid_str) = bound_ticket_id {
                                if let Err(rb_err) = ctx.rt.update_structured_ticket(
                                    tid_str,
                                    ctx.holder,
                                    Some(TicketStatus::Open),
                                    None,
                                    Some(&reason),
                                ) {
                                    extra_err.push_str(&format!(
                                        "；且入站工单 `{tid_str}` 状态回退失败（{rb_err}），保留恢复责任"
                                    ));
                                }
                            }
                        }
                        return err_outcome(
                            AgentErrorCode::OperationFailed,
                            &format!("{reason}{extra_err}"),
                        );
                    }
                }
            }

            ctx.rt.record_dispatch_event(
                ha_operators::subjects::s5_terminal_review_plan::DispatchLogEventSpec {
                    task_id: &created_task.snapshot.task_id,
                    parent_task_id: created_task.snapshot.parent_task_id.as_deref(),
                    ticket_id: bound_ticket_id.as_deref(),
                    actor_agent_key: ctx.holder,
                    target_agent_key: created_task.snapshot.agent_key.as_deref(),
                    subagent_role: created_task.snapshot.subagent_role,
                    task_kind: created_task.snapshot.task_kind,
                    action: "swarm.spawn",
                    status: "queued",
                    summary: Some(&created_task.snapshot.title),
                    ..Default::default()
                },
            );

            let live_parent_title = ctx
                .rt
                .read_scheduler()
                .tasks
                .get(ctx.task_id)
                .map(|s| s.title.clone())
                .unwrap_or_else(|| ctx.snap.title.clone());
            if (live_parent_title.trim().is_empty()
                || live_parent_title.trim() == ha_types::PENDING_REQUIREMENT_TITLE)
                && ha_operators::stats_op::is_user_facing_role(
                    ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                )
            {
                if let Ok(synced_title) =
                    ha_operators::intake_op::sanitize_requirement_title(&plan.title)
                {
                    if let Err(err) = crate::task_lifecycle::mutate_task_via_chip(
                        ctx.rt,
                        (ctx.task_id, ctx.task_id, ctx.holder),
                        crate::task_lifecycle::TaskMutateChipPatch {
                            title: Some(&synced_title),
                            ..Default::default()
                        },
                    )
                    .await
                    {
                        eprintln!(
                            "[task.create] sync clean title onto {} skipped: {err}",
                            ctx.task_id
                        );
                    }
                }
            }

            if plan.post_swarm_board_brief {
                let swarm_root = ctx
                    .rt
                    .resolve_swarm_root_task_id(&created_task.snapshot.task_id);
                let mirror_text = format_swarm_spawn_board_brief(
                    plan.swarm_role_label,
                    &created_task.snapshot,
                    &plan.effective_directive,
                );
                if let Err(err) = ctx.rt.post_swarm_board_message(
                    &swarm_root,
                    (Some(ctx.task_id), &ctx.snap.title, plan.caller_board_author_role),
                    ("brief", &mirror_text),
                    &[],
                ) {
                    eprintln!("[swarm-board] post spawn brief {swarm_root}: {err}");
                }
            }
            let snapshot = created_task.snapshot.clone();
            let slots_pid = snapshot
                .project_id
                .as_deref()
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
            let swarm_slots = ctx.rt.compute_project_swarm_slots_json(slots_pid);
            created_task.snapshot.canonical_dispatch_kind = None;
            Ok(SwarmSpawnPayload::Created(Box::new(CreatedSpawnPayload {
                task: created_task,
                snapshot,
                swarm_role: plan.swarm_role_label,
                canonical_dispatch_kind: plan.admission.wire_name,
                inherited_bug_ids: plan.bug_ids,
                swarm_slots,
                write_scope_stripped_for_readonly_role: plan
                    .write_scope_stripped_for_readonly
                    .then_some(true),
                next_action_hint: plan.next_action_hint,
            })))
        }
    }
}

fn enrich_swarm_concurrency_cap_error(
    err: String,
    caller_task_id: &str,
    target_project_id: &str,
    tasks_snap: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
    is_terminal: &dyn Fn(&TaskSnapshot) -> bool,
) -> String {
    if !err.contains("项目 Swarm 并发受限") && !err.contains("项目并发受限") {
        return err;
    }
    let mut own_live_children = 0usize;
    let mut active_worker_ids: Vec<String> = Vec::new();
    for task in tasks_snap.values() {
        if is_terminal(task) {
            continue;
        }
        if task.parent_task_id.as_deref() == Some(caller_task_id) {
            own_live_children += 1;
        }
        if !target_project_id.is_empty()
            && task.project_id.as_deref() == Some(target_project_id)
            && (task.subagent_role.is_some() || task.parent_task_id.is_some())
        {
            active_worker_ids.push(task.task_id.clone());
        }
    }
    active_worker_ids.sort();
    active_worker_ids.dedup();
    active_worker_ids.truncate(3);

    let guidance = if own_live_children > 0 {
        format!(
            "\n[暂态并发满载指引] 这是临时槽位上限，不是参数错误或永久禁令；严禁调用 ask.agent。你当前仍有 {own_live_children} 路活跃子任务，请直接调用 turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\") 等待子任务完成后自动唤醒再重试，或带 dependsOn=[...] 排队（不占活跃扇出槽）。"
        )
    } else if let Some(first_worker) = active_worker_ids.first() {
        let joined = active_worker_ids.join(", ");
        format!(
            "\n[暂态并发满载指引] 这是临时槽位上限，不是参数错误或永久禁令；严禁调用 ask.agent。当前槽位被同项目其他活跃 Worker 占用（示例：{joined}），你自身有 0 路活跃子任务；请立即调用 timer.schedule(scheduleKind=\"once\", delaySecs=30, reason=\"retry_swarm_spawn_after_slot_release\") 后 turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\") 定时唤醒重试，或带 dependsOn=[\"{first_worker}\"] 排队（不占活跃扇出槽）。"
        )
    } else {
        "\n[暂态并发满载指引] 这是临时槽位上限，不是参数错误或永久禁令；严禁调用 ask.agent。你自身有 0 路活跃子任务，请立即调用 timer.schedule(scheduleKind=\"once\", delaySecs=30, reason=\"retry_swarm_spawn_after_slot_release\") 后 turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\") 定时唤醒重试，或带 dependsOn=[...] 排队（不占活跃扇出槽）。".to_string()
    };
    format!("{err}{guidance}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{SubagentRole, TaskStatus};

    fn make_snap(
        task_id: &str,
        project_id: &str,
        parent_task_id: Option<&str>,
        subagent_role: Option<SubagentRole>,
        status: TaskStatus,
    ) -> Arc<TaskSnapshot> {
        let mut s: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": task_id,
            "title": "t",
            "directive": "t",
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-26T00:00:00Z",
            "updatedAt": "2026-12-26T00:00:00Z",
        }))
        .expect("deserialize minimal TaskSnapshot");
        s.project_id = Some(project_id.to_string());
        s.parent_task_id = parent_task_id.map(str::to_string);
        s.subagent_role = subagent_role;
        Arc::new(s)
    }

    #[test]
    fn enrich_swarm_concurrency_cap_error_guides_all_three_cases() {
        let mut map = std::collections::HashMap::new();
        let is_term = |t: &TaskSnapshot| t.status.is_terminal();

        // 1. Non-cap error passes through verbatim.
        let other = "HA-ERR-INPUT-002 missing field".to_string();
        assert_eq!(
            enrich_swarm_concurrency_cap_error(other.clone(), "orch-1", "proj-a", &map, &is_term),
            other
        );

        let cap_err = "[错误码 HA-ERR-INPUT-002] 项目 Swarm 并发受限：达到并发扇出上限 7".to_string();

        // 2. Caller has 0 own live children; sibling workers hold slots.
        map.insert(
            "worker-b".to_string(),
            make_snap("worker-b", "proj-a", Some("orch-2"), Some(SubagentRole::Worker), TaskStatus::Running),
        );
        map.insert(
            "worker-a".to_string(),
            make_snap("worker-a", "proj-a", Some("orch-2"), Some(SubagentRole::Worker), TaskStatus::Running),
        );
        map.insert(
            "worker-done".to_string(),
            make_snap("worker-done", "proj-a", Some("orch-1"), Some(SubagentRole::Worker), TaskStatus::Succeeded),
        );
        let msg_zero = enrich_swarm_concurrency_cap_error(cap_err.clone(), "orch-1", "proj-a", &map, &is_term);
        assert!(msg_zero.starts_with(&cap_err));
        assert!(msg_zero.contains("严禁调用 ask.agent"));
        assert!(msg_zero.contains("worker-a"));
        assert!(msg_zero.contains("timer.schedule(scheduleKind=\"once\", delaySecs=30"));
        assert!(msg_zero.contains("dependsOn=[\"worker-a\"]"));

        // 3. Caller has own live child -> yield without needing timer.
        map.insert(
            "child-1".to_string(),
            make_snap("child-1", "proj-a", Some("orch-1"), Some(SubagentRole::Worker), TaskStatus::Running),
        );
        let msg_live = enrich_swarm_concurrency_cap_error(cap_err.clone(), "orch-1", "proj-a", &map, &is_term);
        assert!(msg_live.starts_with(&cap_err));
        assert!(msg_live.contains("严禁调用 ask.agent"));
        assert!(msg_live.contains("1 路活跃子任务"));
        assert!(msg_live.contains("turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\")"));
        assert!(!msg_live.contains("timer.schedule"));
    }

    fn make_conc_test_runtime(name: &str) -> (Arc<crate::KernelRuntime>, tempfile::TempDir) {
        let tmp = tempfile::Builder::new()
            .prefix(&format!("ha-proj-conc-{name}-"))
            .tempdir_in(ha_types::test_tmp_root())
            .expect("create conc test tempdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (crate::KernelRuntime::new(cfg, true), tmp)
    }

    fn seed_active_snap(
        rt: &crate::KernelRuntime,
        task_id: &str,
        project_id: &str,
        agent_key: &str,
        subagent_role: Option<SubagentRole>,
        online: bool,
    ) -> Arc<TaskSnapshot> {
        let status = if online {
            TaskStatus::Running
        } else {
            TaskStatus::Waiting
        };
        let mut s: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": task_id,
            "title": task_id,
            "directive": "test",
            "projectId": project_id,
            "agentKey": agent_key,
            "currentOwner": agent_key,
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-28T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:00Z",
        }))
        .expect("deserialize snapshot");
        s.subagent_role = subagent_role;
        let arc = Arc::new(s);
        let mut st = rt.write_scheduler();
        st.tasks.insert(task_id.to_string(), arc.clone());
        if online {
            st.active.insert(task_id.to_string());
        }
        arc
    }

    #[tokio::test]
    async fn project_online_concurrency_counts_interactive_lead_worker_and_rejects_spawn_without_killing_existing()
    {
        let (rt, _tmp) = make_conc_test_runtime("cap-reject");
        let pid = "proj-conc";
        {
            let mut cfg = rt.write_config();
            cfg.project_overrides.insert(
                pid.to_string(),
                ha_types::ProjectConcurrencyConfig {
                    high_concurrency: true,
                    max_concurrency: 3,
                    berserk_mode: false,
                },
            );
        }
        let exp = seed_active_snap(&rt, "t-exp", pid, "proj-conc:explicit", None, true);
        let lead = seed_active_snap(&rt, "t-lead", pid, "proj-conc:implicit", None, true);
        let _w1 = seed_active_snap(
            &rt,
            "t-w1",
            pid,
            "proj-conc:implicit",
            Some(SubagentRole::Worker),
            true,
        );
        // Offline / waiting workers MUST NOT count toward online concurrency.
        let _wait1 = seed_active_snap(
            &rt,
            "t-wait-1",
            pid,
            "proj-conc:implicit",
            Some(SubagentRole::Worker),
            false,
        );
        let _wait2 = seed_active_snap(
            &rt,
            "t-wait-2",
            pid,
            "proj-conc:implicit",
            Some(SubagentRole::Worker),
            false,
        );

        let (facts, ids) = rt.compute_project_online_concurrency(pid);
        assert_eq!(facts.max_concurrency, 3);
        assert_eq!(facts.interactive_online, 1);
        assert_eq!(facts.lead_online, 1);
        assert_eq!(facts.worker_online, 1);
        assert_eq!(facts.total_online(), 3);
        assert_eq!(facts.available_slots(), 0);
        assert_eq!(facts.over_capacity_by(), 0);
        assert_eq!(ids, vec!["t-exp", "t-lead", "t-w1"]);

        // Calling swarm.spawn when online is 3/3 MUST fail with full breakdown and wait guidance.
        let mut args = std::collections::BTreeMap::new();
        args.insert("role".into(), serde_json::json!("worker"));
        args.insert("title".into(), serde_json::json!("New worker"));
        args.insert("directive".into(), serde_json::json!("do work"));
        let spawn_call = ha_types::ToolCall {
            call_id: "c-1".into(),
            name: "swarm.spawn".into(),
            arguments: args,
        };
        let err = execute_single_swarm_spawn(KernelToolCtx {
            rt: &rt,
            task_id: &lead.task_id,
            snap: &lead,
            holder: "proj-conc:implicit",
            call: &spawn_call,
            args: ha_types::JsonOpArgs(&spawn_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
        })
        .await
        .err()
        .expect("spawn at 3/3 must be rejected");
        assert!(err.contains("3/3"), "err={err}");
        assert!(err.contains("交互 1 + Lead 1 + Worker 1"), "err={err}");
        assert!(err.contains("剩余空余槽位 0"), "err={err}");
        assert!(err.contains("不会强杀已有在线任务"), "err={err}");
        assert!(err.contains("swarm.list"), "err={err}");

        // Lower max_concurrency to 2 while 3 tasks are already online: none may be killed.
        {
            let mut cfg = rt.write_config();
            cfg.project_overrides.insert(
                pid.to_string(),
                ha_types::ProjectConcurrencyConfig {
                    high_concurrency: false,
                    max_concurrency: 2,
                    berserk_mode: false,
                },
            );
        }
        {
            let st = rt.read_scheduler();
            assert!(st.active.contains("t-exp"));
            assert!(st.active.contains("t-lead"));
            assert!(st.active.contains("t-w1"));
        }
        let (over_facts, _) = rt.compute_project_online_concurrency(pid);
        assert_eq!(over_facts.over_capacity_by(), 1);
        assert_eq!(over_facts.available_slots(), 0);
        let err_over = execute_single_swarm_spawn(KernelToolCtx {
            rt: &rt,
            task_id: &lead.task_id,
            snap: &lead,
            holder: "proj-conc:implicit",
            call: &spawn_call,
            args: ha_types::JsonOpArgs(&spawn_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
        })
        .await
        .err()
        .expect("spawn at 3/2 must be rejected");
        assert!(err_over.contains("3/2"), "err_over={err_over}");
        assert!(err_over.contains("已超配 1 路"), "err_over={err_over}");
        assert!(err_over.contains("不会强杀已有在线任务"), "err_over={err_over}");

        // Restore cap to 3 and release 2 tasks -> 1 online, 2 free slots.
        {
            let mut cfg = rt.write_config();
            cfg.project_overrides.insert(
                pid.to_string(),
                ha_types::ProjectConcurrencyConfig {
                    high_concurrency: true,
                    max_concurrency: 3,
                    berserk_mode: false,
                },
            );
            let mut st = rt.write_scheduler();
            st.active.remove("t-exp");
            st.active.remove("t-w1");
        }
        let mut shard_args = std::collections::BTreeMap::new();
        shard_args.insert("role".into(), serde_json::json!("worker"));
        shard_args.insert("title".into(), serde_json::json!("Batch"));
        shard_args.insert(
            "shards".into(),
            serde_json::json!([
                {"title": "s1", "directive": "d1"},
                {"title": "s2", "directive": "d2"},
                {"title": "s3", "directive": "d3"}
            ]),
        );
        let shard_call = ha_types::ToolCall {
            call_id: "c-shards".into(),
            name: "swarm.spawn".into(),
            arguments: shard_args,
        };
        let (budget, _) = rt.compute_project_online_concurrency(pid);
        assert_eq!(budget.available_slots(), 2);
        let shard_err = expand_swarm_spawn_shards_with_online_budget(&shard_call, budget)
            .expect_err("3 shards must fail when only 2 slots remain");
        assert!(shard_err.contains("剩余空余槽位 2"), "shard_err={shard_err}");
        assert!(shard_err.contains("请求 3 路"), "shard_err={shard_err}");
        assert!(shard_err.contains("不会强杀已有在线任务"), "shard_err={shard_err}");

        // Agent self-inspection via swarm.list exposes live online breakdown.
        let list_args = std::collections::BTreeMap::new();
        let list_call = ha_types::ToolCall {
            call_id: "c-list".into(),
            name: "swarm.list".into(),
            arguments: list_args,
        };
        let list_raw = crate::dispatch::context_memory::op_swarm_list(&KernelToolCtx {
            rt: &rt,
            task_id: &exp.task_id,
            snap: &exp,
            holder: "proj-conc:explicit",
            call: &list_call,
            args: ha_types::JsonOpArgs(&list_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
        })
        .expect("swarm.list must succeed");
        let list_json: Value = serde_json::from_str(&list_raw).unwrap();
        let slots = &list_json["swarmSlots"];
        assert_eq!(slots["activeOnlineCount"], 1);
        assert_eq!(slots["maxConcurrency"], 3);
        assert_eq!(slots["availableSlots"], 2);
        assert_eq!(slots["overCapacityBy"], 0);
        assert_eq!(slots["breakdown"]["lead"], 1);
        assert_eq!(slots["breakdown"]["interactive"], 0);
        assert_eq!(slots["breakdown"]["worker"], 0);

        // And single spawn fits inside 2 remaining slots.
        let ok_res = execute_single_swarm_spawn(KernelToolCtx {
            rt: &rt,
            task_id: &lead.task_id,
            snap: &lead,
            holder: "proj-conc:implicit",
            call: &spawn_call,
            args: ha_types::JsonOpArgs(&spawn_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
        })
        .await;
        assert!(ok_res.is_ok(), "single spawn with 2 free slots must succeed: {:?}", ok_res.err());

        // Scope status also carries projectConcurrency.
        let scope_val = rt.scope_status("proj-conc:explicit", Some(pid));
        assert_eq!(scope_val["projectConcurrency"]["maxConcurrency"], 3);
    }
}

