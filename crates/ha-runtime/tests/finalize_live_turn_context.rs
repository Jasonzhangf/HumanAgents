use ha_runtime::{CreateTrustLevel, KernelRuntime, LiveTurnContext};
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-finalize-ctx-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn make_sample_live_ctx(holder: &str, ckpt_count: usize) -> LiveTurnContext {
    LiveTurnContext::sample_for_test(
        holder,
        ckpt_count,
        vec![ha_types::ModelMessage {
            role: ha_types::MessageRole::User,
            content: "huge raw tool output placeholder".to_string(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
    )
}

#[tokio::test]
async fn shared_main_task_close_clears_live_turn_context_and_usage() {
    let (rt, dir) = make_temp_runtime("close");
    let agent_key = "proj-ctx:explicit";
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "main chat".into(),
                directive: "hello".into(),
                project_id: Some("proj-ctx".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let ctx = make_sample_live_ctx(agent_key, 0);
    rt.save_live_turn_context(&tid, ctx.clone());
    rt.set_latest_task_usage_input_tokens_for_test(&tid, agent_key, 201_200);
    assert!(rt.has_live_turn_context(&tid));

    ha_operators::task_ops::task_close_op(
        &rt.store,
        &tid,
        agent_key,
        &[
            ha_types::TaskAuthorityRole::Executor,
            ha_types::TaskAuthorityRole::Creator,
        ],
        "succeeded",
        Some("done"),
    )
    .unwrap();

    rt.finalize_turn(&tid, Some(ctx));
    assert!(!rt.has_live_turn_context(&tid));
    assert!(!rt.live_turn_context_path(&tid).is_file());
    assert_eq!(rt.latest_task_usage_input_tokens(&tid, agent_key), None);
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn shared_main_turn_end_with_new_checkpoint_clears_live_turn_context_and_usage() {
    let (rt, dir) = make_temp_runtime("turn-end-ckpt");
    let agent_key = "proj-ctx:explicit";
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "main chat".into(),
                directive: "do work".into(),
                project_id: Some("proj-ctx".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let ctx = make_sample_live_ctx(agent_key, 0);
    rt.save_live_turn_context(&tid, ctx.clone());
    rt.set_latest_task_usage_input_tokens_for_test(&tid, agent_key, 201_200);

    ha_operators::checkpoint_op::commit_checkpoint(
        &rt.store,
        &tid,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".to_string(),
            summary: "folded summary".to_string(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .unwrap();

    rt.finalize_turn(&tid, Some(ctx));
    assert!(!rt.has_live_turn_context(&tid));
    assert!(!rt.live_turn_context_path(&tid).is_file());
    assert_eq!(rt.latest_task_usage_input_tokens(&tid, agent_key), None);
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn mid_turn_pause_without_new_checkpoint_retains_live_turn_context() {
    let (rt, dir) = make_temp_runtime("mid-turn-pause");
    let agent_key = "proj-ctx:explicit";
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "main chat".into(),
                directive: "working".into(),
                project_id: Some("proj-ctx".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let ctx = make_sample_live_ctx(agent_key, 0);
    rt.set_latest_task_usage_input_tokens_for_test(&tid, agent_key, 42_000);

    rt.finalize_turn(&tid, Some(ctx));
    assert!(rt.has_live_turn_context(&tid));
    assert!(rt.live_turn_context_path(&tid).is_file());
    assert_eq!(
        rt.latest_task_usage_input_tokens(&tid, agent_key),
        Some(42_000)
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn shared_main_turn_end_below_watermark_retains_live_turn_context() {
    let (rt, dir) = make_temp_runtime("turn-end-below-wm");
    let agent_key = "proj-ctx:explicit";
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "main chat".into(),
                directive: "do small work".into(),
                project_id: Some("proj-ctx".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let ctx = make_sample_live_ctx(agent_key, 0);
    rt.save_live_turn_context(&tid, ctx.clone());
    rt.set_latest_task_usage_input_tokens_for_test(&tid, agent_key, 32_000);

    ha_operators::checkpoint_op::commit_checkpoint(
        &rt.store,
        &tid,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".to_string(),
            summary: "folded summary below watermark".to_string(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .unwrap();

    rt.finalize_turn(&tid, Some(ctx));
    assert!(
        rt.has_live_turn_context(&tid),
        "non-terminal turn.end below 45% context watermark must keep warm LiveTurnContext"
    );
    assert!(rt.live_turn_context_path(&tid).is_file());
    assert_eq!(
        rt.latest_task_usage_input_tokens(&tid, agent_key),
        Some(32_000)
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn clear_live_turn_context_does_not_resurrect_stale_usage_from_disk_ledger() {
    let (rt, dir) = make_temp_runtime("no-disk-resurrect");
    let agent_key = "proj-ctx:explicit";
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "disk ledger reset".into(),
                directive: "do work".into(),
                project_id: Some("proj-ctx".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let ctx = make_sample_live_ctx(agent_key, 0);
    rt.save_live_turn_context(&tid, ctx.clone());

    let mk_rec = |in_tok: u64, ts_ms: i64| ha_operators::stats_op::UsageLedgerRecord {
        ts: chrono::DateTime::from_timestamp_millis(ts_ms)
            .unwrap()
            .to_rfc3339(),
        ts_ms,
        provider_id: "rcc-10000".into(),
        key_id: "no-key".into(),
        model: "omlx.DeepSeek-V4.1-Flash".into(),
        project_id: "proj-ctx".into(),
        agent_key: agent_key.into(),
        agent_category: "main".into(),
        work_role: "explicit".into(),
        task_id: Some(tid.clone()),
        ok: true,
        error_code: None,
        input_tokens: in_tok,
        output_tokens: 500,
        cached_input_tokens: 0,
        total_tokens: in_tok + 500,
        latency_ms: 100,
        cache_slot: None,
        sticky_turn_state_hit: None,
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    rt.record_model_usage(&mk_rec(334_302, now_ms - 1_000));
    assert_eq!(
        rt.latest_task_usage_input_tokens(&tid, agent_key),
        Some(334_302)
    );

    ha_operators::task_ops::task_close_op(
        &rt.store,
        &tid,
        agent_key,
        &[
            ha_types::TaskAuthorityRole::Executor,
            ha_types::TaskAuthorityRole::Creator,
        ],
        "succeeded",
        Some("done"),
    )
    .unwrap();
    rt.finalize_turn(&tid, Some(ctx));

    assert_eq!(
        rt.latest_task_usage_input_tokens(&tid, agent_key),
        None,
        "clear_live_turn_context must not resurrect stale pre-reset input_tokens from usage.jsonl"
    );

    rt.record_model_usage(&mk_rec(37_000, now_ms + 1_000));
    assert_eq!(
        rt.latest_task_usage_input_tokens(&tid, agent_key),
        Some(37_000)
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn auxiliary_compaction_usage_does_not_overwrite_live_context_tokens() {
    let (rt, dir) = make_temp_runtime("aux-usage-isolation");
    let agent_key = "proj-ctx:explicit";
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "aux usage isolation".into(),
                directive: "do work".into(),
                project_id: Some("proj-ctx".into()),
                creator_id: Some(agent_key.into()),
                initial_owner: Some(agent_key.into()),
                agent_key: Some(agent_key.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mk_rec = |in_tok: u64, ts_ms: i64| ha_operators::stats_op::UsageLedgerRecord {
        ts: chrono::DateTime::from_timestamp_millis(ts_ms)
            .unwrap()
            .to_rfc3339(),
        ts_ms,
        provider_id: "rcc-10000".into(),
        key_id: "no-key".into(),
        model: "omlx.DeepSeek-V4.1-Flash".into(),
        project_id: "proj-ctx".into(),
        agent_key: agent_key.into(),
        agent_category: "main".into(),
        work_role: "explicit".into(),
        task_id: Some(tid.clone()),
        ok: true,
        error_code: None,
        input_tokens: in_tok,
        output_tokens: 500,
        cached_input_tokens: 0,
        total_tokens: in_tok + 500,
        latency_ms: 100,
        cache_slot: None,
        sticky_turn_state_hit: None,
    };

    rt.record_model_usage(&mk_rec(120_000, now_ms));
    rt.record_model_usage_for_context(&mk_rec(334_302, now_ms + 100), false);

    assert_eq!(
        rt.latest_task_usage_input_tokens(&tid, agent_key),
        Some(120_000),
        "auxiliary compaction call must not overwrite live context token cache"
    );
    let task_stats = rt
        .get_task(&tid)
        .expect("task exists")
        .live_stats;
    assert_eq!(task_stats.input_tokens, 454_302);
    assert_eq!(task_stats.model_calls, 2);
    assert_eq!(task_stats.last_request_input_tokens, 120_000);
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn reject_and_close_task_reconciles_open_plan_steps() {
    let (rt, dir) = make_temp_runtime("reject-plan");
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "subtask reject plan".into(),
                directive: "do subtask".into(),
                project_id: Some("proj-plan".into()),
                creator_id: Some("proj-plan:explicit".into()),
                initial_owner: Some("proj-plan:worker".into()),
                agent_key: Some("proj-plan:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    rt.update_task_plan_steps(
        &tid,
        vec![
            ha_types::PlanStep {
                id: "s1".into(),
                title: "done step".into(),
                status: ha_types::PlanStepStatus::Done,
                previous_title: None,
            },
            ha_types::PlanStep {
                id: "s2".into(),
                title: "active step".into(),
                status: ha_types::PlanStepStatus::InProgress,
                previous_title: None,
            },
            ha_types::PlanStep {
                id: "s3".into(),
                title: "pending step".into(),
                status: ha_types::PlanStepStatus::Pending,
                previous_title: None,
            },
        ],
    )
    .unwrap();
    rt.escalate_task_blocked(
        &tid,
        ha_types::ApprovalKind::Feedback,
        "confirm reject",
        "proj-plan:worker",
    )
    .unwrap();
    rt.resolve_task_approval_decision(
        &tid,
        "reject",
        "proj-plan:explicit",
        Some("rejected by manager"),
        ha_types::ApprovalChannel::Human,
    )
    .await
    .unwrap();

    let after = rt.get_task(&tid).expect("task exists");
    assert_eq!(after.snapshot.status, ha_types::TaskStatus::Failed);
    let statuses: Vec<_> = after.snapshot.plan_steps.iter().map(|s| s.status).collect();
    assert_eq!(
        statuses,
        vec![
            ha_types::PlanStepStatus::Done,
            ha_types::PlanStepStatus::Skipped,
            ha_types::PlanStepStatus::Skipped,
        ],
        "RejectAndCloseTask must reconcile open plan steps to Skipped"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn finalize_turn_reconciles_open_plan_steps_on_terminal_failure() {
    let (rt, dir) = make_temp_runtime("finalize-plan");
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "finalize plan".into(),
                directive: "do work".into(),
                project_id: Some("proj-plan".into()),
                creator_id: Some("proj-plan:explicit".into()),
                initial_owner: Some("proj-plan:worker".into()),
                agent_key: Some("proj-plan:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    rt.update_task_plan_steps(
        &tid,
        vec![
            ha_types::PlanStep {
                id: "s1".into(),
                title: "active step".into(),
                status: ha_types::PlanStepStatus::InProgress,
                previous_title: None,
            },
            ha_types::PlanStep {
                id: "s2".into(),
                title: "edited step".into(),
                status: ha_types::PlanStepStatus::Edited,
                previous_title: None,
            },
        ],
    )
    .unwrap();

    let mut fm = std::collections::BTreeMap::new();
    fm.insert("code".into(), serde_json::json!("terminal_test_failure"));
    fm.insert("message".into(), serde_json::json!("failed directly"));
    fm.insert("retryable".into(), serde_json::json!(false));
    fm.insert("recoveryClass".into(), serde_json::json!("terminal_logic"));
    rt.store
        .append(&rt.store.journal_path(&tid), "task.failed", fm)
        .unwrap();

    rt.finalize_turn(&tid, None);

    let after = rt.store.rebuild_task_snapshot(&tid).expect("snapshot");
    let statuses: Vec<_> = after.plan_steps.iter().map(|s| s.status).collect();
    assert_eq!(
        statuses,
        vec![
            ha_types::PlanStepStatus::Skipped,
            ha_types::PlanStepStatus::Skipped,
        ],
        "finalize_turn must reconcile open plan steps when task ends terminally"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn update_task_plan_steps_is_non_blocking_noop_on_closed_or_failed_task() {
    let (rt, dir) = make_temp_runtime("late-plan");
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "closed task".into(),
                directive: "do work".into(),
                project_id: Some("proj-plan".into()),
                creator_id: Some("proj-plan:explicit".into()),
                initial_owner: Some("proj-plan:explicit".into()),
                agent_key: Some("proj-plan:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    ha_operators::task_ops::task_close_op(
        &rt.store,
        &tid,
        "proj-plan:explicit",
        &[
            ha_types::TaskAuthorityRole::Executor,
            ha_types::TaskAuthorityRole::Creator,
        ],
        "stopped",
        Some("stopped"),
    )
    .unwrap();
    rt.finalize_turn(&tid, None);

    let res = rt.update_task_plan_steps(
        &tid,
        vec![ha_types::PlanStep {
            id: "late".into(),
            title: "stale step".into(),
            status: ha_types::PlanStepStatus::InProgress,
            previous_title: None,
        }],
    );
    assert!(
        res.is_ok(),
        "late plan.update on closed/stopped task must be a non-blocking no-op, not a rigid error: {:?}",
        res.err()
    );
    let after = rt.store.rebuild_task_snapshot(&tid).expect("snapshot");
    assert!(
        after.plan_steps.is_empty(),
        "non-blocking late plan.update must not resurrect stale plan steps on a closed task"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn boot_recovery_reconciles_existing_terminal_task_open_plan_steps() {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!("ha-boot-plan-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));

    let rt_seed = KernelRuntime::new(cfg.clone(), false);
    let created = rt_seed
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "already closed with open plan".into(),
                directive: "do work".into(),
                project_id: Some("proj-boot-plan".into()),
                creator_id: Some("proj-boot-plan:explicit".into()),
                initial_owner: Some("proj-boot-plan:worker".into()),
                agent_key: Some("proj-boot-plan:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id;
    let jpath = rt_seed.store.journal_path(&tid);
    rt_seed
        .store
        .append(
            &jpath,
            "task.closed",
            std::collections::BTreeMap::from([
                ("outcome".into(), serde_json::json!("failed")),
                ("actor".into(), serde_json::json!("admin")),
            ]),
        )
        .unwrap();
    rt_seed
        .store
        .append(
            &jpath,
            "task.plan_updated",
            std::collections::BTreeMap::from([(
                "steps".into(),
                serde_json::json!([
                    { "id": "s1", "title": "active", "status": "in_progress" },
                    { "id": "s2", "title": "pending", "status": "pending" }
                ]),
            )]),
        )
        .unwrap();
    let journal_len_before = rt_seed.store.replay(&jpath).len();
    drop(rt_seed);

    let rt_boot = KernelRuntime::new(cfg, false);
    let after = rt_boot.get_task(&tid).expect("task exists after boot");
    assert!(
        after.snapshot.plan_steps.is_empty(),
        "single-owner WAL fold must ignore late task.plan_updated after task.closed instead of resurrecting open steps: {:?}",
        after.snapshot.plan_steps
    );
    let journal_len_after = rt_boot.store.replay(&rt_boot.store.journal_path(&tid)).len();
    assert_eq!(
        journal_len_after, journal_len_before,
        "single-owner WAL fold must self-heal terminal plan steps without appending synthetic task.plan_updated entries"
    );
    drop(std::fs::remove_dir_all(&dir));
}
