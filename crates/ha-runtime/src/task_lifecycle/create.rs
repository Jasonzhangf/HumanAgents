use super::*;

/// 任务创建入站信任级别（`BUG-0025`）。
///
/// 唯一任务创建入口 [`KernelRuntime::create_task`] 要求调用方**显式声明**自己来自哪一侧信任
/// 边界，把「是否外部」从注释约定升级为类型系统强制：
/// - [`CreateTrustLevel::External`]：外部信任边界（HTTP / ACP / CLI 等非受信调用者）。运行时
///   据此只放行显式主入口与全局协调入口目标，禁止直接创建内部执行角色任务。
/// - [`CreateTrustLevel::Internal`]：项目内部受信自治组件（memory / watchdog / patrol / tickets /
///   dispatch / intake 等）。其目标由内部编排规则约束（跨项目红线在 `dispatch/task/create.rs`
///   已先行校验）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateTrustLevel {
    External,
    Internal,
}

fn describe_parse_reason(reason: ha_types::AgentKeyParseReason) -> String {
    reason.to_string()
}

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
            reason: format!(
                "{field}：外部入口仅允许项目显式主角色与 {} 目标",
                ha_types::DEFAULT_CEO_AGENT_KEY
            ),
        });
    }
    if canonical.role == ConsoleAgentRole::Ceo && !canonical.is_global {
        return Err(KernelError::InboundRoleForbidden {
            target: raw_target.to_string(),
            reason: format!(
                "{field}：ceo 目标必须是全局作用域 {}，禁止项目级寻址",
                ha_types::DEFAULT_CEO_AGENT_KEY
            ),
        });
    }
    Ok(())
}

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

    /// Transitions an already-persisted `Created` task (`tasks/<tid>/journal.jsonl`) into a formal
    /// persisted terminal `(TaskStatus::Failed, Some(TaskStage::Closed))` state (`TaskLifecycleState::ClosedOther`)
    /// when a post-create dispatch step (such as inbound Ticket binding or `task.queued` persistence)
    /// fails. NEVER deletes `task_id` from `st.tasks` to fake a rollback, guaranteeing 1-to-1
    /// consistency between pre-restart memory state and post-restart journal reconstruction.
    pub(crate) fn abort_persisted_created_task(
        &self,
        task_id: &str,
        closed_by: &str,
        error_code: &str,
        reason: &str,
    ) -> Result<TaskSnapshot, String> {
        let jpath = self.store.journal_path(task_id);
        let mut fail_data = BTreeMap::new();
        fail_data.insert("code".into(), Value::String(error_code.to_string()));
        fail_data.insert("message".into(), Value::String(reason.to_string()));
        fail_data.insert("retryable".into(), Value::Bool(false));
        if let Err(io_err) = self.store.append(&jpath, "task.failed", fail_data) {
            if let Some(actual_on_disk) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), actual_on_disk);
            }
            return Err(io_err.to_string());
        }

        let mut close_data = BTreeMap::new();
        close_data.insert("outcome".into(), Value::String("failed".into()));
        close_data.insert("closedBy".into(), Value::String(closed_by.to_string()));
        close_data.insert("summary".into(), Value::String(reason.to_string()));
        if let Err(io_err) = self.store.append(&jpath, "task.closed", close_data) {
            if let Some(actual_on_disk) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), actual_on_disk);
            }
            return Err(io_err.to_string());
        }

        let rebuilt = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| format!("无法从磁盘重建失败收口任务快照：{task_id}"))?;
        self.write_state()
            .tasks
            .insert(task_id.to_string(), rebuilt.clone());
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "closed": true, "outcome": "failed" }),
        );
        Ok(rebuilt)
    }

    /// Persists `"task.queued"` with checked I/O (never swallowing `store.append` failures) before
    /// exposing `task_id` in `st.queue`. If `"task.queued"` cannot be persisted, formally transitions
    /// the persisted `Created` task to `(Failed, Closed)` (or preserves actual `Created` snapshot in
    /// RAM + disk with an explicit recovery error if the journal itself is unwritable).
    pub(crate) fn enqueue_created_task_verified(
        self: &Arc<Self>,
        task_id: &str,
        abort_actor: &str,
    ) -> Result<(), KernelError> {
        let should_drain = {
            let mut st = self.write_state();
            let Some(snap) = st.tasks.get(task_id).cloned() else {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            };
            if st.active.contains(task_id) {
                false
            } else if st.queue.iter().any(|id| id == task_id) {
                true
            } else {
                let is_paused = Self::is_task_inference_paused_in_state(&st, &snap);
                if is_paused {
                    // Legitimately paused project/agent keeps task in `Created` until resumed.
                    false
                } else {
                    if let Err(fsm_err) = ha_operators::fsm::evaluate_task_transition(
                        &snap,
                        ha_operators::fsm::TaskOp::Enqueue,
                        &ha_operators::fsm::TaskOpContext {
                            is_paused: false,
                            ..Default::default()
                        },
                    ) {
                        drop(st);
                        let reason = format!("任务入队状态机拒绝：{fsm_err}");
                        return match self.abort_persisted_created_task(
                            task_id,
                            abort_actor,
                            "dispatch_enqueue_rejected",
                            &reason,
                        ) {
                            Ok(_) => Err(KernelError::Invalid(format!(
                                "派发入队状态校验失败（{fsm_err}）；已落盘任务 `{task_id}` 已正式收敛为 Failed+Closed。"
                            ))),
                            Err(comp_err) => Err(KernelError::Invalid(format!(
                                "派发入队状态校验失败（{fsm_err}），且任务 `{task_id}` 终态失败落盘亦失败（{comp_err}）；任务 `{task_id}` 仍保留在磁盘与内存快照中待恢复，严禁视为已回滚。"
                            ))),
                        };
                    }
                    if let Err(io_err) = self.store.append(
                        &self.store.journal_path(task_id),
                        "task.queued",
                        BTreeMap::new(),
                    ) {
                        drop(st);
                        let reason = format!("写入 task.queued 失败：{io_err}");
                        return match self.abort_persisted_created_task(
                            task_id,
                            abort_actor,
                            "dispatch_enqueue_io_failed",
                            &reason,
                        ) {
                            Ok(_) => Err(KernelError::Invalid(format!(
                                "派发入队持久化失败（{io_err}）；已落盘任务 `{task_id}` 已正式收敛为 Failed+Closed。"
                            ))),
                            Err(comp_err) => Err(KernelError::Invalid(format!(
                                "派发入队持久化失败（{io_err}），且任务 `{task_id}` 终态失败落盘亦失败（{comp_err}）；任务 `{task_id}` 仍以 Created 保留在磁盘与内存快照中待恢复，严禁伪造已回滚。"
                            ))),
                        };
                    }
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                        st.tasks.insert(task_id.to_string(), rebuilt);
                    }
                    st.queue.push_back(task_id.to_string());
                    true
                }
            }
        };
        if should_drain {
            self.drain_queue();
        }
        Ok(())
    }

    /// Helper to reopen (if closed/stopped/yielded) and deliver new input into an existing session.
    #[cfg_attr(not(test), allow(dead_code))]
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
        self.reuse_or_reopen_session_with_delivery_id(
            existing_tid,
            existing_status,
            existing_closed,
            title,
            directive,
            ticket_id,
            images,
            banner_tag,
            input_source,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reuse_or_reopen_session_with_delivery_id(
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
        delivery_event_id: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        // Authoritative folded single-consumption guard (zero history-window limit):
        // checks `TaskSnapshot.consumed_delivery_ids` folded directly from `task.created` / `task.input`.
        if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
            let already_consumed = self
                .read_state()
                .tasks
                .get(existing_tid)
                .is_some_and(|s| s.consumed_delivery_ids.iter().any(|x| x == eid));
            if already_consumed {
                return self
                    .get_task(existing_tid)
                    .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()));
            }
        }

        let spec = ha_operators::fsm::classify_task_input_source(
            Some(input_source),
            input_source == "steer",
            input_source == "answer",
        )?;
        // Never append `task.input` onto a task currently `Blocked` or `Waiting` on an active
        // approval/ask — `task.input` clears `pending_approval` without unblocking the task.
        // For a shared control-plane Main Session (`Explicit` / `CEO`), durably park the incoming
        // directive/ticket in Priority Inbox (`AgentInbox`) and propagate any persistence failure.
        let waits_for_approval = self.read_state().tasks.get(existing_tid)
            .is_some_and(ha_operators::fsm::task_fsm_op::task_waits_for_approval);
        if !existing_closed && waits_for_approval {
            let parked_target = {
                let st = self.read_state();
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
                let dedupe = delivery_event_id
                    .map(ToString::to_string)
                    .or_else(|| {
                        ticket_id
                            .filter(|s| !s.trim().is_empty())
                            .map(|tkt| format!("parked_ticket:{target_ak}:{tkt}"))
                    })
                    .or_else(|| Some(format!("parked_input:{target_ak}:{}", title.trim())));
                self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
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
                })?;
            }
            return self
                .get_task(existing_tid)
                .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()));
        }

        let mut was_reopened = false;
        let coalesced_note = format!("[{banner_tag} · {title}]\n{directive}");
        if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
            // Race-free single consumption serialized by `JsonlStore::cas_task_transition`
            // (reusing the store's per-journal path lock + `ownerEpoch` CAS with zero extra locks):
            // at most ONE concurrent caller wins the CAS and writes `task.input` + `deliveryEventId`,
            // while all concurrent redeliveries observe `consumed_delivery_ids` after CasConflict
            // and return idempotently without duplicate `task.input` or `task.reopened` entries.
            let mut won_cas = false;
            for _ in 0..16 {
                let Some(latest) = self.store.rebuild_task_snapshot(existing_tid) else {
                    return Err(KernelError::UnknownTask(existing_tid.to_string()));
                };
                if latest.consumed_delivery_ids.iter().any(|x| x == eid) {
                    self.write_state()
                        .tasks
                        .insert(existing_tid.to_string(), latest);
                    return self
                        .get_task(existing_tid)
                        .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()));
                }
                let expected_ep = latest.owner_epoch;
                let note_c = coalesced_note.clone();
                let src_c: &'static str = spec.source;
                let is_human_c = spec.is_human_origin;
                let raw_c = directive.trim().to_string();
                let eid_c = eid.to_string();
                let imgs_val = (!images.is_empty())
                    .then(|| serde_json::to_value(images).ok())
                    .flatten();
                match self.store.cas_task_transition(
                    existing_tid,
                    expected_ep,
                    "task.input",
                    move |_, _| {
                        let mut inp = BTreeMap::new();
                        inp.insert("text".into(), Value::String(note_c));
                        inp.insert("source".into(), Value::String(src_c.to_string()));
                        inp.insert("isHumanOrigin".into(), Value::Bool(is_human_c));
                        if src_c == "steer" {
                            inp.insert("isSteer".into(), Value::Bool(true));
                        } else if src_c == "answer" {
                            inp.insert("isAnswer".into(), Value::Bool(true));
                        }
                        if !raw_c.is_empty() {
                            inp.insert("rawUserText".into(), Value::String(raw_c));
                        }
                        if let Some(iv) = imgs_val {
                            inp.insert("images".into(), iv);
                        }
                        inp.insert("deliveryEventId".into(), Value::String(eid_c));
                        inp
                    },
                ) {
                    Ok((_, snap_after_input)) => {
                        let need_reopen = snap_after_input.stage == Some(TaskStage::Closed)
                            || matches!(
                                snap_after_input.status,
                                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                            );
                        self.write_state()
                            .tasks
                            .insert(existing_tid.to_string(), snap_after_input);
                        if need_reopen {
                            was_reopened = true;
                            let mut reopen_data = BTreeMap::new();
                            reopen_data
                                .insert("reason".into(), Value::String(banner_tag.to_string()));
                            self.store.append(
                                &self.store.journal_path(existing_tid),
                                "task.reopened",
                                reopen_data,
                            )?;
                        }
                        won_cas = true;
                        break;
                    }
                    Err(KernelError::CasConflict { .. }) => continue,
                    Err(err) => return Err(err),
                }
            }
            if !won_cas {
                if let Some(latest) = self.store.rebuild_task_snapshot(existing_tid) {
                    if latest.consumed_delivery_ids.iter().any(|x| x == eid) {
                        self.write_state()
                            .tasks
                            .insert(existing_tid.to_string(), latest);
                        return self
                            .get_task(existing_tid)
                            .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()));
                    }
                }
                return Err(KernelError::Invalid(format!(
                    "并发交付事件 CAS 竞争超限：{existing_tid} ({eid})"
                )));
            }
        } else {
            if existing_closed
                || matches!(
                    existing_status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                )
            {
                was_reopened = true;
                let mut reopen_data = BTreeMap::new();
                reopen_data.insert("reason".into(), Value::String(banner_tag.to_string()));
                self.store.append(
                    &self.store.journal_path(existing_tid),
                    "task.reopened",
                    reopen_data,
                )?;
            }
            self.record_task_input_with_delivery_id(
                existing_tid,
                &coalesced_note,
                input_source,
                Some(directive),
                images,
                false,
                None,
            )?;
        }

        let mut meta_upd = BTreeMap::new();
        if let Some(incoming_tkt) = ticket_id.filter(|s| !s.trim().is_empty()) {
            let existing_bound = self
                .read_state()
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
                meta_upd.insert("ticketId".into(), Value::String(incoming_tkt.to_string()));
            }
        }
        if was_reopened
            && spec.is_human_origin
            && self
                .read_state()
                .tasks
                .get(existing_tid)
                .is_some_and(Self::is_shared_main_session_task)
        {
            let clean_title = title.trim();
            if !clean_title.is_empty() && clean_title != "新任务" {
                meta_upd.insert("title".into(), Value::String(clean_title.to_string()));
            }
            let clean_dir = directive.trim();
            if !clean_dir.is_empty() {
                meta_upd.insert("directive".into(), Value::String(clean_dir.to_string()));
            }
        }
        if !meta_upd.is_empty() {
            self.store.append(
                &self.store.journal_path(existing_tid),
                "task.updated",
                meta_upd,
            )?;
        }

        let prev_was_human = self
            .read_state()
            .tasks
            .get(existing_tid)
            .map(|t| t.last_input_is_human_origin)
            .unwrap_or(false);
        let incoming_is_human = spec.is_human_origin;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(existing_tid) {
            self.write_state()
                .tasks
                .insert(existing_tid.to_string(), rebuilt);
        }
        if !waits_for_approval {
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
                self.enqueue(existing_tid)?;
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
                        if inp.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
                            if let Some(parent_id) = inp.parent_task_id.as_deref() {
                                let parent = self.store.rebuild_task_snapshot(parent_id)
                                    .ok_or_else(|| format!("Reviewer parent task `{parent_id}` is unavailable"))?;
                                if matches!(
                                    parent.task_kind,
                                    Some(
                                        ha_types::TaskKind::Coding
                                            | ha_types::TaskKind::Debug
                                            | ha_types::TaskKind::Work
                                    )
                                ) {
                                    inp.reviewed_delivery_version = Some(parent.delivery_version);
                                }
                            } else if matches!(
                                inp.task_kind,
                                Some(
                                    ha_types::TaskKind::Coding
                                        | ha_types::TaskKind::Debug
                                        | ha_types::TaskKind::Work
                                )
                            ) {
                                return Err("independent engineering Reviewer task requires a parent task".into());
                            }
                        }
                        // Pre-allocate deterministic candidate task_id and normalize bare `:role`
                        // keys BEFORE any session reuse or disk write so all wait-graph, lineage,
                        // and authority checks fail closed with zero side effects.
                        let candidate_tid = inp
                            .task_id
                            .clone()
                            .unwrap_or_else(|| {
                                format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
                            });
                        inp.task_id = Some(candidate_tid.clone());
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
                        }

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
                                    || ha_types::is_design_agent_key(eff_holder);
                            if let Err(msg) = ha_operators::fsm::validate_write_scope_authority(
                                eff_holder,
                                inp.subagent_role,
                                is_design,
                                &inp.write_scope,
                            ) {
                                ctx.rejection = Some(KernelError::Invalid(msg));
                                return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                            }
                        }

                        // Pre-write Unified Wait-For Graph & Parent Lineage Admission:
                        // rejects mutual wait cycles (`depends_on`, `queue` order, and `parent -> child`),
                        // closed/terminal parents, derivation depth overflow, and active-children overflow
                        // BEFORE `RouteSession` or `PersistAndRegisterWorktree`.
                        {
                            let st = self.read_state();
                            if let Err(msg) =
                                ha_operators::dag_sched_op::validate_task_wait_graph_admission(
                                    &candidate_tid,
                                    inp.parent_task_id.as_deref(),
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

                        Ok(Some(ha_operators::fsm::TaskCreateBranch::Next))
                    }
                    ha_operators::fsm::TaskCreateNode::RouteSession => {
                        let inp = ctx.input.as_ref().expect("input present");
                        // Tasks with explicit `depends_on` MUST persist as dedicated waiting tasks
                        // rather than reusing an already-live session that would drop dependencies.
                        if auto_dispatch && inp.subagent_role.is_none() && inp.depends_on.is_empty() {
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
                                    .map(ha_types::default_explicit_agent_for_project)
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
                                    let st = self.read_state();
                                    let is_for_target = |t: &&TaskSnapshot| {
                                        !t.archived
                                            && t.agent_key.as_deref() == Some(target_key)
                                            && target_proj
                                                .map(|p| t.project_id.as_deref() == Some(p))
                                                .unwrap_or(true)
                                    };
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
                                    let delivery_eid = ha_operators::fsm::dispatch_policy_op::resolve_collab_delivery_event_id(
                                        inp.delivery_event_id.as_deref(),
                                        reuse_src,
                                        inp.dispatch_purpose.as_ref(),
                                    );
                                    match self.reuse_or_reopen_session_with_delivery_id(
                                        &existing_tid,
                                        existing_status,
                                        existing_closed,
                                        &inp.title,
                                        &inp.directive,
                                        inp.ticket_id.as_deref(),
                                        &inp.images,
                                        "复用唯一显式主 Session",
                                        reuse_src,
                                        delivery_eid.as_deref(),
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
                                    let st = self.read_state();
                                    let same_implicit = |t: &&TaskSnapshot| {
                                        !t.archived
                                            && t.subagent_role.is_none()
                                            && t.agent_key.as_deref() == Some(target_key)
                                            && !ha_operators::fsm::task_fsm_op::task_waits_for_approval(t)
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
                                                            authorized_restart: t.status == TaskStatus::Stopped
                                                                && t.creator_id == inp.creator_id
                                                                && inp.creator_id.as_deref() == Some(
                                                                    ha_types::default_explicit_agent_for_project(
                                                                        target_proj.unwrap_or("")
                                                                    ).as_str())
                                                                && inp.delivery_event_id.is_none()
                                                                && inp.dispatch_purpose.is_none()
                                                                && self.get_structured_ticket(tkt).is_some_and(|ticket|
                                                                    ticket.project_id == target_proj.unwrap_or("")
                                                                        && matches!(ticket.status,
                                                                            ha_types::TicketStatus::Open
                                                                            | ha_types::TicketStatus::Triaged
                                                                            | ha_types::TicketStatus::InProgress)),
                                                            kind_mismatch: inp.task_kind.is_some()
                                                                && t.task_kind.is_some()
                                                                && t.task_kind != inp.task_kind,
                                                            parent_mismatch: t
                                                                .parent_task_id
                                                                .is_some()
                                                                && t.parent_task_id
                                                                    != inp.parent_task_id,
                                                        },
                                                    ) == ha_operators::fsm::TaskTicketReuseAction::ReuseExisting
                                            })
                                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                                    });
                                    let by_open_same_title = if by_ticket.is_none()
                                        && inp.ticket_id.is_none()
                                        && !norm_title.is_empty()
                                    {
                                        st.tasks
                                            .values()
                                            .filter(|t| {
                                                same_implicit(t)
                                                    && t.stage != Some(TaskStage::Closed)
                                                    && t.parent_task_id == inp.parent_task_id
                                                    && t.title.trim().to_lowercase() == norm_title
                                            })
                                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                                    } else {
                                        None
                                    };
                                    by_ticket.or(by_open_same_title).map(|t| {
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
                                    let delivery_eid = ha_operators::fsm::dispatch_policy_op::resolve_collab_delivery_event_id(
                                        inp.delivery_event_id.as_deref(),
                                        reuse_src,
                                        inp.dispatch_purpose.as_ref(),
                                    );
                                    match self.reuse_or_reopen_session_with_delivery_id(
                                        &existing_tid,
                                        existing_status,
                                        existing_closed,
                                        &inp.title,
                                        &inp.directive,
                                        inp.ticket_id.as_deref(),
                                        &inp.images,
                                        "复用/唤醒隐式 Session",
                                        reuse_src,
                                        delivery_eid.as_deref(),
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
                        let inp = ctx.input.take().expect("input present");
                        if let Some(proj_id) = inp
                            .project_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                        {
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
                        if auto_dispatch {
                            let abort_actor = self
                                .read_state()
                                .tasks
                                .get(tid)
                                .and_then(|s| s.creator_id.clone())
                                .unwrap_or_else(|| "kernel".to_string());
                            if let Err(err) = self.enqueue_created_task_verified(tid, &abort_actor)
                            {
                                ctx.rejection = Some(err);
                                return Ok(Some(ha_operators::fsm::TaskCreateBranch::Rejected));
                            }
                        }
                        self.broadcast_update("task.created", json!({ "taskId": tid }));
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

    #[tokio::test]
    async fn external_gate_allows_omitted_target_only() {
        let (rt, dir) = isolated_runtime();
        let created = rt
            .create_task(input_with_target(None, None), false, CreateTrustLevel::External)
            .expect("omitted target keeps the default CEO semantics");
        assert!(rt.read_state().tasks.contains_key(&created.snapshot.task_id));
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    #[tokio::test]
    async fn external_gate_rejects_either_field_targeting_internal_role() {
        let (rt, dir) = isolated_runtime();
        for (agent_key, initial_owner) in [
            (Some("p1:explicit"), Some("p1:implicit")),
            (Some("p1:implicit"), Some("p1:explicit")),
            (None, Some("p1:implicit")),
            (Some("p1:implicit"), None),
            (Some("p1:explicit"), Some("p1:memory")),
            (Some("p1:explicit"), Some("p1:patrol")),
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

    #[tokio::test]
    async fn external_gate_rejects_non_explicit_targets() {
        let (rt, dir) = isolated_runtime();
        let rejected = [
            "implicit",
            "memory",
            "worker",
            "ceo",
            "p1:implicit",
            "p1:memory",
            "p1:patrol",
            "p1:worker",
            "p1:unknown",
            "p1:Implicit",
            "p1:EXPLICIT",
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

        let blocked = rt
            .escalate_task_agent_ask(&tid, "内部方案阻塞，请显式 Manager 协调", &[], &implicit_key)
            .expect("escalate agent ask");
        let ap_before = blocked.snapshot.pending_approval.clone().expect("pending_approval set");
        assert!(!ap_before.requires_human);
        assert_eq!(ap_before.current_approver, explicit_key);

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

        {
            let mut st = rt.write_state();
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
