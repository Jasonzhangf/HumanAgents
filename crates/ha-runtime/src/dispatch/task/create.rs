use super::{ok_json, BoxToolFuture, KernelToolCtx};
use crate::CreateTrustLevel;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::TaskStage;
use serde_json::{json, Value};

/// Parses Swarm `role` / `subagentRole` under the `Leader + Worker` topology:
/// - `Explicit / CEO` is the default Leader:
///   - `role="worker"` (or `"implementer"`, or non-empty `writeScope`/`workspaceCwd` with omitted role) -> `Some(Worker)`
///   - `role="lead"` / `"leader"` (or omitted role with empty `writeScope`) -> `None` (spawns an isolated Secondary Swarm Leader)
///   - `role="reviewer" | "planner" | "auditor"` -> corresponding read-only specialist
/// - A Secondary Swarm Leader (`default_local_subagent_role == Some(Worker)`) can ONLY spawn leaf
///   `Worker / Planner / Reviewer / Auditor` (never nested `Lead -> Lead`).
fn resolve_swarm_subagent_role(
    raw_role: Option<&str>,
    is_local: bool,
    has_explicit_write_or_worktree: bool,
    caller_dispatch: &ha_operators::fsm::TaskDispatchPolicyRule,
) -> Result<Option<ha_types::SubagentRole>, String> {
    let norm = raw_role.map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    match norm.as_str() {
        "worker" | "implementer" => Ok(Some(ha_types::SubagentRole::Worker)),
        "reviewer" => Ok(Some(ha_types::SubagentRole::Reviewer)),
        "planner" => Ok(Some(ha_types::SubagentRole::Planner)),
        "auditor" => Ok(Some(ha_types::SubagentRole::Auditor)),
        "lead" | "leader" => {
            if is_local && caller_dispatch.default_local_subagent_role.is_some() {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "Swarm 拓扑深度限制：二级 Sub-Leader 禁止嵌套派生下级 Lead（严禁 Lead -> Lead 套娃）；请直接派生 role=\"worker\" | \"reviewer\" | \"planner\" | \"auditor\" 叶子成员。",
                ));
            }
            Ok(None)
        }
        "" => {
            if is_local {
                if let Some(def_sub) = caller_dispatch.default_local_subagent_role {
                    Ok(Some(def_sub))
                } else if has_explicit_write_or_worktree {
                    Ok(Some(ha_types::SubagentRole::Worker))
                } else {
                    Ok(None)
                }
            } else {
                Ok(None)
            }
        }
        other => Ok(serde_json::from_value(Value::String(other.to_string()))
            .ok()
            .or_else(|| {
                is_local
                    .then_some(caller_dispatch.default_local_subagent_role)
                    .flatten()
            })),
    }
}

pub(super) fn op_task_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        struct AgentDispatchCtx {
            title: String,
            effective_directive: String,
            caller_is_control_plane: bool,
            caller_dispatch: &'static ha_operators::fsm::TaskDispatchPolicyRule,
            is_cross_project: bool,
            target_proj_id: Option<String>,
            target_cwd: Option<String>,
            creator_key: String,
            to_agent: Option<String>,
            dispatch_proj: String,
            assignee_str: String,
            explicit_requested_reviewer: bool,
            parsed_subagent_role: Option<ha_types::SubagentRole>,
            parsed_task_kind: Option<ha_types::TaskKind>,
            depends_on: Vec<String>,
            write_scope: Vec<String>,
            write_scope_stripped_for_readonly: bool,
            bug_ids: Vec<String>,
            binding_action: Option<ha_operators::fsm::TicketBindingAction>,
            candidate_ticket: Option<ha_types::TicketRecord>,
            steer_plan: Option<(String, String)>,
            output: Option<Value>,
            rejection: Option<String>,
        }

        let title = ctx.args.trimmed_or("title", "子任务").to_string();
        let effective_directive = ctx.args.str_or("directive", "").to_string();
        let caller_role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
        let caller_profile = ha_operators::fsm::resolve_role_profile_id(
            caller_role,
            ctx.snap.subagent_role,
            ctx.snap.is_design_member(),
            false,
        );
        let caller_policy = ha_operators::fsm::lookup_role_scope_and_tool(caller_profile);
        let caller_dispatch = ha_operators::fsm::lookup_task_dispatch_policy(caller_profile);

        let mut dctx = AgentDispatchCtx {
            title,
            effective_directive,
            caller_is_control_plane: caller_policy.is_control_plane_slot,
            caller_dispatch,
            is_cross_project: false,
            target_proj_id: None,
            target_cwd: None,
            creator_key: ctx.holder.to_string(),
            to_agent: None,
            dispatch_proj: ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string(),
            assignee_str: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
            explicit_requested_reviewer: false,
            parsed_subagent_role: None,
            parsed_task_kind: None,
            depends_on: ctx.args.str_vec("dependsOn"),
            write_scope: ctx.args.str_vec("writeScope"),
            write_scope_stripped_for_readonly: false,
            bug_ids: Vec::new(),
            binding_action: None,
            candidate_ticket: None,
            steer_plan: None,
            output: None,
            rejection: None,
        };

        ha_operators::fsm::execute_dag_sync(
            &ha_operators::fsm::AGENT_TASK_DISPATCH_DAG,
            &mut dctx,
            |node, dctx| -> Result<Option<ha_operators::fsm::AgentTaskDispatchBranch>, String> {
                match node {
                    ha_operators::fsm::AgentTaskDispatchNode::ValidateCallerAndScope => {
                        if !dctx.caller_dispatch.can_create_subtasks {
                            dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                                "叶子执行者边界红线：worker / planner / reviewer 属于叶子执行角色，严禁继续调用 swarm.spawn / task.create 向下套娃派生。请直接完成当前任务并通过 turn.end 交回你的 Leader。",
                            ));
                            return Ok(Some(
                                ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                            ));
                        }
                        let raw_target = ctx.args.trimmed_or("toAgentKey", ctx.holder).to_string();
                        let raw_role = ha_types::ConsoleAgentRole::from_agent_key(&raw_target);
                        let raw_target_policy =
                            ha_operators::fsm::lookup_role_policy(raw_role, None, false);
                        let caller_proj = ha_types::project_id_from_agent_key(ctx.holder);
                        let target_pid_str = ha_types::project_id_from_agent_key(&raw_target);
                        let is_cross_project =
                            !target_pid_str.is_empty() && target_pid_str != caller_proj;
                        if is_cross_project {
                            if !ctx.rt.project_exists(target_pid_str) {
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                                    &format!(
                                        "目标项目不存在：{target_pid_str}，拒绝跨项目派发（请先通过 swarm.list 核对已注册项目）"
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                            if !raw_target_policy.external_inbound_allowed {
                                let explicit_key = ha_types::agent_key_for_project(
                                    target_pid_str,
                                    ha_types::ConsoleAgentRole::Explicit,
                                );
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                                    &format!(
                                        "跨项目封装红线：外部禁止直接访问或派发其他项目的内部执行槽位（{raw_target}）。请派发到目标项目的显式 Leader（{explicit_key}）或使用 ticket.create。"
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                            if dctx.caller_dispatch.blocks_cross_project_dispatch
                                && !ha_types::is_global_project(caller_proj)
                            {
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                                    "跨项目元任务递归拦截：禁止在局部 Swarm 执行线内跨项目递归派发子任务。如遇其他项目问题，请用 bug.create 记录或上报 Explicit / CEO。",
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                        }

                        let ancestor_depth = ctx.rt.task_ancestor_depth(ctx.snap);
                        if ancestor_depth >= ha_operators::fsm::MAX_TASK_DERIVATION_DEPTH {
                            dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::InvalidInput,
                                &format!(
                                    "递归深度安全熔断（当前深度 {ancestor_depth} 已达上限 {}）：禁止继续向下拆分子任务。",
                                    ha_operators::fsm::MAX_TASK_DERIVATION_DEPTH
                                ),
                            ));
                            return Ok(Some(
                                ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                            ));
                        }

                        let target_proj_id = if !target_pid_str.is_empty()
                            && !ha_types::is_global_project(target_pid_str)
                        {
                            Some(target_pid_str.to_string())
                        } else {
                            ctx.snap.project_id.clone()
                        };
                        let explicit_worktree_cwd = ctx
                            .args
                            .alias_trimmed(&["workspaceCwd", "workspace_cwd"])
                            .map(ToString::to_string);
                        let target_cwd = if is_cross_project {
                            ctx.rt.find_project_cwd(target_pid_str)
                        } else {
                            explicit_worktree_cwd
                                .clone()
                                .or_else(|| {
                                    target_proj_id
                                        .as_deref()
                                        .and_then(|pid| ctx.rt.find_project_cwd(pid))
                                })
                                .or_else(|| ctx.snap.workspace_cwd.clone())
                        };
                        let base_to_agent = if is_cross_project {
                            Some(ha_types::agent_key_for_project(
                                target_pid_str,
                                ha_types::ConsoleAgentRole::Explicit,
                            ))
                        } else if raw_target_policy.is_control_plane_slot
                            && dctx
                                .caller_dispatch
                                .normalizes_local_manager_target_to_implicit
                        {
                            Some(ha_types::sibling_agent_key(
                                &raw_target,
                                ha_types::ConsoleAgentRole::Implicit,
                            ))
                        } else {
                            Some(raw_target)
                        };

                        let raw_subagent_role =
                            ctx.args.alias_trimmed(&["role", "subagentRole", "subagent_role"]);
                        let is_local = !is_cross_project;
                        let explicit_requested_reviewer = is_local
                            && dctx.caller_is_control_plane
                            && dctx.caller_dispatch.allows_reviewer_override_on_local
                            && raw_subagent_role.is_some_and(|s| s.eq_ignore_ascii_case("reviewer"));
                        let strips_subagent_fields =
                            is_local && dctx.caller_dispatch.strips_subagent_fields_on_local;
                        if strips_subagent_fields {
                            dctx.depends_on.clear();
                            dctx.write_scope.clear();
                        }
                        let has_explicit_write_or_worktree =
                            !dctx.write_scope.is_empty() || explicit_worktree_cwd.is_some();
                        let parsed_subagent_role: Option<ha_types::SubagentRole> =
                            if explicit_requested_reviewer {
                                Some(ha_types::SubagentRole::Reviewer)
                            } else if strips_subagent_fields {
                                None
                            } else {
                                match resolve_swarm_subagent_role(
                                    raw_subagent_role,
                                    is_local,
                                    has_explicit_write_or_worktree,
                                    dctx.caller_dispatch,
                                ) {
                                    Ok(role_opt) => role_opt,
                                    Err(err) => {
                                        dctx.rejection = Some(err);
                                        return Ok(Some(
                                            ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                        ));
                                    }
                                }
                            };

                        // Auto-extend `writeScope` with explicit worktree CWD for writable roles
                        if is_local {
                            if let Some(ref wt) = explicit_worktree_cwd {
                                let writable_role = parsed_subagent_role
                                    .and_then(ha_operators::fsm::lookup_subagent_role_dispatch)
                                    .map(|r| r.allows_write_scope)
                                    .unwrap_or(true);
                                if writable_role && !dctx.write_scope.iter().any(|p| p == wt) {
                                    dctx.write_scope.push(wt.clone());
                                }
                            }
                        }

                        // Table-driven read-only subagent sanitization (`SUBAGENT_ROLE_DISPATCH_TABLE`)
                        if let Some(sub_row) = parsed_subagent_role
                            .and_then(ha_operators::fsm::lookup_subagent_role_dispatch)
                        {
                            if !sub_row.allows_write_scope && !dctx.write_scope.is_empty() {
                                dctx.write_scope.clear();
                                dctx.write_scope_stripped_for_readonly = true;
                            }
                        }

                        let to_agent = if explicit_requested_reviewer {
                            let rev_proj = target_proj_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                            Some(ha_types::reviewer_agent_for_project(rev_proj))
                        } else {
                            base_to_agent
                        };
                        let dispatch_proj = target_proj_id
                            .as_deref()
                            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                            .to_string();
                        let assignee_str = to_agent
                            .as_deref()
                            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                            .to_string();
                        let raw_gate_tier =
                            ctx.args.alias_trimmed(&["gateTier", "taskTier", "complexity"]);
                        let raw_task_kind_arg = ctx.args.trimmed("taskKind");
                        if let Some(raw_tk) = raw_task_kind_arg {
                            if raw_tk.eq_ignore_ascii_case("task")
                                || ha_types::TaskKind::parse_loose(raw_tk).is_none()
                            {
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                                    &format!(
                                        "派发契约拒绝：非法或模糊的 taskKind `{raw_tk}`（禁止使用 task 或未知类型；合法值：simple / fast / search / discussion / bug / debug / feature / dev / work）。"
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                        }
                        let role_default_kind = parsed_subagent_role
                            .and_then(ha_operators::fsm::lookup_subagent_role_dispatch)
                            .and_then(|r| r.default_task_kind);
                        let parsed_task_kind =
                            ha_operators::fsm::resolve_gate_tier_task_kind(raw_gate_tier)
                                .or(role_default_kind)
                                .or_else(|| {
                                    raw_task_kind_arg
                                        .and_then(ha_types::TaskKind::parse_loose)
                                        .or(ctx.snap.task_kind)
                                });

                        dctx.is_cross_project = is_cross_project;
                        dctx.target_proj_id = target_proj_id;
                        dctx.target_cwd = target_cwd;
                        dctx.to_agent = to_agent;
                        dctx.dispatch_proj = dispatch_proj;
                        dctx.assignee_str = assignee_str;
                        dctx.explicit_requested_reviewer = explicit_requested_reviewer;
                        dctx.parsed_subagent_role = parsed_subagent_role;
                        dctx.parsed_task_kind = parsed_task_kind;
                        Ok(Some(ha_operators::fsm::AgentTaskDispatchBranch::Next))
                    }
                    ha_operators::fsm::AgentTaskDispatchNode::CheckDedupeAndCircuitBreaker => {
                        if dctx
                            .caller_dispatch
                            .checks_review_rejection_circuit_breaker
                            && matches!(
                                dctx.parsed_subagent_role,
                                Some(
                                    ha_types::SubagentRole::Planner
                                        | ha_types::SubagentRole::Worker
                                )
                            )
                        {
                            let rejected_rounds = ctx
                                .snap
                                .review_receipts
                                .iter()
                                .filter(|r| r.verdict != "ok")
                                .count();
                            if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS {
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                                    &format!(
                                        "审查打回次数熔断（已达 {} 轮上限）：禁止继续自动重规划或重写自旋。请立即调用 turn.end(outcome=\"failed\", summary=\"...\") 或 ask.agent(question=\"...\") 将分歧与最小可行方案交回上一级 Leader（Explicit / CEO）裁决。",
                                        ha_types::MAX_REVIEW_REJECT_ROUNDS
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                        }

                        let norm_new_title = dctx.title.trim().to_lowercase();
                        if !norm_new_title.is_empty() {
                            let dup_child =
                                ctx.rt.read_state().tasks.values().find_map(|t| {
                                    (!t.archived
                                        && t.parent_task_id.as_deref() == Some(ctx.task_id)
                                        && t.subagent_role == dctx.parsed_subagent_role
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
                                dctx.output = Some(json!({
                                    "taskId": dup_id,
                                    "status": dup_status,
                                    "reused": true,
                                    "note": "已存在同名活跃子任务，直接复用以避免重复派发克隆。",
                                }));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::ReusedDuplicate,
                                ));
                            }
                        }

                        if dctx.parsed_subagent_role == Some(ha_types::SubagentRole::Reviewer) {
                            let (has_live_reviewer, rejected_count) = {
                                let st = ctx.rt.read_state();
                                let live_rev = st.tasks.values().any(|t| {
                                    !t.archived
                                        && t.parent_task_id.as_deref() == Some(ctx.task_id)
                                        && t.subagent_role
                                            == Some(ha_types::SubagentRole::Reviewer)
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
                                    .map(|p| {
                                        p.review_receipts
                                            .iter()
                                            .filter(|r| r.verdict != "ok")
                                            .count()
                                    })
                                    .unwrap_or(0);
                                (live_rev, rej_cnt)
                            };
                            if has_live_reviewer {
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::LiveChildrenBlockClose,
                                    "审查去重熔断：当前任务下已存在正在执行的 Reviewer，禁止并发重复派发第二个 Reviewer。请先调用 turn.end 进入休眠等待当前审查回执返回。",
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                            if rejected_count >= ha_types::MAX_REVIEW_REJECT_ROUNDS {
                                dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                                    &format!(
                                        "审查 2 轮熔断：当前任务已累计打回 {rejected_count} 轮（上限 {} 轮），严禁继续原地重派 Reviewer。请立刻调用 turn.end(outcome=\"failed\", summary=\"...\") 或 ask.agent(question=\"...\") 整理核心分歧交回上一级裁决。",
                                        ha_types::MAX_REVIEW_REJECT_ROUNDS
                                    ),
                                ));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                        }

                        if matches!(
                            dctx.parsed_subagent_role,
                            Some(
                                ha_types::SubagentRole::Planner
                                    | ha_types::SubagentRole::Reviewer
                            )
                        ) && !dctx
                            .effective_directive
                            .contains("[原始需求锚点 · Origin Anchor")
                        {
                            if let Some(anchor) =
                                ctx.rt.resolve_origin_anchor_for_task(ctx.task_id)
                            {
                                let gate_note = if dctx.parsed_subagent_role
                                    == Some(ha_types::SubagentRole::Planner)
                                {
                                    "【Planner 原始需求对齐硬门禁】规划前必须逐条核对本子任务是否与上方「原始需求锚点」一致；禁止引入原始需求未要求的膨胀范围。"
                                } else {
                                    "【Reviewer 原始需求对齐硬门禁】审查时必须以「原始需求锚点」为唯一验收基准：一方面拦截补丁式绕过，另一方面禁止借审查扩大原始需求范围。"
                                };
                                dctx.effective_directive = format!(
                                    "{anchor}\n{gate_note}\n\n---\n{}",
                                    dctx.effective_directive
                                );
                            }
                        }
                        if dctx.parsed_subagent_role == Some(ha_types::SubagentRole::Worker) {
                            let (planner_contract, _) =
                                ctx.rt.planner_dispatch_evidence(ctx.task_id);
                            if let Some((pid_task, ptitle, psummary)) = planner_contract {
                                if !dctx
                                    .effective_directive
                                    .contains("[Planner 调查报告与执行合同]")
                                {
                                    dctx.effective_directive = format!(
                                        "[Planner 调查报告与执行合同 · {pid_task} ({ptitle})]\n{psummary}\n\n---\n{}",
                                        dctx.effective_directive
                                    );
                                }
                            }
                        }

                        Ok(Some(ha_operators::fsm::AgentTaskDispatchBranch::Next))
                    }
                    ha_operators::fsm::AgentTaskDispatchNode::ResolveBugAndTicketBinding => {
                        let raw_bug_ids = ctx.args.str_vec("bugIds");
                        let explicit_caller_has_bugs =
                            raw_bug_ids.iter().any(|b| !b.trim().is_empty());
                        let explicit_ticket_arg =
                            ctx.args.alias_trimmed(&["ticketId", "ticket_id"]);
                        let referenced_ticket = explicit_ticket_arg
                            .or(ctx.snap.ticket_id.as_deref())
                            .and_then(|tid_ref| {
                                ctx.rt
                                    .list_structured_tickets(Some(&dctx.dispatch_proj))
                                    .into_iter()
                                    .find(|t| t.ticket_id == tid_ref)
                            });
                        let is_top_level_business_dispatch = dctx
                            .caller_dispatch
                            .strips_subagent_fields_on_local
                            && !dctx.explicit_requested_reviewer;
                        let canon_target =
                            ha_types::canonical_project_id(&dctx.dispatch_proj);
                        let inherited_open_bug_ids: Vec<String> = if let Some(ref t) = referenced_ticket {
                            if !is_top_level_business_dispatch || explicit_ticket_arg.is_some() {
                                t.bug_ids.clone()
                            } else {
                                Vec::new()
                            }
                        } else if !is_top_level_business_dispatch {
                            ctx.rt.resolve_bug_ids_for_task(ctx.task_id)
                        } else {
                            Vec::new()
                        }
                        .into_iter()
                        .filter(|bid| {
                            ctx.rt.get_bug(bid).is_some_and(|b| {
                                !b.status.is_closed_like()
                                    && (ha_types::is_global_project(&canon_target)
                                        || ha_types::is_global_project(&b.project_id)
                                        || ha_types::canonical_project_id(&b.project_id)
                                            == canon_target)
                            })
                        })
                        .collect();
                        if is_top_level_business_dispatch && dctx.parsed_task_kind.is_none() {
                            dctx.rejection = Some(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::InvalidInput,
                                "[ERP 派发门禁拒绝] 缺少必填分类字段 `taskKind`（简单问答/快速/只读填 simple / fast / search / discussion；工程开发或排障填 bug / debug / feature / dev / work 并关联有效未关闭 bugIds）。",
                            ));
                            return Ok(Some(
                                ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                            ));
                        }
                        let raw_tk_norm = ctx
                            .args
                            .trimmed("taskKind")
                            .map(str::to_ascii_lowercase);
                        let explicit_expected_bug_kind = match raw_tk_norm.as_deref() {
                            Some("bug" | "debug") => Some(ha_types::BugKind::Bug),
                            Some("feature") => Some(ha_types::BugKind::Feature),
                            _ => dctx
                                .parsed_task_kind
                                .map(ha_operators::fsm::lookup_task_kind_dispatch)
                                .and_then(|r| r.expected_bug_kind),
                        };
                        let kind_label = raw_tk_norm
                            .as_deref()
                            .or_else(|| {
                                dctx.parsed_task_kind
                                    .map(|k| ha_operators::fsm::lookup_task_kind_dispatch(k).kind_label)
                            })
                            .unwrap_or("unknown");
                        let require_bug_for_task = if is_top_level_business_dispatch {
                            dctx.parsed_task_kind
                                .map(|k| ha_operators::fsm::lookup_task_kind_dispatch(k).require_bug_ids)
                                .unwrap_or(false)
                        } else {
                            false
                        };
                        let effective_raw_bug_ids = if explicit_caller_has_bugs {
                            raw_bug_ids
                        } else {
                            inherited_open_bug_ids
                        };
                        if explicit_ticket_arg.is_some() {
                            if let Some(ref t) = referenced_ticket {
                                if let Err(msg) = ha_operators::fsm::validate_task_ticket_kind_coupling(
                                    ha_types::TaskCategory::Standard,
                                    dctx.parsed_task_kind,
                                    Some(t.kind.as_str()),
                                    !effective_raw_bug_ids.is_empty(),
                                ) {
                                    dctx.rejection = Some(msg);
                                    return Ok(Some(
                                        ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                    ));
                                }
                            }
                        }
                        let bug_ids = if explicit_caller_has_bugs || require_bug_for_task {
                            match ctx.rt.validate_dispatch_bug_ids(
                                &dctx.dispatch_proj,
                                explicit_expected_bug_kind,
                                &effective_raw_bug_ids,
                                require_bug_for_task,
                                kind_label,
                            ) {
                                Ok(ids) => ids,
                                Err(msg) => {
                                    dctx.rejection = Some(msg);
                                    return Ok(Some(
                                        ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                    ));
                                }
                            }
                        } else {
                            effective_raw_bug_ids
                        };

                        if !bug_ids.is_empty() {
                            let bug_ctx = ctx.rt.format_bugs_context_for_ticket(&bug_ids);
                            if !bug_ctx.is_empty() {
                                dctx.effective_directive =
                                    format!("{}{bug_ctx}", dctx.effective_directive);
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
                        let bug_candidate = if explicit_candidate.is_none() {
                            bug_ids.iter().find_map(|bid| {
                                ctx.rt.find_active_ticket_for_bug(&dctx.dispatch_proj, bid)
                            })
                        } else {
                            None
                        };
                        let is_new_sub_leader =
                            dctx.caller_is_control_plane && dctx.parsed_subagent_role.is_none();
                        let parent_candidate = if !dctx.is_cross_project
                            && explicit_candidate.is_none()
                            && bug_candidate.is_none()
                        {
                            ctx.snap.ticket_id.as_deref().and_then(|ptid| {
                                all_tickets
                                    .iter()
                                    .find(|t| t.ticket_id == ptid && is_ticket_active(t))
                                    .filter(|t| {
                                        !(is_new_sub_leader
                                            && (explicit_caller_has_bugs
                                                || !ha_operators::fsm::ticket_kind_requires_review(
                                                    &t.kind,
                                                )))
                                    })
                                    .cloned()
                            })
                        } else {
                            None
                        };

                        let (binding_source, candidate_ticket) =
                            if let Some(t) = explicit_candidate {
                                let src =
                                    if ha_operators::fsm::ticket_kind_requires_review(&t.kind) {
                                        ha_operators::fsm::TicketBindingSource::ExplicitEngineering
                                    } else {
                                        ha_operators::fsm::TicketBindingSource::ExplicitLightweight
                                    };
                                (src, Some(t))
                            } else if let Some(t) = bug_candidate {
                                let src =
                                    if ha_operators::fsm::ticket_kind_requires_review(&t.kind) {
                                        ha_operators::fsm::TicketBindingSource::BugActiveEngineering
                                    } else {
                                        ha_operators::fsm::TicketBindingSource::BugActiveLightweight
                                    };
                                (src, Some(t))
                            } else if let Some(t) = parent_candidate {
                                let src =
                                    if ha_operators::fsm::ticket_kind_requires_review(&t.kind) {
                                        ha_operators::fsm::TicketBindingSource::ParentEngineering
                                    } else {
                                        ha_operators::fsm::TicketBindingSource::ParentLightweight
                                    };
                                (src, Some(t))
                            } else if !bug_ids.is_empty() {
                                (
                                    ha_operators::fsm::TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
                                    None,
                                )
                            } else {
                                (ha_operators::fsm::TicketBindingSource::None, None)
                            };

                        let action = ha_operators::fsm::resolve_ticket_binding_policy(
                            ha_types::TaskCategory::Standard,
                            dctx.parsed_task_kind,
                            binding_source,
                        );
                        if action == ha_operators::fsm::TicketBindingAction::RejectFailClosed {
                            dctx.rejection = Some(ha_operators::fsm::ticket_binding_reject_reason(
                                dctx.parsed_task_kind,
                                candidate_ticket.as_ref().map(|t| t.kind.as_str()),
                            ));
                            return Ok(Some(
                                ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                            ));
                        }
                        dctx.bug_ids = bug_ids;
                        dctx.binding_action = Some(action);
                        dctx.candidate_ticket = candidate_ticket;
                        Ok(Some(ha_operators::fsm::AgentTaskDispatchBranch::Next))
                    }
                    ha_operators::fsm::AgentTaskDispatchNode::PlanDeliveryOrCreate => {
                        let delivery_mode = ctx
                            .args
                            .alias_trimmed(&["deliveryMode", "delivery_mode"])
                            .map(str::to_ascii_lowercase)
                            .unwrap_or_else(|| "parallel".into());
                        let steer_target_tid =
                            ctx.args.alias_trimmed(&["targetTaskId", "target_task_id"]);
                        let after_task_id =
                            ctx.args.alias_trimmed(&["afterTaskId", "after_task_id"]);
                        if delivery_mode == "steer" {
                            let resolved_target =
                                steer_target_tid.map(String::from).or_else(|| {
                                    dctx.to_agent.as_deref().and_then(|ak| {
                                        ctx.rt
                                            .list_tasks_for_agent(Some(ak))
                                            .into_iter()
                                            .find(|t| {
                                                matches!(
                                                    t.snapshot.status,
                                                    ha_types::TaskStatus::Running
                                                        | ha_types::TaskStatus::Waiting
                                                )
                                            })
                                            .map(|t| t.snapshot.task_id)
                                    })
                                });
                            if let Some(target_tid) = resolved_target {
                                dctx.steer_plan =
                                    Some((target_tid, dctx.effective_directive.clone()));
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::SteerPlanned,
                                ));
                            }
                        }
                        if delivery_mode == "queue" {
                            let queue_after = after_task_id.map(String::from).or_else(|| {
                                dctx.to_agent.as_deref().and_then(|ak| {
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
                                if !dctx.depends_on.iter().any(|d| d == &prev_tid) {
                                    dctx.depends_on.push(prev_tid);
                                }
                            }
                        }

                        let (minted_ticket_id, newly_minted) =
                            match dctx.binding_action.expect("binding_action resolved") {
                                ha_operators::fsm::TicketBindingAction::BindExisting => {
                                    (dctx.candidate_ticket.take().map(|t| t.ticket_id), false)
                                }
                                ha_operators::fsm::TicketBindingAction::MintEngineeringTicket => {
                                    let primary_bug_kind = dctx
                                        .bug_ids
                                        .first()
                                        .and_then(|bid| ctx.rt.get_bug(bid))
                                        .map(|b| b.kind);
                                    let eng_kind =
                                        ha_operators::fsm::resolve_engineering_ticket_kind_for_dispatch(
                                            dctx.parsed_task_kind,
                                            primary_bug_kind,
                                        );
                                    let minted = ctx
                                        .rt
                                        .mint_engineering_ticket_with_bugs(
                                            &dctx.dispatch_proj,
                                            eng_kind,
                                            &dctx.title,
                                            &dctx.effective_directive,
                                            &dctx.creator_key,
                                            Some(ctx.task_id),
                                            &dctx.assignee_str,
                                            None,
                                            &dctx.bug_ids,
                                        )
                                        .ok()
                                        .map(|t| t.ticket_id);
                                    let is_new = minted.is_some();
                                    (minted, is_new)
                                }
                                ha_operators::fsm::TicketBindingAction::MintSubticket => {
                                    let minted = ctx
                                        .rt
                                        .mint_dispatch_ticket_with_bugs(
                                            &dctx.dispatch_proj,
                                            ctx.snap.ticket_id.as_deref(),
                                            &dctx.title,
                                            &dctx.effective_directive,
                                            &dctx.creator_key,
                                            Some(ctx.task_id),
                                            &dctx.assignee_str,
                                            None,
                                            &dctx.bug_ids,
                                        )
                                        .ok()
                                        .map(|t| t.ticket_id);
                                    let is_new = minted.is_some();
                                    (minted, is_new)
                                }
                                ha_operators::fsm::TicketBindingAction::MintRootTicket => {
                                    let minted = ctx
                                        .rt
                                        .mint_dispatch_ticket_with_bugs(
                                            &dctx.dispatch_proj,
                                            None,
                                            &dctx.title,
                                            &dctx.effective_directive,
                                            &dctx.creator_key,
                                            Some(ctx.task_id),
                                            &dctx.assignee_str,
                                            None,
                                            &dctx.bug_ids,
                                        )
                                        .ok()
                                        .map(|t| t.ticket_id);
                                    let is_new = minted.is_some();
                                    (minted, is_new)
                                }
                                ha_operators::fsm::TicketBindingAction::RejectFailClosed => {
                                    unreachable!("handled in ResolveBugAndTicketBinding")
                                }
                            };

                        let role_has_configured_provider = dctx
                            .parsed_subagent_role
                            .and_then(ha_operators::fsm::lookup_subagent_role_dispatch)
                            .is_some_and(|row| {
                                ctx.rt.subagent_role_has_provider(row.provider_role_key)
                            });
                        let effective_provider_id = if role_has_configured_provider {
                            None
                        } else {
                            ctx.args.trimmed("providerId").map(String::from)
                        };
                        let explicit_parent_tid = ctx
                            .args
                            .alias_trimmed(&["parentTaskId", "parent_task_id"])
                            .map(ToString::to_string)
                            .unwrap_or_else(|| ctx.task_id.to_string());
                        let deferred = ctx.args.bool_or("deferred", false);
                        let c = match ctx.rt.create_task(
                            TaskCreateInput {
                                title: dctx.title.clone(),
                                directive: dctx.effective_directive.clone(),
                                project_id: dctx.target_proj_id.clone(),
                                parent_task_id: Some(explicit_parent_tid),
                                ticket_id: minted_ticket_id.clone(),
                                creator_id: Some(dctx.creator_key.clone()),
                                initial_owner: dctx.to_agent.clone(),
                                agent_key: dctx.to_agent.clone(),
                                workspace_cwd: dctx.target_cwd.clone(),
                                subagent_role: dctx.parsed_subagent_role,
                                task_kind: dctx.parsed_task_kind,
                                provider_id: effective_provider_id,
                                depends_on: std::mem::take(&mut dctx.depends_on),
                                write_scope: std::mem::take(&mut dctx.write_scope),
                                ..Default::default()
                            },
                            !deferred,
                            CreateTrustLevel::Internal,
                        ) {
                            Ok(created) => created,
                            Err(e) => {
                                if newly_minted {
                                    if let Some(ref tid_str) = minted_ticket_id {
                                        let _ = ctx.rt.close_sub_ticket(
                                            tid_str,
                                            ctx.holder,
                                            true,
                                            &format!("派发子任务创建失败，自动回滚新铸工单：{e}"),
                                        );
                                    }
                                }
                                dctx.rejection = Some(e.to_string());
                                return Ok(Some(
                                    ha_operators::fsm::AgentTaskDispatchBranch::Rejected,
                                ));
                            }
                        };

                        if deferred {
                            if let Some(ref target_ak) = c.snapshot.agent_key {
                                let _ = ctx.rt.enqueue_inbox_item(
                                    crate::inbox::InboxEnqueueInput {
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
                                    },
                                );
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
                            "swarm.spawn",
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
                        let swarm_role_label = match c.snapshot.subagent_role {
                            Some(ha_types::SubagentRole::Worker) => "worker",
                            Some(ha_types::SubagentRole::Planner) => "planner",
                            Some(ha_types::SubagentRole::Reviewer) => "reviewer",
                            Some(ha_types::SubagentRole::Auditor) => "auditor",
                            None => "lead",
                        };
                        let mut out_val = json!(c);
                        if let Some(obj) = out_val.as_object_mut() {
                            obj.insert("swarmRole".into(), Value::String(swarm_role_label.into()));
                            if dctx.write_scope_stripped_for_readonly {
                                obj.insert(
                                    "writeScopeStrippedForReadonlyRole".into(),
                                    Value::Bool(true),
                                );
                            }
                            if let Some(hint) = ha_operators::fsm::dispatch_next_action_hint(
                                ha_types::ConsoleAgentRole::from_agent_key(ctx.holder),
                            ) {
                                obj.insert(
                                    "nextActionHint".into(),
                                    Value::String(hint.into()),
                                );
                            }
                        }
                        dctx.output = Some(out_val);
                        Ok(Some(ha_operators::fsm::AgentTaskDispatchBranch::Next))
                    }
                    ha_operators::fsm::AgentTaskDispatchNode::FinalizeAgentDispatch => Ok(None),
                }
            },
        )?;

        if let Some(err) = dctx.rejection {
            return Err(err);
        }
        if let Some((target_tid, dir)) = dctx.steer_plan {
            let steered = ctx
                .rt
                .steer_task(&target_tid, &dir, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            return ok_json(json!({
                "steered": true,
                "deliveryMode": "steer",
                "taskId": target_tid,
                "task": steered,
            }));
        }
        ok_json(dctx.output.unwrap_or_else(|| json!({ "ok": true })))
    })
}
