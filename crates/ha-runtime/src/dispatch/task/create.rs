use crate::CreateTrustLevel;
use super::*;

impl KernelRuntime {
    pub(super) async fn handle_task_create_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        _turn_file_changes: &[FileChangeRecord],
    ) -> Option<ha_types::ToolResult> {
        let ok = |out: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: out,
            semantic: None,
        };
        let err = |msg: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg,
            semantic: None,
        };
        match call.name.as_str() {
            "task.create" => {
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("子任务")
                    .to_string();
                let directive = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_target = call
                    .arguments
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| holder.to_string());
                let raw_role = ha_types::ConsoleAgentRole::from_agent_key(&raw_target);
                let caller_proj = ha_types::project_id_from_agent_key(holder);
                let target_pid_str = ha_types::project_id_from_agent_key(&raw_target);
                let is_cross_project = !target_pid_str.is_empty() && target_pid_str != caller_proj;
                if is_cross_project {
                    if !self.project_exists(target_pid_str) {
                        return Some(err(format!(
                            "目标项目不存在：{target_pid_str}，拒绝跨项目派发（请先通过 scope.status 核对已注册项目）"
                        )));
                    }
                    if raw_role == ha_types::ConsoleAgentRole::Implicit {
                        let explicit_key = ha_types::agent_key_for_project(
                            target_pid_str,
                            ha_types::ConsoleAgentRole::Explicit,
                        );
                        return Some(err(format!(
                            "跨项目封装红线：外部禁止直接访问或派发其他项目的隐式 Agent（{raw_target}）。请挂单到目标项目的显式 Agent（{explicit_key}）或使用 ticket.create，由对方显式 Agent 自行内部派发。"
                        )));
                    }
                }
                let target_proj_id =
                    if !target_pid_str.is_empty() && !ha_types::is_global_project(target_pid_str) {
                        Some(target_pid_str.to_string())
                    } else {
                        snap.project_id.clone()
                    };
                let target_cwd = if is_cross_project {
                    self.find_project_cwd(target_pid_str)
                } else {
                    target_proj_id
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid))
                        .or_else(|| snap.workspace_cwd.clone())
                };
                let (creator_key, to_agent) = if is_cross_project {
                    // Cross-project dispatch always lands on the target project's Explicit agent
                    // while preserving the true caller (`holder`) as `creator_id` for return handoff.
                    let target_explicit = ha_types::agent_key_for_project(
                        target_pid_str,
                        ha_types::ConsoleAgentRole::Explicit,
                    );
                    let caller_label = ha_types::display_name_for_agent_key(holder);
                    self.append_chat(
                        "user",
                        &format!("[来自 {caller_label} 跨项目挂单] {directive}"),
                        Some(&target_explicit),
                        None,
                        &[],
                    );
                    (holder.to_string(), Some(target_explicit))
                } else {
                    let eff_agent = if matches!(
                        raw_role,
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    ) {
                        ha_types::sibling_agent_key(
                            &raw_target,
                            ha_types::ConsoleAgentRole::Implicit,
                        )
                    } else {
                        raw_target
                    };
                    (holder.to_string(), Some(eff_agent))
                };
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                if snap.subagent_role.is_some() {
                    return Some(err(
                        "叶子执行者边界红线：worker / planner / reviewer 属于叶子执行角色，不走三段式编排，严禁再调用 task.create 派生 sub-worker。请直接完成当前受托任务并通过 turn.end 交回隐式编排 Agent。".to_string(),
                    ));
                }
                if is_cross_project
                    && caller_role == ha_types::ConsoleAgentRole::Implicit
                    && !ha_types::is_global_project(caller_proj)
                {
                    return Some(err(
                        "跨项目元任务递归拦截：禁止在业务执行线（implicit / subagent）内跨项目递归派发子任务。如遇其他项目或框架问题，请先用 bug.create 记录（非 P0/P1 不阻断主线）；确属 P0/P1 阻断时请直接上报 Explicit / CEO 裁决，严禁把旁支问题挂入当前业务任务树。".to_string(),
                    ));
                }
                // Minimal-necessity cycle guard only (depth >= 8 prevents runaway recursion
                // without ever blocking normal 3-5 layer CEO -> Explicit -> Implicit -> Subagent trees).
                let ancestor_depth = self.task_ancestor_depth(snap);
                const SAFETY_MAX_RECURSION_DEPTH: usize = 8;
                if ancestor_depth >= SAFETY_MAX_RECURSION_DEPTH {
                    return Some(err(format!(
                        "递归深度安全熔断（当前深度 {ancestor_depth} 已达上限 {SAFETY_MAX_RECURSION_DEPTH}）：禁止继续无限向下递归拆分子任务。"
                    )));
                }
                let raw_subagent_role = call
                    .arguments
                    .get("subagentRole")
                    .or_else(|| call.arguments.get("subagent_role"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut depends_on: Vec<String> = call
                    .arguments
                    .get("dependsOn")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut write_scope: Vec<String> = call
                    .arguments
                    .get("writeScope")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                // Soft Role Normalization: strip subagent-only fields when Explicit/CEO dispatches
                // locally to `:implicit` instead of hard-failing the tool call.
                let is_explicit_local_dispatch = matches!(
                    caller_role,
                    ha_types::ConsoleAgentRole::Explicit
                        | ha_types::ConsoleAgentRole::Ceo
                        | ha_types::ConsoleAgentRole::Patrol
                ) && !is_cross_project;
                let explicit_requested_reviewer = matches!(
                    caller_role,
                    ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                ) && !is_cross_project
                    && raw_subagent_role
                        .map(|s| s.eq_ignore_ascii_case("reviewer"))
                        .unwrap_or(false);
                if is_explicit_local_dispatch {
                    depends_on.clear();
                    write_scope.clear();
                }
                let mut parsed_subagent_role: Option<ha_types::SubagentRole> =
                    if explicit_requested_reviewer {
                        Some(ha_types::SubagentRole::Reviewer)
                    } else if is_explicit_local_dispatch {
                        None
                    } else {
                        raw_subagent_role.and_then(|s| {
                            serde_json::from_value(serde_json::Value::String(s.to_lowercase())).ok()
                        })
                    };
                let to_agent = if explicit_requested_reviewer {
                    let rev_proj = target_proj_id
                        .as_deref()
                        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                    Some(format!("{rev_proj}:reviewer"))
                } else {
                    to_agent
                };
                // Default omitted `subagentRole` for Implicit local subtasks to `Worker` so
                // dispatch never deadlocks on a missing enum field.
                if caller_role == ha_types::ConsoleAgentRole::Implicit
                    && !is_cross_project
                    && parsed_subagent_role.is_none()
                {
                    parsed_subagent_role = Some(ha_types::SubagentRole::Worker);
                }
                // Mint a hierarchical Ticket / Sub-Ticket for every dispatch so the full chain
                // (`tkt-0001` -> `tkt-0001.1` -> `tkt-0001.1.1`) is deterministically coded and
                // every returned summary flows strictly back to its issuer.
                let dispatch_proj = target_proj_id
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                let assignee_str = to_agent
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                let mut effective_directive = directive;
                let raw_gate_tier = call
                    .arguments
                    .get("gateTier")
                    .or_else(|| call.arguments.get("taskTier"))
                    .or_else(|| call.arguments.get("complexity"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let splitter_marked_fast = matches!(
                    raw_gate_tier.as_deref(),
                    Some("fast") | Some("simple") | Some("small") | Some("minor") | Some("light")
                );
                let parsed_task_kind = if splitter_marked_fast {
                    Some(ha_types::TaskKind::Fast)
                } else if matches!(
                    parsed_subagent_role,
                    Some(
                        ha_types::SubagentRole::Reviewer
                            | ha_types::SubagentRole::Planner
                            | ha_types::SubagentRole::Auditor
                    )
                ) {
                    Some(ha_types::TaskKind::Search)
                } else {
                    call.arguments
                        .get("taskKind")
                        .and_then(|v| v.as_str())
                        .and_then(ha_types::TaskKind::parse_loose)
                        .or(snap.task_kind)
                };
                // Reviewer rejection loop circuit breaker: stop spinning after MAX_REVIEW_REJECT_ROUNDS.
                if caller_role == ha_types::ConsoleAgentRole::Implicit
                    && matches!(
                        parsed_subagent_role,
                        Some(ha_types::SubagentRole::Planner)
                            | Some(ha_types::SubagentRole::Worker)
                    )
                {
                    let rejected_rounds = snap
                        .review_receipts
                        .iter()
                        .filter(|r| r.verdict == "rejected")
                        .count();
                    if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS {
                        return Some(err(format!(
                            "审查打回次数熔断（已达 {} 轮上限）：禁止继续自动重规划或重写自旋。请立即停止并按分级上行链交由上一级处理（Implicit 满 2 轮 -> Explicit -> CEO；CEO 满 2 轮仍不行 -> 交人类裁决 ask.user），严禁把旁支问题塞进主线反复重跑全流程。",
                            ha_types::MAX_REVIEW_REJECT_ROUNDS
                        )));
                    }
                }
                let deferred = call
                    .arguments
                    .get("deferred")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Idempotent duplicate-child guard: if an active (Created/Queued/Running) child
                // with the exact same normalized title and subagent role already exists under this
                // parent, return it instead of spawning a duplicate clone.
                let norm_new_title = title.trim().to_lowercase();
                if !norm_new_title.is_empty() {
                    let dup_child = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.values().find_map(|t| {
                            if !t.archived
                                && t.parent_task_id.as_deref() == Some(task_id)
                                && t.subagent_role == parsed_subagent_role
                                && t.stage != Some(TaskStage::Closed)
                                && matches!(
                                    t.status,
                                    ha_types::TaskStatus::Created
                                        | ha_types::TaskStatus::Queued
                                        | ha_types::TaskStatus::Running
                                )
                                && t.title.trim().to_lowercase() == norm_new_title
                            {
                                Some((t.task_id.clone(), t.status, t.agent_key.clone()))
                            } else {
                                None
                            }
                        })
                    };
                    if let Some((dup_id, dup_status, dup_agent_key)) = dup_child {
                        if deferred && dup_status == ha_types::TaskStatus::Created {
                            let Some(target) = dup_agent_key.as_deref() else {
                                return Some(err(format!(
                                    "既有任务 {dup_id} 缺少已提交的 agent_key：未复用成功，也未创建副本。请先检查该任务，再决定显式恢复或关闭。"
                                )));
                            };
                            let dedupe = format!("task:{dup_id}");
                            let persisted = self.list_inbox_items(
                                Some(target),
                                Some(ha_types::InboxCategory::Task),
                                false,
                            );
                            if !persisted.iter().any(|it| {
                                it.ref_task_id.as_deref() == Some(dup_id.as_str())
                                    && it.dedupe_key.as_deref() == Some(dedupe.as_str())
                            }) {
                                return Some(err(format!(
                                    "既有任务 {dup_id} 没有活动的 Task Inbox 项（目标 {target}，ref_task_id={dup_id}，dedupe_key={dedupe}）：未复用成功，也未创建副本。请先检查该任务，再决定显式恢复或关闭。"
                                )));
                            }
                        }
                        let mut receipt = json!({
                            "taskId": dup_id,
                            "status": dup_status,
                            "reused": true,
                            "note": "已存在同名活跃子任务，直接复用以避免重复派发克隆。",
                        });
                        if deferred {
                            receipt["agentKey"] = json!(dup_agent_key);
                        }
                        return Some(ok(receipt.to_string()));
                    }
                }
                // Minimal-Necessity Reviewer Anti-Spin Guard:
                // Remove arbitrary total/role subagent count caps; only prevent concurrent duplicate
                // reviewers on the same parent and cap review rejections at 2 rounds.
                if matches!(parsed_subagent_role, Some(ha_types::SubagentRole::Reviewer)) {
                    let (has_live_reviewer, rejected_count) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        let live_rev = st.tasks.values().any(|t| {
                            !t.archived
                                && t.parent_task_id.as_deref() == Some(task_id)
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
                            .get(task_id)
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
                        return Some(err(
                            "审查去重熔断：当前任务下已存在正在执行的 Reviewer，禁止并发重复派发第二个 Reviewer。请等待当前审查结束。".to_string(),
                        ));
                    }
                    if rejected_count >= 2 {
                        return Some(err(format!(
                            "审查 2 轮熔断：当前任务已累计打回 {rejected_count} 轮（上限 2 轮），严禁继续原地重派 Reviewer。请立刻整理核心分歧与最小可行方案交回上一级（显式 Agent / CEO）裁决。"
                        )));
                    }
                }
                // Inject immutable Origin Anchor into Planner and Reviewer directives so both
                // planning and review strictly align with the original user request / root Ticket.
                if matches!(
                    parsed_subagent_role,
                    Some(ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
                ) && !effective_directive.contains("[原始需求锚点 · Origin Anchor")
                {
                    if let Some(anchor) = self.resolve_origin_anchor_for_task(task_id) {
                        let gate_note = if parsed_subagent_role
                            == Some(ha_types::SubagentRole::Planner)
                        {
                            "【Planner 原始需求对齐硬门禁】规划前必须逐条核对本子任务是否与上方「原始需求锚点」一致；若派发指令包含原始需求未要求的额外框架/看门狗/回退演练/删除算子等膨胀范围，必须主动裁剪回最小必要边界并在计划中标注 scopeDrift。"
                        } else {
                            "【Reviewer 原始需求对齐硬门禁】审查时必须以「原始需求锚点」为唯一验收基准：一方面拦截补丁式绕过，另一方面禁止借审查扩大原始需求范围、禁止为测试残留要求新建子项目或额外演练框架。"
                        };
                        effective_directive =
                            format!("{anchor}\n{gate_note}\n\n---\n{effective_directive}");
                    }
                }
                // Planner -> Worker Context Injection (Soft Guidance, No Hard Deadlock):
                // If a completed Planner contract exists, inject it into the Worker directive as
                // structured context, but NEVER hard-block Worker creation if skipped by a fast/corner case.
                if parsed_subagent_role == Some(ha_types::SubagentRole::Worker) {
                    let (planner_contract, _planner_provider_exhausted) =
                        self.planner_dispatch_evidence(task_id);
                    if let Some((pid_task, ptitle, psummary)) = planner_contract {
                        if !effective_directive.contains("[Planner 调查报告与执行合同]") {
                            effective_directive = format!(
                                "[Planner 调查报告与执行合同 · {pid_task} ({ptitle})]\n{psummary}\n\n---\n{effective_directive}"
                            );
                        }
                    }
                }
                // Framework-Forced Provider Binding: when a subagent role has a configured provider
                // in `subagent_defaults`, ignore ad-hoc model-supplied `providerId` so routing is
                // 100% governed by framework config.
                let role_has_configured_provider = parsed_subagent_role
                    .map(|r| {
                        let rk = match r {
                            ha_types::SubagentRole::Planner => "planner",
                            ha_types::SubagentRole::Reviewer => "task_review",
                            ha_types::SubagentRole::Worker => "worker",
                            ha_types::SubagentRole::Auditor => "auditor",
                        };
                        self.subagent_role_has_provider(rk)
                    })
                    .unwrap_or(false);
                let effective_provider_id = if role_has_configured_provider {
                    None
                } else {
                    call.arguments
                        .get("providerId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                };
                let raw_bug_ids: Vec<String> = call
                    .arguments
                    .get("bugIds")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let explicit_ticket_arg_early = call
                    .arguments
                    .get("ticketId")
                    .or_else(|| call.arguments.get("ticket_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let referenced_ticket = explicit_ticket_arg_early
                    .or(snap.ticket_id.as_deref())
                    .and_then(|tid_ref| {
                        self.list_structured_tickets(Some(dispatch_proj))
                            .into_iter()
                            .find(|t| t.ticket_id == tid_ref)
                    });
                let inherited_ticket_bug_ids: Vec<String> = referenced_ticket
                    .as_ref()
                    .map(|t| t.bug_ids.clone())
                    .unwrap_or_default();
                // Migration grandfathering: existing open pre-migration legacy tickets (`kind="task"`,
                // empty `bugIds`) already in the system are allowed to be dispatched/continued via
                // explicit `ticketId` without blocking in-flight work; brand-new dispatches MUST
                // strictly classify and attach valid `bugIds`.
                let is_legacy_grandfathered_ticket = referenced_ticket
                    .as_ref()
                    .map(|t| {
                        !matches!(t.status, ha_types::TicketStatus::Resolved | ha_types::TicketStatus::Rejected)
                            && t.kind.eq_ignore_ascii_case("task")
                            && t.bug_ids.is_empty()
                    })
                    .unwrap_or(false);
                let is_top_level_business_dispatch = matches!(
                    caller_role,
                    ha_types::ConsoleAgentRole::Explicit
                        | ha_types::ConsoleAgentRole::Ceo
                        | ha_types::ConsoleAgentRole::Patrol
                ) && !explicit_requested_reviewer;
                if is_top_level_business_dispatch && parsed_task_kind.is_none() {
                    return Some(err(
                        "[ERP 派发门禁拒绝] 缺少必填分类字段 `taskKind`。\n可选下一步：\n1. 简单问答 / 快速小改 / 只读调研：传 `taskKind=\"simple\" | \"fast\" | \"search\"`（免挂 `bugIds` 与系统性 Review）；\n2. 排障 / 开发 / 工程任务：先查重或建单（`bug.search` -> `bug.create`），再传 `taskKind=\"debug\" | \"dev\" | \"work\"` 与有效 `bugIds=[\"BUG-...\" / \"FEAT-...\"]`。\n（详见内置 Skill `internal-collaboration-ticket`）".to_string(),
                    ));
                }
                let effective_raw_bug_ids = if !raw_bug_ids.is_empty() {
                    raw_bug_ids
                } else {
                    inherited_ticket_bug_ids
                };
                let (mut require_bug_for_task, expected_bug_kind_for_task, kind_label_for_task) =
                    if is_top_level_business_dispatch {
                        match parsed_task_kind {
                            Some(ha_types::TaskKind::Debug) => {
                                (true, Some(ha_types::BugKind::Bug), "debug")
                            }
                            Some(ha_types::TaskKind::Coding) => (true, None, "dev/coding"),
                            Some(ha_types::TaskKind::Work) => (true, None, "work"),
                            Some(ha_types::TaskKind::Simple) => (false, None, "simple"),
                            Some(ha_types::TaskKind::Fast) => (false, None, "fast"),
                            Some(ha_types::TaskKind::Search) => (false, None, "search"),
                            None => (false, None, "unknown"),
                        }
                    } else {
                        (false, None, "subagent")
                    };
                if is_legacy_grandfathered_ticket && effective_raw_bug_ids.is_empty() {
                    require_bug_for_task = false;
                }
                let bug_ids = match self.validate_dispatch_bug_ids(
                    dispatch_proj,
                    expected_bug_kind_for_task,
                    &effective_raw_bug_ids,
                    require_bug_for_task,
                    kind_label_for_task,
                ) {
                    Ok(v) => v,
                    Err(msg) => return Some(err(msg)),
                };
                if !bug_ids.is_empty() {
                    let bug_ctx = self.format_bugs_context_for_ticket(&bug_ids);
                    if !bug_ctx.is_empty() {
                        effective_directive = format!("{effective_directive}{bug_ctx}");
                    }
                }
                let delivery_mode = call
                    .arguments
                    .get("deliveryMode")
                    .or_else(|| call.arguments.get("delivery_mode"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_else(|| "parallel".to_string());
                let steer_target_tid = call
                    .arguments
                    .get("targetTaskId")
                    .or_else(|| call.arguments.get("target_task_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let after_task_id = call
                    .arguments
                    .get("afterTaskId")
                    .or_else(|| call.arguments.get("after_task_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if delivery_mode == "steer" {
                    let resolved_target = steer_target_tid.map(ToString::to_string).or_else(|| {
                        to_agent.as_deref().and_then(|ak| {
                            self.list_tasks_for_agent(Some(ak))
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
                        return match self
                            .steer_task(&target_tid, &effective_directive, Vec::new())
                            .await
                        {
                            Ok(steered) => Some(ok(json!({
                                "steered": true,
                                "deliveryMode": "steer",
                                "taskId": target_tid,
                                "task": steered,
                            })
                            .to_string())),
                            Err(e) => Some(err(e.to_string())),
                        };
                    }
                }
                let mut depends_on = depends_on;
                if delivery_mode == "queue" {
                    let queue_after = after_task_id.map(ToString::to_string).or_else(|| {
                        to_agent.as_deref().and_then(|ak| {
                            self.list_tasks_for_agent(Some(ak))
                                .into_iter()
                                .find(|t| {
                                    t.snapshot.task_id != task_id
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
                let explicit_ticket_arg = call
                    .arguments
                    .get("ticketId")
                    .or_else(|| call.arguments.get("ticket_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                // Single-Active-Ticket-Per-Bug Binding:
                // 1) If caller passed an active existing `ticketId`, bind directly to it (ZERO duplicate tickets).
                // 2) Else if dispatching for a single Bug that already has an unclosed persistent Ticket,
                //    bind directly to that existing persistent Ticket.
                // 3) Only mint a new dispatch ticket when no existing active ticket covers this workstream.
                let reused_existing_ticket = explicit_ticket_arg
                    .and_then(|req_tid| {
                        self.list_structured_tickets(Some(dispatch_proj))
                            .into_iter()
                            .find(|t| {
                                t.ticket_id == req_tid
                                    && matches!(
                                        t.status,
                                        ha_types::TicketStatus::Open
                                            | ha_types::TicketStatus::Triaged
                                            | ha_types::TicketStatus::InProgress
                                    )
                            })
                            .map(|t| t.ticket_id)
                    })
                    .or_else(|| {
                        if bug_ids.len() == 1 {
                            self.find_active_ticket_for_bug(dispatch_proj, &bug_ids[0])
                                .map(|t| t.ticket_id)
                        } else {
                            None
                        }
                    });
                let minted_ticket_id = match reused_existing_ticket {
                    Some(existing_tid) => Some(existing_tid),
                    None => self
                        .mint_dispatch_ticket_with_bugs(
                            dispatch_proj,
                            snap.ticket_id.as_deref(),
                            &title,
                            &effective_directive,
                            &creator_key,
                            Some(task_id),
                            assignee_str,
                            None,
                            &bug_ids,
                        )
                        .ok()
                        .map(|t| t.ticket_id),
                };
                match self.create_task(
                    TaskCreateInput {
                        title: title.clone(),
                        directive: effective_directive.clone(),
                        project_id: target_proj_id.clone(),
                        parent_task_id: Some(task_id.to_string()),
                        ticket_id: minted_ticket_id.clone(),
                        creator_id: Some(creator_key),
                        initial_owner: to_agent.clone(),
                        agent_key: to_agent.clone(),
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
                ) {
                    Ok(c) => {
                        let mut inbox_error = None;
                        if deferred {
                            if let Some(ref target_ak) = c.snapshot.agent_key {
                                if let Err(e) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                                    target_agent_key: target_ak.clone(),
                                    project_id: c.snapshot.project_id.clone(),
                                    category: ha_types::InboxCategory::Task,
                                    priority: ha_types::InboxPriority::P1,
                                    title: c.snapshot.title.clone(),
                                    summary: c.snapshot.directive.chars().take(240).collect(),
                                    source: holder.to_string(),
                                    dedupe_key: Some(format!("task:{}", c.snapshot.task_id)),
                                    ref_task_id: Some(c.snapshot.task_id.clone()),
                                    ref_ticket_id: minted_ticket_id.clone(),
                                }) {
                                    eprintln!(
                                        "[ha-runtime] deferred task inbox enqueue failed for {} ticket={:?}, not dispatched: {e}",
                                        c.snapshot.task_id, minted_ticket_id
                                    );
                                    inbox_error = Some(e.to_string());
                                }
                            }
                        }
                        if inbox_error.is_none() {
                            self.record_dispatch_event(
                                &c.snapshot.task_id,
                                Some(task_id),
                                minted_ticket_id.as_deref(),
                                holder,
                                c.snapshot.agent_key.as_deref(),
                                c.snapshot.subagent_role,
                                c.snapshot.task_kind,
                                "task.create",
                                "queued",
                                None,
                                Some(&c.snapshot.title),
                            );
                        }
                        // The reverse link is a fact only when the Ticket owner receipt carries it:
                        // a minted Ticket ID alone proves no binding, and a rejected append must stay visible.
                        let mut ticket_note = String::new();
                        if let Some(tid) = minted_ticket_id.as_deref() {
                            match self.update_structured_ticket(
                                tid,
                                holder,
                                Some(ha_types::TicketStatus::InProgress),
                                Some(c.snapshot.task_id.as_str()),
                                None,
                            ) {
                                Ok(updated) => {
                                    if inbox_error.is_some() {
                                        ticket_note = if updated.linked_task_id.as_deref()
                                            == Some(c.snapshot.task_id.as_str())
                                        {
                                            format!("，ticket {tid} 已链接")
                                        } else {
                                            format!(
                                                "，ticket {tid} 未确认反向链接（回执未绑定该子任务）"
                                            )
                                        };
                                    }
                                }
                                Err(link_err) => {
                                    eprintln!(
                                        "[ha-runtime] task.create ticket reverse-link update failed for task={} ticket={tid}: {link_err}",
                                        c.snapshot.task_id
                                    );
                                    if inbox_error.is_some() {
                                        ticket_note = format!("，ticket {tid} 未确认反向链接（{link_err}）");
                                    }
                                }
                            }
                        }
                        if let Some(e) = inbox_error {
                            return Some(err(format!(
                                "deferred task inbox enqueue failed for {}: {e}。已创建子任务 {}{}，尚未 dispatch。不要再创建副本；请先检查现有任务，再决定显式恢复或关闭。",
                                c.snapshot.task_id, c.snapshot.task_id, ticket_note
                            )));
                        }
                        let mut out_val = json!(c);
                        if matches!(
                            ha_types::ConsoleAgentRole::from_agent_key(holder),
                            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                        ) {
                            if let Some(obj) = out_val.as_object_mut() {
                                obj.insert(
                                    "nextActionHint".into(),
                                    serde_json::Value::String(
                                        "任务已异步派发，下游完成后框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以承接其他项目，无需原地 sleep 轮询等待。".into(),
                                    ),
                                );
                            }
                        }
                        Some(ok(out_val.to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            _ => None,
        }
    }
}
