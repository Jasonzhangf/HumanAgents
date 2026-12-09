use super::*;

impl KernelRuntime {
    /// Returns the timestamp of the latest REAL progress entry in `tid`'s journal
    /// (excluding framework `task.stall_self_wake` nudges so self-wakes never fake progress).
    fn last_real_progress_timestamp(
        &self,
        tid: &str,
        fallback_updated_at: &str,
    ) -> Option<(chrono::DateTime<chrono::Utc>, String)> {
        let entries = self.store.replay(&self.store.journal_path(tid));
        if let Some(ts_str) = entries
            .iter()
            .rev()
            .find(|e| !matches!(e.kind.as_str(), "task.stall_self_wake" | "task.queued"))
            .map(|e| e.ts.as_str())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts_str) {
                return Some((dt.with_timezone(&chrono::Utc), ts_str.to_string()));
            }
        }
        chrono::DateTime::parse_from_rfc3339(fallback_updated_at)
            .ok()
            .map(|dt| {
                (
                    dt.with_timezone(&chrono::Utc),
                    fallback_updated_at.to_string(),
                )
            })
    }

    /// Framework-level active subagent stall detector (zero LLM tokens, no patrol required).
    /// Max tolerated Running period without real progress is 5 minutes (300s).
    pub fn detect_stalled_active_tasks(self: &Arc<Self>, stall_threshold_secs: u64) -> Vec<String> {
        self.detect_stalled_active_tasks_at(stall_threshold_secs, chrono::Utc::now())
    }

    /// Deterministic real-progress stall detector parameterized by `now` for zero-sleep verification.
    /// Checks actual journal progress (excluding `task.stall_self_wake`). Resets stall strike count
    /// whenever real progress advances; otherwise performs Tier 1 self-wake (attempts 1..2) before
    /// Tier 2 escalation to parent/dispatcher (attempt >= 3).
    pub fn detect_stalled_active_tasks_at(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let candidates: Vec<(
            String,
            String,
            Option<String>,
            Option<String>,
            bool,
            String,
            String,
        )> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter_map(|t| {
                    if t.archived
                        || t.stage == Some(TaskStage::Closed)
                        || t.status != TaskStatus::Running
                    {
                        return None;
                    }
                    let waiting_on_timer = !st.active.contains(&t.task_id)
                        && st
                            .pending_timers
                            .values()
                            .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
                    if waiting_on_timer {
                        return None;
                    }
                    let holder = t
                        .current_owner
                        .clone()
                        .or_else(|| t.agent_key.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((
                        t.task_id.clone(),
                        holder,
                        t.creator_id.clone(),
                        t.parent_task_id.clone(),
                        t.subagent_role.is_some(),
                        t.title.clone(),
                        t.updated_at.clone(),
                    ))
                })
                .collect()
        };

        let mut stalled = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, is_subagent, title, fallback_updated_at) in candidates {
            let Some((last_dt, last_ts)) =
                self.last_real_progress_timestamp(&tid, &fallback_updated_at)
            else {
                continue;
            };
            let idle_secs = now.signed_duration_since(last_dt).num_seconds();
            let progress_key = format!("stall-last-progress:{tid}");
            let count_key = format!("stall-count:{tid}");
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let prev_ts = st.patrol_woken_parents.get(&progress_key).cloned();
                if prev_ts.as_deref() != Some(last_ts.as_str()) {
                    st.patrol_woken_parents
                        .insert(progress_key, last_ts.clone());
                    if prev_ts.is_some() {
                        // Real progress advanced -> reset consecutive stall strike count!
                        st.patrol_woken_parents.remove(&count_key);
                    }
                }
            }
            if idle_secs >= stall_threshold_secs as i64 {
                stalled.push((
                    tid,
                    holder,
                    creator_opt,
                    parent_tid_opt,
                    is_subagent,
                    title,
                    idle_secs,
                    last_ts,
                ));
            }
        }

        let mut alerted = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, is_subagent, title, idle_secs, updated_at) in stalled {
            let count_key = format!("stall-count:{tid}");
            let escalated_key = format!("stall-escalated:{tid}:{updated_at}");
            let attempt: u32 = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let still_running = st
                    .tasks
                    .get(&tid)
                    .map(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && t.status == TaskStatus::Running
                    })
                    .unwrap_or(false);
                if !still_running {
                    st.patrol_woken_parents.remove(&count_key);
                    continue;
                }
                if st.patrol_woken_parents.get(&escalated_key).is_some() {
                    continue;
                }
                let prev = st
                    .patrol_woken_parents
                    .get(&count_key)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let next = prev + 1;
                st.patrol_woken_parents
                    .insert(count_key.clone(), next.to_string());
                if next >= 3 {
                    st.patrol_woken_parents
                        .insert(escalated_key, "escalated".into());
                }
                next
            };

            if attempt < 3 {
                // Tier 1 (attempts 1..2): wake the stalled task ITSELF first without disturbing parent.
                // Logged as `task.stall_self_wake` so it does NOT falsely count as real progress.
                let self_nudge = format!(
                    "[框架自愈唤醒 第 {attempt}/2 次] 当前任务「{title}」（{tid}）已停滞 {idle_secs} 秒无真实进展（最长容许 5 分钟）。请立即检查当前执行状态并继续推进，若遇到外部阻塞请按合同回报派发方。"
                );
                let mut upd = BTreeMap::new();
                upd.insert("directive".into(), Value::String(self_nudge.clone()));
                upd.insert("attempt".into(), Value::from(attempt as u64));
                upd.insert(
                    "progressNote".into(),
                    Value::String(format!(
                        "停滞 {idle_secs} 秒无真实进展，框架已发起第 {attempt} 次自愈唤醒"
                    )),
                );
                let _ =
                    self.store
                        .append(&self.store.journal_path(&tid), "task.stall_self_wake", upd);
                // Actually cancel the hung HTTP/tool future so the task exits `active` and can re-enter the queue!
                let hung_abort_tx = {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    st.abort_txs.remove(&tid)
                };
                if let Some(tx) = hung_abort_tx {
                    let _ = tx.send(true);
                    let rt_clone = Arc::clone(self);
                    let tid_clone = tid.clone();
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                            let _ = rt_clone.enqueue(&tid_clone);
                            rt_clone.drain_queue();
                        });
                    }
                } else {
                    let _ = self.enqueue(&tid);
                }
                self.broadcast_update(
                    "task.stall_self_wake",
                    json!({
                        "taskId": tid,
                        "attempt": attempt,
                        "idleSecs": idle_secs,
                    }),
                );
                alerted.push(tid);
                continue;
            }

            // Tier 2 (attempt >= 3): consecutive self-wakes failed -> abort stuck run, log explicit error, and escalate.
            let abort_tx = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.abort_txs.remove(&tid)
            };
            if let Some(tx) = abort_tx {
                let _ = tx.send(true);
            }
            let notice = format!(
                "[框架卡死告警 · 已中止阻塞调用] 任务「{title}」（{tid}）已停滞 {idle_secs} 秒且连续 {attempt} 次自愈唤醒均无进展，框架已主动中止阻塞中的调用。请检查最近工具调用是否超时/挂起，必要时调用 task.resume / task.stop 处理。"
            );
            let mut err_data = BTreeMap::new();
            err_data.insert("code".into(), Value::String("stall_aborted".into()));
            err_data.insert("message".into(), Value::String(notice.clone()));
            err_data.insert("idleSecs".into(), Value::from(idle_secs));
            err_data.insert("attempts".into(), Value::from(attempt as u64));
            let _ = self
                .store
                .append(&self.store.journal_path(&tid), "task.error", err_data);
            let mut fail_data = BTreeMap::new();
            fail_data.insert("code".into(), Value::String("stall_aborted".into()));
            fail_data.insert("message".into(), Value::String(notice.clone()));
            fail_data.insert("reason".into(), Value::String(notice.clone()));
            let _ = self
                .store
                .append(&self.store.journal_path(&tid), "task.failed", fail_data);
            let rebuilt_failed = self.store.rebuild_task_snapshot(&tid);
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if let Some(rebuilt) = rebuilt_failed {
                    st.tasks.insert(tid.clone(), rebuilt);
                } else if let Some(cur) = st.tasks.get_mut(&tid) {
                    cur.status = TaskStatus::Failed;
                    cur.updated_at = chrono::Utc::now().to_rfc3339();
                }
                st.patrol_woken_parents.remove(&count_key);
                st.patrol_woken_parents.remove(&format!("stall-last-progress:{tid}"));
            }
            let is_direct_user_chat = parent_tid_opt.is_none()
                && !is_subagent
                && creator_opt.as_deref() == Some("user");
            if is_direct_user_chat {
                self.append_chat("assistant", &notice, Some(&holder), Some(&tid), &[]);
            }
            let mut parent_agent_opt = creator_opt
                .clone()
                .filter(|c| !c.trim().is_empty() && c != "user" && c != &holder);
            if parent_agent_opt.is_none() {
                if let Some(ref pid) = parent_tid_opt {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(pt) = st.tasks.get(pid) {
                        parent_agent_opt = pt
                            .current_owner
                            .clone()
                            .or_else(|| pt.agent_key.clone())
                            .filter(|a| a != "user");
                    }
                }
            }
            let target_agent = parent_agent_opt.unwrap_or_else(|| holder.clone());
            let _ = self.send_agent_comm(
                "framework-monitor",
                &target_agent,
                "子任务连续卡死升级通知",
                &notice,
            );
            self.broadcast_update(
                "task.stalled",
                json!({
                    "taskId": tid,
                    "parentTaskId": parent_tid_opt,
                    "targetAgent": target_agent,
                    "idleSecs": idle_secs,
                    "attempts": attempt,
                }),
            );

            // If the parent task exists and is currently idle, wake it immediately so it can act.
            let mut woke_parent = false;
            if let Some(ref pid) = parent_tid_opt {
                let should_wake_parent = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(pid).map(|p| {
                        !p.archived
                            && p.stage != Some(TaskStage::Closed)
                            && !st.active.contains(pid)
                            && !st.queue.iter().any(|q| q == pid)
                    })
                }
                .unwrap_or(false);
                if should_wake_parent {
                    let mut upd = BTreeMap::new();
                    upd.insert("directive".into(), Value::String(notice.clone()));
                    upd.insert("stage".into(), Value::String("executing".into()));
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!(
                            "子任务 {tid} 连续自唤醒失败，框架已升级唤醒父级处理"
                        )),
                    );
                    let _ = self
                        .store
                        .append(&self.store.journal_path(pid), "task.updated", upd);
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(pid) {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(pid.clone(), rebuilt);
                    }
                    let _ = self.enqueue(pid);
                    woke_parent = true;
                }
            }
            if !woke_parent {
                let snap_for_hub = {
                    self.state
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .get(&tid)
                        .cloned()
                };
                if let Some(snap_for_hub) = snap_for_hub {
                    let hub = self.resolve_registered_explicit_hub(&snap_for_hub);
                    if hub != holder {
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &hub,
                            "卡死任务兜底责任人唤醒",
                            &notice,
                        );
                        self.wake_explicit_hub_for_lifecycle(
                            &hub,
                            snap_for_hub.project_id.as_deref(),
                            &notice,
                        );
                    }
                }
            }

            alerted.push(tid);
        }
        alerted
    }

    fn wake_explicit_hub_for_lifecycle(
        self: &Arc<Self>,
        hub_agent: &str,
        project_id: Option<&str>,
        notice: &str,
    ) {
        // Canonicalize `hub_agent`: NEVER spawn a local task keyed by `remote:...`.
        let canonical_hub = if hub_agent.starts_with("remote:") {
            project_id
                .filter(|p| !p.trim().is_empty() && *p != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                .map(ha_types::default_explicit_agent_for_project)
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
        } else {
            hub_agent.to_string()
        };
        let existing_main = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let found = st
                .tasks
                .values()
                .filter(|t| !t.archived && t.agent_key.as_deref() == Some(canonical_hub.as_str()))
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.clone());
            if let Some(ref tid) = found {
                if st.active.contains(tid) {
                    let mut inp = BTreeMap::new();
                    inp.insert(
                        "text".into(),
                        Value::String(format!("[生命周期守护唤醒]\n{notice}")),
                    );
                    let _ = self
                        .store
                        .append(&self.store.journal_path(tid), "task.input", inp);
                    st.pending_requeue.insert(tid.clone());
                    return;
                }
            }
            found
        };
        if let Some(tid) = existing_main {
            let mut inp = BTreeMap::new();
            inp.insert(
                "text".into(),
                Value::String(format!("[生命周期守护唤醒]\n{notice}")),
            );
            let _ = self
                .store
                .append(&self.store.journal_path(&tid), "task.input", inp);
            let mut upd = BTreeMap::new();
            upd.insert("stage".into(), Value::String("executing".into()));
            upd.insert(
                "progressNote".into(),
                Value::String("框架生命周期守护唤醒责任人".into()),
            );
            let _ = self
                .store
                .append(&self.store.journal_path(&tid), "task.updated", upd);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(tid.clone(), rebuilt);
            }
            let _ = self.enqueue(&tid);
        } else {
            // Passive Framework Invariant: never mechanically `create_task` from watchdog;
            // enqueue a deduplicated item into the target agent's Priority Inbox instead.
            if let Err(e) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                target_agent_key: canonical_hub.clone(),
                project_id: project_id.map(ToString::to_string),
                category: ha_types::InboxCategory::Watchdog,
                priority: ha_types::InboxPriority::P2,
                title: "[生命周期守护提醒]".into(),
                summary: notice.to_string(),
                source: "framework-monitor".into(),
                dedupe_key: Some(format!("lifecycle:{canonical_hub}")),
                ref_task_id: None,
                ref_ticket_id: None,
            }) {
                eprintln!(
                    "[ha-runtime] wake_explicit_hub_for_lifecycle inbox enqueue failed for {canonical_hub}: {e}"
                );
            }
        }
    }

    /// Full-lifecycle zombie watchdog covering non-Running states (`Blocked`, `ReadyForReview`, `Queued`).
    /// Guarantees every live task has a live responsible owner that is woken automatically so no task
    /// can silently stall or become an unmonitored orphan.
    pub fn detect_zombie_lifecycle_tasks(self: &Arc<Self>, threshold_secs: u64) -> Vec<String> {
        self.detect_zombie_lifecycle_tasks_at(threshold_secs, chrono::Utc::now())
    }

    pub fn detect_zombie_lifecycle_tasks_at(
        self: &Arc<Self>,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.get_startup_inference_gate().paused {
            return Vec::new();
        }
        let snapshot_list: Vec<(TaskSnapshot, bool, bool)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    matches!(
                        t.status,
                        TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Queued
                    )
                })
                .map(|t| {
                    let in_active = st.active.contains(&t.task_id);
                    let in_queue = st.queue.iter().any(|q| q == &t.task_id);
                    (t.clone(), in_active, in_queue)
                })
                .collect()
        };

        let mut recovered = Vec::new();
        for (snap, in_active, in_queue) in snapshot_list {
            if in_active {
                continue;
            }
            let Ok(updated_dt) = chrono::DateTime::parse_from_rfc3339(&snap.updated_at) else {
                continue;
            };
            let idle_secs = now
                .signed_duration_since(updated_dt.with_timezone(&chrono::Utc))
                .num_seconds();
            if idle_secs < threshold_secs as i64 {
                continue;
            }
            let tid = snap.task_id.clone();
            match snap.status {
                TaskStatus::Blocked => {
                    // Only auto-recover internal Blocked tasks (not human-only WaitingUser).
                    if snap
                        .pending_approval
                        .as_ref()
                        .map(|a| a.requires_human)
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let target_tag = format!("[{tid}]");
                    let has_live_adjudication = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.values().any(|t| {
                            !t.archived
                                && t.task_id != tid
                                && t.stage != Some(TaskStage::Closed)
                                && matches!(
                                    t.status,
                                    TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                                )
                                && t.title.contains(&target_tag)
                        })
                    };
                    if has_live_adjudication {
                        continue;
                    }
                    let retry_key = format!("zombie-blocked-v2:{tid}:{}", snap.updated_at);
                    let now_unix = now.timestamp();
                    let retry_cooldown_secs = (threshold_secs.max(600)) as i64;
                    let (prev_attempts, last_wake_unix) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.patrol_woken_parents
                            .get(&retry_key)
                            .and_then(|v| {
                                let (a, ts) = v.split_once(':')?;
                                Some((a.parse::<u32>().ok()?, ts.parse::<i64>().ok()?))
                            })
                            .unwrap_or((0, 0))
                    };
                    if prev_attempts > 0 && (now_unix - last_wake_unix) < retry_cooldown_secs {
                        continue;
                    }
                    let base_owner = crate::escalation::escalate_flow::normalize_manager_approver(
                        snap.pending_approval
                            .as_ref()
                            .map(|a| a.current_approver.as_str())
                            .or(snap.current_owner.as_deref())
                            .unwrap_or(""),
                        snap.project_id.as_deref(),
                    );
                    if prev_attempts >= 2 {
                        // Circuit-breaker: after 2 failed adjudication wakeups (Explicit + CEO),
                        // converge the stuck internal Blocked task to terminal Failed so it never
                        // hangs indefinitely in the Board/Session.
                        let reason = format!(
                            "[协调超时熔断] 内部协调任务「{}」（{tid}）已滞留 {idle_secs} 秒且 2 轮裁决唤醒后仍未收口，框架已自动将其收敛为终态 Failed，请按需在原业务 Ticket/Bug 入口重派。",
                            snap.title
                        );
                        let mut fail_data = BTreeMap::new();
                        fail_data.insert("code".into(), Value::String("coordination_timeout".into()));
                        fail_data.insert("message".into(), Value::String(reason.clone()));
                        fail_data.insert("reason".into(), Value::String(reason.clone()));
                        let _ = self
                            .store
                            .append(&self.store.journal_path(&tid), "task.failed", fail_data);
                        let rebuilt_failed = self.store.rebuild_task_snapshot(&tid);
                        {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            if let Some(rebuilt) = rebuilt_failed {
                                st.tasks.insert(tid.clone(), rebuilt);
                            } else if let Some(cur) = st.tasks.get_mut(&tid) {
                                cur.status = TaskStatus::Failed;
                                cur.pending_approval = None;
                                cur.updated_at = chrono::Utc::now().to_rfc3339();
                            }
                            st.patrol_woken_parents.remove(&retry_key);
                        }
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &base_owner,
                            "内部协调超时已自动收敛",
                            &reason,
                        );
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "status": "failed", "reason": "coordination_timeout" }),
                        );
                        recovered.push(tid);
                        continue;
                    }
                    let wake_target = if prev_attempts == 0 {
                        base_owner
                    } else {
                        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                    };
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        st.patrol_woken_parents
                            .insert(retry_key, format!("{}:{now_unix}", prev_attempts + 1));
                    }
                    let orig_reason = snap
                        .pending_approval
                        .as_ref()
                        .map(|a| a.reason.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("内部协调超时待裁决");
                    let notice = format!(
                        "[生命周期守护 · 第 {} 轮待裁决唤醒] 任务「{}」（{tid}）已在 Blocked 状态滞留 {idle_secs} 秒等待裁决。原请示：{orig_reason}",
                        prev_attempts + 1,
                        snap.title
                    );
                    let _ = self.send_agent_comm(
                        "framework-monitor",
                        &wake_target,
                        "待裁决任务超时唤醒",
                        &notice,
                    );
                    self.wake_manager_for_approval_triage(
                        &snap,
                        &wake_target,
                        "framework-monitor",
                        &notice,
                        "",
                    );
                    recovered.push(tid);
                }
                TaskStatus::ReadyForReview => {
                    // Do not emit "ReadyForReview stale / call task.close" if this task still has
                    // live child tasks (task.close would rightly reject closing a parent with live children).
                    let has_live_children = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.values().any(|child| {
                            child.parent_task_id.as_deref() == Some(tid.as_str())
                                && !child.archived
                                && child.stage != Some(TaskStage::Closed)
                                && matches!(
                                    child.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                        | TaskStatus::ReadyForReview
                                )
                        })
                    };
                    if has_live_children {
                        continue;
                    }
                    let dedup_key = format!("zombie-rfr:{tid}:{}", snap.updated_at);
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        if st.patrol_woken_parents.contains_key(&dedup_key) {
                            continue;
                        }
                        st.patrol_woken_parents.insert(dedup_key, "woken".into());
                    }
                    let parent_alive = snap.parent_task_id.as_deref().and_then(|pid| {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.get(pid).and_then(|p| {
                            if !p.archived && p.stage != Some(TaskStage::Closed) {
                                Some(pid.to_string())
                            } else {
                                None
                            }
                        })
                    });
                    let notice = format!(
                        "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {idle_secs} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
                        snap.title
                    );
                    if let Some(pid) = parent_alive {
                        // Append notice as append-only `task.input` instead of overwriting `directive`
                        // to preserve KV-cache prefix stability across wakeups.
                        let mut inp = BTreeMap::new();
                        inp.insert("text".into(), Value::String(notice));
                        let _ = self
                            .store
                            .append(&self.store.journal_path(&pid), "task.input", inp);
                        let mut upd = BTreeMap::new();
                        upd.insert("stage".into(), Value::String("executing".into()));
                        let _ =
                            self.store
                                .append(&self.store.journal_path(&pid), "task.updated", upd);
                        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&pid) {
                            self.state
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .tasks
                                .insert(pid.clone(), rebuilt);
                        }
                        let _ = self.enqueue(&pid);
                    } else {
                        let hub = self.resolve_registered_explicit_hub(&snap);
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &hub,
                            "孤儿待验收子任务收口提醒",
                            &notice,
                        );
                        self.wake_explicit_hub_for_lifecycle(
                            &hub,
                            snap.project_id.as_deref(),
                            &notice,
                        );
                    }
                    recovered.push(tid);
                }
                TaskStatus::Queued => {
                    let failed_deps: Vec<String> = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        snap.depends_on
                            .iter()
                            .filter(|dep| {
                                st.tasks
                                    .get(*dep)
                                    .map(|d| {
                                        matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped)
                                    })
                                    .unwrap_or(false)
                            })
                            .cloned()
                            .collect()
                    };
                    if !failed_deps.is_empty() {
                        let dedup_key = format!("zombie-queued-dep:{tid}:{}", snap.updated_at);
                        {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            if st.patrol_woken_parents.contains_key(&dedup_key) {
                                continue;
                            }
                            st.patrol_woken_parents.insert(dedup_key, "woken".into());
                        }
                        let hub = self.resolve_registered_explicit_hub(&snap);
                        let notice = format!(
                            "[生命周期守护 · 依赖失败阻塞] 排队任务「{}」（{tid}）前置依赖 {:?} 已失败/取消，滞留 {idle_secs} 秒。请裁决重试上游、改派或关闭。",
                            snap.title, failed_deps
                        );
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &hub,
                            "排队任务依赖失败提醒",
                            &notice,
                        );
                        self.wake_explicit_hub_for_lifecycle(
                            &hub,
                            snap.project_id.as_deref(),
                            &notice,
                        );
                        recovered.push(tid);
                    } else if !in_queue {
                        let _ = self.enqueue(&tid);
                        recovered.push(tid);
                    }
                }
                _ => {}
            }
        }
        recovered
    }
}
