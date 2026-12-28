use ha_runtime::ReviewReturnReportInput;
use ha_operators::task_ops::{task_handoff_op, TaskCreateInput};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ApprovalChannel, KernelError, SubagentRole, TaskStage};
use std::path::PathBuf;

fn temp_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ha-bug-0018-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create test data root");
    dir
}

fn runtime(label: &str) -> (std::sync::Arc<KernelRuntime>, PathBuf) {
    let dir = temp_root(label);
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

fn assert_no_success_or_review_wakeup(events: &[ha_types::SseFrame]) {
    for event in events {
        assert_ne!(event.kind, "task.review_wakeup", "unexpected review wake event");
        if event.kind == "task.updated" {
            let payload: serde_json::Value = serde_json::from_slice(&event.json_bytes)
                .expect("task.updated frame is valid JSON");
            assert_ne!(payload["data"]["decision"], "approved", "approval was broadcast");
            assert_ne!(payload["data"]["closed"], true, "closed task was broadcast");
        }
    }
}

#[tokio::test]
async fn approval_epoch_conflict_has_no_success_close_queue_or_wakeup_side_effects() {
    let (rt, dir) = runtime("approval");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "BUG-0018 approval CAS conflict".into(),
                directive: "Wait for approval".into(),
                project_id: Some("bug0018".into()),
                creator_id: Some("bug0018:explicit".into()),
                initial_owner: Some("bug0018:implicit".into()),
                agent_key: Some("bug0018:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let task_id = task.snapshot.task_id.clone();
    rt.escalate_task_blocked(
        &task_id,
        ha_types::ApprovalKind::Permission,
        "Approval CAS regression fixture",
        "bug0018:implicit",
    )
    .expect("create pending approval");
    let cached_epoch = rt.get_task(&task_id).expect("cached approval task").snapshot.owner_epoch;

    // Persist a competing owner-epoch transition without refreshing the runtime cache. Approval
    // then reaches the real CAS boundary with its admitted epoch and must return the conflict.
    task_handoff_op(
        &rt.store,
        &task_id,
        "bug0018:implicit",
        "bug0018:explicit",
        cached_epoch,
        TaskStage::WaitingUser,
        Some("force BUG-0018 CAS conflict"),
        None,
    )
    .expect("persist competing owner epoch");
    let persisted_epoch = rt.store.rebuild_task_snapshot(&task_id).unwrap().owner_epoch;
    assert_eq!(persisted_epoch, cached_epoch + 1, "fixture must advance owner_epoch");

    let mut events = rt.subscribe_events();
    let sequence_before = rt.sse_latest_seq();
    let journal_before = rt.store.replay(&rt.store.journal_path(&task_id)).len();
    let task_ids_before: std::collections::BTreeSet<_> = rt
        .list_tasks(None)
        .into_iter()
        .map(|projected| projected.snapshot.task_id)
        .collect();
    assert!(
        task_ids_before.contains(&task_id),
        "CAS target must be present by exact task identity"
    );
    // The escalation fixture legitimately parks a wake relay for the approver, so side-effect
    // checks compare against this pre-CAS baseline instead of an absolute task count.
    let persisted_before = rt
        .store
        .rebuild_task_snapshot(&task_id)
        .expect("persisted CAS target before approval");
    let busy_before = rt.is_agent_busy("bug0018:explicit");
    let result = rt
        .resolve_task_approval_decision(
            &task_id,
            "approve",
            "bug0018:explicit",
            Some("approve must fail closed"),
            ApprovalChannel::Human,
        )
        .await;
    assert!(
        matches!(result, Err(KernelError::CasConflict { expected, actual, .. }) if expected == cached_epoch && actual == persisted_epoch),
        "approval must return its explicit owner_epoch CAS conflict"
    );

    let emitted: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert_no_success_or_review_wakeup(&emitted);
    assert_eq!(rt.sse_latest_seq(), sequence_before, "CAS failure must emit no SSE event");
    let journal_after = rt.store.replay(&rt.store.journal_path(&task_id));
    assert_eq!(journal_after.len(), journal_before, "CAS failure must append no journal events");
    assert!(
        !journal_after.iter().any(|entry| matches!(entry.kind.as_str(), "task.queued" | "task.review_wakeup")),
        "CAS failure must not enqueue or persist a review wake"
    );
    let task_ids_after: std::collections::BTreeSet<_> = rt
        .list_tasks(None)
        .into_iter()
        .map(|projected| projected.snapshot.task_id)
        .collect();
    assert_eq!(
        task_ids_after, task_ids_before,
        "CAS failure must not create a wakeup relay task"
    );
    assert_eq!(
        task_ids_after.iter().filter(|id| *id == &task_id).count(),
        1,
        "CAS target identity must appear exactly once"
    );
    let persisted_after = rt
        .store
        .rebuild_task_snapshot(&task_id)
        .expect("persisted CAS target after approval");
    assert_eq!(
        persisted_after.owner_epoch, persisted_epoch,
        "CAS failure must not advance the persisted owner epoch"
    );
    assert_eq!(
        persisted_after.stage, persisted_before.stage,
        "CAS failure must not advance the approval stage"
    );
    assert_eq!(
        persisted_after.status, persisted_before.status,
        "CAS failure must not requeue the approval target"
    );
    assert_eq!(
        persisted_after.current_owner, persisted_before.current_owner,
        "CAS failure must not hand the approval target to a new owner"
    );
    assert_eq!(
        rt.is_agent_busy("bug0018:explicit"),
        busy_before,
        "CAS failure must not enqueue or wake the explicit approval holder a second time"
    );

    std::fs::remove_dir_all(dir).expect("remove test data root");
}

#[test]
fn review_return_epoch_conflict_has_no_review_wakeup_or_delivery_side_effects() {
    let (rt, dir) = runtime("review-return");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "BUG-0018 review CAS conflict".into(),
                directive: "Return review result".into(),
                project_id: Some("bug0018-review".into()),
                creator_id: Some("bug0018-review:implicit".into()),
                initial_owner: Some("bug0018-review:implicit".into()),
                agent_key: Some("bug0018-review:implicit".into()),
                subagent_role: Some(SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create reviewer task");
    let task_id = task.snapshot.task_id.clone();
    let cached_epoch = task.snapshot.owner_epoch;
    task_handoff_op(
        &rt.store,
        &task_id,
        "bug0018-review:implicit",
        "bug0018-review:explicit",
        cached_epoch,
        TaskStage::WaitingUser,
        Some("force BUG-0018 review return CAS conflict"),
        None,
    )
    .expect("persist competing review owner epoch");
    let persisted_epoch = rt.store.rebuild_task_snapshot(&task_id).unwrap().owner_epoch;
    assert_eq!(persisted_epoch, cached_epoch + 1, "fixture must advance owner_epoch");

    let mut events = rt.subscribe_events();
    let sequence_before = rt.sse_latest_seq();
    let journal_before = rt.store.replay(&rt.store.journal_path(&task_id)).len();
    let task_ids_before: std::collections::BTreeSet<_> = rt
        .list_tasks(None)
        .into_iter()
        .map(|projected| projected.snapshot.task_id)
        .collect();
    assert!(
        task_ids_before.contains(&task_id),
        "CAS target must be present by exact task identity"
    );
    let persisted_before = rt
        .store
        .rebuild_task_snapshot(&task_id)
        .expect("persisted CAS target before review return");
    let busy_before = rt.is_agent_busy("bug0018-review:explicit");
    let result = rt.try_return_ownership_to_creator_with_report(ReviewReturnReportInput { task_id: &task_id, snap: &task.snapshot, holder: "bug0018-review:implicit", outcome: "succeeded", explicit_verdict: None, summary_note: "review result must not publish after a stale owner epoch", report_path: None, reviewed_delivery_version: None });
    assert!(
        matches!(result, Err(KernelError::CasConflict { expected, actual, .. }) if expected == cached_epoch && actual == persisted_epoch),
        "review return must return its explicit owner_epoch CAS conflict"
    );

    let emitted: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert_no_success_or_review_wakeup(&emitted);
    assert_eq!(rt.sse_latest_seq(), sequence_before, "CAS failure must emit no SSE event");
    let journal_after = rt.store.replay(&rt.store.journal_path(&task_id));
    assert_eq!(journal_after.len(), journal_before, "CAS failure must append no journal events");
    assert!(
        !journal_after.iter().any(|entry| matches!(entry.kind.as_str(), "task.queued" | "task.review_wakeup" | "task.input")),
        "CAS failure must not enqueue, persist a review wake, or deliver input"
    );
    let task_ids_after: std::collections::BTreeSet<_> = rt
        .list_tasks(None)
        .into_iter()
        .map(|projected| projected.snapshot.task_id)
        .collect();
    assert_eq!(
        task_ids_after, task_ids_before,
        "CAS failure must not create a wakeup relay task"
    );
    assert_eq!(
        task_ids_after.iter().filter(|id| *id == &task_id).count(),
        1,
        "CAS target identity must appear exactly once"
    );
    let persisted_after = rt
        .store
        .rebuild_task_snapshot(&task_id)
        .expect("persisted CAS target after review return");
    assert_eq!(
        persisted_after.owner_epoch, persisted_epoch,
        "CAS failure must not advance the persisted owner epoch"
    );
    assert_eq!(
        persisted_after.stage, persisted_before.stage,
        "CAS failure must not advance the review stage"
    );
    assert_eq!(
        persisted_after.status, persisted_before.status,
        "CAS failure must not requeue the review target"
    );
    assert_eq!(
        persisted_after.current_owner, persisted_before.current_owner,
        "CAS failure must not hand the review target to a new owner"
    );
    assert_eq!(
        rt.is_agent_busy("bug0018-review:explicit"),
        busy_before,
        "CAS failure must not enqueue or wake the review recipient a second time"
    );

    std::fs::remove_dir_all(dir).expect("remove test data root");
}

#[tokio::test]
async fn midturn_task_input_epoch_advance_allows_same_owner_turn_end() {
    let (rt, dir) = runtime("midturn-input-cas");
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "explicit mid-turn input".into(),
                directive: "initial".into(),
                project_id: Some("proj-midturn".into()),
                creator_id: Some("human".into()),
                initial_owner: Some("proj-midturn:explicit".into()),
                agent_key: Some("proj-midturn:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit task");
    let task_id = created.snapshot.task_id.clone();

    let running_snap = rt
        .store
        .with_task_journal(&task_id, |journal| {
            journal
                .append(
                    &journal.journal_path(&task_id),
                    "task.started",
                    std::collections::BTreeMap::from([(
                        "holder".into(),
                        serde_json::json!("proj-midturn:explicit"),
                    )]),
                )
                .expect("append task.started");
            let started = journal.rebuild_task_snapshot(&task_id).expect("started");
            Ok::<_, KernelError>(started)
        })
        .expect("with_task_journal")
        .expect("started result");
    let base_epoch = running_snap.owner_epoch;

    for idx in 1..=2u64 {
        let expect_ep = base_epoch + idx - 1;
        rt.store
            .cas_task_transition(&task_id, expect_ep, "task.input", |_, _| {
                std::collections::BTreeMap::from([
                    ("rawUserText".into(), serde_json::json!(format!("follow-up-{idx}"))),
                    ("isHumanOrigin".into(), serde_json::json!(false)),
                ])
            })
            .expect("append mid-turn task.input");
    }

    let advanced = rt
        .store
        .rebuild_task_snapshot(&task_id)
        .expect("rebuilt advanced snapshot");
    assert_eq!(advanced.owner_epoch, base_epoch + 2);
    assert_eq!(advanced.status, ha_types::TaskStatus::Running);

    let journal_entries = rt.store.replay(&rt.store.journal_path(&task_id));
    assert!(
        ha_operators::cache_slot_op::is_midturn_input_only_epoch_advance(
            &running_snap,
            &advanced,
            &journal_entries,
        ),
        "mid-turn task.input-only advance must pass fail-closed predicate"
    );

    let turn_end_call = ha_types::ToolCall {
        call_id: "call-turn-end-midturn".into(),
        name: "turn.end".into(),
        arguments: std::collections::BTreeMap::from([
            ("outcome".into(), serde_json::json!("succeeded")),
            ("summary".into(), serde_json::json!("done after mid-turn input")),
            ("userSummary".into(), serde_json::json!("已收到并将在下一轮处理")),
            ("deliveryOutcome".into(), serde_json::json!("handed_off")),
        ]),
    };
    let turn_end_res = rt
        .handle_kernel_tool(
            &task_id,
            &running_snap,
            "proj-midturn:explicit",
            &turn_end_call,
            &[],
        )
        .await
        .expect("turn.end must be handled");
    assert!(
        turn_end_res.ok,
        "real turn.end dispatch must succeed across mid-turn task.input-only epoch advance, got: {:?}",
        turn_end_res.output
    );

    std::fs::remove_dir_all(dir).expect("remove test data root");
}
