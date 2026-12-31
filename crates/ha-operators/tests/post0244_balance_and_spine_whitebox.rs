//! Whitebox RED/GREEN regression suite for BUG-proj-787818a8-0245:
//! 1. Multi-goal portfolio non-loss across unscoped `Replace` patches.
//! 2. Chained steering protocol in `<goal-update-check>` (`judge goal:X vs new goal:Y -> checkpoint.save -> post-checkpoint append-only update_goal -> continue`).
//! 3. Runtime wiring of `GOAL_PERSISTENCE_POLICY_TABLE` into repeat-tool reminders (anti-thrash route pivot without inviting surrender).

use ha_operators::fsm::repeat_tool_guard_op::{
    evaluate_goal_persistence_policy, evaluate_repeat_tool_call_with_thresholds,
    GoalPersistenceRole, ObstacleClass, RepeatToolChain,
};
use ha_operators::goal_patch_op::{
    active_portfolio_goal_ids, fold_portfolio_goals, format_goal_update_check_block,
};
use ha_types::{GoalPatchEntry, GoalPatchMode};

#[test]
fn unscoped_replace_never_wipes_active_tagged_portfolio_goals() {
    let patches = vec![
        GoalPatchEntry {
            patch_seq: 1,
            mode: GoalPatchMode::Append,
            text: "Implement OAuth PKCE refresh".into(),
            ts: "2026-12-30T10:00:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:A".into()),
            goal_status: Some("active".into()),
            linked_task_ids: vec!["task-oauth".into()],
        },
        GoalPatchEntry {
            patch_seq: 2,
            mode: GoalPatchMode::Append,
            text: "Audit billing retry idempotency".into(),
            ts: "2026-12-30T10:05:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:B".into()),
            goal_status: Some("waiting".into()),
            linked_task_ids: vec!["task-billing".into()],
        },
        GoalPatchEntry {
            patch_seq: 3,
            mode: GoalPatchMode::Append,
            text: "Closed legacy docs cleanup".into(),
            ts: "2026-12-30T10:06:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:C".into()),
            goal_status: Some("done".into()),
            linked_task_ids: Vec::new(),
        },
        GoalPatchEntry {
            patch_seq: 4,
            mode: GoalPatchMode::Replace,
            text: "Switch current foreground focus to KV-cache audit".into(),
            ts: "2026-12-30T10:10:00Z".into(),
            delivery_event_id: None,
            goal_id: None,
            goal_status: None,
            linked_task_ids: Vec::new(),
        },
    ];

    let (global_rep, _appends, items) = fold_portfolio_goals(&patches, None);
    assert!(global_rep.is_some());
    let active_ids = active_portfolio_goal_ids(&patches);
    assert_eq!(
        active_ids,
        vec!["goal:A".to_string(), "goal:B".to_string()],
        "unscoped Replace must NEVER wipe active/waiting tagged sibling goals from portfolio ledger, got items={items:?}"
    );
}

#[test]
fn goal_update_check_enforces_multi_tag_judgment_and_chained_save_then_append_update() {
    let block = format_goal_update_check_block(Some("Root trajectory"));
    assert!(block.contains("<goal-update-check>"));
    assert!(
        block.contains("<task-portfolio-ledger>") && block.contains("goal:"),
        "goal-update-check must guide multi-tag attribution against <task-portfolio-ledger>: {block}"
    );
    assert!(
        block.contains("checkpoint.op(action=\"save\"")
            && block.contains("task.op(action=\"update_goal\""),
        "goal-update-check must chain checkpoint.op(action=\"save\") -> post-checkpoint append-only task.op(action=\"update_goal\"): {block}"
    );
}

#[test]
fn repeat_tool_reminder_wires_goal_persistence_policy_guidance() {
    let policy_row = evaluate_goal_persistence_policy(
        ObstacleClass::SameRouteRepeatedFailure,
        GoalPersistenceRole::Worker,
    );
    let mut chain = RepeatToolChain::default();
    let _ = evaluate_repeat_tool_call_with_thresholds(&mut chain, "exec_command", "{\"cmd\":\"cargo test\"}", false, 2, 4);
    let gentle = evaluate_repeat_tool_call_with_thresholds(
        &mut chain,
        "exec_command",
        "{\"cmd\":\"cargo test\"}",
        false,
        2,
        4,
    )
    .expect("gentle repeat reminder at count=2");
    assert!(
        gentle.contains(policy_row.guidance),
        "repeat-tool reminder must wire GOAL_PERSISTENCE_POLICY_TABLE guidance (`{}`), got: {gentle}",
        policy_row.guidance
    );
}
