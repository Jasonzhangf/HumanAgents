// @chip:circuit-pure
//! Static queue admission rules shared by task lifecycle scheduling.

use ha_types::circuit_ops::{when, mux2_lazy};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAdmissionDecision {
    Wait,
    FailDependency,
    PreemptBackground,
    Run,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct QueueAdmissionFacts {
    pub paused: bool,
    pub dependency_failed: bool,
    pub dependency_waiting: bool,
    pub worker_cap_reached: bool,
    pub background_maintenance_cap_reached: bool,
    pub project_cap_reached: bool,
    pub implicit_session_cap_reached: bool,
    pub memory_audit_cap_reached: bool,
    pub serialized_slot_wait: bool,
    pub preempt_active_background: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAdmissionState {
    Queued,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAdmissionFact {
    Paused,
    DependencyFailed,
    DependencyWaiting,
    WorkerCapReached,
    BackgroundMaintenanceCapReached,
    ProjectCapReached,
    ImplicitSessionCapReached,
    MemoryAuditCapReached,
    SerializedSlotWait,
    PreemptActiveBackground,
    Always,
}

#[derive(Debug, Clone, Copy)]
pub struct QueueAdmissionRule {
    pub state: QueueAdmissionState,
    pub fact: QueueAdmissionFact,
    pub op: QueueAdmissionDecision,
}

// @table:decisions object=QueuedTask module=queue_admission_op
// First matching fact for Queued determines whether the task waits, fails, preempts, or runs.
pub const QUEUE_ADMISSION_TABLE: &[QueueAdmissionRule] = &[
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::Paused,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::DependencyFailed,
        op: QueueAdmissionDecision::FailDependency,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::DependencyWaiting,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::WorkerCapReached,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::BackgroundMaintenanceCapReached,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::ProjectCapReached,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::ImplicitSessionCapReached,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::MemoryAuditCapReached,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::SerializedSlotWait,
        op: QueueAdmissionDecision::Wait,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::PreemptActiveBackground,
        op: QueueAdmissionDecision::PreemptBackground,
    },
    QueueAdmissionRule {
        state: QueueAdmissionState::Queued,
        fact: QueueAdmissionFact::Always,
        op: QueueAdmissionDecision::Run,
    },
];

fn fact_is_true(fact: QueueAdmissionFact, facts: QueueAdmissionFacts) -> bool {
    let mut value = false;
    when(matches!(fact, QueueAdmissionFact::Always), || value = true);
    when(matches!(fact, QueueAdmissionFact::PreemptActiveBackground), || {
        value = facts.preempt_active_background;
    });
    when(matches!(fact, QueueAdmissionFact::SerializedSlotWait), || {
        value = facts.serialized_slot_wait;
    });
    when(matches!(fact, QueueAdmissionFact::MemoryAuditCapReached), || {
        value = facts.memory_audit_cap_reached;
    });
    when(matches!(fact, QueueAdmissionFact::ImplicitSessionCapReached), || {
        value = facts.implicit_session_cap_reached;
    });
    when(matches!(fact, QueueAdmissionFact::ProjectCapReached), || {
        value = facts.project_cap_reached;
    });
    when(matches!(fact, QueueAdmissionFact::BackgroundMaintenanceCapReached), || {
        value = facts.background_maintenance_cap_reached;
    });
    when(matches!(fact, QueueAdmissionFact::WorkerCapReached), || {
        value = facts.worker_cap_reached;
    });
    when(matches!(fact, QueueAdmissionFact::DependencyWaiting), || {
        value = facts.dependency_waiting;
    });
    when(matches!(fact, QueueAdmissionFact::DependencyFailed), || {
        value = facts.dependency_failed;
    });
    when(matches!(fact, QueueAdmissionFact::Paused), || value = facts.paused);
    value
}

/// Hard ceiling shared across `global:patrol` and `global:memory` background tasks.
pub const MAX_BACKGROUND_PATROL_MEMORY_CONCURRENCY: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundLoadTier {
    /// Zero active foreground execution tasks (`fg_active == 0`): background gets up to 2 slots.
    Idle,
    /// Foreground active with spare worker headroom (`0 < fg_active < effective_max - 1`): background drops to 1 slot.
    ActiveWithHeadroom,
    /// Foreground near or at worker saturation (`fg_active >= effective_max - 1`): non-P0 background yields (`0` slots).
    NearSaturated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackgroundMaintenanceConcurrencyRule {
    pub foreground_tier: ForegroundLoadTier,
    pub is_urgent_p0: Option<bool>,
    pub allowed_background_slots: usize,
}

// @table:decisions object=BackgroundMaintenanceConcurrency module=queue_admission_op
pub const BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE: &[BackgroundMaintenanceConcurrencyRule] = &[
    BackgroundMaintenanceConcurrencyRule {
        foreground_tier: ForegroundLoadTier::Idle,
        is_urgent_p0: None,
        allowed_background_slots: MAX_BACKGROUND_PATROL_MEMORY_CONCURRENCY,
    },
    BackgroundMaintenanceConcurrencyRule {
        foreground_tier: ForegroundLoadTier::ActiveWithHeadroom,
        is_urgent_p0: None,
        allowed_background_slots: 1,
    },
    BackgroundMaintenanceConcurrencyRule {
        foreground_tier: ForegroundLoadTier::NearSaturated,
        is_urgent_p0: Some(false),
        allowed_background_slots: 0,
    },
    BackgroundMaintenanceConcurrencyRule {
        foreground_tier: ForegroundLoadTier::NearSaturated,
        is_urgent_p0: Some(true),
        allowed_background_slots: 1,
    },
];

pub const fn is_background_maintenance_role(role: ha_types::ConsoleAgentRole) -> bool {
    matches!(
        role,
        ha_types::ConsoleAgentRole::Patrol | ha_types::ConsoleAgentRole::Memory
    )
}

pub fn classify_foreground_load_tier(
    fg_worker_active_count: usize,
    effective_max_concurrency: usize,
) -> ForegroundLoadTier {
    let eff = evaluate_effective_worker_concurrency(effective_max_concurrency);
    mux2_lazy(
        fg_worker_active_count == 0,
        || ForegroundLoadTier::Idle,
        || {
            mux2_lazy(
                fg_worker_active_count < eff.saturating_sub(1),
                || ForegroundLoadTier::ActiveWithHeadroom,
                || ForegroundLoadTier::NearSaturated,
            )
        },
    )
}

/// Evaluates the maximum concurrent background slots shared by `global:patrol` + `global:memory`.
pub fn evaluate_background_maintenance_cap(
    fg_worker_active_count: usize,
    effective_max_concurrency: usize,
    is_urgent_p0: bool,
) -> usize {
    let tier = classify_foreground_load_tier(fg_worker_active_count, effective_max_concurrency);
    let rule = appsdk_table_engine::find_rule(BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE, |r| {
        r.foreground_tier == tier && r.is_urgent_p0.is_none_or(|p0| p0 == is_urgent_p0)
    })
    .expect("BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE must be mutually exclusive")
    .expect("BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE must cover all foreground load tiers");
    rule.allowed_background_slots
}

pub fn evaluate_queue_admission(facts: QueueAdmissionFacts) -> QueueAdmissionDecision {
    appsdk_table_engine::decide(&(QUEUE_ADMISSION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        rule.state == QueueAdmissionState::Queued && fact_is_true(rule.fact, facts)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.op)
    .expect("queue admission table must end in an unconditional rule")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueCandidateChoice {
    TakeCandidate,
    KeepEarlier,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueCandidateComparisonRule {
    pub ordering: std::cmp::Ordering,
    pub choice: QueueCandidateChoice,
}

// @table:decisions id=queue_admission_op.queue_candidate_comparison_table object=QueuedTask module=queue_admission_op
pub const QUEUE_CANDIDATE_COMPARISON_TABLE: &[QueueCandidateComparisonRule] = &[
    QueueCandidateComparisonRule {
        ordering: std::cmp::Ordering::Greater,
        choice: QueueCandidateChoice::TakeCandidate,
    },
    QueueCandidateComparisonRule {
        ordering: std::cmp::Ordering::Equal,
        choice: QueueCandidateChoice::KeepEarlier,
    },
    QueueCandidateComparisonRule {
        ordering: std::cmp::Ordering::Less,
        choice: QueueCandidateChoice::KeepEarlier,
    },
];

pub fn choose_queue_candidate<T>(earlier: (T, usize), candidate: (T, usize)) -> (T, usize) {
    let ordering = candidate.1.cmp(&earlier.1);
    let rule = appsdk_table_engine::find_rule(
        QUEUE_CANDIDATE_COMPARISON_TABLE,
        |rule| rule.ordering == ordering,
    )
    .expect("queue candidate comparison table must have unique rows")
    .expect("queue candidate comparison table must cover every ordering");
    mux2_lazy(
        matches!(rule.choice, QueueCandidateChoice::TakeCandidate),
        || candidate,
        || earlier,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueuePauseFacts {
    pub task_inference_paused: bool,
    pub startup_gate_paused: bool,
    pub is_control_plane: bool,
    pub is_direct_user_input: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePauseRule {
    pub task_inference_paused: Option<bool>,
    pub startup_gate_paused: Option<bool>,
    pub is_control_plane: Option<bool>,
    pub is_direct_user_input: Option<bool>,
    pub paused: bool,
}

// @table:decisions id=queue_admission_op.queue_pause_gate_table object=QueuedTask module=queue_admission_op
pub const QUEUE_PAUSE_GATE_TABLE: &[QueuePauseRule] = &[
    QueuePauseRule {
        task_inference_paused: Some(true),
        startup_gate_paused: None,
        is_control_plane: None,
        is_direct_user_input: None,
        paused: true,
    },
    QueuePauseRule {
        task_inference_paused: Some(false),
        startup_gate_paused: Some(true),
        is_control_plane: Some(true),
        is_direct_user_input: Some(true),
        paused: false,
    },
    QueuePauseRule {
        task_inference_paused: Some(false),
        startup_gate_paused: Some(true),
        is_control_plane: Some(false),
        is_direct_user_input: None,
        paused: true,
    },
    QueuePauseRule {
        task_inference_paused: Some(false),
        startup_gate_paused: Some(true),
        is_control_plane: Some(true),
        is_direct_user_input: Some(false),
        paused: true,
    },
    QueuePauseRule {
        task_inference_paused: Some(false),
        startup_gate_paused: Some(false),
        is_control_plane: None,
        is_direct_user_input: None,
        paused: false,
    },
];

ha_types::impl_rule_match! {
    QueuePauseRule as QueuePauseFacts { opt: [task_inference_paused, startup_gate_paused, is_control_plane, is_direct_user_input]; }
}

pub fn evaluate_queue_pause(facts: QueuePauseFacts) -> bool {
    ha_types::table_match::unique(QUEUE_PAUSE_GATE_TABLE, &facts, "QUEUE_PAUSE_GATE_TABLE", |r| r.paused).unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyFailureSpecRule {
    pub has_dead_producer_dep: bool,
    pub code: &'static str,
    pub summary_prefix: &'static str,
    pub unable_clause: &'static str,
}

// @table:decisions id=queue_admission_op.dependency_failure_spec_table object=QueuedTask module=queue_admission_op
pub const DEPENDENCY_FAILURE_SPEC_TABLE: &[DependencyFailureSpecRule] = &[
    DependencyFailureSpecRule {
        has_dead_producer_dep: true,
        code: "upstream_dependency_unrecoverable_no_producer",
        summary_prefix: "上游依赖任务已终结且无后续事实生产者",
        unable_clause: "下游任务无法继续等待并显式失败",
    },
    DependencyFailureSpecRule {
        has_dead_producer_dep: false,
        code: "upstream_dependency_failed",
        summary_prefix: "上游依赖任务已失败或停止",
        unable_clause: "下游任务无法继续执行并显式失败",
    },
];

pub fn format_dependency_failure(
    has_dead_producer_dep: bool,
    failed_deps: &[String],
    recovery_owner: &str,
) -> (&'static str, String) {
    let rule = appsdk_table_engine::find_rule(DEPENDENCY_FAILURE_SPEC_TABLE, |r| {
        r.has_dead_producer_dep == has_dead_producer_dep
    })
    .expect("DEPENDENCY_FAILURE_SPEC_TABLE must be mutually exclusive")
    .expect("DEPENDENCY_FAILURE_SPEC_TABLE must cover all booleans");
    let reason = format!(
        "{}（{}），{}；恢复责任人：{recovery_owner}",
        rule.summary_prefix,
        failed_deps.join(", "),
        rule.unable_clause,
    );
    (rule.code, reason)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectConcurrencyTier {
    SerialOnly,
    BoundedSwarm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSwarmMode {
    Serial,
    Parallel,
}

impl ProjectSwarmMode {
    pub const fn as_str(self) -> &'static str {
        const NAMES: &[&str] = &["serial", "parallel"];
        NAMES[self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSwarmConcurrencyPolicyRule {
    pub swarm_enabled: bool,
    pub tier: ProjectConcurrencyTier,
    pub berserk_enabled: bool,
    pub mode: ProjectSwarmMode,
    pub allow_multi_worker_fanout: bool,
    pub berserk_mode: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSwarmConcurrencyPolicy {
    pub high_concurrency: bool,
    pub max_concurrency: usize,
    pub mode: ProjectSwarmMode,
    pub effective_worker_queue_cap: usize,
    pub max_parallel_fanout: usize,
    pub allow_multi_worker_fanout: bool,
    pub berserk_mode: bool,
}

/// Live online concurrency breakdown for one project (active/running only: interactive + lead + worker).
/// Offline, queued, waiting, archived, and background maintenance tasks are excluded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOnlineConcurrencyFacts {
    pub max_concurrency: usize,
    pub interactive_online: usize,
    pub lead_online: usize,
    pub worker_online: usize,
}

impl ProjectOnlineConcurrencyFacts {
    pub fn total_online(self) -> usize {
        self.interactive_online + self.lead_online + self.worker_online
    }

    pub fn available_slots(self) -> usize {
        self.max_concurrency.saturating_sub(self.total_online())
    }

    pub fn over_capacity_by(self) -> usize {
        self.total_online().saturating_sub(self.max_concurrency)
    }
}

// @table:decisions object=ProjectSwarmConcurrencyPolicy module=queue_admission_op
pub const PROJECT_SWARM_CONCURRENCY_POLICY_TABLE: &[ProjectSwarmConcurrencyPolicyRule] = &[
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: false,
        tier: ProjectConcurrencyTier::SerialOnly,
        berserk_enabled: false,
        mode: ProjectSwarmMode::Serial,
        allow_multi_worker_fanout: false,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: false,
        tier: ProjectConcurrencyTier::SerialOnly,
        berserk_enabled: true,
        mode: ProjectSwarmMode::Serial,
        allow_multi_worker_fanout: false,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: false,
        tier: ProjectConcurrencyTier::BoundedSwarm,
        berserk_enabled: false,
        mode: ProjectSwarmMode::Serial,
        allow_multi_worker_fanout: false,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: false,
        tier: ProjectConcurrencyTier::BoundedSwarm,
        berserk_enabled: true,
        mode: ProjectSwarmMode::Serial,
        allow_multi_worker_fanout: false,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: true,
        tier: ProjectConcurrencyTier::SerialOnly,
        berserk_enabled: false,
        mode: ProjectSwarmMode::Serial,
        allow_multi_worker_fanout: false,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: true,
        tier: ProjectConcurrencyTier::SerialOnly,
        berserk_enabled: true,
        mode: ProjectSwarmMode::Serial,
        allow_multi_worker_fanout: false,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: true,
        tier: ProjectConcurrencyTier::BoundedSwarm,
        berserk_enabled: false,
        mode: ProjectSwarmMode::Parallel,
        allow_multi_worker_fanout: true,
        berserk_mode: false,
    },
    ProjectSwarmConcurrencyPolicyRule {
        swarm_enabled: true,
        tier: ProjectConcurrencyTier::BoundedSwarm,
        berserk_enabled: true,
        mode: ProjectSwarmMode::Parallel,
        allow_multi_worker_fanout: true,
        berserk_mode: true,
    },
];

/// Evaluates the single-source per-project Swarm concurrency & fan-out policy.
///
/// When `high_concurrency` is false or `max_concurrency <= 2` (Explicit + Implicit only),
/// multi-worker fan-out and `berserk_mode` are disabled (`effective_worker_queue_cap = 1`, `max_parallel_fanout = 1`).
pub fn evaluate_project_swarm_concurrency_policy(
    cfg: &ha_types::ProjectConcurrencyConfig,
) -> ProjectSwarmConcurrencyPolicy {
    let max_c = cfg.max_concurrency.max(1);
    let tier = mux2_lazy(
        max_c <= 2,
        || ProjectConcurrencyTier::SerialOnly,
        || ProjectConcurrencyTier::BoundedSwarm,
    );
    let rule = appsdk_table_engine::find_rule(PROJECT_SWARM_CONCURRENCY_POLICY_TABLE, |r| {
        r.swarm_enabled == cfg.high_concurrency
            && r.tier == tier
            && r.berserk_enabled == cfg.berserk_mode
    })
    .expect("PROJECT_SWARM_CONCURRENCY_POLICY_TABLE rules must be disjoint")
    .expect("PROJECT_SWARM_CONCURRENCY_POLICY_TABLE must cover all combinations");
    let (effective_worker_queue_cap, max_parallel_fanout) = mux2_lazy(
        rule.allow_multi_worker_fanout,
        || {
            let cap = max_c.saturating_sub(1).max(1);
            (cap, cap.min(16))
        },
        || (1, 1),
    );
    ProjectSwarmConcurrencyPolicy {
        high_concurrency: cfg.high_concurrency && max_c >= 3,
        max_concurrency: max_c,
        mode: rule.mode,
        effective_worker_queue_cap,
        max_parallel_fanout,
        allow_multi_worker_fanout: rule.allow_multi_worker_fanout,
        berserk_mode: rule.berserk_mode,
    }
}

pub const DEFAULT_MEMORY_AUDIT_MAX_CONCURRENCY: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryAuditConcurrencyPolicyRule {
    pub is_memory_background: Option<bool>,
    pub cap_reached: Option<bool>,
    pub reject_for_cap: bool,
}

// @table:decisions object=QueuedTask kind=memory_audit_concurrency_policy module=queue_admission_op
pub const MEMORY_AUDIT_CONCURRENCY_POLICY_TABLE: &[MemoryAuditConcurrencyPolicyRule] = &[
    MemoryAuditConcurrencyPolicyRule {
        is_memory_background: Some(false),
        cap_reached: None,
        reject_for_cap: false,
    },
    MemoryAuditConcurrencyPolicyRule {
        is_memory_background: Some(true),
        cap_reached: Some(false),
        reject_for_cap: false,
    },
    MemoryAuditConcurrencyPolicyRule {
        is_memory_background: Some(true),
        cap_reached: Some(true),
        reject_for_cap: true,
    },
];

pub fn evaluate_memory_audit_cap(
    is_memory_background: bool,
    active_memory_audits: usize,
    max_concurrency: usize,
) -> bool {
    let cap_reached = active_memory_audits >= max_concurrency.max(1);
    appsdk_table_engine::find_rule(MEMORY_AUDIT_CONCURRENCY_POLICY_TABLE, |r| {
        r.is_memory_background
            .is_none_or(|v| v == is_memory_background)
            && r.cap_reached.is_none_or(|v| v == cap_reached)
    })
    .expect("MEMORY_AUDIT_CONCURRENCY_POLICY_TABLE must be mutually exclusive")
    .map(|r| r.reject_for_cap)
    .expect("MEMORY_AUDIT_CONCURRENCY_POLICY_TABLE must cover all combinations")
}


/// Floor for worker concurrency (never 0 or 1, so nodes never deadlock).
pub const WORKER_CONCURRENCY_FLOOR: usize = 2;

pub fn evaluate_effective_worker_concurrency(requested_max: usize) -> usize {
    requested_max.max(WORKER_CONCURRENCY_FLOOR)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerSlotClass {
    /// CEO / Project Explicit orchestrators: never count toward worker caps, never wait behind workers.
    ControlPlane,
    /// `global:patrol` / `global:memory` maintenance singletons sharing the dynamic background budget.
    BackgroundMaintenance,
    /// Ordinary project foreground worker.
    ForegroundWorker,
}

#[derive(Debug, Clone, Copy)]
pub struct SchedulerSlotClassRule {
    pub is_control_plane_slot: Option<bool>,
    pub is_background_maintenance_role: Option<bool>,
    pub is_memory_background: Option<bool>,
    pub class: SchedulerSlotClass,
}

// @table:decisions module=queue_admission_op object=SchedulerSlotClass
pub const SCHEDULER_SLOT_CLASS_TABLE: &[SchedulerSlotClassRule] = &[
    SchedulerSlotClassRule {
        is_control_plane_slot: Some(true),
        is_background_maintenance_role: None,
        is_memory_background: None,
        class: SchedulerSlotClass::ControlPlane,
    },
    SchedulerSlotClassRule {
        is_control_plane_slot: Some(false),
        is_background_maintenance_role: Some(true),
        is_memory_background: None,
        class: SchedulerSlotClass::BackgroundMaintenance,
    },
    SchedulerSlotClassRule {
        is_control_plane_slot: Some(false),
        is_background_maintenance_role: Some(false),
        is_memory_background: Some(true),
        class: SchedulerSlotClass::BackgroundMaintenance,
    },
    SchedulerSlotClassRule {
        is_control_plane_slot: Some(false),
        is_background_maintenance_role: Some(false),
        is_memory_background: Some(false),
        class: SchedulerSlotClass::ForegroundWorker,
    },
];

pub fn classify_scheduler_slot(
    is_control_plane_slot: bool,
    base_role: ha_types::ConsoleAgentRole,
    is_memory_background: bool,
) -> SchedulerSlotClass {
    let is_bg_role = is_background_maintenance_role(base_role);
    appsdk_table_engine::find_rule(SCHEDULER_SLOT_CLASS_TABLE, |r| {
        r.is_control_plane_slot
            .is_none_or(|v| v == is_control_plane_slot)
            && r.is_background_maintenance_role
                .is_none_or(|v| v == is_bg_role)
            && r.is_memory_background
                .is_none_or(|v| v == is_memory_background)
    })
    .expect("SCHEDULER_SLOT_CLASS_TABLE must be mutually exclusive")
    .expect("SCHEDULER_SLOT_CLASS_TABLE must cover all slot facts")
    .class
}
