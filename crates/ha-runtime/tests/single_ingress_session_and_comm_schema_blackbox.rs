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
        "ha-single-ingress-{tag}-{}",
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

#[tokio::test]
async fn single_external_ingress_stays_on_unique_main_across_side_sessions() {
    let (rt, dir) = make_temp_runtime("ingress");
    let ws_a = rt.create_workspace_with_machine("Alpha", dir.to_str().unwrap(), None, None);
    let ws_b = rt.create_workspace_with_machine("Beta", dir.to_str().unwrap(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let exp_a = format!("{proj_a}:explicit");
    let exp_b = format!("{proj_b}:explicit");

    // 1. Seed main session on proj-a with a live task.
    rt.select_chat_session(&exp_a, "main")
        .expect("ensure main session");
    let old_main_task = rt
        .create_task(
            TaskCreateInput {
                title: "Old main in-flight work".into(),
                directive: "Keep running naturally".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some(exp_a.clone()),
                initial_owner: Some(exp_a.clone()),
                agent_key: Some(exp_a.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create old main task");
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), "main");

    // 2. /new-style session creation now allocates a real fresh session id + independent
    //    journal and transfers the sole external-ingress pointer to it; side sub-sessions
    //    remain unsupported.
    let new_sess = rt
        .create_chat_session(&exp_a, Some("New Session"), Some("new"))
        .expect("new session must be created with a real session id");
    let new_sid = new_sess.session_id.clone();
    assert!(new_sid.starts_with("sess-"), "expected real sess-* id, got {new_sid}");
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), new_sid);
    let side_err = rt
        .create_chat_session(&exp_a, Some("Side Session"), Some("side"))
        .expect_err("side sub-session creation must be rejected");
    assert!(
        side_err.to_string().contains("旁路子会话"),
        "unexpected error: {side_err}"
    );

    let sessions = rt.list_sessions_json_for_agent(&exp_a, false, None);
    let active_entry = sessions
        .iter()
        .find(|s| s["sessionId"] == json!(new_sid))
        .expect("new active session listed");
    assert_eq!(active_entry["acceptsExternalIngress"], json!(true));
    assert!(
        sessions.len() >= 2,
        "old main history remains listed as durable history: {sessions:?}"
    );

    // 3. Reviving a nonexistent legacy side session is rejected cleanly.
    let revive_err = rt
        .revive_chat_session(&exp_a, "sess-legacy-side", true)
        .expect_err("unknown legacy sub-session revive must be rejected");
    assert!(
        revive_err.to_string().contains("未找到会话"),
        "unexpected error: {revive_err}"
    );
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), new_sid);

    // 4. External role-addressed comm.send from proj-b -> proj-a:explicit routes to the
    //    active session and creates a fresh tagged root task (never the old main task).
    let sender = rt
        .create_task(
            TaskCreateInput {
                title: "Sender".into(),
                directive: "Send role message".into(),
                project_id: Some(proj_b.clone()),
                creator_id: Some(exp_b.clone()),
                initial_owner: Some(exp_b.clone()),
                agent_key: Some(exp_b.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create sender task");
    let comm_out = rt
        .handle_kernel_tool(
            &sender.snapshot.task_id,
            &sender.snapshot,
            &exp_b,
            &ToolCall {
                call_id: "cm-1".into(),
                name: "comm.send".into(),
                arguments: to_args(json!({
                    "toAgentKey": exp_a,
                    "message": "Ping alpha",
                    "subject": "Sync",
                    "wake": true,
                })),
            },
            &[],
        )
        .await
        .expect("comm.send ok");
    assert!(comm_out.ok, "comm.send failed: {}", comm_out.output);
    let comm_json: serde_json::Value = serde_json::from_str(&comm_out.output).unwrap();
    assert_eq!(comm_json["targetSessionId"], json!(new_sid));
    let woken_tid = comm_json["wokenTaskId"]
        .as_str()
        .expect("comm.send must report fresh task id")
        .to_string();
    assert_ne!(
        woken_tid, old_main_task.snapshot.task_id,
        "external comm.send must never coalesce into an old task"
    );
    let new_task = rt
        .get_task(&woken_tid)
        .expect("fresh comm task exists")
        .snapshot;
    assert_eq!(new_task.session_id.as_deref(), Some(new_sid.as_str()));
    assert_eq!(new_task.agent_key.as_deref(), Some(exp_a.as_str()));
    assert!(
        new_task.title.contains("Sync") || new_task.directive.contains("Ping alpha"),
        "fresh task carries comm payload: {new_task:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn swarm_send_uses_target_task_id_and_rejects_self_or_missing_target() {
    let (rt, dir) = make_temp_runtime("swarm-schema");
    let ws = rt.create_workspace_with_machine("SwarmSchema", dir.to_str().unwrap(), None, None);
    let proj = ws.projects[0].id.clone();
    let exp = format!("{proj}:explicit");

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent".into(),
                project_id: Some(proj.clone()),
                directive: "Coordinate".into(),
                creator_id: Some(exp.clone()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("parent");
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Child".into(),
                project_id: Some(proj.clone()),
                directive: "Work".into(),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some(exp.clone()),
                initial_owner: Some(exp.clone()),
                agent_key: Some(exp.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("child");
    rt.enqueue_without_drain_for_plugin(&child.snapshot.task_id)
        .expect("mark child queued so it is live in-flight");

    let missing_out = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &exp,
            &ToolCall {
                call_id: "sw-miss".into(),
                name: "swarm.send".into(),
                arguments: to_args(json!({ "message": "Hello" })),
            },
            &[],
        )
        .await
        .expect("call completes");
    assert!(!missing_out.ok);
    assert!(missing_out.output.contains("targetTaskId"));
    assert!(missing_out.output.contains("comm.send"));

    let self_out = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &exp,
            &ToolCall {
                call_id: "sw-self".into(),
                name: "swarm.send".into(),
                arguments: to_args(json!({
                    "targetTaskId": parent.snapshot.task_id,
                    "message": "Oops self",
                })),
            },
            &[],
        )
        .await
        .expect("call completes");
    assert!(!self_out.ok);
    assert!(self_out.output.contains(&child.snapshot.task_id));

    let ok_out = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &exp,
            &ToolCall {
                call_id: "sw-ok".into(),
                name: "swarm.send".into(),
                arguments: to_args(json!({
                    "targetTaskId": child.snapshot.task_id,
                    "message": "Check edge case",
                    "deliveryMode": "queue",
                })),
            },
            &[],
        )
        .await
        .expect("swarm.send ok");
    assert!(ok_out.ok, "swarm.send failed: {}", ok_out.output);
    let parsed: serde_json::Value = serde_json::from_str(&ok_out.output).unwrap();
    assert_eq!(parsed["sent"], json!(true));
    assert_eq!(parsed["taskId"], json!(child.snapshot.task_id));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn bug_center_single_batch_and_force_dispatches_converge_to_sole_explicit_main_task() {
    let (rt, dir) = make_temp_runtime("bug-dispatch-sole-main");
    let ws = rt.create_workspace_with_machine("Alpha", dir.to_str().unwrap(), None, None);
    let proj_a = ws.projects[0].id.clone();
    let exp_a = format!("{proj_a}:explicit");

    rt.select_chat_session(&exp_a, "main")
        .expect("ensure main session");
    let root = rt
        .create_task(
            TaskCreateInput {
                title: "Sole Explicit Main".into(),
                directive: "Interactive main root".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_a.clone()),
                agent_key: Some(exp_a.clone()),
                session_id: Some("main".into()),
                interactive_mode: None,
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create sole explicit main task");
    let root_tid = root.snapshot.task_id.clone();

    let tm_root = rt
        .create_task(
            TaskCreateInput {
                title: "Separate TechMaster".into(),
                directive: "TechMaster root".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_a.clone()),
                agent_key: Some(exp_a.clone()),
                session_id: Some("main".into()),
                interactive_mode: Some(ha_types::InteractiveMode::TechMaster),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create tech_master task");
    let tm_tid = tm_root.snapshot.task_id.clone();

    let mk_bug = |title: &str| {
        ha_runtime::bugs::create_bug_via_chip(&rt, ha_runtime::BugCreateChipInput {
            project_id: Some(&proj_a),
            kind: ha_types::BugKind::Bug,
            title,
            description: "repro",
            severity: Some("p1"),
            source: None,
            tags: vec![],
            evidence: vec![],
            created_by: "user",
        })
        .expect("create bug")
    };
    let bug1 = mk_bug("Bug 1");
    let bug2 = mk_bug("Bug 2");
    let bug3 = mk_bug("Bug 3");
    let bug4 = mk_bug("Bug 4");

    let task_id_of = |r: &serde_json::Value, ptr: &str| -> String {
        let v = ptr.split('.').fold(r.clone(), |acc, seg| {
            if let Ok(idx) = seg.parse::<usize>() {
                acc[idx].clone()
            } else {
                acc[seg].clone()
            }
        });
        v.as_str().expect("taskId string").to_string()
    };

    let r1 = ha_runtime::bugs::dispatch_bug_via_chip(&rt, &bug1.bug_id, "external-agent", false)
        .expect("single dispatch external-agent");
    let id1 = task_id_of(&r1, "taskId");
    assert_ne!(id1, root_tid, "new bug dispatch must create a parallel tagged root");
    assert_eq!(r1["reused"], json!(false));

    let r2 = ha_runtime::bugs::dispatch_bug_via_chip(&rt, &bug2.bug_id, "user", false)
        .expect("single dispatch user");
    let id2 = task_id_of(&r2, "taskId");
    assert_ne!(id2, id1, "each new bug dispatch gets its own root task");
    assert_eq!(r2["reused"], json!(false));

    let r_batch = ha_runtime::bugs::dispatch_bugs_batch_to_explicit(&rt, &[bug3.bug_id.clone(), bug4.bug_id.clone()], "external-agent", false)
        .expect("batch dispatch");
    let batch_id = task_id_of(&r_batch, "batches.0.taskId");
    assert_ne!(batch_id, id2);
    assert_eq!(r_batch["batches"][0]["reused"], json!(false));
    for item in r_batch["dispatched"].as_array().unwrap() {
        assert_eq!(item["taskId"], json!(batch_id));
        assert_eq!(item["reused"], json!(false));
    }

    let r_force = rt
        .dispatch_bugs_to_explicit_with_force(&[bug1.bug_id.clone()], "user", true)
        .expect("force redispatch");
    let force_id = task_id_of(&r_force, "dispatched.0.taskId");
    assert_ne!(force_id, id1, "force redispatch must not collapse into the prior root");
    assert_eq!(r_force["dispatched"][0]["reused"], json!(false));

    let exp_tasks: Vec<_> = rt
        .list_tasks(Some(&proj_a))
        .into_iter()
        .filter(|t| t.snapshot.agent_key.as_deref() == Some(exp_a.as_str()))
        .collect();
    let by_id = |id: &str| {
        exp_tasks
            .iter()
            .find(|t| t.snapshot.task_id == id)
            .unwrap_or_else(|| panic!("missing task {id}"))
            .snapshot
            .clone()
    };
    assert_eq!(by_id(&id1).interactive_mode, None);
    assert_eq!(by_id(&batch_id).interactive_mode, None);
    assert_eq!(by_id(&tm_tid).interactive_mode, Some(ha_types::InteractiveMode::TechMaster));
    assert!(by_id(&tm_tid).bug_ids.is_empty());
    assert!(by_id(&root_tid).bug_ids.is_empty(), "existing root must not absorb new bug dispatches");
    assert!(by_id(&id1).bug_ids.contains(&bug1.bug_id));
    assert!(by_id(&id2).bug_ids.contains(&bug2.bug_id));
    assert!(by_id(&batch_id).bug_ids.contains(&bug3.bug_id));
    assert!(by_id(&batch_id).bug_ids.contains(&bug4.bug_id));
    assert!(by_id(&force_id).bug_ids.contains(&bug1.bug_id));

    let _ = std::fs::remove_dir_all(&dir);
}
