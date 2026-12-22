use ha_operators::fsm::{
    format_managed_exec_batch_notice, resolve_exec_total_timeout_ms,
    resolve_managed_exec_timeout_secs,
};
use ha_operators::subjects::s4_execution::s4_task_close_turn;
use ha_operators::subjects::s5_turn_context_plan::TurnLayout;
use ha_types::{
    CloseTurnContext, CloseTurnMode, CloseTurnRequest, CloseTurnRequestBody, InboxNotices,
    ManagedExecJobRecord, ManagedExecKind, ManagedExecStatus, ManagedExecWakePolicy, MessageRole,
    ModelMessage, TaskSnapshot, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn sample_task(id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
    let mut t: TaskSnapshot = serde_json::from_value(json!({
        "taskId": id,
        "title": format!("Task {id}"),
        "directive": "test",
        "ownerEpoch": 1,
        "status": status,
        "stage": stage,
        "createdAt": "2026-12-22T00:00:00Z",
        "updatedAt": "2026-12-22T00:00:00Z",
    }))
    .expect("sample TaskSnapshot");
    t.project_id = Some("proj-1".into());
    t.creator_id = Some("user".into());
    t.agent_key = Some("proj-1:explicit".into());
    t.current_owner = Some("proj-1:explicit".into());
    t
}

#[test]
fn timeout_ms_never_truncates_larger_timeout_secs() {
    assert_eq!(
        resolve_exec_total_timeout_ms(Some(1_000), Some(1_800), 600_000),
        1_800_000,
        "smaller timeoutMs must not silently truncate explicit timeoutSecs"
    );
    assert_eq!(
        resolve_managed_exec_timeout_secs(Some(1_000), Some(1_800)),
        1_800,
        "record timeoutSecs must match the effective resolved timeout"
    );
    assert_eq!(
        resolve_managed_exec_timeout_secs(Some(1_065), None),
        2,
        "record timeoutSecs must match actual applied ms timeout instead of falsely claiming 5s"
    );
}

#[test]
fn timeout_batch_notice_guides_agent_to_exec_status_and_reports_deadline() {
    let rec = ManagedExecJobRecord {
        job_id: "exec-timeout-1".into(),
        task_id: "task-1".into(),
        holder_agent: "proj-1:implicit".into(),
        kind: ManagedExecKind::LocalShell,
        command: "cargo build".into(),
        device: None,
        cwd: "/repo".into(),
        purpose: None,
        timeout_secs: 30,
        wake_policy: ManagedExecWakePolicy::Each,
        status: ManagedExecStatus::TimedOut,
        started_at: "2026-12-22T00:00:00Z".into(),
        finished_at: Some("2026-12-22T00:00:30Z".into()),
        duration_ms: Some(30_000),
        exit_code: None,
        log_path: "/logs/exec-timeout-1.log".into(),
        output_preview: Some("building...".into()),
        error: Some("timed out".into()),
        delivered: false,
        delivery_event_id: None,
        file_changes_recorded: 0,
    };
    let (_event_id, body) = format_managed_exec_batch_notice(&[rec], 0);
    assert!(body.contains("30s"), "notice must state timeout limit: {body}");
    assert!(
        body.contains("exec-timeout-1"),
        "notice must include jobId: {body}"
    );
    assert!(
        body.contains("exec.status"),
        "timeout notice must direct agent to exec.status: {body}"
    );
    assert!(
        body.contains("exec.set_timeout"),
        "timeout notice must mention exec.set_timeout: {body}"
    );
}

#[test]
fn live_children_block_parent_close_for_non_succeeded_outcomes() {
    let parent = sample_task("lead-1", TaskStatus::Running, Some(TaskStage::Executing));
    let ctx = CloseTurnContext {
        target_task: Some(parent.clone()),
        live_child_ids: vec!["worker-1".into()],
        is_shared_main_session: true,
        target_belongs_to_holder_project: true,
        ..Default::default()
    };
    let err = s4_task_close_turn()
        .run(
            &ctx,
            CloseTurnRequest::new(CloseTurnRequestBody {
                mode: CloseTurnMode::TaskClose,
                target_task_id: "lead-1",
                caller_task_id: "lead-1",
                holder: "proj-1:explicit",
                outcome: "failed",
                raw_summary: Some("试图在子任务仍存活时关闭父任务"),
                user_reply: Some("失败"),
                raw_stop_reason: Some("failed"),
                raw_next_step: Some("none"),
                raw_delivery_outcome: None,
                checkpoint_title: None,
                should_rollback: false,
                explicit_verdict: None,
                raw_report_path: None,
                wait_since_board_seq: None,
                raw_wake_on_board: None,
            }),
        )
        .expect("chip execution succeeds")
        .expect_err("closing parent with live child must be rejected even for outcome=failed");
    assert!(
        err.to_string().contains("HA-ERR-FSM-001"),
        "expected LiveChildrenBlockClose error, got: {err}"
    );
}

#[test]
fn turn_layout_steps_since_checkpoint_handles_frozen_len_past_messages() {
    let layout = TurnLayout {
        inbox: InboxNotices::default(),
        journal_len: 0,
        checkpoint_count: 0,
        input_scan_seq: 0,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        frozen_len: 3,
        history_boundary: 0,
        has_handoff: false,
        token_cursor: Default::default(),
        retained_steps: 0,
        resume_prompt: None,
        latest_instruction: String::new(),
    };
    let messages = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "sys".into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        },
        ModelMessage {
            role: MessageRole::User,
            content: "hi".into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        },
    ];
    assert_eq!(layout.steps_since_checkpoint(&messages), 0);
}
