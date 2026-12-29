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
        "ha-session-iso-{tag}-{}",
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
async fn swarm_spawn_inherits_parent_session_id_and_isolates_live_slot() {
    let (rt, dir) = make_temp_runtime("spawn");
    let explicit_key = "proj-iso:explicit".to_string();
    rt.select_chat_session(&explicit_key, "main")
        .expect("ensure main session");
    let created_sess = rt
        .create_chat_session(&explicit_key, Some("Side Session"), Some("side"))
        .expect("create new session");
    let new_sid = created_sess.session_id.as_str();

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Parent in new session".into(),
                directive: "Run task in new session".into(),
                project_id: Some("proj-iso".into()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                session_id: Some(new_sid.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent task");

    let args: BTreeMap<String, serde_json::Value> = json!({
        "title": "Child Worker in New Session",
        "directive": "Implement isolated change",
        "writeScope": ["src/iso.rs"],
    })
    .as_object()
    .cloned()
    .expect("object args")
    .into_iter()
    .collect();

    let spawn_out = rt
        .handle_kernel_tool(
            &parent.snapshot.task_id,
            &parent.snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "sw-iso-1".into(),
                name: "swarm.spawn".into(),
                arguments: args,
            },
            &[],
        )
        .await
        .expect("swarm.spawn succeeds");
    assert!(spawn_out.ok, "swarm.spawn failed: {}", spawn_out.output);
    let parsed: serde_json::Value =
        serde_json::from_str(&spawn_out.output).expect("parse spawn output");
    let child_tid = parsed["taskId"]
        .as_str()
        .or_else(|| parsed["task"]["taskId"].as_str())
        .expect("child taskId");
    let child = rt.get_task(child_tid).expect("child task exists");
    assert_eq!(
        child.snapshot.session_id.as_deref(),
        Some(new_sid),
        "child spawned from parent in {new_sid} must inherit session_id"
    );

    let sessions = rt.list_sessions_json_for_agent(&explicit_key, false, None);
    let main_entry = sessions
        .iter()
        .find(|s| s["sessionId"] == "main")
        .expect("main session present");
    let new_entry = sessions
        .iter()
        .find(|s| s["sessionId"] == new_sid)
        .expect("new session present");
    assert_eq!(main_entry["hasLiveTask"], json!(false));
    assert_eq!(
        new_entry["hasLiveTask"],
        json!(false),
        "inactive Created task must not be projected as a live/running session slot"
    );

    let rm_res = std::fs::remove_dir_all(&dir);
    assert!(rm_res.is_ok(), "cleanup temp dir failed: {rm_res:?}");
}
