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
async fn cross_project_ticket_routes_to_unique_main_session_without_spawning_sub_session_or_auto_renaming() {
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
        .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput {
            target_proj: &proj_zt,
            kind: "feature",
            title: "为 FlClash 提供独立 OTA 接口",
            description: "需要授权和发布回读接口",
            requested_assignee: Some(&exp_zt),
            from_agent_key: &exp_fl,
            from_task_id: None,
            bug_ids: &[],
            remote_origin: None,
            suppress_explicit_wakeup: false,
            pre_admitted: None,
        })
        .expect("create cross-project ticket");
    assert!(created);

    // Zero `#tkt-*` sub-sessions may be created; only the unique `"main"` session exists.
    let all_sessions = rt.list_sessions_for_agent(&exp_zt, true, Some(20));
    assert!(
        all_sessions.iter().all(|s| !s.session_id.starts_with("tkt-")),
        "cross-project ticket must NOT spawn a #tkt-* sub-session, got {:?}",
        all_sessions.iter().map(|s| &s.session_id).collect::<Vec<_>>()
    );
    assert!(all_sessions.iter().any(|s| s.session_id == "main"));

    // The unique main session task itself is reopened/woken with `ticket_wakeup` input.
    let main_after = rt.get_task(&main_tid).expect("main task exists").snapshot;
    assert_eq!(main_after.session_id.as_deref(), Some("main"));
    assert_ne!(main_after.stage, Some(ha_types::TaskStage::Closed));
    assert!(!main_after.last_input_is_human_origin);
    assert_eq!(main_after.ticket_id.as_deref(), Some(ticket.ticket_id.as_str()));
    let main_journal = rt.store.replay(&rt.store.journal_path(&main_tid));
    let wakeup_entries: Vec<_> = main_journal
        .iter()
        .filter(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(|v| v.as_str()) == Some("ticket_wakeup")
                && e.data
                    .get("text")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| t.contains(&ticket.ticket_id))
        })
        .collect();
    assert_eq!(wakeup_entries.len(), 1, "expected exactly 1 ticket_wakeup input on main");

    // Shared human main chat history must not be polluted with a fake `"user"` mirror of the ticket.
    let main_msgs_after = rt
        .read_chat_history_for_session(Some(&exp_zt), Some("main"))
        .len();
    assert_eq!(main_msgs_after, main_msgs_before, "main chat polluted by cross-project ticket");

    // Re-creating/re-waking the same ticket is idempotent and spawns zero `#tkt-*` sub-sessions.
    let _ = rt.create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput {
        target_proj: &proj_zt,
        kind: "feature",
        title: "为 FlClash 提供独立 OTA 接口",
        description: "需要授权和发布回读接口",
        requested_assignee: Some(&exp_zt),
        from_agent_key: &exp_fl,
        from_task_id: None,
        bug_ids: &[],
        remote_origin: None,
        suppress_explicit_wakeup: false,
        pre_admitted: None,
    });
    assert!(
        rt.list_sessions_for_agent(&exp_zt, true, Some(20))
            .iter()
            .all(|s| !s.session_id.starts_with("tkt-"))
    );
    let wakeup_entries_after = rt
        .store
        .replay(&rt.store.journal_path(&main_tid))
        .into_iter()
        .filter(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(|v| v.as_str()) == Some("ticket_wakeup")
                && e.data
                    .get("text")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| t.contains(&ticket.ticket_id))
        })
        .count();
    assert_eq!(wakeup_entries_after, 1, "duplicate ticket wakeup must be idempotent");

    // Ticket wakeup on `"main"` must NOT auto-rename an unlocked project.
    assert!(!ha_runtime::KernelRuntime::can_auto_rename_project_from_task(&main_after));
    let mut sub_no_tkt = main_after.clone();
    sub_no_tkt.session_id = Some("side-1".into());
    assert!(!ha_runtime::KernelRuntime::can_auto_rename_project_from_task(&sub_no_tkt));
    let proj_name_after = rt.find_project_name(&proj_zt);
    assert_eq!(proj_name_after.as_deref(), Some(initial_zt_name.as_str()));

    // A subsequent human message on `"main"` clears the stale foreign `ticket_id` and restores
    // human-origin routing and auto-rename eligibility.
    let human_follow_up = rt
        .create_task(
            TaskCreateInput {
                title: "继续讨论本机配置".into(),
                directive: "回到人类主线继续处理".into(),
                project_id: Some(proj_zt.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_zt.clone()),
                agent_key: Some(exp_zt.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .expect("human follow-up on main")
        .snapshot;
    assert_ne!(human_follow_up.task_id, main_tid);
    assert_eq!(human_follow_up.session_id.as_deref(), Some("main"));
    assert!(
        human_follow_up.ticket_id.is_none(),
        "human message on main must clear stale foreign ticket_id, got {:?}",
        human_follow_up.ticket_id
    );
    assert!(human_follow_up.last_input_is_human_origin);
    assert!(ha_runtime::KernelRuntime::can_auto_rename_project_from_task(&human_follow_up));

    let _ = ha_store::remove_dir_all_if_exists(&dir);
}

#[tokio::test]
async fn task_create_cross_project_coalesces_into_active_main_session_and_preserves_router_dispatch() {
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

    // Zero `#tkt-*` sub-sessions created; the ticket request coalesced into zterm's sole `"main"` task.
    assert!(
        rt.list_sessions_for_agent(&exp_zt, true, Some(20))
            .iter()
            .all(|s| !s.session_id.starts_with("tkt-")),
        "cross-project swarm.spawn must NOT create a #tkt-* sub-session"
    );
    let tickets = rt.list_structured_tickets(Some(&proj_zt));
    assert_eq!(tickets.len(), 1);
    let minted_tkt = tickets[0].ticket_id.clone();
    assert!(
        tickets[0].linked_task_id.is_none(),
        "shared explicit main session must never be bound as 1:1 linked_task_id"
    );
    let zt_main_after = rt.get_task(&zt_main_tid).unwrap().snapshot;
    assert_eq!(zt_main_after.session_id.as_deref(), Some("main"));
    assert_eq!(
        rt.read_chat_history_for_session(Some(&exp_zt), Some("main"))
            .len(),
        zt_main_msgs_before
    );
    let zt_main_journal = rt.store.replay(&rt.store.journal_path(&zt_main_tid));
    assert!(
        zt_main_journal.iter().any(|e| {
            e.kind == "task.input"
                && e.data
                    .get("text")
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| t.contains("FlClash 独立更新源"))
        }),
        "unique main task must receive the cross-project ticket input"
    );

    // Unique interactive Agent routes the ticket to its own `:implicit` worker inside `"main"`,
    // binding `Ticket.linked_task_id` to that dedicated `:implicit` task.
    let child_out = rt
        .handle_kernel_tool(
            &zt_main_tid,
            &zt_main_after,
            &exp_zt,
            &ToolCall {
                call_id: "child-1".into(),
                name: "swarm.spawn".into(),
                arguments: to_args(json!({
                    "projectId": proj_zt,
                    "toAgentKey": format!("{proj_zt}:implicit"),
                    "ticketId": minted_tkt,
                    "taskKind": "feature",
                    "title": "实现 FlClash 授权接口",
                    "directive": "在主会话统筹下派发实现"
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
    assert_eq!(child.session_id.as_deref(), Some("main"));
    assert_eq!(child.ticket_id.as_deref(), Some(minted_tkt.as_str()));
    let ticket_after = rt
        .list_structured_tickets(Some(&proj_zt))
        .into_iter()
        .find(|t| t.ticket_id == minted_tkt)
        .expect("minted ticket exists");
    assert_eq!(
        ticket_after.linked_task_id.as_deref(),
        Some(child.task_id.as_str()),
        "Ticket.linked_task_id must bind the dedicated :implicit task, never the shared main task"
    );

    let _ = ha_store::remove_dir_all_if_exists(&dir);
}
