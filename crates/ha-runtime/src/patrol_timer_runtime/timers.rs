use std::sync::Arc;
use super::*;
use pipeline_runtime::operators::parse_gate;

pub(crate) const TIMER_TRANSIENT_IO_DEFER_SECS: u64 = 60;

impl KernelRuntime {
    pub(crate) fn mark_agent_busy_in_state(st: &mut TaskSchedulerState, agent_key: &str) {
        st.agent_idle_since.remove(agent_key.trim());
    }

    pub(crate) fn is_agent_busy_for_timer_in_state(
        sched: &TaskSchedulerState,
        exec_pool: &ManagedExecPoolState,
        agent_key: &str,
        excluded_timer_task_id: Option<&str>,
    ) -> bool {
        let ak = agent_key.trim();
        if sched.active_intakes.values().any(|r| r.agent_key == ak) {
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
                for t in sched.tasks.values() {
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
        sched.tasks.values().any(|t| {
            if t.archived || t.stage == Some(TaskStage::Closed) {
                return false;
            }
            let owned = t.agent_key.as_deref() == Some(ak)
                || t.current_owner.as_deref() == Some(ak);
            if !owned {
                return false;
            }
            if sched.active.contains(&t.task_id) {
                return true;
            }
            if (sched.queue.iter().any(|q| q == &t.task_id) || t.status == TaskStatus::Queued)
                && !excluded_chain.contains(t.task_id.as_str())
            {
                return true;
            }
            let waiting_on_timer = exec_pool
                .pending_timers
                .values()
                .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
            let waiting_on_managed_exec =
                Self::has_pending_managed_exec_in_state(exec_pool, &t.task_id);
            if waiting_on_timer || waiting_on_managed_exec {
                return false;
            }
            t.status == TaskStatus::Running
        })
    }

    pub(crate) fn refresh_agent_idle_since_in_state(
        sched: &mut TaskSchedulerState,
        exec_pool: &ManagedExecPoolState,
        agent_key: &str,
        excluded_timer_task_id: Option<&str>,
    ) -> (bool, u64) {
        let ak = agent_key.trim();
        if ak.is_empty() {
            return (false, ha_operators::fsm::TIMER_IDLE_DEBOUNCE_SECS);
        }
        if Self::is_agent_busy_for_timer_in_state(sched, exec_pool, ak, excluded_timer_task_id) {
            sched.agent_idle_since.remove(ak);
            return (true, 0);
        }
        let now = tokio::time::Instant::now();
        let since = *sched.agent_idle_since.entry(ak.to_string()).or_insert(now);
        (false, now.saturating_duration_since(since).as_secs())
    }

    pub(crate) fn cancel_timers_for_task_in_state(
        st: &mut ManagedExecPoolState,
        task_id: &str,
    ) -> bool {
        let before = st.pending_timers.len();
        st.pending_timers
            .retain(|_, existing| existing.task_id.as_deref() != Some(task_id));
        st.pending_timers.len() != before
    }

    pub(crate) fn cancel_timers_for_task(&self, task_id: &str) {
        let removed = {
            let mut st = self.write_exec_pool();
            Self::cancel_timers_for_task_in_state(&mut st, task_id)
        };
        if removed {
            self.save_pending_timers();
        }
    }

    /// Cancels a scheduled one-shot or recurring timer by `timer_id`.
    pub fn cancel_timer_by_id(&self, timer_id: &str) -> bool {
        let tid = timer_id.trim();
        if tid.is_empty() {
            return false;
        }
        let removed = self.write_exec_pool().pending_timers.remove(tid).is_some();
        if removed {
            self.save_pending_timers();
        }
        removed
    }

    /// Cancels a pending timer only if it belongs to `owner_task_id`.
    /// Returns `Ok(false)` when missing, `Ok(true)` when removed, and `Err` on ownership mismatch.
    pub fn cancel_timer_for_task_owner(
        &self,
        timer_id: &str,
        owner_task_id: &str,
    ) -> Result<bool, String> {
        let tid = timer_id.trim();
        if tid.is_empty() {
            return Ok(false);
        }
        let removed = {
            let mut st = self.write_exec_pool();
            match st.pending_timers.get(tid) {
                None => false,
                Some(rec) if rec.task_id.as_deref() == Some(owner_task_id) => {
                    st.pending_timers.remove(tid);
                    true
                }
                Some(_) => {
                    return Err(format!(
                        "无权取消定时器 `{tid}`：当前角色仅可取消本任务（{owner_task_id}）创建的一次性定时器。"
                    ));
                }
            }
        };
        if removed {
            self.save_pending_timers();
        }
        Ok(removed)
    }

    /// Lists pending one-shot and recurring project timers filtered optionally by `project_id` or `holder_agent`.
    pub fn list_pending_timers(
        &self,
        project_id: Option<&str>,
        holder_agent: Option<&str>,
    ) -> Vec<TimerScheduleRecord> {
        let pid_filter = parse_gate::first_non_empty(&[project_id.as_deref()]);
        let holder_filter = parse_gate::first_non_empty(&[holder_agent.as_deref()]);
        let mut out: Vec<TimerScheduleRecord> = self
            .read_exec_pool()
            .pending_timers
            .values()
            .filter(|rec| {
                let pid_ok = match pid_filter {
                    None => true,
                    Some(pid) if ha_types::is_global_project(pid) => true,
                    Some(pid) => {
                        rec.project_id.as_deref() == Some(pid)
                            || ha_types::project_id_from_agent_key(&rec.holder_agent) == pid
                    }
                };
                let holder_ok = match holder_filter {
                    None => true,
                    Some(ak) => rec.holder_agent == ak,
                };
                pid_ok && holder_ok
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.fire_at.cmp(&b.fire_at));
        out
    }

    /// Returns `true` if `task_id` currently has an active built-in timer scheduled.
    pub fn has_pending_timer(&self, task_id: &str) -> bool {
        self.read_exec_pool()
            .pending_timers
            .values()
            .any(|tmr| tmr.task_id.as_deref() == Some(task_id))
    }

    pub(crate) fn pending_timers_table(&self) -> ha_store::TypedStateTable<Vec<TimerScheduleRecord>> {
        ha_store::TypedStateTable::new(self.config.data_root.join("pending-timers.json"))
    }

    pub(crate) fn save_pending_timers(&self) {
        let mut items: Vec<TimerScheduleRecord> = self
            .read_exec_pool()
            .pending_timers
            .values()
            .cloned()
            .collect();
        items.sort_by(|a, b| a.timer_id.cmp(&b.timer_id));
        if let Err(err) = self.pending_timers_table().write(&items) {
            eprintln!("[ha-runtime][patrol_timer] save_pending_timers failed: {err}");
        }
    }

    pub(crate) fn restore_pending_timers(self: &Arc<Self>) {
        let items = match self.pending_timers_table().read_or_default() {
            Ok(items) => items,
            Err(err) => {
                eprintln!("[ha-runtime][patrol_timer] restore_pending_timers failed: {err}");
                return;
            }
        };
        let now = chrono::Utc::now();
        for rec in items {
            let remaining_secs = match chrono::DateTime::parse_from_rfc3339(&rec.fire_at) {
                Ok(dt) => {
                    let secs = dt
                        .with_timezone(&chrono::Utc)
                        .signed_duration_since(now)
                        .num_seconds();
                    secs.max(1) as u64
                }
                Err(_) => 1,
            };
            {
                let mut sched = self.write_scheduler();
                let mut st = self.write_exec_pool();
                st.pending_timers.insert(rec.timer_id.clone(), rec.clone());
                Self::refresh_agent_idle_since_in_state(
                    &mut sched,
                    &st,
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
            let (subject, notice) = if rec.recurring {
                let sched_desc = rec
                    .schedule
                    .as_ref()
                    .map(ha_operators::patrol_op::format_schedule_human)
                    .unwrap_or_else(|| format!("每 {} 秒", rec.delay_secs));
                let title_str = rec.title.as_deref().unwrap_or("单项目周期定时任务");
                (
                    format!("[定时任务] {title_str}"),
                    format!(
                        "[项目周期定时任务触发 {}] 标题：{}（周期：{}）。定时内容：{}。请按计划执行该单项目定时任务（如需取消可调用 timer.schedule(action=\"cancel\", timerId=\"{}\")）。",
                        rec.timer_id, title_str, sched_desc, rec.reason, rec.timer_id
                    ),
                )
            } else {
                (
                    "内置定时器到期唤醒".to_string(),
                    format!(
                        "[内置定时器唤醒 {}] 定时等待（{} 秒）已到期。等待原因：{}。请立即继续推进任务。",
                        rec.timer_id, rec.delay_secs, rec.reason
                    ),
                )
            };
            let delivered = run_with_retry(
                MAX_TRANSIENT_RETRIES,
                1000,
                |_| async {
                    loop {
                        if !rt.read_exec_pool().pending_timers.contains_key(&rec.timer_id) {
                            return Ok(Inactive);
                        }
                        // Once enqueued, receipt settlement is independent of slot busy state.
                        // Busy/paused cannot turn the bounded receipt budget into an infinite wait.
                        if rec.task_id.is_none() && rt.timer_wake_has_attempt(&rec) {
                            match rt.settle_agent_timer_wake(&rec, &subject, &notice, chrono::Utc::now().timestamp()) {
                                Ok(ha_types::TimerWakeAction::Retry | ha_types::TimerWakeAction::Wait) => {
                                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                                    continue;
                                }
                                Ok(_) => return Ok(Sent),
                                Err(err) => return Err(RetryError {
                                    code: "timer.delivery".into(), retryable: matches!(err, KernelError::Io(_)), message: err.to_string(),
                                }),
                            }
                        }
                        // A queued sibling may be waiting on this task. Only the scheduler
                        // decides when a bound wake can run alongside other work.
                        let outcome = if let Some(tid) = &rec.task_id {
                            rt.commit_timer_wake(tid, &rec.timer_id, &notice)
                        } else {
                            let admission = {
                                let mut sched = rt.write_scheduler();
                                let st = rt.read_exec_pool();
                                if !st.pending_timers.contains_key(&rec.timer_id) {
                                    Ok(ha_operators::fsm::TimerFireAdmissionAction::DropInactive)
                                } else {
                                    let agent_paused = KernelRuntime::is_agent_paused_in_state(
                                        &sched,
                                        &rec.holder_agent,
                                    );
                                    let (agent_busy, idle_secs) =
                                        KernelRuntime::refresh_agent_idle_since_in_state(
                                            &mut sched,
                                            &st,
                                            &rec.holder_agent,
                                            None,
                                        );
                                    use pipeline_runtime::ontology::CompositeChip;
                                    ha_operators::shared_chips::s4_timer_wake_settlement_chip()
                                        .run(
                                            &ha_operators::shared_chips::S4_WAKE_POLICY_TABLE,
                                            ha_operators::shared_chips::S4TimerWakeRequest {
                                                timer_present: true,
                                                target_inactive_or_delivered: false,
                                                is_task_bound: false,
                                                agent_paused,
                                                target_task_active: false,
                                                agent_busy,
                                                idle_debounce_satisfied: idle_secs
                                                    >= ha_operators::fsm::TIMER_IDLE_DEBOUNCE_SECS,
                                            },
                                        )
                                        .map_err(KernelError::Invalid)
                                }
                            };
                            match admission {
                                Ok(ha_operators::fsm::TimerFireAdmissionAction::DropInactive) => {
                                    Ok(Inactive)
                                }
                                Ok(
                                    ha_operators::fsm::TimerFireAdmissionAction::DeferBusyOrJitter,
                                ) => Ok(DeferredBusy),
                                Ok(ha_operators::fsm::TimerFireAdmissionAction::FireNow) => {
                                    match rt.settle_agent_timer_wake(&rec, &subject, &notice, chrono::Utc::now().timestamp()) {
                                        Ok(ha_types::TimerWakeAction::Retry | ha_types::TimerWakeAction::Wait) => Ok(DeferredBusy),
                                        Ok(_) => Ok(Sent),
                                        Err(err) => Err(err),
                                    }
                                }
                                Err(err) => Err(err),
                            }
                        };
                        match outcome {
                            Ok(DeferredBusy) => {
                                tokio::time::sleep(std::time::Duration::from_secs(5)).await
                            }
                            result => {
                                return result.map_err(|err| RetryError {
                                    code: "timer.delivery".into(),
                                    retryable: matches!(err, KernelError::Io(_)),
                                    message: err.to_string(),
                                })
                            }
                        }
                    }
                },
                |attempt, _, err| eprintln!("[timers] {} retry {attempt}: {err}", rec.timer_id),
            )
            .await;
            let outcome = match delivered {
                Ok(outcome) => outcome,
                Err(err) => {
                    if err.retryable {
                        eprintln!(
                            "[timers] {} transient storage I/O delivery error; deferring retry by {}s: {err}",
                            rec.timer_id, TIMER_TRANSIENT_IO_DEFER_SECS
                        );
                        if let Some(next_rec) = rt.defer_timer_after_transient_io(
                            &rec.timer_id,
                            TIMER_TRANSIENT_IO_DEFER_SECS,
                        ) {
                            rt.spawn_timer_task(next_rec, TIMER_TRANSIENT_IO_DEFER_SECS);
                        }
                        return;
                    }
                    if !rec.recurring {
                        if rt.write_exec_pool().pending_timers.remove(&rec.timer_id).is_none() {
                            return;
                        }
                        rt.save_pending_timers();
                    }
                    let tid = rec.task_id.as_deref();
                    if let Some(id) = tid {
                        rt.report_admission_error(
                            id,
                            ha_operators::fsm::task_fsm_op::StartFailure::Requeue,
                            &KernelError::Invalid(err.to_string()),
                        );
                    } else {
                        eprintln!("[timers] {} delivery failed: {err}", rec.timer_id);
                    }
                    let project = ha_types::project_id_from_agent_key(&rec.holder_agent);
                    let target = ha_types::default_explicit_agent_for_project(project);
                    let title =
                        tid.and_then(|id| rt.read_scheduler().tasks.get(id).map(|t| t.title.clone()));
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
                        rt.append_human_event_chat(
                            &target,
                            task,
                            json!({
                                "kind": "timer_delivery",
                                "status": "failed",
                                "taskTitle": title,
                                "taskId": task,
                                "projectId": project,
                                "summary": message,
                            }),
                            message,
                        );
                    }
                    return;
                }
            };
            if outcome == Inactive {
                rt.write_exec_pool().pending_timers.remove(&rec.timer_id);
                rt.save_pending_timers();
                return;
            }
            if rec.recurring {
                if let Some(ref sched) = rec.schedule {
                    let now = chrono::Utc::now();
                    if let Ok(next_dt) = ha_operators::patrol_op::compute_next_run_at(sched, now) {
                        let next_wait =
                            next_dt.signed_duration_since(now).num_seconds().max(5) as u64;
                        let next_fire_at =
                            next_dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        let now_str = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        let next_rec_opt = {
                            let mut st = rt.write_exec_pool();
                            st.pending_timers.get_mut(&rec.timer_id).map(|entry| {
                                entry.fire_count = entry.fire_count.saturating_add(1);
                                entry.last_fired_at = Some(now_str);
                                entry.fire_at = next_fire_at;
                                entry.delay_secs = next_wait;
                                entry.clone()
                            })
                        };
                        rt.save_pending_timers();
                        rt.broadcast_update(
                            "timer.fired",
                            json!({
                                "timerId": rec.timer_id,
                                "holderAgent": rec.holder_agent,
                                "taskId": rec.task_id,
                                "recurring": true,
                                "wakeStatus": rt.timer_wake_status(&rec),
                            }),
                        );
                        if let Some(next_rec) = next_rec_opt {
                            rt.spawn_timer_task(next_rec, next_wait);
                        }
                        return;
                    }
                }
            }
            if rec.task_id.is_none() {
                rt.write_exec_pool().pending_timers.remove(&rec.timer_id);
            }
            rt.save_pending_timers();
            if rec.task_id.is_some() {
                rt.drain_queue();
            }
            rt.broadcast_update(
                "timer.fired",
                json!({
                    "timerId": rec.timer_id,
                    "holderAgent": rec.holder_agent,
                    "taskId": rec.task_id,
                    "recurring": false,
                    "wakeStatus": rt.timer_wake_status(&rec),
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
        let inferred_pid = {
            let pid = ha_types::project_id_from_agent_key(holder_agent);
            (!pid.is_empty()).then(|| pid.to_string())
        };
        let rec = TimerScheduleRecord {
            timer_id: timer_id.clone(),
            holder_agent: holder_agent.to_string(),
            task_id: task_id.clone(),
            project_id: inferred_pid,
            title: None,
            delay_secs: clamped_secs,
            reason: reason.to_string(),
            fire_at,
            recurring: false,
            schedule: None,
            fire_count: 0,
            last_fired_at: None,
        };
        {
            let mut sched = self.write_scheduler();
            let mut st = self.write_exec_pool();
            // Deduplicate one-shot timers for the same (holder_agent, task_id) without touching recurring project timers.
            st.pending_timers.retain(|_, existing| {
                existing.recurring
                    || !(existing.holder_agent == holder_agent && existing.task_id == task_id)
            });
            st.pending_timers.insert(timer_id, rec.clone());
            Self::refresh_agent_idle_since_in_state(
                &mut sched,
                &st,
                holder_agent,
                task_id.as_deref(),
            );
        }
        self.save_pending_timers();
        self.spawn_timer_task(rec.clone(), clamped_secs);
        rec
    }

    /// Schedules a project-level recurring timed task (`interval` or `daily`) on `holder_agent`
    /// (for single-project scheduled work instead of spawning a per-project Patrol Agent).
    pub fn schedule_recurring_timer(
        self: &Arc<Self>,
        holder_agent: &str,
        project_id: Option<String>,
        title: Option<String>,
        reason: &str,
        schedule: ha_types::PatrolSchedule,
    ) -> Result<TimerScheduleRecord, KernelError> {
        let clean_holder = holder_agent.trim();
        if clean_holder.is_empty() {
            return Err(KernelError::Invalid("定时任务目标 Agent 不能为空".into()));
        }
        let clean_reason = reason.trim();
        if clean_reason.is_empty() {
            return Err(KernelError::Invalid("定时任务执行内容（reason）不能为空".into()));
        }
        let now = chrono::Utc::now();
        let next_dt = ha_operators::patrol_op::compute_next_run_at(&schedule, now)
            .map_err(KernelError::Invalid)?;
        let wait_secs = next_dt.signed_duration_since(now).num_seconds().max(5) as u64;
        let timer_id = format!("tmr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let resolved_pid = project_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let pid = ha_types::project_id_from_agent_key(clean_holder);
                (!pid.is_empty()).then(|| pid.to_string())
            });
        let clean_title = title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let rec = TimerScheduleRecord {
            timer_id: timer_id.clone(),
            holder_agent: clean_holder.to_string(),
            task_id: None,
            project_id: resolved_pid,
            title: clean_title.clone(),
            delay_secs: wait_secs,
            reason: clean_reason.to_string(),
            fire_at: next_dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            recurring: true,
            schedule: Some(schedule),
            fire_count: 0,
            last_fired_at: None,
        };
        {
            let mut sched = self.write_scheduler();
            let mut st = self.write_exec_pool();
            // Deduplicate identical recurring timer title+reason on the same holder_agent
            st.pending_timers.retain(|_, existing| {
                !(existing.recurring
                    && existing.holder_agent == clean_holder
                    && existing.title == clean_title
                    && existing.reason == clean_reason)
            });
            st.pending_timers.insert(timer_id, rec.clone());
            Self::refresh_agent_idle_since_in_state(&mut sched, &st, clean_holder, None);
        }
        self.save_pending_timers();
        self.spawn_timer_task(rec.clone(), wait_secs);
        Ok(rec)
    }

    /// Defers a pending timer after a transient storage I/O delivery failure instead of deleting it.
    pub(crate) fn defer_timer_after_transient_io(
        &self,
        timer_id: &str,
        delay_secs: u64,
    ) -> Option<TimerScheduleRecord> {
        let next_fire_at = (chrono::Utc::now() + chrono::Duration::seconds(delay_secs as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let updated = {
            let mut st = self.write_exec_pool();
            st.pending_timers.get_mut(timer_id).map(|entry| {
                entry.fire_at = next_fire_at;
                entry.clone()
            })
        };
        if updated.is_some() {
            self.save_pending_timers();
        }
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;

    #[test]
    fn defer_timer_after_transient_io_preserves_timer_and_advances_fire_at() {
        let dir = PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-timer-defer-io-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let rec = rt.schedule_timer("proj-1:explicit", Some("task-1".into()), 10, "wait io");
        let original_fire_at = chrono::DateTime::parse_from_rfc3339(&rec.fire_at)
            .unwrap()
            .with_timezone(&chrono::Utc);

        let deferred = rt
            .defer_timer_after_transient_io(&rec.timer_id, TIMER_TRANSIENT_IO_DEFER_SECS)
            .expect("timer must stay in pending_timers");
        let next_fire_at = chrono::DateTime::parse_from_rfc3339(&deferred.fire_at)
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert!(
            next_fire_at > original_fire_at,
            "expected deferred fire_at ({next_fire_at}) > original ({original_fire_at})"
        );
        assert!(rt.read_exec_pool().pending_timers.contains_key(&rec.timer_id));
        assert!(rt.defer_timer_after_transient_io("tmr-missing", 60).is_none());

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn commit_timer_wake_returns_io_error_when_known_task_journal_missing() {
        let dir = PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-timer-wake-io-{}", uuid::Uuid::new_v4().simple()));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

        let task_id = rt
            .create_task(
                TaskCreateInput {
                    title: "Known task with missing journal".into(),
                    directive: "TIMER-WAKE-MISSING-JOURNAL".into(),
                    project_id: Some(proj_id),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(ws_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        let rec = rt.schedule_timer(&explicit_key, Some(task_id.clone()), 60, "wait");
        let jpath = rt.store.journal_path(&task_id);
        std::fs::remove_file(&jpath).unwrap();

        let err = rt
            .commit_timer_wake(&task_id, &rec.timer_id, "wake")
            .expect_err("expected KernelError::Io when known task journal is missing");
        assert!(
            matches!(err, KernelError::Io(_)),
            "expected KernelError::Io, got {err:?}"
        );

        let unknown_rec = rt.schedule_timer(&explicit_key, Some("task-never-existed".into()), 60, "wait");
        let unknown_err = rt
            .commit_timer_wake("task-never-existed", &unknown_rec.timer_id, "wake")
            .expect_err("expected KernelError::UnknownTask for unknown task");
        assert!(
            matches!(unknown_err, KernelError::UnknownTask(_)),
            "expected KernelError::UnknownTask, got {unknown_err:?}"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
