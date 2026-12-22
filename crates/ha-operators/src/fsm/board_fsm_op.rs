// @chip:circuit-pure
//! Pure Table-Driven Board Lane Classification Operator.
//! Single authoritative lane mapping shared between backend `unified_state_snapshot` /
//! `ProjectedTask.board_lane` and frontend `board-view.js` so "在线运行中" vs "已完成" never drift.

use super::task_fsm_op::TaskLifecycleState;
use ha_types::TaskSnapshot;

pub use ha_types::task_projection_core::BoardLane;

// @table:decisions object=BoardLane module=board_fsm_op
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

// @table:decisions object=BoardLane module=board_fsm_op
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

#[cfg(test)]
mod tests {
    use super::super::task_fsm_op::classify_task_lifecycle_state;
    use super::*;
    use ha_types::{TaskStage, TaskStatus};

    #[test]
    fn board_lane_maps_every_task_status_and_closed_stage_deterministically() {
        let all_lifecycle_states = [
            TaskLifecycleState::Archived,
            TaskLifecycleState::IdleYielded,
            TaskLifecycleState::ClosedSucceeded,
            TaskLifecycleState::ClosedStopped,
            TaskLifecycleState::ClosedOther,
            TaskLifecycleState::Failed,
            TaskLifecycleState::Stopped,
            TaskLifecycleState::Created,
            TaskLifecycleState::Queued,
            TaskLifecycleState::Running,
            TaskLifecycleState::Waiting,
            TaskLifecycleState::Blocked,
            TaskLifecycleState::ReadyForReview,
        ];
        assert_eq!(BOARD_LANE_TABLE.len(), all_lifecycle_states.len());
        for st in all_lifecycle_states {
            let _ = classify_board_lane_for_state(st);
        }

        let mut s: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t1",
            "title": "t1",
            "directive": "d",
            "ownerEpoch": 0,
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-09T00:00:00Z",
            "updatedAt": "2026-12-09T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(classify_board_lane(&s), BoardLane::Running);

        s.status = TaskStatus::Created;
        assert_eq!(classify_board_lane(&s), BoardLane::Waiting);

        s.status = TaskStatus::Queued;
        assert_eq!(classify_board_lane(&s), BoardLane::Waiting);

        s.status = TaskStatus::Waiting;
        assert_eq!(classify_board_lane(&s), BoardLane::Waiting);

        s.status = TaskStatus::ReadyForReview;
        assert_eq!(classify_board_lane(&s), BoardLane::ReadyForReview);

        s.status = TaskStatus::Succeeded;
        s.stage = Some(TaskStage::Executing);
        assert_eq!(
            classify_task_lifecycle_state(&s),
            TaskLifecycleState::IdleYielded
        );
        assert_eq!(classify_board_lane(&s), BoardLane::Completed);

        // Even if status were non-terminal, Closed stage always lands in Completed
        s.status = TaskStatus::Running;
        s.stage = Some(TaskStage::Closed);
        assert_eq!(classify_board_lane(&s), BoardLane::Completed);

        s.archived = true;
        assert_eq!(classify_board_lane(&s), BoardLane::Archived);
    }
}
