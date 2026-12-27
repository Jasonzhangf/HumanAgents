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

    // (a) Hollow save after >= 5 tool calls must be rejected.
    let snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");
    let hollow = call_ckpt_op(
        &rt,
        &tid,
        &snap,
        holder,
        BTreeMap::from([
            ("action".into(), json!("save")),
            ("title".into(), json!("wip")),
            ("conclusion".into(), json!("still checking things")),
        ]),
    )
    .await;
    assert!(
        !hollow.ok,
        "hollow checkpoint.save must be rejected after >= 5 tool calls, got: {}",
        hollow.output
    );
    assert!(
        hollow.output.contains("verifiedFacts"),
        "rejection must mention verifiedFacts, got: {}",
        hollow.output
    );

    // (b) Rich save persists structured detail, auto-extracts lookupHistory, and returns queryCommands.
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
    assert!(p1["queryCommands"]["detail"].as_str().unwrap().contains("action=\"read\""));
    assert!(p1["queryCommands"]["trace"].as_str().unwrap().contains("action=\"trace\""));
    assert!(p1["queryCommands"]["bySeq"].as_str().unwrap().contains("action=\"trace\""));
    assert!(p1["queryCommands"]["crossTask"].as_str().unwrap().contains("taskId=\"task-...\""));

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
        "checkpoint.op(action=\"trace\", checkpointId=\"{ckpt1_id}\", keyword=\"<关键词>\")"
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
    assert!(joined.contains("重新搜索或重读文件前，先查下方交接与查询历史"));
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
    assert_eq!(p2["verifiedFactsCount"], 2);
    assert_eq!(p2["artifactsCount"], 2);
    assert_eq!(p2["lookupHistoryCount"], 6);

    let snap_after_2 = rt.store.rebuild_task_snapshot(&tid).expect("snap after 2");
    let ckpt2 = snap_after_2
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == ckpt2_id)
        .expect("ckpt2");
    let comp2 = ckpt2.compressed.as_ref().expect("comp2");
    assert!(comp2.key_facts.iter().any(|f| f.contains("checkpoint_op.rs:196")));
    assert!(comp2.key_facts.iter().any(|f| f.contains("ha-operators unit tests passed")));
    assert!(comp2.artifacts.iter().any(|a| a.contains("BUG-HA-CKPT-QUALITY-01 plan")));
    assert!(comp2.artifacts.iter().any(|a| a.contains("checkpoint_op.rs updated")));
    assert!(ckpt2.lookup_history.iter().any(|l| l.contains(&format!("[seq={}] exec_command cargo test", exec_entry.seq))));

    // (d) `steered` stop preserves parent_checkpoint_id, key_facts, artifacts, lookup_history, and prior summary.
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
    assert!(stop_comp.key_facts.iter().any(|f| f.contains("checkpoint_op.rs:196")));
    assert!(stop_comp.artifacts.iter().any(|a| a.contains("BUG-HA-CKPT-QUALITY-01 plan")));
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
