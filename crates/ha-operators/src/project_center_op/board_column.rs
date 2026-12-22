// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, mux};

// ---------------------------------------------------------------------------
// 2. Project Center Board Column Classification Table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectCenterBoardColumn {
    Pending,
    InProgress,
    PendingReview,
    Done,
}

impl ProjectCenterBoardColumn {
    pub fn as_str(self) -> &'static str {
        mux::mux2(
            cmp::eq(self, Self::Pending),
            "pending",
            mux::mux2(
                cmp::eq(self, Self::InProgress),
                "in_progress",
                mux::mux2(cmp::eq(self, Self::PendingReview), "pending_review", "done"),
            ),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCenterBoardColumnFacts {
    pub is_closed: bool,
    pub status: TaskStatus,
    pub awaits_review: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCenterBoardColumnRule {
    pub is_closed: bool,
    pub status: Option<TaskStatus>,
    pub awaits_review: Option<bool>,
    pub column: ProjectCenterBoardColumn,
}

// @table:decisions object=ProjectCenterBoardColumn module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const PROJECT_CENTER_BOARD_COLUMN_TABLE: &[ProjectCenterBoardColumnRule] = &[
    ProjectCenterBoardColumnRule {
        is_closed: true,
        status: None,
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Created),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Queued),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Running),
        awaits_review: None,
        column: ProjectCenterBoardColumn::InProgress,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Waiting),
        awaits_review: Some(true),
        column: ProjectCenterBoardColumn::PendingReview,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Waiting),
        awaits_review: Some(false),
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Blocked),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::ReadyForReview),
        awaits_review: None,
        column: ProjectCenterBoardColumn::PendingReview,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Succeeded),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Failed),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Stopped),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
];

pub(crate) fn evaluate_project_center_board_column_with_table(
    facts: ProjectCenterBoardColumnFacts,
    rules: &[ProjectCenterBoardColumnRule],
) -> Result<ProjectCenterBoardColumn, String> {
    let row = appsdk_table_engine::find_rule(rules, |r| {
        r.is_closed == facts.is_closed
            && opt_eq(r.status, facts.status)
            && opt_eq(r.awaits_review, facts.awaits_review)
    })
    .map_err(|code| format!("PROJECT_CENTER_BOARD_COLUMN_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROJECT_CENTER_BOARD_COLUMN_TABLE missing rule for {:?}",
            facts
        )
    })?;
    Ok(row.column)
}

pub fn evaluate_project_center_board_column(
    facts: ProjectCenterBoardColumnFacts,
) -> Result<ProjectCenterBoardColumn, String> {
    evaluate_project_center_board_column_with_table(facts, PROJECT_CENTER_BOARD_COLUMN_TABLE)
}
