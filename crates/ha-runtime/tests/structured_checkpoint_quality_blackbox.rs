use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, PendingContextReset};
use ha_types::{ConsoleAgentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-structured-ckpt-{tag}-{}",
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

async fn call_ckpt_op(
    rt: &Arc<KernelRuntime>,
    tid: &str,
    snap: &ha_types::TaskSnapshot,
    holder: &str,
    args: BTreeMap<String, Value>,
) -> ha_types::ToolResult {
    let call = ToolCall {
        call_id: format!("call-{}", uuid::Uuid::new_v4().simple()),
        name: "checkpoint.op".into(),
        arguments: args,
    };
    rt.handle_kernel_tool(tid, snap, holder, &call, &[])
        .await
        .expect("checkpoint.op must resolve")
}

#[tokio::test]
async fn structured_checkpoint_handoff_guard_lookup_trace_and_steered_carry_forward() {
    let (rt, dir) = make_temp_runtime("handoff");
    let holder = "proj-ckpt-q:explicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "structured handoff audit".into(),
                directive: "Audit checkpoint handoff quality end to end".into(),
                project_id: Some("proj-ckpt-q".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);

    // Append 5 tool calls (including paired tool.result entries) so we trigger the quality guard
    // AND produce file/code/command lookup history.
    let read_call_entry = rt
        .store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("tc-read-1")),
                ("name".into(), json!("read_file")),
                (
                    "arguments".into(),
                    json!({ "path": "crates/ha-operators/src/checkpoint_op.rs", "startLine": 190, "endLine": 230 }),
                ),
            ]),
        )
        .expect("append read_file call");
    let read_res_entry = rt
        .store
        .append(
            &jp,
            "tool.result",
            BTreeMap::from([
                ("callId".into(), json!("tc-read-1")),
                ("name".into(), json!("read_file")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("UNIQUE_READ_LINE_CONTENT")),
            ]),
        )
        .expect("append read_file result");

    let search_call_entry = rt
        .store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("tc-code-1")),
                ("name".into(), json!("code.op")),
                (
                    "arguments".into(),
                    json!({ "action": "search", "pattern": "derive_checkpoint_detail", "scope": "crates" }),
                ),
            ]),
        )
        .expect("append code.search call");
    let search_res_entry = rt
        .store
        .append(
            &jp,
            "tool.result",
            BTreeMap::from([
                ("callId".into(), json!("tc-code-1")),
                ("name".into(), json!("code.op")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("matched derive_checkpoint_detail at checkpoint_op.rs:196")),
            ]),
        )
        .expect("append code.search result");

    for idx in 1..=3 {
        rt.store
            .append(
                &jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(format!("tc-extra-{idx}"))),
                    ("name".into(), json!("read_file")),
                    (
                        "arguments".into(),
                        json!({ "path": format!("crates/ha-runtime/src/sample_{idx}.rs") }),
                    ),
                ]),
            )
            .expect("append extra tool.call");
    }

    // (a) Hollow save after >= 5 tool calls persists with a non-blocking enrichment advisory.
    // Use a separate task so its persisted checkpoint does not become the main task's lineage parent.
    let hollow_task = rt
        .create_task(
            TaskCreateInput {
                title: "Hollow checkpoint advisory".into(),
                directive: "Verify non-blocking enrichment advisory".into(),
                project_id: Some("proj-ckpt-q".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create hollow task");
    let hollow_tid = hollow_task.snapshot.task_id.clone();
    let hollow_jp = rt.store.journal_path(&hollow_tid);
    for idx in 1..=5 {
        rt.store
            .append(
                &hollow_jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(format!("hollow-{idx}"))),
                    ("name".into(), json!("read_file")),
                    ("arguments".into(), json!({ "path": format!("src/hollow_{idx}.rs") })),
                ]),
            )
            .expect("append hollow tool.call");
    }
    let hollow_snap = rt.store.rebuild_task_snapshot(&hollow_tid).expect("hollow snap");
    let hollow = call_ckpt_op(
        &rt,
        &hollow_tid,
        &hollow_snap,
        holder,
        BTreeMap::from([
            ("action".into(), json!("save")),
            ("title".into(), json!("wip")),
            ("conclusion".into(), json!("still checking things")),
        ]),
    )
    .await;
    assert!(
        hollow.ok,
        "hollow checkpoint.save must be accepted in non-blocking mode after >= 5 tool calls, got: {}",
        hollow.output
    );
    let hollow_payload: Value =
        serde_json::from_str(&hollow.output).expect("hollow save output json");
    let advisory = hollow_payload["advisory"].as_str().unwrap_or_default();
    assert!(
        advisory.contains("verifiedFacts") && advisory.contains("无阻断"),
        "hollow save must return an enrichment advisory mentioning verifiedFacts, got: {}",
        hollow.output
    );

    // (b) Rich save persists structured detail, auto-extracts lookupHistory, and returns queryCommands.
    let snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");
    let save1 = call_ckpt_op(
        &rt,
        &tid,
        &snap,
        holder,
        BTreeMap::from([
            ("action".into(), json!("save")),
            ("title".into(), json!("Root cause located")),
            (
                "conclusion".into(),
                json!("Confirmed derive_checkpoint_detail dropped structured fields."),
            ),
            (
                "verifiedFacts".into(),
                json!(["checkpoint_op.rs:196 dropped key_facts and artifacts"]),
            ),
            ("artifacts".into(), json!(["BUG-HA-CKPT-QUALITY-01 plan"])),
            ("nextGoal".into(), json!("Add structured detail rendering and trace action")),
        ]),
    )
    .await;
    assert!(save1.ok, "rich save1 failed: {}", save1.output);
    let p1: Value = serde_json::from_str(&save1.output).expect("save1 json");
    let ckpt1_id = p1["checkpointId"].as_str().expect("ckpt1 id").to_string();
    assert_eq!(p1["verifiedFactsCount"], 1);
    assert_eq!(p1["artifactsCount"], 1);
    assert_eq!(p1["lookupHistoryCount"], 5, "got: {p1}");
    assert!(p1["queryCommands"]["detail"].as_str().unwrap().contains("checkpoint.read("));
    assert!(p1["queryCommands"]["trace"].as_str().unwrap().contains("includeTrace=true"));
    assert!(p1["queryCommands"]["bySeq"].as_str().unwrap().contains("checkpoint.read(seq="));
    assert!(p1["queryCommands"]["crossTask"].as_str().unwrap().contains("checkpoint.search("));

    let snap_after_1 = rt.store.rebuild_task_snapshot(&tid).expect("snap after 1");
    let ckpt1 = snap_after_1
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == ckpt1_id)
        .expect("ckpt1 persisted");
    assert!(ckpt1.detail.contains("### 事实核定总结"));
    assert!(ckpt1.detail.contains("checkpoint_op.rs:196 dropped key_facts and artifacts"));
    assert!(ckpt1.detail.contains("BUG-HA-CKPT-QUALITY-01 plan"));
    assert!(ckpt1.detail.contains(&format!(
        "[seq={}->{}] read_file crates/ha-operators/src/checkpoint_op.rs (L190-230)",
        read_call_entry.seq, read_res_entry.seq
    )));
    assert!(ckpt1.detail.contains(&format!(
        "[seq={}->{}] code.search derive_checkpoint_detail @ crates",
        search_call_entry.seq, search_res_entry.seq
    )));
    assert!(ckpt1.detail.contains(&format!(
        "checkpoint.read(checkpointId=\"{ckpt1_id}\", includeTrace=true, keyword=\"<关键词>\")"
    )));

    // Context rebuild exposes structured handoff + checkpoint-first lookup reminder.
    let reset = PendingContextReset {
        reason: "checkpoint.save",
        target_checkpoint_id: ckpt1_id.clone(),
        reminder_message: None,
    };
    let (rebuilt_msgs, _) = rt
        .rebuild_context_after_checkpoint_branch_for_plugin(
            &tid,
            &holder.to_string(),
            ConsoleAgentRole::Explicit,
            &[],
            &reset,
        )
        .expect("rebuild context");
    let joined = rebuilt_msgs
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("完整阶段结论、核验事实与按路径去重的读写文件索引见上方"));
    assert!(joined.contains("checkpoint_op.rs:196 dropped key_facts and artifacts"));
    assert!(joined.contains("BUG-HA-CKPT-QUALITY-01 plan"));
    assert!(joined.contains("derive_checkpoint_detail @ crates"));

    // (c) `checkpoint.op(action="trace", ...)` and `action="read", full=true` return complete data
    // including `pairedResultSeq` for tool.call seq reads.
    let trace_kw = call_ckpt_op(
        &rt,
        &tid,
        &snap_after_1,
        holder,
        BTreeMap::from([
            ("action".into(), json!("trace")),
            ("checkpointId".into(), json!(ckpt1_id)),
            ("keyword".into(), json!("UNIQUE_READ_LINE_CONTENT")),
        ]),
    )
    .await;
    assert!(trace_kw.ok, "trace keyword failed: {}", trace_kw.output);
    let trace_kw_json: Value = serde_json::from_str(&trace_kw.output).expect("trace kw json");
    assert_eq!(trace_kw_json["traceTotal"], 1, "got: {trace_kw_json}");

    let trace_seq = call_ckpt_op(
        &rt,
        &tid,
        &snap_after_1,
        holder,
        BTreeMap::from([
            ("action".into(), json!("trace")),
            ("seq".into(), json!(read_call_entry.seq)),
            ("full".into(), json!(true)),
        ]),
    )
    .await;
    assert!(trace_seq.ok, "trace seq failed: {}", trace_seq.output);
    let trace_seq_json: Value = serde_json::from_str(&trace_seq.output).expect("trace seq json");
    assert_eq!(trace_seq_json["traceFound"], true);
    assert_eq!(
        trace_seq_json["pairedResultSeq"].as_u64(),
        Some(read_res_entry.seq),
        "got: {trace_seq_json}"
    );

    let full_read = call_ckpt_op(
        &rt,
        &tid,
        &snap_after_1,
        holder,
        BTreeMap::from([
            ("action".into(), json!("read")),
            ("checkpointId".into(), json!(ckpt1_id)),
            ("full".into(), json!(true)),
        ]),
    )
    .await;
    assert!(full_read.ok, "full read failed: {}", full_read.output);
    let full_read_json: Value = serde_json::from_str(&full_read.output).expect("full read json");
    assert_eq!(
        full_read_json["checkpoints"][0]["lookupHistory"]
            .as_array()
            .map(Vec::len),
        Some(5)
    );

    // Insert an intermediate empty `turn.end(waiting)` checkpoint between save1 and save2
    // to prove active-spine lineage inheritance never drops facts, artifacts, or lookups.
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        &tid,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "waiting on subagent".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(ha_types::TaskStatus::Waiting),
    )
    .expect("append intermediate waiting checkpoint");

    // 2nd save carries forward parent facts, artifacts, and lookupHistory across the empty waiting checkpoint.
    let exec_entry = rt
        .store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("tc-exec-2")),
                ("name".into(), json!("exec_command")),
                ("arguments".into(), json!({ "command": "cargo test -p ha-operators --lib" })),
            ]),
        )
        .expect("append exec call");
    let snap_before_2 = rt.store.rebuild_task_snapshot(&tid).expect("snap before 2");
    let save2 = call_ckpt_op(
        &rt,
        &tid,
        &snap_before_2,
        holder,
        BTreeMap::from([
            ("action".into(), json!("save")),
            ("title".into(), json!("Patch verified")),
            ("conclusion".into(), json!("Implemented structured handoff and trace action.")),
            ("verifiedFacts".into(), json!(["ha-operators unit tests passed"])),
            ("artifacts".into(), json!(["checkpoint_op.rs updated"])),
        ]),
    )
    .await;
    assert!(save2.ok, "save2 failed: {}", save2.output);
    let p2: Value = serde_json::from_str(&save2.output).expect("save2 json");
    let ckpt2_id = p2["checkpointId"].as_str().expect("ckpt2 id").to_string();
    assert_eq!(p2["verifiedFactsCount"], 1);
    assert_eq!(p2["artifactsCount"], 1);
    assert_eq!(p2["lookupHistoryCount"], 6);

    let snap_after_2 = rt.store.rebuild_task_snapshot(&tid).expect("snap after 2");
    let ckpt2 = snap_after_2
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == ckpt2_id)
        .expect("ckpt2");
    let comp2 = ckpt2.compressed.as_ref().expect("comp2");
    assert!(!comp2.key_facts.iter().any(|f| f.contains("checkpoint_op.rs:196")));
    assert!(comp2.key_facts.iter().any(|f| f.contains("ha-operators unit tests passed")));
    assert!(!comp2.artifacts.iter().any(|a| a.contains("BUG-HA-CKPT-QUALITY-01 plan")));
    assert!(comp2.artifacts.iter().any(|a| a.contains("checkpoint_op.rs updated")));
    assert!(ckpt2.lookup_history.iter().any(|l| l.contains(&format!("[seq={}] exec_command cargo test", exec_entry.seq))));

    // (d) `steered` stop preserves parent_checkpoint_id, active key_facts, active artifacts, lookup_history, and prior summary.
    rt.stop_task(&tid, "steered").await.expect("steered stop");

    let after_stop = rt.store.rebuild_task_snapshot(&tid).expect("snap after stop");
    let stop_ckpt = after_stop
        .checkpoints
        .last()
        .expect("stop checkpoint");
    assert_eq!(stop_ckpt.outcome, "stopped");
    assert_eq!(
        stop_ckpt.parent_checkpoint_id.as_deref(),
        Some(ckpt2_id.as_str()),
        "steered stop must preserve parent lineage"
    );
    let stop_comp = stop_ckpt.compressed.as_ref().expect("stop comp");
    assert!(stop_comp.key_facts.iter().any(|f| f.contains("ha-operators unit tests passed")));
    assert!(stop_comp.artifacts.iter().any(|a| a.contains("checkpoint_op.rs updated")));
    assert!(!stop_ckpt.lookup_history.is_empty());
    assert!(
        stop_ckpt.detail.contains("前序有效交接：Implemented structured handoff and trace action."),
        "stop detail missing prior summary: {}",
        stop_ckpt.detail
    );

    // (e) Cross-task `checkpoint.op(action="trace", taskId=<sibling>, keyword=...)` works at top level.
    let sibling = rt
        .create_task(
            TaskCreateInput {
                title: "sibling trace target".into(),
                directive: "Hold sibling evidence".into(),
                project_id: Some("proj-ckpt-q".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create sibling task");
    let sib_tid = sibling.snapshot.task_id.clone();
    let sib_jp = rt.store.journal_path(&sib_tid);
    rt.store
        .append(
            &sib_jp,
            "tool.result",
            BTreeMap::from([
                ("callId".into(), json!("sib-1")),
                ("name".into(), json!("exec_command")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("SIBLING_UNIQUE_TOKEN_8842")),
            ]),
        )
        .expect("append sibling result");
    let cross_res = call_ckpt_op(
        &rt,
        &tid,
        &after_stop,
        holder,
        BTreeMap::from([
            ("action".into(), json!("trace")),
            ("taskId".into(), json!(sib_tid)),
            ("keyword".into(), json!("SIBLING_UNIQUE_TOKEN_8842")),
        ]),
    )
    .await;
    assert!(cross_res.ok, "cross-task trace failed: {}", cross_res.output);
    let cross_json: Value = serde_json::from_str(&cross_res.output).expect("cross trace json");
    assert_eq!(cross_json["taskId"].as_str(), Some(sib_tid.as_str()));
    assert_eq!(cross_json["traceTotal"].as_u64(), Some(1), "got: {cross_json}");

    std::fs::remove_dir_all(&dir).expect("cleanup temp dir");
}

#[tokio::test]
async fn agent_save_turn_end_and_task_close_carry_forward_lookups_facts_and_diffs() {
    let (rt, dir) = make_temp_runtime("terminal-parity");
    let holder = "proj-ckpt-parity:explicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "terminal parity audit".into(),
                directive: "Verify spine carry-forward across save, turn.end, and close".into(),
                project_id: Some("proj-ckpt-parity".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);

    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("p-read-1")),
                ("name".into(), json!("read_file")),
                ("arguments".into(), json!({ "path": "crates/ha-operators/src/checkpoint_op.rs" })),
            ]),
        )
        .expect("append read call");
    rt.store
        .append(
            &jp,
            "tool.result",
            BTreeMap::from([("callId".into(), json!("p-read-1"))]),
        )
        .expect("append read result");

    let diff_record = ha_types::FileChangeRecord {
        path: "crates/ha-operators/src/checkpoint_op.rs".into(),
        added: 2,
        removed: 1,
        diff: Some("--- a/checkpoint_op.rs\n+++ b/checkpoint_op.rs\n@@ -1 +1,2 @@\n-old\n+new\n+more".into()),
        byte_evidence: None,
    };

    // 1st agent_save carries turn_file_changes with unified diff.
    let snap0 = rt.store.rebuild_task_snapshot(&tid).expect("snap0");
    let save1_call = ToolCall {
        call_id: "call-save-1".into(),
        name: "checkpoint.op".into(),
        arguments: BTreeMap::from([
            ("action".into(), json!("save")),
            ("title".into(), json!("Applied edit")),
            ("conclusion".into(), json!("Patched checkpoint_op.rs with bounded diff rendering.")),
            ("verifiedFacts".into(), json!(["checkpoint_op.rs updated with diff section"])),
            ("artifacts".into(), json!(["bounded-diff-patch"])),
        ]),
    };
    let save1 = rt
        .handle_kernel_tool(&tid, &snap0, holder, &save1_call, &[diff_record])
        .await
        .expect("save1 must resolve");
    assert!(save1.ok, "save1 failed: {}", save1.output);
    let save1_id = serde_json::from_str::<Value>(&save1.output)
        .expect("save1 json")["checkpointId"]
        .as_str()
        .expect("save1 id")
        .to_string();

    // 2nd agent_save has NO new file edits; prior fileChanges (with diff) must carry forward.
    let snap1 = rt.store.rebuild_task_snapshot(&tid).expect("snap1");
    let save2 = call_ckpt_op(
        &rt,
        &tid,
        &snap1,
        holder,
        BTreeMap::from([
            ("action".into(), json!("save")),
            ("title".into(), json!("Verified build")),
            ("conclusion".into(), json!("Checked build with no additional edits.")),
            ("verifiedFacts".into(), json!(["cargo check clean"])),
        ]),
    )
    .await;
    assert!(save2.ok, "save2 failed: {}", save2.output);
    let snap2 = rt.store.rebuild_task_snapshot(&tid).expect("snap2");
    let save2_ckpt = snap2.checkpoints.last().expect("save2 ckpt");
    let save2_fc = &save2_ckpt.compressed.as_ref().expect("save2 comp").file_changes;
    assert_eq!(save2_fc.len(), 1, "agent_save must carry forward fileChanges");
    assert!(save2_fc[0].diff.as_deref().unwrap_or("").contains("+more"));
    assert!(save2_ckpt.detail.contains("### 文件变更与 Diff"));
    assert_eq!(save2_ckpt.parent_checkpoint_id.as_deref(), Some(save1_id.as_str()));

    // Append a new span lookup before turn.end(outcome="succeeded").
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("p-exec-1")),
                ("name".into(), json!("exec_command")),
                ("arguments".into(), json!({ "command": "cargo test -p ha-operators --lib checkpoint_op" })),
            ]),
        )
        .expect("append exec call");
    rt.store
        .append(
            &jp,
            "tool.result",
            BTreeMap::from([("callId".into(), json!("p-exec-1"))]),
        )
        .expect("append exec result");

    // turn.end(outcome="succeeded") must inherit prior spine + extract current-span lookup.
    let turn_end_call = ToolCall {
        call_id: "call-turn-end".into(),
        name: "turn.end".into(),
        arguments: BTreeMap::from([
            ("outcome".into(), json!("succeeded")),
            ("deliveryOutcome".into(), json!("verified_delivered")),
            ("summary".into(), json!("All checks passed and diff retained.")),
            ("userSummary".into(), json!("已验证完成。")),
            ("closeoutChecklist".into(), json!({"goalsDone": true, "verified": true, "resourcesCleaned": true})),
        ]),
    };
    let te = rt
        .handle_kernel_tool(&tid, &snap2, holder, &turn_end_call, &[])
        .await
        .expect("turn.end must resolve");
    assert!(te.ok, "turn.end failed: {}", te.output);

    let snap3 = rt.store.rebuild_task_snapshot(&tid).expect("snap3");
    let te_ckpt = snap3
        .checkpoints
        .iter()
        .rev()
        .find(|c| c.outcome == "succeeded")
        .expect("succeeded turn.end checkpoint");
    assert_eq!(te_ckpt.parent_checkpoint_id.as_deref(), Some(save2_ckpt.checkpoint_id.as_str()));
    assert!(te_ckpt.journal_from_seq.is_some() && te_ckpt.journal_to_seq.is_some());
    assert!(te_ckpt.lookup_history.iter().any(|l| l.contains("read_file crates/ha-operators/src/checkpoint_op.rs")));
    assert!(te_ckpt.lookup_history.iter().any(|l| l.contains("exec_command cargo test -p ha-operators")));
    let te_comp = te_ckpt.compressed.as_ref().expect("te comp");
    assert!(!te_comp.key_facts.iter().any(|f| f.contains("checkpoint_op.rs updated with diff section")));
    assert!(te_comp.key_facts.iter().any(|f| f.contains("cargo check clean")));
    assert!(te_comp.artifacts.iter().any(|a| a == "bounded-diff-patch"));
    assert_eq!(te_comp.file_changes.len(), 1);
    assert!(te_comp.file_changes[0].diff.as_deref().unwrap_or("").contains("+more"));
    assert!(te_ckpt.detail.contains("### 文件变更与 Diff"));
    assert!(te_ckpt.detail.contains("### 文件与代码查询历史"));

    // Create a second task to test task.op(action="close") path directly.
    let created2 = rt
        .create_task(
            TaskCreateInput {
                title: "close parity audit".into(),
                directive: "Verify task.close inherits spine and diffs".into(),
                project_id: Some("proj-ckpt-parity".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task 2");
    let tid2 = created2.snapshot.task_id.clone();
    let jp2 = rt.store.journal_path(&tid2);
    rt.store
        .append(
            &jp2,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c2-read")),
                ("name".into(), json!("read_file")),
                ("arguments".into(), json!({ "path": "crates/ha-runtime/src/review_gate.rs" })),
            ]),
        )
        .expect("append c2 read");
    rt.store
        .append(&jp2, "tool.result", BTreeMap::from([("callId".into(), json!("c2-read"))]))
        .expect("append c2 result");
    let snap2_0 = rt.store.rebuild_task_snapshot(&tid2).expect("snap2_0");
    let save_t2 = rt
        .handle_kernel_tool(
            &tid2,
            &snap2_0,
            holder,
            &ToolCall {
                call_id: "call-save-t2".into(),
                name: "checkpoint.op".into(),
                arguments: BTreeMap::from([
                    ("action".into(), json!("save")),
                    ("title".into(), json!("Edited review_gate")),
                    ("conclusion".into(), json!("Updated review_gate terminal summary builder.")),
                    ("verifiedFacts".into(), json!(["review_gate fact kept"])),
                    ("artifacts".into(), json!(["review-gate-artifact"])),
                ]),
            },
            &[ha_types::FileChangeRecord {
                path: "crates/ha-runtime/src/review_gate.rs".into(),
                added: 3,
                removed: 1,
                diff: Some("-old_rg\n+new_rg".into()),
                byte_evidence: None,
            }],
        )
        .await
        .expect("save_t2");
    assert!(save_t2.ok, "save_t2 failed: {}", save_t2.output);
    let snap2_1 = rt.store.rebuild_task_snapshot(&tid2).expect("snap2_1");
    let save_t2_id = snap2_1.active_checkpoint_id.clone();

    let close_res = rt
        .handle_kernel_tool(
            &tid2,
            &snap2_1,
            holder,
            &ToolCall {
                call_id: "call-close-t2".into(),
                name: "task.op".into(),
                arguments: BTreeMap::from([
                    ("action".into(), json!("close")),
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("verified_delivered")),
                    ("summary".into(), json!("Closed cleanly with full checkpoint parity.")),
                    ("userSummary".into(), json!("已关闭并保留完整交接证据。")),
                    ("userReply".into(), json!("已完成 review_gate 校验并关闭任务，保留完整查询历史、事实与 diff。")),
                    ("closeoutChecklist".into(), json!({"goalsDone": true, "verified": true, "resourcesCleaned": true})),
                ]),
            },
            &[],
        )
        .await
        .expect("task.close must resolve");
    assert!(close_res.ok, "task.close failed: {}", close_res.output);

    let snap2_2 = rt.store.rebuild_task_snapshot(&tid2).expect("snap2_2");
    let close_ckpt = snap2_2
        .checkpoints
        .iter()
        .rev()
        .find(|c| c.outcome == "succeeded")
        .expect("close checkpoint");
    assert_eq!(close_ckpt.parent_checkpoint_id.as_deref(), save_t2_id.as_deref());
    assert!(close_ckpt.lookup_history.iter().any(|l| l.contains("review_gate.rs")));
    let close_comp = close_ckpt.compressed.as_ref().expect("close comp");
    assert!(close_comp.key_facts.iter().any(|f| f == "review_gate fact kept"));
    assert!(close_comp.artifacts.iter().any(|a| a == "review-gate-artifact"));
    assert_eq!(close_comp.file_changes.len(), 1);
    assert!(close_comp.file_changes[0].diff.as_deref().unwrap_or("").contains("+new_rg"));
    assert!(close_ckpt.detail.contains("### 文件变更与 Diff"));
    assert!(close_ckpt.detail.contains("### 文件与代码查询历史"));

    std::fs::remove_dir_all(&dir).expect("cleanup temp dir");
}
