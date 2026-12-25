use ha_types::table_rule;
use super::*;

// ---------------------------------------------------------------------------
// 3. Member Dual-Axis Status Tables: BusinessStatus vs RuntimeStatus
// ---------------------------------------------------------------------------



#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberBusinessStatus {
    Executing,
    WaitingDependency,
    Submitted,
    PendingReview,
    Completed,
    Idle,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberBusinessStatusFacts {
    pub has_task: bool,
    pub is_closed: bool,
    pub status: TaskStatus,
    pub has_unsatisfied_dependency: bool,
    pub awaits_review: bool,
    pub has_error: bool,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemberBusinessStatusRule {
        pub has_task: bool,
        pub is_closed: Option<bool>,
        pub status: Option<TaskStatus>,
        pub has_unsatisfied_dependency: Option<bool>,
        pub awaits_review: Option<bool>,
        pub has_error: Option<bool>,
        pub business_status: MemberBusinessStatus = MemberBusinessStatus::Executing,
    }
}

// @table:decisions object=MemberBusinessStatus module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const MEMBER_BUSINESS_STATUS_TABLE: &[MemberBusinessStatusRule] = &[
    MemberBusinessStatusRule { business_status: MemberBusinessStatus::Idle,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule { has_task: true, status: Some(TaskStatus::Failed), business_status: MemberBusinessStatus::Failed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        status: Some(TaskStatus::Stopped),
        has_error: Some(true),
        business_status: MemberBusinessStatus::Failed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        status: Some(TaskStatus::Stopped),
        has_error: Some(false),
        business_status: MemberBusinessStatus::Idle,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        status: Some(TaskStatus::Succeeded),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Created),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Queued),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Running),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Waiting),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Blocked),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::ReadyForReview),
        business_status: MemberBusinessStatus::Completed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Running),
        business_status: MemberBusinessStatus::Executing,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Created),
        has_unsatisfied_dependency: Some(true),
        business_status: MemberBusinessStatus::WaitingDependency,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Created),
        has_unsatisfied_dependency: Some(false),
        business_status: MemberBusinessStatus::Idle,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Queued),
        has_unsatisfied_dependency: Some(true),
        business_status: MemberBusinessStatus::WaitingDependency,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Queued),
        has_unsatisfied_dependency: Some(false),
        business_status: MemberBusinessStatus::Idle,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::ReadyForReview),
        awaits_review: Some(true),
        business_status: MemberBusinessStatus::PendingReview,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::ReadyForReview),
        awaits_review: Some(false),
        business_status: MemberBusinessStatus::Submitted,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Waiting),
        awaits_review: Some(true),
        business_status: MemberBusinessStatus::PendingReview,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Waiting),
        has_unsatisfied_dependency: Some(true),
        awaits_review: Some(false),
        business_status: MemberBusinessStatus::WaitingDependency,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Waiting),
        has_unsatisfied_dependency: Some(false),
        awaits_review: Some(false),
        business_status: MemberBusinessStatus::WaitingDependency,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Blocked),
        has_error: Some(true),
        business_status: MemberBusinessStatus::Failed,
            ..MemberBusinessStatusRule::dflt()
        },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Blocked),
        has_error: Some(false),
        business_status: MemberBusinessStatus::WaitingDependency,
            ..MemberBusinessStatusRule::dflt()
        },
];

pub fn evaluate_member_business_status(
    facts: MemberBusinessStatusFacts,
) -> Result<MemberBusinessStatus, String> {
    let row = appsdk_table_engine::find_rule(MEMBER_BUSINESS_STATUS_TABLE, |r| {
        r.has_task == facts.has_task
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(r.status, facts.status)
            && opt_eq(r.has_unsatisfied_dependency, facts.has_unsatisfied_dependency)
            && opt_eq(r.awaits_review, facts.awaits_review)
            && opt_eq(r.has_error, facts.has_error)
    })
    .map_err(|code| format!("MEMBER_BUSINESS_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("MEMBER_BUSINESS_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.business_status)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRuntimeStatus {
    Running,
    NotStarted,
    Released,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberRuntimeStatusFacts {
    pub agent_offline: bool,
    pub in_active_pool: bool,
    pub has_ever_run: bool,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemberRuntimeStatusRule {
        pub agent_offline: bool,
        pub in_active_pool: Option<bool>,
        pub has_ever_run: Option<bool>,
        pub runtime_status: MemberRuntimeStatus = MemberRuntimeStatus::Running,
    }
}

// @table:decisions object=MemberRuntimeStatus module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const MEMBER_RUNTIME_STATUS_TABLE: &[MemberRuntimeStatusRule] = &[
    MemberRuntimeStatusRule { agent_offline: true, runtime_status: MemberRuntimeStatus::Offline,
            ..MemberRuntimeStatusRule::dflt()
        },
    MemberRuntimeStatusRule { in_active_pool: Some(true), runtime_status: MemberRuntimeStatus::Running,
            ..MemberRuntimeStatusRule::dflt()
        },
    MemberRuntimeStatusRule {
        in_active_pool: Some(false),
        has_ever_run: Some(true),
        runtime_status: MemberRuntimeStatus::Released,
            ..MemberRuntimeStatusRule::dflt()
        },
    MemberRuntimeStatusRule {
        in_active_pool: Some(false),
        has_ever_run: Some(false),
        runtime_status: MemberRuntimeStatus::NotStarted,
            ..MemberRuntimeStatusRule::dflt()
        },
];

pub fn evaluate_member_runtime_status(
    facts: MemberRuntimeStatusFacts,
) -> Result<MemberRuntimeStatus, String> {
    let row = appsdk_table_engine::find_rule(MEMBER_RUNTIME_STATUS_TABLE, |r| {
        r.agent_offline == facts.agent_offline
            && opt_eq(r.in_active_pool, facts.in_active_pool)
            && opt_eq(r.has_ever_run, facts.has_ever_run)
    })
    .map_err(|code| format!("MEMBER_RUNTIME_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("MEMBER_RUNTIME_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.runtime_status)
}

