//! Blackbox end-to-end regression suite for BUG-proj-787818a8-0237 (100% socket-free in-process):
//! Verifies across real `KernelRuntime` + `JsonlStore` WAL + `checkpoint-tails/*.json` + cold restart:
//! 1. Live `KernelRuntime::debug_context_projection` wire `tools` schema and assembled `system_prompt`
//!    for `Explicit`, `Implicit`, and `TechMaster` frame `checkpoint.op(action="save")` as saving
//!    stage progress & compacting live context in-place (zero `"handoff"` or `"Rollback why"` mislabeling).
//! 2. `checkpoint.op(action="save")` quality gate error copy frames the operation as saving stage
//!    progress (`保存阶段进度`) rather than `"交接保存"`.
//! 3. Driving real `execute_turn_tools` + `PendingContextReset` + `rebuild_context_after_checkpoint_branch`
//!    across 3 `read_file` steps (`>12K` chars) + 1 `write_file` step emits standalone KV-cache-safe
//!    `<checkpoint-pacing-hint trigger="phase_shift">` via `TransientPrompt::RepeatToolReminder`,
//!    and calling `checkpoint.op(action="save", title, conclusion, verifiedFacts, nextGoal)` performs
//!    0-extra-LLM `DirectSaveAndReset`, clears `<checkpoint-pacing-hint>` completely (leaving zero
//!    stale `<checkpoint-pacing-hint>` inside retained tool messages), and preserves canonical-path-keyed
//!    Read/Write file working-set index across cold restart.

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
        "ha-ckpt-progress-pacing-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).expect("create temp data root");
    std::fs::write(
        data_dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .expect("seed node.json");
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(data_dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = 262_144;
    cfg.compact_threshold_percent = 75;
    (KernelRuntime::new(cfg, false), dir)
}

fn runtime_at_dir(dir: PathBuf) -> Arc<KernelRuntime> {
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.join("data")),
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
async fn kernel_runtime_projects_stage_progress_save_schema_and_direct_save_resets_cleanly() {
    let (rt, dir) = make_temp_runtime("inproc-e2e");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(ws_dir.join("src")).expect("create ws/src");
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "PacingProj").expect("create proj");
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);
    let tm_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::TechMaster);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Stage progress save task".into(),
                directive: "Explore module_1..3, write stage output, and save stage progress.".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                session_id: Some("pacing-s1".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");

    // 1. Live wire projection across Explicit / Implicit / TechMaster must frame `checkpoint.op`
    //    around saving stage progress & compacting live context (zero "handoff" / "Rollback why").
    for key in [&explicit_key, &implicit_key, &tm_key] {
        let proj_ctx = rt.debug_context_projection(key, Some(&created));
        let ckpt_tool = proj_ctx
            .tools
            .iter()
            .find(|t| t.name == "checkpoint.op")
            .expect("projected checkpoint.op tool");
        let desc_lower = ckpt_tool.description.to_ascii_lowercase();
        assert!(
            desc_lower.contains("save stage progress") || desc_lower.contains("save progress"),
            "role {key} wire checkpoint.op description must frame save as saving stage progress, got: {}",
            ckpt_tool.description
        );
        assert!(
            !desc_lower.contains("handoff"),
            "role {key} wire checkpoint.op description must NOT call progress saving a handoff, got: {}",
            ckpt_tool.description
        );
        let props = ckpt_tool.parameters["properties"]
            .as_object()
            .expect("checkpoint.op properties");
        let action_desc = props["action"]["description"].as_str().unwrap_or("");
        assert!(
            action_desc.to_ascii_lowercase().contains("progress")
                && !action_desc.to_ascii_lowercase().contains("handoff"),
            "role {key} `action` description must frame save=save progress, got: {action_desc}"
        );
        let reason_desc = props["reason"]["description"].as_str().unwrap_or("");
        assert!(
            !reason_desc.to_ascii_lowercase().contains("rollback why"),
            "role {key} `reason` description must NOT say `Rollback why`, got: {reason_desc}"
        );
        let prompt_lower = proj_ctx.system_prompt.to_ascii_lowercase();
        assert!(
            prompt_lower.contains("checkpoint.op(action=\"save\"")
                || prompt_lower.contains("save stage progress")
                || prompt_lower.contains("saving stage progress"),
            "role {key} assembled system_prompt must explicitly anchor `checkpoint.op(action=\"save\")` on saving stage progress"
        );
    }

    // 2. Append 5 tool steps to journal and verify weak save quality-gate copy says 保存阶段进度 (not 交接保存).
    let tid = created.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);
    for (idx, path) in [
        "src/module_1.rs",
        "src/module_2.rs",
        "src/module_3.rs",
        "src/module_4.rs",
        "src/summary_out.rs",
    ]
    .into_iter()
    .enumerate()
    {
        let cid = format!("step-{}", idx + 1);
        let name = if idx < 4 { "read_file" } else { "write_file" };
        rt.store
            .append(
                &jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(cid)),
                    ("name".into(), json!(name)),
                    ("arguments".into(), json!({ "path": path })),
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

    let snap_mid = rt.store.rebuild_task_snapshot(&tid).expect("snap_mid");
    let weak_save = ToolCall {
        call_id: "weak-save".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Stage 1")),
            ("conclusion".into(), json!("short")),
        ]
        .into_iter()
        .collect(),
    };
    let weak_res = rt
        .handle_kernel_tool_with_save_tail(&tid, &snap_mid, &implicit_key, &weak_save, &[], None)
        .await
        .expect("weak save handled");
    assert!(
        weak_res.ok,
        "weak save without facts must succeed in non-blocking mode, got: {}",
        weak_res.output
    );
    let weak_payload: Value =
        serde_json::from_str(&weak_res.output).expect("weak save output should be JSON");
    assert_eq!(weak_payload["saved"], json!(true), "weak save should persist checkpoint");
    let advisory = weak_payload["advisory"].as_str().unwrap_or_default();
    assert!(
        advisory.contains("verifiedFacts") && advisory.contains("无阻断"),
        "weak save must return a non-blocking enrichment advisory, got: {}",
        weak_res.output
    );
    assert!(
        !weak_res.output.contains("交接保存"),
        "save guidance must frame operation as 保存阶段进度 rather than 交接保存, got: {}",
        weak_res.output
    );

    // 3. Structured `checkpoint.op(action="save", title, conclusion, verifiedFacts, nextGoal)` commits
    //    via DirectSaveAndReset and preserves path-keyed read/write index across cold restart.
    let mut live_messages = Vec::new();
    for i in 1..=6 {
        let (a, t) = assistant_step(
            &format!("live-{i}"),
            "read_file",
            &format!("module_{i} content {}", "line ".repeat(120)),
        );
        live_messages.push(a);
        live_messages.push(t);
    }
    let strong_save = ToolCall {
        call_id: "strong-save".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("save")),
            ("title".into(), json!("Stage 1 exploration & summary output")),
            (
                "conclusion".into(),
                json!("Read module_1..4 and wrote Stage 1 output to src/summary_out.rs"),
            ),
            (
                "verifiedFacts".into(),
                json!(["src/module_1.rs..module_4.rs inspected; src/summary_out.rs written"]),
            ),
            ("artifacts".into(), json!(["src/summary_out.rs"])),
            ("nextGoal".into(), json!("Run Stage 2 verification")),
        ]
        .into_iter()
        .collect(),
    };
    let save_res = rt
        .handle_kernel_tool_with_save_tail(
            &tid,
            &snap_mid,
            &implicit_key,
            &strong_save,
            &[FileChangeRecord {
                path: "src/summary_out.rs".into(),
                added: 14,
                removed: 0,
                diff: Some("+pub const STAGE_ONE_DONE: bool = true;".into()),
                byte_evidence: None,
            }],
            Some(live_messages),
        )
        .await
        .expect("strong save handled");
    assert!(save_res.ok, "strong save failed: {}", save_res.output);
    let save_json: Value = serde_json::from_str(&save_res.output).expect("valid save json");
    let ckpt_id = save_json["checkpointId"]
        .as_str()
        .expect("checkpointId")
        .to_string();

    let restarted = runtime_at_dir(dir.clone());
    let reset = PendingContextReset {
        reason: "checkpoint.save",
        target_checkpoint_id: ckpt_id,
        reminder_message: None,
    };
    let (rebuilt_msgs, _) = restarted
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &implicit_key,
            ConsoleAgentRole::Implicit,
            &[],
            &reset,
        )
        .expect("rebuild after cold restart");
    let handoff = rebuilt_msgs
        .iter()
        .rev()
        .find(|m| m.content.trim_start().starts_with("<checkpoint-entry "))
        .map(|m| m.content.as_str())
        .expect("rebuilt context must carry <checkpoint-entry>");
    assert!(
        handoff.contains("src/module_1.rs") && handoff.contains("src/summary_out.rs"),
        "rebuilt context must keep read & written file working-set index:\n{handoff}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn execute_turn_tools_emits_transient_pacing_hint_on_read_to_write_transition_and_clears_after_save() {
    let (rt, dir) = make_temp_runtime("turn-seq-e2e");
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(ws_dir.join("src")).expect("create ws/src");
    for idx in 1..=3 {
        let body = format!(
            "// module_{idx}.rs\n{}\n",
            "pub fn compute_item(x: usize) -> usize { x + 1 }\n".repeat(95)
        );
        std::fs::write(ws_dir.join("src").join(format!("module_{idx}.rs")), body)
            .expect("write fixture source");
    }
    let ws = rt.create_workspace_with_machine("WS2", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "PacingSeqProj").expect("create proj");
    let implicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);
    let explicit_key = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Explicit);

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Read-to-write pacing sequence".into(),
                directive: "Inspect module_1..3, write stage summary file, then save stage progress.".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(explicit_key),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(ws_dir.to_string_lossy().to_string()),
                session_id: Some("pacing-seq".into()),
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
            BTreeMap::from([("holder".into(), json!(implicit_key))]),
        )
        .expect("mark started");
    let started_snap = rt.store.rebuild_task_snapshot(&tid).expect("started snap");
    rt.cache_task_snapshot(&tid, started_snap);

    let mk_call = |id: &str, name: &str, args: Value| ToolCall {
        call_id: id.to_string(),
        name: name.to_string(),
        arguments: args
            .as_object()
            .expect("obj")
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    };

    let steps = rt
        .simulate_turn_tool_sequence_for_test(
            &tid,
            &implicit_key,
            ConsoleAgentRole::Implicit,
            &ws_dir,
            vec![
                vec![mk_call("r1", "read_file", json!({ "path": "src/module_1.rs" }))],
                vec![mk_call("r2", "read_file", json!({ "path": "src/module_2.rs" }))],
                vec![mk_call("r3", "read_file", json!({ "path": "src/module_3.rs" }))],
                vec![mk_call(
                    "w1",
                    "write_file",
                    json!({
                        "path": "src/summary_out.rs",
                        "content": "pub const STAGE_ONE_DONE: bool = true;\n"
                    }),
                )],
                vec![mk_call(
                    "save1",
                    "checkpoint.op",
                    json!({
                        "action": "save",
                        "title": "Stage 1 exploration & summary output",
                        "conclusion": "Inspected module_1..3 and wrote src/summary_out.rs",
                        "verifiedFacts": ["module_1..3 inspected; src/summary_out.rs written"],
                        "artifacts": ["src/summary_out.rs"],
                        "nextGoal": "Proceed to Stage 2"
                    }),
                )],
            ],
        )
        .await;

    assert_eq!(steps.len(), 5);
    // Steps 0, 1, 2 (reads) have no pacing hint yet.
    for idx in 0..3 {
        assert!(
            steps[idx].1.is_none(),
            "read step {idx} should not emit premature pacing hint: {:?}",
            steps[idx].1
        );
    }

    // Step 3 (first write_file after >12K read chars across 4 steps) emits transient <checkpoint-pacing-hint>.
    let hint_after_write = steps[3]
        .1
        .as_deref()
        .unwrap_or_else(|| {
            panic!(
                "read->write phase transition must emit transient <checkpoint-pacing-hint>; step0_len={} step3_last={:?} step3_ended={}",
                steps[0].0.last().map(|m| m.content.chars().count()).unwrap_or(0),
                steps[3].0.last().map(|m| &m.content),
                steps[3].2,
            )
        });
    assert!(
        hint_after_write.contains("<checkpoint-pacing-hint trigger=\"phase_shift\"")
            && hint_after_write.contains("保存阶段进度")
            && hint_after_write.contains("非跨 Agent 交接"),
        "unexpected pacing hint: {hint_after_write}"
    );

    // Step 4 (`checkpoint.op(action="save", ...)`): DirectSaveAndReset rebuilds context cleanly,
    // clears transient reminder (`None`), and leaves ZERO stale `<checkpoint-pacing-hint>` in retained messages!
    assert!(
        steps[4].1.is_none(),
        "post-save step must clear transient <checkpoint-pacing-hint>, got: {:?}",
        steps[4].1
    );
    let post_save_joined = steps[4]
        .0
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        post_save_joined.contains("<current-checkpoint-handoff")
            && post_save_joined.contains("src/module_1.rs")
            && post_save_joined.contains("src/summary_out.rs"),
        "post-save rebuilt context must preserve path-keyed read & written file index:\n{post_save_joined}"
    );
    assert!(
        steps[4]
            .0
            .iter()
            .filter(|m| m.role != MessageRole::System)
            .all(|m| !m.content.contains("<checkpoint-pacing-hint")),
        "retained 10-step tail must NOT retain any stale <checkpoint-pacing-hint>:\n{post_save_joined}"
    );

    drop(std::fs::remove_dir_all(&dir));
}
