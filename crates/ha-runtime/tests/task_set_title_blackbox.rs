use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, TaskStatus, ToolCall,
    PENDING_REQUIREMENT_TITLE,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!("ha-set-title-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mk_args(val: Value) -> BTreeMap<String, Value> {
    val.as_object()
        .cloned()
        .map(|m| m.into_iter().collect())
        .unwrap_or_default()
}

fn boot_runtime(root: &std::path::Path) -> Arc<KernelRuntime> {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

#[tokio::test]
async fn task_set_title_updates_root_requirement_rejects_empty_and_forbids_non_managers() {
    let tmp = TempDirGuard::new("contract");
    let rt = boot_runtime(&tmp.0);
    let ws = rt.create_workspace_with_machine("demo", tmp.0.to_str().unwrap(), None, None);
    let pid = &ws.projects[0].id;
    let exp = default_explicit_agent_for_project(pid);
    let imp = default_implicit_agent_for_project(pid);

    // 1. Create a root Explicit task initialized with PENDING_REQUIREMENT_TITLE (no raw truncation).
    let root = rt
        .create_task(
            TaskCreateInput {
                title: PENDING_REQUIREMENT_TITLE.into(),
                directive: "**背景**：\n请分析会话输入块与实时刷新同步问题。".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                workspace_cwd: Some(tmp.0.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = root.snapshot.task_id.clone();
    assert_eq!(root.snapshot.title, PENDING_REQUIREMENT_TITLE);

    // Subscribe to runtime SSE events before calling task.set_title
    let mut rx = rt.subscribe_events();

    // 2. Calling task.set_title with empty/markdown-only/placeholder fails explicitly
    for bad_title in ["   ", "** ：**", PENDING_REQUIREMENT_TITLE] {
        let res = rt
            .invoke_kernel_tool_http(&tid, "task.set_title", mk_args(json!({ "title": bad_title })))
            .await
            .unwrap();
        assert!(!res.ok, "expected failure for bad title `{bad_title}`");
        assert!(res.output.contains("HA-ERR-INPUT-002"), "{}", res.output);
        assert_eq!(rt.get_task(&tid).unwrap().snapshot.title, PENDING_REQUIREMENT_TITLE);
    }

    // 3. Valid structured call updates snapshot, journal, and emits task.updated SSE
    let ok_res = rt
        .invoke_kernel_tool_http(
            &tid,
            "task.set_title",
            mk_args(json!({ "title": "## **统一会话输入块与语义命名**" })),
        )
        .await
        .unwrap();
    assert!(ok_res.ok, "{}", ok_res.output);
    let updated = rt.get_task(&tid).unwrap();
    assert_eq!(updated.snapshot.title, "统一会话输入块与语义命名");

    let rebuilt = rt.store.rebuild_task_snapshot(&tid).unwrap();
    assert_eq!(rebuilt.title, "统一会话输入块与语义命名");

    let mut saw_task_updated = false;
    while let Ok(frame) = rx.try_recv() {
        let ev: Value = serde_json::from_slice(&frame.json_bytes).unwrap();
        if ev.get("kind").and_then(Value::as_str) == Some("task.updated")
            && ev.pointer("/data/taskId").and_then(Value::as_str) == Some(tid.as_str())
        {
            saw_task_updated = true;
            break;
        }
    }
    assert!(saw_task_updated, "expected task.updated SSE event after task.set_title");

    // 4. Implicit / SubWorker roles cannot access task.set_title
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "内部执行任务".into(),
                directive: "检查前端样式".into(),
                project_id: Some(pid.clone()),
                parent_task_id: Some(tid.clone()),
                creator_id: Some(exp.clone()),
                initial_owner: Some(imp.clone()),
                agent_key: Some(imp.clone()),
                workspace_cwd: Some(tmp.0.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let call = ToolCall {
        call_id: "c-forbid".into(),
        name: "task.set_title".into(),
        arguments: mk_args(json!({ "title": "越权改标题" })),
    };
    let denied = rt
        .handle_kernel_tool(&child.snapshot.task_id, &child.snapshot, &imp, &call, &[])
        .await
        .unwrap();
    assert!(!denied.ok);
    assert!(denied.output.contains("HA-ERR-PERM-001"), "{}", denied.output);
    assert_eq!(rt.get_task(&child.snapshot.task_id).unwrap().snapshot.title, "内部执行任务");

    // 5. DirectLocalDispatch unsteered admission uses PENDING_REQUIREMENT_TITLE rather than truncating raw text
    let ctx = ha_types::ChatIntakeContext {
        is_fake_provider: false,
        ..Default::default()
    };
    let req = ha_types::ChatIntakeRouteRequest {
        raw_agent_key: Some(&exp),
        text: "**背景**：\n请修复会话实时进度条未自动刷新的问题，并保持排版紧凑。",
        provider_id: None,
        delivery_event_id: None,
    };
    let admitted = ha_operators::subjects::s6_escalation_intake::s6_chat_intake_route()
        .run(&ctx, req)
        .unwrap();
    assert_eq!(
        admitted.dispatch,
        ha_types::ChatIntakeDispatchKind::DirectLocalDispatch {
            title: PENDING_REQUIREMENT_TITLE.to_string(),
        }
    );

    // Explicitly transition status in case test assertions expect clean drop
    assert_ne!(root.snapshot.status, TaskStatus::Failed);
}
