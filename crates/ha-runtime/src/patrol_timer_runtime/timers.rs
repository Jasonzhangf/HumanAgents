use super::*;

impl KernelRuntime {
    /// Returns `true` if `task_id` currently has an active built-in timer scheduled.
    pub fn has_pending_timer(&self, task_id: &str) -> bool {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pending_timers
            .values()
            .any(|tmr| tmr.task_id.as_deref() == Some(task_id))
    }

    fn save_pending_timers(&self) {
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
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .insert(rec.timer_id.clone(), rec.clone());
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
            // If this timer was replaced/cancelled by a newer schedule_timer call, exit cleanly.
            let still_registered = rt
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .contains_key(&rec.timer_id);
            if !still_registered {
                return;
            }
            // If the bound task is already closed/archived, retire the timer without spurious wakeup.
            if let Some(ref tid) = rec.task_id {
                let already_done = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks
                        .get(tid)
                        .map(|t| t.archived || t.stage == Some(TaskStage::Closed))
                        .unwrap_or(true)
                };
                if already_done {
                    {
                        let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                        st.pending_timers.remove(&rec.timer_id);
                    }
                    rt.save_pending_timers();
                    return;
                }
            }
            while rt.is_agent_busy(&rec.holder_agent) {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                let still_alive = rt
                    .state
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_timers
                    .contains_key(&rec.timer_id);
                if !still_alive {
                    return;
                }
            }
            let notice = format!(
                "[内置定时器唤醒 {}] 定时等待（{} 秒）已到期。等待原因：{}。请立即继续推进任务。",
                rec.timer_id, rec.delay_secs, rec.reason
            );
            let _ = rt.send_agent_comm(
                "timer-wakeup",
                &rec.holder_agent,
                "内置定时器到期唤醒",
                &notice,
            );
            if let Some(ref tid) = rec.task_id {
                let should_wake = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(tid).map(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && !st.active.contains(tid)
                            && !st.queue.iter().any(|q| q == tid)
                    })
                }
                .unwrap_or(false);
                if should_wake {
                    // Append wake notice as `task.input` — NEVER overwrite the task's original `directive`.
                    let mut inp = BTreeMap::new();
                    inp.insert("text".into(), Value::String(notice.clone()));
                    let _ = rt
                        .store
                        .append(&rt.store.journal_path(tid), "task.input", inp);
                    let mut upd = BTreeMap::new();
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!("内置定时器 {} 到期唤醒", rec.timer_id)),
                    );
                    let _ = rt
                        .store
                        .append(&rt.store.journal_path(tid), "task.updated", upd);
                    if let Some(rebuilt) = rt.store.rebuild_task_snapshot(tid) {
                        rt.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.clone(), rebuilt);
                    }
                    let _ = rt.enqueue(tid);
                }
            }
            // Remove timer from persistent store only AFTER wakeup delivery succeeds
            // so a crash during busy-deferral never loses the timer.
            {
                let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                st.pending_timers.remove(&rec.timer_id);
            }
            rt.save_pending_timers();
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
    /// Persists across restarts and respects busy-deferral (busy -> defer until idle).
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
        }
        self.save_pending_timers();
        self.spawn_timer_task(rec.clone(), clamped_secs);
        rec
    }
}
