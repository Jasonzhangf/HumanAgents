//! Pure Table-Driven FSM, Wait-Mode & Delivery Adjudicator for `ManagedExecJob`.
//!
//! Zero filesystem or process IO: governs unified two-phase sync-grace / async-detach wait routing
//! (`EXEC_WAIT_MODE_TABLE`), anti-spin `exec.status` poll gating (`EXEC_STATUS_POLL_TABLE`),
//! state transitions (`MANAGED_EXEC_TRANSITION_TABLE`), 30-second batch-coalescing & interrupt
//! task-wake routing (`MANAGED_EXEC_DELIVERY_TABLE`), and deterministic `deliveryEventId` formatting.

use ha_types::{ManagedExecJobRecord, ManagedExecStatus, ManagedExecWakePolicy};
use pipeline_runtime::operators::fsm::TransitionRow;
use pipeline_runtime::operators::parse_gate;

pub const DEFAULT_EXEC_SYNC_GRACE_MS: u64 = 12_000;
pub const EXPLICIT_MANAGED_FAST_FAIL_GRACE_MS: u64 = 500;
pub const DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS: u64 = 30_000;
pub const DEFAULT_MANAGED_EXEC_TIMEOUT_SECS: u64 = 600;
pub const MAX_MANAGED_EXEC_TIMEOUT_SECS: u64 = 3_600;
pub const MIN_MANAGED_EXEC_TIMEOUT_SECS: u64 = 15;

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
    /// Single-track default: wait up to `sync_grace_ms` (default 12s); if finished return sync result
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
        has_running_target: None,
        repeated_same_turn_running_sig: None,
        action: ExecStatusPollAction::AllowSnapshot,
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

// @table:transitions id=managed-exec.fsm initial=Running terminal=Succeeded,Failed,TimedOut,Cancelled,InterruptedByRestart
const MANAGED_EXEC_TRANSITION_TABLE: &[TransitionRow<ManagedExecStatus, ManagedExecStatus, ()>] = &[
    TransitionRow { from: ManagedExecStatus::Running, on: ManagedExecStatus::Succeeded, to: ManagedExecStatus::Succeeded, action: () },
    TransitionRow { from: ManagedExecStatus::Running, on: ManagedExecStatus::Failed, to: ManagedExecStatus::Failed, action: () },
    TransitionRow { from: ManagedExecStatus::Running, on: ManagedExecStatus::TimedOut, to: ManagedExecStatus::TimedOut, action: () },
    TransitionRow { from: ManagedExecStatus::Running, on: ManagedExecStatus::Cancelled, to: ManagedExecStatus::Cancelled, action: () },
    TransitionRow { from: ManagedExecStatus::Running, on: ManagedExecStatus::InterruptedByRestart, to: ManagedExecStatus::InterruptedByRestart, action: () },
];

/// Validates `from -> to` via `MANAGED_EXEC_TRANSITION_TABLE`. Terminal states never re-transition.
pub fn evaluate_managed_exec_transition(
    from: ManagedExecStatus,
    to: ManagedExecStatus,
) -> Result<ManagedExecStatus, String> {
    appsdk_table_engine::find_rule(MANAGED_EXEC_TRANSITION_TABLE, |r| {
        r.from == from && r.on == to
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.to)
    .ok_or_else(|| {
        format!("illegal ManagedExecJob transition {from:?} -> {to:?}: terminal jobs are immutable")
    })
}

/// Declarative per-status policy controlling whether a status is running, whether it enters
/// already-delivered, and whether it requires a delivery wakeup back to the owning task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedExecStatusPolicy {
    pub is_running: bool,
    pub initial_delivered_on_enter: bool,
    pub requires_delivery_wakeup: bool,
}

// @table:decisions object=ManagedExecJob module=managed-exec-status-policy
pub const MANAGED_EXEC_STATUS_POLICY_TABLE: &[(ManagedExecStatus, ManagedExecStatusPolicy)] = &[
    (ManagedExecStatus::Running, ManagedExecStatusPolicy {
            is_running: true,
            initial_delivered_on_enter: false,
            requires_delivery_wakeup: false,
        }),
    (ManagedExecStatus::Succeeded, ManagedExecStatusPolicy {
            is_running: false,
            initial_delivered_on_enter: false,
            requires_delivery_wakeup: true,
        }),
    (ManagedExecStatus::Failed, ManagedExecStatusPolicy {
            is_running: false,
            initial_delivered_on_enter: false,
            requires_delivery_wakeup: true,
        }),
    (ManagedExecStatus::TimedOut, ManagedExecStatusPolicy {
            is_running: false,
            initial_delivered_on_enter: false,
            requires_delivery_wakeup: true,
        }),
    (ManagedExecStatus::Cancelled, ManagedExecStatusPolicy {
            is_running: false,
            initial_delivered_on_enter: true,
            requires_delivery_wakeup: false,
        }),
    (ManagedExecStatus::InterruptedByRestart, ManagedExecStatusPolicy {
            is_running: false,
            initial_delivered_on_enter: false,
            requires_delivery_wakeup: true,
        }),
];

/// Evaluates lifecycle policy flags for a `ManagedExecStatus` via `MANAGED_EXEC_STATUS_POLICY_TABLE`.
pub fn evaluate_managed_exec_status_policy(
    status: ManagedExecStatus,
) -> Result<ManagedExecStatusPolicy, String> {
    appsdk_table_engine::find_rule(MANAGED_EXEC_STATUS_POLICY_TABLE, |r| r.0 == status)
        .map_err(|e| e.to_string())?
        .map(|r| r.1)
        .ok_or_else(|| format!("MANAGED_EXEC_STATUS_POLICY_TABLE missing rule for {status:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedExecPendingRule {
    pub is_running: Option<bool>,
    pub requires_delivery_wakeup: Option<bool>,
    pub delivered: Option<bool>,
    pub is_pending: bool,
}

// @table:decisions object=ManagedExecJob module=managed-exec-pending
pub const MANAGED_EXEC_PENDING_TABLE: &[ManagedExecPendingRule] = &[
    ManagedExecPendingRule {
        is_running: Some(true),
        requires_delivery_wakeup: None,
        delivered: None,
        is_pending: true,
    },
    ManagedExecPendingRule {
        is_running: Some(false),
        requires_delivery_wakeup: Some(false),
        delivered: None,
        is_pending: false,
    },
    ManagedExecPendingRule {
        is_running: Some(false),
        requires_delivery_wakeup: Some(true),
        delivered: Some(false),
        is_pending: true,
    },
    ManagedExecPendingRule {
        is_running: Some(false),
        requires_delivery_wakeup: Some(true),
        delivered: Some(true),
        is_pending: false,
    },
];

/// Single-source-of-truth pending check for `ManagedExecJob` via `MANAGED_EXEC_PENDING_TABLE`.
pub fn evaluate_managed_exec_is_pending(
    status: ManagedExecStatus,
    delivered: bool,
) -> Result<bool, String> {
    let policy = evaluate_managed_exec_status_policy(status)?;
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(MANAGED_EXEC_PENDING_TABLE, |r| {
        m(r.is_running, policy.is_running)
            && m(r.requires_delivery_wakeup, policy.requires_delivery_wakeup)
            && m(r.delivered, delivered)
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.is_pending)
    .ok_or_else(|| {
        format!("MANAGED_EXEC_PENDING_TABLE missing rule for status={status:?} delivered={delivered}")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecTimeoutSource {
    Default,
    ExplicitMs,
    ExplicitSecs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecTimeoutSourceFacts {
    pub has_explicit_ms: bool,
    pub has_explicit_secs: bool,
    pub secs_ms_ge_explicit_ms: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExecTimeoutSourceRule {
    has_explicit_ms: Option<bool>,
    has_explicit_secs: Option<bool>,
    secs_ms_ge_explicit_ms: Option<bool>,
    source: ExecTimeoutSource,
}

// @table:decisions object=ManagedExecTimeout module=managed-exec-timeout
const EXEC_TIMEOUT_SOURCE_TABLE: &[ExecTimeoutSourceRule] = &[
    ExecTimeoutSourceRule {
        has_explicit_ms: Some(false),
        has_explicit_secs: Some(false),
        secs_ms_ge_explicit_ms: None,
        source: ExecTimeoutSource::Default,
    },
    ExecTimeoutSourceRule {
        has_explicit_ms: Some(true),
        has_explicit_secs: Some(false),
        secs_ms_ge_explicit_ms: None,
        source: ExecTimeoutSource::ExplicitMs,
    },
    ExecTimeoutSourceRule {
        has_explicit_ms: Some(false),
        has_explicit_secs: Some(true),
        secs_ms_ge_explicit_ms: None,
        source: ExecTimeoutSource::ExplicitSecs,
    },
    ExecTimeoutSourceRule {
        has_explicit_ms: Some(true),
        has_explicit_secs: Some(true),
        secs_ms_ge_explicit_ms: Some(true),
        source: ExecTimeoutSource::ExplicitSecs,
    },
    ExecTimeoutSourceRule {
        has_explicit_ms: Some(true),
        has_explicit_secs: Some(true),
        secs_ms_ge_explicit_ms: Some(false),
        source: ExecTimeoutSource::ExplicitMs,
    },
];

pub fn evaluate_exec_timeout_source(
    facts: ExecTimeoutSourceFacts,
) -> Result<ExecTimeoutSource, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(EXEC_TIMEOUT_SOURCE_TABLE, |r| {
        m(r.has_explicit_ms, facts.has_explicit_ms)
            && m(r.has_explicit_secs, facts.has_explicit_secs)
            && m(r.secs_ms_ge_explicit_ms, facts.secs_ms_ge_explicit_ms)
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.source)
    .ok_or_else(|| format!("EXEC_TIMEOUT_SOURCE_TABLE missing rule for {facts:?}"))
}

pub fn resolve_exec_total_timeout_ms(
    explicit_ms: Option<u64>,
    explicit_secs: Option<u64>,
    default_ms: u64,
) -> u64 {
    let max_ms = MAX_MANAGED_EXEC_TIMEOUT_SECS.saturating_mul(1_000);
    let ms_clamped = explicit_ms
        .filter(|&m| m > 0)
        .map(|m| m.clamp(1_000, max_ms));
    let secs_ms = explicit_secs.filter(|&s| s > 0).map(|s| {
        s.clamp(MIN_MANAGED_EXEC_TIMEOUT_SECS, MAX_MANAGED_EXEC_TIMEOUT_SECS)
            .saturating_mul(1_000)
    });
    let secs_ms_ge_explicit_ms = match (secs_ms, ms_clamped) {
        (Some(sm), Some(em)) => sm >= em,
        _ => false,
    };
    let source = evaluate_exec_timeout_source(ExecTimeoutSourceFacts {
        has_explicit_ms: ms_clamped.is_some(),
        has_explicit_secs: secs_ms.is_some(),
        secs_ms_ge_explicit_ms,
    })
    .unwrap_or(ExecTimeoutSource::Default);
    match source {
        ExecTimeoutSource::ExplicitSecs => secs_ms.unwrap_or(default_ms),
        ExecTimeoutSource::ExplicitMs => ms_clamped.unwrap_or(default_ms),
        ExecTimeoutSource::Default => default_ms,
    }
    .clamp(1_000, max_ms)
}

pub fn resolve_managed_exec_timeout_secs(
    explicit_ms: Option<u64>,
    explicit_secs: Option<u64>,
) -> u64 {
    let total_ms = resolve_exec_total_timeout_ms(
        explicit_ms,
        explicit_secs,
        DEFAULT_MANAGED_EXEC_TIMEOUT_SECS.saturating_mul(1_000),
    );
    total_ms
        .div_ceil(1_000)
        .clamp(1, MAX_MANAGED_EXEC_TIMEOUT_SECS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecTimeoutUpdateFacts {
    pub is_running: bool,
    pub in_range: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecTimeoutUpdateAction {
    Allow,
    RejectNotRunning,
    RejectOutOfRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExecTimeoutUpdateRule {
    is_running: Option<bool>,
    in_range: Option<bool>,
    action: ExecTimeoutUpdateAction,
}

// @table:decisions object=ManagedExecTimeoutUpdate module=managed-exec-timeout-update
const EXEC_TIMEOUT_UPDATE_TABLE: &[ExecTimeoutUpdateRule] = &[
    ExecTimeoutUpdateRule {
        is_running: Some(false),
        in_range: None,
        action: ExecTimeoutUpdateAction::RejectNotRunning,
    },
    ExecTimeoutUpdateRule {
        is_running: Some(true),
        in_range: Some(false),
        action: ExecTimeoutUpdateAction::RejectOutOfRange,
    },
    ExecTimeoutUpdateRule {
        is_running: Some(true),
        in_range: Some(true),
        action: ExecTimeoutUpdateAction::Allow,
    },
];

pub fn evaluate_exec_timeout_update(
    facts: ExecTimeoutUpdateFacts,
) -> Result<ExecTimeoutUpdateAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(EXEC_TIMEOUT_UPDATE_TABLE, |r| {
        m(r.is_running, facts.is_running) && m(r.in_range, facts.in_range)
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.action)
    .ok_or_else(|| format!("EXEC_TIMEOUT_UPDATE_TABLE missing rule for {facts:?}"))
}

pub fn validate_managed_exec_timeout_update(
    status: ManagedExecStatus,
    requested_secs: u64,
) -> Result<u64, String> {
    let in_range = (MIN_MANAGED_EXEC_TIMEOUT_SECS..=MAX_MANAGED_EXEC_TIMEOUT_SECS)
        .contains(&requested_secs);
    match evaluate_exec_timeout_update(ExecTimeoutUpdateFacts {
        is_running: status == ManagedExecStatus::Running,
        in_range,
    })? {
        ExecTimeoutUpdateAction::Allow => Ok(requested_secs),
        ExecTimeoutUpdateAction::RejectNotRunning => Err(format!(
            "托管作业当前状态为「{}」，仅运行中（Running）作业支持动态修改超时上限；请改用 exec.status 查看状态与日志尾部。",
            managed_exec_status_zh(status)
        )),
        ExecTimeoutUpdateAction::RejectOutOfRange => Err(format!(
            "timeoutSecs={requested_secs} 超出允许范围 [{MIN_MANAGED_EXEC_TIMEOUT_SECS}, {MAX_MANAGED_EXEC_TIMEOUT_SECS}]"
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecJobAccessFacts {
    pub is_owner_task: bool,
    pub same_project: bool,
    pub is_read_op: bool,
    pub caller_is_orchestrator_or_explicit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecJobAccessAction {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExecJobAccessRule {
    is_owner_task: Option<bool>,
    same_project: Option<bool>,
    is_read_op: Option<bool>,
    caller_is_orchestrator_or_explicit: Option<bool>,
    action: ExecJobAccessAction,
}

// @table:decisions object=ManagedExecAccess module=managed-exec-access
const EXEC_JOB_ACCESS_TABLE: &[ExecJobAccessRule] = &[
    ExecJobAccessRule {
        is_owner_task: Some(true),
        same_project: None,
        is_read_op: None,
        caller_is_orchestrator_or_explicit: None,
        action: ExecJobAccessAction::Allow,
    },
    ExecJobAccessRule {
        is_owner_task: Some(false),
        same_project: Some(true),
        is_read_op: Some(true),
        caller_is_orchestrator_or_explicit: None,
        action: ExecJobAccessAction::Allow,
    },
    ExecJobAccessRule {
        is_owner_task: Some(false),
        same_project: Some(true),
        is_read_op: Some(false),
        caller_is_orchestrator_or_explicit: Some(true),
        action: ExecJobAccessAction::Allow,
    },
    ExecJobAccessRule {
        is_owner_task: Some(false),
        same_project: Some(true),
        is_read_op: Some(false),
        caller_is_orchestrator_or_explicit: Some(false),
        action: ExecJobAccessAction::Deny,
    },
    ExecJobAccessRule {
        is_owner_task: Some(false),
        same_project: Some(false),
        is_read_op: None,
        caller_is_orchestrator_or_explicit: None,
        action: ExecJobAccessAction::Deny,
    },
];

pub fn evaluate_exec_job_access(facts: ExecJobAccessFacts) -> Result<ExecJobAccessAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(EXEC_JOB_ACCESS_TABLE, |r| {
        m(r.is_owner_task, facts.is_owner_task)
            && m(r.same_project, facts.same_project)
            && m(r.is_read_op, facts.is_read_op)
            && m(
                r.caller_is_orchestrator_or_explicit,
                facts.caller_is_orchestrator_or_explicit,
            )
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.action)
    .ok_or_else(|| format!("EXEC_JOB_ACCESS_TABLE missing rule for {facts:?}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndManagedExecGateFacts {
    pub outcome_is_succeeded: bool,
    pub has_pending_managed_exec: bool,
    pub has_unread_managed_exec_input: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEndManagedExecGateAction {
    AllowNormal,
    ForceWaitForRunningJob,
    RejectUnreadExecCompletion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TurnEndManagedExecGateRule {
    outcome_is_succeeded: Option<bool>,
    has_pending_managed_exec: Option<bool>,
    has_unread_managed_exec_input: Option<bool>,
    action: TurnEndManagedExecGateAction,
}

// @table:decisions object=TurnEndManagedExecGate module=managed-exec-turn-end
const TURN_END_MANAGED_EXEC_GATE_TABLE: &[TurnEndManagedExecGateRule] = &[
    TurnEndManagedExecGateRule {
        outcome_is_succeeded: Some(false),
        has_pending_managed_exec: None,
        has_unread_managed_exec_input: None,
        action: TurnEndManagedExecGateAction::AllowNormal,
    },
    TurnEndManagedExecGateRule {
        outcome_is_succeeded: Some(true),
        has_pending_managed_exec: Some(true),
        has_unread_managed_exec_input: None,
        action: TurnEndManagedExecGateAction::ForceWaitForRunningJob,
    },
    TurnEndManagedExecGateRule {
        outcome_is_succeeded: Some(true),
        has_pending_managed_exec: Some(false),
        has_unread_managed_exec_input: Some(true),
        action: TurnEndManagedExecGateAction::RejectUnreadExecCompletion,
    },
    TurnEndManagedExecGateRule {
        outcome_is_succeeded: Some(true),
        has_pending_managed_exec: Some(false),
        has_unread_managed_exec_input: Some(false),
        action: TurnEndManagedExecGateAction::AllowNormal,
    },
];

pub fn evaluate_turn_end_managed_exec_gate(
    facts: TurnEndManagedExecGateFacts,
) -> Result<TurnEndManagedExecGateAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|expected| expected == actual);
    appsdk_table_engine::find_rule(TURN_END_MANAGED_EXEC_GATE_TABLE, |r| {
        m(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && m(r.has_pending_managed_exec, facts.has_pending_managed_exec)
            && m(
                r.has_unread_managed_exec_input,
                facts.has_unread_managed_exec_input,
            )
    })
    .map_err(|e| e.to_string())?
    .map(|r| r.action)
    .ok_or_else(|| format!("TURN_END_MANAGED_EXEC_GATE_TABLE missing rule for {facts:?}"))
}

/// Returns true when the task journal contains a `managed_exec` completion `task.input`
/// whose sequence number is newer than the latest committed `task.inbox_presented` cursor.
pub fn has_unread_managed_exec_input(entries: &[ha_types::JournalEntry]) -> bool {
    let presented_seq = ha_types::committed_input_seq(entries);
    entries.iter().rev().any(|e| {
        e.seq > presented_seq
            && e.kind == "task.input"
            && e.data.get("source").and_then(serde_json::Value::as_str) == Some("managed_exec")
    })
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

pub use crate::runtime_policy_tables::{managed_exec_kind_label, managed_exec_status_zh};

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
        let kind_label = managed_exec_kind_label(job.kind, job.device.as_deref());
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
            "- {} [{}] 状态={} | exitCode={} | 耗时={} | 超时上限={}s | 命令=`{}` | 日志={}",
            job.job_id,
            kind_label,
            managed_exec_status_zh(job.status),
            exit,
            duration,
            job.timeout_secs,
            cmd_short,
            job.log_path,
        );
        if job.file_changes_recorded > 0 {
            section.push_str(&format!(
                " | 已登记工作区文件变更 {} 项",
                job.file_changes_recorded
            ));
        }
        if job.status == ManagedExecStatus::TimedOut {
            section.push_str(&format!(
                "\n  超时闭环提示：命令已超过超时上限 {}s 终止；请调用 exec.status(jobId=\"{}\") 查看完整状态与日志尾部，必要时调大 timeoutSecs 重新执行或在运行中用 exec.set_timeout 延长超时。",
                job.timeout_secs, job.job_id
            ));
        }
        if job.status == ManagedExecStatus::InterruptedByRestart {
            section.push_str(
                "\n  重启中断提示：命令因服务重启中断而非业务故障；若为只读校验或幂等命令，请直接重新执行并继续推进，不要调用 ask.agent 阻塞或转交审批。",
            );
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
    let any_timed_out = jobs.iter().any(|j| j.status == ManagedExecStatus::TimedOut);
    let any_interrupted_by_restart = jobs
        .iter()
        .any(|j| j.status == ManagedExecStatus::InterruptedByRestart);
    if remaining_running > 0 {
        lines.push(format!(
            "说明：当前任务仍有 {remaining_running} 个后台托管命令正在运行（无需循环轮询，全部完成或窗口合并后会自动中断唤醒）；无需重复执行以上已完成命令。"
        ));
    } else if any_timed_out {
        lines.push(
            "说明：本批存在超时终止命令，请先调用 exec.status(jobId=...) 查询状态与日志尾部，确认原因后再决定调大 timeoutSecs 重跑或收敛。"
                .to_string(),
        );
    } else if any_interrupted_by_restart {
        lines.push(
            "说明：本批存在因服务重启中断的托管命令（非业务失败），请直接重跑只读/幂等命令或核对现场后继续，不要为此调用 ask.agent。"
                .to_string(),
        );
    } else {
        lines.push("说明：当前批次后台托管命令已全部完成，请结合结果继续推进或收口。".to_string());
    }
    (event_id, lines.join("\n"))
}

