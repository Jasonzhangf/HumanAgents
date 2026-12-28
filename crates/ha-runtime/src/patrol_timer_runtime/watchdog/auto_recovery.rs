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
    auto_recovery_cooldown_secs, classify_error_recovery_class,
    evaluate_auto_recovery_admission, evaluate_task_transition, format_child_auto_recovery_prompt,
    format_root_auto_recovery_prompt, lookup_dispatch_purpose_policy, AutoRecoveryAdmissionFacts,
    AutoRecoveryDecision, TaskOp, TaskOpContext, MAX_AUTO_RECOVERY_WAVES,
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
    snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || snap.waiting_question.is_some()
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
            match entry.kind.as_str() {
                "model.text" | "model.reasoning" | "tool.call" => {
                    waves = 0;
                    last_wave_ts = None;
                }
                "task.error" | "task.failed" => {
                    latest_err_seq = entry.seq;
                }
                "task.input" => {
                    if entry.data.get("source").and_then(Value::as_str) == Some("auto_recovery") {
                        waves = waves.saturating_add(1);
                        last_wave_ts = parse_rfc3339_epoch_secs(&entry.ts);
                    }
                }
                _ => {}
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
            .unwrap_or_else(|| classify_error_recovery_class(code, message, retryable));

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

        let now_ms = now.timestamp_millis().max(0) as u64;
        let now_epoch = now.timestamp();
        let mut recovered = Vec::new();

        for rec in &snapshots {
            if rec.snap.parent_task_id.is_some() {
                continue;
            }
            let tid = &rec.snap.task_id;
            let direct_children = children_by_parent
                .get(tid)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            // Case 1A: recoverable-failed root task.
            if rec.eff_status == TaskStatus::Failed {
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
                });
                if decision != AutoRecoveryDecision::AdmitRootRecovery {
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

            // Case 1B: healthy `Waiting` (non-human-wait) root task with recoverable-failed children.
            if rec.eff_status == TaskStatus::Waiting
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
