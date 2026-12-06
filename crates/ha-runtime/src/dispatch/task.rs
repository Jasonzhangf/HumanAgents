use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{task_close_op, task_handoff_op, TaskCreateInput};
use ha_types::{
    CompressedCheckpoint, FileChangeRecord, TaskSnapshot, TaskStage, ToolCall,
    DEFAULT_CEO_AGENT_KEY,
};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub(super) async fn handle_task_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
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
            "task.inspect" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                match self.get_task(tid) {
                    Some(t) => Some(ok(json!(t).to_string())),
                    None => Some(err(format!("unknown task: {tid}"))),
                }
            }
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
                let target_proj_id = if !target_pid_str.is_empty() && !ha_types::is_global_project(target_pid_str) {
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
                    let eff_agent = if matches!(raw_role, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit) {
                        ha_types::sibling_agent_key(&raw_target, ha_types::ConsoleAgentRole::Implicit)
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
                // Subtask nesting depth circuit breaker (prevents unbounded .1.2.3.4.5 trees):
                let ancestor_depth = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let mut depth = 0usize;
                    let mut cur = snap.parent_task_id.as_deref();
                    let mut guard = 0usize;
                    while let Some(pid) = cur {
                        depth += 1;
                        guard += 1;
                        if guard > 16 {
                            break;
                        }
                        cur = st
                            .tasks
                            .get(pid)
                            .and_then(|t| t.parent_task_id.as_deref());
                    }
                    depth
                };
                if ancestor_depth >= ha_types::MAX_SUBTASK_DEPTH {
                    return Some(err(format!(
                        "子任务嵌套深度熔断（当前深度 {ancestor_depth} 已达上限 {}）：禁止继续向下递归拆分子任务。请遵循最小必要性直接在本层完成主线目标，或上报父级裁决。",
                        ha_types::MAX_SUBTASK_DEPTH
                    )));
                }
                let raw_subagent_role = call
                    .arguments
                    .get("subagentRole")
                    .or_else(|| call.arguments.get("subagent_role"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let depends_on: Vec<String> = call
                    .arguments
                    .get("dependsOn")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let write_scope: Vec<String> = call
                    .arguments
                    .get("writeScope")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if matches!(caller_role, ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo)
                    && !is_cross_project
                {
                    let implicit_key = ha_types::sibling_agent_key(holder, ha_types::ConsoleAgentRole::Implicit);
                    if raw_subagent_role.is_some() || !depends_on.is_empty() || !write_scope.is_empty() {
                        return Some(err(format!(
                            "角色边界红线：显式 Agent / CEO 禁止直接派发 subagent（subagentRole）或自行拆解并发子任务（dependsOn/writeScope）。请将完整目标直接派发给本项目的隐式编排 Agent（{implicit_key}），由隐式 Agent 统一负责多并发拆派与子任务编排。"
                        )));
                    }
                    // Explicit/CEO acts as a concurrent multi-request router: do NOT block
                    // dispatching additional independent tasks to `:implicit` while earlier
                    // tasks are still running (duplicate titles remain guarded below).
                }
                let parsed_subagent_role: Option<ha_types::SubagentRole> = raw_subagent_role
                    .and_then(|s| serde_json::from_value(serde_json::Value::String(s.to_lowercase())).ok());
                if caller_role == ha_types::ConsoleAgentRole::Implicit
                    && !is_cross_project
                    && parsed_subagent_role.is_none()
                {
                    return Some(err(
                        "角色声明缺失：隐式编排 Agent 派发项目内子任务必须显式指定 subagentRole=\"planner\" | \"worker\" | \"reviewer\"（禁止创建无角色子任务，否则会丢失只读/审查身份并无法铸造 ReviewReceipt）。请补齐 subagentRole 后重新调用 task.create。".to_string(),
                    ));
                }
                // Single-Dispatch Forward-Completion Guard: never dispatch a duplicate live copy
                // of the same logical task (same normalized title in the same project scope).
                let norm_title = title.trim().to_lowercase();
                if !norm_title.is_empty() {
                    let dup_existing = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks
                            .values()
                            .find(|t| {
                                !t.archived
                                    && t.stage != Some(TaskStage::Closed)
                                    && matches!(
                                        t.status,
                                        ha_types::TaskStatus::Created
                                            | ha_types::TaskStatus::Queued
                                            | ha_types::TaskStatus::Running
                                            | ha_types::TaskStatus::Waiting
                                            | ha_types::TaskStatus::Blocked
                                    )
                                    && t.project_id == target_proj_id
                                    && t.title.trim().to_lowercase() == norm_title
                            })
                            .map(|t| (t.task_id.clone(), t.title.clone()))
                    };
                    if let Some((dup_id, dup_title)) = dup_existing {
                        return Some(err(format!(
                            "防重复派发拦截：相同目标的在途任务已存在（{dup_id}：「{dup_title}」）。一个任务严禁派发两次；即使原派发路径属于历史遗留，只要方向正确就让现有任务继续往前执行完毕，下一次再按新路径派发。"
                        )));
                    }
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
                        Some(ha_types::SubagentRole::Planner) | Some(ha_types::SubagentRole::Worker)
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
                // Hard Anti-Scope-Creep Subagent Budget Gate:
                // Physically prevents a single task tree from spiraling into dozens of recursive
                // Planner/Worker/Reviewer sub-tasks (especially on low-power routers/edge nodes).
                if let Some(sub_role) = parsed_subagent_role {
                    let (low_power, total_children, same_role_children) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        let lp = st.power_mode.enabled;
                        let mut total = 0usize;
                        let mut same = 0usize;
                        for t in st.tasks.values() {
                            if !t.archived && t.parent_task_id.as_deref() == Some(task_id) && t.subagent_role.is_some() {
                                total += 1;
                                if t.subagent_role == Some(sub_role) {
                                    same += 1;
                                }
                            }
                        }
                        (lp, total, same)
                    };
                    let max_total = if low_power { 6 } else { 16 };
                    let max_same_role = if low_power { 2 } else { 4 };
                    if total_children >= max_total {
                        return Some(err(format!(
                            "范围膨胀熔断：当前任务树已派生 {total_children} 个子任务（上限 {max_total}，低功耗模式={low_power}），禁止继续拆分或重派新子任务。请立即基于已有产物与证据收口交付，或向上游回报真实边界。"
                        )));
                    }
                    if matches!(sub_role, ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
                        && same_role_children >= max_same_role
                    {
                        return Some(err(format!(
                            "范围膨胀熔断：当前任务树已派发 {same_role_children} 次 {:?}（上限 {max_same_role}），禁止无限循环重派。请直接汇总现有结论并收口，或上报显式 Agent/CEO 裁决。",
                            sub_role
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
                        let gate_note = if parsed_subagent_role == Some(ha_types::SubagentRole::Planner) {
                            "【Planner 原始需求对齐硬门禁】规划前必须逐条核对本子任务是否与上方「原始需求锚点」一致；若派发指令包含原始需求未要求的额外框架/看门狗/回退演练/删除算子等膨胀范围，必须主动裁剪回最小必要边界并在计划中标注 scopeDrift。"
                        } else {
                            "【Reviewer 原始需求对齐硬门禁】审查时必须以「原始需求锚点」为唯一验收基准：一方面拦截补丁式绕过，另一方面禁止借审查扩大原始需求范围、禁止为测试残留要求新建子项目或额外演练框架。"
                        };
                        effective_directive = format!(
                            "{anchor}\n{gate_note}\n\n---\n{effective_directive}"
                        );
                    }
                }
                // Planner -> Worker Contract Gate & Injection:
                // Complex Coding / Debug tasks MUST first obtain a completed `planner` contract,
                // while small tasks explicitly marked `taskKind="fast"` / `gateTier="fast"` by the
                // splitter bypass the 3-stage hard gate to finish the mainline fastest and cleanest.
                if parsed_subagent_role == Some(ha_types::SubagentRole::Worker) {
                    let skips_gate = parsed_task_kind
                        .map(|k| k.skips_plan_and_review_gate())
                        .unwrap_or(false);
                    let requires_planner = !skips_gate
                        && (parsed_task_kind
                            .map(|k| k.requires_plan_and_review())
                            .unwrap_or(false)
                            || !write_scope.is_empty());
                    let (planner_contract, planner_provider_exhausted) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        let contract = st
                            .tasks
                            .values()
                            .filter(|t| {
                                !t.archived
                                    && t.parent_task_id.as_deref() == Some(task_id)
                                    && t.subagent_role == Some(ha_types::SubagentRole::Planner)
                                    && matches!(
                                        t.status,
                                        ha_types::TaskStatus::Succeeded
                                            | ha_types::TaskStatus::ReadyForReview
                                    )
                            })
                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                            .and_then(|t| {
                                t.checkpoint
                                    .as_ref()
                                    .map(|c| c.summary.trim().to_string())
                                    .filter(|s| !s.is_empty())
                                    .map(|s| (t.task_id.clone(), t.title.clone(), s))
                            });
                        let exhausted = st.tasks.values().any(|t| {
                            !t.archived
                                && t.parent_task_id.as_deref() == Some(task_id)
                                && t.subagent_role == Some(ha_types::SubagentRole::Planner)
                                && t.status == ha_types::TaskStatus::Failed
                                && t.error.is_some()
                        });
                        (contract, exhausted)
                    };
                    if requires_planner
                        && planner_contract.is_none()
                        && !planner_provider_exhausted
                        && ha_types::ConsoleAgentRole::from_agent_key(holder)
                            == ha_types::ConsoleAgentRole::Implicit
                    {
                        return Some(err(
                            "Planner 合同门禁拒绝：当前任务属于 coding / debug（或声明了非空 writeScope），隐式 Agent 禁止绕过 Planner 自己写方案直接派发 Worker。请先调用 task.create(subagentRole=\"planner\", writeScope=[], ...) 产出调查与执行合同，拿到 Planner 回执后再派发 Worker。"
                                .to_string(),
                        ));
                    }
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
                let role_has_configured_provider = parsed_subagent_role.map(|r| {
                    let rk = match r {
                        ha_types::SubagentRole::Planner => "planner",
                        ha_types::SubagentRole::Reviewer => "reviewer",
                        ha_types::SubagentRole::Worker => "worker",
                    };
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.subagent_defaults
                        .get(rk)
                        .and_then(|c| c.provider.as_deref())
                        .map(str::trim)
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
                }).unwrap_or(false);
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
                let bug_ids: Vec<String> = call
                    .arguments
                    .get("bugIds")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                for bid in &bug_ids {
                    if self.get_bug(bid).is_none() {
                        return Some(err(format!(
                            "未知的 Bug/Feature ID：{bid}。请先调用 bug.search 核查或 bug.create 建单后再传入 bugIds。"
                        )));
                    }
                }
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
                                .find(|t| matches!(t.snapshot.status, ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting))
                                .map(|t| t.snapshot.task_id)
                        })
                    });
                    if let Some(target_tid) = resolved_target {
                        return match self.steer_task(&target_tid, &effective_directive, Vec::new()).await {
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
                                            ha_types::TaskStatus::Running | ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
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
                let minted_ticket_id = self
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
                    .map(|t| t.ticket_id);
                match self.create_task(
                    TaskCreateInput {
                        title,
                        directive: effective_directive,
                        project_id: target_proj_id,
                        parent_task_id: Some(task_id.to_string()),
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
                    true,
                ) {
                    Ok(c) => {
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
                        if let Some(ref tid_str) = minted_ticket_id {
                            let _ = self.update_structured_ticket(
                                tid_str,
                                holder,
                                Some(ha_types::TicketStatus::InProgress),
                                Some(&c.snapshot.task_id),
                                None,
                            );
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
            "task.handoff" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let to = call
                    .arguments
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
                let stage: TaskStage = call
                    .arguments
                    .get("stage")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(TaskStage::ReadyForReview);
                let reason = call.arguments.get("reason").and_then(|v| v.as_str());
                let manager_advisory = self.detect_unproductive_handoff_advisory(tid, holder, to);
                let epoch = self.get_task(tid).map(|t| t.snapshot.owner_epoch).unwrap_or(1);
                match task_handoff_op(&self.store, tid, holder, to, epoch, stage, reason, None) {
                    Ok(s) => {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.to_string(), s.clone());
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "handedTo": to, "stage": stage }),
                        );
                        if let Some(ref adv) = manager_advisory {
                            let mgr = self.resolve_origin_initiator(&s);
                            let _ = self.send_agent_comm(
                                "framework-manager-advisory",
                                &mgr,
                                &format!("无进展往返提醒（{}）", s.title),
                                adv,
                            );
                        }
                        if matches!(stage, TaskStage::Executing | TaskStage::Dispatching) {
                            let is_currently_active = {
                                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                                if st.active.contains(tid) {
                                    st.pending_requeue.insert(tid.to_string());
                                    true
                                } else {
                                    false
                                }
                            };
                            if !is_currently_active {
                                let _ = self.enqueue(tid);
                            }
                        } else if stage == TaskStage::ReadyForReview {
                            let _ = self.inspect_task_anomalies();
                        }
                        if let Some(adv) = manager_advisory {
                            Some(ok(json!({ "task": s, "managerAdvisory": adv }).to_string()))
                        } else {
                            Some(ok(json!(s).to_string()))
                        }
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.resume" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let new_dir = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(existing) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
                if let Some(d) = new_dir {
                    let mut upd = std::collections::BTreeMap::new();
                    upd.insert("directive".into(), serde_json::Value::String(d.to_string()));
                    upd.insert("stage".into(), serde_json::Value::String("executing".into()));
                    if let Err(e) = self.store.append(&self.store.journal_path(tid), "task.updated", upd) {
                        return Some(err(format!("task.resume 更新指令失败：{e}")));
                    }
                    if let Some(r) = self.store.rebuild_task_snapshot(tid) {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.to_string(), r);
                    }
                }
                match self.enqueue(tid) {
                    Ok(()) => Some(ok(json!({ "resumed": true, "taskId": tid, "previousStatus": existing.snapshot.status }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.update" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let Some(existing_task) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
                let new_directive_raw = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let aligned_directive_owned = new_directive_raw.map(|d| {
                    if d.contains("[原始需求锚点 · Origin Anchor") {
                        d.to_string()
                    } else if let Some(anchor) = self.resolve_origin_anchor_for_task(tid) {
                        format!(
                            "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
                        )
                    } else {
                        d.to_string()
                    }
                });
                let new_directive = aligned_directive_owned.as_deref();
                let update_mode = call
                    .arguments
                    .get("deliveryMode")
                    .or_else(|| call.arguments.get("delivery_mode"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let is_currently_running = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                );
                // If target is Running and caller provides a new directive:
                // - deliveryMode="queue": append a follow-up queued task behind `tid` without interrupting;
                // - deliveryMode="steer" (or default): actually preempt & steer `tid` immediately!
                if is_currently_running && tid != task_id {
                    if let Some(dir_text) = new_directive {
                        if update_mode.as_deref() == Some("queue") {
                            let follow_title = call
                                .arguments
                                .get("title")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                                .unwrap_or_else(|| format!("后续排队：{}", dir_text.chars().take(48).collect::<String>()));
                            match self.create_task(
                                TaskCreateInput {
                                    title: follow_title,
                                    directive: dir_text.to_string(),
                                    project_id: existing_task.snapshot.project_id.clone(),
                                    parent_task_id: existing_task.snapshot.parent_task_id.clone(),
                                    ticket_id: existing_task.snapshot.ticket_id.clone(),
                                    creator_id: Some(holder.to_string()),
                                    initial_owner: existing_task.snapshot.agent_key.clone(),
                                    agent_key: existing_task.snapshot.agent_key.clone(),
                                    workspace_cwd: existing_task.snapshot.workspace_cwd.clone(),
                                    subagent_role: existing_task.snapshot.subagent_role,
                                    task_kind: existing_task.snapshot.task_kind,
                                    depends_on: vec![tid.to_string()],
                                    write_scope: existing_task.snapshot.write_scope.clone(),
                                    ..Default::default()
                                },
                                true,
                            ) {
                                Ok(created) => {
                                    return Some(ok(json!({
                                        "updated": true,
                                        "deliveryMode": "queue",
                                        "queuedAfterTaskId": tid,
                                        "taskId": created.snapshot.task_id,
                                        "editableInQueue": true,
                                    })
                                    .to_string()));
                                }
                                Err(e) => return Some(err(e.to_string())),
                            }
                        } else {
                            return match self.steer_task(tid, dir_text, Vec::new()).await {
                                Ok(steered) => Some(ok(json!({
                                    "updated": true,
                                    "steered": true,
                                    "deliveryMode": "steer",
                                    "taskId": tid,
                                    "task": steered,
                                })
                                .to_string())),
                                Err(e) => Some(err(e.to_string())),
                            };
                        }
                    }
                }
                let edited_in_queue = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
                );
                let mut upd = std::collections::BTreeMap::new();
                if let Some(t) = call.arguments.get("title").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    upd.insert("title".into(), serde_json::Value::String(t.to_string()));
                }
                if let Some(n) = call.arguments.get("progressNote").and_then(|v| v.as_str()) {
                    upd.insert("progressNote".into(), serde_json::Value::String(n.to_string()));
                }
                if let Some(d) = new_directive {
                    upd.insert("directive".into(), serde_json::Value::String(d.to_string()));
                }
                if let Some(s) = call.arguments.get("stage").and_then(|v| v.as_str()) {
                    if s != "closed" {
                        upd.insert("stage".into(), serde_json::Value::String(s.to_string()));
                    }
                }
                if let Err(e) = self.store.append(&self.store.journal_path(tid), "task.updated", upd) {
                    return Some(err(e.to_string()));
                }
                if let Some(r) = self.store.rebuild_task_snapshot(tid) {
                    self.state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .insert(tid.to_string(), r);
                }
                self.broadcast_update("task.updated", json!({ "taskId": tid }));
                Some(ok(json!({
                    "updated": true,
                    "editedInQueue": edited_in_queue,
                    "taskId": tid
                })
                .to_string()))
            }
            "task.close" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded");
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(
                        "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。"
                            .to_string(),
                    ));
                }
                let summary = Some(raw_summary);
                // Guard against premature parent closure while child tasks (e.g., independent review)
                // or outgoing cross-project tickets are still live/in-flight.
                let mut verified_review_receipt_id: Option<String> = None;
                if outcome == "succeeded" {
                    let live_kids = self.live_child_ids(tid);
                    let live_tickets = self.live_outgoing_ticket_ids(tid);
                    if !live_kids.is_empty() || !live_tickets.is_empty() {
                        let mut parts = Vec::new();
                        if !live_kids.is_empty() {
                            parts.push(format!(
                                "{} 个在途子任务（{}）",
                                live_kids.len(),
                                live_kids.join(", ")
                            ));
                        }
                        if !live_tickets.is_empty() {
                            parts.push(format!(
                                "{} 个未结案跨项目 Ticket（{}）",
                                live_tickets.len(),
                                live_tickets.join(", ")
                            ));
                        }
                        return Some(err(format!(
                            "拒绝过早关闭任务 {tid}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                            parts.join("、")
                        )));
                    }
                    match self.check_review_receipt_gate(tid) {
                        Ok(Some(rec)) => {
                            verified_review_receipt_id = Some(rec.receipt_id);
                        }
                        Ok(None) => {}
                        Err(msg) => return Some(err(msg)),
                    }
                }
                self.record_dispatch_event(
                    tid,
                    None,
                    None,
                    holder,
                    None,
                    None,
                    None,
                    "task.close",
                    outcome,
                    verified_review_receipt_id.as_deref(),
                    Some(raw_summary),
                );
                // Live-Turn Checkpoint + Summary Law: ALWAYS commit a 3-layer final checkpoint on
                // `tid` (whether closing self or closing a delegated task) and advance the
                // Explicit/CEO session conversation with the non-empty summary.
                let fc = if tid == task_id { turn_file_changes } else { &[] };
                self.ensure_terminal_checkpoint_and_summary(
                    tid,
                    outcome,
                    Some(raw_summary),
                    "完成本轮收口校验并执行 task.close 交付关闭",
                    fc,
                );
                if tid == task_id
                    && matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    )
                {
                    self.append_task_conclusion_chat(raw_summary, holder, task_id);
                }
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                let has_manager_authority = match caller_role {
                    ha_types::ConsoleAgentRole::Ceo => true,
                    ha_types::ConsoleAgentRole::Explicit => {
                        let holder_proj = ha_types::project_id_from_agent_key(holder);
                        !holder_proj.is_empty()
                            && self
                                .get_task(tid)
                                .map(|t| self.task_belongs_to_project(&t.snapshot, holder_proj))
                                .unwrap_or(false)
                    }
                    _ => false,
                };
                let close_roles: &[ha_types::TaskAuthorityRole] = if has_manager_authority {
                    &[ha_types::TaskAuthorityRole::Admin]
                } else {
                    &[]
                };
                self.reconcile_plan_steps_on_terminal(tid, outcome);
                match task_close_op(&self.store, tid, holder, close_roles, outcome, summary) {
                    Ok(s) => {
                        let abort_tx = {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            st.tasks.insert(tid.to_string(), s.clone());
                            st.queue.retain(|id| id != tid);
                            if tid != task_id {
                                st.active.remove(tid);
                                st.abort_txs.remove(tid)
                            } else {
                                None
                            }
                        };
                        if let Some(tx) = abort_tx {
                            let _ = tx.send(true);
                        }
                        // If the closed top-level task was bound to a Ticket, resolve/reject the
                        // Ticket cleanly so linked Bugs and originator callbacks never stall.
                        if s.subagent_role.is_none() {
                            if let Some(ref bound_tkt) = s.ticket_id {
                                let is_rej = matches!(outcome, "failed" | "stopped");
                                let _ = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    raw_summary,
                                );
                            }
                        }
                        self.cascade_close_reviewed_children(tid, outcome);
                        let _ = self.activate_memory_agent_for_closed_task(&s, outcome);
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "closed": true, "outcome": outcome }),
                        );
                        self.notify_dag_reevaluation(tid, "task_closed");
                        let _ = self.inspect_task_anomalies();
                        self.drain_queue();
                        Some(ok(json!(s).to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "plan.update" => {
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let steps_val = call
                    .arguments
                    .get("steps")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let parsed: Vec<ha_types::PlanStep> = steps_val
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .enumerate()
                            .filter_map(|(i, item)| {
                                let title = item.get("title")?.as_str()?.to_string();
                                let id = item
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| format!("step-{}", i + 1));
                                let status = item
                                    .get("status")
                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                                    .unwrap_or(ha_types::PlanStepStatus::Pending);
                                Some(ha_types::PlanStep {
                                    id,
                                    title,
                                    status,
                                    previous_title: None,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                match self.update_task_plan_steps(target_tid, parsed) {
                    Ok(t) => Some(ok(json!({ "ok": true, "planSteps": t.snapshot.plan_steps }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "turn.end" => {
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded")
                    .to_string();
                let explicit_verdict = call
                    .arguments
                    .get("verdict")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(
                        "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。"
                            .to_string(),
                    ));
                }
                let summary = raw_summary.to_string();
                let user_summary = call
                    .arguments
                    .get("userSummary")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&summary)
                    .to_string();
                let ckpt_title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .or(Some(summary.as_str()));
                if let (Some(pid), Some(auto_name)) = (
                    snap.project_id.as_deref(),
                    ha_operators::intake_op::derive_auto_project_name(ckpt_title, None, &snap.title),
                ) {
                    self.auto_rename_project_if_unlocked(pid, &auto_name);
                }
                let should_rollback = call
                    .arguments
                    .get("shouldRollback")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Mandatory Reviewer Runtime Receipt Gate: for any Coding/Debug task (or task with
                // writeScope / file_changes), the Implicit Orchestrator MUST obtain a runtime-minted
                // `ReviewReceipt` (`verdict == "ok"`) from an independent `reviewer` before final
                // `turn.end(succeeded)`.
                // IMPORTANT: When this task still has live in-flight children/tickets
                // (`has_inflight_delegations`), `turn.end` enters Delegated Standby (it does NOT
                // finalize or return ownership) — NEVER block standby waiting on its own children!
                if !should_rollback
                    && outcome == "succeeded"
                    && ha_types::ConsoleAgentRole::from_agent_key(holder)
                        == ha_types::ConsoleAgentRole::Implicit
                    && !self.has_inflight_delegations(task_id)
                {
                    if let Err(msg) = self.check_review_receipt_gate(task_id) {
                        return Some(err(msg));
                    }
                }
                // Execution Authority Conservation Law: before a task is closed, execution authority
                // must ALWAYS have a live receiver (another agent via handoff/child task/ticket,
                // an agent creator_id on return, or the human user via ask.user/permission.request).
                // Note: creator_id == "user" is NOT a valid silent turn.end target — returning to the
                // human user MUST go through ask.user(options) or task.close.
                let has_agent_creator = snap
                    .creator_id
                    .as_deref()
                    .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                    .unwrap_or(false);
                let has_parent_task = snap
                    .parent_task_id
                    .as_deref()
                    .map(|p| !p.trim().is_empty())
                    .unwrap_or(false)
                    || snap.subagent_role.is_some();
                if !should_rollback
                    && !has_agent_creator
                    && !has_parent_task
                    && snap.stage != Some(TaskStage::Closed)
                    && !self.has_inflight_delegations(task_id)
                {
                    return Some(err(
                        "执行权守恒拒绝停机：当前任务尚未关闭（stage != closed），且没有任何在途子任务、未结案 Ticket 或其他 Agent 接收方（执行权仍在你手中）。你不能静默停下来，必须选择以下合法出口之一：1) 若仍有执行工作，用 task.create / task.handoff / ticket.create 移交执行权；2) 若需用户确认、验收或授权，用 ask.user(question, options=[...]) 将执行权移交给用户；3) 若目标已全部达成且无需用户确认，用 task.close(taskId, outcome=\"succeeded\", summary=\"...\") 正式关闭任务。".to_string(),
                    ));
                }
                if should_rollback {
                    let mut rb = std::collections::BTreeMap::new();
                    rb.insert(
                        "checkpointId".into(),
                        serde_json::Value::String(format!(
                            "rb-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        )),
                    );
                    if let Some(parent_cid) = call
                        .arguments
                        .get("rollbackToCheckpointId")
                        .and_then(|v| v.as_str())
                        .or_else(|| snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()))
                    {
                        rb.insert(
                            "parentCheckpointId".into(),
                            serde_json::Value::String(parent_cid.to_string()),
                        );
                    }
                    rb.insert(
                        "reason".into(),
                        serde_json::Value::String(
                            call.arguments
                                .get("rollbackReason")
                                .and_then(|v| v.as_str())
                                .unwrap_or("探索回退")
                                .to_string(),
                        ),
                    );
                    if let Some(p) = call.arguments.get("purpose").and_then(|v| v.as_str()) {
                        rb.insert("purpose".into(), serde_json::Value::String(p.to_string()));
                    }
                    rb.insert("summary".into(), serde_json::Value::String(summary.clone()));
                    if let Err(e) = self
                        .store
                        .append(&self.store.journal_path(task_id), "checkpoint.rollback", rb)
                    {
                        return Some(err(format!("checkpoint.rollback 落盘失败：{e}")));
                    }
                } else {
                    if let Err(e) = commit_checkpoint(
                        &self.store,
                        task_id,
                        CommitCheckpointInput {
                            outcome: outcome.clone(),
                            summary: summary.clone(),
                            turn_count: snap.turn_count + 1,
                            compressed: Some(CompressedCheckpoint {
                                summary: summary.clone(),
                                purpose: call
                                    .arguments
                                    .get("purpose")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                process: call
                                    .arguments
                                    .get("process")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                result: call
                                    .arguments
                                    .get("result")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: turn_file_changes.to_vec(),
                            }),
                            recovery_state: None,
                        },
                    ) {
                        return Some(err(format!("checkpoint 落盘失败：{e}")));
                    }
                    let _ = self.store.ensure_hierarchical_checkpoint_index(
                        task_id,
                        0,
                        self.config.context_window_tokens,
                    );
                    let has_inflight_children = self.has_inflight_delegations(task_id);
                    if ha_types::ConsoleAgentRole::from_agent_key(holder) == ha_types::ConsoleAgentRole::Memory {
                        // Independent Memory Agent audit tasks self-close cleanly upon turn.end
                        // without waking Explicit/CEO or leaving orphan ReadyForReview items.
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        if let Ok(closed_mem) = task_close_op(
                            &self.store,
                            task_id,
                            "admin",
                            &[],
                            &outcome,
                            Some(&user_summary),
                        ) {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            st.tasks.insert(task_id.to_string(), closed_mem);
                            st.queue.retain(|id| id != task_id);
                        }
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "closed": true, "outcome": outcome }),
                        );
                    } else if has_inflight_children {
                        // Delegated Standby Law: when this parent task still has live/in-flight
                        // child tasks or open tickets, ending this coordination turn MUST NOT mark
                        // the task `ready_for_review`, MUST NOT resolve its bound ticket, and MUST
                        // NOT return ownership prematurely. It remains in delegated standby until
                        // its children finish and wake the parent for final acceptance.
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "standbyWaitingChildren": true }),
                        );
                    } else {
                        // Ensure finished task is immediately removed from pending queue so parent
                        // `has_inflight_delegations` accurately reflects that this child has completed.
                        {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            st.queue.retain(|id| id != task_id);
                        }
                        // Reconcile any remaining open plan steps before returning ownership
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        // Return ownership back to creator FIRST so Reviewer ReviewReceipt is minted
                        // cleanly using the typed `explicit_verdict` directly (no outcome hack).
                        let _ = self.return_ownership_to_creator(
                            task_id,
                            snap,
                            holder,
                            &outcome,
                            explicit_verdict.as_deref(),
                            &user_summary,
                        );
                        // Record mandatory return summary on the bound hierarchical Ticket/Sub-Ticket:
                        // for top-level ticket-bound tasks, route through `resolve_or_reject_ticket`
                        // so Bug propagation, SSE broadcast, and originator wakeup are never bypassed.
                        if let Some(ref bound_tkt) = snap.ticket_id {
                            let is_rej = matches!(outcome.as_str(), "failed" | "stopped");
                            if snap.subagent_role.is_none() {
                                let _ = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    &user_summary,
                                );
                            } else {
                                let mut tdata = std::collections::BTreeMap::new();
                                tdata.insert("ticketId".into(), serde_json::Value::String(bound_tkt.clone()));
                                tdata.insert("actor".into(), serde_json::Value::String(holder.to_string()));
                                tdata.insert("summary".into(), serde_json::Value::String(user_summary.clone()));
                                tdata.insert(
                                    if is_rej { "reason" } else { "resolution" }.into(),
                                    serde_json::Value::String(user_summary.clone()),
                                );
                                let _ = self.store.append(
                                    &self.tickets_journal_path(),
                                    if is_rej { "ticket.rejected" } else { "ticket.resolved" },
                                    tdata,
                                );
                            }
                        }
                    }
                }
                // Strict Issuer-Only User Display Law: ONLY Explicit / CEO agents (the user-facing
                // ticket holder) may emit "assistant" summary bubbles to user chat. Non-explicit
                // agents (Implicit / Sub-agents / Memory) return their summary to their issuer
                // and NEVER directly display as "assistant" in the Explicit/CEO user chat.
                if !user_summary.trim().is_empty()
                    && matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    )
                {
                    self.append_chat("assistant", &user_summary, Some(holder), Some(task_id), &[]);
                }
                let standby_waiting_children = !should_rollback && self.has_inflight_delegations(task_id);
                let returned_to = if !should_rollback && !standby_waiting_children {
                    snap.creator_id.as_deref().filter(|c| *c != holder)
                } else {
                    None
                };
                Some(ok(
                    json!({
                        "committed": true,
                        "outcome": outcome,
                        "standbyWaitingChildren": standby_waiting_children,
                        "returnedToCreator": returned_to,
                    })
                    .to_string(),
                ))
            }
            _ => None,
        }
    }
}
