//! Blackbox tests for TechMaster and Explicit closeout summary parity (BUG-proj-787818a8-0147):
//! 1. Explicit `userSummary` on `turn.end` wins over internal `result`.
//! 2. Reopened same-epoch session emits a new conclusion card when checkpoint_id and body are distinct.
//! 3. `task.close(taskId="", ...)` emits final conclusion card and closes cleanly.
//! 4. `task.close(taskId="<agentKey>", ...)` returns an actionable agentKey hint.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskStage, ToolCall, ToolResult};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_isolated_runtime(label: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).expect("create extension tmp base");
    let dir = base.join(format!(
        "ha-closeout-summary-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated data_root");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

fn cleanup_dir(dir: &PathBuf) {
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

async fn call_tool(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    holder: &str,
    name: &str,
    args: Value,
) -> ToolResult {
    let snap = rt.get_task(task_id).expect("task exists").snapshot;
    rt.handle_kernel_tool(
        task_id,
        &snap,
        holder,
        &ToolCall {
            call_id: format!("call-{}", uuid::Uuid::new_v4().simple()),
            name: name.into(),
            arguments: serde_json::from_value(args).expect("object args"),
        },
        &[],
    )
    .await
    .expect("tool dispatch result")
}

async fn verify_role_closeout_summary_flow(role_suffix: &str) {
    let (rt, dir) = make_isolated_runtime(role_suffix);
    let ws_dir = dir.join("ws-demo");
    std::fs::create_dir_all(&ws_dir).expect("create ws dir");
    let ws = rt.create_workspace_with_machine("DemoWS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "DemoProj").expect("create project");
    let proj_id = proj.id.clone();
    let agent_key = format!("{proj_id}:{role_suffix}");

    let created = rt
        .create_task(
            TaskCreateInput {
                title: format!("{role_suffix} closeout summary task"),
                directive: "Analyze and deliver final summary".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(agent_key.clone()),
                agent_key: Some(agent_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create top-level task");
    let tid = created.snapshot.task_id.clone();

    // (a) Turn 1 turn.end with BOTH internal `result` and explicit `userSummary`.
    let res1 = call_tool(
        &rt,
        &tid,
        &agent_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "turn 1 done",
            "result": "internal english result 1",
            "userSummary": "第一轮中文总结"
        }),
    )
    .await;
    assert!(res1.ok, "{role_suffix} turn 1 failed: {}", res1.output);

    let cards1: Vec<_> = rt
        .read_chat_history(Some(&agent_key))
        .into_iter()
        .filter(|e| {
            e.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
        })
        .collect();
    assert_eq!(cards1.len(), 1, "{role_suffix} expected 1 card after turn 1");
    assert_eq!(
        cards1[0].data.get("content").and_then(Value::as_str),
        Some("第一轮中文总结"),
        "{role_suffix} turn 1 conclusion must use explicit userSummary over internal result"
    );
    let ckpt1 = cards1[0]
        .data
        .get("conclusionCheckpointId")
        .and_then(Value::as_str)
        .expect("ckpt1")
        .to_string();

    // (b) Reopen inside the same ownerEpoch (simulating pending_requeue_after_turn / managed_exec)
    let epoch_before = rt.get_task(&tid).unwrap().snapshot.owner_epoch;
    let jpath = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jpath,
            "task.reopened",
            BTreeMap::from([("reason".into(), json!("pending_requeue_after_turn"))]),
        )
        .unwrap();
    rt.store
        .append(
            &jpath,
            "task.started",
            BTreeMap::from([("holder".into(), json!(agent_key.clone()))]),
        )
        .unwrap();
    let reopened = rt.store.rebuild_task_snapshot(&tid).unwrap();
    assert_eq!(reopened.owner_epoch, epoch_before, "reopen keeps same ownerEpoch");
    rt.cache_task_snapshot(&tid, reopened);

    let res2 = call_tool(
        &rt,
        &tid,
        &agent_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "turn 2 done",
            "result": "internal english result 2",
            "userSummary": "第二轮最终收口总结"
        }),
    )
    .await;
    assert!(res2.ok, "{role_suffix} turn 2 failed: {}", res2.output);

    let cards2: Vec<_> = rt
        .read_chat_history(Some(&agent_key))
        .into_iter()
        .filter(|e| {
            e.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
        })
        .collect();
    assert_eq!(
        cards2.len(),
        2,
        "{role_suffix} reopened same-epoch turn 2 must emit a second conclusion card, got: {cards2:?}"
    );
    assert_eq!(
        cards2[1].data.get("content").and_then(Value::as_str),
        Some("第二轮最终收口总结")
    );
    assert_ne!(
        cards2[1].data.get("conclusionCheckpointId").and_then(Value::as_str),
        Some(ckpt1.as_str())
    );

    // (c) Reopen once more and close via task.close(taskId="", ...).
    rt.store
        .append(
            &jpath,
            "task.reopened",
            BTreeMap::from([("reason".into(), json!("pending_requeue_after_turn"))]),
        )
        .unwrap();
    rt.store
        .append(
            &jpath,
            "task.started",
            BTreeMap::from([("holder".into(), json!(agent_key.clone()))]),
        )
        .unwrap();
    let reopened2 = rt.store.rebuild_task_snapshot(&tid).unwrap();
    rt.cache_task_snapshot(&tid, reopened2);

    // (d) Passing own agentKey as taskId must return actionable hint.
    let bad_close = call_tool(
        &rt,
        &tid,
        &agent_key,
        "task.close",
        json!({
            "taskId": agent_key,
            "outcome": "succeeded",
            "stopReason": "completed",
            "nextStep": "无需后续动作",
            "summary": "closed",
            "userReply": "最终结案总结正文"
        }),
    )
    .await;
    assert!(!bad_close.ok);
    assert!(
        bad_close.output.contains("agentKey") && bad_close.output.contains("taskId=\"\""),
        "{role_suffix} expected actionable agentKey hint, got: {}",
        bad_close.output
    );

    let ok_close = call_tool(
        &rt,
        &tid,
        &agent_key,
        "task.close",
        json!({
            "taskId": "",
            "outcome": "succeeded",
            "stopReason": "completed",
            "nextStep": "无需后续动作",
            "summary": "closed",
            "userReply": "最终结案总结正文"
        }),
    )
    .await;
    assert!(ok_close.ok, "{role_suffix} task.close failed: {}", ok_close.output);
    assert_eq!(
        rt.get_task(&tid).unwrap().snapshot.stage,
        Some(TaskStage::Closed)
    );
    let cards3: Vec<_> = rt
        .read_chat_history(Some(&agent_key))
        .into_iter()
        .filter(|e| {
            e.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
        })
        .collect();
    assert_eq!(
        cards3.len(),
        3,
        "{role_suffix} final task.close must emit final conclusion card, got: {cards3:?}"
    );
    assert_eq!(
        cards3[2].data.get("content").and_then(Value::as_str),
        Some("最终结案总结正文")
    );

    cleanup_dir(&dir);
}

#[tokio::test]
async fn tech_master_and_explicit_both_emit_closeout_summaries_across_reopens() {
    verify_role_closeout_summary_flow("tech_master").await;
    verify_role_closeout_summary_flow("explicit").await;
}
