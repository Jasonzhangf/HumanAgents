//! Blackbox end-to-end regression suite for BUG-proj-787818a8-0231:
//! Verifies across real `KernelRuntime` + `JsonlStore` WAL + `checkpoint-tails/*.json` + cold restart:
//! 1. Multi-checkpoint state synthesis replaces superseded prose `verifiedFacts`/`artifacts` instead of hard-concatenating spine prose.
//! 2. Rebuilt `<current-checkpoint-handoff>` renders a canonical-path-keyed Read & Written file working-set index
//!    (merging line ranges across checkpoints, omitting `exec_command` shell strings, and omitting inline ` ```diff ` blocks while disk retains diffs).
//! 3. Retained 10-step tail keeps newest 3 steps verbatim and folds oversized `MessageRole::Tool` outputs (`>1,200` chars) in older steps `4..=10`.

use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, PendingContextReset};
use ha_types::{ConsoleAgentRole, FileChangeRecord, MessageRole, ModelMessage, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-ckpt-file-idx-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = 262_144;
    cfg.compact_threshold_percent = 75;
    (KernelRuntime::new(cfg, false), dir)
}

fn runtime_at_dir(dir: PathBuf) -> Arc<KernelRuntime> {
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = 262_144;
    cfg.compact_threshold_percent = 75;
    KernelRuntime::new(cfg, false)
}

fn assistant_step(call_id: &str, tool: &str, output: &str) -> (ModelMessage, ModelMessage) {
    (
        ModelMessage {
            role: MessageRole::Assistant,
            content: format!("step {call_id}"),
            images: Vec::new(),
            tool_calls: vec![ToolCall {
                call_id: call_id.to_string(),
                name: tool.to_string(),
                arguments: BTreeMap::new(),
            }],
            tool_call_id: None,
        },
        ModelMessage {
            role: MessageRole::Tool,
            content: output.to_string(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_string()),
        },
    )
}

#[tokio::test]
async fn multi_checkpoint_runtime_replaces_superseded_prose_builds_path_file_index_and_folds_older_tail_steps() {
    let (rt, dir) = make_temp_runtime("e2e-file-idx");
    let holder = "proj-idx:implicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Path-keyed checkpoint file index".into(),
                directive: "Refactor checkpoint handoff without prose snowballing.".into(),
                project_id: Some("proj-idx".into()),
                creator_id: Some("proj-idx:explicit".into()),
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

    // Record Phase-1 journal reads + noisy shell exec before Checkpoint #1.
    for (cid, name, args) in [
        (
            "r1",
            "read_file",
            json!({"path": "src/engine.rs", "startLine": 1, "endLine": 40}),
        ),
        (
            "r2",
            "read_file",
            json!({"path": "./src/engine.rs", "startLine": 35, "endLine": 90}),
        ),
        (
            "e1",
            "exec_command",
            json!({"command": "cargo check --workspace"}),
        ),
    ] {
        rt.store
            .append(
                &jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(cid)),
                    ("name".into(), json!(name)),
                    ("arguments".into(), args),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "tool.result",
                BTreeMap::from([("callId".into(), json!(cid)), ("ok".into(), json!(true))]),
            )
            .unwrap();
    }

    let big_diff_1 = (1..=25)
        .map(|i| format!("-legacy_line_{i}\n+phase1_line_{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let snap1 = rt.store.rebuild_task_snapshot(&tid).expect("snap1");
    let save1 = ToolCall {
        call_id: "save-1".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Phase 1 exploration")),
            ("conclusion".into(), json!("Initial exploration hypothesis")),
            (
                "verifiedFacts".into(),
                json!(["OLD-SUPERSEDED-FACT-1: temporary phase-1 hypothesis that was superseded"]),
            ),
            ("artifacts".into(), json!(["OLD-SUPERSEDED-ARTIFACT-1"])),
            ("nextGoal".into(), json!("Verify phase 2")),
        ]
        .into_iter()
        .collect(),
    };
    let res1 = rt
        .handle_kernel_tool_with_save_tail(
            &tid,
            &snap1,
            holder,
            &save1,
            &[FileChangeRecord {
                path: "src/engine.rs".into(),
                added: 25,
                removed: 10,
                diff: Some(big_diff_1),
                byte_evidence: None,
            }],
            Some(Vec::new()),
        )
        .await
        .expect("save 1");
    assert!(res1.ok, "save1 failed: {}", res1.output);
    let _ = rt.take_pending_context_reset_for_plugin(&tid);

    // Record Phase-2 journal read on the same file (L150-200) + code.search before Checkpoint #2.
    for (cid, name, args) in [
        (
            "r3",
            "read_file",
            json!({"path": "src/engine.rs", "startLine": 150, "endLine": 200}),
        ),
        (
            "q1",
            "code.op",
            json!({"action": "search", "query": "EngineState", "scope": "src"}),
        ),
    ] {
        rt.store
            .append(
                &jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(cid)),
                    ("name".into(), json!(name)),
                    ("arguments".into(), args),
                ]),
            )
            .unwrap();
        rt.store
            .append(
                &jp,
                "tool.result",
                BTreeMap::from([("callId".into(), json!(cid)), ("ok".into(), json!(true))]),
            )
            .unwrap();
    }

    // Build 10 live paired steps where steps 1..=7 carry 3,000-char outputs and steps 8..=10 carry recent outputs.
    let mut live_messages = Vec::new();
    for idx in 1..=10 {
        let payload = format!(
            "OLD-TAIL-HEAD-{idx:02} {} OLD-TAIL-END-{idx:02}",
            "chunk_data ".repeat(260)
        );
        let (a, t) = assistant_step(&format!("live-{idx}"), "read_file", &payload);
        live_messages.push(a);
        live_messages.push(t);
    }

    let big_diff_2 = (1..=25)
        .map(|i| format!("-phase1_line_{i}\n+phase2_final_line_{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let snap2 = rt.store.rebuild_task_snapshot(&tid).expect("snap2");
    let save2 = ToolCall {
        call_id: "save-2".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Phase 2 settled")),
            ("conclusion".into(), json!("Finalized EngineState implementation")),
            (
                "verifiedFacts".into(),
                json!(["CURRENT-ACTIVE-FACT-2: EngineState state replacement verified"]),
            ),
            ("artifacts".into(), json!(["CURRENT-ACTIVE-ARTIFACT-2: src/engine.rs"])),
            ("nextGoal".into(), json!("Run final regression")),
        ]
        .into_iter()
        .collect(),
    };
    let res2 = rt
        .handle_kernel_tool_with_save_tail(
            &tid,
            &snap2,
            holder,
            &save2,
            &[FileChangeRecord {
                path: "./src/engine.rs".into(),
                added: 12,
                removed: 4,
                diff: Some(big_diff_2),
                byte_evidence: None,
            }],
            Some(live_messages),
        )
        .await
        .expect("save 2");
    assert!(res2.ok, "save2 failed: {}", res2.output);
    let payload2: Value = serde_json::from_str(&res2.output).expect("valid json");
    let ckpt2_id = payload2["checkpointId"]
        .as_str()
        .expect("checkpointId")
        .to_string();

    let reset = PendingContextReset {
        reason: "checkpoint.save",
        target_checkpoint_id: ckpt2_id.clone(),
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
        .expect("rebuild after save 2");
    assert_eq!(layout.retained_steps, 10);

    let handoff_msg = rebuilt_msgs
        .iter()
        .rev()
        .find(|m| m.content.trim_start().starts_with("<checkpoint-entry "))
        .map(|m| m.content.as_str())
        .expect("must contain <checkpoint-entry>");

    // 1. Zero prose hard-concatenation: superseded Phase-1 prose fact must NOT leak into Phase-2 handoff.
    assert!(
        handoff_msg.contains("CURRENT-ACTIVE-FACT-2"),
        "active fact missing from handoff:\n{handoff_msg}"
    );
    assert!(
        !handoff_msg.contains("OLD-SUPERSEDED-FACT-1"),
        "superseded Phase-1 prose fact must NOT be hard-concatenated into Phase-2 handoff:\n{handoff_msg}"
    );

    // 2. Path-keyed Read/Write working-set index & zero inline diffs in prompt.
    assert!(
        !handoff_msg.contains("```diff"),
        "prompt handoff must NOT inline unified diff blocks:\n{handoff_msg}"
    );
    assert!(
        handoff_msg.contains("L1-90") && handoff_msg.contains("150-200"),
        "read-file working-set index must merge src/engine.rs L1-40 + L35-90 + L150-200:\n{handoff_msg}"
    );
    assert!(
        !handoff_msg.contains("cargo check --workspace"),
        "read-file working-set index must omit exec_command shell strings:\n{handoff_msg}"
    );

    // 3. Retained 10-step tail folds older tool outputs (steps 1..=7) while keeping newest 3 (8..=10) verbatim,
    //    both in memory and across cold KernelRuntime restart!
    let restarted = runtime_at_dir(dir.clone());
    let (restarted_msgs, _) = restarted
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder.to_string(),
            ConsoleAgentRole::Implicit,
            &[],
            &reset,
        )
        .expect("rebuild after cold restart");
    let tool_msgs: Vec<&ModelMessage> = restarted_msgs
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .collect();
    assert_eq!(tool_msgs.len(), 10);
    for older in &tool_msgs[..7] {
        assert!(
            older.content.chars().count() <= 1_200,
            "older retained step tool output must stay folded <= 1,200 chars on disk reload, got {}",
            older.content.chars().count()
        );
        assert!(
            older.content.contains("OLD-TAIL-HEAD-") && older.content.contains("OLD-TAIL-END-"),
            "folded tool output must preserve head & tail markers"
        );
    }
    for recent in &tool_msgs[7..] {
        assert!(
            recent.content.chars().count() > 2_800,
            "newest 3 retained steps must remain verbatim on disk reload"
        );
    }

    drop(std::fs::remove_dir_all(&dir));
}
