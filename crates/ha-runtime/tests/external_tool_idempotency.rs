fn test_temp_root() -> std::path::PathBuf {
    let shared = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent");
    if shared.is_dir() {
        shared
    } else {
        std::env::temp_dir().join("humanagent")
    }
}

use ha_runtime::{
    execute_with_external_side_effect_idempotency, match_high_risk_idempotent_external_tool,
};
use ha_types::ToolCall;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn make_store(label: &str) -> (std::path::PathBuf, ha_store::JsonlStore) {
    let dir = test_temp_root().join(format!(
        "tool-idem-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp store dir");
    let store = ha_store::JsonlStore::new(&dir);
    (dir, store)
}

fn make_call(call_id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    let arguments = args
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    ToolCall {
        call_id: call_id.to_string(),
        name: name.to_string(),
        arguments,
    }
}

#[tokio::test]
async fn high_risk_external_tools_execute_at_most_once_per_tool_call_id() {
    let (dir, store) = make_store("high-risk");
    let task_id = "task-idem-1";
    let cases = [
        (
            "call-qq-1",
            "qqbot.send",
            json!({ "text": "[proj] hello" }),
            "qqbot-sent-ok",
        ),
        (
            "call-remote-1",
            "exec.op",
            json!({ "action": "remote_run", "device": "coder2", "command": "uptime" }),
            "remote-exec-ok",
        ),
        (
            "call-mcp-1",
            "mcp.call",
            json!({ "server": "crm", "tool": "create_issue", "arguments": { "title": "x" } }),
            "mcp-write-ok",
        ),
    ];

    for (call_id, name, args, expected_out) in cases {
        let call = make_call(call_id, name, args);
        let wire_hits = Arc::new(AtomicUsize::new(0));

        let hits1 = Arc::clone(&wire_hits);
        let (r1, dedup1) =
            execute_with_external_side_effect_idempotency(&store, task_id, &call, || async move {
                hits1.fetch_add(1, Ordering::SeqCst);
                ha_types::ToolResult {
                    call_id: call_id.to_string(),
                    name: name.to_string(),
                    ok: true,
                    output: expected_out.to_string(),
                    semantic: None,
                }
            })
            .await
            .expect("first execution succeeds");
        assert!(!dedup1);
        assert!(r1.ok);
        assert_eq!(r1.output, expected_out);
        assert_eq!(wire_hits.load(Ordering::SeqCst), 1);

        // Replay exact same tool_call_id: must skip wire execution and return cached output.
        let hits2 = Arc::clone(&wire_hits);
        let (r2, dedup2) =
            execute_with_external_side_effect_idempotency(&store, task_id, &call, || async move {
                hits2.fetch_add(1, Ordering::SeqCst);
                ha_types::ToolResult {
                    call_id: call_id.to_string(),
                    name: name.to_string(),
                    ok: false,
                    output: "MUST_NOT_RUN".to_string(),
                    semantic: None,
                }
            })
            .await
            .expect("replayed execution deduplicates cleanly");
        assert!(dedup2);
        assert!(r2.ok);
        assert_eq!(r2.output, expected_out);
        assert_eq!(wire_hits.load(Ordering::SeqCst), 1);
    }

    // Cross-representation check: unwrapped `remote.exec` with same call_id as `exec.op(remote_run)`.
    let unwrapped_remote = make_call(
        "call-remote-1",
        "remote.exec",
        json!({ "device": "coder2", "command": "uptime" }),
    );
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let (r3, dedup3) = execute_with_external_side_effect_idempotency(
        &store,
        task_id,
        &unwrapped_remote,
        || async move {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            ha_types::ToolResult {
                call_id: "call-remote-1".into(),
                name: "remote.exec".into(),
                ok: false,
                output: "MUST_NOT_RUN".into(),
                semantic: None,
            }
        },
    )
    .await
    .expect("unwrapped remote.exec shares idempotency key");
    assert!(dedup3);
    assert_eq!(r3.output, "remote-exec-ok");
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let entries = store.replay(&store.journal_path(task_id));
    let committed_count = entries
        .iter()
        .filter(|e| e.kind == "tool.side_effect_committed")
        .count();
    assert_eq!(committed_count, 3);

    // Distinct tool_call_id executes independently.
    let second_qq = make_call("call-qq-2", "qqbot.send", json!({ "text": "second" }));
    let (r4, dedup4) =
        execute_with_external_side_effect_idempotency(&store, task_id, &second_qq, || async {
            ha_types::ToolResult {
                call_id: "call-qq-2".into(),
                name: "qqbot.send".into(),
                ok: true,
                output: "qqbot-second-ok".into(),
                semantic: None,
            }
        })
        .await
        .expect("new call_id runs wire executor");
    assert!(!dedup4);
    assert_eq!(r4.output, "qqbot-second-ok");

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn ordinary_local_shell_commands_are_not_intercepted() {
    let (dir, store) = make_store("local-shell");
    let task_id = "task-local-1";
    let local_calls = [
        make_call(
            "call-local-1",
            "exec.op",
            json!({ "action": "run", "command": "echo hi" }),
        ),
        make_call(
            "call-local-2",
            "exec_command",
            json!({ "command": "cargo check" }),
        ),
    ];

    for call in local_calls {
        assert!(
            match_high_risk_idempotent_external_tool(&call).is_none(),
            "local shell `{}` must be excluded from HIGH_RISK_IDEMPOTENT_EXTERNAL_TOOLS",
            call.name
        );
        let wire_hits = Arc::new(AtomicUsize::new(0));
        for attempt in 1..=2 {
            let hits = Arc::clone(&wire_hits);
            let cname = call.name.clone();
            let cid = call.call_id.clone();
            let (res, dedup) = execute_with_external_side_effect_idempotency(
                &store,
                task_id,
                &call,
                || async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    ha_types::ToolResult {
                        call_id: cid,
                        name: cname,
                        ok: true,
                        output: format!("run-{attempt}"),
                        semantic: None,
                    }
                },
            )
            .await
            .expect("local shell runs unintercepted");
            assert!(!dedup);
            assert_eq!(res.output, format!("run-{attempt}"));
        }
        assert_eq!(wire_hits.load(Ordering::SeqCst), 2);
    }

    let entries = store.replay(&store.journal_path(task_id));
    assert!(
        entries.iter().all(|e| e.kind != "tool.side_effect_committed"),
        "ordinary local shell must not emit tool.side_effect_committed WAL markers"
    );
    drop(std::fs::remove_dir_all(&dir));
}
