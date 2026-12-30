use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime, StructuredTicketCreateInput};
use ha_types::{agent_key_for_project, ConsoleAgentRole, DeliveryOutcome, TaskStatus};
use serde_json::{json, Value};

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "wait_reason_proj_{label}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create isolated temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

fn build_runtime(tmp: &TempRunDir, label: &str) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(label, tmp.ws_dir.to_str().expect("ws path"), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit_key, implicit_key)
}

fn put_task_in_waiting(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    summary: &str,
    delivery_outcome: Option<DeliveryOutcome>,
) {
    if let Some(outcome) = delivery_outcome {
        let mut updates = std::collections::BTreeMap::new();
        updates.insert("deliveryOutcome".into(), json!(outcome.as_str()));
        rt.store
            .append(&rt.store.journal_path(task_id), "task.updated", updates)
            .expect("append deliveryOutcome");
    }
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt.store,
        task_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: summary.into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Waiting),
    )
    .expect("commit waiting checkpoint");
    let rebuilt = rt.store.rebuild_task_snapshot(task_id).expect("rebuild snapshot");
    rt.cache_task_snapshot(task_id, rebuilt);
}

#[tokio::test]
async fn delegated_peer_timer_and_outgoing_ticket_project_real_wait_reason() {
    let tmp = TempRunDir::new("delegated_peer");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "wait-proj");

    let explicit = rt
        .create_task(
            TaskCreateInput {
                title: "核查 08:00 早报未出报".into(),
                directive: "Check missing morning report".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit")
        .snapshot;

    let implicit = rt
        .create_task(
            TaskCreateInput {
                title: "恢复 Ego 后台采集并完成今晚真实预演".into(),
                directive: "Wait for evening rehearsal timer".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create implicit")
        .snapshot;

    let timer = rt.schedule_timer(
        &implicit_key,
        Some(implicit.task_id.clone()),
        1800,
        "只读核对上海 19:45 自然晚报备稿",
    );
    put_task_in_waiting(&rt, &implicit.task_id, "等待晚报核对定时唤醒", None);
    put_task_in_waiting(
        &rt,
        &explicit.task_id,
        "已委派后台编排跟进晚报",
        Some(DeliveryOutcome::ExecutedPendingReview),
    );

    let list = rt.list_tasks(Some(&proj_id));
    let imp_proj = list
        .iter()
        .find(|t| t.snapshot.task_id == implicit.task_id)
        .expect("projected implicit");
    let imp_json: Value = serde_json::to_value(imp_proj).expect("serialize implicit");
    assert_eq!(imp_proj.semantic_stage, "等待定时唤醒");
    assert_eq!(
        imp_json.get("waitFireAt").and_then(Value::as_str),
        Some(timer.fire_at.as_str()),
        "implicit task waiting on timer must project waitFireAt: {imp_json}"
    );
    assert!(
        imp_json
            .get("waitDetail")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("只读核对上海 19:45 自然晚报备稿")),
        "implicit task waiting on timer must project timer reason in waitDetail: {imp_json}"
    );

    let exp_proj = list
        .iter()
        .find(|t| t.snapshot.task_id == explicit.task_id)
        .expect("projected explicit");
    let exp_json: Value = serde_json::to_value(exp_proj).expect("serialize explicit");
    assert_eq!(
        exp_proj.semantic_stage, "等待后台编排",
        "explicit task with live delegated implicit peer must NOT fall through to 等待审查: {exp_json}"
    );
    assert!(
        exp_json
            .get("waitDetail")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("恢复 Ego 后台采集") && s.contains("等待定时唤醒")),
        "explicit task waitDetail must name delegated peer and its wait stage: {exp_json}"
    );
    let close_enabled = exp_proj
        .available_operations
        .iter()
        .find(|op| format!("{:?}", op.op) == "Close")
        .map(|op| op.enabled);
    assert_eq!(
        close_enabled,
        Some(false),
        "explicit task with live delegated peer must reflect has_live_subtasks in available_operations"
    );

    rt.cancel_timer_by_id(&timer.timer_id);

    // Outgoing ticket wait projection (CEO-style task with no children/peers, only an open ticket)
    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "已受理跨项目工单跟踪".into(),
                directive: "Track cross-project ticket".into(),
                project_id: Some("global".into()),
                creator_id: Some("user".into()),
                initial_owner: Some("global:ceo".into()),
                agent_key: Some("global:ceo".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create ceo task")
        .snapshot;
    let (ticket, _) = rt
        .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput {
            target_proj: &proj_id,
            kind: "bug",
            title: "续验真机冷启",
            description: "Need real device cold-start proof",
            requested_assignee: Some(&explicit_key),
            from_agent_key: "global:ceo",
            from_task_id: Some(&ceo_task.task_id),
            bug_ids: &[],
            remote_origin: None,
            suppress_explicit_wakeup: true,
            pre_admitted: None,
        })
        .expect("create ticket");
    put_task_in_waiting(&rt, &ceo_task.task_id, "等待跨项目工单回执", None);

    let global_list = rt.list_tasks(Some("global"));
    let ceo_proj = global_list
        .iter()
        .find(|t| t.snapshot.task_id == ceo_task.task_id)
        .expect("projected ceo task");
    let ceo_json: Value = serde_json::to_value(ceo_proj).expect("serialize ceo");
    assert_eq!(
        ceo_proj.semantic_stage, "等待跨项目工单",
        "CEO task with open outgoing ticket must report 等待跨项目工单: {ceo_json}"
    );
    assert!(
        ceo_json
            .get("waitDetail")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains(&ticket.ticket_id) && s.contains("续验真机冷启")),
        "CEO task waitDetail must include ticket id and title: {ceo_json}"
    );

    // Dead-wait anomaly (zero structural wait sources)
    let orphan = rt
        .create_task(
            TaskCreateInput {
                title: "孤立空等任务".into(),
                directive: "Orphan wait test".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create orphan")
        .snapshot;
    put_task_in_waiting(&rt, &orphan.task_id, "无目标等待", None);
    let list_after = rt.list_tasks(Some(&proj_id));
    let orphan_proj = list_after
        .iter()
        .find(|t| t.snapshot.task_id == orphan.task_id)
        .expect("projected orphan");
    let orphan_json: Value = serde_json::to_value(orphan_proj).expect("serialize orphan");
    assert_eq!(
        orphan_proj.semantic_stage, "空等异常（无等待目标）",
        "structurally wake-less waiting task must report 空等异常（无等待目标）: {orphan_json}"
    );
    assert!(
        orphan_json
            .get("waitDetail")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("无在途")),
        "structurally wake-less waiting task must explain absence of wait targets: {orphan_json}"
    );
}
