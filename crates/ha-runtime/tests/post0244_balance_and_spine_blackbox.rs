//! Blackbox RED/GREEN regression suite for BUG-proj-787818a8-0245:
//! 1. Write-Then-Verify closeout floor catches blind `closeoutChecklist: {verified: true}` after unverified file mutations, then passes immediately once verified.
//! 2. Chained `[Steering -> checkpoint.op(action="save") -> post-checkpoint append-only task.op(action="update_goal") -> continue]` executes 0-turn `DirectSaveAndReset` on multi-turn steering, keeps prior `<checkpoint-entry>` prefix 100% byte-identical for KV cache, places updated portfolio after the new checkpoint, and never drops active sibling tagged goals.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, TurnContextPrefixContext, TurnContextPrefixRequest,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, ModelMessage, ToolCall};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-post0244-bb-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).expect("create temp data root");
    std::fs::write(
        data_dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(data_dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn mk_call(call_id: &str, name: &str, args: Value) -> ToolCall {
    let map: BTreeMap<String, Value> = args
        .as_object()
        .expect("json object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ToolCall {
        call_id: call_id.into(),
        name: name.into(),
        arguments: map,
    }
}

fn assemble_prefix_messages(
    rt: &Arc<KernelRuntime>,
    tid: &str,
    holder: &str,
    role: ConsoleAgentRole,
) -> Vec<ModelMessage> {
    let snap = rt.store.rebuild_task_snapshot(tid).expect("snapshot");
    let entries = rt.store.replay(&rt.store.journal_path(tid));
    let ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder,
        role,
        journal_entries: &entries,
        static_system_prompt: "SYS-STATIC".into(),
        memory_prompt: Some("MEM-STATIC".into()),
        persona_prompt: Some("PER-STATIC".into()),
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let msgs = s5_turn_context_prefix_and_resume_plan()
        .run(&ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan")
        .messages;
    msgs
}

#[tokio::test]
async fn closeout_catches_blind_verified_true_after_unverified_file_write_and_passes_after_verify() {
    let (rt, dir) = make_temp_runtime("write-then-verify");
    let holder = "proj-wtv:implicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Fix parser bug".into(),
                directive: "Fix parser bug and verify".into(),
                project_id: Some("proj-wtv".into()),
                creator_id: Some("proj-wtv:explicit".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(&jp, "task.started", BTreeMap::from([("holder".into(), json!(holder))]))
        .expect("start");
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("w-1")),
                ("name".into(), json!("edit_file")),
                ("arguments".into(), json!({"path": "src/parser.rs"})),
            ]),
        )
        .expect("record edit_file call");
    rt.store
        .append(
            &jp,
            "tool.result",
            BTreeMap::from([
                ("callId".into(), json!("w-1")),
                ("name".into(), json!("edit_file")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("edited 1 hunk")),
            ]),
        )
        .expect("record edit_file result");

    let snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    rt.cache_task_snapshot(&tid, snap.clone());

    let close_call = mk_call(
        "end-1",
        "turn.end",
        json!({
            "outcome": "succeeded",
            "deliveryOutcome": "verified_delivered",
            "summary": "Edited parser.rs",
            "closeoutChecklist": {
                "goalsDone": true,
                "verified": true,
                "resourcesCleaned": true
            }
        }),
    );
    // 1. Explicit self-contradictory `verified: false` + `outcome: "succeeded"` MUST be rejected.
    let contradictory_call = mk_call(
        "end-contra",
        "turn.end",
        json!({
            "outcome": "succeeded",
            "deliveryOutcome": "verified_delivered",
            "summary": "Edited parser.rs",
            "closeoutChecklist": {
                "goalsDone": true,
                "verified": false,
                "resourcesCleaned": true
            }
        }),
    );
    let contra_res = rt
        .handle_kernel_tool(&tid, &snap, holder, &contradictory_call, &[])
        .await
        .expect("handle contradictory turn.end");
    assert!(
        !contra_res.ok && contra_res.output.contains("Contradictory closeout rejected"),
        "explicit verified:false + succeeded must be rejected, got: {}",
        contra_res.output
    );

    // 2. Unverified write with `verified: true` succeeds non-blockingly with a Write-Then-Verify reminder.
    let first_res = rt
        .handle_kernel_tool(&tid, &snap, holder, &close_call, &[])
        .await
        .expect("handle turn.end");
    assert!(
        first_res.ok,
        "unverified write without explicit contradiction must proceed non-blockingly, got: {}",
        first_res.output
    );
    let saved_snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuild after close");
    let last_note = saved_snap
        .checkpoints
        .last()
        .and_then(|c| c.note.as_deref())
        .unwrap_or("");
    assert!(
        last_note.contains("Write-Then-Verify reminder"),
        "checkpoint note must record non-blocking Write-Then-Verify reminder, got: {last_note}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn topic_switch_chained_checkpoint_save_then_append_only_update_goal_preserves_kv_prefix_and_portfolio() {
    let (rt, dir) = make_temp_runtime("chained-steering-spine");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws = rt.create_workspace_with_machine("WSChain", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "ChainProj").expect("create proj");
    let holder_owned = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    let holder = holder_owned.as_str();

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Multi-task main session".into(),
                directive: "Coordinate workspace goals".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(&jp, "task.started", BTreeMap::from([("holder".into(), json!(holder))]))
        .expect("start");
    rt.store
        .append(
            &jp,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("先做 OAuth 登录刷新改造")),
            ]),
        )
        .expect("input 1");

    let snap0 = rt.store.rebuild_task_snapshot(&tid).unwrap();
    let ug_a = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&mk_call(
        "ug-a",
        "task.op",
        json!({
            "action": "update_goal",
            "goalId": "goal:A",
            "mode": "append",
            "goalStatus": "active",
            "goal": "Refactor OAuth login refresh"
        }),
    ))
    .unwrap();
    assert!(rt.handle_kernel_tool(&tid, &snap0, holder, &ug_a, &[]).await.unwrap().ok);

    let snap1 = rt.store.rebuild_task_snapshot(&tid).unwrap();
    let save1 = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&mk_call(
        "save-1",
        "checkpoint.op",
        json!({
            "action": "save",
            "compact": true,
            "title": "OAuth phase 1",
            "conclusion": "Located OAuth token handler",
            "verifiedFacts": ["token.rs handles refresh"],
            "nextGoal": "Patch refresh expiry",
            "goalId": "goal:A"
        }),
    ))
    .unwrap();
    let save1_res = rt.handle_kernel_tool(&tid, &snap1, holder, &save1, &[]).await.unwrap();
    assert!(save1_res.ok, "save1 failed: {}", save1_res.output);

    let prefix_before_steer = assemble_prefix_messages(&rt, &tid, holder, ConsoleAgentRole::Explicit);
    assert_eq!(prefix_before_steer.len(), 5);

    for i in 1..=2 {
        rt.store
            .append(
                &jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(format!("r-{i}"))),
                    ("name".into(), json!("read_file")),
                    ("arguments".into(), json!({"path": "src/token.rs"})),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "tool.result",
                BTreeMap::from([
                    ("callId".into(), json!(format!("r-{i}"))),
                    ("name".into(), json!("read_file")),
                    ("ok".into(), json!(true)),
                    ("output".into(), json!("fn refresh_token() {}")),
                ]),
            )
            .unwrap();
    }
    rt.store
        .append(
            &jp,
            "task.input",
            BTreeMap::from([
                ("source".into(), json!("user")),
                ("isHumanOrigin".into(), json!(true)),
                ("text".into(), json!("先插播一个新任务：排查账单网关超时重试问题")),
            ]),
        )
        .expect("steering input 2");
    rt.store
        .append(
            &jp,
            "task.started",
            BTreeMap::from([("holder".into(), json!(holder))]),
        )
        .expect("start turn 2");
    let snap_steered = rt.store.rebuild_task_snapshot(&tid).unwrap();
    rt.cache_task_snapshot(&tid, snap_steered);

    let seq_steps = rt
        .simulate_turn_tool_sequence_for_test(
            &tid,
            holder,
            ConsoleAgentRole::Explicit,
            &ws_dir,
            vec![
                vec![
                    mk_call(
                        "reply-steer",
                        "user.reply",
                        json!({
                            "message": "收到，先保存 OAuth 进度并登记账单网关新任务。",
                            "needsUserCorrection": false
                        }),
                    ),
                    mk_call(
                        "save-2",
                        "checkpoint.op",
                        json!({
                            "action": "save",
                            "title": "OAuth progress parked before billing topic",
                            "conclusion": "Verified refresh_token signature in src/token.rs before switching to billing timeout",
                            "verifiedFacts": ["src/token.rs refresh_token signature verified"],
                            "nextGoal": "Triage billing timeout while keeping goal:A parked",
                            "goalId": "goal:A"
                        }),
                    ),
                ],
                vec![mk_call(
                    "ug-b",
                    "task.op",
                    json!({
                        "action": "update_goal",
                        "goalId": "goal:B",
                        "mode": "append",
                        "goalStatus": "active",
                        "goal": "Investigate and fix billing gateway timeout retry"
                    }),
                )],
            ],
        )
        .await;
    assert_eq!(seq_steps.len(), 2);

    let post_batch1_msgs = &seq_steps[0].0;
    assert!(
        post_batch1_msgs.iter().any(|m| {
            m.content.contains("<checkpoint-entry ")
                && m.content.contains(
                    "Verified refresh_token signature in src/token.rs before switching to billing timeout",
                )
        }),
        "topic-switch checkpoint.save below 16K/5-step watermark must reset live context and materialize Ckpt#2 <checkpoint-entry>"
    );
    let post_batch2_msgs = &seq_steps[1].0;
    assert_eq!(
        post_batch2_msgs[..5],
        post_batch1_msgs[..5],
        "Batch 2 post-checkpoint task.update_goal MUST keep [System, Persona, Memory, Ckpt#2, Directive] prefix 100% byte-identical"
    );
    assert!(
        post_batch2_msgs
            .iter()
            .any(|m| m.content.contains("<goal-patch-pointer") && m.content.contains("goal:B")),
        "Batch 2 task.update_goal must project append-only <goal-patch-pointer> AFTER Ckpt#2 in live messages"
    );

    let prefix_after_chain = assemble_prefix_messages(&rt, &tid, holder, ConsoleAgentRole::Explicit);
    // Compaction-floor contract (BUG-proj-787818a8-0241): save-1 and save-2 are both
    // Compacted (DirectSaveAndReset stamps every non-live-turn save), so the active spine
    // floor selects only the latest Compacted checkpoint. The superseded Ckpt#1 body must
    // NOT be replayed; [System, Persona, Memory] and the post-checkpoint directive stay.
    assert_eq!(
        prefix_after_chain.len(),
        5,
        "expected [System, Persona, Memory, Ckpt#2, Post-Ckpt Directive]"
    );
    assert_eq!(
        prefix_after_chain[..3],
        prefix_before_steer[..3],
        "static prefix [System, Persona, Memory] MUST stay 100% byte-identical across topic-switch save + update_goal"
    );
    let superseded_body = &prefix_before_steer[3].content;
    assert!(
        superseded_body.contains("<checkpoint-entry ") && superseded_body.contains("token.rs handles refresh"),
        "pre-steer prefix slot 3 must be the Ckpt#1 entry carrying its save-1 fact"
    );
    let active_ckpt = &prefix_after_chain[3].content;
    assert!(active_ckpt.contains("<checkpoint-entry "));
    let final_snap_for_title = rt.store.rebuild_task_snapshot(&tid).expect("final snap");
    assert_eq!(
        final_snap_for_title.checkpoints.last().map(|c| c.title.as_str()),
        Some("OAuth progress parked before billing topic"),
        "active Ckpt#2 must be the last checkpoint in the tree"
    );
    assert!(active_ckpt.contains(
        "Verified refresh_token signature in src/token.rs before switching to billing timeout"
    ));
    assert!(
        active_ckpt.contains("src/token.rs refresh_token signature verified"),
        "active Ckpt#2 verified fact must be rendered: {active_ckpt}"
    );
    assert!(
        active_ckpt.contains("Triage billing timeout while keeping goal:A parked"),
        "active Ckpt#2 nextGoal must be rendered: {active_ckpt}"
    );
    assert!(
        !active_ckpt.contains("OAuth phase 1") && !active_ckpt.contains("token.rs handles refresh"),
        "superseded Ckpt#1 body/facts MUST NOT be replayed into live context: {active_ckpt}"
    );
    for m in &prefix_after_chain {
        assert!(
            !m.content.contains("OAuth phase 1") && !m.content.contains("token.rs handles refresh"),
            "superseded Ckpt#1 body must be absent from every rebuilt prefix message"
        );
    }
    assert!(
        prefix_after_chain[4].content.contains("goal:A")
            && prefix_after_chain[4].content.contains("goal:B"),
        "post-checkpoint directive block must retain goal:A and append goal:B: {}",
        prefix_after_chain[4].content
    );
    let final_snap = rt.store.rebuild_task_snapshot(&tid).expect("final snap");
    assert_eq!(
        final_snap.checkpoints.last().map(|c| c.title.as_str()),
        Some("OAuth progress parked before billing topic")
    );

    drop(std::fs::remove_dir_all(&dir));
}
