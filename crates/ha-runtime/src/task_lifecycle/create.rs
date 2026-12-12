use super::*;

/// 任务创建入站信任级别（`BUG-0025`）。
///
/// 唯一任务创建入口 [`KernelRuntime::create_task`] 要求调用方**显式声明**自己来自哪一侧信任
/// 边界，把「是否外部」从注释约定升级为类型系统强制：
/// - [`CreateTrustLevel::External`]：外部信任边界（HTTP / ACP / CLI 等非受信调用者）。运行时
///   据此只放行 `<project>:explicit` 与 `global:ceo` 目标，禁止直接创建 `implicit` / `memory` /
///   `patrol` 内部执行角色任务。
/// - [`CreateTrustLevel::Internal`]：项目内部受信自治组件（memory / watchdog / patrol / tickets /
///   dispatch / intake 等）。其目标由内部编排规则约束（跨项目红线在 `dispatch/task/create.rs`
///   已先行校验），入口本身不再重复判角色；这是有意为之 —— 生产内部调用的 `creator_id` 形状
///   极不统一且不可解析（`framework-memory-auditor`、`framework-monitor`、
///   `framework-memory-reconciler:{run}:{scope}` 多冒号 key、裸 `"user"` 等），任何启发式身份
///   解析都会误杀内部自治调用。
///
/// 因此「唯一不可绕过」由唯一入口 + 必填类型化信任级别共同保证，而非依赖调用方自觉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateTrustLevel {
    External,
    Internal,
}

/// 外部入站允许的目标角色真源已统一收口至 `ha_operators::fsm::ROLE_SCOPE_AND_TOOL_TABLE`
///（`is_external_inbound_role_allowed`）：跨项目封装红线规定外部颗粒度止步于
/// `<project>:explicit` 与全局 `global:ceo`。

/// 把 `AgentKeyParseError.reason` 投影为人类可读中文文案（`BUG-0025`）。
///
/// 形状判据与文案的唯一真源都是 [`ha_types::parse_canonical_agent_key`] 及其
/// [`ha_types::AgentKeyParseReason`] 的 `Display`：这里只做「枚举 -> 文案」的无损投影，
/// **不**重新判断形状（不再 trim / split / 判空），也**不**自写第二份文案，否则规范会立刻
/// 漂移成两份。
fn describe_parse_reason(reason: ha_types::AgentKeyParseReason) -> String {
    reason.to_string()
}

/// Fail-closed 校验「单个」外部入站目标字段（`BUG-0025`）。
///
/// 放行条件有且仅有两条：
/// 1. 形状合规，且角色属于 [`EXTERNAL_ALLOWED_ROLES`]；
/// 2. `ceo` 必须落在全局项目（`canonical.is_global`，`gp-mvp:ceo` 已被归一为 `global:ceo`）。
///    `<project>:ceo` 一律拒绝 —— 跨项目封装红线规定 CEO 颗粒度是 `global:ceo`。
///
/// 形状判定再次重申只有唯一真源 [`ha_types::parse_canonical_agent_key`]。
fn assert_external_target_field(field: &str, raw_target: &str) -> Result<(), KernelError> {
    let canonical = ha_types::parse_canonical_agent_key(raw_target).map_err(|e| {
        KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!("{field}：{}", describe_parse_reason(e.reason)),
        }
    })?;
    if !ha_operators::fsm::is_external_inbound_role_allowed(canonical.role) {
        return Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!("{field}：外部入口仅允许 <project>:explicit 与 global:ceo 目标"),
        });
    }
    if canonical.role == ConsoleAgentRole::Ceo && !canonical.is_global {
        return Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!(
                "{field}：ceo 目标必须是全局项目 global:ceo，禁止跨项目 <project>:ceo 寻址"
            ),
        });
    }
    Ok(())
}

/// Fail-closed 判定外部入站目标是否被允许（`BUG-0025`）。
///
/// **两个目标字段各自都要单独校验**：`agent_key` 与 `initial_owner` 在实际建单路径上并不等价
/// 互斥，任一字段都会参与 `task_create_op` 的 `current_owner` / `agent_key` 回落
/// （`initial_owner.or(agent_key)` 决定执行者 owner，`agent_key.or(current_owner)` 决定
/// `agentKey`），而 `turn_loop` 取 `current_owner` 作为执行 holder。因此只看其一必然错位：
/// `agent_key="p:explicit"` + `initial_owner="p:implicit"` 会放行守卫却让内部 implicit 实际执行。
/// 这里对每个已给出的字段分别严格校验，任一违规即拒绝。
///
/// 唯一的放行情形是「目标缺省」（`agent_key` 与 `initial_owner` 均为 `None`）——此时按既有
/// 默认 CEO 语义建单。一旦调用方显式给了目标字符串，哪怕只是空白，都必须严格解析：空白不是
/// "没给"，否则 `agentKey: ""` 会带着空串进入回落，语义不可控。
fn assert_external_target_allowed(input: &TaskCreateInput) -> Result<(), KernelError> {
    for (field, raw_target) in [
        ("agent_key", input.agent_key.as_deref()),
        ("initial_owner", input.initial_owner.as_deref()),
    ] {
        if let Some(raw_target) = raw_target {
            assert_external_target_field(field, raw_target)?;
        }
    }
    Ok(())
}

impl KernelRuntime {
    /// Maximum concurrent live Implicit Agent sessions allowed per project.
    pub const MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT: usize = 8;

    /// Helper to reopen (if closed/stopped) and deliver new input into an existing session.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reuse_or_reopen_session(
        self: &Arc<Self>,
        existing_tid: &str,
        existing_status: TaskStatus,
        existing_closed: bool,
        title: &str,
        directive: &str,
        ticket_id: Option<&str>,
        images: &[ImageAttachment],
        banner_tag: &str,
        input_source: &str,
    ) -> Result<ProjectedTask, KernelError> {
        // Never append `task.input` onto a task currently `Blocked` or `Waiting` on an active
        // approval/ask — `task.input` clears `pending_approval` without unblocking the task.
        // For a shared control-plane Main Session (`Explicit` / `CEO`), durably park the incoming
        // directive/ticket in Priority Inbox (`AgentInbox`) so zero work is lost and zero duplicate
        // split-brain Main Sessions are spawned while waiting on human/approver resolution.
        if !existing_closed && matches!(existing_status, TaskStatus::Waiting | TaskStatus::Blocked) {
            let parked_target = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.tasks.get(existing_tid).and_then(|snap| {
                    Self::is_shared_main_session_task(snap).then(|| {
                        (
                            snap.agent_key
                                .clone()
                                .or_else(|| snap.current_owner.clone())
                                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                            snap.project_id.clone(),
                        )
                    })
                })
            };
            if let Some((target_ak, proj_id)) = parked_target {
                let dedupe = ticket_id
                    .filter(|s| !s.trim().is_empty())
                    .map(|tkt| format!("parked_ticket:{target_ak}:{tkt}"))
                    .or_else(|| Some(format!("parked_input:{target_ak}:{}", title.trim())));
                let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: target_ak,
                    project_id: proj_id,
                    category: ha_types::InboxCategory::Task,
                    priority: ha_types::InboxPriority::P1,
                    title: format!("[{banner_tag}] {title}"),
                    summary: directive.chars().take(600).collect(),
                    source: input_source.to_string(),
                    dedupe_key: dedupe,
                    ref_task_id: Some(existing_tid.to_string()),
                    ref_ticket_id: ticket_id.map(ToString::to_string),
                });
            }
            return self
                .get_task(existing_tid)
                .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()));
        }
        if existing_closed
            || matches!(
                existing_status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            )
        {
            let mut reopen_data = BTreeMap::new();
            reopen_data.insert("reason".into(), Value::String(banner_tag.to_string()));
            let _ = self.store.append(
                &self.store.journal_path(existing_tid),
                "task.reopened",
                reopen_data,
            );
        }
        let coalesced_note = format!("[{banner_tag} · {title}]\n{directive}");
        let _ = self.record_task_input(
            existing_tid,
            &coalesced_note,
            input_source,
            Some(directive),
            images,
            false,
        );
        if let Some(incoming_tkt) = ticket_id.filter(|s| !s.trim().is_empty()) {
            // Preserve an existing STILL-ACTIVE ticket_id on the reused Main Session so concurrent
            // live tickets do not clobber earlier active lineage, while advancing `ticketId` cleanly
            // once any previous bound ticket has already reached a terminal state.
            let existing_bound = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .get(existing_tid)
                .and_then(|t| t.ticket_id.clone())
                .filter(|s| !s.trim().is_empty());
            let already_has_active_tkt = existing_bound.as_deref().is_some_and(|btid| {
                btid == incoming_tkt
                    || self
                        .get_structured_ticket(btid)
                        .is_some_and(|t| !t.status.is_terminal())
            });
            if !already_has_active_tkt {
                let mut upd = BTreeMap::new();
                upd.insert("ticketId".into(), Value::String(incoming_tkt.to_string()));
                let _ =
                    self.store
                        .append(&self.store.journal_path(existing_tid), "task.updated", upd);
            }
        }
        let prev_was_human = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .get(existing_tid)
            .map(|t| t.last_input_is_human_origin)
            .unwrap_or(false);
        let incoming_is_human = ha_operators::fsm::classify_task_input_source(
            Some(input_source),
            input_source == "steer",
            input_source == "answer",
        )
        .is_human_origin;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(existing_tid) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(existing_tid.to_string(), rebuilt);
        }
        if !matches!(existing_status, TaskStatus::Waiting | TaskStatus::Blocked) {
            let (is_active, preempt_tx) = {
                let mut st = self.write_state();
                if st.active.contains(existing_tid) {
                    st.pending_requeue.insert(existing_tid.to_string());
                    let tx = if incoming_is_human && !prev_was_human {
                        st.abort_txs.get(existing_tid).cloned()
                    } else {
                        None
                    };
                    (true, tx)
                } else {
                    (false, None)
                }
            };
            if let Some(tx) = preempt_tx {
                let _ = tx.send(true);
            }
            if !is_active {
                let _ = self.enqueue(existing_tid);
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": existing_tid, "reused": true }),
        );
        self.get_task(existing_tid)
            .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()))
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
        trust: CreateTrustLevel,
    ) -> Result<ProjectedTask, KernelError> {
        struct CreateDagCtx {
            input: Option<TaskCreateInput>,
            created_tid: Option<String>,
            result: Option<ProjectedTask>,
            rejection: Option<KernelError>,
        }
        let mut ctx = CreateDagCtx {
            input: Some(input),
            created_tid: None,
            result: None,
            rejection: None,
        };
        ha_operators::fsm::execute_dag_sync(
            &ha_operators::fsm::TASK_CREATE_DISPATCH_DAG,
            &mut ctx,
            |node, ctx| -> Result<Option<ha_operators::fsm::TaskCreateBranch>, String> {
                match node {
                    ha_operators::fsm::TaskCreateNode::ValidateInboundTrust => {
                        if trust == CreateTrustLevel::External {
                            if let Some(ref inp) = ctx.input {
                                if let Err(err) = assert_external_target_allowed(inp) {
                                    ctx.rejection = Some(err);
                                    return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                                }
                            }
                        }
                        Ok(Some(ha_operators::fsm::TaskCreateBranch::Next))
                    }
                    ha_operators::fsm::TaskCreateNode::ValidateTicketCoupling => {
                        let inp = ctx.input.as_mut().expect("input present");
                        let effective_category = inp
                            .task_category
                            .unwrap_or(ha_types::TaskCategory::Standard);
                        if let Some(ref bound_tid) = inp
                            .ticket_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                        {
                            if let Some(tkt) = self
                                .list_structured_tickets(None)
                                .into_iter()
                                .find(|t| t.ticket_id == *bound_tid)
                            {
                                if inp.task_kind.is_none() {
                                    match ha_operators::fsm::default_task_kind_for_ticket(&tkt.kind)
                                    {
                                        Ok(tk) => inp.task_kind = Some(tk),
                                        Err(msg) => {
                                            ctx.rejection = Some(KernelError::Invalid(msg));
                                            return Ok(Some(
                                                ha_operators::fsm::TaskCreateBranch::Rejected,
                                            ));
                                        }
                                    }
                                }
                                if let Err(msg) =
                                    ha_operators::fsm::validate_task_ticket_kind_coupling(
                                        effective_category,
                                        inp.task_kind,
                                        Some(&tkt.kind),
                                        !tkt.bug_ids.is_empty(),
                                    )
                                {
                                    ctx.rejection = Some(KernelError::Invalid(msg));
                                    return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                                }
                            }
                        }
                        if !inp.write_scope.is_empty() {
                            let eff_holder = inp
                                .agent_key
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty() && *s != "user")
                                .or_else(|| {
                                    inp.initial_owner
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty() && *s != "user")
                                })
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                            let is_design =
                                effective_category == ha_types::TaskCategory::DesignMember
                                    || eff_holder.starts_with("design:");
                            if let Err(msg) = ha_operators::fsm::validate_lease_write_authority(
                                eff_holder,
                                inp.subagent_role,
                                is_design,
                                &inp.write_scope,
                            ) {
                                ctx.rejection = Some(KernelError::Invalid(msg));
                                return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                            }
                        }
                        Ok(Some(ha_operators::fsm::TaskCreateBranch::Next))
                    }
                    ha_operators::fsm::TaskCreateNode::RouteSession => {
                        let inp = ctx.input.as_ref().expect("input present");
                        if auto_dispatch && inp.subagent_role.is_none() {
                            let raw_target_key = inp
                                .agent_key
                                .as_deref()
                                .or(inp.initial_owner.as_deref())
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                            let canonical_target_owned = if raw_target_key.starts_with("remote:") {
                                inp.project_id
                                    .as_deref()
                                    .filter(|p| {
                                        !p.trim().is_empty()
                                            && *p != ha_types::DEFAULT_GLOBAL_PROJECT_ID
                                    })
                                    .map(|pid| ha_types::default_explicit_agent_for_project(pid))
                                    .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
                            } else {
                                raw_target_key.to_string()
                            };
                            let target_key = canonical_target_owned.as_str();
                            let target_policy = ha_operators::fsm::lookup_role_policy_for_key(
                                target_key,
                                inp.subagent_role,
                                false,
                            );
                            if target_policy.is_control_plane_slot {
                                let target_proj = inp.project_id.as_deref().or_else(|| {
                                    let p = ha_types::project_id_from_agent_key(target_key);
                                    if p.is_empty() {
                                        None
                                    } else {
                                        Some(p)
                                    }
                                });
                                let existing_main = {
                                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                                    let is_for_target = |t: &&TaskSnapshot| {
                                        !t.archived
                                            && t.agent_key.as_deref() == Some(target_key)
                                            && target_proj
                                                .map(|p| t.project_id.as_deref() == Some(p))
                                                .unwrap_or(true)
                                    };
                                    // Single-Main-Session Invariant: ALWAYS select the single
                                    // open/live Main Session first (INCLUDING `Waiting | Blocked`)
                                    // and only fall back to reopening the latest closed Main Session
                                    // when NO open Main Session exists — never skip a `Waiting`/
                                    // `Blocked` live Main Session to resurrect an older closed one.
                                    st.tasks
                                        .values()
                                        .filter(|t| {
                                            is_for_target(t) && t.stage != Some(TaskStage::Closed)
                                        })
                                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                                        .or_else(|| {
                                            st.tasks
                                                .values()
                                                .filter(|t| is_for_target(t))
                                                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                                        })
                                        .map(|t| {
                                            (
                                                t.task_id.clone(),
                                                t.status,
                                                t.stage == Some(TaskStage::Closed),
                                            )
                                        })
                                };
                                if let Some((existing_tid, existing_status, existing_closed)) =
                                    existing_main
                                {
                                    let is_human_create = inp.creator_id.as_deref() == Some("user")
                                        && inp
                                            .task_category
                                            .unwrap_or(ha_types::TaskCategory::Standard)
                                            .is_standard();
                                    let reuse_src = if is_human_create {
                                        "chat_reuse"
                                    } else if inp.ticket_id.is_some() {
                                        "ticket_wakeup"
                                    } else {
                                        "comm_send"
                                    };
                                    match self.reuse_or_reopen_session(
                                        &existing_tid,
                                        existing_status,
                                        existing_closed,
                                        &inp.title,
                                        &inp.directive,
                                        inp.ticket_id.as_deref(),
                                        &inp.images,
                                        "复用唯一显式主 Session",
                                        reuse_src,
                                    ) {
                                        Ok(reused) => {
                                            ctx.result = Some(reused);
                                            return Ok(Some(
                                                ha_operators::fsm::TaskCreateBranch::ReuseExisting,
                                            ));
                                        }
                                        Err(err) => {
                                            ctx.rejection = Some(err);
                                            return Ok(Some(
                                                ha_operators::fsm::TaskCreateBranch::Rejected,
                                            ));
                                        }
                                    }
                                }
                            } else if target_policy.profile
                                == ha_operators::fsm::RoleProfileId::Implicit
                            {
                                let today_prefix =
                                    chrono::Utc::now().format("%Y-%m-%d").to_string();
                                let norm_title = inp.title.trim().to_lowercase();
                                let target_proj = inp.project_id.as_deref().or_else(|| {
                                    let p = ha_types::project_id_from_agent_key(target_key);
                                    if p.is_empty() {
                                        None
                                    } else {
                                        Some(p)
                                    }
                                });
                                let reusable = {
                                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                                    // Never match an Implicit session currently parked in `Waiting`
                                    // or `Blocked` (which cannot accept `task.input` without
                                    // clearing `pending_approval`); dispatch a fresh Implicit task
                                    // instead so new directives are never silently dropped.
                                    let same_implicit = |t: &&TaskSnapshot| {
                                        !t.archived
                                            && t.subagent_role.is_none()
                                            && t.agent_key.as_deref() == Some(target_key)
                                            && !(t.stage != Some(TaskStage::Closed)
                                                && matches!(
                                                    t.status,
                                                    TaskStatus::Waiting | TaskStatus::Blocked
                                                ))
                                            && target_proj
                                                .map(|p| t.project_id.as_deref() == Some(p))
                                                .unwrap_or(true)
                                    };
                                    let by_ticket = inp.ticket_id.as_deref().and_then(|tkt| {
                                        st.tasks
                                            .values()
                                            .filter(|t| {
                                                same_implicit(t)
                                                    && t.ticket_id.as_deref() == Some(tkt)
                                                    && ha_operators::fsm::evaluate_task_ticket_reuse(
                                                        ha_operators::fsm::TaskTicketReuseFacts {
                                                            candidate_is_closed: t.stage
                                                                == Some(TaskStage::Closed),
                                                            kind_mismatch: inp.task_kind.is_some()
                                                                && t.task_kind != inp.task_kind,
                                                            parent_mismatch: t.parent_task_id
                                                                != inp.parent_task_id,
                                                        },
                                                    ) == ha_operators::fsm::TaskTicketReuseAction::ReuseExisting
                                            })
                                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                                    });
                                    let by_today = if by_ticket.is_none() && !norm_title.is_empty()
                                    {
                                        st.tasks
                                            .values()
                                            .filter(|t| {
                                                same_implicit(t)
                                                    && t.title.trim().to_lowercase() == norm_title
                                                    && (t.stage != Some(TaskStage::Closed)
                                                        || t.updated_at.starts_with(&today_prefix)
                                                        || t.created_at.starts_with(&today_prefix))
                                            })
                                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                                    } else {
                                        None
                                    };
                                    by_ticket.or(by_today).map(|t| {
                                        (
                                            t.task_id.clone(),
                                            t.status,
                                            t.stage == Some(TaskStage::Closed),
                                        )
                                    })
                                };
                                if let Some((existing_tid, existing_status, existing_closed)) =
                                    reusable
                                {
                                    let reuse_src = if inp.ticket_id.is_some() {
                                        "ticket_wakeup"
                                    } else {
                                        "comm_send"
                                    };
                                    match self.reuse_or_reopen_session(
                                        &existing_tid,
                                        existing_status,
                                        existing_closed,
                                        &inp.title,
                                        &inp.directive,
                                        inp.ticket_id.as_deref(),
                                        &inp.images,
                                        "复用/唤醒隐式 Session",
                                        reuse_src,
                                    ) {
                                        Ok(reused) => {
                                            ctx.result = Some(reused);
                                            return Ok(Some(
                                                ha_operators::fsm::TaskCreateBranch::ReuseExisting,
                                            ));
                                        }
                                        Err(err) => {
                                            ctx.rejection = Some(err);
                                            return Ok(Some(
                                                ha_operators::fsm::TaskCreateBranch::Rejected,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        Ok(Some(ha_operators::fsm::TaskCreateBranch::CreateNew))
                    }
                    ha_operators::fsm::TaskCreateNode::PersistAndRegisterWorktree => {
                        let mut inp = ctx.input.take().expect("input present");
                        {
                            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                            if !inp.depends_on.is_empty() {
                                if let Err(msg) =
                                    ha_operators::dag_sched_op::validate_dag_dependencies(
                                        None,
                                        &inp.depends_on,
                                        &st.tasks,
                                    )
                                {
                                    ctx.rejection = Some(KernelError::Invalid(
                                        ha_operators::fsm::format_agent_error(
                                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                                            &msg,
                                        ),
                                    ));
                                    return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                                }
                            }
                            if let Some(ref pid) = inp.parent_task_id {
                                let mut depth = 1usize;
                                let mut cur = Some(pid.as_str());
                                let mut seen = HashSet::new();
                                while let Some(c) = cur {
                                    if !seen.insert(c) {
                                        break;
                                    }
                                    if let Some(p) = st.tasks.get(c) {
                                        if let Some(ref pp) = p.parent_task_id {
                                            depth += 1;
                                            cur = Some(pp.as_str());
                                        } else {
                                            break;
                                        }
                                    } else {
                                        break;
                                    }
                                }
                                if depth > ha_operators::fsm::MAX_TASK_DERIVATION_DEPTH {
                                    ctx.rejection = Some(KernelError::Invalid(
                                        ha_operators::fsm::format_agent_error(
                                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                                            &format!(
                                                "任务派生深度超限（depth={depth} > {}），拒绝递归派发以防死循环",
                                                ha_operators::fsm::MAX_TASK_DERIVATION_DEPTH
                                            ),
                                        ),
                                    ));
                                    return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                                }
                                let active_child_count = st
                                    .tasks
                                    .values()
                                    .filter(|t| {
                                        !t.archived
                                            && t.parent_task_id.as_deref() == Some(pid.as_str())
                                            && t.stage != Some(ha_types::TaskStage::Closed)
                                            && !t.status.is_terminal()
                                    })
                                    .count();
                                if active_child_count
                                    >= ha_operators::fsm::MAX_ACTIVE_CHILDREN_PER_TASK
                                {
                                    ctx.rejection = Some(KernelError::Invalid(
                                        ha_operators::fsm::format_agent_error(
                                            ha_operators::fsm::AgentErrorCode::LiveChildrenBlockClose,
                                            &format!(
                                                "父任务 {pid} 活跃子任务数已达上限（{}），请先收口已有波次后再派发",
                                                ha_operators::fsm::MAX_ACTIVE_CHILDREN_PER_TASK
                                            ),
                                        ),
                                    ));
                                    return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                                }
                            }
                        }
                        if let Some(proj_id) = inp
                            .project_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                        {
                            if let Some(ak) = inp.agent_key.as_deref() {
                                if ak.starts_with(':') {
                                    inp.agent_key = Some(format!("{proj_id}{ak}"));
                                }
                            }
                            if let Some(owner) = inp.initial_owner.as_deref() {
                                if owner.starts_with(':') {
                                    inp.initial_owner = Some(format!("{proj_id}{owner}"));
                                }
                            }
                            if let Some(wt_cwd) = inp
                                .workspace_cwd
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                let _ = self.register_project_worktree_path(&proj_id, wt_cwd);
                            }
                        }
                        let snap = {
                            let mut st = self.write_state();
                            if let Some(ref pid) = inp.parent_task_id {
                                if let Some(parent) = st.tasks.get(pid) {
                                    if parent.archived
                                        || parent.stage == Some(ha_types::TaskStage::Closed)
                                        || parent.status.is_terminal()
                                    {
                                        ctx.rejection = Some(KernelError::Invalid(
                                            ha_operators::fsm::format_agent_error(
                                                ha_operators::fsm::AgentErrorCode::TaskTerminalMutationForbidden,
                                                &format!(
                                                    "父任务 {pid} 已终态/关闭（status={:?}），拒绝派生新子任务",
                                                    parent.status
                                                ),
                                            ),
                                        ));
                                        return Ok(Some(
                                            ha_operators::fsm::TaskCreateBranch::Rejected,
                                        ));
                                    }
                                }
                            }
                            match task_create_op(&self.store, inp) {
                                Ok(snap) => {
                                    st.tasks.insert(snap.task_id.clone(), snap.clone());
                                    snap
                                }
                                Err(err) => {
                                    ctx.rejection = Some(err);
                                    return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                                }
                            }
                        };
                        let tid = snap.task_id.clone();
                        if let Some(target_key) = snap.agent_key.as_deref() {
                            if ha_operators::fsm::lookup_role_policy_for_key(
                                target_key,
                                snap.subagent_role,
                                snap.is_design_member(),
                            )
                            .profile
                                == ha_operators::fsm::RoleProfileId::Implicit
                            {
                                let caller_label = snap
                                    .creator_id
                                    .as_deref()
                                    .map(ha_types::display_name_for_agent_key)
                                    .unwrap_or_else(|| "上游调用方".to_string());
                                let incoming = format!("[来自 {caller_label}] {}", snap.directive);
                                self.append_chat(
                                    "user",
                                    &incoming,
                                    Some(target_key),
                                    Some(&tid),
                                    &[],
                                );
                            }
                        }
                        ctx.created_tid = Some(tid);
                        Ok(Some(ha_operators::fsm::TaskCreateBranch::Next))
                    }
                    ha_operators::fsm::TaskCreateNode::EnqueueOrIdle => {
                        let tid = ctx.created_tid.as_deref().expect("created_tid present");
                        self.broadcast_update("task.created", json!({ "taskId": tid }));
                        if auto_dispatch {
                            if let Err(err) = self.enqueue(tid) {
                                ctx.rejection = Some(err);
                                return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                            }
                        }
                        ctx.result = self.get_task(tid);
                        Ok(Some(ha_operators::fsm::TaskCreateBranch::Next))
                    }
                    ha_operators::fsm::TaskCreateNode::FinalizeCreate => Ok(None),
                }
            },
        )
        .map_err(KernelError::Invalid)?;

        if let Some(err) = ctx.rejection {
            return Err(err);
        }
        ctx.result.ok_or_else(|| {
            KernelError::Invalid("TASK_CREATE_DISPATCH_DAG completed without result".into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn isolated_runtime() -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir()
            .join(format!("ha-inbound-gate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, false), dir)
    }

    /// Build a create input that targets `agent_key` verbatim (including empty / whitespace).
    fn input_with_target(agent_key: Option<&str>, initial_owner: Option<&str>) -> TaskCreateInput {
        TaskCreateInput {
            title: "Inbound gate probe".into(),
            directive: "probe".into(),
            project_id: Some("p1".into()),
            agent_key: agent_key.map(ToString::to_string),
            initial_owner: initial_owner.map(ToString::to_string),
            ..Default::default()
        }
    }

    /// The reported fail-open: `agentKey: ""` and `agentKey: "   "` must be REJECTED, not treated
    /// as "target omitted". An empty string becomes a real `agent_key` in `task_create_op`, so
    /// passing it through makes `creator_id` / `current_owner` fallback semantics unpredictable.
    #[tokio::test]
    async fn external_gate_rejects_empty_and_whitespace_agent_key() {
        let (rt, dir) = isolated_runtime();
        for raw in ["", "   ", "\t", "\n  "] {
            let err = rt
                .create_task(input_with_target(Some(raw), None), false, CreateTrustLevel::External)
                .expect_err("empty/whitespace target must be rejected, never fail open");
            let msg = err.to_string();
            assert!(
                matches!(
                    err,
                    KernelError::InboundRoleForbidden { ref target, .. } if target == raw
                ),
                "rejection must be the typed InboundRoleForbidden variant, got: {msg}"
            );
            assert!(
                msg.contains(&ha_types::AgentKeyParseReason::Empty.to_string()),
                "rejection must carry the parser's own Empty reason text, got: {msg}"
            );
            assert!(
                rt.read_state().tasks.is_empty(),
                "rejected external create must not persist any task (raw={raw:?})"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `initial_owner` is the documented fallback target, so the same fail-closed rule applies
    /// when only `initial_owner` carries the empty value.
    #[tokio::test]
    async fn external_gate_rejects_empty_initial_owner_fallback() {
        let (rt, dir) = isolated_runtime();
        let err = rt
            .create_task(
                input_with_target(None, Some("  ")),
                false,
                CreateTrustLevel::External,
            )
            .expect_err("empty initial_owner fallback must be rejected");
        assert!(matches!(
            err,
            KernelError::InboundRoleForbidden { .. }
        ));
        assert!(rt.read_state().tasks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `None` / `None` is the ONLY allowed bypass: it is genuinely "target omitted" and keeps the
    /// pre-existing default-CEO creation semantics.
    #[tokio::test]
    async fn external_gate_allows_omitted_target_only() {
        let (rt, dir) = isolated_runtime();
        let created = rt
            .create_task(input_with_target(None, None), false, CreateTrustLevel::External)
            .expect("omitted target keeps the default CEO semantics");
        assert!(rt.read_state().tasks.contains_key(&created.snapshot.task_id));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// External callers may only address `<project>:explicit` and `global:ceo`.
    #[tokio::test]
    async fn external_gate_allows_only_explicit_and_ceo_roles() {
        let (rt, dir) = isolated_runtime();
        for ok_target in ["p1:explicit", "global:ceo"] {
            rt.create_task(
                input_with_target(Some(ok_target), None),
                false,
                CreateTrustLevel::External,
            )
            .unwrap_or_else(|e| panic!("{ok_target} must be allowed for external callers: {e}"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Blocking #1: the gate must validate the SAME object that actually executes.
    ///
    /// `task_create_op` computes `current_owner = initial_owner.or(agent_key)` and `turn_loop` takes
    /// `current_owner` as the execution holder, so `initial_owner` wins over `agent_key`. A guard
    /// that only inspects `agent_key` therefore lets `agent_key="p1:explicit"` +
    /// `initial_owner="p1:implicit"` through while the internal `implicit` role actually executes.
    /// Both fields are validated independently, so either direction is rejected.
    #[tokio::test]
    async fn external_gate_rejects_either_field_targeting_internal_role() {
        let (rt, dir) = isolated_runtime();
        for (agent_key, initial_owner) in [
            // agent_key looks external, but initial_owner silently wins the executor slot
            (Some("p1:explicit"), Some("p1:implicit")),
            // the reverse direction must not be treated as "agent_key is the only target"
            (Some("p1:implicit"), Some("p1:explicit")),
            // internal role smuggled through either single field
            (None, Some("p1:implicit")),
            (Some("p1:implicit"), None),
            // memory / patrol must be equally unreachable from either field
            (Some("p1:explicit"), Some("p1:memory")),
            (Some("p1:explicit"), Some("p1:patrol")),
            // malformed / empty value on the secondary field must not be ignored either
            (Some("p1:explicit"), Some("")),
            (Some("p1:explicit"), Some("   ")),
            (Some("p1:explicit"), Some("p1:")),
            (Some("p1:explicit"), Some(":explicit")),
            (Some("p1:explicit"), Some("a:b:c")),
            (Some("p1:explicit"), Some("p1:Explicit")),
        ] {
            match rt.create_task(
                input_with_target(agent_key, initial_owner),
                false,
                CreateTrustLevel::External,
            ) {
                Err(e) => assert!(
                    matches!(e, KernelError::InboundRoleForbidden { .. }),
                    "agent_key={agent_key:?} initial_owner={initial_owner:?}: \
                     rejection must be typed InboundRoleForbidden, got {e}"
                ),
                Ok(_) => panic!(
                    "agent_key={agent_key:?} initial_owner={initial_owner:?} must be rejected: \
                     both target fields decide who actually executes"
                ),
            }
        }
        assert!(
            rt.read_state().tasks.is_empty(),
            "no rejected multi-field target may persist a task"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The mirror case: when BOTH fields name an allowed external target, creation must succeed —
    /// the per-field validation must not degenerate into "any second field is suspicious".
    #[tokio::test]
    async fn external_gate_allows_both_fields_when_both_are_external() {
        let (rt, dir) = isolated_runtime();
        rt.create_task(
            input_with_target(Some("p1:explicit"), Some("p1:explicit")),
            false,
            CreateTrustLevel::External,
        )
        .expect("both fields naming p1:explicit is a legal external target");
        rt.create_task(
            input_with_target(Some("global:ceo"), Some("global:ceo")),
            false,
            CreateTrustLevel::External,
        )
        .expect("both fields naming global:ceo is a legal external target");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Blocking #2: the cross-project encapsulation redline puts CEO at `global:ceo` only, so a
    /// `<project>:ceo` target must be rejected — while the legacy `gp-mvp:ceo` alias (normalized
    /// to `global:ceo` by the canonical parser) stays legal.
    #[tokio::test]
    async fn external_gate_rejects_project_scoped_ceo() {
        let (rt, dir) = isolated_runtime();
        for project_ceo in ["proj-x:ceo", "p1:ceo"] {
            match rt.create_task(
                input_with_target(Some(project_ceo), None),
                false,
                CreateTrustLevel::External,
            ) {
                Err(e) => {
                    assert!(
                        matches!(e, KernelError::InboundRoleForbidden { .. }),
                        "{project_ceo}: must be typed InboundRoleForbidden, got {e}"
                    );
                }
                Ok(_) => panic!("{project_ceo} must be rejected: CEO granularity is global:ceo only"),
            }
        }
        assert!(rt.read_state().tasks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `gp-mvp:ceo` and `global:ceo` both resolve to the global CEO and stay allowed.
    #[tokio::test]
    async fn external_gate_allows_global_ceo_aliases() {
        let (rt, dir) = isolated_runtime();
        for ok_ceo in ["global:ceo", "gp-mvp:ceo"] {
            rt.create_task(
                input_with_target(Some(ok_ceo), None),
                false,
                CreateTrustLevel::External,
            )
            .unwrap_or_else(|e| panic!("{ok_ceo} must be allowed for external callers: {e}"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Surrounding whitespace around an otherwise canonical key is normalized by
    /// `ha_types::parse_canonical_agent_key` (it trims by design), so `" p1:explicit "` is a legal
    /// external target. This pins that intentional behaviour so a future trim removal is caught.
    #[tokio::test]
    async fn external_gate_normalizes_surrounding_whitespace() {
        let (rt, dir) = isolated_runtime();
        rt.create_task(
            input_with_target(Some("  p1:explicit  "), None),
            false,
            CreateTrustLevel::External,
        )
        .expect("surrounding whitespace is trimmed by the canonical parser");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every non-conforming or internal-execution target is rejected fail-closed.
    #[tokio::test]
    async fn external_gate_rejects_non_explicit_targets() {
        let (rt, dir) = isolated_runtime();
        let rejected = [
            // bare aliases (no colon)
            "implicit",
            "memory",
            "worker",
            "ceo",
            // internal execution roles
            "p1:implicit",
            "p1:memory",
            "p1:patrol",
            // unknown / mis-cased roles
            "p1:worker",
            "p1:unknown",
            "p1:Implicit",
            "p1:EXPLICIT",
            // malformed shapes
            "p1:",
            ":explicit",
            "p1:explicit:extra",
            "p1::explicit",
            "p1:explicit\u{3000}garbage",
        ];
        for raw in rejected {
            match rt.create_task(
                input_with_target(Some(raw), None),
                false,
                CreateTrustLevel::External,
            ) {
                Err(e) => assert!(
                    matches!(e, KernelError::InboundRoleForbidden { .. }),
                    "{raw}: rejection must be the typed InboundRoleForbidden variant, got {e}"
                ),
                Ok(_) => panic!("{raw} must be rejected by the external inbound gate"),
            }
        }
        assert!(
            rt.read_state().tasks.is_empty(),
            "no rejected external target may persist a task"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Blocking #3: the rejection `reason` must be a direct projection of
    /// `AgentKeyParseError.reason` — the gate must not carry a second, hand-rolled shape
    /// classifier (the removed `raw_target.trim().is_empty()` branch). Each malformed shape is
    /// first classified by the canonical parser, so the reason text tracks the parser's own enum.
    #[tokio::test]
    async fn external_gate_projects_parser_reason_for_malformed_shapes() {
        let (rt, dir) = isolated_runtime();
        let cases: [(&str, ha_types::AgentKeyParseReason); 6] = [
            ("", ha_types::AgentKeyParseReason::Empty),
            ("   ", ha_types::AgentKeyParseReason::Empty),
            ("p:", ha_types::AgentKeyParseReason::EmptyRoleSegment),
            (":explicit", ha_types::AgentKeyParseReason::EmptyProjectSegment),
            ("a:b:c", ha_types::AgentKeyParseReason::ExtraSeparator),
            ("p:Explicit", ha_types::AgentKeyParseReason::UnknownRoleSegment),
        ];
        for (raw, reason) in cases {
            let err = match rt.create_task(
                input_with_target(Some(raw), None),
                false,
                CreateTrustLevel::External,
            ) {
                Err(e) => e,
                Ok(_) => panic!("{raw:?} must be rejected by the external gate"),
            };
            let KernelError::InboundRoleForbidden { target, reason: msg } = err else {
                panic!("{raw:?}: must be typed InboundRoleForbidden");
            };
            assert_eq!(target, raw, "rejection must carry the offending target verbatim");
            // The message is the parser reason's own text, proving a single source of truth.
            assert!(
                msg.contains(&reason.to_string()),
                "{raw:?}: rejection reason must be projected from AgentKeyParseReason::{reason:?} \
                 (`{}`), got {msg:?}",
                reason
            );
        }
        assert!(rt.read_state().tasks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Blocking #5: the only bypass is genuinely "target omitted" (`None` on both fields), and the
    /// plain external `explicit` target stays allowed.
    #[tokio::test]
    async fn external_gate_allows_omitted_or_explicit_target() {
        let (rt, dir) = isolated_runtime();
        rt.create_task(input_with_target(None, None), false, CreateTrustLevel::External)
            .expect("both fields omitted keeps the default CEO semantics");
        rt.create_task(
            input_with_target(Some("p:explicit"), None),
            false,
            CreateTrustLevel::External,
        )
        .expect("p:explicit is an allowed external target");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Internal autonomous components keep their pre-existing freedom: `:implicit` targets stay
    /// legal so memory / watchdog / patrol / ticket orchestration is never falsely killed.
    #[tokio::test]
    async fn internal_trust_does_not_check_target_role() {
        let (rt, dir) = isolated_runtime();
        rt.create_task(
            input_with_target(Some("p1:implicit"), None),
            false,
            CreateTrustLevel::Internal,
        )
        .expect("internal orchestration must be able to target :implicit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression test: internal task creation with bare `:implicit` + valid `project_id` MUST
    /// normalize to `<project_id>:implicit` so usage stats and prompt_cache_key never fall into
    /// empty `未归属项目`.
    #[tokio::test]
    async fn internal_create_normalizes_bare_colon_agent_key_using_project_id() {
        let (rt, dir) = isolated_runtime();
        let mut inp = input_with_target(Some(":implicit"), Some(":implicit"));
        inp.project_id = Some("proj-demo".into());
        let created = rt
            .create_task(inp, false, CreateTrustLevel::Internal)
            .expect("internal create should normalize :implicit");
        assert_eq!(
            created.snapshot.agent_key.as_deref(),
            Some("proj-demo:implicit")
        );
        assert_eq!(
            created.snapshot.current_owner.as_deref(),
            Some("proj-demo:implicit")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression test: an internal `:implicit` task escalated (`Blocked`) to `:explicit` must
    /// NEVER lose its `pending_approval` on `reuse_or_reopen_session` AND projection fallback
    /// must NEVER fabricate `requires_human = true` when `current_owner` is `:explicit`.
    #[tokio::test]
    async fn blocked_implicit_task_never_fabricates_human_approval_or_wipes_pending_approval() {
        let (rt, dir) = isolated_runtime();
        let ws = rt.create_workspace("DemoProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let implicit_key = format!("{proj_id}:implicit");
        let explicit_key = format!("{proj_id}:explicit");

        let mut inp = input_with_target(Some(&implicit_key), Some(&implicit_key));
        inp.project_id = Some(proj_id.clone());
        inp.creator_id = Some(explicit_key.clone());
        inp.ticket_id = Some("tkt-demo-0042".into());
        let created = rt
            .create_task(inp, false, CreateTrustLevel::Internal)
            .expect("create implicit task");
        let tid = created.snapshot.task_id.clone();

        // Escalate via agent-to-agent `ask.agent` -> Blocked, current_owner = explicit, requires_human = false
        let blocked = rt
            .escalate_task_agent_ask(&tid, "内部方案阻塞，请显式 Manager 协调", &[], &implicit_key)
            .expect("escalate agent ask");
        let ap_before = blocked.snapshot.pending_approval.clone().expect("pending_approval set");
        assert!(!ap_before.requires_human);
        assert_eq!(ap_before.current_approver, explicit_key);

        // Reusing the blocked implicit session MUST NOT wipe `pending_approval` via `task.input`
        let reused = rt
            .reuse_or_reopen_session(
                &tid,
                TaskStatus::Blocked,
                false,
                "repeat dispatch",
                "should not wipe approval",
                Some("tkt-demo-0042"),
                &[],
                "复用/唤醒隐式 Session",
                "ticket_wakeup",
            )
            .expect("reuse blocked session");
        let ap_after = reused.snapshot.pending_approval.expect("pending_approval preserved");
        assert_eq!(ap_after.approval_id, ap_before.approval_id);
        assert!(!ap_after.requires_human);

        // Passive Projection Invariant: if a snapshot has `status == Blocked` and
        // `pending_approval == None`, read-only projection MUST NEVER fabricate a synthetic
        // `PendingApproval` or mark it as requiring human approval.
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = st.tasks.get_mut(&tid) {
                s.pending_approval = None;
                s.current_owner = Some(explicit_key.clone());
                s.status = TaskStatus::Blocked;
                s.waiting_question = Some("stale question without approval".into());
            }
        }
        let proj = rt.get_task(&tid).expect("get projected task");
        assert!(
            proj.snapshot.pending_approval.is_none(),
            "read-only projection MUST NEVER fabricate a synthetic PendingApproval"
        );
        assert!(
            !KernelRuntime::is_human_approval_required(&proj.snapshot),
            "task without explicit PendingApproval must NEVER require human approval"
        );

        // Passive Escalation Invariant: `approval.escalate` on a task with `pending_approval == None`
        // MUST fail explicitly rather than fabricating a new PendingApproval.
        let esc_err = rt
            .resolve_task_approval(
                &tid,
                "escalate",
                &explicit_key,
                Some("try escalate missing approval"),
                ha_types::ApprovalChannel::Agent,
            )
            .await;
        assert!(
            esc_err.is_err(),
            "approval.escalate without existing PendingApproval must fail explicitly"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ask_and_permission_tools_reject_empty_caller_input_without_default_text() {
        let (rt, dir) = isolated_runtime();
        let ws = rt.create_workspace("PassiveProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = format!("{proj_id}:explicit");
        let implicit_key = format!("{proj_id}:implicit");

        let mut exp_in = input_with_target(Some(&explicit_key), Some(&explicit_key));
        exp_in.project_id = Some(proj_id.clone());
        exp_in.creator_id = Some("user".into());
        let exp_task = rt
            .create_task(exp_in, false, CreateTrustLevel::Internal)
            .expect("create explicit task");

        let ask_empty = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: "c-ask-empty".into(),
                    name: "ask.user".into(),
                    arguments: Default::default(),
                },
                &[],
            )
            .await
            .expect("ask.user tool result");
        assert!(
            !ask_empty.ok,
            "ask.user with missing question must fail instead of fabricating default prose"
        );

        let perm_empty = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "c-perm-empty".into(),
                    name: "permission.request".into(),
                    arguments: Default::default(),
                },
                &[],
            )
            .await
            .expect("permission.request tool result");
        assert!(
            !perm_empty.ok,
            "permission.request with missing reason must fail instead of fabricating default prose"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
