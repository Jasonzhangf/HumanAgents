use ha_operators::fsm::task_fsm_op::{
    format_manager_handoff_deny_message, manager_handoff_deny_message_template,
    ManagerHandoffDenyReason,
};
use ha_operators::intake_op::{intake_failure_message, IntakeFailure};

#[test]
fn batch22_intake_failure_messages_are_table_driven() {
    assert_eq!(intake_failure_message(IntakeFailure::Endpoint), "无法连接模型，请检查模型配置。");
    assert_eq!(intake_failure_message(IntakeFailure::Upstream), "模型请求失败，请稍后重试。");
    assert_eq!(
        intake_failure_message(IntakeFailure::InvalidDecision),
        "模型未返回有效的处理决定，请重试。"
    );
    assert_eq!(
        intake_failure_message(IntakeFailure::Forbidden),
        "当前对话无法处理该目标或操作。"
    );
    assert_eq!(
        intake_failure_message(IntakeFailure::InvalidAgent),
        "角色入口红线：请向全局协调员或项目显式助手发送消息。"
    );
    assert_eq!(intake_failure_message(IntakeFailure::InvalidMode), "不支持该消息发送方式。");
}

#[test]
fn batch22_manager_handoff_deny_messages_are_table_driven() {
    assert_eq!(
        manager_handoff_deny_message_template(ManagerHandoffDenyReason::NotPersistedManager),
        "only the persisted task manager may decide task {task_id}"
    );
    assert_eq!(
        format_manager_handoff_deny_message(
            ManagerHandoffDenyReason::NotPersistedManager,
            "TASK-7"
        ),
        "only the persisted task manager may decide task TASK-7"
    );
    assert_eq!(
        format_manager_handoff_deny_message(
            ManagerHandoffDenyReason::OppositeDecisionRecorded,
            "TASK-7"
        ),
        "the submitted delivery already has the opposite Manager decision"
    );
    assert_eq!(
        format_manager_handoff_deny_message(
            ManagerHandoffDenyReason::StaleOrNotReadyForReview,
            "TASK-7"
        ),
        "deliveryEventId or deliveryVersion is stale, or the task has no submitted delivery"
    );
    assert_eq!(
        format_manager_handoff_deny_message(
            ManagerHandoffDenyReason::MissingRejectionReason,
            "TASK-7"
        ),
        "reason is required for task.reject"
    );
}