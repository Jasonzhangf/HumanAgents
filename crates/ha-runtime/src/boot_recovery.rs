//! Boot recovery, startup restart-storm gate, and ticket-holder wakeup helpers.

use super::*;

pub(crate) const STARTUP_STORM_WINDOW_SECS: i64 = 300; // 5 minutes
pub(crate) const STARTUP_STORM_THRESHOLD: usize = 10; // >= 10 starts within 5 minutes -> single global gate

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartupInferenceGateState {
    pub paused: bool,
    pub recent_restarts: usize,
    pub window_minutes: u64,
    pub pending_task_ids: Vec<String>,
    pub reason: Option<String>,
    pub triggered_at: Option<String>,
}

impl KernelRuntime {
    /// Returns `true` iff `tid` has a persisted inbound input (`task.input` / `task.created` /
    /// `task.reopened`) strictly AFTER its latest `turn.end` / `task.closed` / `task.completed` /
    /// `task.failed` / `task.stopped`, meaning the turn was cut off mid-flight before finishing.
    pub(crate) fn has_unfinished_inbound_turn(&self, tid: &str) -> bool {
        let (last_inbound_seq, last_finished_seq) = self.store.replay_fold(
            &self.store.journal_path(tid),
            (0u64, 0u64),
            |(last_in, last_fin), e| match e.kind.as_str() {
                "task.input" | "task.created" | "task.reopened" => {
                    if e.seq > *last_in {
                        *last_in = e.seq;
                    }
                }
                "turn.end" | "task.closed" | "task.completed" | "task.failed" | "task.stopped" => {
                    if e.seq > *last_fin {
                        *last_fin = e.seq;
                    }
                }
                _ => {}
            },
        );
        last_inbound_seq > last_finished_seq
    }

    /// Single authoritative ticket-holder wakeup operator shared by boot recovery and runtime
    /// ticket-holder watchdog (zero duplicate wakeup skeletons).
    /// Reopens/inputs the holder's shared main session when idle, or creates a `WakeupRelay` task
    /// if the holder has no shared main session; never interrupts busy or human-waiting sessions.
    pub(crate) fn wake_idle_ticket_holder(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
    ) -> bool {
        self.wake_idle_ticket_holder_for_delivery(holder, project_id, reason, wakeup_msg, None)
    }

    pub(crate) fn wake_idle_ticket_holder_for_delivery(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
        delivery_event_id: Option<&str>,
    ) -> bool {
        // Never spawn ticketless long-lived WakeupRelay tasks on `:implicit` — orphan ticket wakeups
        // route strictly to the project's `:explicit` main session (or global CEO) so execution stays
        // single-ticket, single-clean-context.
        let routed_holder: std::borrow::Cow<'_, str> =
            if ha_types::ConsoleAgentRole::from_agent_key(holder)
                == ha_types::ConsoleAgentRole::Implicit
            {
                let pid = project_id
                    .filter(|p| !p.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| ha_types::project_id_from_agent_key(holder).to_string());
                if !pid.is_empty() && !ha_types::is_global_project(&pid) {
                    std::borrow::Cow::Owned(ha_types::agent_key_for_project(
                        &pid,
                        ha_types::ConsoleAgentRole::Explicit,
                    ))
                } else {
                    std::borrow::Cow::Borrowed(ha_types::DEFAULT_CEO_AGENT_KEY)
                }
            } else {
                std::borrow::Cow::Borrowed(holder)
            };
        let holder = routed_holder.as_ref();
        let clean_event_id = delivery_event_id
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let (already_busy, main_task) = {
            let st = self.read_state();
            let already_busy = st.active.iter().chain(st.queue.iter()).any(|tid| {
                st.tasks.get(tid).is_some_and(|t| {
                    ha_operators::fsm::effective_runtime_slot(t) == holder
                })
            });
            let main_task = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.agent_key.as_deref() == Some(holder)
                        && Self::is_shared_main_session_task(t)
                })
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.clone());
            (already_busy, main_task)
        };
        if clean_event_id.is_none() && already_busy {
            return false;
        }
        if let Some(mtid) = main_task {
            let has_event_id = clean_event_id.is_some();
            let req = crate::task_lifecycle::SessionDeliveryRequest {
                task_id: &mtid,
                title: "派发任务结果通知",
                directive: wakeup_msg,
                formatted_text: (!has_event_id).then_some(wakeup_msg),
                raw_user_text: has_event_id.then_some(wakeup_msg),
                ticket_id: None,
                images: &[],
                banner_tag: "派发结果回传",
                reopen_reason: if has_event_id { "派发结果回传" } else { reason },
                input_source: "ticket_wakeup",
                delivery_event_id: clean_event_id,
                wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::Enqueue {
                    drain_immediately: has_event_id,
                    park_on_approval_wait: has_event_id,
                },
            };
            return match self.deliver_and_wake_task(req) {
                Ok(res) => has_event_id || res.woke,
                Err(error) => {
                    if let Some(event_id) = clean_event_id {
                        eprintln!(
                            "ERROR: failed to persist ticket holder delivery {event_id} for {mtid}: {error}"
                        );
                    } else {
                        eprintln!(
                            "[ha-runtime][boot] failed to deliver/wake {mtid} ({reason}): {error}"
                        );
                    }
                    false
                }
            };
        }
        if already_busy {
            return false;
        }
        if let Some(event_id) = clean_event_id {
            let relay_id = format!(
                "task-wakeup-{}",
                event_id
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            );
            if let Some(existing) = self.get_task(&relay_id).map(|task| task.snapshot) {
                if existing.consumed_delivery_ids.iter().any(|id| id == event_id) {
                    return self.enqueue_without_drain(&relay_id).unwrap_or(false);
                }
                eprintln!("ERROR: wakeup relay identity {relay_id} exists with a different delivery event");
                return false;
            }
            let recovered_cwd = project_id.and_then(|pid| self.find_project_cwd(pid));
            return match self.create_task(
                TaskCreateInput {
                    task_id: Some(relay_id.clone()),
                    delivery_event_id: Some(event_id.to_string()),
                    title: format!("持票唤醒推进：{holder}"),
                    directive: wakeup_msg.to_string(),
                    project_id: project_id.map(str::to_string),
                    agent_key: Some(holder.to_string()),
                    workspace_cwd: recovered_cwd,
                    dispatch_purpose: Some(ha_types::DispatchPurpose {
                        kind: ha_types::DispatchPurposeKind::WakeupRelay,
                        source_task_id: None,
                        target_id: Some(reason.to_string()),
                        scope_ids: Vec::new(),
                    }),
                    task_category: Some(ha_types::TaskCategory::WakeupRelay),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            ) {
                Ok(_) => self.enqueue_without_drain(&relay_id).unwrap_or(false),
                Err(error) => {
                    if self.get_task(&relay_id).is_some_and(|task| {
                        task.snapshot.consumed_delivery_ids.iter().any(|id| id == event_id)
                    }) {
                        return self.enqueue_without_drain(&relay_id).unwrap_or(false);
                    }
                    eprintln!("[ha-runtime] {reason} failed to persist wakeup relay {relay_id}: {error}");
                    false
                }
            };
        }
        let recovered_cwd = project_id.and_then(|pid| self.find_project_cwd(pid));
        let created = self.create_task(
            TaskCreateInput {
                title: format!("持票唤醒推进：{holder}"),
                directive: wakeup_msg.to_string(),
                project_id: project_id.map(str::to_string),
                agent_key: Some(holder.to_string()),
                workspace_cwd: recovered_cwd,
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::WakeupRelay,
                    source_task_id: None,
                    target_id: Some(reason.to_string()),
                    scope_ids: Vec::new(),
                }),
                task_category: Some(ha_types::TaskCategory::WakeupRelay),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        );
        match created {
            Ok(proj) => self
                .enqueue_without_drain(&proj.snapshot.task_id)
                .unwrap_or(false),
            Err(err) => {
                eprintln!("[ha-runtime] {reason} failed to wake holder {holder}: {err}");
                false
            }
        }
    }

    pub(crate) fn load_and_recover(self: &Arc<Self>, skip_recovery: bool) {
        let task_ids = self.store.list_task_ids();
        let mut pre_stop_snapshots: Vec<TaskSnapshot> = Vec::new();
        let mut cleared_stale_review = false;
        for tid in task_ids {
            let Some((mut snap, last_patrol_wakeup, last_review_wakeup)) =
                self.store.rebuild_task_snapshot_with_wakeups(&tid)
            else {
                continue;
            };
            let is_unsettled_review = !skip_recovery
                && !snap.archived
                && snap.stage != Some(TaskStage::Closed)
                && snap.status == TaskStatus::ReadyForReview;
            // Hydrate persisted patrol_wakeup signature from the same single-pass scan.
            if let Some(last_sig) = last_patrol_wakeup {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .insert(tid.clone(), last_sig);
            }
            if is_unsettled_review {
                // Restart clears any stale review-wakeup dedupe flags for unsettled ReadyForReview
                // handoffs so Boot Recovery and watchdog never stay locked behind a pre-restart crash.
                let rev_prefix = format!("review:{tid}:");
                let zombie_prefix = format!("zombie-rfr:{tid}:");
                let mut st = self.write_state();
                let before_len = st.patrol_woken_parents.len();
                st.patrol_woken_parents
                    .retain(|k, _| !k.starts_with(&rev_prefix) && !k.starts_with(&zombie_prefix));
                if st.patrol_woken_parents.len() != before_len {
                    cleared_stale_review = true;
                }
            } else if let Some(rev_sig) = last_review_wakeup {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .insert(rev_sig, "woken".to_string());
            }
            // Slim heavy fields (historical checkpoints, long output, images) for terminal/archived
            // tasks in RAM; single-task detail / checkpoints endpoints load full data from disk on demand.
            Self::slim_cold_task_snapshot(&mut snap);
            if !skip_recovery {
                pre_stop_snapshots.push(snap.clone());
            }
            let was_interrupted = !skip_recovery
                && !snap.archived
                && snap.stage != Some(TaskStage::Closed)
                && snap.status == TaskStatus::Running;
            if was_interrupted {
                let mut sm = BTreeMap::new();
                sm.insert(
                    "previousStatus".into(),
                    Value::String(format!("{:?}", snap.status)),
                );
                sm.insert("currentStatus".into(), Value::String("Stopped".into()));
                sm.insert(
                    "reason".into(),
                    Value::String("server_restart_interrupted".into()),
                );
                if let Err(err) = self
                    .store
                    .append(&self.store.journal_path(&tid), "task.startup_self_check", sm)
                {
                    eprintln!(
                        "[ha-runtime][boot] failed to append task.startup_self_check for {tid}: {err}"
                    );
                }
                // Memory truth on daemon restart: the old process is gone, so no task is
                // running or holding a live lease until explicitly re-enqueued below.
                Self::normalize_boot_interrupted_task_snapshot(&mut snap);
            }
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(tid, snap);
        }

        if cleared_stale_review {
            self.persist_watchdog_woken_state();
        }
        if skip_recovery {
            return;
        }

        // Collect all tasks currently holding a persisted built-in timer so Boot Recovery does not
        // misclassify timer-waiting tasks as orphan/dying Waiting tasks.
        let mut pending_timer_task_ids: std::collections::HashSet<String> = self
            .read_state()
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.clone())
            .collect();
        if let Ok(raw) = std::fs::read_to_string(self.config.data_root.join("pending-timers.json"))
        {
            if let Ok(items) = serde_json::from_str::<Vec<TimerScheduleRecord>>(&raw) {
                for rec in items {
                    if let Some(tid) = rec.task_id {
                        pending_timer_task_ids.insert(tid);
                    }
                }
            }
        }

        // Single-Entry Single-Exit (SESE) Boot Recovery Plan:
        // Compute the deterministic Execution-Authority Conservation plan via pure operator
        // `ha_operators::fsm::resolve_boot_recovery_plan`:
        let shared_main_with_unfinished_turn: std::collections::HashSet<String> =
            pre_stop_snapshots
                .iter()
                .filter(|s| {
                    !s.archived
                        && s.stage != Some(TaskStage::Closed)
                        && !s.status.is_terminal()
                        && (Self::is_shared_main_session_task(s)
                            || s.status == TaskStatus::Queued)
                        && self.has_unfinished_inbound_turn(&s.task_id)
                })
                .map(|s| s.task_id.clone())
                .collect();
        let (paused_projects, paused_agents): (
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        ) = {
            let st = self.read_state();
            (
                st.inference_pause
                    .paused_projects
                    .keys()
                    .cloned()
                    .collect(),
                st.inference_pause.paused_agents.keys().cloned().collect(),
            )
        };
        let persisted_tickets = self.list_structured_tickets(None);
        let plan = ha_operators::fsm::resolve_boot_recovery_plan(
            &pre_stop_snapshots,
            &persisted_tickets,
            &shared_main_with_unfinished_turn,
            &pending_timer_task_ids,
            &paused_projects,
            &paused_agents,
        );

        // Prune dead pre-spawned and orphan/parentless child tasks leaf-first on boot.
        if !plan.prune_orphan_children.is_empty() {
            let mut remaining: Vec<String> = plan.prune_orphan_children.clone();
            let max_passes = remaining.len();
            for _ in 0..max_passes {
                let mut next = Vec::new();
                let mut progressed = false;
                for tid in remaining {
                    if self.remove_task_entry(&tid) {
                        progressed = true;
                    } else {
                        next.push(tid);
                    }
                }
                remaining = next;
                if !progressed || remaining.is_empty() {
                    break;
                }
            }
        }

        // Dynamic Runtime Topology Enumeration & Re-Attachment BEFORE queue drain & reconciliation.
        let resuming_ids: std::collections::HashSet<String> = plan
            .resume_tasks
            .iter()
            .map(|r| r.task_id.clone())
            .collect();
        let _ = self.rehydrate_runtime_topology(&resuming_ids);

        // Planned OTA Restart vs Crash-Loop Storm Gate:
        let is_planned_restart =
            crate::pause_control::consume_planned_restart_marker(&self.config.data_root, 180);
        let recent_restarts = if is_planned_restart {
            0
        } else {
            self.record_and_count_recent_startups()
        };
        let has_boot_work = !plan.resume_tasks.is_empty() || !plan.wake_holders.is_empty();
        let storm_gate_triggered =
            !is_planned_restart && recent_restarts >= STARTUP_STORM_THRESHOLD && has_boot_work;
        if storm_gate_triggered {
            let pending_ids: Vec<String> = plan
                .resume_tasks
                .iter()
                .map(|r| r.task_id.clone())
                .collect();
            let reason = format!(
                "检测到 {} 分钟内连续非计划重启 {} 次，为防止崩溃循环造成无效推理，已暂停自动推理（待恢复任务 {} 个，待唤醒持票节点 {} 个）。请确认是否继续推理？",
                STARTUP_STORM_WINDOW_SECS / 60,
                recent_restarts,
                pending_ids.len(),
                plan.wake_holders.len()
            );
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.startup_inference_gate = StartupInferenceGateState {
                    paused: true,
                    recent_restarts,
                    window_minutes: (STARTUP_STORM_WINDOW_SECS / 60) as u64,
                    pending_task_ids: pending_ids,
                    reason: Some(reason),
                    triggered_at: Some(chrono::Utc::now().to_rfc3339()),
                };
            }
        } else {
            let mut enqueued_any = false;
            // Phase 1: Enqueue all in-place resumed tasks BEFORE draining so DAG `depends_on`
            // edges between recovered tasks never observe a sibling as `Stopped`.
            for r in &plan.resume_tasks {
                let notice = format!(
                    "[启动自检·唤醒当前责任人] 任务「{}」（{}）重启前持久化状态为 {:?}，当前责任人为 {}（尚未交回或关闭）。框架已自动唤醒当前责任人继续处理并交回结果。",
                    r.title, r.task_id, r.prev_status, r.holder
                );
                let _ = self.send_agent_comm(
                    "framework-self-check",
                    &r.holder,
                    "启动自检：唤醒当前责任人",
                    &notice,
                );
                if let Some(ref creator) = r.creator_id {
                    if creator != &r.holder {
                        let _ = self.send_agent_comm(
                            "framework-self-check",
                            creator,
                            "启动自检：已唤醒执行责任人",
                            &notice,
                        );
                    }
                }
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": r.task_id,
                        "currentOwner": r.holder,
                        "previousStatus": format!("{:?}", r.prev_status),
                        "currentStatus": "queued",
                        "reason": "server_restart_wake_current_owner",
                    }),
                );
                if self.enqueue_without_drain(&r.task_id).unwrap_or(false) {
                    enqueued_any = true;
                }
            }

            // Phase 2: ReadyForReview Handoff & Dying-Waiting Inspection Recovery.
            // Strictly at most ONE merged wakeup per holder agent (Zero-Storm Guarantee).
            let boot_run_id = uuid::Uuid::new_v4().simple().to_string();
            for wh in &plan.wake_holders {
                let mut lines = Vec::with_capacity(wh.items.len() + 2);
                lines.push(format!(
                    "[重启恢复·未结案交接与待核查任务] 服务已完成重启，你名下仍有 {} 项未结案交接或卡滞事项等待处理：",
                    wh.items.len()
                ));
                for (idx, item) in wh.items.iter().enumerate() {
                    if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                        target_agent_key: wh.holder.clone(),
                        project_id: item.project_id.clone().or_else(|| wh.project_id.clone()),
                        category: item.category,
                        priority: ha_types::InboxPriority::P1,
                        title: item.inbox_title.clone(),
                        summary: item.summary.clone(),
                        source: "boot-authority-recovery".into(),
                        dedupe_key: Some(item.dedupe_key.clone()),
                        ref_task_id: None,
                        ref_ticket_id: None,
                    }) {
                        eprintln!(
                            "[ha-runtime][boot] failed to enqueue boot recovery inbox item for {} ({}): {err}",
                            wh.holder, item.dedupe_key
                        );
                    }
                    lines.push(format!("{}. {} — {}", idx + 1, item.inbox_title, item.summary));
                }
                lines.push("请基于当前持久化状态逐项核查后自主决定：继续执行（task.resume）、正式关闭（task.close）或向用户询问（ask.user）。".to_string());
                let wakeup_msg = lines.join("\n");
                let boot_delivery_id = format!("boot-recovery:{}:{boot_run_id}", wh.holder);
                if self.wake_idle_ticket_holder_for_delivery(
                    &wh.holder,
                    wh.project_id.as_deref(),
                    "boot_authority_recovery",
                    &wakeup_msg,
                    Some(&boot_delivery_id),
                ) {
                    enqueued_any = true;
                }
            }

            // Phase 3: Single unified queue drain.
            if enqueued_any {
                self.drain_queue();
            }
        }
        // Single-Owner Boot Reconciliation:
        let _ = self.reconcile_global_ticket_and_bug_states();
        let _ = self.reclaim_stale_claimed_inbox_items();
    }

    fn record_and_count_recent_startups(&self) -> usize {
        let path = self.config.data_root.join("startup-history.json");
        let now = chrono::Utc::now().timestamp();
        let mut timestamps: Vec<i64> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<i64>>(&raw).ok())
            .unwrap_or_default();
        timestamps.retain(|ts| now - *ts <= STARTUP_STORM_WINDOW_SECS);
        timestamps.push(now);
        if let Err(e) = ha_store::write_json_document(&path, &timestamps) {
            eprintln!("[ha-runtime] persist startup-history.json failed: {e}");
        }
        timestamps.len()
    }

    pub fn get_startup_inference_gate(&self) -> StartupInferenceGateState {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .startup_inference_gate
            .clone()
    }

    /// Resolve the single global startup restart-storm inference gate (works for both headless API & UI modal).
    pub fn resolve_startup_inference_gate(
        self: &Arc<Self>,
        allow_inference: bool,
    ) -> StartupInferenceGateState {
        let pending_ids = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if !st.startup_inference_gate.paused {
                return st.startup_inference_gate.clone();
            }
            let ids = std::mem::take(&mut st.startup_inference_gate.pending_task_ids);
            st.startup_inference_gate.paused = false;
            st.startup_inference_gate.reason = None;
            st.startup_inference_gate.triggered_at = None;
            ids
        };
        let path = self.config.data_root.join("startup-history.json");
        if let Err(e) = ha_store::write_json_document(&path, &vec![chrono::Utc::now().timestamp()]) {
            eprintln!("[ha-runtime] reset startup-history.json failed: {e}");
        }
        if allow_inference {
            let rt = Arc::clone(self);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    for tid in pending_ids {
                        if let Err(err) = rt.enqueue_without_drain(&tid) {
                            eprintln!(
                                "[ha-runtime][boot] failed to enqueue pending task {tid} after startup gate release: {err}"
                            );
                        }
                    }
                    rt.drain_queue();
                    rt.check_boot_projects().await;
                });
            } else {
                for tid in pending_ids {
                    if let Err(err) = self.enqueue_without_drain(&tid) {
                        eprintln!(
                            "[ha-runtime][boot] failed to enqueue pending task {tid} after startup gate release: {err}"
                        );
                    }
                }
                self.drain_queue();
            }
        }
        let updated = self.get_startup_inference_gate();
        self.broadcast_update("runtime.startup_gate_updated", json!(updated));
        updated
    }
}

#[cfg(test)]
mod boot_recovery_handoff_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::{task_close_op, task_handoff_op, TaskCreateInput};

    #[tokio::test]
    async fn boot_recovery_wakes_explicit_and_clears_stale_review_markers() {
        let dir = std::env::temp_dir().join(format!(
            "ha-boot-rfr-dying-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));

        let explicit = "proj-boot:explicit".to_string();
        let implicit = "proj-boot:implicit".to_string();

        // Phase A: populate disk state in an initial runtime, then drop it to simulate restart.
        let (main_id, lead_id, orphan_wait_id) = {
            let rt = KernelRuntime::new(cfg.clone(), true);
            let main = rt
                .create_task(
                    TaskCreateInput {
                        title: "Main session".into(),
                        directive: "Explicit main".into(),
                        project_id: Some("proj-boot".into()),
                        creator_id: Some("user".into()),
                        agent_key: Some(explicit.clone()),
                        initial_owner: Some(explicit.clone()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::External,
                )
                .unwrap()
                .snapshot;
            task_close_op(
                &rt.store,
                &main.task_id,
                &explicit,
                &[ha_types::TaskAuthorityRole::Admin],
                "succeeded",
                Some("idle"),
            )
            .unwrap();

            let lead = rt
                .create_task(
                    TaskCreateInput {
                        title: "Lead RFR".into(),
                        directive: "Deliver slice".into(),
                        project_id: Some("proj-boot".into()),
                        creator_id: Some(explicit.clone()),
                        agent_key: Some(implicit.clone()),
                        initial_owner: Some(implicit.clone()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            task_handoff_op(
                &rt.store,
                &lead.task_id,
                &implicit,
                &explicit,
                lead.owner_epoch,
                TaskStage::ReadyForReview,
                Some("done"),
                Some("Ready for explicit review"),
            )
            .unwrap();
            let rev_sig = format!("review:{}:{}", lead.task_id, lead.owner_epoch);
            let _ = rt.store.append(
                &rt.store.journal_path(&lead.task_id),
                "task.review_wakeup",
                BTreeMap::from([
                    ("signature".into(), Value::String(rev_sig.clone())),
                    ("owner".into(), Value::String(explicit.clone())),
                ]),
            );

            let orphan_wait = rt
                .create_task(
                    TaskCreateInput {
                        title: "Orphan waiting task".into(),
                        directive: "Wait with no kids".into(),
                        project_id: Some("proj-boot".into()),
                        creator_id: Some(explicit.clone()),
                        agent_key: Some(implicit.clone()),
                        initial_owner: Some(implicit.clone()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
                &rt.store,
                &orphan_wait.task_id,
                ha_operators::checkpoint_op::CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: "waiting for child".into(),
                    turn_count: 1,
                    compressed: None,
                    recovery_state: None,
                },
                Some(TaskStatus::Waiting),
            )
            .unwrap();

            // Persist stale review marker in watchdog-woken-state.json as well.
            let _ = ha_store::write_json_document(
                &dir.join("watchdog-woken-state.json"),
                &std::collections::BTreeMap::from([(rev_sig, "woken".to_string())]),
            );

            (main.task_id, lead.task_id, orphan_wait.task_id)
        };

        // Phase B: fresh boot with skip_recovery=false (planned restart marker avoids storm gate).
        crate::pause_control::write_planned_restart_marker(&dir, "test_boot_recovery");
        let rt_boot = KernelRuntime::new(cfg, false);

        // 1. Stale review:<lead_id>:<epoch> was cleared on restart so watchdog is not permanently blocked.
        let lead_snap = rt_boot.get_task(&lead_id).unwrap().snapshot;
        let stale_sig = format!("review:{}:{}", lead_snap.task_id, lead_snap.owner_epoch);
        assert!(
            !rt_boot.read_state().patrol_woken_parents.contains_key(&stale_sig),
            "boot recovery must clear stale review wakeup marker for unsettled ReadyForReview task"
        );

        // 2. Explicit main session received ONE consolidated boot-recovery wakeup containing both RFR and dying Waiting tasks.
        let main_journal = rt_boot.store.replay(&rt_boot.store.journal_path(&main_id));
        let boot_inputs: Vec<&str> = main_journal
            .iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("ticket_wakeup")
            })
            .filter_map(|e| e.data.get("text").and_then(Value::as_str))
            .collect();
        assert_eq!(boot_inputs.len(), 1, "expected 1 merged boot wakeup on explicit main: {boot_inputs:?}");
        assert!(boot_inputs[0].contains(&lead_id), "boot wakeup should mention RFR task {lead_id}");
        assert!(boot_inputs[0].contains(&orphan_wait_id), "boot wakeup should mention dying Waiting task {orphan_wait_id}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn boot_recovery_resumes_queued_lead_with_pending_child_input() {
        let dir = std::env::temp_dir().join(format!(
            "ha-boot-queued-lead-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let implicit = "proj-qlead:implicit".to_string();

        let lead_id = {
            let rt = KernelRuntime::new(cfg.clone(), true);
            let lead = rt
                .create_task(
                    TaskCreateInput {
                        title: "Queued Lead".into(),
                        directive: "Coordinate work".into(),
                        project_id: Some("proj-qlead".into()),
                        creator_id: Some("proj-qlead:explicit".into()),
                        agent_key: Some(implicit.clone()),
                        initial_owner: Some(implicit.clone()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot;
            let _ = rt.record_task_input(
                &lead.task_id,
                "[派发任务结果通知] 子任务已完成",
                "task_outcome",
                None,
                &[],
                false,
            );
            let _ = rt.store.append(
                &rt.store.journal_path(&lead.task_id),
                "task.queued",
                BTreeMap::new(),
            );
            lead.task_id
        };

        crate::pause_control::write_planned_restart_marker(&dir, "test_boot_queued_lead");
        let rt_boot = KernelRuntime::new(cfg, false);
        let projected = rt_boot.get_task(&lead_id).expect("queued lead must exist");
        assert!(
            matches!(projected.snapshot.status, TaskStatus::Queued | TaskStatus::Running),
            "queued lead with pending input must resume on boot instead of dropping to Stopped (got {:?})",
            projected.snapshot.status
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn boot_recovery_resumes_only_running_tasks_and_never_wakes_for_undispatched_bugs() {
        let dir = std::env::temp_dir().join(format!(
            "ha-boot-only-running-no-bug-wake-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));

        let (project_id, bug_id, running_id, created_id, stopped_id, failed_id, succeeded_id) = {
            let rt = KernelRuntime::new(cfg.clone(), true);
            let ws = rt.create_workspace("Boot Guard Workspace", &dir.to_string_lossy());
            let project_id = ws.projects[0].id.clone();
            let explicit = ha_types::default_explicit_agent_for_project(&project_id);
            let implicit = ha_types::default_implicit_agent_for_project(&project_id);

            let make_task = |title: &str| -> String {
                rt.create_task(
                    TaskCreateInput {
                        title: title.into(),
                        directive: title.into(),
                        project_id: Some(project_id.clone()),
                        creator_id: Some(explicit.clone()),
                        agent_key: Some(implicit.clone()),
                        initial_owner: Some(implicit.clone()),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )
                .unwrap()
                .snapshot
                .task_id
            };

            let running_id = make_task("Running task");
            rt.store
                .append(&rt.store.journal_path(&running_id), "task.started", BTreeMap::new())
                .unwrap();

            let created_id = make_task("Created task");

            let stopped_id = make_task("Stopped task");
            rt.store
                .append(&rt.store.journal_path(&stopped_id), "task.started", BTreeMap::new())
                .unwrap();
            ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
                &rt.store,
                &stopped_id,
                ha_operators::checkpoint_op::CommitCheckpointInput {
                    outcome: "stopped".into(),
                    summary: "stopped by user".into(),
                    turn_count: 1,
                    compressed: None,
                    recovery_state: None,
                },
                Some(TaskStatus::Stopped),
            )
            .unwrap();

            let failed_id = make_task("Failed task");
            rt.store
                .append(&rt.store.journal_path(&failed_id), "task.started", BTreeMap::new())
                .unwrap();
            rt.store
                .append(
                    &rt.store.journal_path(&failed_id),
                    "task.failed",
                    BTreeMap::from([("error".into(), Value::String("prior failure".into()))]),
                )
                .unwrap();

            let succeeded_id = make_task("Succeeded task");
            rt.store
                .append(&rt.store.journal_path(&succeeded_id), "task.started", BTreeMap::new())
                .unwrap();
            task_close_op(
                &rt.store,
                &succeeded_id,
                &explicit,
                &[ha_types::TaskAuthorityRole::Admin],
                "succeeded",
                Some("done"),
            )
            .unwrap();

            let bug = rt
                .create_bug(
                    Some(&project_id),
                    ha_types::BugKind::Bug,
                    "Undispatched bug",
                    "Should never auto-dispatch on restart",
                    None,
                    None,
                    vec![],
                    vec![],
                    "user",
                )
                .unwrap();

            let stale_ts = (chrono::Utc::now() - chrono::Duration::minutes(10))
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            rt.store
                .append(
                    &dir.join("tickets.jsonl"),
                    "ticket.created",
                    BTreeMap::from([
                        ("ticketId".into(), Value::String("tkt-bug-undispatched-01".into())),
                        ("projectId".into(), Value::String(project_id.clone())),
                        ("kind".into(), Value::String("bug".into())),
                        ("title".into(), Value::String("Undispatched bug-bound ticket".into())),
                        ("description".into(), Value::String("Must never wake holder on restart".into())),
                        ("status".into(), Value::String("open".into())),
                        ("assigneeAgentKey".into(), Value::String(explicit.clone())),
                        ("fromAgentKey".into(), Value::String("user".into())),
                        ("bugIds".into(), Value::Array(vec![Value::String(bug.bug_id.clone())])),
                        ("createdAt".into(), Value::String(stale_ts.clone())),
                        ("updatedAt".into(), Value::String(stale_ts)),
                    ]),
                )
                .unwrap();

            (
                project_id,
                bug.bug_id,
                running_id,
                created_id,
                stopped_id,
                failed_id,
                succeeded_id,
            )
        };

        crate::pause_control::write_planned_restart_marker(&dir, "test_boot_only_running_no_bug_wake");
        let rt_boot = KernelRuntime::new(cfg, false);

        // 1. Only the Running task was re-queued/resumed by boot recovery.
        let running_entries = rt_boot.store.replay(&rt_boot.store.journal_path(&running_id));
        assert!(
            running_entries.iter().any(|e| e.kind == "task.queued"),
            "Running task must be re-queued on boot recovery: {running_entries:?}"
        );
        for (label, tid, expected_status) in [
            ("Created", &created_id, TaskStatus::Created),
            ("Stopped", &stopped_id, TaskStatus::Stopped),
            ("Failed", &failed_id, TaskStatus::Failed),
            ("Succeeded", &succeeded_id, TaskStatus::Succeeded),
        ] {
            let snap = rt_boot.get_task(tid).expect(label).snapshot;
            assert_eq!(snap.status, expected_status, "{label} task must not change status on restart");
            let queued_count = rt_boot
                .store
                .replay(&rt_boot.store.journal_path(tid))
                .into_iter()
                .filter(|e| e.kind == "task.queued")
                .count();
            assert_eq!(queued_count, 0, "{label} task must never be re-queued on restart");
        }

        // 2. Post-boot anomaly sweep must NOT wake Explicit/CEO for the undispatched bug or bug-bound ticket.
        let anomaly_report = rt_boot.inspect_task_anomalies();
        assert!(
            anomaly_report["wokenOrphanTickets"]
                .as_array()
                .unwrap()
                .is_empty(),
            "undispatched bug-bound ticket must never wake any agent on restart: {anomaly_report}"
        );

        // 3. The undispatched Open Bug stays Open with zero tasks spawned for it.
        let bug_after = rt_boot
            .list_bugs(Some(&project_id), Some(ha_types::BugKind::Bug), true)
            .into_iter()
            .find(|b| b.bug_id == bug_id)
            .expect("bug must still exist");
        assert_eq!(bug_after.status, ha_types::BugStatus::Open);
        assert!(
            rt_boot
                .list_tasks(Some(&project_id))
                .into_iter()
                .all(|t| !t.snapshot.bug_ids.iter().any(|b| b.contains(&bug_id))),
            "no tasks may be spawned on restart for an undispatched bug"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
