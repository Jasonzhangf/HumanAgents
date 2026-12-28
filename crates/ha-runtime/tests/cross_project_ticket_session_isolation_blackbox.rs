use ha_runtime::StructuredTicketCreateInput;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::ToolCall;
use serde_json::json;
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
        "ha-ticket-iso-{tag}-{}",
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

fn to_args(v: serde_json::Value) -> BTreeMap<String, serde_json::Value> {
    v.as_object()
        .cloned()
        .expect("object args")
        .into_iter()
        .collect()
}

fn seed_human_main_session(
    rt: &Arc<KernelRuntime>,
    proj_id: &str,
    explicit_ak: &str,
    close_task: bool,
) -> (String, usize) {
    rt.select_chat_session(explicit_ak, "main")
        .expect("ensure main session");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "修复双快照审计问题".into(),
                directive: "继续修复本项目的双快照审计问题".into(),
                project_id: Some(proj_id.to_string()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_ak.to_string()),
                agent_key: Some(explicit_ak.to_string()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create human main task");
    let tid = task.snapshot.task_id.clone();
    if close_task {
        rt.close_task_by_actor_with_result(&tid, explicit_ak, "succeeded", Some("已完成"), None)
            .expect("close human main task");
    }
    rt.append_chat("user", "本项目 main 会话历史消息", Some(explicit_ak), Some(&tid), &[]);
    let msg_count = rt
        .read_chat_history_for_session(Some(explicit_ak), Some("main"))
        .len();
    (tid, msg_count)
}

#[tokio::test]
async fn cross_project_ticket_isolates_from_closed_main_session_and_blocks_auto_rename() {
    let (rt, dir) = make_temp_runtime("closed-main");
    let ws_fl = rt.create_workspace_with_machine("FlClash", dir.to_str().unwrap(), None, None);
    let ws_zt = rt.create_workspace_with_machine("zterm", dir.to_str().unwrap(), None, None);
    let proj_fl = ws_fl.projects[0].id.clone();
    let proj_zt = ws_zt.projects[0].id.clone();
    let initial_zt_name = rt
        .find_project_name(&proj_zt)
        .expect("initial zterm project name");
    let exp_fl = format!("{proj_fl}:explicit");
    let exp_zt = format!("{proj_zt}:explicit");

    let (main_tid, main_msgs_before) = seed_human_main_session(&rt, &proj_zt, &exp_zt, true);

    let (ticket, created) = rt
        .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput { target_proj: &proj_zt, kind: "feature", title: "为 FlClash 提供独立 OTA 接口", description: "需要授权和发布回读接口", requested_assignee: Some(&exp_zt), from_agent_key: &exp_fl, from_task_id: None, bug_ids: &[], remote_origin: None, suppress_explicit_wakeup: false, pre_admitted: None })
        .expect("create cross-project ticket");
    assert!(created);

    let expected_sid = ha_types::ticket_session_id(&ticket.ticket_id);
    assert_ne!(expected_sid, "main");

    // Main task must NOT be reopened or bound to the foreign ticket.
    let main_after = rt.get_task(&main_tid).expect("main task exists").snapshot;
    assert_eq!(main_after.stage, Some(ha_types::TaskStage::Closed));
    assert!(
        main_after.ticket_id.is_none(),
        "main task ticket_id must stay None, got {:?}",
        main_after.ticket_id
    );

    // Main chat history must be untouched.
    let main_msgs_after = rt
        .read_chat_history_for_session(Some(&exp_zt), Some("main"))
        .len();
    assert_eq!(main_msgs_after, main_msgs_before, "main chat polluted by cross-project ticket");

    // Ticket triage task must live in the dedicated sub-session.
    let triage_task = rt
        .list_tasks(Some(&proj_zt))
        .into_iter()
        .find(|t| {
            t.snapshot.ticket_id.as_deref() == Some(ticket.ticket_id.as_str())
                && t.snapshot.agent_key.as_deref() == Some(exp_zt.as_str())
        })
        .expect("triage task created in ticket sub-session")
        .snapshot;
    assert_eq!(
        triage_task.session_id.as_deref(),
        Some(expected_sid.as_str())
    );

    // Sub-session metadata and system origin banner must exist.
    let sessions = rt.list_sessions_for_agent(&exp_zt, false, Some(20));
    let sub_rec = sessions
        .iter()
        .find(|s| s.session_id == expected_sid)
        .expect("ticket sub-session must be registered");
    assert!(sub_rec.is_sub_session);
    assert!(sub_rec.title.contains("FlClash"), "title={}", sub_rec.title);
    let sub_msgs = rt.read_chat_history_for_session(Some(&exp_zt), Some(&expected_sid));
    let sub_joined = serde_json::to_string(&sub_msgs).unwrap();
    assert!(
        sub_joined.contains(&ticket.ticket_id) && sub_joined.contains("FlClash"),
        "origin banner missing in ticket sub-session: {sub_joined}"
    );

    // append_chat for triage task routes to ticket sub-session, never main.
    rt.append_chat(
        "assistant",
        "FlClash 独立接口已开始评估",
        Some(&exp_zt),
        Some(&triage_task.task_id),
        &[],
    );
    assert_eq!(
        rt.read_chat_history_for_session(Some(&exp_zt), Some("main"))
            .len(),
        main_msgs_before
    );
    let sub_msgs_after = rt.read_chat_history_for_session(Some(&exp_zt), Some(&expected_sid));
    assert!(
        serde_json::to_string(&sub_msgs_after)
            .unwrap()
            .contains("FlClash 独立接口已开始评估")
    );

    // Re-creating/re-waking the same ticket via the public entry is idempotent and leaves main untouched.
    let _ = rt.create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput { target_proj: &proj_zt, kind: "feature", title: "为 FlClash 提供独立 OTA 接口", description: "需要授权和发布回读接口", requested_assignee: Some(&exp_zt), from_agent_key: &exp_fl, from_task_id: None, bug_ids: &[], remote_origin: None, suppress_explicit_wakeup: false, pre_admitted: None });
    assert_eq!(
        rt.read_chat_history_for_session(Some(&exp_zt), Some("main"))
            .len(),
        main_msgs_before
    );
    let sub_boundary_count = rt
        .read_chat_history_for_session(Some(&exp_zt), Some(&expected_sid))
        .iter()
        .filter(|m| m.data.get("isSessionBoundary").and_then(|v| v.as_bool()) == Some(true))
        .count();
    assert!(sub_boundary_count <= 1, "duplicate boundary messages: {sub_boundary_count}");

    // Ticket task and sub-session task must NOT auto-rename unlocked project.
    assert!(!ha_runtime::KernelRuntime::can_auto_rename_project_from_task(&triage_task));
    let mut sub_no_tkt = triage_task.clone();
    sub_no_tkt.ticket_id = None;
    assert!(!ha_runtime::KernelRuntime::can_auto_rename_project_from_task(&sub_no_tkt));
    let proj_name_after = rt.find_project_name(&proj_zt);
    assert_eq!(proj_name_after.as_deref(), Some(initial_zt_name.as_str()));

    let _ = ha_store::remove_dir_all_if_exists(&dir);
}

#[tokio::test]
async fn task_create_cross_project_isolates_from_active_main_session_and_propagates_to_implicit() {
    let (rt, dir) = make_temp_runtime("active-main-task-create");
    let ws_fl = rt.create_workspace_with_machine("FlClash", dir.to_str().unwrap(), None, None);
    let ws_zt = rt.create_workspace_with_machine("zterm", dir.to_str().unwrap(), None, None);
    let proj_fl = ws_fl.projects[0].id.clone();
    let proj_zt = ws_zt.projects[0].id.clone();
    let exp_fl = format!("{proj_fl}:explicit");
    let exp_zt = format!("{proj_zt}:explicit");

    let (zt_main_tid, zt_main_msgs_before) = seed_human_main_session(&rt, &proj_zt, &exp_zt, false);
    let (fl_main_tid, _) = seed_human_main_session(&rt, &proj_fl, &exp_fl, false);
    let fl_snap = rt.get_task(&fl_main_tid).unwrap().snapshot;

    let spawn_out = rt
        .handle_kernel_tool(
            &fl_main_tid,
            &fl_snap,
            &exp_fl,
            &ToolCall {
                call_id: "cross-1".into(),
                name: "swarm.spawn".into(),
                arguments: to_args(json!({
                    "projectId": proj_zt,
                    "toAgentKey": exp_zt,
                    "taskKind": "feature",
                    "title": "FlClash 独立更新源",
                    "directive": "设计并验证独立 OTA 接口"
                })),
            },
            &[],
        )
        .await
        .expect("swarm.spawn should return ToolResult");
    assert!(spawn_out.ok, "swarm.spawn failed: {:?}", spawn_out.output);

    let zt_main_after = rt.get_task(&zt_main_tid).unwrap().snapshot;
    assert!(
        zt_main_after.ticket_id.is_none(),
        "active main task in target project must not receive foreign ticketId"
    );
    assert_eq!(
        rt.read_chat_history_for_session(Some(&exp_zt), Some("main"))
            .len(),
        zt_main_msgs_before
    );

    let triage = rt
        .list_tasks(Some(&proj_zt))
        .into_iter()
        .find(|t| {
            t.snapshot.agent_key.as_deref() == Some(exp_zt.as_str())
                && t.snapshot.ticket_id.is_some()
        })
        .expect("cross-project triage task must exist")
        .snapshot;
    let ticket_sid = triage.session_id.clone().expect("ticket session_id must be set");
    assert_ne!(ticket_sid, "main");
    assert!(ticket_sid.starts_with("tkt-"));

    // Child :implicit task spawned from triage must inherit the ticket sub-session ID.
    let child_out = rt
        .handle_kernel_tool(
            &triage.task_id,
            &triage,
            &exp_zt,
            &ToolCall {
                call_id: "child-1".into(),
                name: "swarm.spawn".into(),
                arguments: to_args(json!({
                    "projectId": proj_zt,
                    "toAgentKey": format!("{proj_zt}:implicit"),
                    "taskKind": "feature",
                    "title": "实现 FlClash 授权接口",
                    "directive": "隔离实现"
                })),
            },
            &[],
        )
        .await
        .expect("child spawn should return ToolResult");
    assert!(child_out.ok, "child spawn failed: {:?}", child_out.output);
    let child = rt
        .list_tasks(Some(&proj_zt))
        .into_iter()
        .find(|t| t.snapshot.agent_key.as_deref() == Some(&format!("{proj_zt}:implicit")))
        .expect("implicit child task must exist")
        .snapshot;
    assert_eq!(child.session_id.as_deref(), Some(ticket_sid.as_str()));

    let _ = ha_store::remove_dir_all_if_exists(&dir);
}
