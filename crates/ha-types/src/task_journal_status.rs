//! Single table-driven derivation of persisted `TaskStatus` from journal events.
//!
//! The journal fold in `ha-store` used to assign `TaskStatus` literals inline in
//! each reducer, duplicating the lifecycle transitions owned by the task FSM.
//! This module holds the one shared decision table: reducers supply the journal
//! trigger plus the small set of facts that select the target status, and the
//! table returns the target `TaskStatus` (or `None` when the event leaves the
//! persisted status unchanged).

use crate::{TaskStage, TaskStatus};

/// Journal event class that can move the persisted task status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskJournalStatusTrigger {
    Created,
    Resumed,
    Handoff,
    Queued,
    Started,
    Blocked,
    Waiting,
    ApprovalResolved,
    Failed,
    ManagerAccepted,
    ManagerRejected,
    ClosedSucceeded,
    ClosedFailed,
    ClosedStopped,
    Stopped,
    Steered,
}

/// Normalized `task.approval_resolved` outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolution {
    Approved,
    Rejected,
}

// @table:protocols id=ha_types.approval_resolution_wire object=ApprovalResolution direction=inbound protocol=approval-resolution-wire
pub const APPROVAL_RESOLUTION_WIRE_TABLE: &[(&str, ApprovalResolution)] = &[
    ("approved", ApprovalResolution::Approved),
    ("approve", ApprovalResolution::Approved),
    ("rejected", ApprovalResolution::Rejected),
    ("reject", ApprovalResolution::Rejected),
];

impl ApprovalResolution {
    pub fn parse_wire(raw: &str) -> Option<Self> {
        crate::table_match::find_alias_exact(
            APPROVAL_RESOLUTION_WIRE_TABLE,
            raw,
            "APPROVAL_RESOLUTION_WIRE_TABLE must be conflict-free",
        )
    }
}

/// Facts a journal reducer supplies to resolve the persisted task status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskJournalStatusFacts {
    pub trigger: TaskJournalStatusTrigger,
    pub stage: Option<TaskStage>,
    pub current: TaskStatus,
    pub caller_can_wait_user: bool,
    pub approval: Option<ApprovalResolution>,
}

impl TaskJournalStatusFacts {
    pub const fn new(trigger: TaskJournalStatusTrigger, current: TaskStatus) -> Self {
        Self {
            trigger,
            stage: None,
            current,
            caller_can_wait_user: false,
            approval: None,
        }
    }

    pub const fn with_stage(mut self, stage: Option<TaskStage>) -> Self {
        self.stage = stage;
        self
    }

    pub const fn with_caller_can_wait_user(mut self, caller_can_wait_user: bool) -> Self {
        self.caller_can_wait_user = caller_can_wait_user;
        self
    }

    pub const fn with_approval(mut self, approval: Option<ApprovalResolution>) -> Self {
        self.approval = approval;
        self
    }
}

/// One row of the persisted task-status derivation table.
///
/// Fields left as `None` (or `current_allowed == None`) act as wildcards. Rows
/// are evaluated in declaration order and the first matching row wins, so
/// specific rows must precede general ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskJournalStatusRow {
    pub trigger: TaskJournalStatusTrigger,
    pub stage: Option<TaskStage>,
    pub stage_not: Option<TaskStage>,
    pub current_allowed: Option<&'static [TaskStatus]>,
    pub caller_can_wait_user: Option<bool>,
    pub approval: Option<ApprovalResolution>,
    pub to: TaskStatus,
}

const HANDOFF_REQUEUE_FROM: &[TaskStatus] = &[
    TaskStatus::Stopped,
    TaskStatus::Failed,
    TaskStatus::Succeeded,
    TaskStatus::Waiting,
    TaskStatus::Blocked,
];

const STEERED_REQUEUE_FROM: &[TaskStatus] = &[
    TaskStatus::Created,
    TaskStatus::Queued,
    TaskStatus::Running,
    TaskStatus::Waiting,
    TaskStatus::Blocked,
    TaskStatus::ReadyForReview,
    TaskStatus::Stopped,
    TaskStatus::Failed,
];

// @table:protocols id=ha_types.task_journal_closed_outcome_wire object=TaskJournalStatusTrigger direction=inbound protocol=task-journal-closed-outcome-wire
pub const TASK_JOURNAL_CLOSED_OUTCOME_WIRE_TABLE: &[(&str, TaskJournalStatusTrigger)] = &[
    ("failed", TaskJournalStatusTrigger::ClosedFailed),
    ("stopped", TaskJournalStatusTrigger::ClosedStopped),
    ("succeeded", TaskJournalStatusTrigger::ClosedSucceeded),
];

pub fn closed_task_journal_trigger(outcome: Option<&str>) -> TaskJournalStatusTrigger {
    outcome
        .and_then(|raw| {
            crate::table_match::find_alias_exact(
                TASK_JOURNAL_CLOSED_OUTCOME_WIRE_TABLE,
                raw,
                "TASK_JOURNAL_CLOSED_OUTCOME_WIRE_TABLE must be conflict-free",
            )
        })
        .unwrap_or(TaskJournalStatusTrigger::ClosedSucceeded)
}

// @table:decisions object=TaskJournalStatus module=task_journal_status
pub const TASK_JOURNAL_STATUS_TABLE: &[TaskJournalStatusRow] = &[
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Created,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Created,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Resumed,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Queued,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Handoff,
        stage: Some(TaskStage::ReadyForReview),
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::ReadyForReview,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Handoff,
        stage: Some(TaskStage::BlockedEscalated),
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Blocked,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Handoff,
        stage: Some(TaskStage::WaitingUser),
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Waiting,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Handoff,
        stage: Some(TaskStage::Executing),
        stage_not: None,
        current_allowed: Some(HANDOFF_REQUEUE_FROM),
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Queued,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Handoff,
        stage: Some(TaskStage::Dispatching),
        stage_not: None,
        current_allowed: Some(HANDOFF_REQUEUE_FROM),
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Queued,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Queued,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Queued,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Started,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Running,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Blocked,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Blocked,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Waiting,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: Some(true),
        approval: None,
        to: TaskStatus::Waiting,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Waiting,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: Some(false),
        approval: None,
        to: TaskStatus::Blocked,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ApprovalResolved,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: Some(ApprovalResolution::Rejected),
        to: TaskStatus::Failed,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ApprovalResolved,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: Some(ApprovalResolution::Approved),
        to: TaskStatus::Queued,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Failed,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Failed,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ManagerAccepted,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Succeeded,
    },
    // A manager rejection is durable, but it does NOT admit the task back into the queue: queue
    // admission is a separate explicit step (`enqueue`), so a restart must not silently re-run the
    // rejected work (see `dependency_acceptance_blackbox::boot_recovers_a_durable_rejection_*`).
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ManagerRejected,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::ReadyForReview,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ClosedSucceeded,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Succeeded,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ClosedFailed,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Failed,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::ClosedStopped,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Stopped,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Stopped,
        stage: None,
        stage_not: None,
        current_allowed: None,
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Stopped,
    },
    TaskJournalStatusRow {
        trigger: TaskJournalStatusTrigger::Steered,
        stage: None,
        stage_not: Some(TaskStage::Closed),
        current_allowed: Some(STEERED_REQUEUE_FROM),
        caller_can_wait_user: None,
        approval: None,
        to: TaskStatus::Queued,
    },
];

/// The single place that derives the persisted task status for a journal event.
pub fn derive_task_journal_status(facts: TaskJournalStatusFacts) -> Option<TaskStatus> {
    appsdk_table_engine::decide(
        TASK_JOURNAL_STATUS_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |row| {
            row.trigger == facts.trigger
                && row.stage.is_none_or(|stage| Some(stage) == facts.stage)
                && row.stage_not.is_none_or(|stage| facts.stage != Some(stage))
                && row
                    .current_allowed
                    .is_none_or(|allowed| allowed.contains(&facts.current))
                && row
                    .caller_can_wait_user
                    .is_none_or(|value| value == facts.caller_can_wait_user)
                && row.approval.is_none_or(|value| Some(value) == facts.approval)
        },
        |row| Ok(row.to),
    )
    .ok()
    .and_then(|rows| rows.first().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(trigger: TaskJournalStatusTrigger, current: TaskStatus) -> TaskJournalStatusFacts {
        TaskJournalStatusFacts::new(trigger, current)
    }

    #[test]
    fn simple_triggers_derive_expected_status() {
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::Created,
                TaskStatus::Created
            )),
            Some(TaskStatus::Created)
        );
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::Started,
                TaskStatus::Queued
            )),
            Some(TaskStatus::Running)
        );
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::Failed,
                TaskStatus::Running
            )),
            Some(TaskStatus::Failed)
        );
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::ManagerAccepted,
                TaskStatus::Running
            )),
            Some(TaskStatus::Succeeded)
        );
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::ManagerRejected,
                TaskStatus::Succeeded
            )),
            Some(TaskStatus::ReadyForReview)
        );
    }

    #[test]
    fn handoff_status_follows_stage_and_current_status_gate() {
        let stage_row = |stage: TaskStage, current: TaskStatus| {
            derive_task_journal_status(
                facts(TaskJournalStatusTrigger::Handoff, current)
                    .with_stage(Some(stage)),
            )
        };
        assert_eq!(
            stage_row(TaskStage::ReadyForReview, TaskStatus::Running),
            Some(TaskStatus::ReadyForReview)
        );
        assert_eq!(
            stage_row(TaskStage::BlockedEscalated, TaskStatus::Running),
            Some(TaskStatus::Blocked)
        );
        assert_eq!(
            stage_row(TaskStage::WaitingUser, TaskStatus::Running),
            Some(TaskStatus::Waiting)
        );
        assert_eq!(
            stage_row(TaskStage::Executing, TaskStatus::Failed),
            Some(TaskStatus::Queued)
        );
        assert_eq!(
            stage_row(TaskStage::Dispatching, TaskStatus::Blocked),
            Some(TaskStatus::Queued)
        );
        assert_eq!(stage_row(TaskStage::Executing, TaskStatus::Running), None);
        assert_eq!(stage_row(TaskStage::Executing, TaskStatus::Queued), None);
        assert_eq!(stage_row(TaskStage::Closed, TaskStatus::Failed), None);
    }

    #[test]
    fn waiting_and_approval_resolution_use_facts() {
        assert_eq!(
            derive_task_journal_status(
                facts(TaskJournalStatusTrigger::Waiting, TaskStatus::Running)
                    .with_caller_can_wait_user(true)
            ),
            Some(TaskStatus::Waiting)
        );
        assert_eq!(
            derive_task_journal_status(
                facts(TaskJournalStatusTrigger::Waiting, TaskStatus::Running)
                    .with_caller_can_wait_user(false)
            ),
            Some(TaskStatus::Blocked)
        );
        assert_eq!(
            derive_task_journal_status(
                facts(
                    TaskJournalStatusTrigger::ApprovalResolved,
                    TaskStatus::Waiting
                )
                .with_approval(Some(ApprovalResolution::Rejected))
            ),
            Some(TaskStatus::Failed)
        );
        assert_eq!(
            derive_task_journal_status(
                facts(
                    TaskJournalStatusTrigger::ApprovalResolved,
                    TaskStatus::Waiting
                )
                .with_approval(Some(ApprovalResolution::Approved))
            ),
            Some(TaskStatus::Queued)
        );
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::ApprovalResolved,
                TaskStatus::Waiting
            )),
            None
        );
    }

    #[test]
    fn closed_outcomes_and_stopped_derive_terminal_status_from_table() {
        for (wire, expected_trigger, expected_status) in [
            (
                "failed",
                TaskJournalStatusTrigger::ClosedFailed,
                TaskStatus::Failed,
            ),
            (
                "stopped",
                TaskJournalStatusTrigger::ClosedStopped,
                TaskStatus::Stopped,
            ),
            (
                "succeeded",
                TaskJournalStatusTrigger::ClosedSucceeded,
                TaskStatus::Succeeded,
            ),
            (
                "unknown",
                TaskJournalStatusTrigger::ClosedSucceeded,
                TaskStatus::Succeeded,
            ),
        ] {
            let trigger = closed_task_journal_trigger(Some(wire));
            assert_eq!(trigger, expected_trigger);
            assert_eq!(
                derive_task_journal_status(facts(trigger, TaskStatus::Running)),
                Some(expected_status)
            );
        }
        assert_eq!(
            closed_task_journal_trigger(None),
            TaskJournalStatusTrigger::ClosedSucceeded
        );
        assert_eq!(
            derive_task_journal_status(facts(
                TaskJournalStatusTrigger::Stopped,
                TaskStatus::Running
            )),
            Some(TaskStatus::Stopped)
        );
    }

    #[test]
    fn steered_requeues_only_non_terminal_open_statuses() {
        assert_eq!(
            derive_task_journal_status(
                facts(TaskJournalStatusTrigger::Steered, TaskStatus::Running)
                    .with_stage(Some(TaskStage::Executing))
            ),
            Some(TaskStatus::Queued)
        );
        assert_eq!(
            derive_task_journal_status(
                facts(TaskJournalStatusTrigger::Steered, TaskStatus::Failed)
                    .with_stage(Some(TaskStage::Closed))
            ),
            None
        );
        assert_eq!(
            derive_task_journal_status(
                facts(TaskJournalStatusTrigger::Steered, TaskStatus::Succeeded)
                    .with_stage(Some(TaskStage::ReadyForReview))
            ),
            None
        );
    }
}