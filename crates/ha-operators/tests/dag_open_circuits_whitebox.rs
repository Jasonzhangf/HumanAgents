//! Whitebox tests for DAG open-circuit fixes:
//! - BUG-proj-787818a8-0172: TURN_END_MANAGED_EXEC_GATE_TABLE & has_unread_managed_exec_input
//! - BUG-proj-787818a8-0173: format_live_children_digest
//! - BUG-proj-787818a8-0174: evaluate_worker_readonly_exploration_streak

use ha_operators::fsm::{
    evaluate_turn_end_managed_exec_gate, evaluate_worker_readonly_exploration_streak,
    format_live_children_digest, has_unread_managed_exec_input, ReadonlyExplorationState,
    TurnEndManagedExecGateAction, TurnEndManagedExecGateFacts,
};
use ha_types::{JournalEntry, SubagentRole, INBOX_PRESENTED};
use serde_json::json;
use std::collections::BTreeMap;

fn entry(seq: u64, kind: &str, data: serde_json::Value) -> JournalEntry {
    let map: BTreeMap<String, serde_json::Value> = data
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    JournalEntry {
        seq,
        ts: "2026-12-26T06:00:00Z".into(),
        kind: kind.into(),
        data: map,
    }
}

#[test]
fn turn_end_managed_exec_gate_covers_all_four_partitions() {
    assert_eq!(
        evaluate_turn_end_managed_exec_gate(TurnEndManagedExecGateFacts {
            outcome_is_succeeded: false,
            has_pending_managed_exec: false,
            has_unread_managed_exec_input: true,
        })
        .unwrap(),
        TurnEndManagedExecGateAction::AllowNormal
    );
    assert_eq!(
        evaluate_turn_end_managed_exec_gate(TurnEndManagedExecGateFacts {
            outcome_is_succeeded: true,
            has_pending_managed_exec: true,
            has_unread_managed_exec_input: false,
        })
        .unwrap(),
        TurnEndManagedExecGateAction::ForceWaitForRunningJob
    );
    assert_eq!(
        evaluate_turn_end_managed_exec_gate(TurnEndManagedExecGateFacts {
            outcome_is_succeeded: true,
            has_pending_managed_exec: false,
            has_unread_managed_exec_input: true,
        })
        .unwrap(),
        TurnEndManagedExecGateAction::RejectUnreadExecCompletion
    );
    assert_eq!(
        evaluate_turn_end_managed_exec_gate(TurnEndManagedExecGateFacts {
            outcome_is_succeeded: true,
            has_pending_managed_exec: false,
            has_unread_managed_exec_input: false,
        })
        .unwrap(),
        TurnEndManagedExecGateAction::AllowNormal
    );
}

#[test]
fn has_unread_managed_exec_input_respects_committed_input_cursor_and_source() {
    let only_steer = vec![entry(
        5,
        "task.input",
        json!({ "source": "steer", "text": "keep going" }),
    )];
    assert!(!has_unread_managed_exec_input(&only_steer));

    let unread_exec = vec![
        entry(2, INBOX_PRESENTED, json!({ "taskInputSeq": 2 })),
        entry(5, "task.input", json!({ "source": "managed_exec", "text": "done" })),
    ];
    assert!(has_unread_managed_exec_input(&unread_exec));

    let read_exec = vec![
        entry(2, INBOX_PRESENTED, json!({ "taskInputSeq": 2 })),
        entry(5, "task.input", json!({ "source": "managed_exec", "text": "done" })),
        entry(6, INBOX_PRESENTED, json!({ "taskInputSeq": 5 })),
    ];
    assert!(!has_unread_managed_exec_input(&read_exec));
}

#[test]
fn live_children_digest_is_empty_none_and_capped_at_eight() {
    assert_eq!(format_live_children_digest(&[]), None);

    let two = vec![
        ("task-a".into(), "running".into(), "Fix A".into()),
        ("task-b".into(), "queued".into(), "Fix B".into()),
    ];
    let digest = format_live_children_digest(&two).expect("non-empty digest");
    assert!(digest.contains("<live-children count=\"2\">"));
    assert!(digest.contains("task-a [running] Fix A"));
    assert!(digest.contains("task-b [queued] Fix B"));

    let ten: Vec<(String, String, String)> = (0..10)
        .map(|i| (format!("task-{i}"), "running".into(), format!("Slice {i}")))
        .collect();
    let capped = format_live_children_digest(&ten).expect("capped digest");
    assert!(capped.contains("count=\"10\""));
    assert!(capped.contains("task-7 [running] Slice 7"));
    assert!(!capped.contains("task-8 [running] Slice 8"));
    assert!(capped.contains("另有 2 个在途子任务"));
}

#[test]
fn worker_readonly_exploration_streak_triggers_and_resets_only_for_workers() {
    // Non-worker roles are never reminded.
    for role in [None, Some(SubagentRole::Reviewer), Some(SubagentRole::Auditor)] {
        let mut st = ReadonlyExplorationState::default();
        for _ in 0..25 {
            assert_eq!(
                evaluate_worker_readonly_exploration_streak(&mut st, role, false, "exec_command", true),
                None
            );
        }
    }

    // Worker hits reminders at 10, 16, 22; none in between.
    let mut st = ReadonlyExplorationState::default();
    let mut fired = Vec::new();
    for step in 1..=25u32 {
        if let Some(msg) = evaluate_worker_readonly_exploration_streak(
            &mut st,
            Some(SubagentRole::Worker),
            false,
            "exec_command",
            true,
        ) {
            fired.push((step, msg));
        }
    }
    let fired_steps: Vec<u32> = fired.iter().map(|(s, _)| *s).collect();
    assert_eq!(fired_steps, vec![10, 16, 22]);
    assert!(fired[0].1.contains("探索收敛提醒"));
    assert!(fired[1].1.contains("探索收敛提醒"));
    assert!(fired[1].1.contains("请核对当前搜索是否仍在推进核心主目标"));

    // Successful write silences future exploration reminders.
    let mut st2 = ReadonlyExplorationState::default();
    for _ in 0..9 {
        assert!(evaluate_worker_readonly_exploration_streak(
            &mut st2,
            Some(SubagentRole::Worker),
            false,
            "read_file",
            true
        )
        .is_none());
    }
    assert!(evaluate_worker_readonly_exploration_streak(
        &mut st2,
        Some(SubagentRole::Worker),
        false,
        "edit_file",
        true
    )
    .is_none());
    assert!(st2.has_any_write);
    for _ in 0..25 {
        assert!(evaluate_worker_readonly_exploration_streak(
            &mut st2,
            Some(SubagentRole::Worker),
            false,
            "read_file",
            true
        )
        .is_none());
    }
}
