use super::*;

// ---------------------------------------------------------------------------
// 4. Project Goal Current Stage & Needs Attention Admission Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectGoalStageFacts {
    pub has_needs_attention: bool,
    pub has_in_progress: bool,
    pub has_pending_review: bool,
    pub has_waiting: bool,
    pub has_done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectGoalStageRule {
    pub has_needs_attention: bool,
    pub has_in_progress: Option<bool>,
    pub has_pending_review: Option<bool>,
    pub has_waiting: Option<bool>,
    pub has_done: Option<bool>,
    pub stage_label: &'static str,
}

// @table:decisions object=ProjectGoalStage module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const PROJECT_GOAL_STAGE_TABLE: &[ProjectGoalStageRule] = &[
    ProjectGoalStageRule {
        has_needs_attention: true,
        has_in_progress: None,
        has_pending_review: None,
        has_waiting: None,
        has_done: None,
        stage_label: "等待你介入",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(true),
        has_pending_review: None,
        has_waiting: None,
        has_done: None,
        stage_label: "执行中",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(true),
        has_waiting: None,
        has_done: None,
        stage_label: "待审查",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(false),
        has_waiting: Some(true),
        has_done: None,
        stage_label: "等待中",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(false),
        has_waiting: Some(false),
        has_done: Some(true),
        stage_label: "已完成",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(false),
        has_waiting: Some(false),
        has_done: Some(false),
        stage_label: "空闲",
    },
];

pub fn evaluate_project_goal_stage(facts: ProjectGoalStageFacts) -> Result<&'static str, String> {
    let row = appsdk_table_engine::find_rule(PROJECT_GOAL_STAGE_TABLE, |r| {
        r.has_needs_attention == facts.has_needs_attention
            && opt_eq(r.has_in_progress, facts.has_in_progress)
            && opt_eq(r.has_pending_review, facts.has_pending_review)
            && opt_eq(r.has_waiting, facts.has_waiting)
            && opt_eq(r.has_done, facts.has_done)
    })
    .map_err(|code| format!("PROJECT_GOAL_STAGE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("PROJECT_GOAL_STAGE_TABLE missing rule for {:?}", facts))?;
    Ok(row.stage_label)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNeedsAttentionKind {
    None,
    AskUser,
    Approval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskNeedsAttentionFacts {
    pub is_eligible_wait_state: bool,
    pub is_internal_non_human_role: bool,
    pub has_explicit_human_approval: bool,
    pub is_feedback_ask_user: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskNeedsAttentionRule {
    pub is_eligible_wait_state: bool,
    pub is_internal_non_human_role: Option<bool>,
    pub has_explicit_human_approval: Option<bool>,
    pub is_feedback_ask_user: Option<bool>,
    pub kind: TaskNeedsAttentionKind,
}

// @table:decisions object=NeedsAttentionAdmission module=project_center_op
// Passive-framework admission table: ONLY explicit human approvals / ask.user enter needsAttention.
// Routine worker waits, internal reviews, and provider retries are explicitly rejected (None).
pub const NEEDS_ATTENTION_ADMISSION_TABLE: &[TaskNeedsAttentionRule] = &[
    TaskNeedsAttentionRule {
        is_eligible_wait_state: false,
        is_internal_non_human_role: None,
        has_explicit_human_approval: None,
        is_feedback_ask_user: None,
        kind: TaskNeedsAttentionKind::None,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(true),
        has_explicit_human_approval: None,
        is_feedback_ask_user: None,
        kind: TaskNeedsAttentionKind::None,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(false),
        has_explicit_human_approval: Some(false),
        is_feedback_ask_user: None,
        kind: TaskNeedsAttentionKind::None,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(false),
        has_explicit_human_approval: Some(true),
        is_feedback_ask_user: Some(true),
        kind: TaskNeedsAttentionKind::AskUser,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(false),
        has_explicit_human_approval: Some(true),
        is_feedback_ask_user: Some(false),
        kind: TaskNeedsAttentionKind::Approval,
    },
];

pub fn evaluate_task_needs_attention(
    facts: TaskNeedsAttentionFacts,
) -> Result<TaskNeedsAttentionKind, String> {
    let row = appsdk_table_engine::find_rule(NEEDS_ATTENTION_ADMISSION_TABLE, |r| {
        r.is_eligible_wait_state == facts.is_eligible_wait_state
            && opt_eq(r.is_internal_non_human_role, facts.is_internal_non_human_role)
            && opt_eq(
                r.has_explicit_human_approval,
                facts.has_explicit_human_approval,
            )
            && opt_eq(r.is_feedback_ask_user, facts.is_feedback_ask_user)
    })
    .map_err(|code| format!("NEEDS_ATTENTION_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("NEEDS_ATTENTION_ADMISSION_TABLE missing rule for {:?}", facts))?;
    Ok(row.kind)
}

