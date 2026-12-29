//! Task-level runtime fault attribution, live poison-pill circuit breaking, and panic helpers.
//! Every task-attributed panic/fault funnels through `record_task_runtime_fault` so the
//! consecutive-strike threshold can quarantine a crash-looping task while it is still live.
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::KernelRuntime;

pub(crate) fn format_panic_payload(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

impl KernelRuntime {
    /// Records a task-attributed runtime fault and enforces live quarantine at threshold.
    /// Returns the consecutive strike count after recording.
    pub(crate) fn record_task_runtime_fault(
        self: &Arc<Self>,
        task_id: &str,
        source: &str,
        detail: &str,
        message: &str,
        call_id: Option<&str>,
    ) -> usize {
        let mut fault = BTreeMap::new();
        fault.insert("source".to_string(), Value::String(source.to_string()));
        fault.insert("detail".to_string(), Value::String(detail.to_string()));
        fault.insert("message".to_string(), Value::String(message.to_string()));
        fault.insert("taskId".to_string(), Value::String(task_id.to_string()));
        if let Some(cid) = call_id.filter(|c| !c.trim().is_empty()) {
            fault.insert("callId".to_string(), Value::String(cid.to_string()));
        }
        if let Err(err) = self.store.append(
            &self.store.journal_path(task_id),
            "task.runtime_fault",
            fault,
        ) {
            eprintln!(
                "[ha-runtime][runtime_fault] failed to persist task.runtime_fault for {task_id}: {err}"
            );
        }
        let strikes = self.store.count_consecutive_task_crash_strikes(task_id);
        let threshold = self
            .bedrock_tunables()
            .storage_and_boot
            .poison_pill_crash_threshold as usize;
        if threshold == 0 || strikes < threshold {
            return strikes;
        }
        if self.store.has_task_quarantine(task_id).is_some() {
            return strikes;
        }
        let Some(snap) = self.store.rebuild_task_snapshot(task_id) else {
            return strikes;
        };
        if snap.archived || snap.stage == Some(ha_types::TaskStage::Closed) || snap.status.is_terminal()
        {
            return strikes;
        }
        let reason = format!(
            "poison_pill_crash_loop: {strikes} consecutive task-attributed runtime faults (threshold {threshold}); last source={source} detail={detail}"
        );
        let record = ha_types::TaskQuarantineRecord {
            task_id: task_id.to_string(),
            reason: reason.clone(),
            crash_strikes: strikes,
            retry_count: snap.retry_count,
            previous_status: format!("{:?}", snap.status),
            evidence: format!(
                "taskId={task_id} project={} title={} owner={} strikes={strikes} retryCount={} turnCount={} source={source}",
                snap.project_id.as_deref().unwrap_or("none"),
                snap.title,
                snap.current_owner.as_deref().unwrap_or("none"),
                snap.retry_count,
                snap.turn_count,
            ),
            quarantined_at: chrono::Utc::now().to_rfc3339(),
        };
        if let Err(err) = self.store.append_task_quarantine(task_id, &record) {
            eprintln!(
                "[ha-runtime][runtime_fault] failed to persist task.quarantined for {task_id}: {err}"
            );
            return strikes;
        }
        let mut failed = snap.clone();
        ha_operators::fsm::task_fsm_op::mark_task_quarantined_failed(&mut failed);
        failed.error = Some(ha_types::TaskErrorInfo {
            code: "poison_pill_quarantined".into(),
            message: reason.clone(),
            retryable: false,
            recovery_class: Some(ha_types::ErrorRecoveryClass::TerminalLogic),
        });
        let abort_tx = {
            let mut st = self.write_scheduler();
            st.active.remove(task_id);
            st.queue.retain(|id| id != task_id);
            st.active_started_at.remove(task_id);
            if st.tasks.contains_key(task_id) {
                st.tasks.insert(task_id.to_string(), Arc::new(failed.clone()));
            }
            st.abort_txs.get(task_id).cloned()
        };
        self.clear_live_turn_context(task_id);
        self.broadcast_update(
            "task.state_anomaly",
            json!({
                "taskId": task_id,
                "reason": "poison_pill_quarantined",
                "message": reason,
                "quarantine": record,
            }),
        );
        let targets = self.collect_quarantine_notify_targets(&failed);
        for target in targets {
            let notice = format!(
                "[运行时熔断·任务已隔离] 任务「{}」（{}）因连续 {} 次任务级运行时故障已被隔离为 failed/closed（原因：{}）。请人工复核后决定是否 reopen/resume。",
                failed.title, task_id, strikes, reason
            );
            if let Err(err) = self.send_agent_comm(
                "framework-self-check",
                &target,
                "任务隔离通知",
                &notice,
            ) {
                eprintln!(
                    "[ha-runtime][runtime_fault] send quarantine notice to {target} failed: {err}"
                );
                self.enqueue_pending_quarantine_notice(&target, "任务隔离通知", &notice);
            }
        }
        if let Some(tx) = abort_tx {
            if tx.send(true).is_err() {
                eprintln!("[ha-runtime][runtime_fault] abort receiver already dropped for {task_id}");
            }
        }
        strikes
    }
}

