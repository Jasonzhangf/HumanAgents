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

fn truncate_chars_compact(s: &str, max_chars: usize) -> String {
    let trimmed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= max_chars {
        trimmed
    } else {
        let take = max_chars.saturating_sub(1);
        let mut out: String = trimmed.chars().take(take).collect();
        out.push('…');
        out
    }
}

fn build_compact_parent_handoff_digest(
    parent: &TaskSnapshot,
    max_chars: usize,
) -> Option<String> {
    let active_ckpt = parent
        .active_checkpoint_id
        .as_deref()
        .and_then(|id| parent.checkpoints.iter().find(|c| c.checkpoint_id == id))
        .or(parent.checkpoint.as_ref())?;

    let facts: Vec<String> = active_ckpt
        .compressed
        .as_ref()
        .map(|c| {
            c.key_facts
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .take(6)
                .map(|s| truncate_chars_compact(s, 160))
                .collect()
        })
        .unwrap_or_default();
    let artifacts: Vec<String> = active_ckpt
        .compressed
        .as_ref()
        .map(|c| {
            c.artifacts
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .take(4)
                .map(|s| truncate_chars_compact(s, 140))
                .collect()
        })
        .unwrap_or_default();
    let lookup_len = active_ckpt.lookup_history.len();
    let lookups: Vec<String> = active_ckpt
        .lookup_history
        .iter()
        .skip(lookup_len.saturating_sub(6))
        .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| truncate_chars_compact(s, 120))
                .collect();

    if facts.is_empty() && artifacts.is_empty() && lookups.is_empty() {
        return None;
    }

    let open_tag = format!(
        "<parent-handoff-digest parentTaskId=\"{}\" checkpointId=\"{}\">",
        parent.task_id, active_ckpt.checkpoint_id
    );
    let close_tag = "</parent-handoff-digest>";
    let trace_line = format!(
        "按需深查：checkpoint.op(action=\"trace\", taskId=\"{}\", keyword=\"<关键词>\")",
        parent.task_id
    );

    let mut body_lines: Vec<String> = Vec::new();
    if !facts.is_empty() {
        body_lines.push("已核验事实：".to_string());
        for f in facts {
            body_lines.push(format!("- {f}"));
        }
    }
    if !artifacts.is_empty() {
        body_lines.push("关键产物：".to_string());
        for a in artifacts {
            body_lines.push(format!("- {a}"));
        }
    }
    if !lookups.is_empty() {
        body_lines.push("近期已查记录（避免重复扫盘）：".to_string());
        for l in lookups {
            body_lines.push(format!("- {l}"));
        }
    }

    let mut kept_lines: Vec<String> = Vec::new();
    let fixed_chars = open_tag.chars().count()
        + trace_line.chars().count()
        + close_tag.chars().count()
        + 3;
    let mut used = fixed_chars;
    for line in body_lines {
        let line_len = line.chars().count() + 1;
        if used.saturating_add(line_len) > max_chars {
            break;
        }
        used = used.saturating_add(line_len);
        kept_lines.push(line);
    }

    let mut out = Vec::with_capacity(kept_lines.len() + 3);
    out.push(open_tag);
    out.extend(kept_lines);
    out.push(trace_line);
    out.push(close_tag.to_string());
    Some(out.join("\n"))
}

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
    #[serde(skip_serializing_if = "Option::is_none")]
    goal_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    task: ProjectedTask,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CoalescedSpawnPayload {
    ok: bool,
    reused: bool,
    task_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    goal_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    goal_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    swarm_slots: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    write_scope_stripped_for_readonly_role: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_action_hint: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_cloned_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cloned_message_count: Option<usize>,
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
            let parent_clone_ctx = ctx
                .call
                .arguments
                .get("cloneContext")
                .or_else(|| ctx.call.arguments.get("clone_context"))
                .and_then(Value::as_bool)
                .filter(|b| *b);
            let parent_goal_id = ctx
                .call
                .arguments
                .get("goalId")
                .or_else(|| ctx.call.arguments.get("goal_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    let any_shard_has_goal = shard_calls.iter().any(|sc| {
                        sc.arguments.contains_key("goalId")
                            || sc.arguments.contains_key("goal_id")
                    });
                    if !any_shard_has_goal {
                        ctx.rt.preview_next_portfolio_goal_id(ctx.task_id)
                    } else {
                        None
                    }
                });
            let parent_tags = ctx.call.arguments.get("tags").cloned();
            if let Some(ref gid) = parent_goal_id {
                for sc in &mut shard_calls {
                    if !sc.arguments.contains_key("goalId")
                        && !sc.arguments.contains_key("goal_id")
                    {
                        sc.arguments
                            .insert("goalId".into(), Value::String(gid.clone()));
                    }
                }
            }
            if let Some(ref tags_val) = parent_tags {
                for sc in &mut shard_calls {
                    if !sc.arguments.contains_key("tags") {
                        sc.arguments.insert("tags".into(), tags_val.clone());
                    }
                }
            }
            if let Some(true) = parent_clone_ctx {
                for sc in &mut shard_calls {
                    if !sc.arguments.contains_key("cloneContext")
                        && !sc.arguments.contains_key("clone_context")
                    {
                        sc.arguments.insert("cloneContext".into(), Value::Bool(true));
                    }
                }
            }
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
            let mut shared_tasks_snap: std::collections::HashMap<
                String,
                Arc<ha_types::TaskSnapshot>,
            > = {
                let st = ctx.rt.read_scheduler();
                st.tasks
                    .iter()
                    .filter(|(_, t)| !t.archived)
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            };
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
                    in_live_turn_loop: ctx.in_live_turn_loop,
                };
                let payload = execute_single_swarm_spawn_with_snap(
                    shard_ctx,
                    Some(&mut shared_tasks_snap),
                )
                .await?;
                let touched_tid = match &payload {
                    SwarmSpawnPayload::Replayed(p) => p.snapshot.task_id.as_str(),
                    SwarmSpawnPayload::Steered(p) => p.task_id.as_str(),
                    SwarmSpawnPayload::Coalesced(p) => p.task_id.as_str(),
                    SwarmSpawnPayload::Created(p) => p.snapshot.task_id.as_str(),
                };
                {
                    let st = ctx.rt.read_scheduler();
                    for refresh_id in [touched_tid, ctx.task_id] {
                        if let Some(live) = st.tasks.get(refresh_id) {
                            shared_tasks_snap.insert(refresh_id.to_string(), live.clone());
                        }
                    }
                }
                results.push(payload);
            }
            ctx.rt.post_swarm_division_of_labor_roster(
                ctx.task_id,
                ctx.task_id,
                &ctx.snap.title,
                "leader",
                "Swarm 派发分工更新",
            );
            return ok_payload(ShardedSpawnPayload {
                ok: true,
                sharded: true,
                count: results.len(),
                swarm_slots: ctx.rt.compute_project_swarm_slots_json(target_pid),
                tasks: results,
            });
        }
        let val = execute_single_swarm_spawn(ctx).await?;
        if matches!(&val, SwarmSpawnPayload::Created(_)) {
            ctx.rt.post_swarm_division_of_labor_roster(
                ctx.task_id,
                ctx.task_id,
                &ctx.snap.title,
                "leader",
                "Swarm 派发分工更新",
            );
        }
        ok_payload(val)
    })
}

async fn execute_single_swarm_spawn(ctx: KernelToolCtx<'_>) -> Result<SwarmSpawnPayload, String> {
    execute_single_swarm_spawn_with_snap(ctx, None).await
}

fn ensure_explicit_ref_ids_loaded(
    ctx: &KernelToolCtx<'_>,
    map: &mut std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>>,
) {
    let mut missing = Vec::new();
    let mut collect_missing = |id: &str| {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !map.contains_key(trimmed) {
            missing.push(trimmed.to_string());
        }
    };
    collect_missing(ctx.task_id);
    for key in [
        "parentTaskId",
        "parent_task_id",
        "forkFromTaskId",
        "fork_from_task_id",
        "targetTaskId",
        "target_task_id",
    ] {
        if let Some(id) = ctx.args.opt_str(key) {
            collect_missing(id);
        }
    }
    for key in ["dependsOn", "depends_on"] {
        for id in ctx.args.opt_str_vec(key) {
            collect_missing(&id);
        }
    }
    for key in ["dependencyRequirements", "dependency_requirements"] {
        if let Some(arr) = ctx.args.raw(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(obj) = item.as_object() {
                    for id_key in ["taskId", "task_id"] {
                        if let Some(id) = obj.get(id_key).and_then(Value::as_str) {
                            collect_missing(id);
                        }
                    }
                }
            }
        }
    }
    if !missing.is_empty() {
        let st = ctx.rt.read_scheduler();
        for id in missing {
            if let Some(t) = st.tasks.get(&id) {
                map.insert(id, t.clone());
            }
        }
    }
}

async fn execute_single_swarm_spawn_with_snap(
    ctx: KernelToolCtx<'_>,
    preloaded_snap: Option<&mut std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>>>,
) -> Result<SwarmSpawnPayload, String> {
    let explicit_goal_id = ctx
        .args
        .opt_str_any(&["goalId", "goal_id"])
        .map(str::to_string);
    let explicit_tags = ctx.args.opt_str_vec("tags");
    let clone_context_requested = ctx
        .args
        .bool_or("cloneContext", ctx.args.bool_or("clone_context", false));
    let clone_cap = ha_operators::fsm::lookup_tool_capability_for_key(
        ctx.holder,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    );
    if clone_context_requested && !clone_cap.clone_execution_context {
        return err_outcome(
            AgentErrorCode::RoleToolNotAllowed,
            "cloneContext=true 仅限 TechMaster 在前两级引导（steer）与空白上下文重开（swarm.stop + swarm.spawn）均仍被拒后独占调用；普通编排角色严禁克隆执行上下文。",
        );
    }
    let candidate_new_tid = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let admitted_plan = {
        let mut owned_snap;
        let tasks_snap: &std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>> =
            match preloaded_snap {
                Some(shared) => {
                    ensure_explicit_ref_ids_loaded(&ctx, shared);
                    &*shared
                }
                None => {
                    owned_snap = {
                        let st = ctx.rt.read_scheduler();
                        st.tasks
                            .iter()
                            .filter(|(_, t)| !t.archived)
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect()
                    };
                    ensure_explicit_ref_ids_loaded(&ctx, &mut owned_snap);
                    &owned_snap
                }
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
            let (registered_goal_id, registered_tags) = ctx
                .rt
                .auto_register_dispatched_task_goal_tag(
                    ctx.task_id,
                    explicit_goal_id.as_deref(),
                    &explicit_tags,
                    &steered.snapshot.title,
                    std::slice::from_ref(&target_task_id),
                    explicit_goal_id.is_none(),
                )
                .await;
            Ok(SwarmSpawnPayload::Steered(Box::new(SteeredSpawnPayload {
                steered: true,
                delivery_mode: "steer",
                task_id: target_task_id,
                goal_id: registered_goal_id,
                tags: registered_tags,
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
            let title_hint = ctx.args.str_or("title", "");
            let (registered_goal_id, registered_tags) = ctx
                .rt
                .auto_register_dispatched_task_goal_tag(
                    ctx.task_id,
                    explicit_goal_id.as_deref(),
                    &explicit_tags,
                    title_hint,
                    std::slice::from_ref(&plan.live_task_id),
                    false,
                )
                .await;
            Ok(SwarmSpawnPayload::Coalesced(CoalescedSpawnPayload {
                ok: true,
                reused: true,
                task_id: plan.live_task_id,
                goal_id: registered_goal_id,
                tags: registered_tags,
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
                if ha_types::is_sole_main_session_agent_key(ctx.holder)
                    || plan
                        .task_input
                        .agent_key
                        .as_deref()
                        .is_some_and(ha_types::is_sole_main_session_agent_key)
                {
                    plan.task_input.session_id =
                        Some(ha_types::DEFAULT_MAIN_SESSION_ID.to_string());
                } else if let Some(parent_sid) = ctx
                    .snap
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    plan.task_input.session_id = Some(parent_sid.to_string());
                }
            }
            if clone_context_requested && plan.mint_cross_project_ticket {
                return err_outcome(
                    AgentErrorCode::InvalidInput,
                    "cloneContext=true 拒绝跨项目工单派发，仅支持同项目 Worker 接力。",
                );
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
                let prevalidated_clone = if clone_context_requested {
                    if !ha_operators::fsm::is_clone_context_target_role_allowed(
                        plan.task_input.subagent_role,
                    ) {
                        return err_outcome(
                            AgentErrorCode::InvalidInput,
                            "cloneContext=true 仅支持同项目派发 role=\"worker\" 子任务以接力 TechMaster 已破冰上下文。",
                        );
                    }
                    Some(extract_tech_master_breakthrough_trajectory(
                        ctx.rt,
                        ctx.task_id,
                        ctx.snap,
                    )?)
                } else {
                    None
                };
                if let Some(ref target_proj) = plan.task_input.project_id {
                    ctx.rt
                        .clear_project_internal_subrole_pauses(target_proj, true);
                }
                let defer_enqueue_for_clone =
                    prevalidated_clone.is_some() && plan.auto_dispatch_on_create;
                let effective_auto_dispatch = if prevalidated_clone.is_some() {
                    false
                } else {
                    plan.auto_dispatch_on_create
                };
                if same_project
                    && !clone_context_requested
                    && ctx
                        .snap
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|p| !p.is_empty())
                    && !plan.task_input.directive.contains("<parent-handoff-digest")
                {
                    let max_digest_chars = ctx
                        .rt
                        .bedrock_tunables()
                        .context
                        .parent_handoff_digest_max_chars;
                    if let Some(digest) =
                        build_compact_parent_handoff_digest(ctx.snap, max_digest_chars)
                    {
                        plan.task_input.directive =
                            format!("{}\n\n{digest}", plan.task_input.directive);
                    }
                }
                let mut created = ctx
                    .rt
                    .create_task(
                        plan.task_input,
                        effective_auto_dispatch,
                        CreateTrustLevel::Internal,
                    )
                    .map_err(|e| e.to_string())?;
                if let Some((raw_msgs, lookup_items)) = prevalidated_clone {
                    if let Err(seed_err) = seed_cloned_execution_context_into_worker(
                        ctx.rt,
                        ctx.task_id,
                        &mut created,
                        raw_msgs,
                        lookup_items,
                    ) {
                        if let Err(abort_err) = ctx.rt.abort_persisted_created_task(
                            &created.snapshot.task_id,
                            ctx.holder,
                            "dispatch_context_clone_failed",
                            &seed_err,
                        ) {
                            return err_outcome(
                                AgentErrorCode::OperationFailed,
                                &format!(
                                    "克隆 TechMaster 执行上下文失败（{seed_err}），且子任务 `{}` 终态失败收敛亦失败（{abort_err}）。",
                                    created.snapshot.task_id
                                ),
                            );
                        }
                        return Err(seed_err);
                    }
                    if defer_enqueue_for_clone && !plan.hold_enqueue_until_ticket_bound {
                        ctx.rt
                            .enqueue_created_task_verified(&created.snapshot.task_id, ctx.holder)
                            .map_err(|e| e.to_string())?;
                        if let Some(refreshed) = ctx.rt.get_task(&created.snapshot.task_id) {
                            created = refreshed;
                        }
                    }
                }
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
            let cloned_msg_count = if clone_context_requested {
                snapshot
                    .checkpoints
                    .last()
                    .and_then(|ck| ck.recovery_state.as_ref())
                    .and_then(|v| v.pointer("/compactTail/artifactId"))
                    .and_then(Value::as_str)
                    .and_then(|_| {
                        let child_entries =
                            ctx.rt.store.replay(&ctx.rt.store.journal_path(&snapshot.task_id));
                        snapshot.checkpoints.last().and_then(|ck| {
                            ctx.rt
                                .store
                                .checkpoint_tail(&snapshot.task_id, ck, &child_entries, true)
                                .ok()
                                .flatten()
                                .map(|t| t.tail.len())
                        })
                    })
            } else {
                None
            };
            let skip_auto_mint =
                plan.swarm_role_label == "reviewer" || plan.swarm_role_label == "auditor";
            let mut linked_ids = vec![snapshot.task_id.clone()];
            if let Some(ref btid) = bound_ticket_id {
                if !btid.trim().is_empty() {
                    linked_ids.push(btid.clone());
                }
            }
            let (registered_goal_id, registered_tags) = ctx
                .rt
                .auto_register_dispatched_task_goal_tag(
                    ctx.task_id,
                    explicit_goal_id.as_deref(),
                    &explicit_tags,
                    &snapshot.title,
                    &linked_ids,
                    skip_auto_mint,
                )
                .await;
            created_task.snapshot.canonical_dispatch_kind = None;
            Ok(SwarmSpawnPayload::Created(Box::new(CreatedSpawnPayload {
                task: created_task,
                snapshot,
                swarm_role: plan.swarm_role_label,
                canonical_dispatch_kind: plan.admission.wire_name,
                inherited_bug_ids: plan.bug_ids,
                goal_id: registered_goal_id,
                tags: registered_tags,
                swarm_slots,
                write_scope_stripped_for_readonly_role: plan
                    .write_scope_stripped_for_readonly
                    .then_some(true),
                next_action_hint: plan.next_action_hint,
                context_cloned_from: clone_context_requested.then(|| ctx.task_id.to_string()),
                cloned_message_count: cloned_msg_count,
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

fn extract_tech_master_breakthrough_trajectory(
    rt: &crate::KernelRuntime,
    caller_task_id: &str,
    caller_snap: &TaskSnapshot,
) -> Result<(Vec<ha_types::ModelMessage>, Vec<String>), String> {
    let entries = rt.store.replay(&rt.store.journal_path(caller_task_id));
    let max_seq = entries.last().map(|e| e.seq).unwrap_or(0);
    let lookup_items = if max_seq > 0 {
        ha_operators::checkpoint_op::extract_lookup_history_from_journal(&entries, 1, max_seq)
    } else {
        Vec::new()
    };

    let mut candidate: Vec<ha_types::ModelMessage> = rt
        .inspect_live_turn_messages(caller_task_id)
        .map(|msgs| {
            let start = msgs
                .iter()
                .position(|m| m.role == ha_types::MessageRole::Assistant)
                .unwrap_or(msgs.len());
            msgs[start..].to_vec()
        })
        .unwrap_or_default();

    if candidate.is_empty() {
        let active_ckpt = caller_snap
            .active_checkpoint_id
            .as_deref()
            .and_then(|aid| caller_snap.checkpoints.iter().find(|c| c.checkpoint_id == aid))
            .or(caller_snap.checkpoint.as_ref());
        if let Some(ckpt) = active_ckpt {
            if let Ok(Some(saved)) =
                rt.store.checkpoint_tail(caller_task_id, ckpt, &entries, true)
            {
                let start = saved
                    .tail
                    .iter()
                    .position(|m| m.role == ha_types::MessageRole::Assistant)
                    .unwrap_or(saved.tail.len());
                candidate = saved.tail[start..].to_vec();
            }
        }
    }

    if candidate.is_empty() {
        let mut results_by_id: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for entry in &entries {
            if entry.kind == "tool.result" {
                if let Some(cid) = entry.data.get("callId").and_then(Value::as_str) {
                    let out = entry
                        .data
                        .get("output")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    results_by_id.insert(cid.to_string(), out);
                }
            }
        }
        for entry in &entries {
            if entry.kind == "tool.call" {
                let cid = entry
                    .data
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let tname = entry
                    .data
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if cid.is_empty() || tname.is_empty() {
                    continue;
                }
                let Some(output) = results_by_id.remove(cid) else {
                    continue;
                };
                let args_map = entry
                    .data
                    .get("arguments")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();
                candidate.push(ha_types::ModelMessage {
                    role: ha_types::MessageRole::Assistant,
                    content: String::new(),
                    images: Vec::new(),
                    tool_calls: vec![ha_types::ToolCall {
                        call_id: cid.to_string(),
                        name: tname.to_string(),
                        arguments: args_map,
                    }],
                    tool_call_id: None,
                });
                candidate.push(ha_types::ModelMessage {
                    role: ha_types::MessageRole::Tool,
                    content: output,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(cid.to_string()),
                });
            }
        }
    }

    let executed_ids: std::collections::HashSet<&str> = candidate
        .iter()
        .filter(|m| m.role == ha_types::MessageRole::Tool)
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    let has_real_breakthrough = candidate.iter().any(|m| {
        m.role == ha_types::MessageRole::Assistant
            && m.tool_calls.iter().any(|tc| {
                executed_ids.contains(tc.call_id.as_str())
                    && ha_operators::fsm::is_breakthrough_execution_tool(tc.name.as_str())
            })
    });
    if !has_real_breakthrough {
        return err_outcome(
            AgentErrorCode::InvalidInput,
            "cloneContext=true 要求 TechMaster 先亲自执行部分破冰步骤（至少完成 1 轮真实文件/代码/命令分析或修改）后再将上下文克隆给 Worker 继续执行。",
        );
    }
    Ok((candidate, lookup_items))
}

fn sanitize_and_bound_cloned_worker_tail(
    mut messages: Vec<ha_types::ModelMessage>,
    allowed_tool_names: &[&str],
    caller_task_id: &str,
    max_cloned_messages: usize,
) -> (Vec<ha_types::ModelMessage>, usize) {
    // Drop any trailing incomplete Assistant tool_calls batch (such as the in-flight swarm.spawn round).
    loop {
        let drop_tail = messages.last().is_some_and(|m| {
            m.role == ha_types::MessageRole::Assistant && !m.tool_calls.is_empty()
        });
        if drop_tail {
            messages.pop();
        } else {
            break;
        }
    }
    let mut start = messages.len().saturating_sub(max_cloned_messages);
    while start < messages.len() && messages[start].role == ha_types::MessageRole::Tool {
        start += 1;
    }
    let mut window: Vec<ha_types::ModelMessage> = messages.into_iter().skip(start).collect();

    let allowed: std::collections::HashSet<&str> = allowed_tool_names.iter().copied().collect();
    let mut active_call_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut retired_call_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for msg in &mut window {
        if msg.role == ha_types::MessageRole::Assistant && !msg.tool_calls.is_empty() {
            let mut kept = Vec::with_capacity(msg.tool_calls.len());
            let mut notes = Vec::new();
            for tc in msg.tool_calls.drain(..) {
                if allowed.contains(tc.name.as_str()) {
                    active_call_ids.insert(tc.call_id.clone());
                    kept.push(tc);
                } else {
                    retired_call_ids.insert(tc.call_id.clone());
                    notes.push(format!(
                        "[TechMaster 前序控制面动作已归档: name={} id={}]",
                        tc.name, tc.call_id
                    ));
                }
            }
            msg.tool_calls = kept;
            if !notes.is_empty() {
                if !msg.content.trim().is_empty() {
                    msg.content.push_str("\n\n");
                }
                msg.content.push_str(&notes.join("\n"));
            }
        } else if msg.role == ha_types::MessageRole::Tool {
            let cid = msg.tool_call_id.clone().unwrap_or_default();
            if retired_call_ids.contains(cid.as_str()) || !active_call_ids.contains(cid.as_str()) {
                let label = if cid.is_empty() { "unknown" } else { cid.as_str() };
                msg.role = ha_types::MessageRole::User;
                msg.tool_call_id = None;
                msg.content = format!("[TechMaster 前序动作输出 id={label}] {}", msg.content);
            }
        }
    }

    // Ensure every active Assistant tool_call in `window` actually received its Tool result in `window`.
    let present_tool_results: std::collections::HashSet<String> = window
        .iter()
        .filter(|m| m.role == ha_types::MessageRole::Tool)
        .filter_map(|m| m.tool_call_id.clone())
        .collect();
    for msg in &mut window {
        if msg.role == ha_types::MessageRole::Assistant && !msg.tool_calls.is_empty() {
            let mut valid = Vec::with_capacity(msg.tool_calls.len());
            for tc in msg.tool_calls.drain(..) {
                if present_tool_results.contains(&tc.call_id) {
                    valid.push(tc);
                } else {
                    if !msg.content.trim().is_empty() {
                        msg.content.push_str("\n");
                    }
                    msg.content.push_str(&format!(
                        "[TechMaster 前序未配对调用已归档: name={} id={}]",
                        tc.name, tc.call_id
                    ));
                }
            }
            msg.tool_calls = valid;
        }
    }
    window.retain(|m| {
        !(m.role == ha_types::MessageRole::Assistant
            && m.tool_calls.is_empty()
            && m.content.trim().is_empty())
    });

    let retained_steps = window
        .iter()
        .filter(|m| m.role == ha_types::MessageRole::Assistant)
        .count()
        .max(1);

    window.push(ha_types::ModelMessage {
        role: ha_types::MessageRole::User,
        content: format!(
            "[TechMaster 破冰上下文克隆交接 · 源任务 {caller_task_id}]\n以上工具调用与实测输出由 TechMaster 已亲自完成前序破冰验证；请直接沿此客观技术轨迹继续完成你负责的切片并在验证后通过 turn.end 回传证据。"
        ),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
    (window, retained_steps)
}

fn seed_cloned_execution_context_into_worker(
    rt: &crate::KernelRuntime,
    caller_task_id: &str,
    created_task: &mut ProjectedTask,
    raw_exec_msgs: Vec<ha_types::ModelMessage>,
    lookup_items: Vec<String>,
) -> Result<usize, String> {
    let child_tid = created_task.snapshot.task_id.clone();
    let allowed_names = rt
        .turn_tool_policy(
            ha_types::ConsoleAgentRole::Implicit,
            Some(&created_task.snapshot),
        )
        .allowed_names;
    let (cloned_tail, retained_steps) = sanitize_and_bound_cloned_worker_tail(
        raw_exec_msgs,
        allowed_names,
        caller_task_id,
        rt.bedrock_tunables().context.cloned_execution_messages_max,
    );
    let cloned_len = cloned_tail.len();
    let recovery = rt
        .store
        .persist_checkpoint_tail(&child_tid, retained_steps, &cloned_tail)
        .map_err(|e| format!("持久化克隆上下文尾步失败：{e}"))?;
    let summary = format!(
        "已从 TechMaster 源任务 `{caller_task_id}` 克隆 {retained_steps} 步破冰执行上下文（共 {cloned_len} 条消息），由当前 Worker 沿既有客观技术轨迹继续执行剩余切片。"
    );
    let title = "TechMaster 破冰上下文克隆交接".to_string();
    let mut prepared = ha_operators::checkpoint_op::prepare_checkpoint(
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "continued".into(),
            summary: summary.clone(),
            turn_count: 0,
            compressed: Some(ha_types::CompressedCheckpoint {
                summary: summary.clone(),
                purpose: Some(title.clone()),
                process: Some("沿 TechMaster 已建立的工具执行轨迹接力完成切片".into()),
                result: Some(summary),
                key_facts: vec![format!("contextClonedFrom={caller_task_id}")],
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            recovery_state: Some(recovery.clone()),
        },
    );
    prepared.set_title(title);
    prepared.set_tree_metadata(
        None,
        ha_types::CheckpointKind::AgentSave,
        Some(1),
        Some(1),
        None,
    );
    prepared.set_lookup_history(lookup_items);
    let tags = ha_operators::checkpoint_op::enrich_checkpoint_tags(
        &["tech_master:context_clone".to_string()],
        None,
        Some(&created_task.snapshot),
    );
    prepared.set_tags(tags);
    let saved_ckpt = match prepared.commit(&rt.store, &child_tid, None) {
        Ok(ck) => ck,
        Err(err) => {
            if let Err(cleanup) = rt.store.discard_checkpoint_tail(&child_tid, &recovery) {
                return Err(format!(
                    "写入克隆交接 Checkpoint 失败：{err}；且清理尾步文件失败：{cleanup}"
                ));
            }
            return Err(format!("写入克隆交接 Checkpoint 失败：{err}"));
        }
    };
    rt.store
        .confirm_checkpoint_prompt(&child_tid, &saved_ckpt.checkpoint_id)
        .map_err(|e| format!("确认克隆交接 Checkpoint 提示状态失败：{e}"))?;
    let rebuilt = rt
        .store
        .rebuild_task_snapshot(&child_tid)
        .ok_or_else(|| format!("无法从磁盘重建克隆交接子任务快照：{child_tid}"))?;
    rt.cache_task_snapshot(&child_tid, rebuilt.clone());
    created_task.snapshot = rebuilt;
    Ok(cloned_len)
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
            in_live_turn_loop: false,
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
            in_live_turn_loop: false,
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
            in_live_turn_loop: false,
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
            in_live_turn_loop: false,
        })
        .await;
        assert!(ok_res.is_ok(), "single spawn with 2 free slots must succeed: {:?}", ok_res.err());

        // Scope status also carries projectConcurrency.
        let scope_val = rt.scope_status("proj-conc:explicit", Some(pid));
        assert_eq!(scope_val["projectConcurrency"]["maxConcurrency"], 3);
    }

    #[tokio::test]
    async fn clone_context_enforces_tech_master_exclusivity_breakthrough_prereq_and_worker_handoff() {
        let (rt, _tmp) = make_conc_test_runtime("tm-clone-ctx");
        let pid = "proj-tm-clone";

        // 1. Ordinary Implicit Lead MUST be denied Fail-Closed when passing cloneContext=true.
        let lead = seed_active_snap(&rt, "t-ord-lead", pid, "proj-tm-clone:implicit", None, true);
        let mut args = std::collections::BTreeMap::new();
        args.insert("role".into(), serde_json::json!("worker"));
        args.insert("title".into(), serde_json::json!("Slice worker"));
        args.insert("directive".into(), serde_json::json!("Continue protocol frame parsing"));
        args.insert("cloneContext".into(), serde_json::json!(true));
        let spawn_call = ha_types::ToolCall {
            call_id: "c-clone-deny".into(),
            name: "swarm.spawn".into(),
            arguments: args.clone(),
        };
        let denied = execute_single_swarm_spawn(KernelToolCtx {
            rt: &rt,
            task_id: &lead.task_id,
            snap: &lead,
            holder: "proj-tm-clone:implicit",
            call: &spawn_call,
            args: ha_types::JsonOpArgs(&spawn_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
            in_live_turn_loop: false,
        })
        .await
        .err()
        .expect("ordinary implicit lead must be denied cloneContext=true");
        assert!(denied.contains("仅限 TechMaster"), "unexpected denial: {denied}");

        // 2. TechMaster session WITHOUT prior breakthrough tool execution MUST be rejected.
        let tm_created = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "TM Root".into(),
                    directive: "Dissect frame header and patch bounds check".into(),
                    project_id: Some(pid.into()),
                    creator_id: Some("human".into()),
                    initial_owner: Some("proj-tm-clone:explicit".into()),
                    agent_key: Some("proj-tm-clone:explicit".into()),
                    interactive_mode: Some(ha_types::InteractiveMode::TechMaster),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create tech_master task");
        let tm_tid = tm_created.snapshot.task_id.clone();
        let tm_snap = tm_created.snapshot.clone();

        let empty_err = execute_single_swarm_spawn(KernelToolCtx {
            rt: &rt,
            task_id: &tm_tid,
            snap: &tm_snap,
            holder: "proj-tm-clone:explicit",
            call: &spawn_call,
            args: ha_types::JsonOpArgs(&spawn_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
            in_live_turn_loop: false,
        })
        .await
        .err()
        .expect("TechMaster without breakthrough execution must be rejected");
        assert!(empty_err.contains("先亲自执行部分破冰步骤"), "unexpected err: {empty_err}");

        // 3. Seed TechMaster live breakthrough execution (1 TechMaster-only `user.reply` + 1 real `read_file`),
        //    then call swarm.spawn(role="worker", cloneContext=true) and verify Worker's assembled turn context!
        rt.save_live_turn_context(
            &tm_tid,
            crate::LiveTurnContext {
                inbox: Default::default(),
                holder: "proj-tm-clone:explicit".into(),
                role: ha_types::ConsoleAgentRole::TechMaster,
                interactive_mode: Some(ha_types::InteractiveMode::TechMaster),
                workspace_cwd: None,
                checkpoint_count: 0,
                seen_journal_len: 1,
                seen_goal_patch_seq: 0,
                folded_goal_patch_seq: 0,
                messages: vec![
                    ha_types::ModelMessage {
                        role: ha_types::MessageRole::System,
                        content: "TM system".into(),
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: None,
                    },
                    ha_types::ModelMessage {
                        role: ha_types::MessageRole::Assistant,
                        content: "Starting Stage-3 breakthrough inspection on frame parser.".into(),
                        images: vec![],
                        tool_calls: vec![
                            ha_types::ToolCall {
                                call_id: "tm-reply-1".into(),
                                name: "user.reply".into(),
                                arguments: std::collections::BTreeMap::from([(
                                    "message".into(),
                                    serde_json::json!("Taking over breakthrough step"),
                                )]),
                            },
                            ha_types::ToolCall {
                                call_id: "tm-read-1".into(),
                                name: "read_file".into(),
                                arguments: std::collections::BTreeMap::from([(
                                    "path".into(),
                                    serde_json::json!("src/frame_parser.rs"),
                                )]),
                            },
                        ],
                        tool_call_id: None,
                    },
                    ha_types::ModelMessage {
                        role: ha_types::MessageRole::Tool,
                        content: "{\"replied\":true}".into(),
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: Some("tm-reply-1".into()),
                    },
                    ha_types::ModelMessage {
                        role: ha_types::MessageRole::Tool,
                        content: "pub fn parse_frame_len(buf: &[u8]) -> usize { u16::from_be_bytes([buf[0], buf[1]]) as usize }".into(),
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: Some("tm-read-1".into()),
                    },
                ],
            },
        );

        let spawned = execute_single_swarm_spawn(KernelToolCtx {
            rt: &rt,
            task_id: &tm_tid,
            snap: &tm_snap,
            holder: "proj-tm-clone:explicit",
            call: &spawn_call,
            args: ha_types::JsonOpArgs(&spawn_call.arguments),
            turn_file_changes: &[],
            pre_save_messages: None,
            in_live_turn_loop: false,
        })
        .await
        .expect("TechMaster with breakthrough trajectory must succeed in cloning context to worker");

        let SwarmSpawnPayload::Created(created_box) = spawned else {
            panic!("expected CreatedSpawnPayload");
        };
        assert_eq!(created_box.context_cloned_from.as_deref(), Some(tm_tid.as_str()));
        assert!(created_box.cloned_message_count.unwrap_or(0) >= 4);

        let worker_tid = created_box.snapshot.task_id.clone();
        let worker_snap = rt.store.rebuild_task_snapshot(&worker_tid).expect("worker snapshot");
        let worker_holder = "proj-tm-clone:implicit".to_string();
        let (worker_msgs, _layout, _) = rt
            .assemble_turn_context(
                &worker_tid,
                &worker_snap,
                &worker_holder,
                ha_types::ConsoleAgentRole::Implicit,
            )
            .expect("assemble worker turn context with cloned breakthrough trajectory");

        // Worker retains its own System Prompt while inheriting TechMaster's sanitized Assistant->Tool trajectory!
        assert!(worker_msgs[0].content.contains("Scoped Same-Worktree Execution Worker"));
        let has_preserved_read_call = worker_msgs.iter().any(|m| {
            m.role == ha_types::MessageRole::Assistant
                && m.tool_calls.len() == 1
                && m.tool_calls[0].name == "read_file"
                && m.tool_calls[0].call_id == "tm-read-1"
        });
        assert!(has_preserved_read_call, "worker context must preserve read_file tool call");
        let has_dangling_user_reply_call = worker_msgs.iter().any(|m| {
            m.tool_calls.iter().any(|tc| tc.name == "user.reply")
                || m.tool_call_id.as_deref() == Some("tm-reply-1")
        });
        assert!(
            !has_dangling_user_reply_call,
            "TechMaster-only user.reply must be sanitized out of active worker tool_calls"
        );
        let has_frame_parser_output = worker_msgs.iter().any(|m| {
            m.role == ha_types::MessageRole::Tool
                && m.tool_call_id.as_deref() == Some("tm-read-1")
                && m.content.contains("parse_frame_len")
        });
        assert!(has_frame_parser_output, "worker context must contain breakthrough read_file output");
        let has_handoff_note = worker_msgs.iter().any(|m| {
            m.role == ha_types::MessageRole::User
                && m.content.contains("TechMaster 破冰上下文克隆交接")
        });
        assert!(has_handoff_note, "worker context must end with TechMaster continuation handoff");
    }
}

