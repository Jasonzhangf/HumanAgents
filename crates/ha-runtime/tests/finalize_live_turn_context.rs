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
