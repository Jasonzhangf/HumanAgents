//! Static queue admission rules shared by task lifecycle scheduling.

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
    pub project_cap_reached: bool,
    pub implicit_session_cap_reached: bool,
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
    ProjectCapReached,
    ImplicitSessionCapReached,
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
    match fact {
        QueueAdmissionFact::Paused => facts.paused,
        QueueAdmissionFact::DependencyFailed => facts.dependency_failed,
        QueueAdmissionFact::DependencyWaiting => facts.dependency_waiting,
        QueueAdmissionFact::WorkerCapReached => facts.worker_cap_reached,
        QueueAdmissionFact::ProjectCapReached => facts.project_cap_reached,
        QueueAdmissionFact::ImplicitSessionCapReached => facts.implicit_session_cap_reached,
        QueueAdmissionFact::SerializedSlotWait => facts.serialized_slot_wait,
        QueueAdmissionFact::PreemptActiveBackground => facts.preempt_active_background,
        QueueAdmissionFact::Always => true,
    }
}

pub fn evaluate_queue_admission(facts: QueueAdmissionFacts) -> QueueAdmissionDecision {
    ha_types::table_select::ordered(QUEUE_ADMISSION_TABLE, |rule| {
        rule.state == QueueAdmissionState::Queued && fact_is_true(rule.fact, facts)
    })
    .map(|rule| rule.op)
    .expect("queue admission table must end in an unconditional rule")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_admission_table_prioritizes_failure_waits_and_resource_rules() {
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                paused: true,
                dependency_failed: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::Wait,
            "a paused task stays paused before failure processing"
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                dependency_failed: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::FailDependency
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                dependency_waiting: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::Wait
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                worker_cap_reached: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::Wait
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                project_cap_reached: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::Wait
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                implicit_session_cap_reached: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::Wait
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts {
                preempt_active_background: true,
                ..Default::default()
            }),
            QueueAdmissionDecision::PreemptBackground
        );
        assert_eq!(
            evaluate_queue_admission(QueueAdmissionFacts::default()),
            QueueAdmissionDecision::Run
        );
    }
}
