//! Blackbox tests for `BUG-global-0009` runtime behaviors:
//! 1. `checkpoint.save` after >=5 tool calls with <80-char summary succeeds with non-blocking `advisory`
//!    and returns direct `tool-schema-v2` `queryCommands` (`checkpoint.read` / `checkpoint.search`).
//! 2. `checkpoint.save` with >32K detail spills full lossless content to `<task_dir>/blobs/ckpt-*-detail.md`.
//! 3. `turn.end` standby for interactive explicit role writes NO `turn.compacted` event to WAL.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::ToolCall;
use serde_json::{json, Value};

fn test_runtime(tag: &str) -> (PathBuf, Arc<KernelRuntime>) {
    let dir = PathBuf::from(ha_types::test_tmp_root())
        .join(format!("ha-bug0009-bb-{tag}-{}", uuid::Uuid::new_v4().simple()));
    let data_dir = dir.join("data");
    let ws = dir.join("workspace");
    std::fs::create_dir_all(&data_dir).expect("create temp data root");
    std::fs::create_dir_all(&ws).expect("create ws");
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
    (dir, KernelRuntime::new(cfg, false))
}

fn mk_call(id: &str, name: &str, args: Value) -> ToolCall {
    let arguments = args
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    ToolCall {
        call_id: id.into(),
        name: name.into(),
        arguments,
    }
}

#[tokio::test]
async fn checkpoint_save_sparse_succeeds_with_advisory_and_spills_large_detail_losslessly() {
    let (dir, rt) = test_runtime("ckpt");
    let holder = "proj-b9:explicit";
    let ws = dir.join("workspace");
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "BUG-0009 ckpt test".into(),
                directive: "Verify advisory and lossless detail blob spill".into(),
                project_id: Some("proj-b9".into()),
                agent_key: Some(holder.into()),
                initial_owner: Some(holder.into()),
                session_id: Some("main".into()),
                workspace_cwd: Some(ws.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();
    let jp = rt.store.journal_path(&tid);
    for i in 0..6u64 {
        rt.store
            .append(
                &jp,
                "tool.call",
                BTreeMap::from([
                    ("callId".into(), json!(format!("tc-{i}"))),
                    ("name".into(), json!("read_file")),
                    ("arguments".into(), json!({"path": format!("src/f{i}.rs")})),
                ]),
            )
            .expect("append call");
        rt.store
            .append(
                &jp,
                "tool.result",
                BTreeMap::from([
                    ("callId".into(), json!(format!("tc-{i}"))),
                    ("name".into(), json!("read_file")),
                    ("ok".into(), json!(true)),
                    ("output".into(), json!("ok")),
                ]),
            )
            .expect("append result");
    }
    let snap = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    rt.cache_task_snapshot(&tid, snap.clone());

    // 1. Sparse save (<80 chars, 0 verifiedFacts, 6 tool calls) MUST succeed with advisory.
    let sparse_res = rt
        .handle_kernel_tool(
            &tid,
            &snap,
            holder,
            &mk_call(
                "cs-1",
                "checkpoint.save",
                json!({
                    "title": "Quick stage save",
                    "summary": "Short progress note",
                    "directArchiveOnly": true
                }),
            ),
            &[],
        )
        .await
        .expect("handle checkpoint.save");
    assert!(
        sparse_res.ok,
        "sparse checkpoint.save must NOT hard-reject: {}",
        sparse_res.output
    );
    let parsed: Value = serde_json::from_str(&sparse_res.output).expect("parse json");
    assert!(
        parsed.get("advisory").and_then(Value::as_str).is_some(),
        "expected non-blocking advisory field, got: {}",
        sparse_res.output
    );
    let detail_cmd = parsed
        .pointer("/queryCommands/detail")
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(
        detail_cmd.starts_with("checkpoint.read("),
        "queryCommands.detail must use direct tool name checkpoint.read, got: {detail_cmd}"
    );

    // 2. Large detail (>32K chars) MUST spill full lossless blob under task blobs/.
    let huge_detail = format!("START-MARKER\n{}\nEND-MARKER", "D".repeat(40_000));
    let snap2 = rt.store.rebuild_task_snapshot(&tid).expect("rebuild 2");
    rt.cache_task_snapshot(&tid, snap2.clone());
    let large_res = rt
        .handle_kernel_tool(
            &tid,
            &snap2,
            holder,
            &mk_call(
                "cs-2",
                "checkpoint.save",
                json!({
                    "title": "Large detail lossless spill",
                    "summary": "Saved checkpoint with >32K detail payload for lossless blob verification.",
                    "detail": huge_detail,
                    "directArchiveOnly": true
                }),
            ),
            &[],
        )
        .await
        .expect("handle large checkpoint.save");
    assert!(large_res.ok, "large checkpoint.save failed: {}", large_res.output);
    let parsed2: Value = serde_json::from_str(&large_res.output).expect("parse json 2");
    let ckpt_id = parsed2["checkpointId"].as_str().expect("checkpointId");
    let snap3 = rt.store.rebuild_task_snapshot(&tid).expect("rebuild 3");
    let saved_ckpt = snap3
        .checkpoints
        .iter()
        .find(|c| c.checkpoint_id == ckpt_id)
        .expect("saved ckpt present");
    assert!(saved_ckpt.detail.chars().count() <= 32_000);
    assert!(
        saved_ckpt.detail.contains(&format!("ckpt-{ckpt_id}-detail.md")),
        "bounded detail must carry lossless blob pointer: {}",
        saved_ckpt.detail.chars().rev().take(300).collect::<String>()
    );
    let blob_path = rt
        .store
        .task_dir(&tid)
        .join("blobs")
        .join(format!("ckpt-{ckpt_id}-detail.md"));
    assert!(blob_path.exists(), "lossless detail blob must exist on disk");
    let blob_text = std::fs::read_to_string(&blob_path).expect("read blob");
    assert_eq!(blob_text, huge_detail);

    // 3. Standby turn.end on interactive explicit role MUST NOT write `turn.compacted`.
    let end_res = rt
        .handle_kernel_tool(
            &tid,
            &snap3,
            holder,
            &mk_call(
                "te-1",
                "turn.end",
                json!({
                    "outcome": "continued",
                    "summary": "Waiting for user follow-up",
                    "userSummary": "已保存进度，等待继续"
                }),
            ),
            &[],
        )
        .await
        .expect("handle turn.end");
    assert!(end_res.ok, "standby turn.end failed: {}", end_res.output);
    let entries = rt.store.replay(&jp);
    assert!(
        entries.iter().all(|e| e.kind != "turn.compacted"),
        "standby turn.end must NOT emit turn.compacted"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
