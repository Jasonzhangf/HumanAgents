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
            .find(|e| {
                !matches!(
                    e.kind.as_str(),
                    "task.stall_self_wake"
                        | "task.stall_inspection_dispatched"
                        | "task.queued"
                )
            })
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

    /// One-click (and future auto-watchdog reusable) stall inspection dispatcher:
    /// inspects `task_id`'s call chain, locates the exact stalled node & step + recent journal tail,
    /// and dispatches a structured inspection request to either its immediate superior (`"superior"`)
    /// or the project's Explicit Agent (`"explicit"`).
    pub fn dispatch_stall_inspection(
        self: &Arc<Self>,
        task_id: &str,
        target_mode: &str,
    ) -> Result<Value, ha_types::KernelError> {
        let Some(projected) = self.get_task(task_id) else {
            return Err(ha_types::KernelError::Invalid(format!(
                "未找到任务 {task_id}"
            )));
        };
        let now = chrono::Utc::now();
        // Force a fresh diagnosis (using threshold=0 fallback when manually triggered early so
        // manual inspection ALWAYS produces a complete call-chain diagnosis).
        let (last_activity_at, diag_opt) = self.compute_callchain_activity_and_stall_at(
            &projected.snapshot,
            projected.waiting_on_timer,
            crate::DEFAULT_STALL_SUSPECT_SECS,
            now,
        );
        let diag = match diag_opt {
            Some(d) => d,
            None => {
                let (_, on_demand) = self.compute_callchain_activity_and_stall_at(
                    &projected.snapshot,
                    false,
                    0,
                    now,
                );
                on_demand.ok_or_else(|| {
                    ha_types::KernelError::Invalid(format!(
                        "任务 {task_id} 当前不在运行/排队态（状态：{:?}），无需派发卡滞检查。",
                        projected.snapshot.status
                    ))
                })?
            }
        };

        let mode = if target_mode.eq_ignore_ascii_case("explicit") {
            "explicit"
        } else {
            "superior"
        };
        let target_agent = if mode == "explicit" {
            diag.explicit_target.clone()
        } else {
            diag.superior_target.clone()
        };

        // Read the stalled node's recent journal tail for concrete evidence
        let tail_entries = self
            .store
            .replay_tail(&self.store.journal_path(&diag.stalled_task_id), 6, 32 * 1024);
        let recent_trace: Vec<String> = tail_entries
            .iter()
            .rev()
            .take(4)
            .map(|e| {
                let detail = e
                    .data
                    .get("name")
                    .or_else(|| e.data.get("title"))
                    .or_else(|| e.data.get("summary"))
                    .or_else(|| e.data.get("error"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let clipped: String = detail.chars().take(120).collect();
                if clipped.is_empty() {
                    format!("- [{}] {}", e.ts, e.kind)
                } else {
                    format!("- [{}] {} · {}", e.ts, e.kind, clipped)
                }
            })
            .collect();
        let trace_block = if recent_trace.is_empty() {
            "（无近期日志记录）".to_string()
        } else {
            recent_trace.join("\n")
        };
        let idle_mins = diag.stalled_idle_secs / 60;
        let idle_rem_secs = diag.stalled_idle_secs % 60;
        let idle_human = if idle_mins > 0 {
            format!("{idle_mins}m{idle_rem_secs:02}s")
        } else {
            format!("{idle_rem_secs}s")
        };
        let chain_str = diag.call_chain_path.join(" -> ");
        let subject = format!(
            "[疑似卡滞检查] {}（静默 {}）",
            diag.stalled_title.chars().take(36).collect::<String>(),
            idle_human
        );
        let body = format!(
            "[调用链疑似卡滞检查派发 · 目标：{mode}]\n\
             - 触发检查任务：{}（{}）\n\
             - 疑似停止推理节点：{}（{}，角色：{}，状态：{}）\n\
             - 调用链路径：{}\n\
             - 最近有效执行时间：{}（已静默 {}）\n\
             - 疑似卡在步骤：{}\n\
             - 近期执行轨迹：\n{}\n\n\
             请立即调用 `task.inspect({{ taskId: \"{}\" }})` 核查真实进度，并自主决定处置动作：\n\
             1. 若确认仍在等待长命令/构建：记录观察结论即可，不要误杀；\n\
             2. 若确认已停止推理或陷入死循环：立即 `task.steer` 纠偏、`task.resume` 唤醒，或 `task.stop` 后重派最小替代任务。",
            projected.snapshot.title,
            task_id,
            diag.stalled_title,
            diag.stalled_task_id,
            diag.stalled_agent_key,
            diag.stalled_status,
            chain_str,
            diag.stalled_since,
            idle_human,
            diag.stuck_step,
            trace_block,
            diag.stalled_task_id,
        );

        let _ = self.send_agent_comm("stall-inspector", &target_agent, &subject, &body);
        let mut ev = BTreeMap::new();
        ev.insert("targetMode".into(), Value::String(mode.to_string()));
        ev.insert("targetAgentKey".into(), Value::String(target_agent.clone()));
        ev.insert(
            "stalledTaskId".into(),
            Value::String(diag.stalled_task_id.clone()),
        );
        ev.insert("stuckStep".into(), Value::String(diag.stuck_step.clone()));
        ev.insert("idleSecs".into(), json!(diag.stalled_idle_secs));
        let _ = self.store.append(
            &self.store.journal_path(task_id),
            "task.stall_inspection_dispatched",
            ev,
        );
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": task_id,
                "stallInspectionDispatchedTo": target_agent,
            }),
        );

        Ok(json!({
            "ok": true,
            "taskId": task_id,
            "targetMode": mode,
            "targetAgentKey": target_agent,
            "lastActivityAt": last_activity_at,
            "diagnosis": diag,
        }))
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
                    let in_active = st.active.contains(&t.task_id);
                    let waiting_on_timer = !in_active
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
                        in_active,
                        t.title.clone(),
                        t.updated_at.clone(),
                    ))
                })
                .collect()
        };

        let mut stalled = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, is_subagent, in_active, title, fallback_updated_at) in candidates {
            let has_inflight_delegations = self.has_inflight_delegations(&tid);
            let callchain_stalled_leaf_is_self = if has_inflight_delegations && in_active {
                self.get_task(&tid)
                    .map(|proj_snap| {
                        let (_, diag_opt) = self.compute_callchain_activity_and_stall_at(
                            &proj_snap.snapshot,
                            proj_snap.waiting_on_timer,
                            stall_threshold_secs,
                            now,
                        );
                        diag_opt
                            .as_ref()
                            .is_some_and(|d| d.stalled_task_id == tid)
                    })
                    .unwrap_or(false)
            } else {
                false
            };
            if ha_operators::fsm::evaluate_stall_candidate_eligibility(
                ha_operators::fsm::StallCandidateFacts {
                    has_inflight_delegations,
                    is_active_turn_in_memory: in_active,
                    callchain_stalled_leaf_is_self,
                },
            ) == ha_operators::fsm::StallCandidateDisposition::SkipDelegatedStandby
            {
                continue;
            }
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

            let (_, stall_op, _) = ha_operators::fsm::evaluate_stall_watchdog_step(
                idle_secs,
                stall_threshold_secs,
                attempt,
            );
            match stall_op {
                ha_operators::fsm::StallWatchdogOp::Noop => continue,
                ha_operators::fsm::StallWatchdogOp::SelfWake => {
                    // Tier 1 (attempts 1..2): wake the stalled task ITSELF first without disturbing parent.
                    // Logged as `task.stall_self_wake` so it does NOT falsely count as real progress.
                    let self_nudge = format!(
                        "[框架自愈唤醒 第 {attempt}/2 次] 当前任务「{title}」（{tid}）已停滞 {idle_secs} 秒无真实进展（最长容许 5 分钟）。请立即检查当前执行状态并继续推进，若遇到外部阻塞请按合同回报派发方。"
                    );
                    let mut upd = BTreeMap::new();
                    upd.insert("nudge".into(), Value::String(self_nudge));
                    upd.insert("attempt".into(), Value::from(attempt as u64));
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!(
                            "停滞 {idle_secs} 秒无真实进展，框架已发起第 {attempt} 次自愈唤醒"
                        )),
                    );
                    let _ = self
                        .store
                        .append(&self.store.journal_path(&tid), "task.stall_self_wake", upd);
                    // Atomically mark `pending_requeue` BEFORE signalling `abort_tx` when active in RAM,
                    // so `ActiveTaskGuard::drop` deterministically re-enqueues the task with zero sleep race!
                    let (was_active, hung_abort_tx) = {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        let active_now = st.active.contains(&tid);
                        if active_now {
                            st.pending_requeue.insert(tid.clone());
                        }
                        (active_now, st.abort_txs.remove(&tid))
                    };
                    if let Some(tx) = hung_abort_tx {
                        let _ = tx.send(true);
                    }
                    if !was_active {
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
                ha_operators::fsm::StallWatchdogOp::AbortAndEscalate => {}
            }

            // Tier 2 (table-driven `AbortAndEscalate`): consecutive self-wakes failed -> abort stuck run, log explicit error, and escalate.
            let abort_tx = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.active.remove(&tid);
                st.queue.retain(|id| id != &tid);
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
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.tasks.insert(tid.clone(), rebuilt);
                st.patrol_woken_parents.remove(&count_key);
                st.patrol_woken_parents.remove(&format!("stall-last-progress:{tid}"));
            } else {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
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

            // Route parent wakeup strictly through `TASK_WAKEUP_DAG` (`wake_task_with_input_with_source`):
            // - NEVER overwrites `snap.directive` (preserving parent KV-cache prefix).
            // - Automatically `task.reopened`s a Delegated-Standby (`Succeeded`, non-Closed) parent.
            // - Schedules `pending_requeue` if parent is currently active in RAM.
            let mut woke_parent = false;
            if let Some(ref pid) = parent_tid_opt {
                let can_wake_parent = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(pid).is_some_and(|p| {
                        !p.archived
                            && p.stage != Some(TaskStage::Closed)
                            && !matches!(p.status, TaskStatus::Waiting | TaskStatus::Blocked)
                    })
                };
                if can_wake_parent {
                    let progress = format!("子任务 {tid} 连续自唤醒失败，框架已升级唤醒父级处理");
                    if let Ok(true) = self.wake_task_with_input_with_source(
                        pid,
                        &notice,
                        "watchdog_stall_escalated",
                        Some(&progress),
                        "framework_watchdog",
                    ) {
                        woke_parent = true;
                    }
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
        if !alerted.is_empty() {
            self.persist_watchdog_woken_state();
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
        // Always record/update a single deduplicated Priority Inbox notice first.
        let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: canonical_hub.clone(),
            project_id: project_id.map(ToString::to_string),
            category: ha_types::InboxCategory::Watchdog,
            priority: ha_types::InboxPriority::P2,
            title: "[生命周期守护提醒]".into(),
            summary: notice.chars().take(600).collect(),
            source: "framework-monitor".into(),
            dedupe_key: Some(format!("lifecycle:{canonical_hub}")),
            ref_task_id: None,
            ref_ticket_id: None,
        });
        // Zero-Queue Coalescing Law: if the Explicit/CEO hub is ALREADY active or queued,
        // NEVER spam `task.input` or force `pending_requeue` behind the running turn.
        let (hub_busy, idle_main) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let busy = st.active.iter().chain(st.queue.iter()).any(|aid| {
                st.tasks.get(aid).is_some_and(|t| {
                    ha_operators::fsm::effective_runtime_slot(t) == canonical_hub.as_str()
                })
            });
            if busy {
                (true, None)
            } else {
                let found = st
                    .tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && t.agent_key.as_deref() == Some(canonical_hub.as_str())
                            && Self::is_shared_main_session_task(t)
                            && !(t.stage != Some(TaskStage::Closed)
                                && matches!(t.status, TaskStatus::Waiting | TaskStatus::Blocked))
                    })
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .map(|t| (
                        t.task_id.clone(),
                        t.status,
                        t.stage == Some(TaskStage::Closed),
                    ));
                (false, found)
            }
        };
        if hub_busy {
            return;
        }
        if let Some((tid, status, is_closed)) = idle_main {
            if is_closed || status.is_terminal() {
                let mut reopen_data = BTreeMap::new();
                reopen_data.insert("reason".into(), Value::String("framework_watchdog".into()));
                let _ = self.store.append(
                    &self.store.journal_path(&tid),
                    "task.reopened",
                    reopen_data,
                );
            }
            let _ = self.record_task_input(
                &tid,
                &format!("[生命周期守护唤醒]\n{notice}"),
                "framework_watchdog",
                None,
                &[],
                false,
            );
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
        let mut coalesced_hub_notices: BTreeMap<String, (Option<String>, Vec<String>)> = BTreeMap::new();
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
                    let requires_human = snap
                        .pending_approval
                        .as_ref()
                        .map(|a| a.requires_human)
                        .unwrap_or(false);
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
                    let (_, coord_op, _) = ha_operators::fsm::evaluate_zombie_coord_step(
                        &ha_operators::fsm::ZombieCoordFacts {
                            requires_human,
                            has_live_adjudication,
                            prev_attempts,
                            cooldown_elapsed: (now_unix - last_wake_unix) >= retry_cooldown_secs,
                        },
                    );
                    let base_owner = ha_operators::escalation_op::normalize_manager_approver(
                        snap.pending_approval
                            .as_ref()
                            .map(|a| a.current_approver.as_str())
                            .or(snap.current_owner.as_deref())
                            .unwrap_or(""),
                        snap.project_id.as_deref(),
                    );
                    let wake_target = match coord_op {
                        ha_operators::fsm::ZombieCoordOp::Noop => continue,
                        ha_operators::fsm::ZombieCoordOp::ConvergeFailed => {
                            let reason = format!(
                                "[协调超时熔断] 内部协调任务「{}」（{tid}）已滞留 {idle_secs} 秒且 2 轮裁决唤醒后仍未收口，框架已自动将其收敛为终态 Failed，请按需在原业务 Ticket/Bug 入口重派。",
                                snap.title
                            );
                            let mut fail_data = BTreeMap::new();
                            fail_data
                                .insert("code".into(), Value::String("coordination_timeout".into()));
                            fail_data.insert("message".into(), Value::String(reason.clone()));
                            fail_data.insert("reason".into(), Value::String(reason.clone()));
                            let _ = self
                                .store
                                .append(&self.store.journal_path(&tid), "task.failed", fail_data);
                            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                                st.tasks.insert(tid.clone(), rebuilt);
                                st.patrol_woken_parents.remove(&retry_key);
                            } else {
                                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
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
                        ha_operators::fsm::ZombieCoordOp::WakeOwner => base_owner,
                        ha_operators::fsm::ZombieCoordOp::EscalateCeo => {
                            ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                        }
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
                    let _ = self.wake_manager_for_approval_triage(
                        &snap,
                        &wake_target,
                        "framework-monitor",
                        &notice,
                        "",
                    );
                    recovered.push(tid);
                }
                TaskStatus::ReadyForReview | TaskStatus::Queued => {
                    let is_rfr = snap.status == TaskStatus::ReadyForReview;
                    let dedup_key = if is_rfr {
                        format!("zombie-rfr:{tid}:{}", snap.updated_at)
                    } else {
                        format!("zombie-queued-dep:{tid}:{}", snap.updated_at)
                    };
                    let (has_live_children, parent_alive, failed_deps, already_deduped) = {
                        let st = self.read_state();
                        let live_kids = is_rfr
                            && st.tasks.values().any(|child| {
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
                            });
                        let alive_parent = if is_rfr {
                            snap.parent_task_id.as_deref().and_then(|pid| {
                                st.tasks.get(pid).and_then(|p| {
                                    (!p.archived
                                        && p.stage != Some(TaskStage::Closed)
                                        && !matches!(
                                            p.status,
                                            TaskStatus::Waiting | TaskStatus::Blocked
                                        ))
                                    .then(|| pid.to_string())
                                })
                            })
                        } else {
                            None
                        };
                        let failed: Vec<String> = if !is_rfr {
                            snap.depends_on
                                .iter()
                                .filter(|dep| {
                                    st.tasks.get(*dep).is_some_and(|d| {
                                        matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped)
                                    })
                                })
                                .cloned()
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let deduped = st.patrol_woken_parents.contains_key(&dedup_key);
                        (live_kids, alive_parent, failed, deduped)
                    };

                    let action = ha_operators::fsm::evaluate_zombie_non_blocked_recovery(
                        ha_operators::fsm::ZombieNonBlockedFacts {
                            is_ready_for_review: is_rfr,
                            is_queued: !is_rfr,
                            has_live_children,
                            already_deduped,
                            has_alive_parent: parent_alive.is_some(),
                            has_failed_deps: !failed_deps.is_empty(),
                            in_queue,
                        },
                    );
                    match action {
                        ha_operators::fsm::ZombieNonBlockedAction::Skip => continue,
                        ha_operators::fsm::ZombieNonBlockedAction::WakeAliveParentForReview => {
                            {
                                let mut st = self.write_state();
                                if st.patrol_woken_parents.contains_key(&dedup_key) {
                                    continue;
                                }
                                st.patrol_woken_parents.insert(dedup_key, "woken".into());
                            }
                            let pid = parent_alive
                                .expect("guaranteed by ZOMBIE_NON_BLOCKED_RECOVERY_TABLE");
                            let notice = format!(
                                "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {idle_secs} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
                                snap.title
                            );
                            let progress =
                                format!("子任务 {tid} 待验收未收口，框架已唤醒父任务验收");
                            let woke_parent = matches!(
                                self.wake_task_with_input_with_source(
                                    &pid,
                                    &notice,
                                    "watchdog_zombie_ready_for_review",
                                    Some(&progress),
                                    "framework_watchdog",
                                ),
                                Ok(true)
                            );
                            if !woke_parent {
                                let hub = self.resolve_registered_explicit_hub(&snap);
                                let _ = self.send_agent_comm(
                                    "framework-monitor",
                                    &hub,
                                    "孤儿待验收子任务收口提醒",
                                    &notice,
                                );
                                coalesced_hub_notices
                                    .entry(hub)
                                    .or_insert_with(|| (snap.project_id.clone(), Vec::new()))
                                    .1
                                    .push(notice);
                            }
                            recovered.push(tid);
                        }
                        ha_operators::fsm::ZombieNonBlockedAction::CoalesceExplicitHubReviewNotice => {
                            {
                                let mut st = self.write_state();
                                if st.patrol_woken_parents.contains_key(&dedup_key) {
                                    continue;
                                }
                                st.patrol_woken_parents.insert(dedup_key, "woken".into());
                            }
                            let notice = format!(
                                "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {idle_secs} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
                                snap.title
                            );
                            let hub = self.resolve_registered_explicit_hub(&snap);
                            let _ = self.send_agent_comm(
                                "framework-monitor",
                                &hub,
                                "孤儿待验收子任务收口提醒",
                                &notice,
                            );
                            coalesced_hub_notices
                                .entry(hub)
                                .or_insert_with(|| (snap.project_id.clone(), Vec::new()))
                                .1
                                .push(notice);
                            recovered.push(tid);
                        }
                        ha_operators::fsm::ZombieNonBlockedAction::CoalesceExplicitHubFailedDepNotice => {
                            {
                                let mut st = self.write_state();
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
                            coalesced_hub_notices
                                .entry(hub)
                                .or_insert_with(|| (snap.project_id.clone(), Vec::new()))
                                .1
                                .push(notice);
                            recovered.push(tid);
                        }
                        ha_operators::fsm::ZombieNonBlockedAction::ReEnqueueDroppedQueuedTask => {
                            let _ = self.enqueue(&tid);
                            recovered.push(tid);
                        }
                    }
                }
                _ => {}
            }
        }
        for (hub, (proj_id, notices)) in coalesced_hub_notices {
            if !notices.is_empty() {
                let merged = if notices.len() == 1 {
                    notices.into_iter().next().unwrap()
                } else {
                    format!(
                        "本轮守护巡检共合并 {} 项待收口/裁决事项：\n{}",
                        notices.len(),
                        notices.join("\n")
                    )
                };
                self.wake_explicit_hub_for_lifecycle(&hub, proj_id.as_deref(), &merged);
            }
        }
        if !recovered.is_empty() {
            self.persist_watchdog_woken_state();
        }
        recovered
    }
}

#[cfg(test)]
mod stall_diagnosis_and_recovery_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn callchain_last_activity_rolls_up_child_and_pinpoints_stalled_leaf_with_dispatch() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-diag-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("StallWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "修复导出超时".into(),
                    directive: "根因修复".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "子任务跑集成测试".into(),
                    directive: "执行测试".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let now = chrono::Utc::now();
        let ten_min_ago = (now - chrono::Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let twenty_sec_ago = (now - chrono::Duration::seconds(20))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        // Make parent Running & old (10m ago), child Running & active (20s ago)
        {
            let mut st = rt.state.write().unwrap();
            let p = st.tasks.get_mut(&parent.snapshot.task_id).unwrap();
            p.status = TaskStatus::Running;
            p.updated_at = ten_min_ago.clone();
            let c = st.tasks.get_mut(&child.snapshot.task_id).unwrap();
            c.status = TaskStatus::Running;
            c.updated_at = twenty_sec_ago.clone();
            c.plan_steps = vec![ha_types::PlanStep {
                id: "s1".into(),
                title: "编译并运行回归测试".into(),
                status: ha_types::PlanStepStatus::InProgress,
                previous_title: None,
            }];
            st.active.insert(parent.snapshot.task_id.clone());
            st.active.insert(child.snapshot.task_id.clone());
        }

        // 1) Active child means parent is NOT stalled and last_activity_at rolls up to child's 20s ago!
        let parent_snap = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
        let (last_act, diag_active) =
            rt.compute_callchain_activity_and_stall_at(&parent_snap, false, 300, now);
        assert_eq!(last_act, twenty_sec_ago);
        assert!(
            diag_active.is_none(),
            "parent with actively progressing child must NOT report stalled"
        );

        // 2) Now age child to 10m ago -> call-chain MUST pinpoint child & exact stuck step!
        {
            let mut st = rt.state.write().unwrap();
            let c = st.tasks.get_mut(&child.snapshot.task_id).unwrap();
            c.updated_at = ten_min_ago.clone();
        }
        let parent_snap2 = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
        let (last_act2, diag_stalled) =
            rt.compute_callchain_activity_and_stall_at(&parent_snap2, false, 300, now);
        assert_eq!(last_act2, ten_min_ago);
        let d = diag_stalled.expect("stalled child leaf must produce CallChainStallDiagnosis");
        assert!(d.suspected);
        assert_eq!(d.stalled_task_id, child.snapshot.task_id);
        assert_eq!(d.stuck_step, "计划步骤：编译并运行回归测试");
        assert_eq!(
            d.call_chain_path,
            vec![parent.snapshot.task_id.clone(), child.snapshot.task_id.clone()]
        );
        assert_eq!(d.explicit_target, explicit_key);

        // 3) One-click dispatch to Explicit Agent succeeds and appends audit event
        let disp = rt
            .dispatch_stall_inspection(&parent.snapshot.task_id, "explicit")
            .expect("dispatch_stall_inspection must succeed");
        assert_eq!(disp["ok"], true);
        assert_eq!(disp["targetAgentKey"].as_str(), Some(explicit_key.as_str()));
        let entries = rt
            .store
            .replay(&rt.store.journal_path(&parent.snapshot.task_id));
        assert!(
            entries
                .iter()
                .any(|e| e.kind == "task.stall_inspection_dispatched"),
            "stall inspection dispatch must be journaled"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_explicit_main_session_with_unfinished_input_recovers_on_restart() {
        let dir = std::env::temp_dir().join(format!(
            "ha-explicit-restart-recover-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg.clone(), true);
        let ws = rt.create_workspace("RecoverWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        // Simulate Explicit Main Session receiving a fresh Ticket input and getting cut off mid-run
        let exp = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "处理工单".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = exp.snapshot.task_id.clone();
        let jpath = rt.store.journal_path(&tid);
        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String("新派发的 Ticket tkt-0144".into()));
        rt.store.append(&jpath, "task.input", inp).unwrap();
        let mut st_ev = BTreeMap::new();
        st_ev.insert("holder".into(), Value::String(explicit_key.clone()));
        rt.store.append(&jpath, "task.started", st_ev).unwrap();
        drop(rt);

        // Boot a fresh runtime (skip_recovery = false -> runs real startup recovery)
        let rt_restarted = KernelRuntime::new(cfg, false);
        let recovered = rt_restarted.get_task(&tid).expect("task must reload");
        assert!(
            matches!(
                recovered.snapshot.status,
                TaskStatus::Queued | TaskStatus::Running | TaskStatus::Succeeded
            ),
            "interrupted Explicit Main Session with unfinished task.input MUST recover on restart, got {:?}",
            recovered.snapshot.status
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delegated_standby_parent_never_self_wakes_or_aborts_when_leaf_child_stalls() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-parent-protect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("StallProtectWS", &ws_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "父编排任务".into(),
                    directive: "派发子任务并等待".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(explicit_key),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let child = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "卡死的叶子 Worker".into(),
                    directive: "执行构建".into(),
                    project_id: Some(proj_id),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    creator_id: Some(implicit_key),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let parent_tid = parent.snapshot.task_id.clone();
        let child_tid = child.snapshot.task_id.clone();
        let mut st_ev = BTreeMap::new();
        st_ev.insert("note".into(), Value::String("started".into()));
        rt.store
            .append(&rt.store.journal_path(&parent_tid), "task.started", st_ev.clone())
            .unwrap();
        rt.store
            .append(&rt.store.journal_path(&child_tid), "task.started", st_ev)
            .unwrap();
        {
            let p_rebuilt = rt.store.rebuild_task_snapshot(&parent_tid).unwrap();
            let c_rebuilt = rt.store.rebuild_task_snapshot(&child_tid).unwrap();
            let mut st = rt.write_state();
            st.tasks.insert(parent_tid.clone(), p_rebuilt);
            st.tasks.insert(child_tid.clone(), c_rebuilt);
            // Even if parent were in `active` or parked in standby, only leaf child may be targeted.
            st.active.insert(child_tid.clone());
        }

        let future_now = chrono::Utc::now() + chrono::Duration::seconds(600);
        // Ticks 1 & 2: self-wake ONLY the stalled leaf child, NEVER the parent.
        for tick in 1..=2 {
            let alerted = rt.detect_stalled_active_tasks_at(300, future_now);
            assert_eq!(
                alerted,
                vec![child_tid.clone()],
                "tick {tick}: only leaf child must be self-woken, never parent"
            );
        }
        // Tick 3: leaf child hits AbortAndEscalate (`stall_aborted`) and wakes parent cleanly.
        let alerted_3 = rt.detect_stalled_active_tasks_at(300, future_now);
        assert_eq!(
            alerted_3,
            vec![child_tid.clone()],
            "tick 3: only leaf child must abort, never collateral-kill parent"
        );

        let parent_entries = rt.store.replay(&rt.store.journal_path(&parent_tid));
        assert!(
            !parent_entries.iter().any(|e| e.kind == "task.stall_self_wake"),
            "delegating parent must receive ZERO task.stall_self_wake entries"
        );
        assert!(
            !parent_entries.iter().any(|e| e.kind == "task.failed"),
            "delegating parent must NEVER be collateral-aborted into task.failed"
        );
        let child_after = rt.get_task(&child_tid).unwrap().snapshot;
        assert_eq!(child_after.status, TaskStatus::Failed);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
