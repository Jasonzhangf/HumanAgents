//! Two-stage top-down provider-available auto-recovery.
//!
//! Stage 1 (`reconcile_provider_available_auto_recovery_at`):
//! - Reopens recoverable-failed root tasks once the project has an available provider,
//!   injecting a recovery-inspection prompt listing direct children's statuses.
//! - Wakes non-human-waiting `Waiting` root tasks that still hold recoverable-failed direct
//!   children so parent inference can verify and trigger Stage 2.
//!
//! Stage 2 (`cascade_auto_retry_recoverable_children_on_parent_healthy`):
//! - Once a parent task completes a valid model response, automatically retries eligible
//!   recoverable-failed direct children (matching `parent_branch_epoch`, bounded wave budget).
//!
//! Never touches `dependency_failed`, `TerminalLogic`, `RequiresUserDecision`, paused/frozen,
//! archived, isolated memory/diagnostic roles, or user-`Stopped` tasks.

use super::*;
use ha_operators::fsm::{
    auto_recovery_cooldown_secs,
    evaluate_auto_recovery_admission, evaluate_manager_supervision_admission,
    evaluate_task_transition, format_child_auto_recovery_prompt,
    format_manager_supervision_prompt, format_peer_auto_recovery_prompt,
    format_root_auto_recovery_prompt, lookup_dispatch_purpose_policy,
    manager_supervision_cooldown_secs, AutoRecoveryAdmissionFacts, AutoRecoveryDecision,
    ManagerSupervisionChildReport, ManagerSupervisionDecision, ManagerSupervisionFacts,
    ManagerSupervisionTrigger, TaskOp, TaskOpContext, MANAGER_SUPERVISION_RETRY_THRESHOLD,
    MAX_AUTO_RECOVERY_WAVES, MAX_MANAGER_SUPERVISION_STALL_WAVES,
};
use ha_types::{parse_error_recovery_class, ConsoleAgentRole, ErrorRecoveryClass, TaskSnapshot, TaskStatus};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone)]
struct LatestTaskErrorMeta {
    err_seq: Option<u64>,
    failed_provider_id: Option<String>,
    err_summary: String,
    recovery_class: ErrorRecoveryClass,
}

#[derive(Debug, Clone)]
struct TaskRecoverySnapshot {
    snap: Arc<TaskSnapshot>,
    eff_status: TaskStatus,
    is_paused: bool,
    is_active_or_queued: bool,
}

fn is_recoverable_class(rc: ErrorRecoveryClass) -> bool {
    matches!(
        rc,
        ErrorRecoveryClass::RecoverableInfra | ErrorRecoveryClass::RecoverableWithProviderSwitch
    )
}

fn is_internal_isolated_role(snap: &TaskSnapshot) -> bool {
    if snap.is_system_diagnostic() {
        return true;
    }
    if snap
        .agent_key
        .as_deref()
        .is_some_and(|ak| ConsoleAgentRole::from_agent_key(ak) == ConsoleAgentRole::Memory)
    {
        return true;
    }
    snap.dispatch_purpose
        .as_ref()
        .is_some_and(|dp| lookup_dispatch_purpose_policy(dp.kind).is_memory_background)
}

fn is_waiting_on_human(snap: &TaskSnapshot) -> bool {
    if let Some(ap) = snap.pending_approval.as_ref() {
        return ap.requires_human;
    }
    snap.pending_ask.is_some() || snap.waiting_question.is_some()
}

fn parse_rfc3339_epoch_secs(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|dt| dt.timestamp())
}

impl KernelRuntime {
    /// Counts `auto_recovery` input waves since the most recent healthy step
    /// (`model.text` / `model.reasoning` / `tool.call`), returning
    /// `(completed_waves, last_wave_ts_epoch_secs, latest_error_seq)`.
    pub(crate) fn count_auto_recovery_waves_since_last_healthy_step(
        &self,
        task_id: &str,
    ) -> (u32, Option<i64>, u64) {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let mut waves: u32 = 0;
        let mut last_wave_ts: Option<i64> = None;
        let mut latest_err_seq: u64 = 0;
        for entry in &entries {
            match ha_operators::runtime_wire_op::classify_auto_recovery_wave_journal_kind(
                entry.kind.as_str(),
            ) {
                Some(ha_operators::runtime_wire_op::AutoRecoveryWaveJournalKind::HealthyStep) => {
                    waves = 0;
                    last_wave_ts = None;
                }
                Some(ha_operators::runtime_wire_op::AutoRecoveryWaveJournalKind::TaskError) => {
                    latest_err_seq = entry.seq;
                }
                Some(ha_operators::runtime_wire_op::AutoRecoveryWaveJournalKind::TaskInput) => {
                    if entry.data.get("source").and_then(Value::as_str) == Some("auto_recovery") {
                        waves = waves.saturating_add(1);
                        last_wave_ts = parse_rfc3339_epoch_secs(&entry.ts);
                    }
                }
                None => {}
            }
        }
        (waves, last_wave_ts, latest_err_seq)
    }

    fn journal_contains_delivery_event_id(&self, task_id: &str, delivery_event_id: &str) -> bool {
        self.store
            .replay(&self.store.journal_path(task_id))
            .iter()
            .any(|entry| {
                entry.kind == "task.input"
                    && entry.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(delivery_event_id)
            })
    }

    fn latest_task_error_meta(&self, snap: &TaskSnapshot) -> LatestTaskErrorMeta {
        let entries = self.store.replay_tail(&self.store.journal_path(&snap.task_id), 64, 128 * 1024);
        let latest_err = entries
            .iter()
            .rev()
            .find(|e| e.kind == "task.error" || e.kind == "task.failed");

        let (err_seq, entry_code, entry_msg, entry_provider, entry_retryable, entry_rc) =
            match latest_err {
                Some(entry) => (
                    Some(entry.seq),
                    entry.data.get("code").and_then(Value::as_str).unwrap_or(""),
                    entry
                        .data
                        .get("message")
                        .or_else(|| entry.data.get("error"))
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    entry
                        .data
                        .get("providerId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    entry
                        .data
                        .get("retryable")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    entry
                        .data
                        .get("recoveryClass")
                        .and_then(parse_error_recovery_class),
                ),
                None => (None, "", "", None, false, None),
            };

        let code = if !entry_code.is_empty() {
            entry_code
        } else {
            snap.error.as_ref().map(|e| e.code.as_str()).unwrap_or("")
        };
        let message = if !entry_msg.is_empty() {
            entry_msg
        } else {
            snap.error
                .as_ref()
                .map(|e| e.message.as_str())
                .unwrap_or("未知错误")
        };
        let retryable = if latest_err.is_some() {
            entry_retryable
        } else {
            snap.error.as_ref().is_some_and(|e| e.retryable)
        };
        let failed_provider_id = entry_provider.or_else(|| {
            snap.provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
        let recovery_class = snap
            .error
            .as_ref()
            .and_then(|e| e.recovery_class)
            .or(entry_rc)
            .unwrap_or_else(|| crate::review_gate::classify_turn_recovery_class(code, message, retryable));

        LatestTaskErrorMeta {
            err_seq,
            failed_provider_id,
            err_summary: message.to_string(),
            recovery_class,
        }
    }

    fn append_auto_recovery_input(
        &self,
        task_id: &str,
        prompt: &str,
        delivery_event_id: &str,
    ) -> Result<(), ha_types::KernelError> {
        let (fields, _mirror) = crate::task_lifecycle::task_input_fields(
            prompt,
            "auto_recovery",
            false,
            Some(delivery_event_id),
        )?;
        self.store
            .append(&self.store.journal_path(task_id), "task.input", fields)?;
        Ok(())
    }

    fn reopen_and_enqueue_auto_recovery(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        reason: &str,
        scope: &str,
        parent_task_id: Option<&str>,
        err_meta: &LatestTaskErrorMeta,
        wave: u32,
        prompt: &str,
        delivery_event_id: &str,
    ) -> bool {
        let plan = match evaluate_task_transition(snap, TaskOp::Reopen, &TaskOpContext::default()) {
            Ok(plan) => plan,
            Err(err) => {
                eprintln!(
                    "[ha-runtime][auto_recovery] reopen rejected for {}: {err}",
                    snap.task_id
                );
                return false;
            }
        };

        let mut reopen_fields = BTreeMap::new();
        reopen_fields.insert("reopenedBy".into(), Value::String("auto_recovery".into()));
        reopen_fields.insert("reason".into(), Value::String(reason.to_string()));
        reopen_fields.insert(
            "previousStatus".into(),
            Value::String(format!("{:?}", snap.status)),
        );
        if let Err(err) = self.store.append(
            &self.store.journal_path(&snap.task_id),
            plan.event_kind,
            reopen_fields,
        ) {
            eprintln!(
                "[ha-runtime][auto_recovery] append {} failed for {}: {err}",
                plan.event_kind, snap.task_id
            );
            return false;
        }
        if let Err(err) = self.append_auto_recovery_input(&snap.task_id, prompt, delivery_event_id) {
            eprintln!(
                "[ha-runtime][auto_recovery] append task.input failed for {}: {err}",
                snap.task_id
            );
            return false;
        }

        self.clear_task_error_backoff(&snap.task_id);
        self.commit_task_state_and_broadcast(
            &snap.task_id,
            plan.event_kind,
            json!({
                "taskId": snap.task_id,
                "actor": "auto_recovery",
                "reason": reason,
            }),
        );
        let mut evt = json!({
            "taskId": snap.task_id,
            "scope": scope,
            "wave": wave,
            "recoveryClass": err_meta.recovery_class,
            "reason": reason,
            "previousError": err_meta.err_summary,
        });
        if let Some(pid) = parent_task_id {
            evt["parentTaskId"] = Value::String(pid.to_string());
        }
        self.broadcast_update("task.auto_recovery", evt);
        if let Err(err) = self.enqueue(&snap.task_id) {
            eprintln!(
                "[ha-runtime][auto_recovery] enqueue failed for {}: {err}",
                snap.task_id
            );
            return false;
        }
        true
    }

    /// Stage 1: top-down recovery starting at root tasks whenever the project has an available
    /// provider again. Returns IDs of root tasks reopened or woken for inspection.
    pub fn reconcile_provider_available_auto_recovery_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let (paused_gate, snapshots, children_by_parent) = {
            let st = self.read_scheduler();
            if st.startup_inference_gate.paused {
                return Vec::new();
            }
            let queued: std::collections::HashSet<&str> =
                st.queue.iter().map(String::as_str).collect();
            let mut snaps = Vec::with_capacity(st.tasks.len());
            let mut children: HashMap<String, Vec<TaskRecoverySnapshot>> = HashMap::new();
            for snap in st.tasks.values() {
                let eff_status = Self::effective_task_status_in_state(&st, snap);
                let is_paused = Self::is_task_inference_paused_in_state(&st, snap);
                let is_active_or_queued =
                    st.active.contains(&snap.task_id) || queued.contains(snap.task_id.as_str());
                let rec = TaskRecoverySnapshot {
                    snap: Arc::clone(snap),
                    eff_status,
                    is_paused,
                    is_active_or_queued,
                };
                if let Some(ref pid) = snap.parent_task_id {
                    children.entry(pid.clone()).or_default().push(rec.clone());
                }
                snaps.push(rec);
            }
            (false, snaps, children)
        };
        if paused_gate || self.is_restarting_freeze() {
            return Vec::new();
        }

        let status_by_id: HashMap<&str, TaskStatus> = snapshots
            .iter()
            .map(|r| (r.snap.task_id.as_str(), r.eff_status))
            .collect();
        let now_ms = now.timestamp_millis().max(0) as u64;
        let now_epoch = now.timestamp();
        let mut recovered = Vec::new();

        for rec in &snapshots {
            let tid = &rec.snap.task_id;
            let direct_children = children_by_parent
                .get(tid)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            // Case 1A: recoverable-failed root task (root-first top-down recovery).
            if rec.snap.parent_task_id.is_none() && rec.eff_status == TaskStatus::Failed {
                let err_meta = self.latest_task_error_meta(&rec.snap);
                let (completed_waves, last_wave_ts, latest_err_seq) =
                    self.count_auto_recovery_waves_since_last_healthy_step(tid);
                let cooldown_secs = auto_recovery_cooldown_secs(completed_waves);
                let cooldown_elapsed = last_wave_ts
                    .is_none_or(|ts| now_epoch.saturating_sub(ts) >= cooldown_secs as i64);
                let project_provider_available = self.project_has_available_provider(
                    rec.snap.project_id.as_deref(),
                    err_meta.failed_provider_id.as_deref(),
                    err_meta.recovery_class,
                    now_ms,
                );
                let decision = evaluate_auto_recovery_admission(AutoRecoveryAdmissionFacts {
                    is_archived: rec.snap.archived,
                    is_failed_status: true,
                    is_recoverable_class: is_recoverable_class(err_meta.recovery_class),
                    is_paused_or_frozen: rec.is_paused,
                    is_internal_isolated_role: is_internal_isolated_role(&rec.snap),
                    project_provider_available,
                    within_wave_budget: completed_waves < MAX_AUTO_RECOVERY_WAVES,
                    cooldown_elapsed,
                    is_child: false,
                    parent_proved_healthy: false,
                    branch_epoch_matches: true,
                    peer_proved_healthy: false,
                    parent_is_failed: false,
                });
                if decision != AutoRecoveryDecision::AdmitRootRecovery {
                    let is_subordinate_workspace_explicit = rec
                        .snap
                        .project_id
                        .as_deref()
                        .is_some_and(|pid| !pid.trim().is_empty() && !ha_types::is_global_project(pid))
                        && rec
                            .snap
                            .agent_key
                            .as_deref()
                            .is_some_and(|ak| {
                                ConsoleAgentRole::from_agent_key(ak) == ConsoleAgentRole::Explicit
                            });
                    let exhausted_or_unrecoverable = !rec.snap.archived
                        && !rec.is_paused
                        && (completed_waves >= MAX_AUTO_RECOVERY_WAVES
                            || !is_recoverable_class(err_meta.recovery_class));
                    if is_subordinate_workspace_explicit && exhausted_or_unrecoverable {
                        let esc_key = format!(
                            "ceo-ws-anomaly:{tid}:{}",
                            err_meta.err_seq.unwrap_or(latest_err_seq)
                        );
                        let already_sent = self
                            .read_patrol()
                            .patrol_woken_parents
                            .contains_key(&esc_key);
                        if !already_sent {
                            self.write_patrol()
                                .patrol_woken_parents
                                .insert(esc_key, "notified".to_string());
                            let from_key = rec
                                .snap
                                .agent_key
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                            let pid = rec.snap.project_id.as_deref().unwrap_or("unknown");
                            let subject = format!(
                                "工作区异常升级：{pid} 交互 Agent 自恢复耗尽 ({:?})",
                                err_meta.recovery_class
                            );
                            let body = format!(
                                "工作区 `{pid}` 根任务 `{tid}`（{}）在本地 Scope 内尝试自恢复 {} 波后仍处于 Failed：
- 错误类别：{:?}
- 最近错误：{}
请全局 CEO 核查是否涉及 Provider 配额/机器资源瓶颈或需向用户汇报。",
                                rec.snap.title, completed_waves, err_meta.recovery_class, err_meta.err_summary
                            );
                            if let Err(err) = self.send_agent_comm(
                                from_key,
                                ha_types::DEFAULT_CEO_AGENT_KEY,
                                &subject,
                                &body,
                            ) {
                                eprintln!(
                                    "[ha-runtime][auto_recovery] notify CEO for {tid} failed: {err}"
                                );
                            }
                        }
                    }
                    continue;
                }
                let child_status_lines = format_direct_child_status_lines(self, direct_children);
                let prompt = format_root_auto_recovery_prompt(
                    &rec.snap.title,
                    &err_meta.err_summary,
                    err_meta.recovery_class,
                    &child_status_lines,
                );
                let wave = completed_waves.saturating_add(1);
                let delivery_id = format!(
                    "auto-recovery:{tid}:{}:w{wave}",
                    err_meta.err_seq.unwrap_or(latest_err_seq)
                );
                let mut snap_for_reopen = rec.snap.as_ref().clone();
                snap_for_reopen.status = rec.eff_status;
                if self.reopen_and_enqueue_auto_recovery(
                    &snap_for_reopen,
                    "provider_available_topdown_auto_recovery",
                    "root",
                    None,
                    &err_meta,
                    wave,
                    &prompt,
                    &delivery_id,
                ) {
                    recovered.push(tid.clone());
                }
                continue;
            }

            // Case 1B: healthy `Waiting` (non-human-wait) root OR non-root Leader task with
            // recoverable-failed direct children (unless its own parent is currently Failed).
            let own_parent_is_failed = rec
                .snap
                .parent_task_id
                .as_deref()
                .and_then(|pid| status_by_id.get(pid).copied())
                == Some(TaskStatus::Failed);
            if rec.eff_status == TaskStatus::Waiting
                && !own_parent_is_failed
                && !rec.snap.archived
                && !rec.is_paused
                && !is_waiting_on_human(&rec.snap)
                && !is_internal_isolated_role(&rec.snap)
                && !rec.is_active_or_queued
                && !direct_children.is_empty()
            {
                let mut recoverable_child_keys = Vec::new();
                let mut child_rc_sample = None;
                for c in direct_children {
                    if c.eff_status != TaskStatus::Failed || c.snap.archived || c.is_paused {
                        continue;
                    }
                    let branch_ok = c
                        .snap
                        .parent_branch_epoch
                        .is_none_or(|e| e == rec.snap.branch_epoch);
                    if !branch_ok {
                        continue;
                    }
                    let c_meta = self.latest_task_error_meta(&c.snap);
                    if !is_recoverable_class(c_meta.recovery_class) {
                        continue;
                    }
                    let provider_ok = self.project_has_available_provider(
                        c.snap
                            .project_id
                            .as_deref()
                            .or(rec.snap.project_id.as_deref()),
                        c_meta.failed_provider_id.as_deref(),
                        c_meta.recovery_class,
                        now_ms,
                    );
                    if provider_ok {
                        recoverable_child_keys.push(format!(
                            "{}:{}",
                            c.snap.task_id,
                            c_meta.err_seq.unwrap_or(0)
                        ));
                        if child_rc_sample.is_none() {
                            child_rc_sample = Some(c_meta.recovery_class);
                        }
                    }
                }
                if recoverable_child_keys.is_empty() {
                    continue;
                }
                recoverable_child_keys.sort();
                let (completed_waves, last_wave_ts, _) =
                    self.count_auto_recovery_waves_since_last_healthy_step(tid);
                let cooldown_secs = auto_recovery_cooldown_secs(completed_waves);
                let cooldown_elapsed = last_wave_ts
                    .is_none_or(|ts| now_epoch.saturating_sub(ts) >= cooldown_secs as i64);
                if completed_waves >= MAX_AUTO_RECOVERY_WAVES || !cooldown_elapsed {
                    continue;
                }
                let delivery_id = format!(
                    "auto-recovery:{tid}:children:{}",
                    recoverable_child_keys.join(",")
                );
                if self.journal_contains_delivery_event_id(tid, &delivery_id) {
                    continue;
                }
                let child_status_lines = format_direct_child_status_lines(self, direct_children);
                let rc = child_rc_sample.unwrap_or(ErrorRecoveryClass::RecoverableInfra);
                let prompt = format_root_auto_recovery_prompt(
                    &rec.snap.title,
                    "部分直接子任务因可恢复故障失败，项目现已有可用 Provider",
                    rc,
                    &child_status_lines,
                );
                if let Err(err) = self.append_auto_recovery_input(tid, &prompt, &delivery_id) {
                    eprintln!(
                        "[ha-runtime][auto_recovery] append Case 1B task.input failed for {tid}: {err}"
                    );
                    continue;
                }
                self.clear_task_error_backoff(tid);
                let wave = completed_waves.saturating_add(1);
                self.broadcast_update(
                    "task.auto_recovery",
                    json!({
                        "taskId": tid,
                        "scope": "root_child_inspect",
                        "wave": wave,
                        "recoveryClass": rc,
                        "reason": "provider_available_child_inspect",
                    }),
                );
                if let Err(err) = self.enqueue(tid) {
                    eprintln!(
                        "[ha-runtime][auto_recovery] enqueue Case 1B failed for {tid}: {err}"
                    );
                    continue;
                }
                recovered.push(tid.clone());
            }
        }

        recovered
    }

    /// Stage 2: once a parent task proves healthy model inference (`has_valid_response == true`),
    /// automatically retries eligible recoverable-failed direct children.
    pub fn cascade_auto_retry_recoverable_children_on_parent_healthy(
        self: &Arc<Self>,
        parent_task_id: &str,
    ) -> Vec<String> {
        let (parent_branch_epoch, parent_project_id, direct_children) = {
            let st = self.read_scheduler();
            if st.startup_inference_gate.paused {
                return Vec::new();
            }
            let Some(parent) = st.tasks.get(parent_task_id) else {
                return Vec::new();
            };
            let mut kids = Vec::new();
            for snap in st.tasks.values() {
                if snap.parent_task_id.as_deref() == Some(parent_task_id) {
                    let eff_status = Self::effective_task_status_in_state(&st, snap);
                    let is_paused = Self::is_task_inference_paused_in_state(&st, snap);
                    kids.push((Arc::clone(snap), eff_status, is_paused));
                }
            }
            (parent.branch_epoch, parent.project_id.clone(), kids)
        };
        if self.is_restarting_freeze() || direct_children.is_empty() {
            return Vec::new();
        }

        let now = chrono::Utc::now();
        let now_ms = now.timestamp_millis().max(0) as u64;
        let now_epoch = now.timestamp();
        let mut retried = Vec::new();

        for (child, eff_status, child_is_paused) in direct_children {
            if eff_status != TaskStatus::Failed {
                continue;
            }
            let cid = &child.task_id;
            let err_meta = self.latest_task_error_meta(&child);
            let (completed_waves, last_wave_ts, latest_err_seq) =
                self.count_auto_recovery_waves_since_last_healthy_step(cid);
            let cooldown_secs = auto_recovery_cooldown_secs(completed_waves);
            let cooldown_elapsed = last_wave_ts
                .is_none_or(|ts| now_epoch.saturating_sub(ts) >= cooldown_secs as i64);
            let branch_epoch_matches = child
                .parent_branch_epoch
                .is_none_or(|e| e == parent_branch_epoch);
            let project_provider_available = self.project_has_available_provider(
                child
                    .project_id
                    .as_deref()
                    .or(parent_project_id.as_deref()),
                err_meta.failed_provider_id.as_deref(),
                err_meta.recovery_class,
                now_ms,
            );
            let decision = evaluate_auto_recovery_admission(AutoRecoveryAdmissionFacts {
                is_archived: child.archived,
                is_failed_status: true,
                is_recoverable_class: is_recoverable_class(err_meta.recovery_class),
                is_paused_or_frozen: child_is_paused,
                is_internal_isolated_role: is_internal_isolated_role(&child),
                project_provider_available,
                within_wave_budget: completed_waves < MAX_AUTO_RECOVERY_WAVES,
                cooldown_elapsed,
                is_child: true,
                parent_proved_healthy: true,
                branch_epoch_matches,
                peer_proved_healthy: false,
                parent_is_failed: false,
            });
            if decision != AutoRecoveryDecision::AdmitChildCascadeRecovery {
                continue;
            }

            let wave = completed_waves.saturating_add(1);
            let delivery_id = format!(
                "auto-recovery:{cid}:{}:w{wave}",
                err_meta.err_seq.unwrap_or(latest_err_seq)
            );
            let prompt = format_child_auto_recovery_prompt(
                &child.title,
                parent_task_id,
                &err_meta.err_summary,
                err_meta.recovery_class,
            );
            let mut snap_for_reopen = child.as_ref().clone();
            snap_for_reopen.status = eff_status;
            if self.reopen_and_enqueue_auto_recovery(
                &snap_for_reopen,
                "parent_healthy_cascade_auto_recovery",
                "child",
                Some(parent_task_id),
                &err_meta,
                wave,
                &prompt,
                &delivery_id,
            ) {
                retried.push(cid.clone());
            }
        }

        retried
    }

    /// Stage 2 + 2B: triggered whenever any task completes a valid model inference.
    /// 1. Cascades auto-retry to eligible recoverable-failed direct children (Stage 2).
    /// 2. If the task has a parent that is NOT `Failed`, cascades auto-retry to eligible
    ///    recoverable-failed sibling tasks (Stage 2B, peer-healthy signal).
    /// 3. If the task's parent IS `Failed`, notifies `provider_recovery_notify` so Stage 1
    ///    reopens the failed parent top-down instead of bypassing it.
    pub fn cascade_auto_retry_on_healthy_inference(
        self: &Arc<Self>,
        healthy_task_id: &str,
    ) -> Vec<String> {
        let mut retried = self.cascade_auto_retry_recoverable_children_on_parent_healthy(healthy_task_id);
        let (parent_info, siblings) = {
            let st = self.read_scheduler();
            if st.startup_inference_gate.paused {
                return retried;
            }
            let Some(healthy_snap) = st.tasks.get(healthy_task_id) else {
                return retried;
            };
            let Some(parent_id) = healthy_snap.parent_task_id.clone() else {
                return retried;
            };
            let Some(parent_snap) = st.tasks.get(&parent_id) else {
                return retried;
            };
            let parent_eff = Self::effective_task_status_in_state(&st, parent_snap);
            let parent_is_failed = parent_eff == TaskStatus::Failed;
            let parent_branch_epoch = parent_snap.branch_epoch;
            let parent_project_id = parent_snap.project_id.clone();
            let mut sibs = Vec::new();
            for snap in st.tasks.values() {
                if snap.task_id != healthy_task_id
                    && snap.parent_task_id.as_deref() == Some(parent_id.as_str())
                {
                    let eff_status = Self::effective_task_status_in_state(&st, snap);
                    let is_paused = Self::is_task_inference_paused_in_state(&st, snap);
                    sibs.push((Arc::clone(snap), eff_status, is_paused));
                }
            }
            (
                (parent_id, parent_branch_epoch, parent_project_id, parent_is_failed),
                sibs,
            )
        };
        if self.is_restarting_freeze() {
            return retried;
        }
        let (parent_id, parent_branch_epoch, parent_project_id, parent_is_failed) = parent_info;
        if parent_is_failed {
            self.provider_recovery_notify.notify_waiters();
            return retried;
        }
        if siblings.is_empty() {
            return retried;
        }
        let now = chrono::Utc::now();
        let now_ms = now.timestamp_millis().max(0) as u64;
        let now_epoch = now.timestamp();
        for (sib, eff_status, sib_is_paused) in siblings {
            if eff_status != TaskStatus::Failed {
                continue;
            }
            let sid = &sib.task_id;
            let err_meta = self.latest_task_error_meta(&sib);
            let (completed_waves, last_wave_ts, latest_err_seq) =
                self.count_auto_recovery_waves_since_last_healthy_step(sid);
            let cooldown_secs = auto_recovery_cooldown_secs(completed_waves);
            let cooldown_elapsed = last_wave_ts
                .is_none_or(|ts| now_epoch.saturating_sub(ts) >= cooldown_secs as i64);
            let branch_epoch_matches = sib
                .parent_branch_epoch
                .is_none_or(|e| e == parent_branch_epoch);
            let project_provider_available = self.project_has_available_provider(
                sib.project_id
                    .as_deref()
                    .or(parent_project_id.as_deref()),
                err_meta.failed_provider_id.as_deref(),
                err_meta.recovery_class,
                now_ms,
            );
            let decision = evaluate_auto_recovery_admission(AutoRecoveryAdmissionFacts {
                is_archived: sib.archived,
                is_failed_status: true,
                is_recoverable_class: is_recoverable_class(err_meta.recovery_class),
                is_paused_or_frozen: sib_is_paused,
                is_internal_isolated_role: is_internal_isolated_role(&sib),
                project_provider_available,
                within_wave_budget: completed_waves < MAX_AUTO_RECOVERY_WAVES,
                cooldown_elapsed,
                is_child: true,
                parent_proved_healthy: false,
                branch_epoch_matches,
                peer_proved_healthy: true,
                parent_is_failed: false,
            });
            if decision != AutoRecoveryDecision::AdmitPeerCascadeRecovery {
                continue;
            }
            let wave = completed_waves.saturating_add(1);
            let delivery_id = format!(
                "auto-recovery:{sid}:{}:peer:w{wave}",
                err_meta.err_seq.unwrap_or(latest_err_seq)
            );
            let prompt = format_peer_auto_recovery_prompt(
                &sib.title,
                healthy_task_id,
                &parent_id,
                &err_meta.err_summary,
                err_meta.recovery_class,
            );
            let mut snap_for_reopen = sib.as_ref().clone();
            snap_for_reopen.status = eff_status;
            if self.reopen_and_enqueue_auto_recovery(
                &snap_for_reopen,
                "peer_healthy_cascade_auto_recovery",
                "sibling",
                Some(&parent_id),
                &err_meta,
                wave,
                &prompt,
                &delivery_id,
            ) {
                retried.push(sid.clone());
            }
        }
        retried
    }

    fn append_manager_supervision_input(
        &self,
        parent_id: &str,
        prompt: &str,
        delivery_event_id: &str,
    ) -> Result<(), ha_types::KernelError> {
        let (fields, _mirror) = crate::task_lifecycle::task_input_fields(
            prompt,
            "manager_supervision",
            false,
            Some(delivery_event_id),
        )?;
        self.store
            .append(&self.store.journal_path(parent_id), "task.input", fields)?;
        Ok(())
    }

    fn parent_journal_contains_supervision_key(&self, parent_id: &str, dedup_key: &str) -> bool {
        self.store
            .replay(&self.store.journal_path(parent_id))
            .iter()
            .any(|entry| {
                entry.kind == "task.input"
                    && entry.data.get("source").and_then(Value::as_str)
                        == Some("manager_supervision")
                    && entry
                        .data
                        .get("deliveryEventId")
                        .and_then(Value::as_str)
                        .is_some_and(|did| did == dedup_key || did.split(',').any(|p| p == dedup_key))
            })
    }

    fn count_manager_supervision_waves_by_prefix(
        &self,
        target_id: &str,
        prefix: &str,
    ) -> (u32, Option<i64>) {
        let entries = self.store.replay(&self.store.journal_path(target_id));
        let mut waves: u32 = 0;
        let mut last_ts: Option<i64> = None;
        for entry in &entries {
            if entry.kind != "task.input"
                || entry.data.get("source").and_then(Value::as_str) != Some("manager_supervision")
            {
                continue;
            }
            let matched = entry
                .data
                .get("deliveryEventId")
                .and_then(Value::as_str)
                .is_some_and(|did| did.split(',').any(|part| part.starts_with(prefix)));
            if matched {
                waves = waves.saturating_add(1);
                last_ts = parse_rfc3339_epoch_secs(&entry.ts);
            }
        }
        (waves, last_ts)
    }

    fn count_manager_supervision_stall_waves(
        &self,
        parent_id: &str,
        child_id: &str,
        owner_epoch: u64,
    ) -> (u32, Option<i64>) {
        let prefix = format!("mgr-supervision:{parent_id}:stalled:{child_id}:e{owner_epoch}:");
        self.count_manager_supervision_waves_by_prefix(parent_id, &prefix)
    }

    fn trailing_consecutive_retries_and_hint(&self, child_id: &str) -> (u32, u64, Option<String>) {
        let entries = self
            .store
            .replay_tail(&self.store.journal_path(child_id), 32, 32 * 1024);
        let mut retries: u32 = 0;
        let mut last_healthy_seq: u64 = 0;
        for entry in &entries {
            match ha_operators::runtime_wire_op::classify_trailing_retry_journal_kind(
                entry.kind.as_str(),
            ) {
                Some(ha_operators::runtime_wire_op::TrailingRetryJournalKind::HealthyProgress) => {
                    retries = 0;
                    last_healthy_seq = entry.seq;
                }
                Some(ha_operators::runtime_wire_op::TrailingRetryJournalKind::TaskRetry) => {
                    retries = retries.saturating_add(1);
                }
                None => {}
            }
        }
        let hint = entries.last().map(|e| format!("{} seq={}", e.kind, e.seq));
        (retries, last_healthy_seq, hint)
    }

    /// Stage 3 convenience entry point that runs stall detection read-only and feeds
    /// `reconcile_manager_supervision_with_stalled_at`.
    pub fn reconcile_manager_supervision_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let stalled_ids = self.detect_stalled_active_tasks_at(crate::DEFAULT_STALL_SUSPECT_SECS, now);
        self.reconcile_manager_supervision_with_stalled_at(now, &stalled_ids)
    }

    /// Stage 3: Proactive Manager supervision loop.
    /// Detects stalled, repeatedly-retrying, and unresolved-failed direct children (including
    /// `TerminalLogic`, `turn_hard_timeout`, `RequiresUserDecision`, and wave-exhausted
    /// recoverable failures) and wakes or delivers a coalesced inspection/disposition prompt
    /// to the direct parent Manager (root or non-root Leader).
    pub fn reconcile_manager_supervision_with_stalled_at(
        self: &Arc<Self>,
        now: chrono::DateTime<chrono::Utc>,
        stalled_task_ids: &[String],
    ) -> Vec<String> {
        let (paused_gate, snapshots, children_by_parent) = {
            let st = self.read_scheduler();
            if st.startup_inference_gate.paused {
                return Vec::new();
            }
            let queued: std::collections::HashSet<&str> =
                st.queue.iter().map(String::as_str).collect();
            let mut snaps = Vec::with_capacity(st.tasks.len());
            let mut children: HashMap<String, Vec<TaskRecoverySnapshot>> = HashMap::new();
            for snap in st.tasks.values() {
                let eff_status = Self::effective_task_status_in_state(&st, snap);
                let is_paused = Self::is_task_inference_paused_in_state(&st, snap);
                let is_active_or_queued =
                    st.active.contains(&snap.task_id) || queued.contains(snap.task_id.as_str());
                let rec = TaskRecoverySnapshot {
                    snap: Arc::clone(snap),
                    eff_status,
                    is_paused,
                    is_active_or_queued,
                };
                if let Some(ref pid) = snap.parent_task_id {
                    children.entry(pid.clone()).or_default().push(rec.clone());
                }
                snaps.push(rec);
            }
            (false, snaps, children)
        };
        if paused_gate || self.is_restarting_freeze() {
            return Vec::new();
        }

        const MANAGER_SUPERVISION_RFR_STALE_SECS: i64 = 120;
        const MANAGER_SUPERVISION_BLOCKED_STALE_SECS: i64 = 180;
        const ORPHAN_WAIT_SELF_CHECK_SECS: i64 = 300;
        let stalled_set: std::collections::HashSet<&str> =
            stalled_task_ids.iter().map(String::as_str).collect();
        let now_ms = now.timestamp_millis().max(0) as u64;
        let now_epoch = now.timestamp();
        let mut notified_parents = Vec::new();
        let mut added_woken_keys = false;

        for parent in &snapshots {
            let parent_id = &parent.snap.task_id;
            let mut supervised: Vec<&TaskRecoverySnapshot> = children_by_parent
                .get(parent_id)
                .map(|v| v.iter().collect())
                .unwrap_or_default();
            if Self::is_shared_main_session_task(&parent.snap) {
                if let Some(parent_agent_key) = parent.snap.agent_key.as_deref() {
                    let mut seen_ids: std::collections::HashSet<&str> = supervised
                        .iter()
                        .map(|c| c.snap.task_id.as_str())
                        .collect();
                    for peer in &snapshots {
                        if peer.snap.parent_task_id.is_none()
                            && peer.snap.task_id != *parent_id
                            && !peer.snap.archived
                            && peer.snap.stage != Some(TaskStage::Closed)
                            && peer.snap.creator_id.as_deref() == Some(parent_agent_key)
                            && peer.snap.project_id == parent.snap.project_id
                            && seen_ids.insert(peer.snap.task_id.as_str())
                        {
                            supervised.push(peer);
                        }
                    }
                }
            }
            if supervised.is_empty() {
                continue;
            }
            let parent_is_waiting = parent.eff_status == TaskStatus::Waiting && !parent.is_active_or_queued;
            let parent_is_running = parent.eff_status == TaskStatus::Running || parent.is_active_or_queued;
            if !parent_is_waiting && !parent_is_running {
                continue;
            }

            let mut admitted_reports: Vec<ManagerSupervisionChildReport> = Vec::new();
            let mut admitted_keys: Vec<String> = Vec::new();
            let mut wake_parent = false;

            for child in supervised {
                let cid = &child.snap.task_id;
                let branch_epoch_matches = child
                    .snap
                    .parent_branch_epoch
                    .is_none_or(|e| e == parent.snap.branch_epoch);

                let candidate: Option<(
                    ManagerSupervisionChildReport,
                    String,
                    bool,
                    bool,
                )> = if child.eff_status == TaskStatus::Running && stalled_set.contains(cid.as_str())
                {
                    let (waves, last_wave_ts) =
                        self.count_manager_supervision_stall_waves(parent_id, cid, child.snap.owner_epoch);
                    let cooldown_secs = manager_supervision_cooldown_secs(waves);
                    let cooldown_elapsed = last_wave_ts
                        .is_none_or(|ts| now_epoch.saturating_sub(ts) >= cooldown_secs as i64);
                    let next_wave = waves.saturating_add(1);
                    let key = format!(
                        "mgr-supervision:{parent_id}:stalled:{cid}:e{}:w{next_wave}",
                        child.snap.owner_epoch
                    );
                    let (_, _, hint) = self.trailing_consecutive_retries_and_hint(cid);
                    Some((
                        ManagerSupervisionChildReport {
                            task_id: cid.clone(),
                            title: child.snap.title.clone(),
                            trigger: ManagerSupervisionTrigger::ChildStalled,
                            status_label: "running".to_string(),
                            detail: format!("已持续 {} 秒无新事件（请 Manager 结合上下文语义自行核查，切勿误杀）", crate::DEFAULT_STALL_SUSPECT_SECS),
                            recovery_class: None,
                            journal_tail_hint: hint,
                        },
                        key,
                        waves < MAX_MANAGER_SUPERVISION_STALL_WAVES,
                        cooldown_elapsed,
                    ))
                } else if child.eff_status == TaskStatus::Running {
                    let (retries, last_healthy_seq, hint) =
                        self.trailing_consecutive_retries_and_hint(cid);
                    if retries >= MANAGER_SUPERVISION_RETRY_THRESHOLD {
                        let bucket = (retries / MANAGER_SUPERVISION_RETRY_THRESHOLD).min(2);
                        let key = format!(
                            "mgr-supervision:{parent_id}:retry:{cid}:s{last_healthy_seq}:b{bucket}"
                        );
                        Some((
                            ManagerSupervisionChildReport {
                                task_id: cid.clone(),
                                title: child.snap.title.clone(),
                                trigger: ManagerSupervisionTrigger::ChildRepeatedRetry,
                                status_label: "running".to_string(),
                                detail: format!("已连续重试 {retries} 次且无健康进展"),
                                recovery_class: None,
                                journal_tail_hint: hint,
                            },
                            key,
                            true,
                            true,
                        ))
                    } else {
                        None
                    }
                } else if child.eff_status == TaskStatus::Failed {
                    let err_meta = self.latest_task_error_meta(&child.snap);
                    let (auto_waves, _, _) =
                        self.count_auto_recovery_waves_since_last_healthy_step(cid);
                    let project_provider_available = self.project_has_available_provider(
                        child
                            .snap
                            .project_id
                            .as_deref()
                            .or(parent.snap.project_id.as_deref()),
                        err_meta.failed_provider_id.as_deref(),
                        err_meta.recovery_class,
                        now_ms,
                    );
                    let needs_manager = !is_recoverable_class(err_meta.recovery_class)
                        || auto_waves >= MAX_AUTO_RECOVERY_WAVES
                        || !project_provider_available;
                    if needs_manager {
                        let key = format!(
                            "mgr-supervision:{parent_id}:failed:{cid}:seq{}",
                            err_meta.err_seq.unwrap_or(0)
                        );
                        let (_, _, hint) = self.trailing_consecutive_retries_and_hint(cid);
                        Some((
                            ManagerSupervisionChildReport {
                                task_id: cid.clone(),
                                title: child.snap.title.clone(),
                                trigger: ManagerSupervisionTrigger::ChildUnresolvedFailed,
                                status_label: "failed".to_string(),
                                detail: err_meta.err_summary.chars().take(180).collect(),
                                recovery_class: Some(err_meta.recovery_class),
                                journal_tail_hint: hint,
                            },
                            key,
                            true,
                            true,
                        ))
                    } else {
                        None
                    }
                } else if child.eff_status == TaskStatus::ReadyForReview && parent_is_waiting {
                    let child_idle = parse_rfc3339_epoch_secs(&child.snap.updated_at)
                        .map(|ts| now_epoch.saturating_sub(ts))
                        .unwrap_or(0);
                    if child_idle >= MANAGER_SUPERVISION_RFR_STALE_SECS {
                        let key = format!(
                            "mgr-supervision:{parent_id}:rfr:{cid}:e{}",
                            child.snap.owner_epoch
                        );
                        let (_, _, hint) = self.trailing_consecutive_retries_and_hint(cid);
                        Some((
                            ManagerSupervisionChildReport {
                                task_id: cid.clone(),
                                title: child.snap.title.clone(),
                                trigger: ManagerSupervisionTrigger::ChildReadyForReviewStale,
                                status_label: "ready_for_review".to_string(),
                                detail: format!(
                                    "已交付待验收持续 {child_idle} 秒，父任务仍在等待未唤醒；请核查证据并收口"
                                ),
                                recovery_class: None,
                                journal_tail_hint: hint,
                            },
                            key,
                            true,
                            true,
                        ))
                    } else {
                        None
                    }
                } else if child.eff_status == TaskStatus::Blocked
                    && !is_waiting_on_human(&child.snap)
                {
                    let child_idle = parse_rfc3339_epoch_secs(&child.snap.updated_at)
                        .map(|ts| now_epoch.saturating_sub(ts))
                        .unwrap_or(0);
                    if child_idle >= MANAGER_SUPERVISION_BLOCKED_STALE_SECS {
                        let key = format!(
                            "mgr-supervision:{parent_id}:blocked:{cid}:e{}",
                            child.snap.owner_epoch
                        );
                        let (_, _, hint) = self.trailing_consecutive_retries_and_hint(cid);
                        let detail = match child.snap.pending_approval.as_ref() {
                            Some(ap) if !ap.requires_human => format!(
                                "内部审批/请示（{}）挂起已持续 {child_idle} 秒（非人类审批）；请立即裁决：escalate.op(action=\"approve\", taskId=\"{cid}\", note=\"...\") / escalate.op(action=\"reject\", taskId=\"{cid}\", note=\"...\") / swarm.stop(taskId=\"{cid}\")",
                                ap.approval_id
                            ),
                            _ => format!(
                                "内部受阻等待协调已持续 {child_idle} 秒（非人类审批）；请处理其阻塞或重新安排"
                            ),
                        };
                        Some((
                            ManagerSupervisionChildReport {
                                task_id: cid.clone(),
                                title: child.snap.title.clone(),
                                trigger: ManagerSupervisionTrigger::ChildBlockedPendingCoordination,
                                status_label: "blocked".to_string(),
                                detail,
                                recovery_class: None,
                                journal_tail_hint: hint,
                            },
                            key,
                            true,
                            true,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let Some((report, dedup_key, within_wave_budget, cooldown_elapsed)) = candidate else {
                    continue;
                };
                let seen_mem = {
                    let patrol = self.read_patrol();
                    patrol.patrol_woken_parents.contains_key(&dedup_key)
                };
                let already_notified = seen_mem
                    || self.parent_journal_contains_supervision_key(parent_id, &dedup_key);
                let decision = evaluate_manager_supervision_admission(ManagerSupervisionFacts {
                    parent_is_waiting,
                    parent_is_running,
                    parent_is_human_waiting: is_waiting_on_human(&parent.snap),
                    parent_is_paused_or_archived: parent.is_paused || parent.snap.archived,
                    parent_is_internal_isolated: is_internal_isolated_role(&parent.snap),
                    child_is_paused_or_archived: child.is_paused || child.snap.archived,
                    branch_epoch_matches,
                    within_wave_budget,
                    cooldown_elapsed,
                    already_notified_for_key: already_notified,
                });
                match decision {
                    ManagerSupervisionDecision::WakeWaitingManager => {
                        wake_parent = true;
                        admitted_keys.push(dedup_key);
                        admitted_reports.push(report);
                    }
                    ManagerSupervisionDecision::DeliverToRunningManager => {
                        admitted_keys.push(dedup_key);
                        admitted_reports.push(report);
                    }
                    ManagerSupervisionDecision::DeferCooldown
                    | ManagerSupervisionDecision::DenyNotEligible => {}
                }
            }

            if admitted_reports.is_empty() {
                continue;
            }
            admitted_keys.sort();
            let delivery_id = admitted_keys.join(",");
            let prompt = format_manager_supervision_prompt(&parent.snap.title, &admitted_reports);
            if let Err(err) = self.append_manager_supervision_input(parent_id, &prompt, &delivery_id) {
                eprintln!(
                    "[ha-runtime][manager_supervision] append task.input failed for {parent_id}: {err}"
                );
                continue;
            }
            {
                let mut patrol = self.write_patrol();
                for k in &admitted_keys {
                    patrol.patrol_woken_parents.insert(k.clone(), "notified".to_string());
                }
                added_woken_keys = true;
            }
            let child_ids: Vec<String> = admitted_reports.iter().map(|r| r.task_id.clone()).collect();
            let triggers: Vec<&str> = admitted_reports.iter().map(|r| r.trigger.as_str()).collect();
            self.broadcast_update(
                "task.manager_supervision",
                json!({
                    "taskId": parent_id,
                    "childIds": child_ids,
                    "triggers": triggers,
                    "summary": format!("提醒 Lead 核查 {} 个在途任务的执行状态（框架不强杀）", admitted_reports.len()),
                }),
            );
            if wake_parent {
                self.clear_task_error_backoff(parent_id);
                if let Err(err) = self.enqueue(parent_id) {
                    eprintln!(
                        "[ha-runtime][manager_supervision] enqueue failed for {parent_id}: {err}"
                    );
                    continue;
                }
            }
            notified_parents.push(parent_id.clone());
        }

        // Second pass: soft self-check reminder for zero-dependency orphaned `Waiting` tasks.
        // Strictly load ticket ledger before acquiring `scheduler -> mailbox -> exec_pool` locks.
        let ticket_idx = self.load_ticket_ledger_index();
        let orphan_candidates: Vec<(Arc<TaskSnapshot>, i64)> = {
            let st = self.read_scheduler();
            let mailbox = self.read_mailbox();
            let exec_pool = self.read_exec_pool();
            let queued: std::collections::HashSet<&str> =
                st.queue.iter().map(String::as_str).collect();
            let mut out = Vec::new();
            for snap in st.tasks.values() {
                let tid = &snap.task_id;
                let eff_status = Self::effective_task_status_in_state(&st, snap);
                let is_paused = Self::is_task_inference_paused_in_state(&st, snap);
                let is_active_or_queued = st.active.contains(tid)
                    || queued.contains(tid.as_str())
                    || st.pending_requeue.contains(tid)
                    || mailbox.pending_coalesced_wakes.contains_key(tid)
                    || mailbox.pending_wave_wake_parents.contains(tid);
                if eff_status != TaskStatus::Waiting
                    || snap.archived
                    || snap.stage == Some(TaskStage::Closed)
                    || is_paused
                    || is_active_or_queued
                    || is_waiting_on_human(snap)
                    || snap.pending_approval.is_some()
                    || is_internal_isolated_role(snap)
                {
                    continue;
                }
                let idle_secs = parse_rfc3339_epoch_secs(&snap.updated_at)
                    .map(|ts| now_epoch.saturating_sub(ts))
                    .unwrap_or(0);
                if idle_secs < ORPHAN_WAIT_SELF_CHECK_SECS {
                    continue;
                }
                let wait_counts =
                    Self::inflight_wait_counts_in_state(&st, &exec_pool, &ticket_idx, tid);
                if !wait_counts.has_any() {
                    out.push((Arc::clone(snap), idle_secs));
                }
            }
            out
        };

        for (snap, idle_secs) in orphan_candidates {
            let tid = &snap.task_id;
            let prefix = format!("mgr-supervision:{tid}:orphan-wait:e{}:", snap.owner_epoch);
            let (waves, last_wave_ts) = self.count_manager_supervision_waves_by_prefix(tid, &prefix);
            let cooldown_secs = manager_supervision_cooldown_secs(waves);
            let cooldown_elapsed = last_wave_ts
                .is_none_or(|ts| now_epoch.saturating_sub(ts) >= cooldown_secs as i64);
            let next_wave = waves.saturating_add(1);
            let dedup_key = format!("{prefix}w{next_wave}");
            let seen_mem = self
                .read_patrol()
                .patrol_woken_parents
                .contains_key(&dedup_key);
            let already_notified =
                seen_mem || self.parent_journal_contains_supervision_key(tid, &dedup_key);
            let decision = evaluate_manager_supervision_admission(ManagerSupervisionFacts {
                parent_is_waiting: true,
                parent_is_running: false,
                parent_is_human_waiting: false,
                parent_is_paused_or_archived: false,
                parent_is_internal_isolated: false,
                child_is_paused_or_archived: false,
                branch_epoch_matches: true,
                within_wave_budget: waves < MAX_MANAGER_SUPERVISION_STALL_WAVES,
                cooldown_elapsed,
                already_notified_for_key: already_notified,
            });
            if decision != ManagerSupervisionDecision::WakeWaitingManager {
                continue;
            }
            let (_, _, hint) = self.trailing_consecutive_retries_and_hint(tid);
            let report = ManagerSupervisionChildReport {
                task_id: tid.clone(),
                title: snap.title.clone(),
                trigger: ManagerSupervisionTrigger::OrphanedWaitingSelfCheck,
                status_label: "waiting".to_string(),
                detail: format!(
                    "已空等 {idle_secs} 秒且无在途子任务、协作者、Ticket、定时器或托管命令（框架不强杀）；请自检是否可关闭（task.close）或继续执行"
                ),
                recovery_class: None,
                journal_tail_hint: hint,
            };
            let prompt = format_manager_supervision_prompt(&snap.title, &[report]);
            if let Err(err) = self.append_manager_supervision_input(tid, &prompt, &dedup_key) {
                eprintln!(
                    "[ha-runtime][manager_supervision] append orphan-wait task.input failed for {tid}: {err}"
                );
                continue;
            }
            self.write_patrol()
                .patrol_woken_parents
                .insert(dedup_key, "notified".to_string());
            added_woken_keys = true;
            self.broadcast_update(
                "task.manager_supervision",
                json!({
                    "taskId": tid,
                    "childIds": [tid],
                    "triggers": [ManagerSupervisionTrigger::OrphanedWaitingSelfCheck.as_str()],
                    "summary": "提醒空等任务自检：当前无在途依赖（框架不强杀）",
                }),
            );
            self.clear_task_error_backoff(tid);
            if let Err(err) = self.enqueue(tid) {
                eprintln!(
                    "[ha-runtime][manager_supervision] enqueue orphan-wait failed for {tid}: {err}"
                );
                continue;
            }
            if !notified_parents.contains(tid) {
                notified_parents.push(tid.clone());
            }
        }

        if added_woken_keys {
            self.persist_watchdog_woken_state();
        }
        notified_parents
    }

    #[doc(hidden)]
    pub fn mark_task_active_for_test(&self, task_id: &str) {
        self.write_scheduler().active.insert(task_id.to_string());
    }
}

fn format_direct_child_status_lines(
    rt: &KernelRuntime,
    children: &[TaskRecoverySnapshot],
) -> Vec<String> {
    children
        .iter()
        .filter(|c| !c.snap.archived)
        .map(|c| {
            let err_suffix = if c.eff_status == TaskStatus::Failed {
                let meta = rt.latest_task_error_meta(&c.snap);
                format!(
                    "（{}：{}）",
                    meta.recovery_class.as_str(),
                    meta.err_summary.chars().take(120).collect::<String>()
                )
            } else {
                String::new()
            };
            format!(
                "{}（{}）— {:?}{err_suffix}",
                c.snap.title, c.snap.task_id, c.eff_status
            )
        })
        .collect()
}

#[cfg(test)]
mod runtime_deadlock_recovery_tests {
    use super::*;

    fn test_runtime(prefix: &str) -> Arc<KernelRuntime> {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(temp_root)
            .expect("create tempdir");
        let path = tmp.keep();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(path),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        KernelRuntime::new(cfg, true)
    }

    fn set_waiting_with_updated_at(
        rt: &KernelRuntime,
        task_id: &str,
        status: TaskStatus,
        updated_at: &str,
        requires_human: bool,
    ) {
        let mut st = rt.write_scheduler();
        let mut snap = st.tasks.get(task_id).expect("task exists").as_ref().clone();
        snap.status = status;
        snap.updated_at = updated_at.to_string();
        if requires_human {
            snap.waiting_question = Some("need human answer".into());
        }
        st.tasks.insert(task_id.to_string(), Arc::new(snap));
    }

    #[test]
    fn orphan_waiting_wakes_once_and_skips_human_or_child_waiting() {
        let rt = test_runtime("ha-orphan-wait-");
        let now = chrono::Utc::now();
        let old_ts = (now - chrono::Duration::seconds(600)).to_rfc3339();

        let orphan = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Orphan Waiter".into(),
                    directive: "Idle".into(),
                    project_id: Some("proj-ow".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-ow:explicit".into()),
                    agent_key: Some("proj-ow:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &orphan.snapshot.task_id, TaskStatus::Waiting, &old_ts, false);

        let human = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Human Waiter".into(),
                    directive: "Ask human".into(),
                    project_id: Some("proj-ow".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-ow:explicit".into()),
                    agent_key: Some("proj-ow:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &human.snapshot.task_id, TaskStatus::Waiting, &old_ts, true);

        let parent = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Parent With Child".into(),
                    directive: "Wait child".into(),
                    project_id: Some("proj-ow".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-ow:explicit".into()),
                    agent_key: Some("proj-ow:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &parent.snapshot.task_id, TaskStatus::Waiting, &old_ts, false);
        let _live_child = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Still Running Child".into(),
                    directive: "Work".into(),
                    project_id: Some("proj-ow".into()),
                    creator_id: Some("proj-ow:explicit".into()),
                    initial_owner: Some("proj-ow:implicit".into()),
                    agent_key: Some("proj-ow:implicit".into()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        let woken = rt.reconcile_manager_supervision_with_stalled_at(now, &[]);
        assert!(woken.contains(&orphan.snapshot.task_id), "orphan must be woken: {woken:?}");
        assert!(!woken.contains(&human.snapshot.task_id), "human wait must NOT be woken: {woken:?}");
        assert!(!woken.contains(&parent.snapshot.task_id), "parent with live child must NOT be woken as orphan: {woken:?}");

        // Second immediate tick respects cooldown (no storm).
        let woken_again = rt.reconcile_manager_supervision_with_stalled_at(now, &[]);
        assert!(!woken_again.contains(&orphan.snapshot.task_id), "cooldown must prevent duplicate wakeup: {woken_again:?}");
    }

    #[test]
    fn waiting_parent_wakes_for_stale_ready_for_review_and_internal_blocked_children() {
        let rt = test_runtime("ha-child-stale-");
        let now = chrono::Utc::now();
        let old_ts = (now - chrono::Duration::seconds(240)).to_rfc3339();

        let p_rfr = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "RFR Parent".into(),
                    directive: "Parent".into(),
                    project_id: Some("proj-cs".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-cs:explicit".into()),
                    agent_key: Some("proj-cs:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &p_rfr.snapshot.task_id, TaskStatus::Waiting, &old_ts, false);
        let c_rfr = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Stale RFR Child".into(),
                    directive: "Child".into(),
                    project_id: Some("proj-cs".into()),
                    creator_id: Some("proj-cs:explicit".into()),
                    initial_owner: Some("proj-cs:implicit".into()),
                    agent_key: Some("proj-cs:implicit".into()),
                    parent_task_id: Some(p_rfr.snapshot.task_id.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &c_rfr.snapshot.task_id, TaskStatus::ReadyForReview, &old_ts, false);

        let p_blk = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Blocked Parent".into(),
                    directive: "Parent".into(),
                    project_id: Some("proj-cs".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-cs:explicit".into()),
                    agent_key: Some("proj-cs:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &p_blk.snapshot.task_id, TaskStatus::Waiting, &old_ts, false);
        let c_blk = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Stale Blocked Child".into(),
                    directive: "Child".into(),
                    project_id: Some("proj-cs".into()),
                    creator_id: Some("proj-cs:explicit".into()),
                    initial_owner: Some("proj-cs:implicit".into()),
                    agent_key: Some("proj-cs:implicit".into()),
                    parent_task_id: Some(p_blk.snapshot.task_id.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        set_waiting_with_updated_at(&rt, &c_blk.snapshot.task_id, TaskStatus::Blocked, &old_ts, false);

        let woken = rt.reconcile_manager_supervision_with_stalled_at(now, &[]);
        assert!(woken.contains(&p_rfr.snapshot.task_id), "RFR parent must be woken: {woken:?}");
        assert!(woken.contains(&p_blk.snapshot.task_id), "Blocked parent must be woken: {woken:?}");
    }

    #[test]
    fn blocked_internal_approval_wakes_manager_while_human_approval_does_not() {
        let rt = test_runtime("ha-approval-wd-");
        let now = chrono::Utc::now();
        let old_ts = (now - chrono::Duration::seconds(300)).to_rfc3339();

        let mk_pair = |title: &str, requires_human: bool, approval_id: &str| {
            let parent = rt
                .create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: format!("{title} Parent"),
                        directive: "Parent".into(),
                        project_id: Some("proj-aw".into()),
                        creator_id: Some("user".into()),
                        initial_owner: Some("proj-aw:explicit".into()),
                        agent_key: Some("proj-aw:explicit".into()),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .unwrap();
            set_waiting_with_updated_at(&rt, &parent.snapshot.task_id, TaskStatus::Waiting, &old_ts, false);
            let child = rt
                .create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: format!("{title} Child"),
                        directive: "Child".into(),
                        project_id: Some("proj-aw".into()),
                        creator_id: Some("proj-aw:explicit".into()),
                        initial_owner: Some("proj-aw:implicit".into()),
                        agent_key: Some("proj-aw:implicit".into()),
                        parent_task_id: Some(parent.snapshot.task_id.clone()),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .unwrap();
            let mut st = rt.write_scheduler();
            let mut snap = st.tasks.get(&child.snapshot.task_id).unwrap().as_ref().clone();
            snap.status = TaskStatus::Blocked;
            snap.updated_at = old_ts.clone();
            snap.pending_approval = Some(ha_types::PendingApproval {
                approval_id: approval_id.into(),
                kind: ha_types::ApprovalKind::Feedback,
                reason: "approval check".into(),
                requested_by: "proj-aw:implicit".into(),
                origin_initiator: "proj-aw:explicit".into(),
                current_approver: if requires_human { "human".into() } else { "proj-aw:explicit".into() },
                escalation_chain: vec!["proj-aw:explicit".into()],
                requires_human,
                blocked_capability: None,
                created_at: old_ts.clone(),
            });
            st.tasks.insert(child.snapshot.task_id.clone(), Arc::new(snap));
            parent.snapshot.task_id
        };

        let p_internal = mk_pair("Internal", false, "apr-int-wd");
        let p_human = mk_pair("Human", true, "apr-hum-wd");

        let woken = rt.reconcile_manager_supervision_with_stalled_at(now, &[]);
        assert!(
            woken.contains(&p_internal),
            "parent with internal blocked pending_approval (requires_human=false) MUST be woken: {woken:?}"
        );
        assert!(
            !woken.contains(&p_human),
            "parent with human pending_approval (requires_human=true) must NOT be woken: {woken:?}"
        );

        let parent_inputs = rt.store.replay(&rt.store.journal_path(&p_internal));
        let last_input = parent_inputs
            .iter()
            .rev()
            .find(|e| e.kind == "task.input")
            .and_then(|e| e.data.get("text").or_else(|| e.data.get("directive")).and_then(Value::as_str))
            .unwrap_or("");
        assert!(
            last_input.contains("escalate.op(action=\"approve\""),
            "watchdog prompt must instruct escalate.op(action=\"approve\") resolution: {last_input}"
        );
    }
}
