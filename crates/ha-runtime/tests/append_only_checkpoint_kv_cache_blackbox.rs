//! Blackbox RED/GREEN regression suite for BUG-proj-787818a8-0243:
//! End-to-end `KernelRuntime` compaction rewrite keeps the static prefix
//! `[System, Persona?, Memory?]` byte-identical across repeated `checkpoint.save` +
//! `update_goal` calls, renders only the active semantically-compacted
//! `<checkpoint-entry>` (BUG-proj-787818a8-0241 spine floor: superseded bodies stay in the
//! WAL/tree but never replay), places the updated `Directive` after it, and keeps
//! worker/lead cross-turn warm resume on `Resume::Continue`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ha_operators::context_op::layers::{resume_for_session, Resume};
use ha_operators::subjects::s5_turn_context_plan::{
    s5_turn_context_prefix_and_resume_plan, TurnContextPrefixContext, TurnContextPrefixRequest,
    DEFAULT_TURN_CONTEXT_POLICY_TABLE,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, PendingContextReset};
use ha_types::{
    CachedLiveTurnContext, ConsoleAgentRole, FileChangeRecord, GoalPatchEntry, GoalPatchMode,
    MessageRole, ModelMessage, ToolCall,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-append-only-ckpt-bb-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

#[tokio::test]
async fn repeated_checkpoint_saves_and_goal_updates_keep_prior_chain_byte_identical() {
    let (rt, dir) = make_temp_runtime("chain");
    let holder = "proj-append:implicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Append-only chain blackbox".into(),
                directive: "BASE-DIRECTIVE-V0".into(),
                project_id: Some("proj-append".into()),
                creator_id: Some("proj-append:explicit".into()),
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
    rt.store
        .append(
            &rt.store.journal_path(&tid),
            "task.started",
            BTreeMap::from([("holder".into(), json!(holder))]),
        )
        .expect("task.started");

    let mut prev_msgs: Option<Vec<ModelMessage>> = None;
    let mut prev_ckpt_body: Option<String> = None;
    let mut static_prefix_len: Option<usize> = None;

    for round in 1..=4usize {
        if round == 2 || round == 4 {
            rt.store
                .append(
                    &rt.store.journal_path(&tid),
                    "task.goal_amended",
                    BTreeMap::from([
                        ("patchSeq".into(), json!(round as u64)),
                        ("mode".into(), json!("append")),
                        ("text".into(), json!(format!("GOAL-AMEND-ROUND-{round}"))),
                    ]),
                )
                .expect("append goal patch");
        }
        let snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");
        let save_call = ToolCall {
            call_id: format!("call-save-{round}"),
            name: "checkpoint.op".into(),
            arguments: [
                ("action".into(), json!("save")),
                ("title".into(), json!(format!("Round {round} milestone"))),
                (
                    "conclusion".into(),
                    json!(format!("Completed round {round} work and verified invariants")),
                ),
                (
                    "verifiedFacts".into(),
                    json!([format!("ROUND-{round}-VERIFIED-FACT")]),
                ),
                ("artifacts".into(), json!([format!("src/r{round}.rs")])),
                ("nextGoal".into(), json!(format!("Start round {}", round + 1))),
            ]
            .into_iter()
            .collect(),
        };
        let res = rt
            .handle_kernel_tool_with_save_tail(
                &tid,
                &snap,
                holder,
                &save_call,
                &[FileChangeRecord {
                    path: format!("src/r{round}.rs"),
                    added: 5,
                    removed: 1,
                    diff: Some(format!("+pub fn r{round}() {{}}")),
                    byte_evidence: None,
                }],
                Some(vec![]),
            )
            .await
            .expect("save handled");
        assert!(res.ok, "round {round} save failed: {}", res.output);
        let payload: Value = serde_json::from_str(&res.output).expect("save json");
        let ckpt_id = payload["checkpointId"].as_str().expect("ckpt id").to_string();

        let reset = PendingContextReset {
            reason: "checkpoint.save",
            target_checkpoint_id: ckpt_id.clone(),
            reminder_message: None,
        };
        let (rebuilt_msgs, layout) = rt
            .rebuild_context_after_checkpoint_branch_for_plugin(
                &tid,
                &holder.to_string(),
                ConsoleAgentRole::Implicit,
                &[],
                &reset,
            )
            .expect("rebuild context");

        let ckpt_positions: Vec<usize> = rebuilt_msgs
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                m.content
                    .trim_start()
                    .starts_with("<checkpoint-entry ")
                    .then_some(i)
            })
            .collect();
        // BUG-proj-787818a8-0241 contract: every `checkpoint.op save` on this non-live-turn
        // path is stamped `Compacted` (crates/ha-runtime/src/dispatch/context_memory.rs:1373,
        // crates/ha-operators/src/checkpoint_op.rs:452-460 -> DirectSaveAndReset). The renderer
        // therefore applies the semantic compaction spine floor
        // (crates/ha-operators/src/checkpoint_op.rs:368-377, history.rs:409-416): superseded
        // bodies stay in the WAL/tree but must never be replayed, so exactly the active
        // `<checkpoint-entry>` renders at a stable slot.
        assert_eq!(
            ckpt_positions.len(),
            1,
            "round {round} must render exactly the active compacted <checkpoint-entry>, got {ckpt_positions:?}"
        );
        let ckpt_end = ckpt_positions[0] + 1;
        let rendered_ckpt = &rebuilt_msgs[ckpt_positions[0]].content;
        assert!(
            rendered_ckpt.contains(&ckpt_id),
            "round {round} must render the active checkpoint {ckpt_id}, got: {rendered_ckpt}"
        );
        assert!(
            rendered_ckpt.contains(&format!("ROUND-{round}-VERIFIED-FACT")),
            "round {round} checkpoint body must carry its own verified facts, got: {rendered_ckpt}"
        );
        if let Some(superseded) = prev_ckpt_body.as_ref() {
            assert!(
                !rebuilt_msgs.iter().any(|m| &m.content == superseded),
                "round {round} must not replay the superseded checkpoint body"
            );
        }
        let prefix_len = *static_prefix_len.get_or_insert(ckpt_positions[0]);
        assert_eq!(
            ckpt_positions[0], prefix_len,
            "round {round} checkpoint slot must stay stable for KV-cache prefix reuse"
        );
        let directive_idx = layout.frozen_len - 1;
        assert!(
            rebuilt_msgs[directive_idx].content.contains("BASE-DIRECTIVE-V0"),
            "trailing Directive (idx={directive_idx}) must carry BASE-DIRECTIVE-V0, got: {}",
            rebuilt_msgs[directive_idx].content
        );
        assert!(
            directive_idx >= ckpt_end,
            "Directive (idx={directive_idx}) must appear AFTER entire checkpoint chain (end={ckpt_end})"
        );
        if round >= 2 {
            let expected_patch = if round >= 4 {
                "GOAL-AMEND-ROUND-4"
            } else {
                "GOAL-AMEND-ROUND-2"
            };
            assert!(
                rebuilt_msgs[directive_idx].content.contains(expected_patch),
                "trailing Directive must carry {expected_patch}"
            );
        }
        assert_eq!(layout.frozen_len, directive_idx + 1);

        if let Some(prev) = prev_msgs.as_ref() {
            assert_eq!(
                rebuilt_msgs[..prefix_len],
                prev[..prefix_len],
                "static prefix [0..{prefix_len}] must stay 100% byte-identical after round {round} checkpoint save"
            );
        }

        // Lossless read still works.
        let read_call = ToolCall {
            call_id: format!("call-read-{round}"),
            name: "checkpoint.op".into(),
            arguments: [
                ("action".into(), json!("read")),
                ("checkpointId".into(), json!(ckpt_id)),
                ("full".into(), json!(true)),
            ]
            .into_iter()
            .collect(),
        };
        let snap_after = rt.store.rebuild_task_snapshot(&tid).expect("snap after");
        let read_res = rt
            .handle_kernel_tool_with_save_tail(&tid, &snap_after, holder, &read_call, &[], None)
            .await
            .expect("read handled");
        assert!(read_res.ok && read_res.output.contains(&format!("ROUND-{round}-VERIFIED-FACT")));

        prev_ckpt_body = Some(rebuilt_msgs[ckpt_positions[0]].content.clone());
        prev_msgs = Some(rebuilt_msgs);
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn non_shared_worker_without_inbox_resumes_continue_when_static_prefix_matches() {
    let mut snap: ha_types::TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-warm-worker",
        "title": "Warm worker resume",
        "directive": "Worker task",
        "agentKey": "proj-w:worker-1",
        "subagentRole": "worker",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-30T10:00:00Z",
        "updatedAt": "2026-12-30T10:01:00Z"
    }))
    .expect("snap");
    snap.goal_patches = vec![GoalPatchEntry {
        patch_seq: 1,
        mode: GoalPatchMode::Append,
        text: "New steering patch".into(),
        ts: "2026-12-30T10:00:30Z".into(),
        delivery_event_id: None,
        goal_id: None,
        goal_status: None,
        linked_task_ids: Vec::new(),
    }];
    snap.active_goal_patch_seq = 1;

    let cached_msgs = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "SYS-SAME".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::User,
            content: "Worker task (cached prior directive)".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Assistant,
            content: "Working...".into(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        },
    ];
    let cached_live = CachedLiveTurnContext {
        holder: "proj-w:worker-1".into(),
        role: ConsoleAgentRole::Implicit,
        interactive_mode: None,
        workspace_cwd: None,
        seen_journal_len: 0,
        checkpoint_count: 0,
        seen_goal_patch_seq: 0,
        folded_goal_patch_seq: 0,
        messages: cached_msgs,
        inbox: None,
    };

    let ctx = TurnContextPrefixContext {
        policy: &DEFAULT_TURN_CONTEXT_POLICY_TABLE,
        snap: &snap,
        holder: "proj-w:worker-1",
        role: ConsoleAgentRole::Implicit,
        journal_entries: &[],
        static_system_prompt: "SYS-SAME".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: Some(cached_live),
        recent_session_handoff: None,
    };
    let plan = s5_turn_context_prefix_and_resume_plan()
        .run(&ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds");
    assert_eq!(
        resume_for_session(true, false, snap.status, snap.stage, false, false, true),
        Resume::Continue
    );
    assert!(
        plan.resumed_live,
        "non-shared worker without inbox must resume live (Resume::Continue) when static prefix matches even after Directive goal patch"
    );
}
