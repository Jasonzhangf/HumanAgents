use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::fsm::{format_agent_error, AgentErrorCode};
use ha_operators::subjects::s4_swarm_spawn::{
    expand_swarm_spawn_shards, format_swarm_spawn_board_brief, s4_swarm_task_spawn,
    AdmittedSwarmSpawnPlan, SwarmSpawnContext, SwarmTaskSpawnRequest, SwarmTaskSpawnRequestBody,
};
use ha_types::TicketStatus;
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};

pub(super) fn op_task_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        if let Some(shard_calls) = expand_swarm_spawn_shards(ctx.call)? {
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
        let val = execute_single_swarm_spawn(ctx).await?;
        ok_json(val)
    })
}

async fn execute_single_swarm_spawn(ctx: KernelToolCtx<'_>) -> Result<Value, String> {
    let candidate_new_tid = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let admitted_plan = {
        let tasks_snap = ctx.rt.read_state().tasks.clone();
        let project_exists = |pid: &str| ctx.rt.project_exists(pid);
        let find_project_cwd = |pid: &str| ctx.rt.find_project_cwd(pid);
        let lookup_ticket = |tid: &str| ctx.rt.get_structured_ticket(tid);
        let lookup_bug = |bid: &str| ctx.rt.get_bug(bid);
        let resolve_task_bug_ids = |tid: &str| ctx.rt.resolve_bug_ids_for_task(tid);
        let format_bugs_context = |bids: &[String]| ctx.rt.format_bugs_context_for_ticket(bids);
        let subagent_role_has_provider = |rk: &str| ctx.rt.subagent_role_has_provider(rk);
        let is_task_effectively_terminal = |t: &ha_types::TaskSnapshot| {
            let st = ctx.rt.read_state();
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
        };
        let plan = s4_swarm_task_spawn().run(
            &spawn_ctx,
            SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                arguments: ctx.call.arguments.clone(),
                candidate_task_id: candidate_new_tid,
            })),
        )?;
        plan
    };

    match admitted_plan {
        AdmittedSwarmSpawnPlan::ReplayExisting {
            existing_task_id,
            swarm_role_label,
            next_action_hint,
        } => {
            let existing_task = ctx.rt.get_task(&existing_task_id).ok_or_else(|| {
                format_agent_error(
                    AgentErrorCode::ResourceNotFound,
                    &format!("重放目标任务不存在：{existing_task_id}"),
                )
            })?;
            let mut out_val = json!(existing_task);
            if let Some(obj) = out_val.as_object_mut() {
                obj.insert("snapshot".into(), json!(existing_task.snapshot));
                obj.insert("swarmRole".into(), Value::String(swarm_role_label.into()));
                obj.insert("reused".into(), Value::Bool(true));
                if let Some(hint) = next_action_hint {
                    obj.insert("nextActionHint".into(), Value::String(hint.into()));
                }
            }
            Ok(out_val)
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
            Ok(json!({
                "steered": true,
                "deliveryMode": "steer",
                "taskId": target_task_id,
                "task": steered,
            }))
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
                .record_task_input_with_event_id(
                    &plan.live_task_id,
                    &plan.coalesced_text,
                    "swarm_send",
                    None,
                    &[],
                    false,
                    Some(&ev_id),
                )
                .map_err(|e| e.to_string())?;
            if let Some(rebuilt) = ctx.rt.store.rebuild_task_snapshot(&plan.live_task_id) {
                ctx.rt.cache_task_snapshot(&plan.live_task_id, rebuilt);
            }
            if let Some(live_proj) = ctx.rt.get_task(&plan.live_task_id) {
                let s = &live_proj.snapshot;
                if s.status == ha_types::TaskStatus::Running {
                    if !ctx.rt.defer_requeue_if_active(&plan.live_task_id) {
                        ctx.rt
                            .ensure_delivery_queued(&plan.live_task_id)
                            .map_err(|e| e.to_string())?;
                    }
                } else if s.status == ha_types::TaskStatus::Created {
                    ctx.rt
                        .ensure_delivery_queued(&plan.live_task_id)
                        .map_err(|e| e.to_string())?;
                } else if s.status == ha_types::TaskStatus::Queued {
                    ctx.rt.drain_queue();
                } else if s.pending_approval.is_none() {
                    if s.status.is_terminal() {
                        ctx.rt
                            .reopen_task_by_actor(&plan.live_task_id, ctx.holder)
                            .map_err(|e| e.to_string())?;
                    } else {
                        ctx.rt
                            .resume_task_by_actor(&plan.live_task_id, ctx.holder)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            Ok(json!({
                "ok": true,
                "reused": true,
                "taskId": plan.live_task_id,
                "conflictBugId": plan.conflict_bug_id,
                "agentKey": plan.assignee_agent_key,
            }))
        }
        AdmittedSwarmSpawnPlan::CreateTask(mut plan) => {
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
            let (bound_ticket_id, newly_minted_cross_ticket, mut created_task) =
                if plan.mint_cross_project_ticket {
                    let admitted = crate::subjects::s4_execution::admit_task_create_via_chip(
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
                            &plan.dispatch_proj,
                            plan.admission.wire_name,
                            &plan.title,
                            &plan.effective_directive,
                            Some(&plan.assignee_agent_key),
                            ctx.holder,
                            Some(ctx.task_id),
                            &plan.bug_ids,
                            None,
                            true,
                            Some((plan.admission, plan.bug_ids.clone())),
                        )
                        .map_err(|e| e.to_string())?;
                    let minted_tid = created_tkt.ticket_id;
                    plan.task_input.ticket_id = Some(minted_tid.clone());
                    match ctx.rt.persist_admitted_task_create(plan.task_input, &admitted) {
                        Ok(c) => (Some(minted_tid), newly_created, c),
                        Err(e) => {
                            if newly_created {
                                if let Err(comp_err) = ctx.rt.close_sub_ticket(
                                    &minted_tid,
                                    ctx.holder,
                                    true,
                                    &format!("跨项目任务投递失败，自动回滚新建工单：{e}"),
                                ) {
                                    return Err(format_agent_error(
                                        AgentErrorCode::OperationFailed,
                                        &format!(
                                            "跨项目任务投递失败（{e}），且新建工单 `{minted_tid}` 回滚补偿失败（{comp_err}）；工单 `{minted_tid}` 仍未回滚关闭，保留恢复责任，严禁视为已回滚。"
                                        ),
                                    ));
                                }
                            }
                            return Err(e.to_string());
                        }
                    }
                } else {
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
                                    return Err(format_agent_error(
                                        AgentErrorCode::OperationFailed,
                                        &format!(
                                            "入站工单 `{tid_str}` 绑定失败（{bind_err}），且任务 `{}` 终态失败落盘亦失败（{abort_err}）；任务 `{}` 仍以 Created 保留在磁盘与内存快照中待恢复，严禁视为已回滚。",
                                            plan.candidate_new_tid, plan.candidate_new_tid
                                        ),
                                    ));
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

            let mut out_val = json!(created_task);
            if let Some(obj) = out_val.as_object_mut() {
                obj.insert("snapshot".into(), json!(created_task.snapshot));
                obj.insert(
                    "swarmRole".into(),
                    Value::String(plan.swarm_role_label.into()),
                );
                obj.insert(
                    "canonicalDispatchKind".into(),
                    Value::String(plan.admission.wire_name.into()),
                );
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
                        Some(ctx.task_id),
                        &ctx.snap.title,
                        plan.caller_board_author_role,
                        "brief",
                        &mirror_text,
                        &[],
                    ) {
                        eprintln!("[swarm-board] post spawn brief {swarm_root}: {err}");
                    }
                }
                obj.insert("inheritedBugIds".into(), json!(plan.bug_ids));
                if plan.write_scope_stripped_for_readonly {
                    obj.insert(
                        "writeScopeStrippedForReadonlyRole".into(),
                        Value::Bool(true),
                    );
                }
                if let Some(hint) = plan.next_action_hint {
                    obj.insert("nextActionHint".into(), Value::String(hint.into()));
                }
            }
            Ok(out_val)
        }
    }
}

#[cfg(test)]
mod reviewer_context_tests {
    use ha_operators::subjects::s4_swarm_spawn::format_reviewer_worker_evidence_from_tasks;

    #[test]
    fn reviewer_context_references_only_assigned_worker_evidence() {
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

        let mut other = worker.clone();
        other.task_id = "other-worker".into();
        let context = format_reviewer_worker_evidence_from_tasks(
            "manager-1",
            7,
            &[worker.task_id.clone()],
            [&worker, &other],
        );
        for private in [
            "other-worker",
            "Created and ran",
            "preflight.log",
            "./preflight.sh",
        ] {
            assert!(!context.contains(private));
        }
        for evidence in [
            "worker-current",
            "manager-1` is at deliveryVersion=7",
            "deliveryVersion=3",
            "checkpoint-3",
            "includeTranscript=false",
        ] {
            assert!(
                context.contains(evidence),
                "missing reviewer evidence: {evidence}"
            );
        }
    }

    #[tokio::test]
    async fn swarm_spawn_reuses_active_implicit_leader_auto_reopens_closed_archive_and_ignores_redundant_explicit_role() {
        let dir = std::env::temp_dir().join(format!(
            "ha-spawn-reuse-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("proj-reuse", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let caller = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Explicit main session".into(),
                    directive: "Handle user work".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;

        // Closed Feature archive should auto-reopen and satisfy engineering `debug` dispatch.
        let feat = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Feature,
                "Closed feature archive",
                "desc",
                Some("p1"),
                Some("user"),
                Vec::new(),
                Vec::new(),
                &explicit_key,
            )
            .unwrap();
        crate::subjects::s2_archive::update_bug_via_chip(
            &rt,
            &feat.bug_id,
            Some(ha_types::BugStatus::Closed),
            None,
            None,
            Some("discarded"),
            None,
            true,
            None,
            &explicit_key,
        )
        .unwrap();

        let mk_args = |v: serde_json::Value| -> std::collections::BTreeMap<String, serde_json::Value> {
            serde_json::from_value(v).unwrap()
        };
        let first = rt
            .handle_kernel_tool(
                &caller.task_id,
                &caller,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: "c-spawn-1".into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(serde_json::json!({
                        "title": "Fix feature",
                        "directive": "Initial wave",
                        "taskKind": "debug",
                        "role": "worker",
                        "bugIds": [feat.bug_id],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(first.ok, "first swarm.spawn failed: {}", first.output);
        let first_json: serde_json::Value = serde_json::from_str(&first.output).unwrap();
        let leader_tid = first_json["taskId"].as_str().unwrap().to_string();
        assert_eq!(
            rt.get_bug(&feat.bug_id).unwrap().status,
            ha_types::BugStatus::Reopened
        );

        let second = rt
            .handle_kernel_tool(
                &caller.task_id,
                &caller,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: "c-spawn-2".into(),
                    name: "swarm.spawn".into(),
                    arguments: mk_args(serde_json::json!({
                        "title": "Follow-up on same archive",
                        "directive": "Additional scope from user",
                        "taskKind": "debug",
                        "bugIds": [feat.bug_id],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(second.ok, "second swarm.spawn must reuse active leader: {}", second.output);
        let second_json: serde_json::Value = serde_json::from_str(&second.output).unwrap();
        assert_eq!(second_json["reused"], serde_json::json!(true));
        assert_eq!(second_json["taskId"].as_str(), Some(leader_tid.as_str()));
        let entries = rt.store.replay(&rt.store.journal_path(&leader_tid));
        assert!(entries.iter().any(|e| {
            e.kind == "task.input"
                && e.data.get("text").and_then(|v| v.as_str()) == Some("Additional scope from user")
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
