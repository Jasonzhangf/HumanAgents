// ---------------------------------------------------------------------------
// Managed execution spawn failure + child exit code planning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedSpawnFailureAction {
    SurfaceError,
    RegisterFailedBackgroundJob,
}

/// Remote managed spawn failure degrades into a failed background job only when the
/// requested wait mode already detached immediately; all other modes surface the error.
pub fn plan_managed_spawn_failure(
    wait_mode: crate::fsm::managed_exec_fsm_op::ExecWaitMode,
) -> ManagedSpawnFailureAction {
    match wait_mode {
        crate::fsm::managed_exec_fsm_op::ExecWaitMode::ImmediateAsyncDetach => {
            ManagedSpawnFailureAction::RegisterFailedBackgroundJob
        }
        _ => ManagedSpawnFailureAction::SurfaceError,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedChildExitPlan {
    pub status: ha_types::ManagedExecStatus,
    pub exit_code: Option<i32>,
    pub failed: bool,
}

/// Maps a child process exit success flag and optional exit code into managed exec status.
pub fn plan_managed_child_exit(
    success: bool,
    exit_code: Option<i32>,
) -> ManagedChildExitPlan {
    if success {
        ManagedChildExitPlan {
            status: ha_types::ManagedExecStatus::Succeeded,
            exit_code,
            failed: false,
        }
    } else {
        ManagedChildExitPlan {
            status: ha_types::ManagedExecStatus::Failed,
            exit_code: Some(exit_code.unwrap_or(-1)),
            failed: true,
        }
    }
}

/// S4TimerWakeSettlementChip: pure timer-fire admission decision.
pub fn timer_wake_settlement_action(
    timer_present: bool,
    target_inactive_or_delivered: bool,
    agent_paused: bool,
    agent_busy: bool,
    idle_debounce_satisfied: bool,
) -> Result<crate::fsm::TimerFireAdmissionAction, String> {
    crate::fsm::evaluate_timer_fire_admission(crate::fsm::TimerFireAdmissionFacts {
        timer_present,
        target_inactive_or_delivered,
        agent_paused,
        agent_busy,
        idle_debounce_satisfied,
    })
}

/// S4DependencyDependentsSelectorChip: pure dependent candidate filter (queue readiness checked by caller).
pub fn dependency_dependent_candidate(
    archived: bool,
    status: ha_types::TaskStatus,
    paused: bool,
    depends_on_task_id: bool,
    active: bool,
    queued: bool,
) -> bool {
    !archived
        && matches!(status, ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created)
        && !paused
        && depends_on_task_id
        && !active
        && !queued
}
