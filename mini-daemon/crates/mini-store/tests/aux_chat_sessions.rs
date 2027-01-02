use mini_store::JsonlStore;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

#[test]
fn list_chat_sessions_dedups_composite_keys_and_filters_task_chats() {
    let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "chat-dedup-test-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(root.join("chat")).expect("mkdir chat");
    fs::create_dir_all(root.join("sessions")).expect("mkdir sessions");
    let store = JsonlStore::new(&root);
    let agent = "proj-x:explicit";
    let ledger = serde_json::json!({
        "sessions": {
            "proj-x:explicit#main": {
                "sessionId": "main",
                "agentKey": agent,
                "projectId": "proj-x",
                "role": "explicit",
                "isMain": true,
                "isSubSession": false,
                "title": "Custom Main Title",
                "createdAt": "2027-01-01T01:00:00Z",
                "updatedAt": "2027-01-01T02:00:00Z",
                "archived": false
            },
            "proj-x:explicit#task-ignored": {
                "sessionId": "task-ignored",
                "agentKey": agent,
                "projectId": "proj-x",
                "role": "explicit",
                "isMain": false,
                "isSubSession": true,
                "title": "Internal",
                "createdAt": "2027-01-01T01:00:00Z",
                "updatedAt": "2027-01-01T03:00:00Z",
                "archived": false
            }
        }
    });
    fs::write(
        store.chat_sessions_path(),
        serde_json::to_vec(&ledger).expect("encode ledger"),
    )
    .expect("write ledger");
    let main_path = store.chat_history_path(agent, "main").expect("main path");
    let task_path = store.chat_history_path(agent, "task-abc123").expect("task path");
    let sess_path = store.chat_history_path(agent, "sess-2").expect("sess-2 path");
    for p in [&main_path, &task_path, &sess_path] {
        fs::write(p, "{}\n").expect("write chat file");
    }

    let sessions = store.list_chat_sessions_for_agent(agent);
    let sids: Vec<&str> = sessions
        .iter()
        .filter_map(|s| s.get("sessionId").and_then(Value::as_str))
        .collect();
    assert_eq!(sids, vec!["main", "sess-2"]);
    assert_eq!(sessions[0]["title"], "Custom Main Title");
    fs::remove_dir_all(&root).expect("cleanup");
}
