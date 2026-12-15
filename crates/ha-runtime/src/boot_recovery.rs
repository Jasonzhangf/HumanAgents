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
        let entries = self.store.replay(&self.store.journal_path(tid));
        let mut last_inbound_seq: u64 = 0;
        let mut last_finished_seq: u64 = 0;
        for e in entries {
            match e.kind.as_str() {
                "task.input" | "task.created" | "task.reopened" => {
                    if e.seq > last_inbound_seq {
                        last_inbound_seq = e.seq;
                    }
                }
                "turn.end" | "task.closed" | "task.completed" | "task.failed" | "task.stopped" => {
                    if e.seq > last_finished_seq {
                        last_finished_seq = e.seq;
                    }
                }
                _ => {}
            }
        }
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
                .map(|t| {
                    (
                        t.task_id.clone(),
                        t.status,
                        t.stage == Some(TaskStage::Closed),
                    )
                });
            (already_busy, main_task)
        };
        if let Some(event_id) = clean_event_id {
            if let Some((mtid, mstatus, mclosed)) = main_task {
                return match self.reuse_or_reopen_session_with_delivery_id(
                    &mtid,
                    mstatus,
                    mclosed,
                    "派发任务结果通知",
                    wakeup_msg,
                    None,
                    &[],
                    "派发结果回传",
                    "ticket_wakeup",
                    Some(event_id),
                ) {
                    Ok(_) => true,
                    Err(error) => {
                        eprintln!(
                            "ERROR: failed to persist ticket holder delivery {event_id} for {mtid}: {error}"
                        );
                        false
                    }
                };
            }
        }
        if already_busy {
            return false;
        }
        if let Some((mtid, mstatus, mclosed)) = main_task {
            // Never append `task.input` onto a main session actively waiting/blocked on approval.
            if !mclosed && matches!(mstatus, TaskStatus::Waiting | TaskStatus::Blocked) {
                return false;
            }
            if mclosed
                || matches!(
                    mstatus,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                )
            {
                let mut reopen_data = BTreeMap::new();
                reopen_data.insert("reason".into(), Value::String(reason.to_string()));
                let _ = self.store.append(
                    &self.store.journal_path(&mtid),
                    "task.reopened",
                    reopen_data,
                );
            }
            let _ = self.record_task_input(
                &mtid,
                wakeup_msg,
                "ticket_wakeup",
                None,
                &[],
                false,
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&mtid) {
                self.write_state().tasks.insert(mtid.clone(), rebuilt);
            }
            return self.enqueue_without_drain(&mtid).unwrap_or(false);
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
        for tid in task_ids {
            let Some((mut snap, last_patrol_wakeup, last_review_wakeup)) =
                self.store.rebuild_task_snapshot_with_wakeups(&tid)
            else {
                continue;
            };
            // Hydrate persisted patrol_wakeup signature from the same single-pass scan.
            if let Some(last_sig) = last_patrol_wakeup {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .insert(tid.clone(), last_sig);
            }
            if let Some(rev_sig) = last_review_wakeup {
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
                let _ = self
                    .store
                    .append(&self.store.journal_path(&tid), "task.startup_self_check", sm);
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

        if skip_recovery {
            return;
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
                        && Self::is_shared_main_session_task(s)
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
            &paused_projects,
            &paused_agents,
        );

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

            // Phase 2: Ticket / Review / Internal-Approval Holder Conservation Wakeups.
            // Strictly at most ONE merged wakeup per holder agent (Zero-Storm Guarantee).
            for wh in &plan.wake_holders {
                let mut lines = Vec::with_capacity(wh.items.len() + 2);
                lines.push(format!(
                    "[重启恢复·持票责任人继续推进] 服务已完成重启，你名下仍有 {} 项未结案事项等待继续处理：",
                    wh.items.len()
                ));
                for (idx, item) in wh.items.iter().enumerate() {
                    let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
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
                    });
                    lines.push(format!("{}. {} — {}", idx + 1, item.inbox_title, item.summary));
                }
                lines.push("请基于当前持久化状态直接继续推进，不要重复派发已存在的活跃子任务。".to_string());
                let wakeup_msg = lines.join("\n");
                if self.wake_idle_ticket_holder(
                    &wh.holder,
                    wh.project_id.as_deref(),
                    "boot_authority_recovery",
                    &wakeup_msg,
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
                        let _ = rt.enqueue_without_drain(&tid);
                    }
                    rt.drain_queue();
                    rt.check_boot_projects().await;
                });
            } else {
                for tid in pending_ids {
                    let _ = self.enqueue_without_drain(&tid);
                }
                self.drain_queue();
            }
        }
        let updated = self.get_startup_inference_gate();
        self.broadcast_update("runtime.startup_gate_updated", json!(updated));
        updated
    }
}
