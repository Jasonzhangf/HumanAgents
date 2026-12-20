//! Blackbox tests for TechMaster (`<projectId>:tech_master`) direct-session user reply obligation,
//! self-close authority, conclusion chat routing, turn.end standby vs silent-idle rejection,
//! and strict isolation of `SubagentRole::TechMaster`. (BUG-proj-787818a8-0145)

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, ToolCall, ToolResult};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

fn make_isolated_runtime(label: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).expect("create extension tmp base");
    let dir = base.join(format!(
        "ha-tm-reply-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated data_root");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    (rt, dir)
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

#[tokio::test]
async fn tech_master_direct_session_enforces_user_reply_self_close_and_routes_chat_to_self() {
    let (rt, dir) = make_isolated_runtime("direct");
    let ws_dir = dir.join("ws-demo");
    std::fs::create_dir_all(&ws_dir).expect("create ws dir");
    let ws = rt.create_workspace_with_machine("DemoWS", ws_dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "DemoProj").expect("create project");
    let proj_id = proj.id.clone();
    let tm_key = format!("{proj_id}:tech_master");
    let exp_key = format!("{proj_id}:explicit");

    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Web search deep research".into(),
                directive: "Audit internal search and GitHub repos".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                write_scope: vec!["docs/search-plan.md".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create tech_master direct task");
    let tid = created.snapshot.task_id.clone();

    // (a) task.close without userReply / stopReason / nextStep MUST be rejected.
    let close_missing = call_tool(
        &rt,
        &tid,
        &tm_key,
        "task.close",
        json!({
            "taskId": "",
            "outcome": "succeeded",
            "summary": "done silently"
        }),
    )
    .await;
    assert!(
        !close_missing.ok,
        "TechMaster top-level task.close without userReply/stopReason/nextStep must be rejected"
    );

    // (c) Standalone TechMaster user.reply succeeds and writes ONLY to TechMaster's chat history.
    let reply_out = call_tool(
        &rt,
        &tid,
        &tm_key,
        "user.reply",
        json!({
            "message": "已完成内部搜索通道盘点，正在验证 SearXNG。",
            "kind": "progress"
        }),
    )
    .await;
    assert!(
        reply_out.ok,
        "standalone TechMaster user.reply must succeed: {}",
        reply_out.output
    );
    let tm_chat_after_reply = rt.read_chat_history(Some(&tm_key));
    assert!(tm_chat_after_reply.iter().any(|e| {
        e.data.get("role").and_then(Value::as_str) == Some("assistant")
            && e.data
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|c| c.contains("SearXNG"))
    }));
    assert!(
        rt.read_chat_history(Some(&exp_key)).is_empty(),
        "TechMaster user.reply must not leak into explicit chat"
    );

    // (d) turn.end without async work and without userSummary MUST be rejected (no silent idle).
    let silent_end = call_tool(
        &rt,
        &tid,
        &tm_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "silent standby"
        }),
    )
    .await;
    assert!(
        !silent_end.ok,
        "TechMaster turn.end without async work or userSummary must be rejected"
    );

    // (d2) turn.end WITH explicit userSummary succeeds without handoff-receipt error
    // and emits a structured conclusion card into TechMaster's own chat history.
    let standby_end = call_tool(
        &rt,
        &tid,
        &tm_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "阶段小结",
            "userSummary": "已列出候选方案，等待下一步指令。"
        }),
    )
    .await;
    assert!(
        standby_end.ok,
        "TechMaster turn.end with userSummary must succeed cleanly: {}",
        standby_end.output
    );
    assert!(!standby_end.output.contains("任务交回未产生实际接收回执"));
    let tm_chat_after_standby = rt.read_chat_history(Some(&tm_key));
    assert!(
        tm_chat_after_standby.iter().any(|e| {
            e.data.get("role").and_then(Value::as_str) == Some("assistant")
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
                && e.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && e.data
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("已列出候选方案"))
        }),
        "TechMaster turn.end conclusion card must be persisted in TechMaster chat history: {tm_chat_after_standby:?}"
    );

    // (b) Full task.close on a fresh direct task with write_scope succeeds (no TASK_CLOSE_FORBIDDEN,
    // no review-gate block) and emits the conclusion card into TechMaster's own chat history.
    let created2 = rt
        .create_task(
            TaskCreateInput {
                title: "Web search deep research closeout".into(),
                directive: "Finalize search toolkit plan".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                write_scope: vec!["docs/search-plan.md".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create second tech_master direct task");
    let tid2 = created2.snapshot.task_id.clone();

    let close_ok = call_tool(
        &rt,
        &tid2,
        &tm_key,
        "task.close",
        json!({
            "taskId": "",
            "outcome": "succeeded",
            "stopReason": "completed",
            "nextStep": "无需后续动作",
            "summary": "完成 Web Search 方案盘点",
            "userReply": "完整技术结论：已验证现有搜索通道并输出改造方案。"
        }),
    )
    .await;
    assert!(
        close_ok.ok,
        "TechMaster direct task.close with full reply must succeed: {}",
        close_ok.output
    );

    let tm_chat = rt.read_chat_history(Some(&tm_key));
    assert!(
        tm_chat.iter().any(|e| {
            e.data.get("role").and_then(Value::as_str) == Some("assistant")
                && e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true)
                && e.data.get("taskId").and_then(Value::as_str) == Some(tid2.as_str())
                && e.data
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("完整技术结论"))
        }),
        "TechMaster conclusion card must be persisted in TechMaster chat history: {tm_chat:?}"
    );
    assert!(
        rt.read_chat_history(Some(&exp_key)).is_empty(),
        "TechMaster conclusion card must NOT be hijacked into explicit chat history"
    );
    assert!(
        rt.read_chat_history(Some("global:ceo")).is_empty(),
        "TechMaster conclusion card must NOT be hijacked into global:ceo chat history"
    );

    cleanup_dir(&dir);
}

#[tokio::test]
async fn tech_master_subagent_remains_strictly_isolated_from_user_chat() {
    let (rt, dir) = make_isolated_runtime("subagent");
    let imp_key = "proj-demo:implicit";
    let tm_key = "proj-demo:tech_master";

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent leader task".into(),
                directive: "coordinate".into(),
                project_id: Some("proj-demo".into()),
                creator_id: Some("proj-demo:explicit".into()),
                initial_owner: Some(imp_key.into()),
                agent_key: Some(imp_key.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent task");

    let sub = rt
        .create_task(
            TaskCreateInput {
                title: "TechMaster subagent crack".into(),
                directive: "reverse binary".into(),
                project_id: Some("proj-demo".into()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                subagent_role: Some(SubagentRole::TechMaster),
                creator_id: Some("proj-demo:explicit".into()),
                initial_owner: Some(imp_key.into()),
                agent_key: Some(imp_key.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create subagent tech_master task");
    let sub_id = sub.snapshot.task_id.clone();

    let denied_reply = call_tool(
        &rt,
        &sub_id,
        imp_key,
        "user.reply",
        json!({ "message": "should not reach user" }),
    )
    .await;
    assert!(!denied_reply.ok, "SubagentRole::TechMaster must not call user.reply");

    let denied_close = call_tool(
        &rt,
        &sub_id,
        imp_key,
        "task.close",
        json!({
            "taskId": sub_id,
            "outcome": "succeeded",
            "summary": "try self close"
        }),
    )
    .await;
    assert!(!denied_close.ok, "SubagentRole::TechMaster must not self-close");

    let end_ok = call_tool(
        &rt,
        &sub_id,
        imp_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "返回给父任务的逆向结果"
        }),
    )
    .await;
    assert!(end_ok.ok, "SubagentRole::TechMaster returns via turn.end: {}", end_ok.output);
    assert!(rt.read_chat_history(Some(tm_key)).is_empty());
    assert!(rt.read_chat_history(Some("proj-demo:explicit")).is_empty());

    cleanup_dir(&dir);
}
