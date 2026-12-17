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

// @table:decisions object=QueuedTask module=queue_admission_op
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
    match rule.choice {
        QueueCandidateChoice::TakeCandidate => candidate,
        QueueCandidateChoice::KeepEarlier => earlier,
    }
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

// @table:decisions object=QueuedTask module=queue_admission_op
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

pub fn evaluate_queue_pause(facts: QueuePauseFacts) -> bool {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(QUEUE_PAUSE_GATE_TABLE, |r| {
        m(r.task_inference_paused, facts.task_inference_paused)
            && m(r.startup_gate_paused, facts.startup_gate_paused)
            && m(r.is_control_plane, facts.is_control_plane)
            && m(r.is_direct_user_input, facts.is_direct_user_input)
    })
    .expect("QUEUE_PAUSE_GATE_TABLE must be mutually exclusive")
    .map(|r| r.paused)
    .expect("QUEUE_PAUSE_GATE_TABLE must cover all combinations")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyFailureSpecRule {
    pub has_dead_producer_dep: bool,
    pub code: &'static str,
    pub summary_prefix: &'static str,
    pub unable_clause: &'static str,
}

// @table:decisions object=QueuedTask module=queue_admission_op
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
