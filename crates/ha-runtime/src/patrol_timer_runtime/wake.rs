//! Unbound timer occurrence outbox. JsonlStore WAL is authoritative, not SSE enqueue.
use super::*;
use ha_types::TimerWakeAction;

pub(crate) const WAKE_BACKOFF_SECS: [u64; 4] = [30, 60, 120, 240];

impl KernelRuntime {
    fn timer_wake_path(&self, wake_id: &str) -> std::path::PathBuf {
        self.config.data_root.join("timer-wakes").join(format!("{wake_id}.jsonl"))
    }

    pub(crate) fn timer_wake_id(rec: &TimerScheduleRecord) -> String {
        format!("{}-{}", rec.timer_id, rec.fire_count)
    }

    fn append_timer_wake_event(&self, path: &std::path::Path, kind: &str, data: BTreeMap<String, Value>) -> Result<(), KernelError> {
        self.store.append(path, kind, data)?;
        Ok(())
    }

    pub(crate) fn timer_wake_status(&self, rec: &TimerScheduleRecord) -> Option<String> {
        rec.task_id.is_none().then(|| {
            self.store.replay(&self.timer_wake_path(&Self::timer_wake_id(rec)))
                .last().map(|e| e.kind.clone()).unwrap_or_else(|| "pending".into())
        })
    }

    pub(crate) fn timer_wake_has_attempt(&self, rec: &TimerScheduleRecord) -> bool {
        !self.store.replay(&self.timer_wake_path(&Self::timer_wake_id(rec))).is_empty()
    }

    pub(crate) fn timer_wake_terminal(&self, wake_id: &str) -> bool {
        self.store.replay(&self.timer_wake_path(wake_id)).iter()
            .any(|e| e.kind == "timer.wake.accepted" || e.kind == "timer.wake.canceled" || e.kind == "timer.wake.exhausted")
    }

    pub(crate) fn settle_agent_timer_wake(
        &self, rec: &TimerScheduleRecord, subject: &str, notice: &str, now: i64,
    ) -> Result<TimerWakeAction, KernelError> {
        let id = Self::timer_wake_id(rec);
        let path = self.timer_wake_path(&id);
        self.store.with_path_lock(&path.with_extension("settlement"), || {
            let sched = self.read_scheduler();
            let pool = self.read_exec_pool();
            let eligible = pool.pending_timers.get(&rec.timer_id)
                .is_some_and(|r| r.fire_count == rec.fire_count)
                && !Self::is_agent_paused_in_state(&sched, &rec.holder_agent);
            let entries = self.store.replay(&path);
            let attempts = entries.iter().filter(|e| e.kind == "timer.wake.attempt").count();
            let accepted = entries.iter().any(|e| e.kind == "timer.wake.accepted");
            let terminal = entries.iter().any(|e| e.kind == "timer.wake.canceled" || e.kind == "timer.wake.exhausted");
            let deadline = entries.last().and_then(|e| e.data.get("deadline")).and_then(Value::as_i64).unwrap_or(0);
            let action = ha_operators::shared_chips::timer_wake_settlement([
                eligible && !terminal, accepted, attempts >= WAKE_BACKOFF_SECS.len(), now >= deadline,
            ]);
            match action {
                TimerWakeAction::Retry => {
                    // Persist attempt before enqueue: crash cannot reset the bounded budget.
                    self.append_timer_wake_event(&path, "timer.wake.attempt", BTreeMap::from([
                        ("deadline".into(), json!(now + WAKE_BACKOFF_SECS[attempts] as i64)),
                    ]))?;
                    self.send_timer_agent_comm(&rec.holder_agent, subject, notice, &rec.timer_id, &id)?;
                }
                TimerWakeAction::Cancel if !terminal && !accepted => {
                    self.append_timer_wake_event(&path, "timer.wake.canceled", BTreeMap::new())?;
                }
                TimerWakeAction::Exhausted => {
                    self.append_timer_wake_event(&path, "timer.wake.exhausted", BTreeMap::new())?;
                }
                _ => {}
            }
            Ok(action)
        })
    }

    pub(crate) fn confirm_timer_wakes(&self, holder: &str, pending_ids: &[String], task_id: &str) -> Result<(), KernelError> {
        let mut ids = HashSet::new();
        for entry in self.comm_inbox_history(holder).into_iter() {
            if let Some(id) = entry.data.get("timerWakeId").and_then(Value::as_str) {
                if pending_ids.iter().any(|s| s == id) && ids.insert(id.to_owned()) && self.timer_comm_deliverable(holder, &entry) {
                    let path = self.timer_wake_path(id);
                    self.store.with_path_lock(&path.with_extension("settlement"), || {
                        if !self.timer_wake_terminal(id) {
                            self.append_timer_wake_event(&path, "timer.wake.accepted", BTreeMap::from([("taskId".into(), json!(task_id))]))?;
                        }
                        Ok::<_, KernelError>(())
                    })?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn timer_comm_deliverable(&self, holder: &str, entry: &ha_types::JournalEntry) -> bool {
        entry.data.get("timerWakeId").and_then(Value::as_str).is_none_or(|id| {
            let sched = self.read_scheduler();
            let pool = self.read_exec_pool();
            entry.data.get("timerId").and_then(Value::as_str).is_some_and(|tid| pool.pending_timers.contains_key(tid))
                && !Self::is_agent_paused_in_state(&sched, holder)
                && !self.timer_wake_terminal(id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Arc<KernelRuntime>, TimerScheduleRecord) {
        let dir = tempfile::Builder::new().prefix("timer-wake-")
            .tempdir_in("/Volumes/extension/tmp/humanagent").unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.path().to_owned()), provider: Some("fake".into()), ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let rec = TimerScheduleRecord {
            timer_id: "tmr-test".into(), holder_agent: "proj-test:explicit".into(), task_id: None,
            project_id: Some("proj-test".into()), title: Some("test".into()), delay_secs: 60,
            reason: "deliver edition".into(), fire_at: "2027-01-01T00:00:00Z".into(), recurring: true,
            schedule: None, fire_count: 0, last_fired_at: None,
        };
        rt.write_exec_pool().pending_timers.insert(rec.timer_id.clone(), rec.clone());
        (dir, rt, rec)
    }

    fn tick(rt: &KernelRuntime, rec: &TimerScheduleRecord, now: i64) -> TimerWakeAction {
        rt.settle_agent_timer_wake(rec, "edition", "deliver edition", now).unwrap()
    }

    #[test]
    fn enqueue_without_receipt_requeues_then_consumer_accepts_once() {
        let (_dir, rt, rec) = fixture();
        assert_eq!(tick(&rt, &rec, 100), TimerWakeAction::Retry);
        assert_eq!(tick(&rt, &rec, 129), TimerWakeAction::Wait);
        assert_eq!(tick(&rt, &rec, 130), TimerWakeAction::Retry);
        assert_eq!(rt.comm_inbox_history(&rec.holder_agent).len(), 2);
        let mut seen = crate::inbox::InboxNotices::default();
        let mut messages = Vec::new();
        rt.append_inbox_notices(&rec.holder_agent, &["comm.inbox"], &mut seen, &mut messages);
        assert_eq!(seen.pending_timer_wake_ids, vec![KernelRuntime::timer_wake_id(&rec)]);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].content.contains("deliver edition"));
        // Preview/assembly is not a consumption receipt.
        assert!(!rt.timer_wake_terminal(&KernelRuntime::timer_wake_id(&rec)));
        rt.confirm_inbox_notices("task-consumer", &rec.holder_agent, &mut seen).unwrap();
        assert_eq!(tick(&rt, &rec, 999), TimerWakeAction::Accepted);
        assert_eq!(rt.comm_inbox_history(&rec.holder_agent).len(), 2);
        let mut next_seen = crate::inbox::InboxNotices::default();
        let mut next_messages = Vec::new();
        rt.append_inbox_notices(&rec.holder_agent, &["comm.inbox"], &mut next_seen, &mut next_messages);
        assert!(next_messages.is_empty());
        rt.confirm_timer_wakes(&rec.holder_agent, &[KernelRuntime::timer_wake_id(&rec)], "task-consumer").unwrap();
        assert_eq!(rt.store.replay(&rt.timer_wake_path(&KernelRuntime::timer_wake_id(&rec)))
            .iter().filter(|e| e.kind == "timer.wake.accepted").count(), 1);
    }

    #[test]
    fn retry_exhaustion_is_terminal_and_bounded() {
        let (_dir, rt, rec) = fixture();
        for now in [100, 130, 190, 310] { assert_eq!(tick(&rt, &rec, now), TimerWakeAction::Retry); }
        assert_eq!(tick(&rt, &rec, 549), TimerWakeAction::Wait);
        assert_eq!(tick(&rt, &rec, 550), TimerWakeAction::Exhausted);
        for now in [551, 1000, 10000] { assert_eq!(tick(&rt, &rec, now), TimerWakeAction::Cancel); }
        assert_eq!(rt.comm_inbox_history(&rec.holder_agent).len(), 4);
        assert!(rt.read_agent_inbox_entries(&rec.holder_agent, true, false).is_empty());
    }

    #[test]
    fn paused_holder_cancels_pending_occurrence_without_resurrection() {
        let (_dir, rt, rec) = fixture();
        tick(&rt, &rec, 100);
        rt.write_scheduler().inference_pause.paused_agents.insert(rec.holder_agent.clone(), vec![]);
        assert_eq!(tick(&rt, &rec, 130), TimerWakeAction::Cancel);
        rt.write_scheduler().inference_pause.paused_agents.clear();
        assert_eq!(tick(&rt, &rec, 1000), TimerWakeAction::Cancel);
        assert!(rt.read_agent_inbox_entries(&rec.holder_agent, true, false).is_empty());
        assert_eq!(rt.comm_inbox_history(&rec.holder_agent).len(), 1);
    }

    #[test]
    fn removed_timer_never_requeues_or_delivers_stale_inbox() {
        let (_dir, rt, rec) = fixture();
        tick(&rt, &rec, 100);
        assert!(rt.cancel_timer_by_id(&rec.timer_id));
        assert_eq!(tick(&rt, &rec, 130), TimerWakeAction::Cancel);
        assert!(rt.read_agent_inbox_entries(&rec.holder_agent, true, false).is_empty());
        assert_eq!(rt.comm_inbox_history(&rec.holder_agent).len(), 1);
    }

    #[test]
    fn restart_preserves_pending_identity_budget_and_acceptance() {
        let (dir, rt, rec) = fixture();
        tick(&rt, &rec, 100);
        drop(rt);
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.path().to_owned()), provider: Some("fake".into()), ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        rt.write_exec_pool().pending_timers.insert(rec.timer_id.clone(), rec.clone());
        assert_eq!(tick(&rt, &rec, 129), TimerWakeAction::Wait);
        assert_eq!(tick(&rt, &rec, 130), TimerWakeAction::Retry);
        let id = KernelRuntime::timer_wake_id(&rec);
        rt.confirm_timer_wakes(&rec.holder_agent, &[id.clone()], "task-restart").unwrap();
        assert_eq!(tick(&rt, &rec, 999), TimerWakeAction::Accepted);
        assert!(rt.timer_wake_terminal(&id));
    }
}
