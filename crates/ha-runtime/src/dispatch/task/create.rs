use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::TaskStage;
use serde_json::json;

pub(super) fn op_task_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let title = ctx.args.str_or("title", "子任务").to_string();
        let mut effective_directive = ctx.args.str_or("directive", "").to_string();
        let raw_target = ctx.args.str_or("toAgentKey", ctx.holder).to_string();
        let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
        let caller_profile = ha_operators::fsm::resolve_role_profile_id(
            caller_role,
            ctx.snap.subagent_role,
            ctx.snap.is_design_member(),
            false,
        );
        let caller_dispatch = ha_operators::fsm::lookup_task_dispatch_policy(caller_profile);
        if !caller_dispatch.can_create_subtasks {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                "叶子执行者边界红线：worker / planner / reviewer 属于叶子执行角色，不走三段式编排，严禁再调用 task.create 派生 sub-worker。请直接完成当前受托任务并通过 turn.end 交回隐式编排 Agent。",
            ));
        }
        let raw_role = ha_types::ConsoleAgentRole::from_agent_key(&raw_target);
        let raw_target_policy = ha_operators::fsm::lookup_role_policy(raw_role, None, false);
        let caller_proj = ha_types::project_id_from_agent_key(ctx.holder);
        let target_pid_str = ha_types::project_id_from_agent_key(&raw_target);
        let is_cross_project = !target_pid_str.is_empty() && target_pid_str != caller_proj;
        if is_cross_project {
            if !ctx.rt.project_exists(target_pid_str) {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                    &format!(
                        "目标项目不存在：{target_pid_str}，拒绝跨项目派发（请先通过 scope.status 核对已注册项目）"
                    ),
                ));
            }
            if !raw_target_policy.external_inbound_allowed {
                let explicit_key = ha_types::agent_key_for_project(
                    target_pid_str,
                    ha_types::ConsoleAgentRole::Explicit,
                );
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                    &format!(
                        "跨项目封装红线：外部禁止直接访问或派发其他项目的隐式 Agent（{raw_target}）。请挂单到目标项目的显式 Agent（{explicit_key}）或使用 ticket.create，由对方显式 Agent 自行内部派发。"
                    ),
                ));
            }
            if caller_dispatch.blocks_cross_project_dispatch
                && !ha_types::is_global_project(caller_proj)
            {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                    "跨项目元任务递归拦截：禁止在业务执行线（implicit / subagent）内跨项目递归派发子任务。如遇其他项目或框架问题，请先用 bug.create 记录（非 P0/P1 不阻断主线）；确属 P0/P1 阻断时请直接上报 Explicit / CEO 裁决，严禁把旁支问题挂入当前业务任务树。",
                ));
            }
        }
        let target_proj_id =
            if !target_pid_str.is_empty() && !ha_types::is_global_project(target_pid_str) {
                Some(target_pid_str.to_string())
            } else {
                ctx.snap.project_id.clone()
            };
        let target_cwd = if is_cross_project {
            ctx.rt.find_project_cwd(target_pid_str)
        } else {
            target_proj_id
                .as_deref()
                .and_then(|pid| ctx.rt.find_project_cwd(pid))
                .or_else(|| ctx.snap.workspace_cwd.clone())
        };
        let (creator_key, to_agent) = if is_cross_project {
            let target_explicit = ha_types::agent_key_for_project(
                target_pid_str,
                ha_types::ConsoleAgentRole::Explicit,
            );
            (ctx.holder.to_string(), Some(target_explicit))
        } else {
            let eff_agent = if raw_target_policy.is_control_plane_slot
                && caller_dispatch.normalizes_local_manager_target_to_implicit
            {
                ha_types::sibling_agent_key(&raw_target, ha_types::ConsoleAgentRole::Implicit)
            } else {
                raw_target
            };
            (ctx.holder.to_string(), Some(eff_agent))
        };
        let ancestor_depth = ctx.rt.task_ancestor_depth(ctx.snap);
        const SAFETY_MAX_RECURSION_DEPTH: usize = 8;
        if ancestor_depth >= SAFETY_MAX_RECURSION_DEPTH {
            return Err(format!(
                "递归深度安全熔断（当前深度 {ancestor_depth} 已达上限 {SAFETY_MAX_RECURSION_DEPTH}）：禁止继续无限向下递归拆分子任务。"
            ));
        }
        let raw_subagent_role = ctx.args.alias_trimmed(&["subagentRole", "subagent_role"]);
        let mut depends_on = ctx.args.str_vec("dependsOn");
        let mut write_scope = ctx.args.str_vec("writeScope");
        let is_local = !is_cross_project;
        let strips_subagent_fields = is_local && caller_dispatch.strips_subagent_fields_on_local;
        let explicit_requested_reviewer = is_local
            && caller_dispatch.allows_reviewer_override_on_local
            && raw_subagent_role.is_some_and(|s| s.eq_ignore_ascii_case("reviewer"));
        if strips_subagent_fields {
            depends_on.clear();
            write_scope.clear();
        }
        let parsed_subagent_role: Option<ha_types::SubagentRole> = if explicit_requested_reviewer {
            Some(ha_types::SubagentRole::Reviewer)
        } else if strips_subagent_fields {
            None
        } else {
            raw_subagent_role
                .and_then(|s| serde_json::from_value(serde_json::Value::String(s.to_lowercase())).ok())
                .or_else(|| is_local.then_some(caller_dispatch.default_local_subagent_role).flatten())
        };
        let to_agent = if explicit_requested_reviewer {
            let rev_proj = target_proj_id
                .as_deref()
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
            Some(ha_types::reviewer_agent_for_project(rev_proj))
        } else {
            to_agent
        };
        let dispatch_proj = target_proj_id
            .as_deref()
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let assignee_str = to_agent
            .as_deref()
            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
        let raw_gate_tier = ctx.args.alias_str(&["gateTier", "taskTier", "complexity"]);
        let role_default_kind = parsed_subagent_role
            .and_then(ha_operators::fsm::lookup_subagent_role_dispatch)
            .and_then(|r| r.default_task_kind);
        let parsed_task_kind = ha_operators::fsm::resolve_gate_tier_task_kind(raw_gate_tier)
            .or(role_default_kind)
            .or_else(|| {
                ctx.args
                    .str("taskKind")
                    .and_then(ha_types::TaskKind::parse_loose)
                    .or(ctx.snap.task_kind)
            });

        if caller_dispatch.checks_review_rejection_circuit_breaker
            && matches!(
                parsed_subagent_role,
                Some(ha_types::SubagentRole::Planner | ha_types::SubagentRole::Worker)
            )
        {
            let rejected_rounds = ctx
                .snap
                .review_receipts
                .iter()
                .filter(|r| r.verdict == "rejected")
                .count();
            if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!(
                        "审查打回次数熔断（已达 {} 轮上限）：禁止继续自动重规划或重写自旋。请立即停止并按分级上行链交由上一级处理（Implicit 满 2 轮 -> Explicit -> CEO；CEO 满 2 轮仍不行 -> 交人类裁决 ask.user），严禁把旁支问题塞进主线反复重跑全流程。",
                        ha_types::MAX_REVIEW_REJECT_ROUNDS
                    ),
                ));
            }
        }

        let norm_new_title = title.trim().to_lowercase();
        if !norm_new_title.is_empty() {
            let dup_child = ctx.rt.read_state().tasks.values().find_map(|t| {
                (!t.archived
                    && t.parent_task_id.as_deref() == Some(ctx.task_id)
                    && t.subagent_role == parsed_subagent_role
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(
                        t.status,
                        ha_types::TaskStatus::Created
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Running
                    )
                    && t.title.trim().to_lowercase() == norm_new_title)
                    .then(|| (t.task_id.clone(), t.status))
            });
            if let Some((dup_id, dup_status)) = dup_child {
                return ok_json(json!({
                    "taskId": dup_id,
                    "status": dup_status,
                    "reused": true,
                    "note": "已存在同名活跃子任务，直接复用以避免重复派发克隆。",
                }));
            }
        }

        if parsed_subagent_role == Some(ha_types::SubagentRole::Reviewer) {
            let (has_live_reviewer, rejected_count) = {
                let st = ctx.rt.read_state();
                let live_rev = st.tasks.values().any(|t| {
                    !t.archived
                        && t.parent_task_id.as_deref() == Some(ctx.task_id)
                        && t.subagent_role == Some(ha_types::SubagentRole::Reviewer)
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(
                            t.status,
                            ha_types::TaskStatus::Created
                                | ha_types::TaskStatus::Queued
                                | ha_types::TaskStatus::Running
                        )
                });
                let rej_cnt = st
                    .tasks
                    .get(ctx.task_id)
                    .map(|p| p.review_receipts.iter().filter(|r| r.verdict != "ok").count())
                    .unwrap_or(0);
                (live_rev, rej_cnt)
            };
            if has_live_reviewer {
                return Err(
                    "审查去重熔断：当前任务下已存在正在执行的 Reviewer，禁止并发重复派发第二个 Reviewer。请等待当前审查结束。"
                        .to_string(),
                );
            }
            if rejected_count >= 2 {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!(
                        "审查 2 轮熔断：当前任务已累计打回 {rejected_count} 轮（上限 2 轮），严禁继续原地重派 Reviewer。请立刻整理核心分歧与最小可行方案交回上一级（显式 Agent / CEO）裁决。"
                    ),
                ));
            }
        }

        if matches!(
            parsed_subagent_role,
            Some(ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
        ) && !effective_directive.contains("[原始需求锚点 · Origin Anchor")
        {
            if let Some(anchor) = ctx.rt.resolve_origin_anchor_for_task(ctx.task_id) {
                let gate_note = if parsed_subagent_role == Some(ha_types::SubagentRole::Planner) {
                    "【Planner 原始需求对齐硬门禁】规划前必须逐条核对本子任务是否与上方「原始需求锚点」一致；若派发指令包含原始需求未要求的额外框架/看门狗/回退演练/删除算子等膨胀范围，必须主动裁剪回最小必要边界并在计划中标注 scopeDrift。"
                } else {
                    "【Reviewer 原始需求对齐硬门禁】审查时必须以「原始需求锚点」为唯一验收基准：一方面拦截补丁式绕过，另一方面禁止借审查扩大原始需求范围、禁止为测试残留要求新建子项目或额外演练框架。"
                };
                effective_directive = format!("{anchor}\n{gate_note}\n\n---\n{effective_directive}");
            }
        }
        if parsed_subagent_role == Some(ha_types::SubagentRole::Worker) {
            let (planner_contract, _) = ctx.rt.planner_dispatch_evidence(ctx.task_id);
            if let Some((pid_task, ptitle, psummary)) = planner_contract {
                if !effective_directive.contains("[Planner 调查报告与执行合同]") {
                    effective_directive = format!(
                        "[Planner 调查报告与执行合同 · {pid_task} ({ptitle})]\n{psummary}\n\n---\n{effective_directive}"
                    );
                }
            }
        }

        let role_has_configured_provider = parsed_subagent_role
            .and_then(ha_operators::fsm::lookup_subagent_role_dispatch)
            .is_some_and(|row| ctx.rt.subagent_role_has_provider(row.provider_role_key));
        let effective_provider_id = if role_has_configured_provider {
            None
        } else {
            ctx.args.trimmed("providerId").map(String::from)
        };
        let raw_bug_ids = ctx.args.str_vec("bugIds");
        let explicit_ticket_arg = ctx.args.alias_trimmed(&["ticketId", "ticket_id"]);
        let referenced_ticket = explicit_ticket_arg
            .or(ctx.snap.ticket_id.as_deref())
            .and_then(|tid_ref| {
                ctx.rt
                    .list_structured_tickets(Some(dispatch_proj))
                    .into_iter()
                    .find(|t| t.ticket_id == tid_ref)
            });
        let inherited_ticket_bug_ids = referenced_ticket
            .as_ref()
            .map(|t| t.bug_ids.clone())
            .unwrap_or_default();
        let is_legacy_grandfathered_ticket = referenced_ticket.as_ref().is_some_and(|t| {
            !ha_operators::status_projection_op::classify_ticket_status(t.status).is_terminal
                && t.kind.eq_ignore_ascii_case("task")
                && t.bug_ids.is_empty()
        });
        let is_top_level_business_dispatch =
            caller_dispatch.strips_subagent_fields_on_local && !explicit_requested_reviewer;
        if is_top_level_business_dispatch && parsed_task_kind.is_none() {
            return Err(
                "[ERP 派发门禁拒绝] 缺少必填分类字段 `taskKind`。\n可选下一步：\n1. 简单问答 / 快速小改 / 只读调研：传 `taskKind=\"simple\" | \"fast\" | \"search\"`（免挂 `bugIds` 与系统性 Review）；\n2. 排障 / 开发 / 工程任务：先查重或建单（`bug.search` -> `bug.create`），再传 `taskKind=\"debug\" | \"dev\" | \"work\"` 与有效 `bugIds=[\"BUG-...\" / \"FEAT-...\"]`。\n（详见内置 Skill `internal-collaboration-ticket`）"
                    .to_string(),
            );
        }
        let effective_raw_bug_ids = if !raw_bug_ids.is_empty() {
            raw_bug_ids
        } else {
            inherited_ticket_bug_ids
        };
        let (mut require_bug_for_task, expected_bug_kind_for_task, kind_label_for_task) =
            if is_top_level_business_dispatch {
                match parsed_task_kind.map(ha_operators::fsm::lookup_task_kind_dispatch) {
                    Some(row) => (row.require_bug_ids, row.expected_bug_kind.clone(), row.kind_label),
                    None => (false, None, "unknown"),
                }
            } else {
                (false, None, "subagent")
            };
        if is_legacy_grandfathered_ticket && effective_raw_bug_ids.is_empty() {
            require_bug_for_task = false;
        }
        let bug_ids = ctx.rt.validate_dispatch_bug_ids(
            dispatch_proj,
            expected_bug_kind_for_task,
            &effective_raw_bug_ids,
            require_bug_for_task,
            kind_label_for_task,
        )?;
        if !bug_ids.is_empty() {
            let bug_ctx = ctx.rt.format_bugs_context_for_ticket(&bug_ids);
            if !bug_ctx.is_empty() {
                effective_directive = format!("{effective_directive}{bug_ctx}");
            }
        }
        let delivery_mode = ctx
            .args
            .alias_trimmed(&["deliveryMode", "delivery_mode"])
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "parallel".into());
        let steer_target_tid = ctx.args.alias_trimmed(&["targetTaskId", "target_task_id"]);
        let after_task_id = ctx.args.alias_trimmed(&["afterTaskId", "after_task_id"]);
        if delivery_mode == "steer" {
            let resolved_target = steer_target_tid.map(String::from).or_else(|| {
                to_agent.as_deref().and_then(|ak| {
                    ctx.rt
                        .list_tasks_for_agent(Some(ak))
                        .into_iter()
                        .find(|t| {
                            matches!(
                                t.snapshot.status,
                                ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                            )
                        })
                        .map(|t| t.snapshot.task_id)
                })
            });
            if let Some(target_tid) = resolved_target {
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
                to_agent.as_deref().and_then(|ak| {
                    ctx.rt
                        .list_tasks_for_agent(Some(ak))
                        .into_iter()
                        .find(|t| {
                            t.snapshot.task_id != ctx.task_id
                                && matches!(
                                    t.snapshot.status,
                                    ha_types::TaskStatus::Running
                                        | ha_types::TaskStatus::Queued
                                        | ha_types::TaskStatus::Created
                                )
                        })
                        .map(|t| t.snapshot.task_id)
                })
            });
            if let Some(prev_tid) = queue_after {
                if !depends_on.iter().any(|d| d == &prev_tid) {
                    depends_on.push(prev_tid);
                }
            }
        }

        let is_ticket_active = |t: &ha_types::TicketRecord| {
            matches!(
                t.status,
                ha_types::TicketStatus::Open
                    | ha_types::TicketStatus::Triaged
                    | ha_types::TicketStatus::InProgress
            )
        };
        let all_tickets = ctx.rt.list_structured_tickets(None);
        let explicit_candidate = explicit_ticket_arg.and_then(|req_tid| {
            all_tickets
                .iter()
                .find(|t| t.ticket_id == req_tid && is_ticket_active(t))
                .cloned()
        });
        let bug_candidate = if explicit_candidate.is_none() && bug_ids.len() == 1 {
            ctx.rt.find_active_ticket_for_bug(dispatch_proj, &bug_ids[0])
        } else {
            None
        };
        let parent_candidate =
            if !is_cross_project && explicit_candidate.is_none() && bug_candidate.is_none() {
                ctx.snap.ticket_id.as_deref().and_then(|ptid| {
                    all_tickets
                        .iter()
                        .find(|t| t.ticket_id == ptid && is_ticket_active(t))
                        .cloned()
                })
            } else {
                None
            };
        let (binding_source, candidate_ticket) = if let Some(t) = explicit_candidate {
            let src = if ha_operators::fsm::ticket_kind_requires_review(&t.kind) {
                ha_operators::fsm::TicketBindingSource::ExplicitEngineering
            } else {
                ha_operators::fsm::TicketBindingSource::ExplicitLightweight
            };
            (src, Some(t))
        } else if let Some(t) = bug_candidate {
            let src = if ha_operators::fsm::ticket_kind_requires_review(&t.kind) {
                ha_operators::fsm::TicketBindingSource::BugActiveEngineering
            } else {
                ha_operators::fsm::TicketBindingSource::BugActiveLightweight
            };
            (src, Some(t))
        } else if let Some(t) = parent_candidate {
            let src = if ha_operators::fsm::ticket_kind_requires_review(&t.kind) {
                ha_operators::fsm::TicketBindingSource::ParentEngineering
            } else {
                ha_operators::fsm::TicketBindingSource::ParentLightweight
            };
            (src, Some(t))
        } else {
            (ha_operators::fsm::TicketBindingSource::None, None)
        };
        let minted_ticket_id = match ha_operators::fsm::resolve_ticket_binding_policy(
            ha_types::TaskCategory::Standard,
            parsed_task_kind,
            binding_source,
        ) {
            ha_operators::fsm::TicketBindingAction::BindExisting => {
                candidate_ticket.map(|t| t.ticket_id)
            }
            ha_operators::fsm::TicketBindingAction::RejectFailClosed => {
                return Err(ha_operators::fsm::ticket_binding_reject_reason(
                    parsed_task_kind,
                    candidate_ticket.as_ref().map(|t| t.kind.as_str()),
                ));
            }
            ha_operators::fsm::TicketBindingAction::MintSubticket => ctx
                .rt
                .mint_dispatch_ticket_with_bugs(
                    dispatch_proj,
                    ctx.snap.ticket_id.as_deref(),
                    &title,
                    &effective_directive,
                    &creator_key,
                    Some(ctx.task_id),
                    assignee_str,
                    None,
                    &bug_ids,
                )
                .ok()
                .map(|t| t.ticket_id),
            ha_operators::fsm::TicketBindingAction::MintRootTicket => ctx
                .rt
                .mint_dispatch_ticket_with_bugs(
                    dispatch_proj,
                    None,
                    &title,
                    &effective_directive,
                    &creator_key,
                    Some(ctx.task_id),
                    assignee_str,
                    None,
                    &bug_ids,
                )
                .ok()
                .map(|t| t.ticket_id),
        };
        let deferred = ctx.args.bool_or("deferred", false);
        let c = ctx
            .rt
            .create_task(
                TaskCreateInput {
                    title: title.clone(),
                    directive: effective_directive.clone(),
                    project_id: target_proj_id.clone(),
                    parent_task_id: Some(ctx.task_id.to_string()),
                    ticket_id: minted_ticket_id.clone(),
                    creator_id: Some(creator_key),
                    initial_owner: to_agent.clone(),
                    agent_key: to_agent,
                    workspace_cwd: target_cwd,
                    subagent_role: parsed_subagent_role,
                    task_kind: parsed_task_kind,
                    provider_id: effective_provider_id,
                    depends_on,
                    write_scope,
                    ..Default::default()
                },
                !deferred,
                CreateTrustLevel::Internal,
            )
            .map_err(|e| e.to_string())?;
        if deferred {
            if let Some(ref target_ak) = c.snapshot.agent_key {
                let _ = ctx.rt.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: target_ak.clone(),
                    project_id: c.snapshot.project_id.clone(),
                    category: ha_types::InboxCategory::Task,
                    priority: ha_types::InboxPriority::P1,
                    title: c.snapshot.title.clone(),
                    summary: c.snapshot.directive.chars().take(240).collect(),
                    source: ctx.holder.to_string(),
                    dedupe_key: Some(format!("task:{}", c.snapshot.task_id)),
                    ref_task_id: Some(c.snapshot.task_id.clone()),
                    ref_ticket_id: minted_ticket_id.clone(),
                });
            }
        }
        ctx.rt.record_dispatch_event(
            &c.snapshot.task_id,
            Some(ctx.task_id),
            minted_ticket_id.as_deref(),
            ctx.holder,
            c.snapshot.agent_key.as_deref(),
            c.snapshot.subagent_role,
            c.snapshot.task_kind,
            "task.create",
            "queued",
            None,
            Some(&c.snapshot.title),
        );
        if let Some(ref tid_str) = minted_ticket_id {
            let linked_tid_update = if c.snapshot.subagent_role.is_some()
                && ctx.snap.ticket_id.as_deref() == Some(tid_str.as_str())
            {
                None
            } else {
                Some(c.snapshot.task_id.as_str())
            };
            let _ = ctx.rt.update_structured_ticket(
                tid_str,
                ctx.holder,
                Some(ha_types::TicketStatus::InProgress),
                linked_tid_update,
                None,
            );
        }
        let mut out_val = json!(c);
        if let Some(hint) = ha_operators::fsm::dispatch_next_action_hint(
            ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
        ) {
            if let Some(obj) = out_val.as_object_mut() {
                obj.insert("nextActionHint".into(), serde_json::Value::String(hint.into()));
            }
        }
        ok_json(out_val)
    })
}
