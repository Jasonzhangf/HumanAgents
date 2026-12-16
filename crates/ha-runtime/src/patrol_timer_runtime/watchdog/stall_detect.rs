use super::*;

impl KernelRuntime {
    /// Returns the latest durable work event. Lease, queue, start, heartbeat, retry, error and
    /// watchdog records are excluded, so Runtime bookkeeping cannot refresh this evidence. Retry
    /// backoff and an already journaled restart are derived from this same replay.
    fn last_real_progress_timestamp(
        &self,
        tid: &str,
        fallback_created_at: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<(chrono::DateTime<chrono::Utc>, String, bool, bool)> {
        struct FoldState {
            retry_backoff_pending: bool,
            progress: Option<(chrono::DateTime<chrono::Utc>, String)>,
            restarted_evidence_keys: std::collections::HashSet<String>,
        }
        let folded = self.store.replay_fold(
            &self.store.journal_path(tid),
            FoldState {
                retry_backoff_pending: false,
                progress: None,
                restarted_evidence_keys: std::collections::HashSet::new(),
            },
            |st, entry| {
                st.retry_backoff_pending = if entry.kind == "task.retry" {
                    entry
                        .data
                        .get("delayMs")
                        .and_then(Value::as_u64)
                        .is_some_and(|delay_ms| {
                            chrono::DateTime::parse_from_rfc3339(&entry.ts)
                                .ok()
                                .is_some_and(|at| {
                                    i128::from(
                                        now.signed_duration_since(at.with_timezone(&chrono::Utc))
                                            .num_milliseconds(),
                                    ) < i128::from(delay_ms)
                                })
                        })
                } else {
                    false
                };
                if ha_operators::fsm::is_stall_progress_event(
                    &entry.kind,
                    entry.data.get("ok").and_then(Value::as_bool),
                ) {
                    st.progress = chrono::DateTime::parse_from_rfc3339(&entry.ts)
                        .ok()
                        .map(|dt| {
                            (
                                dt.with_timezone(&chrono::Utc),
                                format!("{}:{}", entry.seq, entry.ts),
                            )
                        });
                }
                if entry.kind == "task.stalled"
                    && entry.data.get("restartRequested").and_then(Value::as_bool) == Some(true)
                {
                    if let Some(key) = entry.data.get("progressEvidence").and_then(Value::as_str) {
                        st.restarted_evidence_keys.insert(key.to_string());
                    }
                }
            },
        );
        let (timestamp, evidence_key) = folded.progress.or_else(|| {
            chrono::DateTime::parse_from_rfc3339(fallback_created_at)
                .ok()
                .map(|dt| {
                    (
                        dt.with_timezone(&chrono::Utc),
                        format!("created:{fallback_created_at}"),
                    )
                })
        })?;
        let restart_already_recorded = folded.restarted_evidence_keys.contains(&evidence_key);
        Some((
            timestamp,
            evidence_key,
            restart_already_recorded,
            folded.retry_backoff_pending,
        ))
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
             请立即调用 `swarm.read({{ taskId: \"{}\" }})` 核查真实进度，并自主决定处置动作：\n\
             1. 若确认仍在等待长命令/构建：记录观察结论即可，不要误杀；\n\
             2. 若确认已停止推理或陷入死循环：立即通过 `swarm.send` 发送纠偏指令、调用 `task.resume` 唤醒，或调用 `task.close` 关闭后重派最小替代任务。",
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
    /// Checks durable work evidence and requests one same-task restart for each unique stalled
    /// evidence id. Queue/start/heartbeat/retry records cannot reset the evidence cursor.
    pub fn detect_stalled_active_tasks_at(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let candidates: Vec<(String, bool, String)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter_map(|t| {
                    if t.archived
                        || t.stage == Some(TaskStage::Closed)
                        || t.status != TaskStatus::Running
                        || ha_operators::fsm::task_fsm_op::task_waits_for_approval(t)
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
                    Some((
                        t.task_id.clone(),
                        in_active,
                        t.created_at.clone(),
                    ))
                })
                .collect()
        };

        let mut stalled = Vec::new();
        for (tid, in_active, fallback_updated_at) in candidates {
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
            let Some((last_dt, evidence_key, restart_already_recorded, retry_backoff_pending)) =
                self.last_real_progress_timestamp(&tid, &fallback_updated_at, now)
            else {
                continue;
            };
            let idle_secs = now.signed_duration_since(last_dt).num_seconds();
            let (_, stall_op, _) = ha_operators::fsm::evaluate_stall_watchdog_step(
                idle_secs,
                stall_threshold_secs,
                retry_backoff_pending,
                restart_already_recorded,
            );
            if stall_op == ha_operators::fsm::StallWatchdogOp::RestartOnce {
                stalled.push((tid, idle_secs, evidence_key));
            }
        }

        let mut alerted = Vec::new();
        for (tid, idle_secs, evidence_key) in stalled {
            let inflight_key = format!("stall-restart-inflight:{tid}:{evidence_key}");
            {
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
                    continue;
                }
                if st.patrol_woken_parents.contains_key(&inflight_key) {
                    continue;
                }
                st.patrol_woken_parents
                    .insert(inflight_key.clone(), "journal_pending".into());
            }

            let mut upd = BTreeMap::new();
            upd.insert(
                "reason".into(),
                Value::String("no_effective_progress".into()),
            );
            upd.insert("progressEvidence".into(), Value::String(evidence_key));
            upd.insert("idleSecs".into(), Value::from(idle_secs));
            upd.insert("restartRequested".into(), Value::Bool(true));
            if let Err(error) = self.store.append(&self.store.journal_path(&tid), "task.stalled", upd) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .remove(&inflight_key);
                eprintln!("ERROR: could not persist task.stalled for {tid}; runtime was left untouched: {error}");
                continue;
            }
            // Journal first; only a durable restart decision may reserve cancellation/requeue.
            // ActiveTaskGuard releases the old run and lease, then re-admits this exact task.
            let (was_active, hung_abort_tx) = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.patrol_woken_parents.remove(&inflight_key);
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
                "task.stalled",
                json!({
                    "taskId": tid,
                    "idleSecs": idle_secs,
                    "restartRequested": true,
                }),
            );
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
        let board_recovered = self.check_and_unstick_swarm_board_deadlocks_with_threshold(60);
        for tid in board_recovered {
            if !recovered.contains(&tid) {
                recovered.push(tid);
            }
        }
        recovered
    }

    pub(crate) fn check_and_unstick_swarm_board_deadlocks_with_threshold(
        self: &Arc<Self>,
        min_idle_secs: u64,
    ) -> Vec<String> {
        let now = chrono::Utc::now();
        let (candidates, active_set, queue_set): (
            Vec<TaskSnapshot>,
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        ) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let list = st
                .tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .cloned()
                .collect();
            (list, st.active.clone(), st.queue.iter().cloned().collect())
        };

        let mut woken = Vec::new();
        for snap in &candidates {
            if active_set.contains(&snap.task_id) || queue_set.contains(&snap.task_id) {
                continue;
            }
            let Ok(updated_dt) = chrono::DateTime::parse_from_rfc3339(&snap.updated_at) else {
                continue;
            };
            let idle_secs = now
                .signed_duration_since(updated_dt.with_timezone(&chrono::Utc))
                .num_seconds();
            if idle_secs < min_idle_secs as i64 {
                continue;
            }

            let root_id = self.resolve_swarm_root_task_id(&snap.task_id);
            let board_path = self.swarm_board_path(&root_id);

            // 1. Re-read live task state immediately before emitting `board-monitor:` so
            // concurrent direct Board delivery (`swarm_board.rs`) cannot race a stale snapshot.
            let (fresh_snap, live_active_or_queued) = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                let cur = st.tasks.get(&snap.task_id).cloned();
                let busy = st.active.contains(&snap.task_id)
                    || st.queue.iter().any(|id| id == &snap.task_id);
                (cur, busy)
            };
            let archived_or_closed = fresh_snap
                .as_ref()
                .is_some_and(|s| s.archived || s.stage == Some(TaskStage::Closed));
            let status_eligible = fresh_snap.as_ref().is_some_and(|s| {
                matches!(
                    s.status,
                    TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::Stopped
                )
            });
            let board_exists = board_path.exists();
            let unseen = if let Some(ref fresh) = fresh_snap.as_ref().filter(|_| {
                !live_active_or_queued && !archived_or_closed && status_eligible && board_exists
            }) {
                let cursor = fresh.last_board_seq.unwrap_or(0);
                self.unseen_matching_board_messages(&root_id, fresh, cursor)
            } else {
                Vec::new()
            };
            if ha_operators::subjects::s7_watchdog_repair_plan::evaluate_board_monitor_wake_gate(
                ha_operators::subjects::s7_watchdog_repair_plan::BoardMonitorWakeGateFacts {
                    live_snapshot_present: fresh_snap.is_some(),
                    active_or_queued: live_active_or_queued,
                    archived_or_closed,
                    status_eligible,
                    board_file_exists: board_exists,
                    has_unseen_matching: !unseen.is_empty(),
                },
            ) == ha_operators::subjects::s7_watchdog_repair_plan::BoardMonitorWakeGateDecision::WakeMonitor
            {
                if let Some(last) = unseen.last() {
                    let ev_id = format!("board-monitor:{root_id}:{}:{}", last.seq, snap.task_id);
                    let digest = Self::format_board_entries_digest(&unseen);
                    if let Ok(true) = self.wake_task_with_correlated_input(
                        &snap.task_id,
                        &digest,
                        "swarm_board_monitor_catchup",
                        Some("Swarm 监测补发未读 @提及"),
                        "swarm_board",
                        Some(&ev_id),
                    ) {
                        if let Err(err) = self.record_task_board_cursor(&snap.task_id, last.seq) {
                            eprintln!("[swarm-monitor] record cursor {}: {err}", snap.task_id);
                        }
                        woken.push(snap.task_id.clone());
                        continue;
                    }
                }
            }

            // 2. If a Swarm root Leader is parked in Waiting while all children are terminal, wake only the Leader.
            if snap.task_id == root_id
                && snap.parent_task_id.is_none()
                && snap.status == TaskStatus::Waiting
            {
                let children: Vec<&TaskSnapshot> = candidates
                    .iter()
                    .filter(|c| c.task_id != root_id && c.parent_task_id.as_deref() == Some(root_id.as_str()))
                    .collect();
                if children.is_empty() {
                    continue;
                }
                let any_live_child = children.iter().any(|c| {
                    active_set.contains(&c.task_id)
                        || queue_set.contains(&c.task_id)
                        || matches!(
                            c.status,
                            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                        )
                });
                if any_live_child {
                    continue;
                }
                let latest_child_ts = children
                    .iter()
                    .map(|c| c.updated_at.as_str())
                    .max()
                    .unwrap_or("");
                let dedup_key = format!("swarm-monitor-root:{root_id}:{latest_child_ts}");
                {
                    let mut st = self.write_state();
                    if st.patrol_woken_parents.contains_key(&dedup_key) {
                        continue;
                    }
                    st.patrol_woken_parents.insert(dedup_key, "woken".into());
                }
                let ok_posted = self
                    .post_swarm_board_message(
                        &root_id,
                        None,
                        "Swarm Monitor",
                        "monitor",
                        "note",
                        &format!(
                            "[Swarm Monitor] @leader 下属 {} 个成员任务均已停止/终态且超过 {}s 无推进，请验收交付或调用 task.close 收口。",
                            children.len(),
                            min_idle_secs
                        ),
                        &[],
                    )
                    .is_ok();
                if !ok_posted {
                    if let Err(err) = self.wake_task_with_input_with_source(
                        &root_id,
                        "[Swarm Monitor] 下属成员均已结束且根任务滞留 Waiting，请验收结果并收口。",
                        "swarm_board_monitor_root_wake",
                        Some("所有子任务已结束，唤醒 Leader 验收收口"),
                        "framework_watchdog",
                    ) {
                        eprintln!("[swarm-monitor] fallback wake {root_id}: {err}");
                    }
                }
                woken.push(root_id);
            }
        }
        woken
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
        let alerted = rt.detect_stalled_active_tasks_at(300, future_now);
        assert_eq!(
            alerted,
            vec![child_tid.clone()],
            "tick 3: only leaf child must request recovery, never affect the parent"
        );
        assert!(rt.detect_stalled_active_tasks_at(300, future_now).is_empty());

        let parent_entries = rt.store.replay(&rt.store.journal_path(&parent_tid));
        assert!(
            !parent_entries.iter().any(|e| e.kind == "task.stall_self_wake"),
            "delegating parent must receive ZERO task.stall_self_wake entries"
        );
        assert!(
            !parent_entries.iter().any(|e| e.kind == "task.failed"),
            "delegating parent must NEVER be collateral-aborted into task.failed"
        );
        let child_entries = rt.store.replay(&rt.store.journal_path(&child_tid));
        assert!(
            !child_entries.iter().any(|e| e.kind == "task.failed"),
            "stall recovery must preserve the same task and checkpoint"
        );
        assert!(
            child_entries.iter().any(|e| {
                e.kind == "task.stalled"
                    && e.data.get("restartRequested") == Some(&Value::Bool(true))
            }),
            "the existing watchdog event must record the one-shot restart decision"
        );
        assert!(
            rt.read_state().pending_requeue.contains(&child_tid),
            "active task restart must wait for ActiveTaskGuard to release its lease"
        );
        let before = child_entries.iter().filter(|e| e.kind == "task.stalled").count();
        let repeated = rt.detect_stalled_active_tasks_at(300, future_now);
        assert!(repeated.is_empty(), "same stall evidence must not start a second recovery");
        let after = rt.store.replay(&rt.store.journal_path(&child_tid));
        assert_eq!(
            after.iter().filter(|e| e.kind == "task.stalled").count(),
            before,
            "duplicate checks must not duplicate recovery nudges"
        );

        let retry = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "bounded provider retry".into(),
                    directive: "complete after retry backoff".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let retry_tid = retry.snapshot.task_id.clone();
        let started_at = chrono::Utc::now();
        let mut started = BTreeMap::new();
        started.insert("note".into(), Value::String("retry runtime started".into()));
        rt.store
            .append(&rt.store.journal_path(&retry_tid), "task.started", started)
            .unwrap();
        let mut retry_delay = BTreeMap::new();
        retry_delay.insert("delayMs".into(), Value::from(60_000_u64));
        retry_delay.insert("attempt".into(), Value::from(1_u64));
        rt.store
            .append(&rt.store.journal_path(&retry_tid), "task.retry", retry_delay)
            .unwrap();
        let rebuilt = rt.store.rebuild_task_snapshot(&retry_tid).unwrap();
        {
            let mut st = rt.write_state();
            st.tasks.insert(retry_tid.clone(), rebuilt);
            st.active.insert(retry_tid.clone());
        }
        assert!(
            !rt.detect_stalled_active_tasks_at(5, started_at + chrono::Duration::seconds(20))
                .contains(&retry_tid),
            "watchdog must leave a task alone during its journaled bounded retry delay"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stalled_journal_write_failure_does_not_claim_or_stop_runtime() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-journal-failure-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "journal failure stall".into(),
                    directive: "must remain active if stall cannot be recorded".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let task_id = task.task_id.clone();
        rt.store
            .append(
                &rt.store.journal_path(&task_id),
                "task.started",
                BTreeMap::new(),
            )
            .unwrap();
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        {
            let mut st = rt.write_state();
            st.tasks.insert(
                task_id.clone(),
                rt.store.rebuild_task_snapshot(&task_id).unwrap(),
            );
            st.active.insert(task_id.clone());
            st.abort_txs.insert(task_id.clone(), abort_tx);
        }

        let journal = rt.store.journal_path(&task_id);
        std::fs::remove_file(&journal).unwrap();
        std::fs::create_dir(&journal).unwrap();
        let result = rt.detect_stalled_active_tasks_at(
            1,
            chrono::Utc::now() + chrono::Duration::seconds(600),
        );

        assert!(result.is_empty(), "an unrecorded restart is not acknowledged");
        assert!(!*abort_rx.borrow(), "journal failure must not cancel the active Runtime");
        let state = rt.read_state();
        assert!(state.active.contains(&task_id));
        assert!(!state.pending_requeue.contains(&task_id));
        assert!(!state
            .patrol_woken_parents
            .keys()
            .any(|key| key.starts_with(&format!("stall-restart-inflight:{task_id}:"))));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn record_task_real_progress_unifies_activity_version_and_stall_table() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stall-progress-sync-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Single-source progress sync".into(),
                    directive: "check".into(),
                    agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = task.task_id.clone();

        let now = chrono::Utc::now();
        let t_old = (now - chrono::Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t_fail = (now - chrono::Duration::seconds(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let t_ok = (now - chrono::Duration::seconds(5))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        {
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&tid) {
                s.status = TaskStatus::Running;
                s.created_at = t_old.clone();
                s.updated_at = t_old.clone();
            }
            st.active.insert(tid.clone());
        }

        // Initial progress records t_old
        let v0 = rt.tasks_version();
        assert_eq!(
            rt.record_task_real_progress(&tid, "model.text", None, &t_old, Some("初始输出"))
                .as_deref(),
            Some(t_old.as_str())
        );
        let v1 = rt.tasks_version();
        assert!(v1 > v0, "real progress must bump tasks_version");

        // Endpoint start and failed tool result must NOT advance last_activity_at or bump version
        rt.note_task_live_endpoint(&tid, "rcc-codex", "gpt-5.4");
        assert_eq!(
            rt.record_task_real_progress(&tid, "tool.result", Some(false), &t_fail, Some("失败重试"))
                .as_deref(),
            Some(t_old.as_str()),
            "failed tool.result must never mask stall last_activity_at"
        );
        assert_eq!(rt.tasks_version(), v1);

        let snap_mid = rt.get_task(&tid).unwrap().snapshot;
        let (act_mid, diag_mid) = rt.compute_callchain_activity_and_stall_at(&snap_mid, false, 300, now);
        assert_eq!(act_mid, t_old);
        assert!(diag_mid.is_some(), "task with only old progress + failed tool must stay stalled");

        // Successful tool.result advances last_activity_at, bumps tasks_version, and clears stall!
        assert_eq!(
            rt.record_task_real_progress(&tid, "tool.result", Some(true), &t_ok, Some("完成工具"))
                .as_deref(),
            Some(t_ok.as_str())
        );
        assert!(rt.tasks_version() > v1);
        let snap_ok = rt.get_task(&tid).unwrap().snapshot;
        let (act_ok, diag_ok) = rt.compute_callchain_activity_and_stall_at(&snap_ok, false, 300, now);
        assert_eq!(act_ok, t_ok);
        assert!(diag_ok.is_none(), "real progress must clear stall diagnosis immediately");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
