use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{ChatReceiveRequest, CreateTrustLevel, KernelRuntime};
use ha_types::{TaskStatus, ToolCall};
use serde_json::json;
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
async fn single_external_ingress_transfers_on_new_and_prompts_on_revive() {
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

    // 2. Create new session (/new equivalent): automatically transfers External Ingress
    //    WITHOUT stopping old_main_task.
    let new_sess = rt
        .create_chat_session(&exp_a, Some("New Active Session"), Some("new"))
        .expect("create new session");
    let new_sid = new_sess.session_id.as_str();
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), new_sid);
    let still_live = rt
        .get_task(&old_main_task.snapshot.task_id)
        .expect("old main task still exists");
    assert_ne!(still_live.snapshot.status, TaskStatus::Stopped);

    let sessions = rt.list_sessions_json_for_agent(&exp_a, false, None);
    let main_entry = sessions.iter().find(|s| s["sessionId"] == "main").unwrap();
    let new_entry = sessions.iter().find(|s| s["sessionId"] == new_sid).unwrap();
    assert_eq!(main_entry["acceptsExternalIngress"], json!(false));
    assert_eq!(new_entry["acceptsExternalIngress"], json!(true));

    // 3. Selecting old main session is read-only and does NOT steal ingress.
    let _selected = rt
        .select_chat_session(&exp_a, "main")
        .expect("read-only select main");
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), new_sid);

    // 4. External role-addressed comm.send from proj-b -> proj-a:explicit (no sessionId, no taskId)
    //    MUST create wake task in `new_sid` instead of coalescing into old main task.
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
    let woken_tid = comm_json["wokenTaskId"].as_str().expect("wokenTaskId");
    assert_ne!(
        woken_tid, old_main_task.snapshot.task_id,
        "external comm.send must NOT coalesce into non-ingress old main task"
    );
    let woken_task = rt.get_task(woken_tid).expect("woken task exists");
    assert_eq!(woken_task.snapshot.session_id.as_deref(), Some(new_sid));

    // 5. Chat intake targeting old non-ingress main session without confirmation returns prompt.
    let blocked_chat = rt
        .receive_chat_with_session(ChatReceiveRequest {
            text: "Continue old thread",
            agent_key: Some(&exp_a),
            session_id: Some("main"),
            task_id: None,
            images: Vec::new(),
            provider_id: None,
            model_override: None,
            mode: Some("steer"),
            interactive_mode: None,
            delivery_event_id: None,
            selected_mcp_servers: Vec::new(),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("chat intake returns confirmation payload");
    assert_eq!(blocked_chat["ok"], json!(false));
    assert_eq!(
        blocked_chat["requiresIngressTransferConfirmation"],
        json!(true)
    );
    assert_eq!(blocked_chat["currentIngressSessionId"], json!(new_sid));
    assert_eq!(blocked_chat["targetSessionId"], json!("main"));
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), new_sid);

    // 6. Revive without confirm prompts; revive with confirm transfers External Ingress back to main.
    let prompt_revive = rt
        .revive_chat_session(&exp_a, "main", false)
        .expect("revive prompt");
    assert_eq!(
        prompt_revive["requiresIngressTransferConfirmation"],
        json!(true)
    );
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), new_sid);

    let confirmed_revive = rt
        .revive_chat_session(&exp_a, "main", true)
        .expect("revive confirmed");
    assert_eq!(confirmed_revive["revived"], json!(true));
    assert_eq!(confirmed_revive["transferredExternalIngress"], json!(true));
    assert_eq!(rt.resolve_external_ingress_session_id(&exp_a), "main");

    // 7. Subsequent comm.send routes strictly to revived `main` (coalesces with old_main_task).
    let comm_out_2 = rt
        .handle_kernel_tool(
            &sender.snapshot.task_id,
            &sender.snapshot,
            &exp_b,
            &ToolCall {
                call_id: "cm-2".into(),
                name: "comm.send".into(),
                arguments: to_args(json!({
                    "toAgentKey": exp_a,
                    "message": "Ping after revive",
                    "subject": "Sync2",
                    "wake": true,
                })),
            },
            &[],
        )
        .await
        .expect("comm.send 2 ok");
    assert!(comm_out_2.ok, "comm.send 2 failed: {}", comm_out_2.output);
    let comm_json_2: serde_json::Value = serde_json::from_str(&comm_out_2.output).unwrap();
    assert_eq!(comm_json_2["targetSessionId"], json!("main"));
    assert_eq!(
        comm_json_2["wokenTaskId"],
        json!(old_main_task.snapshot.task_id)
    );

    ha_store::remove_dir_all_if_exists(&dir).expect("clean temp dir");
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

    ha_store::remove_dir_all_if_exists(&dir).expect("clean temp dir");
}
