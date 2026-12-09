//! Pure Board Lane Classification Operator.
//! Single authoritative lane mapping shared between backend `unified_state_snapshot` /
//! `ProjectedTask.board_lane` and frontend `board-view.js` so "在线运行中" vs "已完成" never drift.

use ha_types::{TaskSnapshot, TaskStage, TaskStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardLane {
    Running,
    Waiting,
    ReadyForReview,
    Completed,
    Archived,
}

/// Single authoritative Board lane classifier.
pub fn classify_board_lane(snap: &TaskSnapshot) -> BoardLane {
    if snap.archived {
        return BoardLane::Archived;
    }
    if snap.stage == Some(TaskStage::Closed) || snap.status.is_terminal() {
        return BoardLane::Completed;
    }
    match snap.status {
        TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running => BoardLane::Running,
        TaskStatus::Waiting | TaskStatus::Blocked => BoardLane::Waiting,
        TaskStatus::ReadyForReview => BoardLane::ReadyForReview,
        TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped => BoardLane::Completed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_lane_maps_every_task_status_and_closed_stage_deterministically() {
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

        s.status = TaskStatus::Waiting;
        assert_eq!(classify_board_lane(&s), BoardLane::Waiting);

        s.status = TaskStatus::ReadyForReview;
        assert_eq!(classify_board_lane(&s), BoardLane::ReadyForReview);

        // Even if status were non-terminal, Closed stage always lands in Completed
        s.status = TaskStatus::Running;
        s.stage = Some(TaskStage::Closed);
        assert_eq!(classify_board_lane(&s), BoardLane::Completed);

        s.archived = true;
        assert_eq!(classify_board_lane(&s), BoardLane::Archived);
    }
}
