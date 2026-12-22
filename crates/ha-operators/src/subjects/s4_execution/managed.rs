// @chip:circuit-pure
use pipeline_runtime::operators::{cmp, mux};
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
    mux::mux2(
        cmp::eq(
            wait_mode,
            crate::fsm::managed_exec_fsm_op::ExecWaitMode::ImmediateAsyncDetach,
        ),
        ManagedSpawnFailureAction::RegisterFailedBackgroundJob,
        ManagedSpawnFailureAction::SurfaceError,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedChildExitPlan {
    pub status: ha_types::ManagedExecStatus,
    pub exit_code: Option<i32>,
    pub failed: bool,
}

/// Maps a child process exit success flag and optional exit code into managed exec status.
pub fn plan_managed_child_exit(success: bool, exit_code: Option<i32>) -> ManagedChildExitPlan {
    mux::mux2(
        success,
        ManagedChildExitPlan {
            status: ha_types::ManagedExecStatus::Succeeded,
            exit_code,
            failed: false,
        },
        ManagedChildExitPlan {
            status: ha_types::ManagedExecStatus::Failed,
            exit_code: Some(exit_code.unwrap_or(-1)),
            failed: true,
        },
    )
}
