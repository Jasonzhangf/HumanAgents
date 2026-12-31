// @evolution:slow-bedrock
use std::sync::Arc;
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
                self.write_scheduler()
                    .tasks
                    .insert(task_id.to_string(), Arc::new(actual_on_disk));
            }
            return Err(io_err.to_string());
        }

        let mut close_data = BTreeMap::new();
        close_data.insert("outcome".into(), Value::String("failed".into()));
        close_data.insert("closedBy".into(), Value::String(closed_by.to_string()));
        close_data.insert("summary".into(), Value::String(reason.to_string()));
        if let Err(io_err) = self.store.append(&jpath, "task.closed", close_data) {
            if let Some(actual_on_disk) = self.store.rebuild_task_snapshot(task_id) {
                self.write_scheduler()
                    .tasks
                    .insert(task_id.to_string(), Arc::new(actual_on_disk));
            }
            return Err(io_err.to_string());
        }

        let rebuilt = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| format!("无法从磁盘重建失败收口任务快照：{task_id}"))?;
        self.write_scheduler()
            .tasks
            .insert(task_id.to_string(), Arc::new(rebuilt.clone()));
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
            let mut st = self.write_scheduler();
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
                        st.tasks.insert(task_id.to_string(), Arc::new(rebuilt));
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


    pub(crate) fn reuse_or_reopen_session_with_delivery_id(
        self: &Arc<Self>,
        existing_tid: &str,
        (title, directive, ticket_id): (&str, &str, Option<&str>),
        images: &[ImageAttachment],
        (banner_tag, input_source, delivery_event_id): (&str, &str, Option<&str>),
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
            .read_scheduler()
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
        let mut input_text = req
            .formatted_text
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("[{} · {}]\n{}", req.banner_tag, req.title, req.directive));
        if is_shared_main
            && req.input_source == "ticket_wakeup"
            && !input_text.contains("QQBot 用户来信")
        {
            input_text.push_str("\n\n[回调通道说明：本次唤醒来自后台派发/工单进度回传，并非新的 QQ 用户来信；严禁重复答复历史已结案的 QQ 提问。仅在本次工单本身确需向用户同步关键结果时才汇报本次进展，否则内部核查处理后直接 turn.end。]");
        }
        let is_enqueue_mode = matches!(req.wake_mode, SessionDeliveryWakeMode::Enqueue { .. });
        let was_reopened;
        let mut post_action = pre_action;
        let mut prev_was_human = initial_snap.last_input_is_human_origin;

        if let Some(eid) = clean_eid {
            // Race-free single consumption + optional reopen serialized inside ONE
            // `with_task_journal` lock acquisition. `task.reopened` is written before
            // `task.input` so a crash can never leave a consumed `deliveryEventId` on a closed task.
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
            let reopen_reason_c = req.reopen_reason.to_string();
            let outcome = self.store.with_task_journal(req.task_id, |journal| {
                let Some(latest) = journal.rebuild_task_snapshot(req.task_id) else {
                    return Err(KernelError::UnknownTask(req.task_id.to_string()));
                };
                if latest.consumed_delivery_ids.iter().any(|x| x == eid) {
                    return Ok((false, latest, false, pre_action, false));
                }
                let pre_input_was_human = latest.last_input_is_human_origin;
                let locked_pre = evaluate_session_delivery_wake_for_snapshot(
                    &latest,
                    false,
                    is_shared_main,
                );
                let mut reopened = false;
                let latest_for_cas = if is_enqueue_mode && locked_pre.needs_reopen() {
                    reopened = true;
                    let mut reopen_data = BTreeMap::new();
                    reopen_data.insert("reason".into(), Value::String(reopen_reason_c));
                    journal.append(
                        &journal.journal_path(req.task_id),
                        "task.reopened",
                        reopen_data,
                    )?;
                    journal
                        .rebuild_task_snapshot(req.task_id)
                        .unwrap_or(latest)
                } else {
                    latest
                };
                let expected_ep = latest_for_cas.owner_epoch;
                let (_, snap_after_input) = journal.cas_task_transition_box(
                    req.task_id,
                    expected_ep,
                    "task.input",
                    Box::new(move |_, _| {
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
                    }),
                )?;
                let post = evaluate_session_delivery_wake_for_snapshot(
                    &snap_after_input,
                    false,
                    is_shared_main,
                );
                Ok((true, snap_after_input, reopened, post, pre_input_was_human))
            })??;
            let (applied, snap_after_tx, reopened, post, pre_input_was_human) = outcome;
            self.write_scheduler()
                .tasks
                .insert(req.task_id.to_string(), Arc::new(snap_after_tx));
            if !applied {
                let task = self
                    .get_task(req.task_id)
                    .ok_or_else(|| KernelError::UnknownTask(req.task_id.to_string()))?;
                return Ok(SessionDeliveryResult { task, woke: false });
            }
            prev_was_human = pre_input_was_human;
            was_reopened = reopened;
            post_action = post;
        } else {
            let (mut inp, mirror_to_chat) =
                task_input_fields(&input_text, req.input_source, false, None)?;
            if let Some(raw) =
                pipeline_runtime::operators::parse_gate::first_non_empty(&[req.raw_user_text.as_deref()])
            {
                inp.insert("rawUserText".into(), Value::String(raw.to_string()));
            }
            if !req.images.is_empty() {
                if let Ok(v) = serde_json::to_value(req.images) {
                    inp.insert("images".into(), v);
                }
            }
            let reopen_reason_c = req.reopen_reason.to_string();
            let (entry, reopened, pre_input_was_human) =
                self.store.with_task_journal(req.task_id, |journal| {
                    let latest_opt = journal.rebuild_task_snapshot(req.task_id);
                    let pre_input_was_human = latest_opt
                        .as_ref()
                        .map(|s| s.last_input_is_human_origin)
                        .unwrap_or(prev_was_human);
                    let needs_reopen = match latest_opt.as_ref() {
                        Some(latest) => evaluate_session_delivery_wake_for_snapshot(
                            latest,
                            false,
                            is_shared_main,
                        )
                        .needs_reopen(),
                        None => pre_action.needs_reopen(),
                    };
                    let jpath = journal.journal_path(req.task_id);
                    let mut reopened = false;
                    if is_enqueue_mode && needs_reopen {
                        reopened = true;
                        let mut reopen_data = BTreeMap::new();
                        reopen_data.insert("reason".into(), Value::String(reopen_reason_c));
                        journal.append(&jpath, "task.reopened", reopen_data)?;
                    }
                    let entry = journal.append(&jpath, "task.input", inp)?;
                    Ok::<_, KernelError>((entry, reopened, pre_input_was_human))
                })??;
            prev_was_human = pre_input_was_human;
            was_reopened = reopened;
            self.record_task_real_progress(req.task_id, "task.input", None, &entry.ts, None);
            if mirror_to_chat {
                if let Some(snap) = self.get_task(req.task_id).map(|t| t.snapshot) {
                    self.mirror_task_input_to_chat(
                        req.task_id,
                        &snap,
                        &input_text,
                        req.raw_user_text,
                        req.images,
                    );
                }
            }
        }

        if is_enqueue_mode {
            let mut meta_upd = BTreeMap::new();
            if let Some(incoming_tkt) = req.ticket_id.filter(|s| !s.trim().is_empty()) {
                let existing_bound = self
                    .read_scheduler()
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
                let actively_running_human_main = is_shared_main
                    && prev_was_human
                    && initial_snap.status == TaskStatus::Running;
                if !already_has_active_tkt && !actively_running_human_main {
                    meta_upd.insert("ticketId".into(), Value::String(incoming_tkt.to_string()));
                }
            } else if spec.is_human_origin && is_shared_main {
                // Human follow-up on the shared main session clears any stale foreign ticketId
                // so the interactive Agent returns to human-origin routing and auto-rename eligibility.
                meta_upd.insert("ticketId".into(), Value::Null);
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

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(req.task_id) {
            let effective_snap = {
                let mut sched = self.write_scheduler();
                match sched.tasks.get(req.task_id) {
                    Some(existing) if existing.owner_epoch > rebuilt.owner_epoch => {
                        existing.as_ref().clone()
                    }
                    _ => {
                        sched
                            .tasks
                            .insert(req.task_id.to_string(), Arc::new(rebuilt.clone()));
                        rebuilt
                    }
                }
            };
            post_action =
                evaluate_session_delivery_wake_for_snapshot(&effective_snap, false, is_shared_main);
        }

        let woke = match req.wake_mode {
            SessionDeliveryWakeMode::Enqueue {
                drain_immediately, ..
            } => {
        let (is_active, preempt_tx) = {
            let mut sched = self.write_scheduler();
            if !spec.coalesce_notification {
                let mut mailbox = self.write_mailbox();
                Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, req.task_id);
            }
            if sched.active.contains(req.task_id) {
                sched.pending_requeue.insert(req.task_id.to_string());
                let tx = if spec.is_human_origin {
                    sched.abort_txs.get(req.task_id).cloned()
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
        crate::task_lifecycle::create_task_via_chip(self, input, auto_dispatch, trust)
    }

    /// Single-owner Task creation persistence helper called by `task_lifecycle` after
    /// `S4_TASK_CREATE_ADMISSION` admits and normalizes the request.
    /// Synchronizes an interactive task's `interactiveMode` (`None` = normal interactive,
    /// `Some(TechMaster)` = TechMaster mode) when a subsequent user turn switches modes on the
    /// same reused session, and invalidates its cached live prompt context so the next turn
    /// rebuilds system prompt and tools for the requested mode.
    pub(crate) fn sync_task_interactive_mode(
        &self,
        task_id: &str,
        target_mode: Option<ha_types::InteractiveMode>,
    ) -> Result<(), KernelError> {
        let should_update = {
            let st = self.read_scheduler();
            let Some(snap) = st.tasks.get(task_id) else {
                return Ok(());
            };
            let is_interactive = snap.agent_key.as_deref().is_some_and(|ak| {
                matches!(
                    ha_types::ConsoleAgentRole::from_agent_key(ak),
                    ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                )
            });
            is_interactive && snap.interactive_mode != target_mode
        };
        if !should_update {
            return Ok(());
        }
        let mut update = BTreeMap::new();
        update.insert(
            "interactiveMode".into(),
            match target_mode {
                Some(m) => serde_json::to_value(m).unwrap_or(Value::Null),
                None => Value::Null,
            },
        );
        self.persist_task_update(task_id, update)?;
        self.clear_live_turn_context(task_id);
        Ok(())
    }

    pub(crate) fn persist_admitted_task_create(
        self: &Arc<Self>,
        mut input: TaskCreateInput,
        admitted: &ha_types::AdmittedTaskCreate,
    ) -> Result<ProjectedTask, KernelError> {
        if let Some(target_ak) = crate::session_task_tags::input_interactive_root_agent(&input) {
            let active_sid = self.resolve_external_ingress_session_id(target_ak);
            crate::session_task_tags::normalize_interactive_root_session_input(
                &mut input,
                &active_sid,
            );
        }
        match admitted.route() {
            ha_types::TaskCreateRoute::ReuseExisting {
                target,
                existing_status,
                existing_closed,
                reuse_source,
                delivery_event_id,
                banner_tag,
            } => {
                if input.creator_id.as_deref() == Some("user") {
                    self.sync_task_interactive_mode(target.task_id(), input.interactive_mode)?;
                }
                let _prior_state = (existing_status, existing_closed);
                self.reuse_or_reopen_session_with_delivery_id(
                    target.task_id(),
                    (&input.title, &input.directive, input.ticket_id.as_deref()),
                    &input.images,
                    (banner_tag, reuse_source, delivery_event_id.as_deref()),
                )
            }
            ha_types::TaskCreateRoute::ReplayExisting { target } => self
                .get_task(target.task_id())
                .ok_or_else(|| KernelError::UnknownTask(target.task_id().to_string())),
            ha_types::TaskCreateRoute::CreateNew => {
                input.task_id = Some(admitted.task().task_id().to_string());
                input.agent_key = admitted.agent_key().map(ToOwned::to_owned);
                input.initial_owner = admitted.initial_owner().map(ToOwned::to_owned);
                input.task_kind = admitted.task_kind();
                input.canonical_dispatch_kind =
                    admitted.canonical_dispatch_kind().map(ToOwned::to_owned);
                input.reviewed_delivery_version = admitted.reviewed_delivery_version();

                if let (Some(proj), Some(wt_cwd)) =
                    (admitted.task().project(), admitted.worktree_path())
                {
                    if let Err(err) = self.register_project_worktree_path(proj.as_str(), wt_cwd) {
                        eprintln!(
                            "[ha-runtime][task_lifecycle] register_project_worktree_path failed: {err}"
                        );
                    }
                }

                let snap = {
                    let mut st = self.write_scheduler();
                    if let Some(ref pid) = input.parent_task_id {
                        if let Some(parent) = st.tasks.get(pid) {
                            if input.parent_branch_epoch.is_none() {
                                input.parent_branch_epoch = Some(parent.branch_epoch);
                            }
                        }
                    }
                    let auto_tag_agent = crate::session_task_tags::should_auto_tag_new_task(&input)
                        .then(|| input.agent_key.clone().or_else(|| input.initial_owner.clone()))
                        .flatten();
                    let mut snap = task_create_op(&self.store, input)?;
                    if auto_tag_agent.is_some() {
                        if let Some(agent_key) = snap.agent_key.as_deref() {
                            let tag = crate::session_task_tags::allocatable_goal_tag_from_tasks(
                                st.tasks.values().map(|t| t.as_ref()),
                                agent_key,
                                Some(snap.task_id.as_str()),
                            );
                            let patch_seq = snap.active_goal_patch_seq.saturating_add(1);
                            let initial_goal_text = {
                                let trimmed_title = snap.title.trim();
                                let title_is_placeholder = trimmed_title.is_empty()
                                    || trimmed_title == ha_types::PENDING_REQUIREMENT_TITLE;
                                if title_is_placeholder {
                                    let directive_line: String = snap
                                        .directive
                                        .split_whitespace()
                                        .collect::<Vec<_>>()
                                        .join(" ")
                                        .chars()
                                        .take(120)
                                        .collect();
                                    if directive_line.is_empty() {
                                        snap.title.clone()
                                    } else {
                                        directive_line
                                    }
                                } else {
                                    snap.title.clone()
                                }
                            };
                            let entry = crate::session_task_tags::append_task_goal_tag_patch(
                                &self.store,
                                &snap.task_id,
                                &tag,
                                &initial_goal_text,
                                patch_seq,
                            )?;
                            crate::session_task_tags::apply_goal_patch_to_snapshot(
                                &mut snap,
                                &entry,
                                &tag,
                                &initial_goal_text,
                                patch_seq,
                            );
                        }
                    }
                    st.tasks.insert(snap.task_id.clone(), Arc::new(snap.clone()));
                    snap
                };

                let tid = snap.task_id.clone();
                if let Some(target_key) = snap.agent_key.as_deref() {
                    if ha_operators::fsm::lookup_role_policy_for_key(
                        target_key,
                        snap.policy_subagent_role(),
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

                if admitted.auto_dispatch() {
                    let abort_actor = self
                        .read_scheduler()
                        .tasks
                        .get(&tid)
                        .and_then(|s| s.creator_id.clone())
                        .unwrap_or_else(|| "kernel".to_string());
                    self.enqueue_created_task_verified(&tid, &abort_actor)?;
                }
                self.broadcast_update("task.created", json!({ "taskId": tid }));
                self.get_task(&tid)
                    .ok_or(KernelError::UnknownTask(tid))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deliver_and_wake_task_preserves_prev_was_human_for_preemption_with_delivery_event_id() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = temp_root.join(format!(
            "ha-preempt-eid-{}",
            uuid::Uuid::new_v4().simple()
        ));
        ha_store::ensure_dir_exists(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "bg task".into(),
                    directive: "background check".into(),
                    project_id: Some("proj".into()),
                    agent_key: Some("proj:explicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id.clone();

        // Seed an active background turn (`last_input_is_human_origin = false`).
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.input",
                BTreeMap::from([
                    ("text".into(), Value::String("bg wake".into())),
                    ("source".into(), Value::String("ticket_wakeup".into())),
                    ("isHumanOrigin".into(), Value::Bool(false)),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.started",
                BTreeMap::new(),
            )
            .unwrap();
        let bg_snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert!(!bg_snap.last_input_is_human_origin);

        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        {
            let mut st = rt.write_scheduler();
            st.tasks.insert(tid.clone(), Arc::new(bg_snap));
            st.active.insert(tid.clone());
            st.abort_txs.insert(tid.clone(), abort_tx);
        }

        let res = rt
            .deliver_and_wake_task(SessionDeliveryRequest {
                task_id: &tid,
                title: "human message",
                directive: "please handle this now",
                formatted_text: Some("please handle this now"),
                raw_user_text: Some("please handle this now"),
                ticket_id: None,
                images: &[],
                banner_tag: "user",
                reopen_reason: "user",
                input_source: "user",
                delivery_event_id: Some("eid-preempt-1"),
                wake_mode: SessionDeliveryWakeMode::Enqueue {
                    drain_immediately: false,
                    park_on_approval_wait: false,
                },
            })
            .expect("deliver_and_wake_task");
        assert!(res.woke);
        assert!(
            *abort_rx.borrow(),
            "human input with delivery_event_id must preempt active background turn"
        );
        assert!(res.task.snapshot.last_input_is_human_origin);
        assert!(res
            .task
            .snapshot
            .consumed_delivery_ids
            .iter()
            .any(|id| id == "eid-preempt-1"));

        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }

    #[tokio::test]
    async fn deliver_and_wake_task_human_message_preempts_active_human_turn() {
        let (rt, dir) = setup_cas_test_runtime("human-preempt-human");
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "human task".into(),
                    directive: "initial user turn".into(),
                    project_id: Some("proj-preempt".into()),
                    agent_key: Some("proj-preempt:explicit".into()),
                    session_id: Some("main".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id.clone();

        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.input",
                BTreeMap::from([
                    ("text".into(), Value::String("first human turn".into())),
                    ("source".into(), Value::String("user".into())),
                    ("isHumanOrigin".into(), Value::Bool(true)),
                ]),
            )
            .unwrap();
        let human_snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert!(human_snap.last_input_is_human_origin);

        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        {
            let mut st = rt.write_scheduler();
            st.tasks.insert(tid.clone(), Arc::new(human_snap));
            st.active.insert(tid.clone());
            st.abort_txs.insert(tid.clone(), abort_tx);
        }

        let res = rt
            .deliver_and_wake_task(SessionDeliveryRequest {
                task_id: &tid,
                title: "human follow-up",
                directive: "stop and answer me now",
                formatted_text: Some("stop and answer me now"),
                raw_user_text: Some("stop and answer me now"),
                ticket_id: None,
                images: &[],
                banner_tag: "user",
                reopen_reason: "user",
                input_source: "user",
                delivery_event_id: Some("eid-preempt-human-2"),
                wake_mode: SessionDeliveryWakeMode::Enqueue {
                    drain_immediately: false,
                    park_on_approval_wait: false,
                },
            })
            .expect("deliver_and_wake_task");
        assert!(res.woke);
        assert!(
            *abort_rx.borrow(),
            "new human input must preempt active human-initiated long turn"
        );
        assert!(rt.read_scheduler().pending_requeue.contains(&tid));
        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }

    fn setup_cas_test_runtime(label: &str) -> (Arc<KernelRuntime>, std::path::PathBuf) {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = temp_root.join(format!("ha-cas-{label}-{}", uuid::Uuid::new_v4().simple()));
        ha_store::ensure_dir_exists(&dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, true), dir)
    }

    fn create_waiting_explicit_task(rt: &Arc<KernelRuntime>) -> (String, u64) {
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "explicit main session".into(),
                    directive: "coordinate work".into(),
                    project_id: Some("proj-cas".into()),
                    creator_id: Some("human".into()),
                    initial_owner: Some("proj-cas:explicit".into()),
                    agent_key: Some("proj-cas:explicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create explicit task");
        let tid = created.snapshot.task_id.clone();
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "task.started",
                BTreeMap::from([("holder".into(), Value::String("proj-cas:explicit".into()))]),
            )
            .expect("append task.started");
        rt.store
            .append(
                &rt.store.journal_path(&tid),
                "checkpoint",
                BTreeMap::from([
                    ("checkpointId".into(), Value::String("ckpt-wait-seed".into())),
                    ("outcome".into(), Value::String("waiting".into())),
                    ("summary".into(), Value::String("waiting for child outcomes".into())),
                    ("taskStatus".into(), Value::String("waiting".into())),
                ]),
            )
            .expect("append waiting checkpoint");
        let snap = rt.store.rebuild_task_snapshot(&tid).expect("waiting snapshot");
        assert_eq!(snap.status, TaskStatus::Waiting);
        assert_eq!(snap.current_owner.as_deref(), Some("proj-cas:explicit"));
        let epoch = snap.owner_epoch;
        rt.write_scheduler()
            .tasks
            .insert(tid.clone(), Arc::new(snap));
        (tid, epoch)
    }

    #[test]
    fn enqueue_reconciles_same_owner_forward_epoch_from_concurrent_delivery() {
        // Branch 1: ReconcileWithCurrent (same owner, forward epoch, Waiting -> Queued)
        let (rt, dir) = setup_cas_test_runtime("reconcile");
        let (tid, base_epoch) = create_waiting_explicit_task(&rt);

        rt.store
            .cas_task_transition(&tid, base_epoch, "task.input", |_, _| {
                BTreeMap::from([
                    ("text".into(), Value::String("child outcome 1".into())),
                    ("source".into(), Value::String("ticket_wakeup".into())),
                    ("isHumanOrigin".into(), Value::Bool(false)),
                    ("deliveryEventId".into(), Value::String("ckpt-1".into())),
                ])
            })
            .expect("advance same-owner epoch via task.input");
        let persisted_epoch = rt.store.rebuild_task_snapshot(&tid).unwrap().owner_epoch;
        assert_eq!(persisted_epoch, base_epoch + 1);
        assert_eq!(rt.read_scheduler().tasks[&tid].owner_epoch, base_epoch);

        let queued = rt
            .enqueue_without_drain(&tid)
            .expect("same-owner forward epoch must reconcile instead of returning CasConflict");
        assert!(queued);
        let cached = rt.read_scheduler().tasks[&tid].clone();
        assert_eq!(cached.owner_epoch, persisted_epoch);
        assert_eq!(cached.status, TaskStatus::Queued);
        assert!(rt.read_scheduler().queue.iter().any(|q| q == &tid));

        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }

        // Branch 2: AbsorbAlreadyQueued (same owner, forward epoch, already Queued on disk)
        let (rt2, dir2) = setup_cas_test_runtime("absorb-queued");
        let (tid2, base_epoch2) = create_waiting_explicit_task(&rt2);

        rt2.store
            .cas_task_transition(&tid2, base_epoch2, "task.input", |_, _| {
                BTreeMap::from([
                    ("text".into(), Value::String("child outcome 2".into())),
                    ("source".into(), Value::String("ticket_wakeup".into())),
                    ("isHumanOrigin".into(), Value::Bool(false)),
                    ("deliveryEventId".into(), Value::String("ckpt-2".into())),
                ])
            })
            .expect("advance same-owner epoch via task.input");
        rt2.store
            .append(&rt2.store.journal_path(&tid2), "task.queued", BTreeMap::new())
            .expect("persist task.queued without updating scheduler cache");
        let persisted2 = rt2.store.rebuild_task_snapshot(&tid2).unwrap();
        assert_eq!(persisted2.status, TaskStatus::Queued);
        assert_eq!(persisted2.owner_epoch, base_epoch2 + 1);
        assert_eq!(rt2.read_scheduler().tasks[&tid2].owner_epoch, base_epoch2);
        let queued_events_before = rt2
            .store
            .replay(&rt2.store.journal_path(&tid2))
            .iter()
            .filter(|e| e.kind == "task.queued")
            .count();

        let absorbed = rt2
            .enqueue_without_drain(&tid2)
            .expect("already-queued same-owner forward epoch must absorb cleanly");
        assert!(absorbed);
        let cached2 = rt2.read_scheduler().tasks[&tid2].clone();
        assert_eq!(cached2.owner_epoch, persisted2.owner_epoch);
        assert_eq!(cached2.status, TaskStatus::Queued);
        assert!(rt2.read_scheduler().queue.iter().any(|q| q == &tid2));
        let queued_events_after = rt2
            .store
            .replay(&rt2.store.journal_path(&tid2))
            .iter()
            .filter(|e| e.kind == "task.queued")
            .count();
        assert_eq!(
            queued_events_after, queued_events_before,
            "AbsorbAlreadyQueued must not append a duplicate task.queued event"
        );

        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir2) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir2.display());
        }
    }

    #[test]
    fn enqueue_still_rejects_cross_owner_cas_epoch_conflict() {
        let (rt, dir) = setup_cas_test_runtime("cross-owner");
        let (tid, base_epoch) = create_waiting_explicit_task(&rt);

        ha_operators::task_ops::task_handoff_op(
            &rt.store,
            &tid,
            "proj-cas:explicit",
            "proj-cas:implicit",
            base_epoch,
            TaskStage::Executing,
            Some("simulate competing owner handoff"),
            None,
        )
        .expect("persist cross-owner handoff");
        let persisted_epoch = rt.store.rebuild_task_snapshot(&tid).unwrap().owner_epoch;
        assert_eq!(persisted_epoch, base_epoch + 1);
        assert_eq!(rt.read_scheduler().tasks[&tid].owner_epoch, base_epoch);

        let err = rt
            .enqueue_without_drain(&tid)
            .expect_err("cross-owner epoch conflict must fail closed");
        assert!(
            matches!(
                err,
                KernelError::CasConflict {
                    expected,
                    actual,
                    ..
                } if expected == base_epoch && actual == persisted_epoch
            ),
            "expected CasConflict({base_epoch} -> {persisted_epoch}), got {err:?}"
        );
        assert!(
            !rt.read_scheduler().queue.iter().any(|q| q == &tid),
            "cross-owner CAS conflict must not enqueue task"
        );

        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }

    #[test]
    fn deliver_and_wake_task_concurrent_deliveries_both_succeed_without_cas_drop() {
        let (rt, dir) = setup_cas_test_runtime("concurrent-delivery");
        for round in 0..5 {
            let (tid, _) = create_waiting_explicit_task(&rt);
            let eid1 = format!("ckpt-race-{round}-1");
            let eid2 = format!("ckpt-race-{round}-2");
            let rt1 = Arc::clone(&rt);
            let rt2 = Arc::clone(&rt);
            let tid1 = tid.clone();
            let tid2 = tid.clone();
            let eid1_c = eid1.clone();
            let eid2_c = eid2.clone();

            let (r1, r2) = std::thread::scope(|s| {
                let h1 = s.spawn(move || {
                    rt1.deliver_and_wake_task(SessionDeliveryRequest {
                        task_id: &tid1,
                        title: "child outcome 1",
                        directive: "outcome 1",
                        formatted_text: None,
                        raw_user_text: Some("outcome 1"),
                        ticket_id: None,
                        images: &[],
                        banner_tag: "派发结果回传",
                        reopen_reason: "派发结果回传",
                        input_source: "ticket_wakeup",
                        delivery_event_id: Some(&eid1_c),
                        wake_mode: SessionDeliveryWakeMode::Enqueue {
                            drain_immediately: false,
                            park_on_approval_wait: false,
                        },
                    })
                });
                let h2 = s.spawn(move || {
                    rt2.deliver_and_wake_task(SessionDeliveryRequest {
                        task_id: &tid2,
                        title: "child outcome 2",
                        directive: "outcome 2",
                        formatted_text: None,
                        raw_user_text: Some("outcome 2"),
                        ticket_id: None,
                        images: &[],
                        banner_tag: "派发结果回传",
                        reopen_reason: "派发结果回传",
                        input_source: "ticket_wakeup",
                        delivery_event_id: Some(&eid2_c),
                        wake_mode: SessionDeliveryWakeMode::Enqueue {
                            drain_immediately: false,
                            park_on_approval_wait: false,
                        },
                    })
                });
                (h1.join().expect("thread 1"), h2.join().expect("thread 2"))
            });

            r1.expect("concurrent delivery 1 must succeed without CasConflict");
            r2.expect("concurrent delivery 2 must succeed without CasConflict");

            let persisted = rt.store.rebuild_task_snapshot(&tid).unwrap();
            assert!(
                persisted.consumed_delivery_ids.iter().any(|id| id == &eid1),
                "round {round}: missing {eid1}"
            );
            assert!(
                persisted.consumed_delivery_ids.iter().any(|id| id == &eid2),
                "round {round}: missing {eid2}"
            );
            let sched = rt.read_scheduler();
            assert_eq!(
                sched.queue.iter().filter(|q| *q == &tid).count(),
                1,
                "round {round}: task must be queued exactly once"
            );
            assert_eq!(
                sched.tasks[&tid].owner_epoch, persisted.owner_epoch,
                "round {round}: cached epoch must not regress behind persisted epoch"
            );
        }

        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }
}

