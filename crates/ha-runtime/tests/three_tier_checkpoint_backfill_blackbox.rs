//! Blackbox regression suite for 3-tier checkpoint materialization, full-checkpoint audit
//! during auto-compaction, idempotent runtime batch backfill, Tier-2 append-only projection,
//! and multi-stage lossless folding.

use ha_operators::checkpoint_op::{
    audit_checkpoint_three_tier, collect_incomplete_three_tier_checkpoints,
    CommitCheckpointInput,
};
use ha_operators::context_op::build_live_turn_compaction_instruction_with_root_goal;
use ha_operators::fsm::repeat_tool_guard_op::{
    evaluate_unsaved_progress_pacing_hint, UnsavedProgressPacingInput, UnsavedProgressPacingState,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    CheckpointCompactionStatus, CheckpointKind, CompressedCheckpoint, ConsoleAgentRole,
    InteractiveMode,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn make_temp_dir(tag: &str) -> PathBuf {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!("ha-3tier-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    dir
}

fn mock_text_sse(text: &str, resp_id: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.output_text.delta", "delta": text }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 500, "output_tokens": 120, "total_tokens": 620 }
            }
        })
    )
}

async fn spawn_mock_server(
    handler: impl Fn(usize, &Value) -> (u16, String) + Send + Sync + 'static,
) -> (String, Arc<std::sync::Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock server");
    let addr = listener.local_addr().expect("mock addr");
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let captured_bg = Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_bg);
            let seq = Arc::clone(&seq);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    let n = match socket.read(&mut tmp).await {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]);
                let content_len = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buf.len() < header_end + content_len {
                    let n = match socket.read(&mut tmp).await {
                        Ok(n) if n > 0 => n,
                        _ => break,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body: Value = serde_json::from_slice(&buf[header_end..]).unwrap_or(Value::Null);
                captured.lock().unwrap().push(body.clone());
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                let (status, sse) = handler(idx, &body);
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), captured, handle)
}

fn runtime_with_mock(dir: PathBuf, base_url: String) -> (Arc<KernelRuntime>, String, String) {
    std::fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).expect("create ws");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("mock-model".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "ThreeTierProj").expect("create proj");
    let holder = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);
    (rt, proj.id, holder)
}

fn seed_incomplete_checkpoint(rt: &KernelRuntime, task_id: &str, idx: usize) -> String {
    let mut draft = ha_operators::checkpoint_op::prepare_checkpoint(CommitCheckpointInput {
        outcome: "continued".into(),
        summary: format!("short-{idx}"),
        turn_count: idx as u64,
        compressed: Some(CompressedCheckpoint {
            summary: format!("short-{idx}"),
            purpose: Some(format!("checkpoint")),
            process: Some("next".into()),
            result: Some(format!("LEGACY-FULL-EVIDENCE-{idx}: verified invariant and root cause")),
            key_facts: vec![format!("FACT-{idx}: exact path crates/mod_{idx}.rs:42")],
            artifacts: vec![format!("artifact-{idx}.txt")],
            file_changes: Vec::new(),
        }),
        recovery_state: None,
    });
    draft.set_title("checkpoint".into());
    draft.set_compaction_status(CheckpointCompactionStatus::Compacted);
    draft.set_tree_metadata(None, CheckpointKind::AgentSave, None, None, None);
    let saved = draft.commit(&rt.store, task_id, None).expect("commit legacy ckpt");
    saved.checkpoint_id
}

#[tokio::test]
async fn compaction_prompt_carries_full_checkpoints_and_batch_backfills_all_three_tiers() {
    let dir = make_temp_dir("compaction-backfill");
    let cid_holder: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cid_cb = Arc::clone(&cid_holder);

    let (base_url, captured, _srv) = spawn_mock_server(move |_idx, _body| {
        let ids = cid_cb.lock().unwrap().clone();
        let backfills: Vec<Value> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                json!({
                    "checkpointId": id,
                    "title": format!("完成第 {} 阶段核心核验", i + 1),
                    "summary": format!(
                        "本阶段已完成第 {} 项核心核验工作，确认关键模块 crates/mod_{}.rs:42 契约一致，并记录了全部遗留问题定位与下一步排障方向，可供后续多级折叠无损保留语义。",
                        i + 1, i + 1
                    ),
                    "detail": format!(
                        "LEGACY-FULL-EVIDENCE-{}: 完整保留原文证据、FACT-{} 与 artifact-{}.txt。",
                        i + 1, i + 1, i + 1
                    )
                })
            })
            .collect();
        let payload = json!({ "checkpointBackfills": backfills });
        (200, mock_text_sse(&payload.to_string(), "resp-backfill"))
    })
    .await;

    let (rt, proj_id, holder) = runtime_with_mock(dir, base_url);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Three tier backfill task".into(),
                directive: "Audit and repair legacy checkpoints".into(),
                project_id: Some(proj_id),
                agent_key: Some(holder),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();

    let id1 = seed_incomplete_checkpoint(&rt, &tid, 1);
    let id2 = seed_incomplete_checkpoint(&rt, &tid, 2);
    *cid_holder.lock().unwrap() = vec![id1.clone(), id2.clone()];

    // Verify live-turn compaction prompt focuses ONLY on the current checkpoint's 3 tiers
    // (does not dump historical full evidence or request batch checkpointBackfills).
    let snap_before = rt.store.rebuild_task_snapshot(&tid).expect("snap before");
    let incomplete_before = collect_incomplete_three_tier_checkpoints(&snap_before.checkpoints);
    assert_eq!(incomplete_before.len(), 2);
    let compact_prompt = build_live_turn_compaction_instruction_with_root_goal(
        "Audit and repair legacy checkpoints",
        "Check progress",
        &snap_before.checkpoints,
    );
    assert!(compact_prompt.contains("\"title\"") && compact_prompt.contains("\"summary\"") && compact_prompt.contains("\"detail\""));
    assert!(
        !compact_prompt.contains("LEGACY-FULL-EVIDENCE-1"),
        "daily compaction prompt must not dump historical full checkpoint detail"
    );
    assert!(
        !compact_prompt.contains("checkpointBackfills"),
        "daily compaction prompt must not request rewriting historical checkpoints"
    );

    // Run dry-run first: zero mutations.
    let dry = rt
        .backfill_task_three_tier_checkpoints(&tid, true)
        .await
        .expect("dry run");
    assert_eq!(dry.incomplete_before, 2);
    assert_eq!(dry.backfilled_count, 0);
    assert!(dry.dry_run);

    // Run live batch backfill: model receives full checkpoints & repairs both in one pass.
    let report = rt
        .backfill_task_three_tier_checkpoints(&tid, false)
        .await
        .expect("live backfill");
    assert_eq!(report.incomplete_before, 2);
    assert_eq!(report.backfilled_count, 2);
    assert_eq!(report.incomplete_after, 0);

    // Confirm captured request actually sent full checkpoint details to the model.
    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let req_str = reqs[0].to_string();
    assert!(req_str.contains("LEGACY-FULL-EVIDENCE-1"));
    assert!(req_str.contains("LEGACY-FULL-EVIDENCE-2"));

    // Confirm rebuilt snapshot passes 3-tier completeness audit and retains Tier 3 detail.
    let snap_after = rt.store.rebuild_task_snapshot(&tid).expect("snap after");
    for ckpt in &snap_after.checkpoints {
        let audit = audit_checkpoint_three_tier(ckpt);
        assert!(audit.is_complete, "expected complete 3-tier after backfill: {:?}", audit);
        assert!(ckpt.detail.contains("LEGACY-FULL-EVIDENCE-"));
    }

    // Confirm idempotency: second run finds 0 incomplete and makes 0 extra LLM calls.
    let second = rt
        .backfill_task_three_tier_checkpoints(&tid, false)
        .await
        .expect("second backfill");
    assert_eq!(second.incomplete_before, 0);
    assert_eq!(second.backfilled_count, 0);
    assert_eq!(reqs.len(), 1);

    // Verify failed tool calls now count toward unsaved-progress pacing (mid-task debug loops).
    let mut state = UnsavedProgressPacingState::default();
    let mut emitted = None;
    for _ in 0..5 {
        emitted = evaluate_unsaved_progress_pacing_hint(
            &mut state,
            UnsavedProgressPacingInput {
                operation: "exec_command",
                action: None,
                tool_ok: false,
                output_chars: 5_000,
                can_proactive_save: true,
                estimated_tokens: 55_000,
            },
        );
    }
    let hint = emitted.expect("failed exec_command stderr volume must trigger pacing hint");
    assert!(hint.contains("中途发现新问题"), "unexpected hint: {hint}");

    // Verify TechMaster interactive-mode footer restores 10-step dispatch reminder.
    let footer = ha_operators::fsm::repeat_tool_guard_op::format_tool_round_execution_footer_from_params(
        &ha_operators::fsm::repeat_tool_guard_op::ToolRoundFooterParams {
            slot_name: "proj-demo:explicit",
            local_rfc3339: "2026-12-30T22:00:00-08:00",
            utc_rfc3339: "2026-12-31T06:00:00Z",
            role: ConsoleAgentRole::TechMaster,
            subagent_role: None,
            is_design_agent: false,
            turn_steps_used: 12,
            swarm_slot_tag: Some("并发=0/4"),
            watermark: None,
            suggest_offset_percent: 0,
            urgent_offset_percent: 0,
            role_step_reminder_threshold: 10,
        },
    );
    assert!(footer.contains("12/10 步（已超 2 次）"), "got footer: {footer}");
    assert!(footer.contains("技术大师（TechMaster）"), "got footer: {footer}");
    assert!(footer.contains("并发=0/4"), "got footer: {footer}");
    let _ = (BTreeMap::<String, Value>::new(), InteractiveMode::TechMaster);
}

#[tokio::test]
async fn end_to_end_compaction_sends_full_checkpoints_and_backfills_before_tier2_projection() {
    let dir = make_temp_dir("auto-compact-e2e");
    let cid_holder: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cid_cb = Arc::clone(&cid_holder);

    let (base_url, captured, _srv) = spawn_mock_server(move |_idx, _body| {
        let _ = cid_cb.lock().unwrap().len();
        let payload = json!({
            "title": "自动压缩生成三段式新检查点",
            "summary": "本次自动压缩仅生成当前新检查点的三段式结构，不重写历史检查点。新阶段核心状态、已核验路径与待执行下一步已完整浓缩为自洽摘要，可供后续多轮继续推进。",
            "conclusion": "本次自动压缩已生成当前新检查点的三段式结构。",
            "detail": "NEW-CKPT-FULL-DETAIL: 完整保留本轮全部实测证据、文件路径、报错分析与后续主干目标。",
            "verifiedFacts": ["crates/ha-operators/src/checkpoint_op.rs: 3-tier audit active"],
            "artifacts": ["three_tier_backfill.rs"],
            "nextGoal": "Continue core delivery with compact Tier-2 prefix",
        });
        (200, mock_text_sse(&payload.to_string(), "resp-compact"))
    })
    .await;

    let (rt, proj_id, holder) = runtime_with_mock(dir, base_url);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Auto-compaction 3-tier audit".into(),
                directive: "Deliver 3-tier checkpoints and verify compact Tier-2 prefix".into(),
                project_id: Some(proj_id),
                agent_key: Some(holder),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();

    let id1 = seed_incomplete_checkpoint(&rt, &tid, 1);
    let id2 = seed_incomplete_checkpoint(&rt, &tid, 2);
    *cid_holder.lock().unwrap() = vec![id1.clone(), id2.clone()];

    // Trigger real semantic compaction (mock HTTP model returns 3-tier new checkpoint + batch backfills).
    let saved = rt
        .run_semantic_compaction_three_tier(&tid)
        .await
        .expect("semantic compaction succeeds");

    // 1. Model received preserved KV-Cache prefix (non-empty `tools` + `prompt_cache_key`),
    //    while the tail instruction focuses ONLY on the current checkpoint (no historical full-dump
    //    audit or `checkpointBackfills` rewrite request).
    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let tail_text = reqs[0]["input"]
        .as_array()
        .and_then(|arr| arr.last())
        .map(|m| m.to_string())
        .unwrap_or_else(|| reqs[0].to_string());
    assert!(
        !tail_text.contains("checkpointBackfills"),
        "daily semantic compaction tail must not request historical checkpointBackfills: {tail_text}"
    );
    assert!(
        !tail_text.contains("LEGACY-FULL-EVIDENCE-1"),
        "daily semantic compaction tail must not dump historical full checkpoint details"
    );
    let _ = (&id1, &id2);
    assert!(
        reqs[0]["tools"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty()),
        "semantic compaction must keep the normal tool prefix for KV-Cache reuse: {}",
        reqs[0]["tools"]
    );
    assert!(
        reqs[0]["prompt_cache_key"]
            .as_str()
            .is_some_and(|k| !k.trim().is_empty()),
        "semantic compaction must reuse prompt_cache_key for KV-Cache hits: {}",
        reqs[0]
    );

    // 2. The brand-new compacted checkpoint passes 3-tier audit and retains Tier-3 detail,
    //    while legacy checkpoints are NOT rewritten during daily compaction (`edited_count == 0`).
    let snap_after = rt.store.rebuild_task_snapshot(&tid).expect("snap after");
    assert_eq!(snap_after.checkpoints.len(), 3);
    for (checkpoint_id, marker) in [
        (&id1, "LEGACY-FULL-EVIDENCE-1"),
        (&id2, "LEGACY-FULL-EVIDENCE-2"),
        (&saved.checkpoint_id, "NEW-CKPT-FULL-DETAIL"),
    ] {
        let retained = snap_after
            .checkpoints
            .iter()
            .find(|checkpoint| &checkpoint.checkpoint_id == checkpoint_id)
            .expect("checkpoint retained in rebuilt WAL snapshot");
        assert!(retained.detail.contains(marker), "Tier-3 detail lost: {marker}");
    }
    let saved_audit = audit_checkpoint_three_tier(&saved);
    assert!(
        saved_audit.is_complete,
        "new compacted checkpoint missing tiers: {:?}",
        saved_audit.missing_tier_labels()
    );
    assert!(saved.detail.contains("NEW-CKPT-FULL-DETAIL"));
    let journal_entries = rt.store.replay(&rt.store.journal_path(&tid));
    let edited_count = journal_entries
        .iter()
        .filter(|e| e.kind == "checkpoint.edited")
        .count();
    assert_eq!(edited_count, 0, "daily compaction must not rewrite historical checkpoints");

    // 3. Rebuilt append-only context uses compact Tier-2 `<checkpoint-entry>` without duplicating
    //    4.8KB file-index dumps or `<task-target-spec>` on historical entries.
    let history_msgs = ha_operators::context_op::history::render_append_only_checkpoint_messages(
        &snap_after.checkpoints,
        snap_after.active_checkpoint_id.as_deref(),
        0,
        &journal_entries,
        &ha_operators::context_op::layers::HISTORY,
    );
    // Semantic compaction retains Tier-3 evidence in WAL/read-trace, but only the
    // post-compaction spine belongs in current model input.
    assert_eq!(history_msgs.len(), 1);
    assert!(history_msgs[0]
        .content
        .contains(&format!("<checkpoint-entry id=\"{}\"", saved.checkpoint_id)));
    assert_eq!(saved.compaction_status, CheckpointCompactionStatus::Compacted);
    for (idx, msg) in history_msgs.iter().enumerate() {
        assert!(!msg.content.contains("LEGACY-FULL-EVIDENCE-1"));
        assert!(!msg.content.contains("LEGACY-FULL-EVIDENCE-2"));
        if idx > 0 {
            assert!(
                !msg.content.contains("<task-target-spec"),
                "non-pointer <checkpoint-entry> must not duplicate <task-target-spec>: {}",
                msg.content
            );
        }
        assert!(
            msg.content.chars().count() < 2_000,
            "Tier-2 append-only entry must stay compact, got {} chars: {}",
            msg.content.chars().count(),
            msg.content
        );
    }
    // A committed boundary inside the superseded prefix must not resurrect legacy bodies.
    let superseded_boundary_msgs =
        ha_operators::context_op::history::render_append_only_checkpoint_messages(
            &snap_after.checkpoints,
            snap_after.active_checkpoint_id.as_deref(),
            1,
            &journal_entries,
            &ha_operators::context_op::layers::HISTORY,
        );
    assert_eq!(superseded_boundary_msgs, history_msgs);

    // Folding boundary=1 on the current spine turns its oldest checkpoint into a
    // Tier-1 reference header without full detail; superseded checkpoints stay in WAL.
    let current_spine = [saved.clone()];
    let folded_msgs = ha_operators::context_op::history::render_append_only_checkpoint_messages(
        &current_spine,
        Some(&saved.checkpoint_id),
        1,
        &journal_entries,
        &ha_operators::context_op::layers::HISTORY,
    );
    assert!(folded_msgs[0].content.contains("<historical-checkpoints-reference>"));
    assert!(!folded_msgs[0].content.contains("LEGACY-FULL-EVIDENCE-1"));
    assert!(!folded_msgs[0].content.contains("LEGACY-FULL-EVIDENCE-2"));
    assert!(!folded_msgs[0].content.contains("NEW-CKPT-FULL-DETAIL"));
}

#[tokio::test]
async fn batch_backfill_targets_only_online_interactive_tasks_and_chunks_large_spines() {
    let dir = make_temp_dir("online-interactive-chunked");
    let map_holder: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let map_cb = Arc::clone(&map_holder);

    let (base_url, captured, _srv) = spawn_mock_server(move |_idx, body| {
        let req_text = body.to_string();
        let ids = map_cb.lock().unwrap().clone();
        let backfills: Vec<Value> = ids
            .iter()
            .enumerate()
            .filter(|(_, id)| req_text.contains(id.as_str()))
            .map(|(i, id)| {
                json!({
                    "checkpointId": id,
                    "title": format!("在线交互补齐项 {}", i + 1),
                    "summary": format!(
                        "本段已完成第 {} 个在线交互检查点的三段式补齐，保留关键状态转移、核心结论与待办风险，可供 append-only 前缀稳定复用与后续多级无损折叠。",
                        i + 1
                    ),
                    "detail": format!(
                        "LEGACY-FULL-EVIDENCE-{}: 完整保留原始事实与产物证据。",
                        i + 1
                    )
                })
            })
            .collect();
        let payload = json!({ "checkpointBackfills": backfills });
        (200, mock_text_sse(&payload.to_string(), "resp-chunk"))
    })
    .await;

    let (rt, proj_id, implicit_holder) = runtime_with_mock(dir, base_url);
    let explicit_holder = ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);

    // 1. Online interactive root (`:explicit`, non-subagent) with 6 incomplete + 1 already-complete checkpoint.
    let explicit_online = rt
        .create_task(
            TaskCreateInput {
                title: "Online explicit root".into(),
                directive: "Keep 3-tier checkpoints healthy".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_holder.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit online task");
    let explicit_online_id = explicit_online.snapshot.task_id.clone();

    let mut incomplete_ids = Vec::new();
    for i in 1..=6 {
        incomplete_ids.push(seed_incomplete_checkpoint(&rt, &explicit_online_id, i));
    }
    *map_holder.lock().unwrap() = incomplete_ids.clone();

    let mut complete_draft = ha_operators::checkpoint_op::prepare_checkpoint(CommitCheckpointInput {
        outcome: "continued".into(),
        summary: "本检查点已包含完整三段式结构，记录了核心路径与关键验证结果，可直接用于 append-only 温区前缀并支持后续多级无损折叠而无需再次补齐。".into(),
        turn_count: 99,
        compressed: Some(CompressedCheckpoint {
            summary: "本检查点已包含完整三段式结构，记录了核心路径与关键验证结果，可直接用于 append-only 温区前缀并支持后续多级无损折叠而无需再次补齐。".into(),
            purpose: Some("已完成完整三段式存档".into()),
            process: Some("阶段已收尾".into()),
            result: Some("ALREADY-COMPLETE-DETAIL-SENTINEL: full lossless detail already stored on checkpoint".into()),
            key_facts: vec!["FACT-COMPLETE: already valid".into()],
            artifacts: vec!["complete.txt".into()],
            file_changes: Vec::new(),
        }),
        recovery_state: None,
    });
    complete_draft.set_title("已完成完整三段式存档".into());
    complete_draft.set_summary("本检查点已包含完整三段式结构，记录了核心路径与关键验证结果，可直接用于 append-only 温区前缀并支持后续多级无损折叠而无需再次补齐。".into());
    complete_draft.set_detail("ALREADY-COMPLETE-DETAIL-SENTINEL: full lossless detail already stored on checkpoint".into());
    complete_draft.set_compaction_status(CheckpointCompactionStatus::Compacted);
    complete_draft.set_tree_metadata(None, CheckpointKind::AgentSave, None, None, None);
    let complete_saved = complete_draft
        .commit(&rt.store, &explicit_online_id, None)
        .expect("commit complete ckpt");
    let snap_check = rt
        .store
        .rebuild_task_snapshot(&explicit_online_id)
        .expect("snap check");
    let complete_ckpt = snap_check
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == complete_saved.checkpoint_id)
        .expect("complete ckpt present");
    assert!(
        audit_checkpoint_three_tier(complete_ckpt).is_complete,
        "seeded complete checkpoint must pass 3-tier audit"
    );

    // 2. Online non-interactive (`:implicit`) with 2 incomplete checkpoints.
    let implicit_online = rt
        .create_task(
            TaskCreateInput {
                title: "Online implicit task".into(),
                directive: "Must be skipped by batch backfill".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_holder),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create implicit online task");
    let implicit_id = implicit_online.snapshot.task_id.clone();
    seed_incomplete_checkpoint(&rt, &implicit_id, 1);
    seed_incomplete_checkpoint(&rt, &implicit_id, 2);

    // 3. Online `:explicit` subagent (`subagent_role: Some("worker")`) with 2 incomplete checkpoints.
    let explicit_sub = rt
        .create_task(
            TaskCreateInput {
                title: "Online explicit subagent".into(),
                directive: "Subagent must be skipped".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_holder.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit subagent task");
    let sub_id = explicit_sub.snapshot.task_id.clone();
    seed_incomplete_checkpoint(&rt, &sub_id, 1);
    seed_incomplete_checkpoint(&rt, &sub_id, 2);

    // 4. Terminal (`stopped`) `:explicit` root with 2 incomplete checkpoints.
    let explicit_stopped = rt
        .create_task(
            TaskCreateInput {
                title: "Offline stopped explicit root".into(),
                directive: "Terminal task must be skipped".into(),
                project_id: Some(proj_id),
                agent_key: Some(explicit_holder),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create stopped explicit task");
    let stopped_id = explicit_stopped.snapshot.task_id.clone();
    seed_incomplete_checkpoint(&rt, &stopped_id, 1);
    seed_incomplete_checkpoint(&rt, &stopped_id, 2);
    rt.stop_task(&stopped_id, "test terminal")
        .await
        .expect("stop explicit task");
    let stopped_before = rt
        .backfill_task_three_tier_checkpoints(&stopped_id, true)
        .await
        .expect("baseline stopped")
        .incomplete_before;
    assert!(stopped_before >= 2, "stopped task must have incomplete baseline");

    // Dry-run batch scan returns ONLY the online interactive root task.
    let dry_reports = rt.backfill_all_tasks_three_tier_checkpoints(true).await;
    assert_eq!(dry_reports.len(), 1, "dry reports: {dry_reports:?}");
    assert_eq!(dry_reports[0].task_id, explicit_online_id);
    assert_eq!(dry_reports[0].incomplete_before, 6);
    assert_eq!(dry_reports[0].backfilled_count, 0);

    // Live batch backfill repairs only the online interactive root in 3 chunks (2 + 2 + 2).
    captured.lock().unwrap().clear();
    let live_reports = rt.backfill_all_tasks_three_tier_checkpoints(false).await;
    assert_eq!(live_reports.len(), 1, "live reports: {live_reports:?}");
    assert_eq!(live_reports[0].task_id, explicit_online_id);
    assert_eq!(live_reports[0].backfilled_count, 6);
    assert_eq!(live_reports[0].incomplete_after, 0);

    let reqs = captured.lock().unwrap();
    let backfill_reqs: Vec<&Value> = reqs
        .iter()
        .filter(|r| r.to_string().contains("[三段式补齐指令]"))
        .collect();
    assert_eq!(
        backfill_reqs.len(),
        3,
        "expected 6 incomplete checkpoints split into 2+2+2 backfill chunks; all captured={}",
        reqs.len()
    );
    for req in backfill_reqs {
        let req_str = req.to_string();
        assert!(
            req["tools"].as_array().is_some_and(|arr| !arr.is_empty()),
            "batch backfill must preserve tool prefix for KV-Cache reuse: {}",
            req["tools"]
        );
        assert!(
            req["prompt_cache_key"]
                .as_str()
                .is_some_and(|k| !k.trim().is_empty()),
            "batch backfill must reuse prompt_cache_key for KV-Cache hits: {req}"
        );
        assert!(
            req_str.contains("[三段式补齐指令]"),
            "batch backfill tail instruction must be appended to preserved prefix"
        );
        let tail_header = req_str
            .split("待补齐 ID：")
            .nth(1)
            .and_then(|s| s.split('）').next())
            .unwrap_or("");
        assert!(
            !tail_header.contains(&complete_saved.checkpoint_id),
            "already-complete checkpoint must not be requested for backfill: {tail_header}"
        );
    }

    // Skipped tasks received zero batch-backfill `checkpoint.edited` records
    // (immune to async `stop_task` background compaction appending its own pending checkpoint).
    for skipped_id in [&implicit_id, &sub_id, &stopped_id] {
        let entries = rt.store.replay(&rt.store.journal_path(skipped_id));
        let audit_edits = entries
            .iter()
            .filter(|e| {
                e.kind == "checkpoint.edited"
                    && e.data.get("backfillSource").and_then(|v| v.as_str())
                        == Some("three_tier_audit")
            })
            .count();
        assert_eq!(
            audit_edits, 0,
            "skipped task {skipped_id} must not be rewritten by batch backfill"
        );
    }
    let _ = stopped_before;
}
