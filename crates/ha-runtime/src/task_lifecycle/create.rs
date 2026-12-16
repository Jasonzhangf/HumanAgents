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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionDeliveryWakeMode<'a> {
    /// Standard session delivery: appends `task.reopened` when needed, updates metadata,
    /// and wakes via `pending_requeue` / `enqueue` / `enqueue_without_drain`.
    Enqueue {
        drain_immediately: bool,
        park_on_approval_wait: bool,
    },
    /// Coalesced leader delivery: persists `task.input` and dispatches wake through
    /// `defer_requeue_if_active` / `ensure_delivery_queued` / `drain_queue` /
    /// `reopen_task_by_actor` / `resume_task_by_actor`.
    ActorLifecycle { actor_id: &'a str },
}

pub(crate) struct SessionDeliveryRequest<'a> {
    pub task_id: &'a str,
    pub title: &'a str,
    pub directive: &'a str,
    pub formatted_text: Option<&'a str>,
    pub raw_user_text: Option<&'a str>,
    pub ticket_id: Option<&'a str>,
    pub images: &'a [ImageAttachment],
    pub banner_tag: &'a str,
    pub reopen_reason: &'a str,
    pub input_source: &'a str,
    pub delivery_event_id: Option<&'a str>,
    pub wake_mode: SessionDeliveryWakeMode<'a>,
}

pub(crate) struct SessionDeliveryResult {
    pub task: ProjectedTask,
    pub woke: bool,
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
        _existing_status: TaskStatus,
        _existing_closed: bool,
        title: &str,
        directive: &str,
        ticket_id: Option<&str>,
        images: &[ImageAttachment],
        banner_tag: &str,
        input_source: &str,
        delivery_event_id: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        self.deliver_and_wake_task(SessionDeliveryRequest {
            task_id: existing_tid,
            title,
            directive,
            formatted_text: None,
            raw_user_text: Some(directive),
            ticket_id,
            images,
            banner_tag,
            reopen_reason: banner_tag,
            input_source,
            delivery_event_id,
            wake_mode: SessionDeliveryWakeMode::Enqueue {
                drain_immediately: true,
                park_on_approval_wait: true,
            },
        })
        .map(|res| res.task)
    }

    /// Single authoritative session delivery & wake executor driven by
    /// `ha_operators::task_ops::SESSION_DELIVERY_WAKE_TABLE`.
    pub(crate) fn deliver_and_wake_task(
        self: &Arc<Self>,
        req: SessionDeliveryRequest<'_>,
    ) -> Result<SessionDeliveryResult, KernelError> {
        use ha_operators::task_ops::{
            evaluate_session_delivery_wake_for_snapshot, SessionDeliveryWakeAction,
        };

        let clean_eid = req
            .delivery_event_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let initial_snap = self
            .read_state()
            .tasks
            .get(req.task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
        let already_consumed = clean_eid
            .is_some_and(|eid| initial_snap.consumed_delivery_ids.iter().any(|x| x == eid));
        let is_shared_main = Self::is_shared_main_session_task(&initial_snap);
        let pre_action = evaluate_session_delivery_wake_for_snapshot(
            &initial_snap,
            already_consumed,
            is_shared_main,
        );

        match pre_action {
            SessionDeliveryWakeAction::AlreadyConsumed => {
                let task = self
                    .get_task(req.task_id)
                    .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                return Ok(SessionDeliveryResult { task, woke: false });
            }
            SessionDeliveryWakeAction::ParkInInbox => {
                if matches!(
                    req.wake_mode,
                    SessionDeliveryWakeMode::Enqueue {
                        park_on_approval_wait: true,
                        ..
                    }
                ) {
                    let target_ak = initial_snap
                        .agent_key
                        .clone()
                        .or_else(|| initial_snap.current_owner.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    let dedupe = clean_eid
                        .map(ToString::to_string)
                        .or_else(|| {
                            req.ticket_id
                                .filter(|s| !s.trim().is_empty())
                                .map(|tkt| format!("parked_ticket:{target_ak}:{tkt}"))
                        })
                        .or_else(|| {
                            Some(format!("parked_input:{target_ak}:{}", req.title.trim()))
                        });
                    self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                        target_agent_key: target_ak,
                        project_id: initial_snap.project_id.clone(),
                        category: ha_types::InboxCategory::Task,
                        priority: ha_types::InboxPriority::P1,
                        title: format!("[{}] {}", req.banner_tag, req.title),
                        summary: req.directive.chars().take(600).collect(),
                        source: req.input_source.to_string(),
                        dedupe_key: dedupe,
                        ref_task_id: Some(req.task_id.to_string()),
                        ref_ticket_id: req.ticket_id.map(ToString::to_string),
                    })?;
                    let task = self
                        .get_task(req.task_id)
                        .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                    return Ok(SessionDeliveryResult { task, woke: true });
                }
                let task = self
                    .get_task(req.task_id)
                    .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                return Ok(SessionDeliveryResult { task, woke: false });
            }
            SessionDeliveryWakeAction::SkipApprovalWait => {
                let task = self
                    .get_task(req.task_id)
                    .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                return Ok(SessionDeliveryResult { task, woke: false });
            }
            SessionDeliveryWakeAction::DeferRequeueOrEnqueue
            | SessionDeliveryWakeAction::DrainQueued
            | SessionDeliveryWakeAction::EnqueueCreated
            | SessionDeliveryWakeAction::ResumeOrEnqueue
            | SessionDeliveryWakeAction::ReopenAndEnqueue => {}
        }

        let spec = ha_operators::fsm::classify_task_input_source(
            Some(req.input_source),
            req.input_source == "steer",
            req.input_source == "answer",
        )?;
        let input_text = req
            .formatted_text
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("[{} · {}]\n{}", req.banner_tag, req.title, req.directive));
        let is_enqueue_mode = matches!(req.wake_mode, SessionDeliveryWakeMode::Enqueue { .. });
        let mut was_reopened = false;
        let mut post_action = pre_action;

        if let Some(eid) = clean_eid {
            // Race-free single consumption serialized by `JsonlStore::cas_task_transition`
            // (reusing the store's per-journal path lock + `ownerEpoch` CAS with zero extra locks).
            let mut won_cas = false;
            for _ in 0..16 {
                let Some(latest) = self.store.rebuild_task_snapshot(req.task_id) else {
                    return Err(KernelError::UnknownTask(req.task_id.to_string()));
                };
                if latest.consumed_delivery_ids.iter().any(|x| x == eid) {
                    self.write_state()
                        .tasks
                        .insert(req.task_id.to_string(), latest);
                    let task = self
                        .get_task(req.task_id)
                        .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                    return Ok(SessionDeliveryResult { task, woke: false });
                }
                let expected_ep = latest.owner_epoch;
                let note_c = input_text.clone();
                let src_c: &'static str = spec.source;
                let is_human_c = spec.is_human_origin;
                let raw_c = req
                    .raw_user_text
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let eid_c = eid.to_string();
                let imgs_val = (!req.images.is_empty())
                    .then(|| serde_json::to_value(req.images).ok())
                    .flatten();
                match self.store.cas_task_transition(
                    req.task_id,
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
                        if let Some(raw_text) = raw_c {
                            inp.insert("rawUserText".into(), Value::String(raw_text));
                        }
                        if let Some(iv) = imgs_val {
                            inp.insert("images".into(), iv);
                        }
                        inp.insert("deliveryEventId".into(), Value::String(eid_c));
                        inp
                    },
                ) {
                    Ok((_, snap_after_input)) => {
                        post_action = evaluate_session_delivery_wake_for_snapshot(
                            &snap_after_input,
                            false,
                            is_shared_main,
                        );
                        self.write_state()
                            .tasks
                            .insert(req.task_id.to_string(), snap_after_input);
                        if is_enqueue_mode && post_action.needs_reopen() {
                            was_reopened = true;
                            let mut reopen_data = BTreeMap::new();
                            reopen_data.insert(
                                "reason".into(),
                                Value::String(req.reopen_reason.to_string()),
                            );
                            self.store.append(
                                &self.store.journal_path(req.task_id),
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
                if let Some(latest) = self.store.rebuild_task_snapshot(req.task_id) {
                    if latest.consumed_delivery_ids.iter().any(|x| x == eid) {
                        self.write_state()
                            .tasks
                            .insert(req.task_id.to_string(), latest);
                        let task = self
                            .get_task(req.task_id)
                            .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                        return Ok(SessionDeliveryResult { task, woke: false });
                    }
                }
                return Err(KernelError::Invalid(format!(
                    "并发交付事件 CAS 竞争超限：{} ({eid})",
                    req.task_id
                )));
            }
        } else {
            if is_enqueue_mode && pre_action.needs_reopen() {
                was_reopened = true;
                let mut reopen_data = BTreeMap::new();
                reopen_data.insert("reason".into(), Value::String(req.reopen_reason.to_string()));
                self.store.append(
                    &self.store.journal_path(req.task_id),
                    "task.reopened",
                    reopen_data,
                )?;
            }
            self.record_task_input_with_delivery_id(
                req.task_id,
                &input_text,
                req.input_source,
                req.raw_user_text,
                req.images,
                false,
                None,
            )?;
        }

        if is_enqueue_mode {
            let mut meta_upd = BTreeMap::new();
            if let Some(incoming_tkt) = req.ticket_id.filter(|s| !s.trim().is_empty()) {
                let existing_bound = self
                    .read_state()
                    .tasks
                    .get(req.task_id)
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
            if was_reopened && spec.is_human_origin && is_shared_main {
                let clean_title = req.title.trim();
                if !clean_title.is_empty() && clean_title != "新任务" {
                    meta_upd.insert("title".into(), Value::String(clean_title.to_string()));
                }
                let clean_dir = req.directive.trim();
                if !clean_dir.is_empty() {
                    meta_upd.insert("directive".into(), Value::String(clean_dir.to_string()));
                }
            }
            if !meta_upd.is_empty() {
                self.store.append(
                    &self.store.journal_path(req.task_id),
                    "task.updated",
                    meta_upd,
                )?;
            }
        }

        let prev_was_human = self
            .read_state()
            .tasks
            .get(req.task_id)
            .map(|t| t.last_input_is_human_origin)
            .unwrap_or(false);
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(req.task_id) {
            post_action =
                evaluate_session_delivery_wake_for_snapshot(&rebuilt, false, is_shared_main);
            self.write_state()
                .tasks
                .insert(req.task_id.to_string(), rebuilt);
        }

        let woke = match req.wake_mode {
            SessionDeliveryWakeMode::Enqueue {
                drain_immediately, ..
            } => {
                let (is_active, preempt_tx) = {
                    let mut st = self.write_state();
                    if !spec.coalesce_notification {
                        Self::cancel_coalesced_notification_wake_in_state(&mut st, req.task_id);
                    }
                    if st.active.contains(req.task_id) {
                        st.pending_requeue.insert(req.task_id.to_string());
                        let tx = if spec.is_human_origin && !prev_was_human {
                            st.abort_txs.get(req.task_id).cloned()
                        } else {
                            None
                        };
                        (true, tx)
                    } else {
                        (false, None)
                    }
                };
                if let Some(tx) = preempt_tx {
                    tx.send_replace(true);
                }
                let woke = if is_active {
                    true
                } else if drain_immediately {
                    self.enqueue(req.task_id)?;
                    true
                } else {
                    self.enqueue_without_drain(req.task_id)?
                };
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": req.task_id, "reused": true }),
                );
                woke
            }
            SessionDeliveryWakeMode::ActorLifecycle { actor_id } => {
                match post_action {
                    SessionDeliveryWakeAction::DeferRequeueOrEnqueue => {
                        if !self.defer_requeue_if_active(req.task_id) {
                            self.ensure_delivery_queued(req.task_id)?;
                        }
                    }
                    SessionDeliveryWakeAction::EnqueueCreated => {
                        self.ensure_delivery_queued(req.task_id)?;
                    }
                    SessionDeliveryWakeAction::DrainQueued => {
                        self.drain_queue();
                    }
                    SessionDeliveryWakeAction::ReopenAndEnqueue => {
                        self.reopen_task_by_actor(req.task_id, actor_id)?;
                    }
                    SessionDeliveryWakeAction::ResumeOrEnqueue => {
                        self.resume_task_by_actor(req.task_id, actor_id)?;
                    }
                    SessionDeliveryWakeAction::AlreadyConsumed
                    | SessionDeliveryWakeAction::ParkInInbox
                    | SessionDeliveryWakeAction::SkipApprovalWait => {}
                }
                true
            }
        };

        let task = self
            .get_task(req.task_id)
            .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
        Ok(SessionDeliveryResult { task, woke })
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
        trust: CreateTrustLevel,
    ) -> Result<ProjectedTask, KernelError> {
        crate::subjects::s4_execution::create_task_via_chip(self, input, auto_dispatch, trust)
    }

    /// Single-owner Task creation persistence helper called by `subjects::s4_execution` after
    /// `S4_TASK_CREATE_ADMISSION` admits and normalizes the request.
    pub(crate) fn persist_admitted_task_create(
        self: &Arc<Self>,
        mut input: TaskCreateInput,
        admitted: &ha_types::AdmittedTaskCreate,
    ) -> Result<ProjectedTask, KernelError> {
        match &admitted.route {
            ha_types::TaskCreateRoute::ReuseExisting {
                target,
                existing_status,
                existing_closed,
                reuse_source,
                delivery_event_id,
                banner_tag,
            } => self.reuse_or_reopen_session_with_delivery_id(
                target.task_id(),
                *existing_status,
                *existing_closed,
                &input.title,
                &input.directive,
                input.ticket_id.as_deref(),
                &input.images,
                banner_tag,
                reuse_source,
                delivery_event_id.as_deref(),
            ),
            ha_types::TaskCreateRoute::ReplayExisting { target } => self
                .get_task(target.task_id())
                .ok_or_else(|| KernelError::UnknownTask(target.task_id().to_string())),
            ha_types::TaskCreateRoute::CreateNew => {
                input.task_id = Some(admitted.task.task_id().to_string());
                input.agent_key = admitted.agent_key.clone();
                input.initial_owner = admitted.initial_owner.clone();
                input.task_kind = admitted.task_kind;
                input.canonical_dispatch_kind = admitted.canonical_dispatch_kind.clone();
                input.reviewed_delivery_version = admitted.reviewed_delivery_version;

                if let (Some(proj), Some(wt_cwd)) =
                    (admitted.task.project(), admitted.worktree_path.as_deref())
                {
                    let _ = self.register_project_worktree_path(proj.as_str(), wt_cwd);
                }

                let snap = {
                    let mut st = self.write_state();
                    if let Some(ref pid) = input.parent_task_id {
                        if let Some(parent) = st.tasks.get(pid) {
                            if parent.archived
                                || parent.stage == Some(ha_types::TaskStage::Closed)
                                || parent.status.is_terminal()
                            {
                                return Err(KernelError::Invalid(
                                    ha_operators::fsm::format_agent_error(
                                        ha_operators::fsm::AgentErrorCode::TaskTerminalMutationForbidden,
                                        &format!(
                                            "父任务 {pid} 已终态/关闭（status={:?}），拒绝派生新子任务",
                                            parent.status
                                        ),
                                    ),
                                ));
                            }
                        }
                    }
                    let snap = task_create_op(&self.store, input)?;
                    st.tasks.insert(snap.task_id.clone(), snap.clone());
                    snap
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
                        self.append_chat("user", &incoming, Some(target_key), Some(&tid), &snap.images);
                    }
                }

                if admitted.auto_dispatch {
                    let abort_actor = self
                        .read_state()
                        .tasks
                        .get(&tid)
                        .and_then(|s| s.creator_id.clone())
                        .unwrap_or_else(|| "kernel".to_string());
                    self.enqueue_created_task_verified(&tid, &abort_actor)?;
                }
                self.broadcast_update("task.created", json!({ "taskId": tid }));
                self.get_task(&tid)
                    .ok_or_else(|| KernelError::UnknownTask(tid))
            }
        }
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

    #[tokio::test]
    async fn create_implicit_task_preserves_images_in_mirrored_chat() {
        let (rt, dir) = isolated_runtime();
        let ws = rt.create_workspace("ImgProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let implicit_key = format!("{proj_id}:implicit");
        let explicit_key = format!("{proj_id}:explicit");
        let img = ha_types::ImageAttachment {
            id: Some("img-1".into()),
            name: Some("clip.png".into()),
            mime_type: "image/png".into(),
            data_url: "data:image/png;base64,AA==".into(),
            size_bytes: Some(2),
        };
        let mut inp = input_with_target(Some(&implicit_key), Some(&implicit_key));
        inp.project_id = Some(proj_id.clone());
        inp.creator_id = Some(explicit_key);
        inp.task_kind = Some(ha_types::TaskKind::Simple);
        inp.images = vec![img.clone()];

        let created = rt
            .create_task(inp, false, CreateTrustLevel::Internal)
            .expect("create implicit task with images");
        assert_eq!(created.snapshot.images.len(), 1);
        assert_eq!(created.snapshot.images[0].data_url, img.data_url);

        let chat = rt.read_chat_history(Some(&implicit_key));
        let last = chat.last().expect("mirrored chat entry");
        let mirrored_imgs: Vec<ha_types::ImageAttachment> = serde_json::from_value(
            last.data.get("images").cloned().expect("chat images present"),
        )
        .expect("valid mirrored images");
        assert_eq!(mirrored_imgs.len(), 1);
        assert_eq!(mirrored_imgs[0].data_url, img.data_url);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
