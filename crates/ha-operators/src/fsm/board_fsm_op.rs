// @chip:circuit-pure
//! Pure Table-Driven Board Lane Classification Operator.
//! Single authoritative lane mapping shared between backend `unified_state_snapshot` /
//! `ProjectedTask.board_lane` and frontend `board-view.js` so "在线运行中" vs "已完成" never drift.

use super::task_fsm_op::TaskLifecycleState;
use ha_types::TaskSnapshot;

pub use ha_types::task_projection_core::BoardLane;

// @table:decisions id=board_fsm_op.board_lane object=BoardLane module=board_fsm_op
pub const BOARD_LANE_TABLE: &[(TaskLifecycleState, BoardLane)] = &[
    (TaskLifecycleState::Archived, BoardLane::Archived),
    (TaskLifecycleState::IdleYielded, BoardLane::Completed),
    (TaskLifecycleState::ClosedSucceeded, BoardLane::Completed),
    (TaskLifecycleState::ClosedStopped, BoardLane::Completed),
    (TaskLifecycleState::ClosedOther, BoardLane::Completed),
    (TaskLifecycleState::Failed, BoardLane::Completed),
    (TaskLifecycleState::Stopped, BoardLane::Completed),
    (TaskLifecycleState::Created, BoardLane::Waiting),
    (TaskLifecycleState::Queued, BoardLane::Waiting),
    (TaskLifecycleState::Running, BoardLane::Running),
    (TaskLifecycleState::Waiting, BoardLane::Waiting),
    (TaskLifecycleState::Blocked, BoardLane::Waiting),
    (
        TaskLifecycleState::ReadyForReview,
        BoardLane::ReadyForReview,
    ),
];

/// Single authoritative table-driven Board lane classifier (zero silent fallback masking).
pub fn classify_board_lane_for_state(state: TaskLifecycleState) -> BoardLane {
    appsdk_table_engine::find_rule(BOARD_LANE_TABLE, |(st, _)| *st == state)
        .expect("unique table rule")
        .map(|(_, lane)| *lane)
        .expect("BOARD_LANE_TABLE exhaustively covers every TaskLifecycleState")
}

/// Single authoritative Board lane classifier backed by the shared pure projection kernel.
pub fn classify_board_lane(snap: &TaskSnapshot) -> BoardLane {
    ha_types::task_projection_core::classify_board_lane_snapshot(snap)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusGroupMatchRow {
    pub group: &'static str,
    pub lane: BoardLane,
    pub matches: bool,
}

// @table:decisions id=board_fsm_op.status_group_match object=BoardLane module=board_fsm_op
pub const STATUS_GROUP_MATCH_TABLE: &[StatusGroupMatchRow] = &[
    StatusGroupMatchRow {
        group: "active",
        lane: BoardLane::Running,
        matches: true,
    },
    StatusGroupMatchRow {
        group: "active",
        lane: BoardLane::Waiting,
        matches: true,
    },
    StatusGroupMatchRow {
        group: "active",
        lane: BoardLane::ReadyForReview,
        matches: true,
    },
    StatusGroupMatchRow {
        group: "active",
        lane: BoardLane::Completed,
        matches: false,
    },
    StatusGroupMatchRow {
        group: "active",
        lane: BoardLane::Archived,
        matches: false,
    },
    StatusGroupMatchRow {
        group: "completed",
        lane: BoardLane::Running,
        matches: false,
    },
    StatusGroupMatchRow {
        group: "completed",
        lane: BoardLane::Waiting,
        matches: false,
    },
    StatusGroupMatchRow {
        group: "completed",
        lane: BoardLane::ReadyForReview,
        matches: false,
    },
    StatusGroupMatchRow {
        group: "completed",
        lane: BoardLane::Completed,
        matches: true,
    },
    StatusGroupMatchRow {
        group: "completed",
        lane: BoardLane::Archived,
        matches: false,
    },
];

/// Single authoritative table-driven status-group filter for a pre-classified `BoardLane`.
pub fn lane_matches_status_group(lane: BoardLane, group: Option<&str>) -> bool {
    let Some(g) = group.map(|s| s.trim().to_ascii_lowercase()) else {
        return true;
    };
    appsdk_table_engine::find_rule(STATUS_GROUP_MATCH_TABLE, |r| {
        r.group == g.as_str() && r.lane == lane
    })
    .expect("STATUS_GROUP_MATCH_TABLE must be conflict-free")
    .map_or(true, |row| row.matches)
}

/// Single authoritative table-driven status-group filter for tasks.
pub fn task_matches_status_group(snap: &TaskSnapshot, group: Option<&str>) -> bool {
    lane_matches_status_group(classify_board_lane(snap), group)
}

