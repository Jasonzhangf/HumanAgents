use super::*;

impl KernelRuntime {
    pub(crate) fn mark_agent_busy_in_state(st: &mut RuntimeState, agent_key: &str) {
        st.agent_idle_since.remove(agent_key.trim());
    }

    pub(crate) fn is_agent_busy_for_timer_in_state(
        st: &RuntimeState,
        agent_key: &str,
        excluded_timer_task_id: Option<&str>,
    ) -> bool {
        let ak = agent_key.trim();
        if st.active_intakes.values().any(|r| r.agent_key == ak) {
            return true;
        }
        // Transitive dependency exclusion: multi-hop downstream queued tasks waiting on the
        // timer-parked task (`T1 <- T2 <- T3`) must not count as independent busy work and
        // deadlock `T1`'s timer.
        let mut excluded_chain: HashSet<&str> = HashSet::new();
        if let Some(ex) = excluded_timer_task_id {
            excluded_chain.insert(ex);
            loop {
                let mut added = false;
                for t in st.tasks.values() {
                    if !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && !excluded_chain.contains(t.task_id.as_str())
                        && t.depends_on
                            .iter()
                            .any(|d| excluded_chain.contains(d.as_str()))
                    {
                        excluded_chain.insert(t.task_id.as_str());
                        added = true;
                    }
                }
                if !added {
                    break;
                }
            }
        }
        st.tasks.values().any(|t| {
            if t.archived || t.stage == Some(TaskStage::Closed) {
                return false;
            }
            let owned = t.agent_key.as_deref() == Some(ak)
                || t.current_owner.as_deref() == Some(ak);
            if !owned {
                return false;
            }
            if st.active.contains(&t.task_id) {
                return true;
            }
            if (st.queue.iter().any(|q| q == &t.task_id) || t.status == TaskStatus::Queued)
                && !excluded_chain.contains(t.task_id.as_str())
            {
                return true;
            }
            let waiting_on_timer = st
                .pending_timers
                .values()
                .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
            let waiting_on_managed_exec = st.managed_exec_jobs.values().any(|job| {
                job.task_id == t.task_id
                    && (job.status == ha_types::ManagedExecStatus::Running || !job.delivered)
            });
            if waiting_on_timer || waiting_on_managed_exec {
                return false;
            }
            t.status == TaskStatus::Running
        })
    }

    pub(crate) fn refresh_agent_idle_since_in_state(
        st: &mut RuntimeState,
        agent_key: &str,
        excluded_timer_task_id: Option<&str>,
    ) -> (bool, u64) {
        let ak = agent_key.trim();
        if ak.is_empty() {
            return (false, ha_operators::fsm::TIMER_IDLE_DEBOUNCE_SECS);
        }
        if Self::is_agent_busy_for_timer_in_state(st, ak, excluded_timer_task_id) {
            st.agent_idle_since.remove(ak);
            return (true, 0);
        }
        let now = tokio::time::Instant::now();
        let since = *st.agent_idle_since.entry(ak.to_string()).or_insert(now);
        (false, now.saturating_duration_since(since).as_secs())
    }

    pub(crate) fn cancel_timers_for_task_in_state(st: &mut RuntimeState, task_id: &str) -> bool {
        let before = st.pending_timers.len();
        st.pending_timers
            .retain(|_, existing| existing.task_id.as_deref() != Some(task_id));
        st.pending_timers.len() != before
    }

    pub(crate) fn cancel_timers_for_task(&self, task_id: &str) {
        let removed = {
            let mut st = self.write_state();
            Self::cancel_timers_for_task_in_state(&mut st, task_id)
        };
        if removed {
            self.save_pending_timers();
        }
    }

    /// Returns `true` if `task_id` currently has an active built-in timer scheduled.
    pub fn has_pending_timer(&self, task_id: &str) -> bool {
        self.read_state().pending_timers.values().any(|tmr| tmr.task_id.as_deref() == Some(task_id))
    }

    pub(crate) fn save_pending_timers(&self) {
        let items: Vec<TimerScheduleRecord> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pending_timers
            .values()
            .cloned()
            .collect();
        if let Err(e) = ha_store::write_json_document(
            &self.config.data_root.join("pending-timers.json"),
            &items,
        ) {
            eprintln!("[ha-runtime] save_pending_timers failed: {e}");
        }
    }

    pub(crate) fn restore_pending_timers(self: &Arc<Self>) {
        let path = self.config.data_root.join("pending-timers.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(items) = serde_json::from_str::<Vec<TimerScheduleRecord>>(&raw) else {
            return;
        };
        let now = chrono::Utc::now();
        for rec in items {
            let remaining_secs = chrono::DateTime::parse_from_rfc3339(&rec.fire_at)
                .ok()
                .map(|dt| {
                    dt.with_timezone(&chrono::Utc)
                        .signed_duration_since(now)
                        .num_seconds()
                        .max(1) as u64
                })
                .unwrap_or(1);
            {
                let mut st = self
                    .state
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                st.pending_timers.insert(rec.timer_id.clone(), rec.clone());
                Self::refresh_agent_idle_since_in_state(
                    &mut st,
                    &rec.holder_agent,
                    rec.task_id.as_deref(),
                );
            }
            self.spawn_timer_task(rec, remaining_secs);
        }
    }

    fn spawn_timer_task(self: &Arc<Self>, rec: TimerScheduleRecord, wait_secs: u64) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
            use ha_operators::retry_op::{run_with_retry, RetryError, MAX_TRANSIENT_RETRIES};
            use PatrolTickOutcome::*;
            let notice = format!(
                "[内置定时器唤醒 {}] 定时等待（{} 秒）已到期。等待原因：{}。请立即继续推进任务。",
                rec.timer_id, rec.delay_secs, rec.reason
            );
            let delivered = run_with_retry(MAX_TRANSIENT_RETRIES, 1000, |_| async {
                loop {
                    if !rt.read_state().pending_timers.contains_key(&rec.timer_id) {
                        return Ok(Inactive);
                    }
                    // A queued sibling may be waiting on this task. Only the scheduler
                    // decides when a bound wake can run alongside other work.
                    let outcome = if let Some(tid) = &rec.task_id {
                        rt.commit_timer_wake(tid, &rec.timer_id, &notice)
                    } else {
                        let admission = {
                            let mut st = rt.write_state();
                            if !st.pending_timers.contains_key(&rec.timer_id) {
                                Ok(ha_operators::fsm::TimerFireAdmissionAction::DropInactive)
                            } else {
                                let agent_paused = KernelRuntime::is_agent_paused_in_state(&st, &rec.holder_agent);
                                let (agent_busy, idle_secs) = KernelRuntime::refresh_agent_idle_since_in_state(
                                    &mut st,
                                    &rec.holder_agent,
                                    None,
                                );
                                ha_operators::fsm::evaluate_timer_fire_admission(
                                    ha_operators::fsm::TimerFireAdmissionFacts {
                                        timer_present: true,
                                        target_inactive_or_delivered: false,
                                        agent_paused,
                                        agent_busy,
                                        idle_debounce_satisfied: idle_secs
                                            >= ha_operators::fsm::TIMER_IDLE_DEBOUNCE_SECS,
                                    },
                                )
                                .map_err(KernelError::Invalid)
                            }
                        };
                        match admission {
                            Ok(ha_operators::fsm::TimerFireAdmissionAction::DropInactive) => Ok(Inactive),
                            Ok(ha_operators::fsm::TimerFireAdmissionAction::DeferBusyOrJitter) => Ok(DeferredBusy),
                            Ok(ha_operators::fsm::TimerFireAdmissionAction::FireNow) => rt
                                .send_agent_comm("timer-wakeup", &rec.holder_agent, "内置定时器到期唤醒", &notice)
                                .map(|()| Sent),
                            Err(err) => Err(err),
                        }
                    };
                    match outcome {
                        Ok(DeferredBusy) => tokio::time::sleep(std::time::Duration::from_secs(5)).await,
                        result => return result.map_err(|err| RetryError {
                            code: "timer.delivery".into(),
                            retryable: matches!(err, KernelError::Io(_)),
                            message: err.to_string(),
                        }),
                    }
                }
            }, |attempt, _, err| eprintln!("[timers] {} retry {attempt}: {err}", rec.timer_id)).await;
            let outcome = match delivered {
                Ok(outcome) => outcome,
                Err(err) => {
                    if rt.write_state().pending_timers.remove(&rec.timer_id).is_none() {
                        return;
                    }
                    rt.save_pending_timers();
                    let tid = rec.task_id.as_deref();
                    if let Some(id) = tid {
                        rt.report_admission_error(id, ha_operators::fsm::task_fsm_op::StartFailure::Requeue,
                            &KernelError::Invalid(err.to_string()));
                    } else {
                        eprintln!("[timers] {} delivery failed: {err}", rec.timer_id);
                    }
                    let project = ha_types::project_id_from_agent_key(&rec.holder_agent);
                    let target = ha_types::default_explicit_agent_for_project(project);
                    let title = tid.and_then(|id| rt.read_state().tasks.get(id).map(|t| t.title.clone()));
                    let task = tid.filter(|_| title.is_some());
                    let message = if task.is_some() {
                        "定时唤醒失败。请检查任务存储能否写入，恢复后打开原任务，按当前状态选择可用操作。"
                    } else {
                        "定时提醒未能送达。请检查目标是否仍存在，确认后重新安排提醒。"
                    };
                    if ha_operators::subjects::s11_projection::evaluate_session_chat_persistence(
                        "timer_delivery",
                    )
                    .is_ok_and(|d| d.persist_to_chat)
                    {
                        rt.append_human_event_chat(&target, task, json!({
                            "kind": "timer_delivery", "status": "failed", "taskTitle": title,
                            "taskId": task, "projectId": project, "summary": message,
                        }), message);
                    }
                    return;
                }
            };
            if rec.task_id.is_none() || outcome == Inactive {
                rt.write_state().pending_timers.remove(&rec.timer_id);
            }
            rt.save_pending_timers();
            if outcome == Inactive { return; }
            if rec.task_id.is_some() { rt.drain_queue(); }
            rt.broadcast_update(
                "timer.fired",
                json!({
                    "timerId": rec.timer_id,
                    "holderAgent": rec.holder_agent,
                    "taskId": rec.task_id,
                }),
            );
        });
    }

    /// Built-in one-shot timer wakeup (replaces shell `sleep` for waits > 2 minutes).
    /// Bound timers resume through the task queue. Agent reminders wait for an idle agent.
    pub fn schedule_timer(
        self: &Arc<Self>,
        holder_agent: &str,
        task_id: Option<String>,
        delay_secs: u64,
        reason: &str,
    ) -> TimerScheduleRecord {
        let clamped_secs = delay_secs.clamp(5, 86_400);
        let timer_id = format!("tmr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let fire_at = (chrono::Utc::now() + chrono::Duration::seconds(clamped_secs as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let rec = TimerScheduleRecord {
            timer_id: timer_id.clone(),
            holder_agent: holder_agent.to_string(),
            task_id: task_id.clone(),
            delay_secs: clamped_secs,
            reason: reason.to_string(),
            fire_at,
        };
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            // Deduplicate: replace any older pending timer for the same (holder_agent, task_id)
            // so timers never stack up and fight with task dispatch.
            st.pending_timers.retain(|_, existing| {
                !(existing.holder_agent == holder_agent && existing.task_id == task_id)
            });
            st.pending_timers.insert(timer_id, rec.clone());
            Self::refresh_agent_idle_since_in_state(&mut st, holder_agent, task_id.as_deref());
        }
        self.save_pending_timers();
        self.spawn_timer_task(rec.clone(), clamped_secs);
        rec
    }
}
