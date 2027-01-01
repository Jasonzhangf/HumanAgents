use mini_config::entities::{DesignSession, DesignSessionStatus, TaskStatus, WorkspaceRecord};
use mini_config::provider_config::{
    AgentInboxMessage, ChatSessionLedger, ChatSessionRecord, ClusterStatusRecord,
    LearnedPermissionEntry, LearnedPermissionStatus, ManagedExecJob, McpEventSubscription,
    McpServerConfig, MessageRole, ModelMessage, PatrolJobRecord, PatrolSchedule, PatrolScheduleKind,
    ToolIdempotencyRecord, VaultSecretEntry,
};
use mini_store::{append_archive_pack_entry, load_rcc_config, JsonlStore};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-daemon-store-w2-{label}-{}-{n}",
            std::process::id()
        ));
        if p.exists() {
            fs::remove_dir_all(&p).unwrap();
        }
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup failed {}: {err}", self.0.display());
            }
        }
    }
}

#[test]
fn journal_only_task_lenient_fold_and_archive_fallback() {
    let dir = TempDir::new("journal-fold");
    let store = JsonlStore::new(&dir.0);

    // Real `~/.humanagent/tasks/<id>/` with ONLY `journal.jsonl` (no `snapshot.json`).
    let tid = "task-legacy-journal";
    let tdir = store.task_dir(tid);
    fs::create_dir_all(&tdir).unwrap();
    let legacy_lines = [
        r#"{"event":"task.created","timestamp":"2026-12-30T01:00:00Z","legacyExtra":"keep-1"}"#,
        r#"{"seq":2,"ts":"2026-12-30T01:01:00Z","kind":"task.started","data":{"owner":"worker-9"},"futureTag":true}"#,
        r#"{"seq":3,"ts":"2026-12-30T01:02:00Z","kind":"task.completed"}"#,
    ]
    .join("\n");
    fs::write(store.journal_path(tid), format!("{legacy_lines}\n")).unwrap();

    assert_eq!(store.list_task_ids().unwrap(), vec![tid.to_string()]);

    let journal = store.read_journal(tid).unwrap();
    assert_eq!(journal.records.len(), 3);
    assert_eq!(journal.records[0].kind, "task.created");
    assert_eq!(journal.records[0].extra.get("legacyExtra"), Some(&json!("keep-1")));
    assert_eq!(journal.records[1].extra.get("futureTag"), Some(&json!(true)));

    let folded = store
        .rebuild_task_snapshot_from_journal(tid, |snap, entry| {
            if entry.kind == "task.started" {
                snap.status = TaskStatus::Running;
                if let Some(owner) = entry.data.get("owner").and_then(|v| v.as_str()) {
                    snap.current_owner = owner.to_string();
                }
            } else if entry.kind == "task.completed" {
                snap.status = TaskStatus::Succeeded;
            }
        })
        .unwrap()
        .unwrap();
    assert_eq!(folded.status, TaskStatus::Succeeded);
    assert_eq!(folded.current_owner, "worker-9");
    assert_eq!(folded.created_at, "2026-12-30T01:00:00Z");
    assert_eq!(folded.updated_at, "2026-12-30T01:02:00Z");

    // Default `rebuild_snapshot()` MUST include journal-only tasks without `snapshot.json`.
    let snap = store.rebuild_snapshot().unwrap();
    assert!(snap.tasks.contains_key(tid));

    // Also verify archived journal-only task folds transparently via `.pack.jsonl`/`.idx`.
    let cold_id = "task-cold-fold";
    append_archive_pack_entry(
        &store.archive_dir().join("2026-12"),
        "proj",
        cold_id,
        "journal.jsonl",
        "{\"event\":\"task.queued\",\"timestamp\":\"2026-12-01T00:00:00Z\"}\n",
    )
    .unwrap();
    let cold = store
        .rebuild_task_snapshot_from_journal(cold_id, |s, e| {
            if e.kind == "task.queued" {
                s.status = TaskStatus::Queued;
            }
        })
        .unwrap()
        .unwrap();
    assert_eq!(cold.status, TaskStatus::Queued);

    // WAL-authoritative invariant: when BOTH `snapshot.json` and `journal.jsonl` exist,
    // `journal.jsonl` takes precedence so a stale/dirty `snapshot.json` cannot resurrect archived tasks.
    let both_id = "task-both-snap-and-journal";
    let mut existing_snap = folded.clone();
    existing_snap.task_id = both_id.to_string();
    existing_snap.status = TaskStatus::Running;
    existing_snap.owner_epoch = 4;
    store.save_task(&existing_snap).unwrap();
    store
        .append_journal_entry(both_id, "task.created", BTreeMap::new())
        .unwrap();
    store
        .append_journal_entry(both_id, "task.archived", BTreeMap::new())
        .unwrap();
    let rebuilt = store
        .rebuild_snapshot_with_folder(|s, e| {
            if e.kind == "task.created" {
                s.status = TaskStatus::Created;
                s.owner_epoch = 0;
            }
            if e.kind == "task.archived" {
                s.extra.insert("archived".to_string(), json!(true));
            }
        })
        .unwrap();
    let got_both = rebuilt.tasks.get(both_id).unwrap();
    assert_eq!(got_both.status, TaskStatus::Created);
    assert_eq!(got_both.owner_epoch, 0);
    assert_eq!(got_both.extra.get("archived"), Some(&json!(true)));
}

#[test]
fn config_toml_and_rcc_fixture_preserve_unknown_fields() {
    let dir = TempDir::new("config-rcc");
    let store = JsonlStore::new(&dir.0);

    let toml_text = r#"
# Top-level comment
default_provider_id = "rcc-main"
context_window_tokens = 200000
future_top_flag = true

[provider]
kind = "http"
base_url = "https://example.com/v1#keep-fragment" # inline comment
model = "claude-test"
models = ["claude-test", "gpt-test"]

[providers.rcc-main]
kind = "http"
protocol = "anthropic"
base_url = "http://127.0.0.1:8317"
api_key = "sk-test"
enabled = true
custom_provider_key = "keep-me"

[subagents.worker]
provider = "rcc-main"
model = "claude-test"
fallback_providers = ["backup"]

[projects.humanagent]
default_provider = "rcc-main"
default_model = "claude-test"

[sandbox]
allow_network = false
"#;
    store.save_config_toml(toml_text).unwrap();
    let cfg = store.load_kernel_config_toml().unwrap();
    assert_eq!(cfg.default_provider_id.as_deref(), Some("rcc-main"));
    assert_eq!(cfg.context_window_tokens, 200_000);
    assert_eq!(cfg.extra.get("future_top_flag"), Some(&json!(true)));
    assert_eq!(
        cfg.provider_pool["default"].base_url.as_deref(),
        Some("https://example.com/v1#keep-fragment")
    );
    assert_eq!(
        cfg.provider_pool["rcc-main"].extra.get("custom_provider_key"),
        Some(&json!("keep-me"))
    );
    assert_eq!(cfg.subagent_defaults["worker"].fallback_providers, vec!["backup"]);
    assert_eq!(cfg.project_provider_overrides["humanagent"].default_model.as_deref(), Some("claude-test"));
    assert_eq!(cfg.extra["sandbox"]["allow_network"], json!(false));

    let rcc_path = dir.0.join(".rcc");
    fs::write(
        &rcc_path,
        r#"{
  "host": "127.0.0.1",
  "port": 8317,
  "providers": {
    "main": {
      "protocol": "openai",
      "baseUrl": "http://127.0.0.1:8317/v1",
      "models": ["m1"],
      "rccFuture": 7
    }
  },
  "poolMeta": "preserved"
}"#,
    )
    .unwrap();
    let rcc = load_rcc_config(&rcc_path).unwrap().unwrap();
    assert_eq!(rcc.port, Some(8317));
    assert_eq!(rcc.extra.get("poolMeta"), Some(&json!("preserved")));
    assert_eq!(rcc.providers["main"].extra.get("rccFuture"), Some(&json!(7)));
}

#[test]
fn chat_sessions_and_auxiliary_ledgers_and_tool_idempotency() {
    let dir = TempDir::new("aux-ledgers");
    let store = JsonlStore::new(&dir.0);

    // Multi-session chat ledger + history JSONL
    let mut ledger = ChatSessionLedger::default();
    ledger.sessions.insert(
        "s1".to_string(),
        ChatSessionRecord {
            session_id: "s1".to_string(),
            agent_key: "proj:explicit".to_string(),
            project_id: "proj".to_string(),
            role: "explicit".to_string(),
            is_main: true,
            is_sub_session: false,
            title: "Main".to_string(),
            created_at: "2026-12-31T00:00:00Z".to_string(),
            updated_at: "2026-12-31T00:00:00Z".to_string(),
            last_message_preview: Some("hi".to_string()),
            message_count: 1,
            archived: false,
            extra: BTreeMap::from([("chatExtra".to_string(), json!("yes"))]),
        },
    );
    store.save_chat_sessions(&ledger).unwrap();
    assert_eq!(
        store.load_chat_sessions().unwrap().sessions["s1"].extra.get("chatExtra"),
        Some(&json!("yes"))
    );

    let msg1 = ModelMessage {
        role: MessageRole::User,
        content: "hello".to_string(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        extra: BTreeMap::from([("mExtra".to_string(), json!(1))]),
    };
    store.append_chat_message("proj:explicit", "s1", &msg1).unwrap();
    let hist = store.read_chat_history("proj:explicit", "s1").unwrap();
    assert_eq!(hist.records.len(), 1);
    assert_eq!(hist.records[0].content, "hello");
    assert_eq!(hist.records[0].extra.get("mExtra"), Some(&json!(1)));

    // Workspaces JSON + legacy MCP/Vault fallbacks
    store
        .save_workspaces_json(&[WorkspaceRecord {
            project_id: "p1".to_string(),
            name: "Proj 1".to_string(),
            path: "/tmp/never-used".to_string(),
            created_at: "2026-12-31T00:00:00Z".to_string(),
            extra: BTreeMap::new(),
        }])
        .unwrap();
    assert_eq!(store.load_workspaces_json().unwrap().len(), 1);

    let legacy_mcp = vec![McpServerConfig {
        name: "srv1".to_string(),
        transport: Some("stdio".to_string()),
        command: Some("mcp-bin".to_string()),
        args: Vec::new(),
        cwd: None,
        env: BTreeMap::new(),
        url: None,
        headers: BTreeMap::new(),
        enabled: true,
        description: None,
        extra: BTreeMap::new(),
    }];
    store
        .save_json_locked(&store.mcp_servers_legacy_path(), &legacy_mcp)
        .unwrap();
    assert_eq!(store.load_mcp_configs().unwrap()[0].name, "srv1");

    let legacy_vault = vec![VaultSecretEntry {
        device_key: "dev-1".to_string(),
        label: Some("lab".to_string()),
        username: None,
        sudo_password: None,
        ssh_password: None,
        storage_secret: None,
        env_secrets: BTreeMap::new(),
        updated_at: None,
        extra: BTreeMap::new(),
    }];
    store
        .save_json_locked(&store.vault_legacy_path(), &legacy_vault)
        .unwrap();
    assert_eq!(store.load_vault().unwrap()[0].device_key, "dev-1");

    // Remaining auxiliary ledgers
    store
        .save_agent_inbox(&[AgentInboxMessage {
            item_id: "in-1".to_string(),
            to_agent_key: "proj:explicit".to_string(),
            from_agent_key: "patrol".to_string(),
            project_id: Some("proj".to_string()),
            subject: None,
            body: "ping".to_string(),
            status: "pending".to_string(),
            created_at: "2026-12-31T00:00:00Z".to_string(),
            delivered_at: None,
            extra: BTreeMap::new(),
        }])
        .unwrap();
    assert_eq!(store.load_agent_inbox().unwrap().len(), 1);

    store
        .save_design_file(&DesignSession {
            design_id: "d-1".to_string(),
            project_id: "proj".to_string(),
            title: "Design".to_string(),
            goal: "Align".to_string(),
            current_round: 1,
            round_budget: 3,
            status: DesignSessionStatus::Ready,
            doc_path: None,
            final_design_markdown: None,
            created_at: "2026-12-31T00:00:00Z".to_string(),
            updated_at: "2026-12-31T00:00:00Z".to_string(),
            extra: BTreeMap::new(),
        })
        .unwrap();
    assert_eq!(store.list_design_files().unwrap().len(), 1);
    assert!(store.load_design_file("d-1").unwrap().is_some());

    store
        .save_managed_exec_jobs(&[ManagedExecJob {
            job_id: "j-1".to_string(),
            task_id: "t-1".to_string(),
            command: "echo hi".to_string(),
            cwd: None,
            status: "running".to_string(),
            pid: Some(1234),
            exit_code: None,
            started_at: "2026-12-31T00:00:00Z".to_string(),
            finished_at: None,
            extra: BTreeMap::new(),
        }])
        .unwrap();
    assert_eq!(store.load_managed_exec_jobs().unwrap().len(), 1);

    store.save_inference_pause(&json!({"paused": true})).unwrap();
    assert_eq!(store.load_inference_pause().unwrap(), Some(json!({"paused": true})));

    store
        .save_mcp_subscriptions(&[McpEventSubscription {
            subscription_id: "sub-1".to_string(),
            server: "srv1".to_string(),
            event_name: "ev".to_string(),
            arguments: json!({}),
            project_id: "proj".to_string(),
            target_agent_key: "proj:explicit".to_string(),
            workspace_cwd: None,
            delivery_mode: "push".to_string(),
            status: "active".to_string(),
            cursor: None,
            callback_url: None,
            webhook_secret: None,
            ttl_ms: None,
            poll_interval_ms: None,
            extra: BTreeMap::new(),
        }])
        .unwrap();
    assert_eq!(store.load_mcp_subscriptions().unwrap().len(), 1);

    store
        .save_patrol_jobs(&[PatrolJobRecord {
            id: "pat-1".to_string(),
            project_id: "proj".to_string(),
            target_project_ids: Vec::new(),
            title: "Health".to_string(),
            description: String::new(),
            check_prompt: "check".to_string(),
            schedule: PatrolSchedule {
                kind: PatrolScheduleKind::Interval,
                interval_minutes: Some(30),
                time_of_day: None,
                weekdays: Vec::new(),
                timezone: "UTC".to_string(),
                extra: BTreeMap::new(),
            },
            script_command: None,
            script_timeout_secs: None,
            deliver_to_agent_key: "proj:explicit".to_string(),
            enabled: true,
            created_at: "2026-12-31T00:00:00Z".to_string(),
            updated_at: "2026-12-31T00:00:00Z".to_string(),
            next_run_at: None,
            last_run_at: None,
            last_status: None,
            extra: BTreeMap::new(),
        }])
        .unwrap();
    assert_eq!(store.load_patrol_jobs().unwrap().len(), 1);

    store
        .save_cluster_state(&ClusterStatusRecord {
            local_node_id: "n1".to_string(),
            role: "ceo".to_string(),
            lease_epoch: 2,
            active_ceo_node_id: Some("n1".to_string()),
            peers: Vec::new(),
            updated_at: None,
            extra: BTreeMap::new(),
        })
        .unwrap();
    assert_eq!(store.load_cluster_state().unwrap().lease_epoch, 2);

    store
        .save_learned_permissions(&[LearnedPermissionEntry {
            key: "lp-1".to_string(),
            project_id: "proj".to_string(),
            confirm_class: "shell".to_string(),
            canonical_target_prefix: "cargo".to_string(),
            status: LearnedPermissionStatus::Active,
            consecutive_approvals: 3,
            promoted_by: Some("human".to_string()),
            updated_at_ms: 10,
            expires_at_ms: None,
            revoked_reason: None,
            extra: BTreeMap::new(),
        }])
        .unwrap();
    assert_eq!(store.load_learned_permissions().unwrap().len(), 1);

    // tool-idempotency.jsonl Reconcile-Before-Act (latest record wins for tool_call_id)
    assert!(store.find_tool_idempotency("call-42").unwrap().is_none());
    store
        .record_tool_idempotency(&ToolIdempotencyRecord {
            tool_call_id: "call-42".to_string(),
            task_id: "t-1".to_string(),
            tool_name: "qqbot.send".to_string(),
            status: "pending".to_string(),
            outcome: None,
            created_at: "2026-12-31T00:00:00Z".to_string(),
            updated_at: "2026-12-31T00:00:00Z".to_string(),
            extra: BTreeMap::new(),
        })
        .unwrap();
    store
        .record_tool_idempotency(&ToolIdempotencyRecord {
            tool_call_id: "call-42".to_string(),
            task_id: "t-1".to_string(),
            tool_name: "qqbot.send".to_string(),
            status: "completed".to_string(),
            outcome: Some(json!({"messageId": "m-99"})),
            created_at: "2026-12-31T00:00:00Z".to_string(),
            updated_at: "2026-12-31T00:00:01Z".to_string(),
            extra: BTreeMap::from([("idemFuture".to_string(), json!(true))]),
        })
        .unwrap();
    let found = store.find_tool_idempotency("call-42").unwrap().unwrap();
    assert_eq!(found.status, "completed");
    assert_eq!(found.outcome, Some(json!({"messageId": "m-99"})));
    assert_eq!(found.extra.get("idemFuture"), Some(&json!(true)));
}
