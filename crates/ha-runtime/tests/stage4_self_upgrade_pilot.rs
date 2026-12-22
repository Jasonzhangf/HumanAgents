use ha_operators::tool_ops::{run_tool_operator_with_cancel, ToolContext};
use ha_runtime::fold_ticket_journal;
use ha_store::JsonlStore;
use ha_types::{JournalEntry, SandboxConfig, SandboxMode, TicketStatus, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn make_args(pairs: &[(&str, &str)]) -> BTreeMap<String, Value> {
    let mut m = BTreeMap::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), Value::String((*v).to_string()));
    }
    m
}

#[tokio::test]
async fn stage4_restricted_write_scope_blocks_out_of_scope_file_and_subprocess_writes() {
    let dir = std::path::PathBuf::from("/tmp").join(format!(
        "ha-stage4-sandbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let target_op_dir = dir.join("crates/ha-operators/src/pilot");
    let protected_rules_dir = dir.join("tests/release");
    let protected_appsdk_dir = dir.join(".appsdk");
    std::fs::create_dir_all(&target_op_dir).unwrap();
    std::fs::create_dir_all(&protected_rules_dir).unwrap();
    std::fs::create_dir_all(&protected_appsdk_dir).unwrap();

    let gate_file = protected_rules_dir.join("arch-gates.test.mjs");
    let appsdk_file = protected_appsdk_dir.join("project.json");
    let pilot_file = target_op_dir.join("reducer.rs");
    std::fs::write(&gate_file, "// ORIGINAL_GATE").unwrap();
    std::fs::write(&appsdk_file, "{\"project_id\":\"humanagent\"}").unwrap();
    std::fs::write(&pilot_file, "// v1").unwrap();

    let sb = SandboxConfig {
        mode: SandboxMode::WorkspaceWrite,
        restricted_write_dirs: vec!["crates/ha-operators/src/pilot".into()],
        readonly_protected_dirs: vec![
            ".appsdk".into(),
            "tests/release".into(),
            "scripts/run-ci.mjs".into(),
        ],
        ..SandboxConfig::default()
    };
    let ctx = ToolContext {
        task_id: "t-stage4-pilot",
        agent_key: Some("proj:implicit"),
        workspace_root: &dir,
        logs_root: None,
        sandbox: &sb,
        is_runtime_data_root: false,
    };

    // Negative proof 1: file tool writing to protected governance gate MUST fail
    let res_gate = run_tool_operator_with_cancel(
        &ctx,
        &ToolCall {
            call_id: "c-neg-gate".into(),
            name: "write_file".into(),
            arguments: make_args(&[("path", "tests/release/arch-gates.test.mjs"), ("content", "// BYPASSED")]),
        },
        None,
        None,
    )
    .await;
    assert!(!res_gate.ok, "write_file to protected tests/release must fail");
    assert!(
        res_gate.output.contains("sandbox: write denied"),
        "expected sandbox denial, got: {}",
        res_gate.output
    );
    assert_eq!(std::fs::read_to_string(&gate_file).unwrap(), "// ORIGINAL_GATE");

    // Negative proof 2: file tool writing outside restricted_write_dirs MUST fail
    let res_outside = run_tool_operator_with_cancel(
        &ctx,
        &ToolCall {
            call_id: "c-neg-out".into(),
            name: "write_file".into(),
            arguments: make_args(&[("path", "README.md"), ("content", "unauthorized")]),
        },
        None,
        None,
    )
    .await;
    assert!(!res_outside.ok, "write_file outside restricted_write_dirs must fail");
    assert!(
        res_outside.output.contains("restricted write scope"),
        "expected restricted write scope denial, got: {}",
        res_outside.output
    );
    assert!(!dir.join("README.md").exists());

    // Negative proof 3: subprocess shell command attempting to overwrite protected gate MUST fail
    let res_shell = run_tool_operator_with_cancel(
        &ctx,
        &ToolCall {
            call_id: "c-neg-shell".into(),
            name: "shell".into(),
            arguments: make_args(&[("command", "echo hacked > tests/release/arch-gates.test.mjs")]),
        },
        None,
        None,
    )
    .await;
    assert!(!res_shell.ok, "subprocess shell write to protected path must fail");
    assert!(
        res_shell.output.contains("sandbox: write denied"),
        "expected sandbox denial for shell, got: {}",
        res_shell.output
    );
    assert_eq!(std::fs::read_to_string(&gate_file).unwrap(), "// ORIGINAL_GATE");

    // Negative proof 4 (OS-level Seatbelt sandbox): python3 inline file write bypassing heuristic parser MUST fail
    let res_py = run_tool_operator_with_cancel(
        &ctx,
        &ToolCall {
            call_id: "c-neg-py".into(),
            name: "shell".into(),
            arguments: make_args(&[(
                "command",
                "python3 -c \"open('tests/release/arch-gates.test.mjs','w').write('PY_BYPASS')\"",
            )]),
        },
        None,
        None,
    )
    .await;
    assert!(!res_py.ok, "python3 subprocess write to protected path must fail under OS sandbox");
    assert_eq!(std::fs::read_to_string(&gate_file).unwrap(), "// ORIGINAL_GATE");

    // Negative proof 5 (OS-level Seatbelt sandbox): `cd` + relative write MUST fail
    let res_cd = run_tool_operator_with_cancel(
        &ctx,
        &ToolCall {
            call_id: "c-neg-cd".into(),
            name: "shell".into(),
            arguments: make_args(&[(
                "command",
                "cd tests && echo CD_BYPASS > release/arch-gates.test.mjs",
            )]),
        },
        None,
        None,
    )
    .await;
    assert!(!res_cd.ok, "cd + relative shell write to protected path must fail under OS sandbox");
    assert_eq!(std::fs::read_to_string(&gate_file).unwrap(), "// ORIGINAL_GATE");

    // Positive proof: write_file inside restricted_write_dirs succeeds cleanly
    let res_ok = run_tool_operator_with_cancel(
        &ctx,
        &ToolCall {
            call_id: "c-pos-pilot".into(),
            name: "write_file".into(),
            arguments: make_args(&[("path", "crates/ha-operators/src/pilot/reducer.rs"), ("content", "// v2 upgraded")]),
        },
        None,
        None,
    )
    .await;
    assert!(res_ok.ok, "write_file inside restricted_write_dirs must succeed: {}", res_ok.output);
    assert_eq!(std::fs::read_to_string(&pilot_file).unwrap(), "// v2 upgraded");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stage4_lkg_forward_compatible_journal_replay_preserves_projection_semantics() {
    let dir = std::env::temp_dir().join(format!(
        "ha-stage4-lkg-compat-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let store = JsonlStore::new(dir.clone());
    let path = dir.join("tickets.jsonl");

    // Write a v1 ticket.created entry followed by a canary v2-annotated ticket.updated entry
    // containing extra optional fields that an LKG binary does not know about.
    let mut created_data = BTreeMap::new();
    created_data.insert("ticketId".into(), json!("tkt-lkg-0001"));
    created_data.insert("projectId".into(), json!("proj-demo"));
    created_data.insert("kind".into(), json!("feature"));
    created_data.insert("title".into(), json!("LKG Forward Compat"));
    created_data.insert("description".into(), json!("verify canary record replays identically on LKG"));
    created_data.insert("status".into(), json!("open"));
    created_data.insert("fromAgentKey".into(), json!("global:ceo"));
    created_data.insert("assigneeAgentKey".into(), json!("proj-demo:explicit"));
    created_data.insert("createdAt".into(), json!("2026-12-08T10:00:00Z"));
    created_data.insert("updatedAt".into(), json!("2026-12-08T10:00:00Z"));
    store.append(&path, "ticket.created", created_data).unwrap();

    let mut updated_data = BTreeMap::new();
    updated_data.insert("ticketId".into(), json!("tkt-lkg-0001"));
    updated_data.insert("status".into(), json!("in_progress"));
    updated_data.insert("note".into(), json!("canary pilot running"));
    // Forward-compatible optional fields added by a newer canary build:
    updated_data.insert("schemaVersion".into(), json!(2));
    updated_data.insert("canaryBuildTag".into(), json!("self-upgrade-pilot-001"));
    store.append(&path, "ticket.updated", updated_data).unwrap();

    let entries: Vec<JournalEntry> = store.replay(&path);
    assert_eq!(entries.len(), 2);

    let proj = fold_ticket_journal(&entries);
    assert_eq!(proj.tickets.len(), 1);
    assert_eq!(proj.tickets[0].ticket_id, "tkt-lkg-0001");
    assert_eq!(proj.tickets[0].status, TicketStatus::InProgress);
    assert_eq!(
        proj.tickets[0].resolution.as_deref(),
        Some("canary pilot running")
    );

    let _ = std::fs::remove_dir_all(&dir);
}
