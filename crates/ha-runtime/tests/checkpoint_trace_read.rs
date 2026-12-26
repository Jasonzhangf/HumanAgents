use ha_operators::checkpoint_op::CommitCheckpointInput;
use ha_operators::context_op::resolve_checkpoint_trace_seq_bounds;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::ToolCall;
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
        "ha-ckpt-trace-{tag}-{}",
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
async fn checkpoint_op_read_derives_exact_non_overlapping_turn_trace_bounds() {
    let (rt, dir) = make_temp_runtime("bounds");
    let holder = "proj-trace:explicit";
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Trace bounds task".into(),
                directive: "Verify checkpoint trace slices".into(),
                project_id: Some("proj-trace".into()),
                creator_id: Some(holder.into()),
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

    // Turn 1 tool events + checkpoint (non-terminal Waiting, like an interactive turn.end).
    let t1_call = rt
        .store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([("tool".into(), json!("turn1_marker"))]),
        )
        .unwrap();
    let ckpt1 = ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        &tid,
        CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "turn 1 done".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(ha_types::TaskStatus::Waiting),
    )
    .unwrap();

    // Turn 2 tool events + checkpoint without explicit journal_from_seq/journal_to_seq.
    let t2_call = rt
        .store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([("tool".into(), json!("turn2_marker"))]),
        )
        .unwrap();
    let ckpt2 = ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        &tid,
        CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "turn 2 done".into(),
            turn_count: 2,
            compressed: None,
            recovery_state: None,
        },
        Some(ha_types::TaskStatus::Waiting),
    )
    .unwrap();

    let entries = rt.store.replay(&jp);
    let (f1, hi1) = resolve_checkpoint_trace_seq_bounds(&ckpt1, &entries);
    let (f2, hi2) = resolve_checkpoint_trace_seq_bounds(&ckpt2, &entries);
    let hi1 = hi1.expect("ckpt1 to_seq derived");
    let hi2 = hi2.expect("ckpt2 to_seq derived");
    assert!(f1 <= t1_call.seq && t1_call.seq < hi1);
    assert_eq!(f2, hi1 + 1, "ckpt2 must start immediately after ckpt1");
    assert_eq!(t2_call.seq, f2);
    assert!(hi2 > t2_call.seq);

    let snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    let call = ToolCall {
        call_id: "call-read-trace".into(),
        name: "checkpoint.op".into(),
        arguments: [
            ("action".into(), json!("read")),
            ("checkpointId".into(), json!(ckpt2.checkpoint_id)),
            ("params".into(), json!({ "includeTrace": true })),
        ]
        .into_iter()
        .collect(),
    };
    let res = rt
        .handle_kernel_tool(&tid, &snap, holder, &call, &[])
        .await
        .expect("checkpoint.op must resolve");
    assert!(res.ok, "checkpoint.op read failed: {}", res.output);
    let payload: Value = serde_json::from_str(&res.output).expect("valid json");
    assert_eq!(payload["traceCheckpointId"], ckpt2.checkpoint_id);
    assert_eq!(payload["traceFromSeq"], json!(f2));
    assert_eq!(payload["traceToSeq"], json!(hi2));
    let trace_entries = payload["traceEntries"].as_array().expect("traceEntries array");
    assert!(!trace_entries.is_empty());
    let serialized = serde_json::to_string(trace_entries).unwrap();
    assert!(
        serialized.contains("turn2_marker"),
        "ckpt2 trace must contain turn2_marker: {serialized}"
    );
    assert!(
        !serialized.contains("turn1_marker"),
        "ckpt2 trace must NOT leak turn1_marker: {serialized}"
    );

    drop(std::fs::remove_dir_all(&dir));
}
