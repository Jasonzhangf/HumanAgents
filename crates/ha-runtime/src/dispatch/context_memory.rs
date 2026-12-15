use super::{ok_json, BoxToolFuture, KernelToolCtx};
use ha_types::{ApprovalChannel, TaskStage, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) fn op_scope_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let vis = ha_operators::fsm::lookup_scope_visibility(
        ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
    );
    let pid = if vis.can_query_foreign_project_scope {
        ctx.args.str("projectId").or(ctx.snap.project_id.as_deref())
    } else {
        ctx.snap.project_id.as_deref()
    };
    Ok(ctx.rt.scope_status(ctx.holder, pid).to_string())
}

pub(super) fn op_policy_manage(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let actor_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false);
    let actor_role = actor_policy.base_role;
    let actor_pid = ctx.snap.project_id.as_deref().or_else(|| {
        let p = ha_types::project_id_from_agent_key(ctx.holder);
        (!p.is_empty()).then_some(p)
    });
    let action = ctx.args.trimmed_or("action", "inspect");
    let default_scope = if actor_policy.can_manage_global_workspace {
        "global"
    } else {
        "project"
    };
    let requested_scope = ctx.args.trimmed_or("scope", default_scope);
    let target_pid = ctx.args.trimmed("projectId").or(actor_pid);

    if action == "inspect" {
        let overrides = ctx.rt.get_runtime_policy_overrides();
        let ws_override = ctx.snap.workspace_cwd.as_deref().map(std::path::Path::new);
        let view = ctx.rt.resolve_effective_permission_view(
            Some(ctx.holder),
            target_pid,
            ws_override,
            ctx.snap.subagent_role,
            ctx.snap.is_design_member(),
            &ctx.snap.write_scope,
            &ctx.snap.approved_extra_paths,
        );
        return ok_json(json!({
            "ok": true,
            "actor": ctx.holder,
            "actorRole": actor_role,
            "actorProjectId": actor_pid,
            "targetProjectId": target_pid,
            "sandboxMode": view.sandbox_mode,
            "turboOutsideWorkspaceWriteAllowed": view.turbo_outside_workspace_write_allowed,
            "roleSandboxUnrestricted": view.role_sandbox_unrestricted,
            "writeScopeExtendsSandbox": view.write_scope_extends_sandbox,
            "projectWorkspaceCwd": view.primary_path,
            "projectAllowedPaths": view.registered_allowed_paths,
            "linkedGitWorktrees": view.linked_git_worktrees,
            "effectiveAllowedPaths": view.effective_allowed_paths,
            "policyTable": ha_operators::fsm::export_effective_policy_table_json(&overrides),
        }));
    }

    let mutation_scope = match requested_scope {
        "global" => ha_operators::fsm::PolicyMutationScope::Global,
        "project" => {
            let pid = target_pid.ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "policy.manage(scope=project) 必须指定有效的 projectId",
                )
            })?;
            ha_operators::fsm::PolicyMutationScope::Project(pid)
        }
        other => {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                &format!("policy.manage: 未知 scope `{other}`（仅支持 global / project）"),
            ));
        }
    };
    ha_operators::fsm::authorize_policy_table_mutation(actor_role, actor_pid, mutation_scope)?;

    match action {
        "add_allowed_path" => {
            let pid = target_pid.ok_or("add_allowed_path 仅支持绑定到具体 projectId")?;
            let path = ctx.args.trimmed("path").ok_or("add_allowed_path 缺少非空 path 参数")?;
            let paths = ctx
                .rt
                .register_project_worktree_path(pid, path)
                .map_err(|e| e.to_string())?;
            ok_json(json!({ "ok": true, "action": action, "projectId": pid, "allowedPaths": paths }))
        }
        "remove_allowed_path" => {
            let pid = target_pid.ok_or("remove_allowed_path 仅支持绑定到具体 projectId")?;
            let path = ctx.args.trimmed("path").ok_or("remove_allowed_path 缺少非空 path 参数")?;
            let explicit_key = ha_types::default_explicit_agent_for_project(pid);
            let paths = ctx
                .rt
                .remove_agent_allowed_path(&explicit_key, path)
                .map_err(|e| e.to_string())?;
            ok_json(json!({ "ok": true, "action": action, "projectId": pid, "allowedPaths": paths }))
        }
        "update_policy" => match mutation_scope {
            ha_operators::fsm::PolicyMutationScope::Global => {
                let mut cur = ctx.rt.get_runtime_policy_overrides();
                if let Some(p) = ctx.args.parse_strict("roleSandboxUnrestricted")? {
                    cur.role_sandbox_unrestricted = p;
                }
                if let Some(p) = ctx.args.parse_strict("roleWriteScopeExtendsSandbox")? {
                    cur.role_write_scope_extends_sandbox = p;
                }
                if let Some(p) = ctx.args.parse_strict("approvalRouteOverrides")? {
                    cur.approval_route_overrides = p;
                }
                let saved = ctx
                    .rt
                    .set_runtime_policy_overrides(cur, Some(ctx.holder))
                    .map_err(|e| e.to_string())?;
                ok_json(json!({
                    "ok": true,
                    "scope": "global",
                    "policyTable": ha_operators::fsm::export_effective_policy_table_json(&saved),
                }))
            }
            ha_operators::fsm::PolicyMutationScope::Project(pid) => {
                let cur_all = ctx.rt.get_runtime_policy_overrides();
                let mut pov = cur_all.project_overrides.get(pid).cloned().unwrap_or_default();
                if let Some(p) = ctx.args.parse_strict("roleSandboxUnrestricted")? {
                    pov.role_sandbox_unrestricted = p;
                }
                if let Some(p) = ctx.args.parse_strict("roleWriteScopeExtendsSandbox")? {
                    pov.role_write_scope_extends_sandbox = p;
                }
                if let Some(p) = ctx.args.parse_strict("approvalRouteOverrides")? {
                    pov.approval_route_overrides = p;
                }
                let saved = ctx
                    .rt
                    .set_project_policy_override(pid, pov, Some(ctx.holder))
                    .map_err(|e| e.to_string())?;
                ok_json(json!({
                    "ok": true,
                    "scope": "project",
                    "projectId": pid,
                    "projectOverride": saved.project_overrides.get(pid),
                }))
            }
        },
        other => Err(format!(
            "policy.manage: 未知 action `{other}`（仅支持 inspect / update_policy / add_allowed_path / remove_allowed_path）"
        )),
    }
}

pub(super) fn op_inbox_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let category = ctx
        .args
        .str("category")
        .map(ha_types::InboxCategory::from_str_loose);
    let items = ctx.rt.list_inbox_items(
        Some(ctx.holder),
        category,
        ctx.args.bool_or("includeDone", false),
    );
    ok_json(json!({ "ok": true, "agentKey": ctx.holder, "count": items.len(), "items": items }))
}

pub(super) fn op_inbox_claim(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids = ctx.args.str_vec("ids");
    let claimed = ctx
        .rt
        .claim_inbox_items(Some(ctx.holder), &ids, Some(ctx.task_id))
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "ok": true, "claimedCount": claimed.len(), "claimed": claimed }))
}

pub(super) fn op_inbox_complete(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids = ctx.args.str_vec("ids");
    let updated = ctx
        .rt
        .complete_inbox_items(ctx.holder, &ids, ctx.args.bool_or("dismiss", false))
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "ok": true, "updatedCount": updated.len(), "items": updated }))
}

pub(super) fn op_board_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let pid = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
    let mut out = ctx.rt.unified_state_snapshot(ctx.holder, pid);
    if let Some(obj) = out.as_object_mut() {
        let center_pid = pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let root_scope = ctx.snap.parent_task_id.as_deref();
        obj.insert(
            "projectCenter".into(),
            ctx.rt
                .project_center_projection(center_pid, root_scope, Some(ctx.holder)),
        );
    }
    Ok(out.to_string())
}

pub(super) fn op_session_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let pid = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
    Ok(ctx
        .rt
        .list_agent_sessions_summary(ctx.holder, pid)
        .to_string())
}

pub(super) fn op_checkpoint_search(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let results = ctx.rt.search_checkpoints(
        Some(ctx.holder),
        ctx.args.str("keyword"),
        ctx.args.str("before"),
        ctx.args.str("onDate"),
        ctx.args.str("sort") == Some("asc"),
    );
    ok_json(json!({ "count": results.len(), "checkpoints": results }))
}

pub(super) fn op_checkpoint_edit(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.str_or("taskId", ctx.task_id);
    let cid = ctx.args.str_or("checkpointId", "");
    let t = ctx
        .rt
        .edit_checkpoint(
            tid,
            cid,
            ctx.args.str("title"),
            ctx.args.str("summary"),
            ctx.args.str("detail"),
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "edited": true, "taskId": t.snapshot.task_id }))
}

pub(super) fn op_checkpoint_prune(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let ids = ctx.args.str_vec("checkpointIds");
    let res = ctx.rt.prune_checkpoints(
        Some(ctx.holder),
        &ids,
        ctx.args.str("keyword"),
        ctx.args.str("before"),
        ctx.args.str("onDate"),
        ctx.args.bool_or("dryRun", false),
    );
    Ok(res.to_string())
}

fn load_full_task_snapshot(rt: &crate::KernelRuntime, tid: &str) -> Option<ha_types::TaskSnapshot> {
    let cached = rt.read_state().tasks.get(tid).cloned()?;
    let needs_disk_reload = cached.checkpoints.is_empty()
        || cached.archived
        || cached.stage == Some(TaskStage::Closed)
        || cached.status.is_terminal();
    if needs_disk_reload {
        rt.store.rebuild_task_snapshot(tid).or(Some(cached))
    } else {
        Some(cached)
    }
}

fn resolve_projected_task_bug_ids(rt: &crate::KernelRuntime, tid: &str) -> Vec<String> {
    rt.resolve_bug_ids_for_task(tid)
}

pub(super) fn op_checkpoint_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let tid = ctx.args.str_or("taskId", ctx.task_id);
    let layers = ctx.rt.store.get_checkpoint_index_layers(tid);
    let ckpts = load_full_task_snapshot(ctx.rt, tid)
        .map(|s| s.checkpoints)
        .unwrap_or_default();
    ok_json(json!({ "taskId": tid, "indexLayers": layers, "checkpoints": ckpts }))
}

fn classify_swarm_role_label(snap: &ha_types::TaskSnapshot) -> &'static str {
    match snap.subagent_role {
        Some(ha_types::SubagentRole::Worker) => "worker",
        Some(ha_types::SubagentRole::Reviewer) => "reviewer",
        Some(ha_types::SubagentRole::Planner) => "planner",
        Some(ha_types::SubagentRole::Auditor) => "auditor",
        None => {
            let r = snap
                .agent_key
                .as_deref()
                .map(ha_types::ConsoleAgentRole::from_agent_key)
                .unwrap_or(ha_types::ConsoleAgentRole::Implicit);
            match r {
                ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit => "leader",
                ha_types::ConsoleAgentRole::Implicit => "lead",
                ha_types::ConsoleAgentRole::Patrol => "patrol",
                ha_types::ConsoleAgentRole::Memory => "memory",
                ha_types::ConsoleAgentRole::Auditor => "auditor",
            }
        }
    }
}

fn compute_task_available_ops(
    rt: &crate::KernelRuntime,
    snap: &ha_types::TaskSnapshot,
    actor: &str,
) -> Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>> {
    let engineering_delivery_blocked_reason = rt.delivery_blocked_reason(snap);
    let state = rt.read_state();
    let st = &*state;
    let eff_status = crate::KernelRuntime::effective_task_status_in_state(st, snap);
    let eff_snap = ha_types::TaskSnapshot {
        status: eff_status,
        ..snap.clone()
    };
    let is_paused = crate::KernelRuntime::is_task_inference_paused_in_state(st, snap);
    let has_live_children = st.tasks.values().any(|child| {
        !child.archived
            && child.parent_task_id.as_deref() == Some(snap.task_id.as_str())
            && child.stage != Some(TaskStage::Closed)
            && !crate::KernelRuntime::effective_task_status_in_state(st, child).is_terminal()
    });
    let holder_policy = ha_operators::fsm::lookup_role_policy_for_key(actor, None, false);
    ha_operators::fsm::enabled_task_operations(
        &eff_snap,
        &ha_operators::fsm::TaskOpContext {
            is_paused,
            is_agent_issued: true,
            has_live_subtasks: has_live_children,
            waiting_on_timer: false,
            caller_role: Some(holder_policy.base_role),
            approval_channel: Some(ApprovalChannel::Agent),
            engineering_delivery_blocked_reason,
        },
    )
}

pub(super) fn op_swarm_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let vis = ha_operators::fsm::lookup_scope_visibility(
        ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
    );
    let pid = if vis.can_query_foreign_project_scope {
        ctx.args
            .trimmed("projectId")
            .or(ctx.snap.project_id.as_deref())
    } else {
        ctx.snap.project_id.as_deref()
    };
    let only_subagents = ctx.args.bool_or("onlySubagents", false);
    let include_tickets = ctx.args.bool_or("includeTickets", true);
    let include_history = ctx.args.bool_or("includeHistory", false);
    let limit = ctx.args.u64_or("limit", 40).clamp(1, 200) as usize;

    let (raw_subagents, live_task_ids): (Vec<(String, Value)>, HashSet<String>) = {
        let st = ctx.rt.read_state();
        let live_ids: HashSet<String> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && crate::KernelRuntime::effective_task_status_in_state(&st, t).is_in_flight()
            })
            .map(|t| t.task_id.clone())
            .collect();

        let caller_is_shared_main = crate::KernelRuntime::is_shared_main_session_task(ctx.snap);
        let caller_proj = ctx
            .snap
            .project_id
            .as_deref()
            .map(ha_types::canonical_project_id);
        let mut matched: Vec<ha_types::TaskSnapshot> = st
            .tasks
            .values()
            .filter(|c| {
                !c.archived
                    && (c.parent_task_id.as_deref() == Some(ctx.task_id)
                        || (caller_is_shared_main
                            && c.task_id != ctx.task_id
                            && c.parent_task_id.is_none()
                            && c.task_category.is_standard()
                            && c.creator_id.as_deref() == Some(ctx.holder)
                            && c.project_id
                                .as_deref()
                                .map(ha_types::canonical_project_id)
                                == caller_proj))
            })
            .cloned()
            .collect();
        drop(st);
        // Deterministic ordering: updated_at DESC, task_id ASC tie-breaker
        matched.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });

        let items = matched
            .iter()
            .take(limit)
            .map(|c| {
                let ops = compute_task_available_ops(ctx.rt, c, ctx.holder);
                let st = ctx.rt.read_state();
                let eff_status = crate::KernelRuntime::effective_task_status_in_state(&st, c);
                let blocked_reason = c
                    .pending_approval
                    .as_ref()
                    .map(|p| p.reason.as_str())
                    .or_else(|| c.error.as_ref().map(|e| e.message.as_str()))
                    .or(c.waiting_question.as_deref());
                (
                    c.task_id.clone(),
                    json!({
                        "taskId": c.task_id,
                        "title": c.title,
                        "swarmRole": classify_swarm_role_label(c),
                        "subagentRole": c.subagent_role,
                        "taskKind": c.task_kind,
                        "agentKey": c.agent_key,
                        "ticketId": c.ticket_id,
                        "status": eff_status,
                        "persistedStatus": c.status,
                        "stage": c.stage,
                        "boardLane": ha_operators::fsm::classify_board_lane(c),
                        "isActivelyRunning": st.active.contains(&c.task_id),
                        "isQueued": st.queue.iter().any(|q| q == &c.task_id),
                        "blockedReason": blocked_reason,
                        "checkpoint": c.checkpoint,
                        "availableOperations": ops,
                        "updatedAt": c.updated_at,
                    }),
                )
            })
            .collect();
        (items, live_ids)
    };

    let subagents: Vec<Value> = raw_subagents
        .into_iter()
        .map(|(tid, mut v)| {
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "bugIds".into(),
                    json!(resolve_projected_task_bug_ids(ctx.rt, &tid)),
                );
            }
            v
        })
        .collect();

    let scope = ctx.rt.scope_status(ctx.holder, pid);
    let mut out = json!({
        "ok": true,
        "projectId": pid,
        "parentTaskId": ctx.task_id,
        "subagentCount": subagents.len(),
        "subagents": subagents,
        "scope": scope,
    });
    if let Some(obj) = out.as_object_mut() {
        if !only_subagents {
            obj.insert(
                "board".into(),
                ctx.rt.unified_state_snapshot(ctx.holder, pid),
            );
            let center_pid = pid.unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
            let root_scope = ctx.snap.parent_task_id.as_deref();
            obj.insert(
                "projectCenter".into(),
                ctx.rt
                    .project_center_projection(center_pid, root_scope, Some(ctx.holder)),
            );
        }
        if include_tickets {
            let mut raw_tickets = ctx.rt.list_structured_tickets(pid);
            raw_tickets.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.ticket_id.cmp(&b.ticket_id))
            });
            let tickets: Vec<Value> = raw_tickets
                .into_iter()
                .take(limit)
                .map(|t| ctx.rt.project_ticket_with_ops(&t, &live_task_ids))
                .collect();

            let mut raw_bugs = ctx.rt.list_bugs(pid, None, false);
            raw_bugs.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.bug_id.cmp(&b.bug_id))
            });
            let bugs: Vec<Value> = raw_bugs
                .into_iter()
                .take(limit)
                .map(|b| {
                    let ops = ha_operators::fsm::enabled_bug_operations(&b);
                    let mut bv = json!(b);
                    if let Some(bobj) = bv.as_object_mut() {
                        bobj.insert("availableOperations".into(), json!(ops));
                    }
                    bv
                })
                .collect();
            obj.insert("tickets".into(), json!(tickets));
            obj.insert("openBugs".into(), json!(bugs));
        }
        if include_history {
            obj.insert(
                "sessions".into(),
                ctx.rt.list_agent_sessions_summary(ctx.holder, pid),
            );
        }
    }
    ok_json(out)
}

pub(super) fn op_swarm_read(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let explicit_task_id = ctx.args.trimmed("taskId");
    let ticket_id_arg = ctx.args.trimmed("ticketId");
    let ckpt_filter = ctx.args.alias_trimmed(&["checkpointId", "indexId"]);
    let include_transcript = ctx.args.bool_or("includeTranscript", true);

    if explicit_task_id.is_none() {
        if let Some(tkt_id) = ticket_id_arg {
            let ticket = ctx.rt.get_structured_ticket(tkt_id).ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                    &format!("unknown ticket: {tkt_id}"),
                )
            })?;
            let linked_task = ticket
                .linked_task_id
                .as_deref()
                .and_then(|ltid| ctx.rt.get_task_full(ltid));
            return ok_json(json!({
                "ok": true,
                "ticket": ctx.rt.project_single_ticket(&ticket),
                "linkedTask": linked_task,
            }));
        }
    }

    let tid = explicit_task_id.unwrap_or(ctx.task_id);
    let inspect_raw = super::task_mutate::op_task_inspect(ctx)?;
    let mut inspect_val: Value = serde_json::from_str(&inspect_raw).unwrap_or_else(|_| json!({}));
    let full_snap_opt = load_full_task_snapshot(ctx.rt, tid);
    let layers = ctx.rt.store.get_checkpoint_index_layers(tid);
    let mut ckpts = full_snap_opt
        .as_ref()
        .map(|s| s.checkpoints.clone())
        .unwrap_or_default();
    if let Some(cid) = ckpt_filter {
        ckpts.retain(|c| c.checkpoint_id == cid);
    }
    let linked_ticket = ticket_id_arg
        .or_else(|| full_snap_opt.as_ref().and_then(|s| s.ticket_id.as_deref()))
        .and_then(|btid| ctx.rt.get_structured_ticket(btid));

    let (eff_status_opt, avail_ops_opt, sorted_children): (
        Option<ha_types::TaskStatus>,
        Option<Vec<ha_operators::fsm::EnabledOp<ha_operators::fsm::TaskOp>>>,
        Vec<Value>,
    ) = {
        let (es, ao) = if let Some(ref s) = full_snap_opt {
            let status =
                crate::KernelRuntime::effective_task_status_in_state(&ctx.rt.read_state(), s);
            (
                Some(status),
                Some(compute_task_available_ops(ctx.rt, s, ctx.holder)),
            )
        } else {
            (None, None)
        };
        let mut kids: Vec<ha_types::TaskSnapshot> = ctx
            .rt
            .read_state()
            .tasks
            .values()
            .filter(|c| !c.archived && c.parent_task_id.as_deref() == Some(tid))
            .cloned()
            .collect();
        kids.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        let kid_vals = kids
            .iter()
            .map(|c| {
                let k_eff =
                    crate::KernelRuntime::effective_task_status_in_state(&ctx.rt.read_state(), c);
                let k_ops = compute_task_available_ops(ctx.rt, c, ctx.holder);
                json!({
                    "taskId": c.task_id,
                    "title": c.title,
                    "swarmRole": classify_swarm_role_label(c),
                    "subagentRole": c.subagent_role,
                    "status": k_eff,
                    "stage": c.stage,
                    "boardLane": ha_operators::fsm::classify_board_lane(c),
                    "checkpoint": c.checkpoint,
                    "availableOperations": k_ops,
                    "updatedAt": c.updated_at,
                })
            })
            .collect();
        (es, ao, kid_vals)
    };

    if let Some(obj) = inspect_val.as_object_mut() {
        if let Some(ref s) = full_snap_opt {
            obj.insert("swarmRole".into(), json!(classify_swarm_role_label(s)));
            if obj.get("checkpoint").is_none() || obj.get("checkpoint") == Some(&Value::Null) {
                obj.insert("checkpoint".into(), json!(s.checkpoint));
            }
        }
        if let Some(es) = eff_status_opt {
            obj.insert("status".into(), json!(es));
        }
        if let Some(ops) = avail_ops_opt {
            obj.insert("availableOperations".into(), json!(ops));
        }
        obj.insert(
            "bugIds".into(),
            json!(resolve_projected_task_bug_ids(ctx.rt, tid)),
        );
        obj.insert("children".into(), json!(sorted_children));
        obj.insert("indexLayers".into(), json!(layers));
        obj.insert("checkpoints".into(), json!(ckpts));
        if let Some(tkt) = linked_ticket {
            obj.insert("ticket".into(), ctx.rt.project_single_ticket(&tkt));
        }
        if include_transcript {
            let transcript: Vec<Value> = ctx
                .rt
                .read_task_journal_tail(tid, 80)
                .into_iter()
                .filter(|e| {
                    matches!(
                        e.kind.as_str(),
                        "task.input"
                            | "model.text"
                            | "tool.call"
                            | "tool.result"
                            | "checkpoint"
                            | "checkpoint.saved"
                            | "checkpoint.rollback"
                            | "checkpoint.edited"
                            | "task.blocked"
                    )
                })
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|e| {
                    json!({
                        "seq": e.seq,
                        "ts": e.ts,
                        "kind": e.kind,
                        "data": e.data,
                    })
                })
                .collect();
            obj.insert("recentTranscript".into(), json!(transcript));
        }
    }
    ok_json(inspect_val)
}

pub(super) fn op_workspace_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        struct WsCreateDagCtx<'a> {
            raw_cwd: &'a str,
            name: &'a str,
            project_name: Option<&'a str>,
            create_if_missing: bool,
            machine_id: Option<String>,
            machine_name: Option<String>,
            already_exists: bool,
            workspace: Option<crate::WorkspaceNode>,
            rejection: Option<String>,
        }
        let mut wctx = WsCreateDagCtx {
            raw_cwd: "",
            name: ctx.args.trimmed_or("name", ""),
            project_name: ctx.args.trimmed("projectName"),
            create_if_missing: ctx.args.bool_or("createIfMissing", false),
            machine_id: ctx
                .args
                .trimmed("machineId")
                .filter(|s| *s != "local")
                .map(String::from),
            machine_name: ctx.args.trimmed("machineName").map(String::from),
            already_exists: false,
            workspace: None,
            rejection: None,
        };

        ha_operators::fsm::execute_dag_sync(
            &ha_operators::fsm::WORKSPACE_CREATE_DAG,
            &mut wctx,
            |node, wctx| -> Result<Option<ha_operators::fsm::WorkspaceCreateBranch>, String> {
                match node {
                    ha_operators::fsm::WorkspaceCreateNode::AuthorizeWorkspaceRole => {
                        if !ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false)
                            .can_manage_global_workspace
                        {
                            wctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                                &format!(
                                    "角色边界拒绝：仅本地 CEO（{}）有权调用 workspace.create 创建工作区。",
                                    ha_types::DEFAULT_CEO_AGENT_KEY
                                ),
                            ));
                            return Ok(Some(ha_operators::fsm::WorkspaceCreateBranch::Rejected));
                        }
                        Ok(Some(ha_operators::fsm::WorkspaceCreateBranch::Next))
                    }
                    ha_operators::fsm::WorkspaceCreateNode::ValidateWorkspacePath => {
                        let Some(raw_cwd) = ctx.args.alias_trimmed(&["cwd", "rootPath"]) else {
                            wctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::InvalidInput,
                                "workspace.create 必须提供非空 cwd 目录路径。",
                            ));
                            return Ok(Some(ha_operators::fsm::WorkspaceCreateBranch::Rejected));
                        };
                        wctx.raw_cwd = raw_cwd;
                        if wctx.machine_id.is_none() {
                            if ctx.rt.is_inside_runtime_data_root(raw_cwd) {
                                wctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::SandboxPathOutsideWorkspace,
                                    &format!(
                                        "拒绝注册：路径「{raw_cwd}」位于 HumanAgent 内部运行态目录（{}）下，严禁将 task-notes/memory/tasks 等内部存储目录注册为用户工作区或项目。请直接读写文件，不要调用 workspace.create。",
                                        ctx.rt.config.data_root.display()
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::WorkspaceCreateBranch::Rejected,
                                ));
                            }
                            let path = std::path::Path::new(raw_cwd);
                            if !path.exists() {
                                if wctx.create_if_missing {
                                    if let Err(e) = std::fs::create_dir_all(path) {
                                        wctx.rejection =
                                            Some(ha_operators::fsm::format_agent_error(
                                                ha_operators::fsm::AgentErrorCode::OperationFailed,
                                                &format!("创建本地目录失败（{raw_cwd}）：{e}"),
                                            ));
                                        return Ok(Some(
                                            ha_operators::fsm::WorkspaceCreateBranch::Rejected,
                                        ));
                                    }
                                } else {
                                    wctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                        ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                                        &format!(
                                            "本地目录不存在：{raw_cwd}（如需自动建目录，请传 createIfMissing=true）"
                                        ),
                                    ));
                                    return Ok(Some(
                                        ha_operators::fsm::WorkspaceCreateBranch::Rejected,
                                    ));
                                }
                            } else if !path.is_dir() {
                                wctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                                    &format!("指定路径不是目录：{raw_cwd}"),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::WorkspaceCreateBranch::Rejected,
                                ));
                            }
                        }
                        Ok(Some(ha_operators::fsm::WorkspaceCreateBranch::Next))
                    }
                    ha_operators::fsm::WorkspaceCreateNode::DedupeOrRegisterWorkspace => {
                        let existing = ctx
                            .rt
                            .read_state()
                            .workspaces
                            .workspaces
                            .iter()
                            .find(|w| {
                                w.cwd.trim() == wctx.raw_cwd && w.machine_id == wctx.machine_id
                            })
                            .cloned();
                        if let Some(ws) = existing {
                            wctx.already_exists = true;
                            wctx.workspace = Some(ws);
                            return Ok(Some(
                                ha_operators::fsm::WorkspaceCreateBranch::ReusedExisting,
                            ));
                        }
                        let mut ws = ctx.rt.create_workspace_with_machine(
                            wctx.name,
                            wctx.raw_cwd,
                            wctx.machine_id.clone(),
                            wctx.machine_name.clone(),
                        );
                        if let (Some(pname), Some(first_proj)) =
                            (wctx.project_name, ws.projects.first())
                        {
                            if let Ok(updated_proj) =
                                ctx.rt.update_project(&first_proj.id, Some(pname), None)
                            {
                                if let Some(p0) = ws.projects.first_mut() {
                                    *p0 = updated_proj;
                                }
                            }
                        }
                        let proj_id = ws.projects.first().map(|p| p.id.clone());
                        let explicit_key = proj_id.as_deref().map(|pid| {
                            ha_types::agent_key_for_project(
                                pid,
                                ha_types::ConsoleAgentRole::Explicit,
                            )
                        });
                        ctx.rt.broadcast_update(
                            "workspaces.updated",
                            json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
                        );
                        ctx.rt.record_dispatch_event(
                            ctx.task_id,
                            None,
                            None,
                            ctx.holder,
                            explicit_key.as_deref(),
                            None,
                            None,
                            "workspace.create",
                            "created",
                            None,
                            Some(&format!("{} ({})", ws.name, ws.cwd)),
                        );
                        wctx.already_exists = false;
                        wctx.workspace = Some(ws);
                        Ok(Some(ha_operators::fsm::WorkspaceCreateBranch::CreatedNew))
                    }
                    ha_operators::fsm::WorkspaceCreateNode::FinalizeWorkspaceCreate => Ok(None),
                }
            },
        )?;

        if let Some(err) = wctx.rejection {
            return Err(err);
        }
        let ws = wctx
            .workspace
            .expect("workspace present on non-rejected exit");
        let remote_sync = match ws.machine_id.as_deref() {
            Some(rid) => Some(
                ctx.rt
                    .sync_workspace_to_remote_node(rid, &ws, wctx.create_if_missing)
                    .await,
            ),
            None => None,
        };
        let proj_id = ws.projects.first().map(|p| p.id.clone());
        let explicit_key = proj_id
            .as_deref()
            .map(|pid| ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit));
        ok_json(json!({
            "ok": true,
            "alreadyExists": wctx.already_exists,
            "workspace": ws,
            "projectId": proj_id,
            "explicitAgentKey": explicit_key,
            "remoteSync": remote_sync,
        }))
    })
}

pub(super) fn op_memory_commit_default(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let pid = ctx
        .args
        .str("projectId")
        .or(ctx.snap.project_id.as_deref())
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
    let title = ctx.args.str("title").unwrap_or(&ctx.snap.title);
    let content = ctx.args.str_or("content", "");
    ctx.rt.record_checkpoint_to_stream_memory(
        pid,
        ctx.task_id,
        &format!("mem-stream-{}", ctx.task_id),
        title,
        content,
    );
    ok_json(json!({ "committed": true, "projectId": pid, "layer": "stream" }))
}

pub(super) fn op_memory_propose_approval(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let scope = match ctx.args.str_or("scope", "project_memory") {
        "user_preference" => ha_types::MemoryTargetScope::UserPreference,
        "global_memory" => ha_types::MemoryTargetScope::GlobalMemory,
        "erp_skill" => ha_types::MemoryTargetScope::ErpSkill,
        _ => ha_types::MemoryTargetScope::ProjectMemory,
    };
    let target_skill = if scope == ha_types::MemoryTargetScope::ErpSkill {
        let raw_skill = ctx
            .args
            .alias_str(&["targetSkill", "target_skill"])
            .unwrap_or("");
        Some(crate::KernelRuntime::sanitize_erp_skill_slug(raw_skill)?)
    } else {
        None
    };
    let pid = ctx.args.str("projectId").or(ctx.snap.project_id.as_deref());
    let title = ctx.args.str_or("title", "语义与记忆待审提案");
    let content = ctx.args.str_or("content", "");
    let full_content = match ctx.args.str("conflict") {
        Some(c) => format!("{content}\n[冲突说明] {c}"),
        None => content.to_string(),
    };
    let entry = ctx.rt.propose_memory_for_approval_with_skill(
        scope,
        pid,
        Some(ctx.task_id),
        title,
        &full_content,
        target_skill.as_deref(),
    );
    ok_json(json!({ "proposed": true, "entry": entry }))
}

pub(super) fn op_swarm_post(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let text = ctx
        .args
        .trimmed("text")
        .ok_or_else(|| "text 不能为空".to_string())?;
    let kind = ctx.args.trimmed("kind").unwrap_or("progress");
    let mentions = ctx.args.str_vec("mentions");
    let root_id = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
    let from_role = if ctx.task_id == root_id {
        "leader"
    } else {
        classify_swarm_role_label(ctx.snap)
    };
    let out = ctx
        .rt
        .post_swarm_board_message(
            &root_id,
            Some(ctx.task_id),
            &ctx.snap.title,
            from_role,
            kind,
            text,
            &mentions,
        )
        .map_err(|e| e.to_string())?;
    ok_json(out)
}

pub(super) fn op_swarm_board(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let since = ctx.call.arguments.get("since").and_then(Value::as_u64);
    let seqs: Option<Vec<u64>> = ctx
        .call
        .arguments
        .get("seqs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_u64).collect());
    let limit = ctx.args.u64_or("limit", 20).clamp(1, 100) as usize;
    let include_roster = ctx.args.bool_or("includeRoster", false);
    let root_id = ctx.rt.resolve_swarm_root_task_id(ctx.task_id);
    let out = ctx.rt.read_swarm_board(
        &root_id,
        since,
        seqs.as_deref(),
        limit,
        include_roster,
    );
    ok_json(out)
}

pub(super) fn op_swarm_model(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let target_tid = ctx
        .args
        .trimmed("taskId")
        .ok_or_else(|| "taskId 不能为空".to_string())?;
    let target = ctx
        .rt
        .get_task(target_tid)
        .ok_or_else(|| format!("未找到目标任务 {target_tid}"))?;
    let caller_proj = ctx.caller_project_id();
    if !ha_types::is_global_project(caller_proj)
        && !ctx.rt.task_belongs_to_project(&target.snapshot, caller_proj)
    {
        return Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
            "跨项目封装红线：禁止切换其他项目任务的模型配置",
        ));
    }
    let provider_id = ctx.args.trimmed("providerId");
    let model = ctx.args.alias_trimmed(&["model", "modelOverride"]);
    let reason = ctx.args.trimmed("reason");
    let resume = ctx.args.bool_or("resume", false);
    let out = ctx
        .rt
        .switch_task_model(target_tid, ctx.holder, provider_id, model, reason, resume)
        .map_err(|e| e.to_string())?;
    ok_json(out)
}
