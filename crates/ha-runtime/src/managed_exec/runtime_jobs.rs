use super::*;
use super::capture::*;
use super::exec_types::*;

impl KernelRuntime {
    pub fn exec_sync_grace_ms(&self) -> u64 {
        self.exec_sync_grace_ms.load(Ordering::Relaxed)
    }

    pub fn managed_exec_coalesce_window_ms(&self) -> u64 {
        self.managed_exec_coalesce_window_ms.load(Ordering::Relaxed)
    }

    pub(crate) fn managed_exec_jobs_path(&self) -> PathBuf {
        self.config.data_root.join("managed-exec-jobs.json")
    }

    pub(crate) fn managed_exec_jobs_table(&self) -> ha_store::TypedStateTable<Vec<ManagedExecJobRecord>> {
        ha_store::TypedStateTable::new(self.managed_exec_jobs_path())
    }

    pub(crate) fn managed_exec_log_path(&self, job_id: &str) -> PathBuf {
        self.config
            .logs_root
            .join("managed-exec")
            .join(format!("{job_id}.log"))
    }

    pub(crate) fn save_managed_exec_jobs(&self) {
        let items: Vec<ManagedExecJobRecord> = {
            let st = self.read_exec_pool();
            let mut active_or_pending: Vec<ManagedExecJobRecord> = st
                .managed_exec_jobs
                .values()
                .filter(|j| Self::is_managed_exec_pending(j))
                .cloned()
                .collect();
            let mut settled: Vec<ManagedExecJobRecord> = st
                .managed_exec_jobs
                .values()
                .filter(|j| !Self::is_managed_exec_pending(j))
                .cloned()
                .collect();
            settled.sort_by(|a, b| b.started_at.cmp(&a.started_at));
            settled.truncate(MAX_RETAINED_TERMINAL_JOBS);
            active_or_pending.extend(settled);
            active_or_pending.sort_by(|a, b| a.started_at.cmp(&b.started_at));
            active_or_pending
        };
        if let Err(e) = self.managed_exec_jobs_table().write(&items) {
            eprintln!("[ha-runtime] save_managed_exec_jobs failed: {e}");
        }
    }

    pub(crate) fn is_managed_exec_pending(job: &ha_types::ManagedExecJobRecord) -> bool {
        ha_operators::fsm::evaluate_managed_exec_is_pending(job.status, job.delivered)
            .unwrap_or(false)
    }

    pub(crate) fn pending_managed_exec_count_in_state(
        st: &ManagedExecPoolState,
        task_id: &str,
    ) -> usize {
        st.managed_exec_jobs
            .values()
            .filter(|j| j.task_id == task_id && Self::is_managed_exec_pending(j))
            .count()
    }

    pub(crate) fn has_pending_managed_exec_in_state(
        st: &ManagedExecPoolState,
        task_id: &str,
    ) -> bool {
        Self::pending_managed_exec_count_in_state(st, task_id) > 0
    }

    pub fn has_pending_managed_exec(&self, task_id: &str) -> bool {
        Self::has_pending_managed_exec_in_state(&self.read_exec_pool(), task_id)
    }

    pub(crate) fn pending_managed_exec_task_counts_in_state(
        st: &ManagedExecPoolState,
    ) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for job in st.managed_exec_jobs.values() {
            if Self::is_managed_exec_pending(job) {
                *counts.entry(job.task_id.clone()).or_insert(0) += 1;
            }
        }
        counts
    }

    pub(crate) fn cancel_managed_exec_for_task_in_state(
        st: &mut ManagedExecPoolState,
        task_id: &str,
        reason: &str,
    ) -> (Vec<watch::Sender<bool>>, bool) {
        if let Some(handle) = st.managed_exec_coalesce_timers.remove(task_id) {
            handle.abort();
        }
        let now_str = chrono::Utc::now().to_rfc3339();
        let mut txs = Vec::new();
        let mut changed = false;
        let matching_ids: Vec<String> = st
            .managed_exec_jobs
            .iter()
            .filter(|(_, j)| j.task_id == task_id && Self::is_managed_exec_pending(j))
            .map(|(id, _)| id.clone())
            .collect();
        for jid in matching_ids {
            if let Some(tx) = st.managed_exec_abort_txs.remove(&jid) {
                txs.push(tx);
            }
            st.managed_exec_timeout_txs.remove(&jid);
            if let Some(job) = st.managed_exec_jobs.get_mut(&jid) {
                if job.status == ManagedExecStatus::Running {
                    if let Err(err) =
                        evaluate_managed_exec_transition(job.status, ManagedExecStatus::Cancelled)
                    {
                        eprintln!("[ha-runtime][managed_exec] cancel transition failed: {err}");
                    }
                    job.status = ManagedExecStatus::Cancelled;
                    job.finished_at = Some(now_str.clone());
                    job.error = Some(reason.to_string());
                }
                job.delivered = ha_operators::fsm::evaluate_managed_exec_status_policy(
                    ManagedExecStatus::Cancelled,
                )
                .map(|p| p.initial_delivered_on_enter)
                .unwrap_or(true);
                changed = true;
            }
        }
        (txs, changed)
    }

    pub(crate) fn cancel_managed_exec_for_task(&self, task_id: &str, reason: &str) {
        let (txs, changed) = {
            let mut st = self.write_exec_pool();
            Self::cancel_managed_exec_for_task_in_state(&mut st, task_id, reason)
        };
        for tx in txs {
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        if changed {
            self.save_managed_exec_jobs();
        }
    }

    pub(crate) fn alloc_managed_job_id_and_log_path(&self) -> (String, PathBuf) {
        let job_id = format!("exec-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let log_path = self.managed_exec_log_path(&job_id);
        (job_id, log_path)
    }

    pub(crate) fn build_and_register_managed_job(
        &self,
        job_id: &str,
        log_path: &std::path::Path,
        seed: ManagedJobSeed<'_>,
        output_preview: Option<String>,
        abort_tx: watch::Sender<bool>,
        timeout_tx: Option<watch::Sender<u64>>,
    ) -> ManagedExecJobRecord {
        let rec = ManagedExecJobRecord {
            job_id: job_id.to_string(),
            task_id: seed.task_id.to_string(),
            holder_agent: seed.holder.to_string(),
            kind: seed.kind,
            command: seed.command,
            device: seed.device,
            cwd: seed.cwd,
            purpose: seed.purpose,
            timeout_secs: seed.timeout_secs,
            wake_policy: seed.wake_policy,
            status: ManagedExecStatus::Running,
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: None,
            duration_ms: None,
            exit_code: None,
            log_path: log_path.display().to_string(),
            output_preview,
            error: None,
            delivered: false,
            delivery_event_id: None,
            file_changes_recorded: 0,
        };
        self.register_running_managed_job(&rec, abort_tx, timeout_tx);
        rec
    }

    pub(crate) fn register_running_managed_job(
        &self,
        rec: &ManagedExecJobRecord,
        abort_tx: watch::Sender<bool>,
        timeout_tx: Option<watch::Sender<u64>>,
    ) {
        {
            let mut st = self.write_exec_pool();
            st.managed_exec_jobs
                .insert(rec.job_id.clone(), rec.clone());
            st.managed_exec_abort_txs
                .insert(rec.job_id.clone(), abort_tx);
            if let Some(tx) = timeout_tx {
                st.managed_exec_timeout_txs.insert(rec.job_id.clone(), tx);
            }
        }
        self.save_managed_exec_jobs();
        self.bump_tasks_version();
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": rec.task_id, "managedExecStarted": rec.job_id }),
        );
    }

    pub(crate) fn build_managed_detach_payload(
        rec: &ManagedExecJobRecord,
        coalesce_ms: u64,
        sync_grace_ms: u64,
        auto_detached: bool,
        detached_after_ms: u64,
        initial_preview: Option<String>,
        used_vault_sudo: Option<bool>,
    ) -> Value {
        let hint = format!(
            "命令仍在运行，已无损转入后台托管（当前超时上限 {}s，默认 {}s，最大 {}s）。如需延长或缩短超时可调用 exec.set_timeout(jobId=\"{}\", timeoutSecs=...)；命令完成或超时终止后内核将自动投递结果并唤醒，收到超时反馈后可调用 exec.status(jobId=\"{}\") 查询完整状态与日志尾部。若本轮无其他独立工作，请立即调用 turn.end(outcome=\"succeeded\") 休眠释放运行槽位；严禁使用 sleep 或在同轮循环轮询 exec.status。",
            rec.timeout_secs,
            DEFAULT_MANAGED_EXEC_TIMEOUT_SECS,
            MAX_MANAGED_EXEC_TIMEOUT_SECS,
            rec.job_id,
            rec.job_id,
        );
        let mut payload = json!({
            "ok": true,
            "managed": true,
            "autoDetached": auto_detached,
            "autoDetachedAfterMs": detached_after_ms,
            "syncGraceMs": sync_grace_ms,
            "jobId": rec.job_id,
            "kind": rec.kind,
            "device": rec.device,
            "status": rec.status,
            "timeoutSecs": rec.timeout_secs,
            "defaultTimeoutSecs": DEFAULT_MANAGED_EXEC_TIMEOUT_SECS,
            "minTimeoutSecs": MIN_MANAGED_EXEC_TIMEOUT_SECS,
            "maxTimeoutSecs": MAX_MANAGED_EXEC_TIMEOUT_SECS,
            "canModifyTimeout": true,
            "wakePolicy": rec.wake_policy,
            "coalesceWindowSecs": coalesce_ms / 1000,
            "logPath": rec.log_path,
            "initialPreview": initial_preview,
            "hint": hint,
        });
        if let Some(sudo) = used_vault_sudo {
            payload["usedVaultSudo"] = Value::Bool(sudo);
        }
        payload
    }
}
