//! Pure FSM Operator for Multi-Model `DesignSession` lifecycle and UI/runtime operation enablement.

use super::EnabledOp;
use ha_types::DesignSessionStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignOp {
    Start,
    Pause,
    Resume,
    Revise,
    Approve,
    Stop,
    Delete,
}

/// Pure isolated operation-enablement table for `DesignSession`.
pub fn enabled_design_operations(
    status: DesignSessionStatus,
    has_draft: bool,
) -> Vec<EnabledOp<DesignOp>> {
    let start = if status == DesignSessionStatus::Ready {
        EnabledOp::allow(DesignOp::Start)
    } else {
        EnabledOp::deny(DesignOp::Start, "仅就绪（ready）态可启动设计会审")
    };

    let pause = if status == DesignSessionStatus::Running {
        EnabledOp::allow(DesignOp::Pause)
    } else {
        EnabledOp::deny(DesignOp::Pause, "仅运行中（running）态可暂停等待人工")
    };

    let resume = if matches!(
        status,
        DesignSessionStatus::PausedForHuman | DesignSessionStatus::Stopped | DesignSessionStatus::Failed
    ) {
        EnabledOp::allow(DesignOp::Resume)
    } else {
        EnabledOp::deny(DesignOp::Resume, "当前状态无需或不可恢复运行")
    };

    let revise = if matches!(
        status,
        DesignSessionStatus::PausedForHuman
            | DesignSessionStatus::Stopped
            | DesignSessionStatus::Failed
            | DesignSessionStatus::Approved
    ) {
        EnabledOp::allow(DesignOp::Revise)
    } else {
        EnabledOp::deny(DesignOp::Revise, "运行中或尚未开始的会话不可直接发起修订")
    };

    let approve = if status == DesignSessionStatus::Approved {
        EnabledOp::deny(DesignOp::Approve, "该设计方案已批准")
    } else if status == DesignSessionStatus::Running {
        EnabledOp::deny(DesignOp::Approve, "会审仍在运行中，请等待本轮暂停或先停止后再批准")
    } else if !has_draft {
        EnabledOp::deny(DesignOp::Approve, "尚未产出可批准的设计草稿")
    } else {
        EnabledOp::allow(DesignOp::Approve)
    };

    let stop = if matches!(
        status,
        DesignSessionStatus::Running | DesignSessionStatus::PausedForHuman
    ) {
        EnabledOp::allow(DesignOp::Stop)
    } else {
        EnabledOp::deny(DesignOp::Stop, "仅运行中或待人工暂停会话可停止")
    };

    let delete = if status == DesignSessionStatus::Running {
        EnabledOp::deny(DesignOp::Delete, "请先停止运行中的设计会审再删除")
    } else {
        EnabledOp::allow(DesignOp::Delete)
    };

    vec![start, pause, resume, revise, approve, stop, delete]
}

/// Pure state-transition validator for `DesignSessionStatus`.
pub fn evaluate_design_transition(
    status: DesignSessionStatus,
    op: DesignOp,
    has_draft: bool,
) -> Result<DesignSessionStatus, String> {
    let ops = enabled_design_operations(status, has_draft);
    if let Some(entry) = ops.into_iter().find(|o| o.op == op) {
        if !entry.enabled {
            return Err(entry
                .reason
                .unwrap_or_else(|| format!("[DesignFSM 拒绝] 状态 {:?} 不允许执行 {:?}", status, op)));
        }
    }
    let next = match op {
        DesignOp::Start | DesignOp::Resume | DesignOp::Revise => DesignSessionStatus::Running,
        DesignOp::Pause => DesignSessionStatus::PausedForHuman,
        DesignOp::Approve => DesignSessionStatus::Approved,
        DesignOp::Stop => DesignSessionStatus::Stopped,
        DesignOp::Delete => status,
    };
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_fsm_enforces_legal_edges_and_draft_requirement_for_approve() {
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Ready, DesignOp::Start, false).unwrap(),
            DesignSessionStatus::Running
        );
        assert!(evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Approve, true).is_err());
        assert!(evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Delete, true).is_err());
        assert!(evaluate_design_transition(DesignSessionStatus::PausedForHuman, DesignOp::Approve, false).is_err());
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::PausedForHuman, DesignOp::Approve, true).unwrap(),
            DesignSessionStatus::Approved
        );
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Approved, DesignOp::Revise, true).unwrap(),
            DesignSessionStatus::Running
        );
    }
}
