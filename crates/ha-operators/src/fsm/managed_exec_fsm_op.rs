//! Pure Table-Driven FSM, Wait-Mode & Delivery Adjudicator for `ManagedExecJob`.
//!
//! Zero filesystem or process IO: governs unified two-phase sync-grace / async-detach wait routing
//! (`EXEC_WAIT_MODE_TABLE`), anti-spin `exec.status` poll gating (`EXEC_STATUS_POLL_TABLE`),
//! state transitions (`MANAGED_EXEC_TRANSITION_TABLE`), 30-second batch-coalescing & interrupt
//! task-wake routing (`MANAGED_EXEC_DELIVERY_TABLE`), and deterministic `deliveryEventId` formatting.

use ha_types::{ManagedExecJobRecord, ManagedExecKind, ManagedExecStatus, ManagedExecWakePolicy};
use pipeline_runtime::operators::parse_gate;

pub const DEFAULT_EXEC_SYNC_GRACE_MS: u64 = 5_000;
pub const DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS: u64 = 30_000;
pub const DEFAULT_MANAGED_EXEC_TIMEOUT_SECS: u64 = 600;
pub const MAX_MANAGED_EXEC_TIMEOUT_SECS: u64 = 3_600;
pub const MIN_MANAGED_EXEC_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecWaitModeFacts {
    pub explicit_managed: bool,
    pub zero_sync_grace: bool,
    pub total_timeout_within_grace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecWaitMode {
    /// `managed == true` or `sync_grace_ms == 0`: immediately register `ManagedExecJob` and yield.
    ImmediateAsyncDetach,
    /// `total_timeout_ms <= sync_grace_ms`: wait synchronously up to `total_timeout_ms` without auto-detach.
    BoundedSyncOnly,
    /// Single-track default: wait up to `sync_grace_ms` (default 5s); if finished return sync result
    /// with zero persisted job overhead, otherwise losslessly promote the live child to `ManagedExecJob`
    /// without killing it and yield immediately for interrupt-driven wakeup.
    SyncGraceThenAutoDetach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExecWaitModeRule {
    explicit_managed: Option<bool>,
    zero_sync_grace: Option<bool>,
    total_timeout_within_grace: Option<bool>,
    mode: ExecWaitMode,
}

// @table:decisions object=ManagedExecJob module=managed-exec-wait-mode
const EXEC_WAIT_MODE_TABLE: &[ExecWaitModeRule] = &[
    ExecWaitModeRule {
        explicit_managed: Some(true),
        zero_sync_grace: None,
        total_timeout_within_grace: None,
        mode: ExecWaitMode::ImmediateAsyncDetach,
    },
    ExecWaitModeRule {
        explicit_managed: Some(false),
        zero_sync_grace: Some(true),
        total_timeout_within_grace: None,
        mode: ExecWaitMode::ImmediateAsyncDetach,
    },
    ExecWaitModeRule {
        explicit_managed: Some(false),
        zero_sync_grace: Some(false),
        total_timeout_within_grace: Some(true),
        mode: ExecWaitMode::BoundedSyncOnly,
    },
    ExecWaitModeRule {
        explicit_managed: Some(false),
        zero_sync_grace: Some(false),
        total_timeout_within_grace: Some(false),
        mode: ExecWaitMode::SyncGraceThenAutoDetach,
    },
];

/// Evaluates unified shell / remote-shell wait routing via `EXEC_WAIT_MODE_TABLE`.
pub fn evaluate_exec_wait_mode(facts: ExecWaitModeFacts) -> Result<ExecWaitMode, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(EXEC_WAIT_MODE_TABLE, |r| {
        m(r.explicit_managed, facts.explicit_managed)
            && m(r.zero_sync_grace, facts.zero_sync_grace)
            && m(
                r.total_timeout_within_grace,
                facts.total_timeout_within_grace,
            )
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.mode)
    .ok_or_else(|| format!("EXEC_WAIT_MODE_TABLE missing rule for {facts:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecStatusPollFacts {
    pub has_running_target: bool,
    pub repeated_same_turn_running_sig: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecStatusPollAction {
    AllowSnapshot,
    RejectIdleSpinPoll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExecStatusPollRule {
    has_running_target: Option<bool>,
    repeated_same_turn_running_sig: Option<bool>,
    action: ExecStatusPollAction,
}

// @table:decisions object=ManagedExecJob module=managed-exec-poll-guard
const EXEC_STATUS_POLL_TABLE: &[ExecStatusPollRule] = &[
    ExecStatusPollRule {
        has_running_target: Some(false),
        repeated_same_turn_running_sig: None,
        action: ExecStatusPollAction::AllowSnapshot,
    },
    ExecStatusPollRule {
        has_running_target: Some(true),
        repeated_same_turn_running_sig: Some(false),
        action: ExecStatusPollAction::AllowSnapshot,
    },
    ExecStatusPollRule {
        has_running_target: Some(true),
        repeated_same_turn_running_sig: Some(true),
        action: ExecStatusPollAction::RejectIdleSpinPoll,
    },
];

/// Evaluates whether an `exec.status` call is a legitimate inspection or an idle-spin poll loop.
pub fn evaluate_exec_status_poll(
    facts: ExecStatusPollFacts,
) -> Result<ExecStatusPollAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(EXEC_STATUS_POLL_TABLE, |r| {
        m(r.has_running_target, facts.has_running_target)
            && m(
                r.repeated_same_turn_running_sig,
                facts.repeated_same_turn_running_sig,
            )
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.action)
    .ok_or_else(|| format!("EXEC_STATUS_POLL_TABLE missing rule for {facts:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ManagedExecTransitionRule {
    from: ManagedExecStatus,
    to: ManagedExecStatus,
}

// @table:decisions object=ManagedExecJob module=managed-exec-lifecycle
const MANAGED_EXEC_TRANSITION_TABLE: &[ManagedExecTransitionRule] = &[
    ManagedExecTransitionRule {
        from: ManagedExecStatus::Running,
        to: ManagedExecStatus::Succeeded,
    },
    ManagedExecTransitionRule {
        from: ManagedExecStatus::Running,
        to: ManagedExecStatus::Failed,
    },
    ManagedExecTransitionRule {
        from: ManagedExecStatus::Running,
        to: ManagedExecStatus::TimedOut,
    },
    ManagedExecTransitionRule {
        from: ManagedExecStatus::Running,
        to: ManagedExecStatus::Cancelled,
    },
    ManagedExecTransitionRule {
        from: ManagedExecStatus::Running,
        to: ManagedExecStatus::InterruptedByRestart,
    },
];

/// Validates `from -> to` via `MANAGED_EXEC_TRANSITION_TABLE`. Terminal states never re-transition.
pub fn evaluate_managed_exec_transition(
    from: ManagedExecStatus,
    to: ManagedExecStatus,
) -> Result<ManagedExecStatus, String> {
    appsdk_table_engine::find_rule(MANAGED_EXEC_TRANSITION_TABLE, |r| {
        r.from == from && r.to == to
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.to)
    .ok_or_else(|| {
        format!("illegal ManagedExecJob transition {from:?} -> {to:?}: terminal jobs are immutable")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedExecDeliveryFacts {
    pub task_terminal_or_archived: bool,
    pub task_active_running: bool,
    pub task_paused: bool,
    pub has_other_running_jobs: bool,
    pub wait_all_policy: bool,
    pub coalesce_window_elapsed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedExecDeliveryAction {
    /// Task is closed, archived, or missing: mark jobs delivered without waking or appending input.
    DropTaskTerminal,
    /// `wakePolicy == "all"` and sibling managed jobs are still running: wait until all finish.
    BufferWaitAll,
    /// Sibling managed jobs are still running within the 30s coalesce window: arm/keep window timer.
    BufferCoalesceWindow,
    /// Task currently owns `st.active`: append batched `task.input` for the next model turn step.
    DeliverMidturnInput,
    /// Task/agent is paused: persist `task.input` durably without queueing inference.
    DeliverAndHoldPaused,
    /// Task is waiting/idle/queued: persist `task.input` and immediately enqueue/wake the task.
    DeliverAndWakeNow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ManagedExecDeliveryRule {
    task_terminal_or_archived: Option<bool>,
    task_active_running: Option<bool>,
    task_paused: Option<bool>,
    has_other_running_jobs: Option<bool>,
    wait_all_policy: Option<bool>,
    coalesce_window_elapsed: Option<bool>,
    action: ManagedExecDeliveryAction,
}

// @table:decisions object=ManagedExecJob module=managed-exec-delivery
const MANAGED_EXEC_DELIVERY_TABLE: &[ManagedExecDeliveryRule] = &[
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(true),
        task_active_running: None,
        task_paused: None,
        has_other_running_jobs: None,
        wait_all_policy: None,
        coalesce_window_elapsed: None,
        action: ManagedExecDeliveryAction::DropTaskTerminal,
    },
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: None,
        task_paused: None,
        has_other_running_jobs: Some(true),
        wait_all_policy: Some(true),
        coalesce_window_elapsed: None,
        action: ManagedExecDeliveryAction::BufferWaitAll,
    },
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: None,
        task_paused: None,
        has_other_running_jobs: Some(true),
        wait_all_policy: Some(false),
        coalesce_window_elapsed: Some(false),
        action: ManagedExecDeliveryAction::BufferCoalesceWindow,
    },
    // Flush immediately when no sibling managed jobs remain running.
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: Some(true),
        task_paused: None,
        has_other_running_jobs: Some(false),
        wait_all_policy: None,
        coalesce_window_elapsed: None,
        action: ManagedExecDeliveryAction::DeliverMidturnInput,
    },
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: Some(false),
        task_paused: Some(true),
        has_other_running_jobs: Some(false),
        wait_all_policy: None,
        coalesce_window_elapsed: None,
        action: ManagedExecDeliveryAction::DeliverAndHoldPaused,
    },
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: Some(false),
        task_paused: Some(false),
        has_other_running_jobs: Some(false),
        wait_all_policy: None,
        coalesce_window_elapsed: None,
        action: ManagedExecDeliveryAction::DeliverAndWakeNow,
    },
    // Flush partial batch when the 30-second coalesce window expires under wakePolicy="each".
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: Some(true),
        task_paused: None,
        has_other_running_jobs: Some(true),
        wait_all_policy: Some(false),
        coalesce_window_elapsed: Some(true),
        action: ManagedExecDeliveryAction::DeliverMidturnInput,
    },
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: Some(false),
        task_paused: Some(true),
        has_other_running_jobs: Some(true),
        wait_all_policy: Some(false),
        coalesce_window_elapsed: Some(true),
        action: ManagedExecDeliveryAction::DeliverAndHoldPaused,
    },
    ManagedExecDeliveryRule {
        task_terminal_or_archived: Some(false),
        task_active_running: Some(false),
        task_paused: Some(false),
        has_other_running_jobs: Some(true),
        wait_all_policy: Some(false),
        coalesce_window_elapsed: Some(true),
        action: ManagedExecDeliveryAction::DeliverAndWakeNow,
    },
];

/// Evaluates the exact delivery action via `MANAGED_EXEC_DELIVERY_TABLE` (`appsdk_table_engine`).
pub fn evaluate_managed_exec_delivery(
    facts: ManagedExecDeliveryFacts,
) -> Result<ManagedExecDeliveryAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(MANAGED_EXEC_DELIVERY_TABLE, |r| {
        m(r.task_terminal_or_archived, facts.task_terminal_or_archived)
            && m(r.task_active_running, facts.task_active_running)
            && m(r.task_paused, facts.task_paused)
            && m(r.has_other_running_jobs, facts.has_other_running_jobs)
            && m(r.wait_all_policy, facts.wait_all_policy)
            && m(r.coalesce_window_elapsed, facts.coalesce_window_elapsed)
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.action)
    .ok_or_else(|| format!("MANAGED_EXEC_DELIVERY_TABLE missing rule for {facts:?}"))
}

pub fn resolve_exec_total_timeout_ms(
    explicit_ms: Option<u64>,
    explicit_secs: Option<u64>,
    default_ms: u64,
) -> u64 {
    let raw_ms = explicit_ms
        .or_else(|| explicit_secs.map(|s| s.saturating_mul(1_000)))
        .unwrap_or(default_ms);
    raw_ms.clamp(100, MAX_MANAGED_EXEC_TIMEOUT_SECS.saturating_mul(1_000))
}

pub fn resolve_managed_exec_timeout_secs(
    explicit_ms: Option<u64>,
    explicit_secs: Option<u64>,
) -> u64 {
    let raw = explicit_ms
        .map(|ms| ms.div_ceil(1000))
        .or(explicit_secs)
        .unwrap_or(DEFAULT_MANAGED_EXEC_TIMEOUT_SECS);
    raw.clamp(MIN_MANAGED_EXEC_TIMEOUT_SECS, MAX_MANAGED_EXEC_TIMEOUT_SECS)
}

pub fn parse_managed_exec_wake_policy(
    raw: Option<&str>,
) -> Result<ManagedExecWakePolicy, String> {
    match parse_gate::first_non_empty(&[raw.as_deref()]) {
        None => Ok(ManagedExecWakePolicy::Each),
        Some(v) if v.eq_ignore_ascii_case("each") => Ok(ManagedExecWakePolicy::Each),
        Some(v) if v.eq_ignore_ascii_case("all") => Ok(ManagedExecWakePolicy::All),
        Some(other) => Err(format!(
            "invalid wakePolicy `{other}`: expected `each` or `all`"
        )),
    }
}

pub const fn managed_exec_status_zh(status: ManagedExecStatus) -> &'static str {
    match status {
        ManagedExecStatus::Running => "运行中",
        ManagedExecStatus::Succeeded => "成功",
        ManagedExecStatus::Failed => "失败",
        ManagedExecStatus::TimedOut => "超时",
        ManagedExecStatus::Cancelled => "已取消",
        ManagedExecStatus::InterruptedByRestart => "因服务重启中断",
    }
}

fn clip_preview_chars(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let tail_keep = max_chars.saturating_sub(24);
    let skipped = count.saturating_sub(tail_keep);
    let tail: String = trimmed.chars().skip(skipped).collect();
    format!("...（前省略 {skipped} 字符）\n{tail}")
}

/// Formats a deterministic batched completion notice and idempotent `deliveryEventId`.
pub fn format_managed_exec_batch_notice(
    jobs: &[ManagedExecJobRecord],
    remaining_running: usize,
) -> (String, String) {
    let mut ids: Vec<&str> = jobs.iter().map(|j| j.job_id.as_str()).collect();
    ids.sort_unstable();
    let event_id = format!("exec-batch:{}", ids.join(","));

    let header = if jobs.len() == 1 {
        format!("[托管命令完成回投 {}]", jobs[0].job_id)
    } else {
        format!("[托管命令批量完成回投（共 {} 项）]", jobs.len())
    };
    let mut lines = vec![header];
    for job in jobs {
        let kind_label = match job.kind {
            ManagedExecKind::LocalShell => "local_shell".to_string(),
            ManagedExecKind::RemoteExec => format!(
                "remote_exec({})",
                job.device.as_deref().unwrap_or("unknown")
            ),
        };
        let duration = job
            .duration_ms
            .map(|ms| format!("{:.2}s", ms as f64 / 1000.0))
            .unwrap_or_else(|| "-".to_string());
        let exit = job
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string());
        let cmd_short: String = job.command.chars().take(160).collect();
        let mut section = format!(
            "- {} [{}] 状态={} | exitCode={} | 耗时={} | 命令=`{}` | 日志={}",
            job.job_id,
            kind_label,
            managed_exec_status_zh(job.status),
            exit,
            duration,
            cmd_short,
            job.log_path,
        );
        if job.file_changes_recorded > 0 {
            section.push_str(&format!(
                " | 已登记工作区文件变更 {} 项",
                job.file_changes_recorded
            ));
        }
        if let Some(err) = job.error.as_deref().filter(|s| !s.trim().is_empty()) {
            section.push_str(&format!("\n  错误：{}", clip_preview_chars(err, 800)));
        }
        if let Some(preview) = job
            .output_preview
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            section.push_str(&format!(
                "\n  输出摘要：\n{}",
                clip_preview_chars(preview, 1800)
            ));
        }
        lines.push(section);
    }
    if remaining_running > 0 {
        lines.push(format!(
            "说明：当前任务仍有 {remaining_running} 个后台托管命令正在运行（无需循环轮询，全部完成或窗口合并后会自动中断唤醒）；无需重复执行以上已完成命令。"
        ));
    } else {
        lines.push("说明：当前批次后台托管命令已全部完成，请结合结果继续推进或收口。".to_string());
    }
    (event_id, lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_wait_mode_and_poll_guard_tables_are_exhaustive_and_unique() {
        for explicit_managed in [false, true] {
            for zero_sync_grace in [false, true] {
                for total_timeout_within_grace in [false, true] {
                    let facts = ExecWaitModeFacts {
                        explicit_managed,
                        zero_sync_grace,
                        total_timeout_within_grace,
                    };
                    let mode = evaluate_exec_wait_mode(facts)
                        .unwrap_or_else(|e| panic!("{facts:?} failed: {e}"));
                    if explicit_managed || zero_sync_grace {
                        assert_eq!(mode, ExecWaitMode::ImmediateAsyncDetach);
                    } else if total_timeout_within_grace {
                        assert_eq!(mode, ExecWaitMode::BoundedSyncOnly);
                    } else {
                        assert_eq!(mode, ExecWaitMode::SyncGraceThenAutoDetach);
                    }
                }
            }
        }

        for has_running_target in [false, true] {
            for repeated_same_turn_running_sig in [false, true] {
                let facts = ExecStatusPollFacts {
                    has_running_target,
                    repeated_same_turn_running_sig,
                };
                let act = evaluate_exec_status_poll(facts)
                    .unwrap_or_else(|e| panic!("{facts:?} failed: {e}"));
                if has_running_target && repeated_same_turn_running_sig {
                    assert_eq!(act, ExecStatusPollAction::RejectIdleSpinPoll);
                } else {
                    assert_eq!(act, ExecStatusPollAction::AllowSnapshot);
                }
            }
        }
    }

    #[test]
    fn managed_exec_delivery_table_covers_all_64_boolean_combinations_uniquely() {
        let mut hits = 0usize;
        for mask in 0u8..64 {
            let facts = ManagedExecDeliveryFacts {
                task_terminal_or_archived: (mask & 1) != 0,
                task_active_running: (mask & 2) != 0,
                task_paused: (mask & 4) != 0,
                has_other_running_jobs: (mask & 8) != 0,
                wait_all_policy: (mask & 16) != 0,
                coalesce_window_elapsed: (mask & 32) != 0,
            };
            let action = evaluate_managed_exec_delivery(facts)
                .unwrap_or_else(|e| panic!("mask {mask} ({facts:?}) failed: {e}"));
            hits += 1;
            if facts.task_terminal_or_archived {
                assert_eq!(action, ManagedExecDeliveryAction::DropTaskTerminal);
            } else if facts.has_other_running_jobs && facts.wait_all_policy {
                assert_eq!(action, ManagedExecDeliveryAction::BufferWaitAll);
            } else if facts.has_other_running_jobs
                && !facts.wait_all_policy
                && !facts.coalesce_window_elapsed
            {
                assert_eq!(action, ManagedExecDeliveryAction::BufferCoalesceWindow);
            } else if facts.task_active_running {
                assert_eq!(action, ManagedExecDeliveryAction::DeliverMidturnInput);
            } else if facts.task_paused {
                assert_eq!(action, ManagedExecDeliveryAction::DeliverAndHoldPaused);
            } else {
                assert_eq!(action, ManagedExecDeliveryAction::DeliverAndWakeNow);
            }
        }
        assert_eq!(hits, 64);
    }

    #[test]
    fn managed_exec_transition_table_rejects_terminal_retransition() {
        assert_eq!(
            evaluate_managed_exec_transition(
                ManagedExecStatus::Running,
                ManagedExecStatus::Succeeded
            ),
            Ok(ManagedExecStatus::Succeeded)
        );
        assert_eq!(
            evaluate_managed_exec_transition(
                ManagedExecStatus::Running,
                ManagedExecStatus::InterruptedByRestart
            ),
            Ok(ManagedExecStatus::InterruptedByRestart)
        );
        assert!(evaluate_managed_exec_transition(
            ManagedExecStatus::Cancelled,
            ManagedExecStatus::Succeeded
        )
        .is_err());
        assert!(evaluate_managed_exec_transition(
            ManagedExecStatus::Succeeded,
            ManagedExecStatus::Failed
        )
        .is_err());
    }

    #[test]
    fn batch_notice_builds_deterministic_event_id() {
        let mk = |id: &str| ManagedExecJobRecord {
            job_id: id.into(),
            task_id: "t1".into(),
            holder_agent: "p1:implicit".into(),
            kind: ManagedExecKind::LocalShell,
            command: "cargo test".into(),
            device: None,
            cwd: "/repo".into(),
            purpose: None,
            timeout_secs: 600,
            wake_policy: ManagedExecWakePolicy::Each,
            status: ManagedExecStatus::Succeeded,
            started_at: "2026-12-17T00:00:00Z".into(),
            finished_at: Some("2026-12-17T00:01:00Z".into()),
            duration_ms: Some(60_000),
            exit_code: Some(0),
            log_path: "/tmp/log".into(),
            output_preview: Some("ok".into()),
            error: None,
            delivered: false,
            delivery_event_id: None,
            file_changes_recorded: 0,
        };
        let (id_a, body) = format_managed_exec_batch_notice(&[mk("job-b"), mk("job-a")], 1);
        assert_eq!(id_a, "exec-batch:job-a,job-b");
        assert!(body.contains("共 2 项"));
        assert!(body.contains("仍有 1 个后台托管命令正在运行"));
    }
}
