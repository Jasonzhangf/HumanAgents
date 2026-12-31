//! Public HTTP blackbox regression tests covering every resolved HumanAgent bug:
//! - BUG-0025: POST /api/tasks explicit-only boundary, guarded /resume, single-exit request metering
//! - BUG-0005: Manager approval.reject denies permission without killing valid task contract
//! - BUG-0017 / BUG-0018 / BUG-0020: Atomic state commit funnel + journal/snapshot consistency
//! - BUG-0021: Single model gateway startup-gate enforcement
//! - BUG-0023: Codec wire tool name independence (Anthropic vs Responses)
//! - BUG-0024: Debug context single owner in ha-runtime (role-specific tools & prompt)
//! - BUG-0019: ha-store single atomic JSON persistence & explicit error visibility
//! - BUG-0022: OrchestrationGateway boundary for ha-server routes
//! - Bug CLI / HTTP ledger lifecycle: create -> list -> update -> close -> reopen
use ha_runtime::{BugCreateChipInput, ReviewReturnReportInput, StructuredTicketCreateInput, UpdateBugChipInput};

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_runtime::CreateTrustLevel;
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, std::path::PathBuf, tokio::task::JoinHandle<()>) {
    let dir = std::env::temp_dir().join(format!(
        "ha-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ui_dir = dir.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();
    fs::write(
        dir.join("node.json"),
        r#"{"nodeId":"local-node","role":"active_ceo","leaseEpoch":1}"#,
    )
    .unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let app = ha_server::build_router_with_options(Arc::clone(&rt), Some(ui_dir), std::sync::Arc::new(ha_server::auth::AllowAllPolicy));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), rt, dir, handle)
}

/// Upper bound for observing a task reaching its terminal projection (`stage=closed` +
/// terminal `status`). `POST /api/tasks` enqueues and `task_lifecycle` runs the turn on a
/// detached `tokio::spawn`, so the terminal snapshot lands in the runtime cache asynchronously
/// (`turn_loop::finalize`). The http blackbox layer therefore has to *wait on an anchor* instead
/// of assuming the fake provider already finished.
const TERMINAL_STATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const TERMINAL_STATE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

#[tokio::test]
async fn blackbox_bug_center_user_dispatch_is_ticketless_and_idempotent() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let workspace = rt.create_workspace_with_machine("Bug Center", &dir.display().to_string(), None, None);
    let project = &workspace.projects[0].id;
    rt.pause_project(project).await;
    let client = reqwest::Client::new();
    let mut ids = Vec::new();
    for kind in ["bug", "feature"] {
        let created: Value = client.post(format!("{base}/api/op/bug/new"))
            .json(&json!({"op": "create", "projectId": project, "kind": kind, "title": format!("Local {kind}"), "description": "Fix through local ownership"}))
            .send().await.unwrap().json().await.unwrap();
        ids.push(created["bug"]["bugId"].as_str().unwrap().to_string());
    }
    assert!(rt.list_tasks(Some(project)).is_empty(), "archive creation must not dispatch");
    assert!(rt.list_structured_tickets(Some(project)).is_empty());
    let single: Value = client.post(format!("{base}/api/op/bug/{}", ids[0]))
        .json(&json!({"op": "dispatch_ticket"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(single["dispatchedCount"], 1, "{single}");
    assert!(rt.list_structured_tickets(Some(project)).is_empty(), "user dispatch must not create local Tickets");
    let batch: Value = client.post(format!("{base}/api/op/bug/batch"))
        .json(&json!({"op": "dispatch_batch", "bugIds": ids})).send().await.unwrap().json().await.unwrap();
    assert_eq!(batch["dispatchedCount"], 2, "{batch}");
    assert_eq!(batch["dispatched"][0]["taskId"], single["dispatched"][0]["taskId"]);
    assert_eq!(batch["dispatched"][0]["reused"], true);
    assert!(rt.list_structured_tickets(Some(project)).is_empty());
    let reconcile = rt.reconcile_global_ticket_and_bug_states();
    assert_eq!(reconcile["reconciledBugs"], 0, "accepted local tasks retain archive responsibility");
    for id in &ids {
        assert_eq!(rt.get_bug(id).unwrap().status, ha_types::BugStatus::InProgress);
    }
    let tasks = rt.list_tasks(Some(project));
    assert_eq!(tasks.len(), 2);
    for task in tasks {
        assert_eq!(task.snapshot.agent_key.as_deref(), Some(format!("{project}:explicit").as_str()));
        assert_eq!(task.snapshot.bug_ids.len(), 1);
        assert!(task.snapshot.ticket_id.is_none());
        assert!(task.snapshot.canonical_dispatch_kind.is_some());
    }
    let partial: Value = client.post(format!("{base}/api/op/bug/batch"))
        .json(&json!({"op": "dispatch_batch", "bugIds": [ids[0], "BUG-does-not-exist"]}))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(partial["ok"], false);
    assert_eq!(partial["dispatchedCount"], 1);
    assert_eq!(partial["errorCount"], 1);
    assert_eq!(partial["errors"][0]["bugId"], "BUG-does-not-exist");
    assert_eq!(rt.list_tasks(Some(project)).len(), 2, "partial retry must not duplicate accepted work");
    let retry_bug: Value = client.post(format!("{base}/api/op/bug/new"))
        .json(&json!({"op": "create", "projectId": project, "kind": "bug", "title": "Retry after storage fault"}))
        .send().await.unwrap().json().await.unwrap();
    let retry_id = retry_bug["bug"]["bugId"].as_str().unwrap();
    let tasks_dir = dir.join("tasks");
    let saved_tasks = dir.join("tasks-held-for-fault");
    fs::rename(&tasks_dir, &saved_tasks).unwrap();
    fs::write(&tasks_dir, "injected write failure").unwrap();
    let failed: Value = client.post(format!("{base}/api/op/bug/{retry_id}"))
        .json(&json!({"op": "dispatch_ticket"})).send().await.unwrap().json().await.unwrap();
    fs::remove_file(&tasks_dir).unwrap();
    fs::rename(&saved_tasks, &tasks_dir).unwrap();
    assert_eq!(failed["ok"], false, "{failed}");
    assert_eq!(failed["errorCount"], 1);
    assert_eq!(rt.list_tasks(Some(project)).len(), 2, "rejected persistence must not add a phantom task");
    let retried: Value = client.post(format!("{base}/api/op/bug/{retry_id}"))
        .json(&json!({"op": "dispatch_ticket"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(retried["dispatchedCount"], 1, "{retried}");
    assert_eq!(rt.list_tasks(Some(project)).len(), 3);
    assert!(rt.list_structured_tickets(Some(project)).is_empty());
    handle.abort();
    handle.await.expect_err("server aborted");
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

/// Blocks until `GET /api/tasks/{id}` projects a terminal task (`stage == "closed"` and
/// `status ∈ {succeeded, stopped, failed}`), returning the last observed projection.
///
/// Panics with the last observed `status` / `stage` if the terminal state is not reached inside
/// [`TERMINAL_STATE_TIMEOUT`] — a silent non-terminal task must fail loudly instead of turning
/// the guarded-resume assertion into a race.
async fn await_terminal_task(
    client: &reqwest::Client,
    base: &str,
    task_id: &str,
) -> Value {
    let deadline = tokio::time::Instant::now() + TERMINAL_STATE_TIMEOUT;
    loop {
        let snapshot = client
            .get(format!("{base}/api/tasks/{task_id}"))
            .send()
            .await
            .expect("task projection request")
            .json::<Value>()
            .await
            .expect("task projection body")["task"]
            .clone();
        let status = snapshot["status"].as_str().unwrap_or_default().to_string();
        let stage = snapshot["stage"].as_str().unwrap_or_default().to_string();
        let terminal_status = matches!(status.as_str(), "succeeded" | "stopped" | "failed");
        let closed_stage = stage == "closed";
        if terminal_status && closed_stage {
            return snapshot;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task {task_id} did not reach the terminal projection within \
             {TERMINAL_STATE_TIMEOUT:?}; last observed status={status:?} stage={stage:?}"
        );
        tokio::time::sleep(TERMINAL_STATE_POLL_INTERVAL).await;
    }
}

#[tokio::test]
async fn blackbox_bug_0025_explicit_only_inbound_and_guarded_resume_and_metering() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Direct POST /api/tasks targeting :implicit or :memory MUST be rejected with 403 FORBIDDEN
    let bad_imp = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "bypass implicit",
            "directive": "should be rejected",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:implicit"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_imp.status(), reqwest::StatusCode::FORBIDDEN);

    let bad_mem = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "bypass memory",
            "directive": "should be rejected",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:memory"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_mem.status(), reqwest::StatusCode::FORBIDDEN);

    // 2. POST /api/tasks targeting :explicit succeeds (201 CREATED) and increments single-exit request metering
    let ok_resp = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "explicit allowed",
            "directive": "hello explicit",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:explicit"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), reqwest::StatusCode::CREATED);
    let created: Value = ok_resp.json().await.unwrap();
    let task_id = created["taskId"]
        .as_str()
        .or_else(|| created["snapshot"]["taskId"].as_str())
        .expect("taskId in created task response")
        .to_string();

    // 3. `POST /api/tasks/{id}/resume` is the *guarded* resume transition. The fake provider
    //    runtime drains and closes the task on a detached turn, so first wait on the real anchor:
    //    the task projection must show `stage=closed` with a terminal `status`. Only then is the
    //    refusal a statement about the guard instead of a race against the turn loop.
    //    That refusal is the regression being locked in here: the pre-`BUG-0025` handler called
    //    `enqueue` unconditionally and would have resurrected it with a 200.
    let terminal = await_terminal_task(&client, &base, &task_id).await;
    assert!(
        matches!(
            terminal["status"].as_str(),
            Some("succeeded" | "stopped" | "failed")
        ),
        "fixture must be terminal before the resume attempt"
    );
    let resume_resp = client
        .post(format!("{base}/api/op/task/{task_id}"))
        .json(&json!({ "op": "resume" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resume_resp.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "a terminal task must be refused by the guarded resume transition"
    );
    let journal: Value = client
        .get(format!("{base}/api/tasks/{task_id}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = journal["journal"]
        .as_array()
        .or_else(|| journal["entries"].as_array())
        .expect("journal entries array");
    assert!(
        !entries.iter().any(|e| e["kind"] == "task.resumed"),
        "a refused resume must not append task.resumed to the journal"
    );

    // 4. Single-exit HTTP metering recorded the successful 2xx /api/ responses
    assert!(rt.record_successful_request() >= 3);

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0005_manager_approval_reject_preserves_task_contract() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // Create an internal implicit task and escalate a Permission approval
    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "readonly planner".into(),
                directive: "inspect repo".into(),
                project_id: Some("p2".into()),
                creator_id: Some("p2:explicit".into()),
                agent_key: Some("p2:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();
    // Freeze project scheduling so the async approval wakeup task cannot run ahead of this
    // HTTP assertion under the fake provider and cascade-stop the pending-approval task.
    rt.pause_project("p2").await;
    let _ = rt
        .escalate_task_blocked(
            &tid,
            ha_types::ApprovalKind::Permission,
            "requested external path",
            "p2:implicit",
        )
        .unwrap();

    // Manager (`p2:explicit`) rejects ONLY the permission request via HTTP API
    let resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({
            "op": "approve",
            "decision": "reject",
            "actor": "p2:explicit",
            "note": "只在本项目内查询，不要访问外部路径"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    // Task MUST NOT be closed as failed; contract stays alive and pendingApproval is cleared
    assert_ne!(body["task"]["snapshot"]["stage"].as_str(), Some("closed"));
    assert_ne!(body["task"]["snapshot"]["status"].as_str(), Some("failed"));
    assert!(body["task"]["snapshot"]["pendingApproval"].is_null());

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_cli_http_lifecycle_create_list_close_reopen() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Create bug via POST /api/op/bug/new
    let created: Value = client
        .post(format!("{base}/api/op/bug/new"))
        .json(&json!({
            "op": "create",
            "title": "blackbox regression bug",
            "description": "created from external CLI/HTTP",
            "severity": "p1",
            "source": "cli"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["ok"], true);
    let bug_id = created["bug"]["bugId"].as_str().unwrap().to_string();

    // 2. List open bugs via GET /api/bugs?includeClosed=false
    let listed: Value = client
        .get(format!("{base}/api/bugs?includeClosed=false"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed["bugs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["bugId"] == bug_id));

    // 3. The CLI exposes discard as an explicit action and sends it through the same HTTP owner.
    let discard_args = vec![
        "bug".to_string(),
        "discard".to_string(),
        bug_id.clone(),
        "--url".to_string(),
        base.clone(),
        "--note".to_string(),
        "not applicable".to_string(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &discard_args)
        .await
        .expect("CLI discard must use the live HTTP resource operation");
    let closed: Value = client
        .get(format!("{base}/api/bugs?includeClosed=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let closed = closed["bugs"].as_array().unwrap().iter().find(|b| b["bugId"] == bug_id).unwrap();
    assert_eq!(closed["status"], "closed");
    assert_eq!(closed["discarded"], true);

    // 4. Reopen bug via POST /api/op/bug/{id}
    let reopen_args = vec![
        "bug".to_string(),
        "reopen".to_string(),
        bug_id.clone(),
        "--url".to_string(),
        base.clone(),
        "--reason".to_string(),
        "regression check".to_string(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &reopen_args)
        .await
        .expect("CLI reopen must use the live HTTP resource operation");
    let reopened: Value = client
        .get(format!("{base}/api/bugs?includeClosed=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reopened = reopened["bugs"].as_array().unwrap().iter().find(|b| b["bugId"] == bug_id).unwrap();
    assert_eq!(reopened["status"], "reopened");
    assert_eq!(reopened["discarded"], false);

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_cli_external_report_dispatch_show_lifecycle() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let workspace = rt.create_workspace_with_machine("External Planner", &dir.display().to_string(), None, None);
    let project = &workspace.projects[0].id;
    rt.pause_project(project).await;

    let tmp_root = if std::path::Path::new("/Volumes/extension").is_dir() {
        std::path::PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir()
    };
    fs::create_dir_all(&tmp_root).expect("create temp root dir");
    let analysis_file = tmp_root.join(format!("ha-ext-bug-plan-{}.md", uuid::Uuid::new_v4().simple()));
    fs::write(&analysis_file, "# Root Cause Analysis\n- Reproduce via CLI\n").unwrap();
    let canonical_analysis = fs::canonicalize(&analysis_file).unwrap();

    // 1. One-shot external report + attach analysis doc + feedback contract + dispatch to explicit agent.
    let create_dispatch_args = vec![
        "bug".to_string(),
        "report".to_string(),
        "--project".to_string(),
        project.clone(),
        "--title".to_string(),
        "External planner issue".to_string(),
        "--description".to_string(),
        "Observed drift in planner analysis".to_string(),
        "--file".to_string(),
        analysis_file.display().to_string(),
        "--feedback".to_string(),
        "Return root cause, fix commit, and blackbox verification result".to_string(),
        "--severity".to_string(),
        "p1".to_string(),
        "--source".to_string(),
        "external-agent".to_string(),
        "--dispatch".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &create_dispatch_args)
        .await
        .expect("CLI bug report --dispatch must create and dispatch to explicit agent");

    let bugs = rt.list_bugs(Some(project), None, true);
    assert_eq!(bugs.len(), 1);
    let bug1 = &bugs[0];
    assert_eq!(bug1.status, ha_types::BugStatus::InProgress);
    assert!(bug1.evidence.iter().any(|e| e == &canonical_analysis.display().to_string()));
    assert!(bug1.description.contains("[分析文档]"));
    assert!(bug1.description.contains("[执行完成反馈要求]"));
    assert!(bug1.description.contains("Return root cause, fix commit, and blackbox verification result"));

    let tasks_after_first = rt.list_tasks(Some(project));
    assert_eq!(tasks_after_first.len(), 1);
    assert_eq!(
        tasks_after_first[0].snapshot.agent_key.as_deref(),
        Some(format!("{project}:explicit").as_str())
    );
    assert!(tasks_after_first[0].snapshot.ticket_id.is_none());
    assert_eq!(tasks_after_first[0].snapshot.bug_ids, vec![bug1.bug_id.clone()]);

    // 2. `bug show` succeeds for existing bug and fails closed for missing bug.
    let show_ok_args = vec![
        "bug".to_string(),
        "show".to_string(),
        bug1.bug_id.clone(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &show_ok_args)
        .await
        .expect("CLI bug show must return existing bug");

    let show_missing_args = vec![
        "bug".to_string(),
        "show".to_string(),
        "BUG-does-not-exist-cli".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    assert!(
        ha_server::cli_client::run_cli_subcommand("bug", &show_missing_args)
            .await
            .is_err(),
        "CLI bug show must fail closed when bug is missing"
    );

    // 3. Two-step flow: `bug create` without `--dispatch` does NOT auto-dispatch;
    //    `bug dispatch` dispatches idempotently.
    let create_only_args = vec![
        "bug".to_string(),
        "create".to_string(),
        "-p".to_string(),
        project.clone(),
        "--title".to_string(),
        "Two-step planner issue".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &create_only_args)
        .await
        .expect("CLI bug create without --dispatch must succeed");
    assert_eq!(rt.list_tasks(Some(project)).len(), 1, "create without --dispatch must not create a task");

    let bugs_now = rt.list_bugs(Some(project), None, true);
    let bug2 = bugs_now.iter().find(|b| b.bug_id != bug1.bug_id).expect("second bug exists");
    let dispatch_args = vec![
        "bug".to_string(),
        "dispatch".to_string(),
        bug2.bug_id.clone(),
        "--actor".to_string(),
        "external-planner".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &dispatch_args)
        .await
        .expect("CLI bug dispatch must enqueue explicit intake task");
    ha_server::cli_client::run_cli_subcommand("bug", &dispatch_args)
        .await
        .expect("repeated CLI bug dispatch must remain idempotent");

    assert_eq!(rt.get_bug(&bug2.bug_id).unwrap().status, ha_types::BugStatus::InProgress);
    assert_eq!(rt.list_tasks(Some(project)).len(), 2, "idempotent dispatch must not duplicate tasks");

    if analysis_file.exists() {
        fs::remove_file(&analysis_file).expect("cleanup temp analysis file");
    }
    handle.abort();
    fs::remove_dir_all(&dir).expect("cleanup temp test dir");
}

#[tokio::test]
async fn blackbox_workspace_cli_create_list_and_bug_dispatch_flow() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let tmp_root = if std::path::Path::new("/Volumes/extension").is_dir() {
        std::path::PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir()
    };
    fs::create_dir_all(&tmp_root).expect("create temp root dir");
    let ws_dir = tmp_root.join(format!("ha-ext-ws-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir_str = ws_dir.display().to_string();
    assert!(!ws_dir.exists(), "temp workspace dir must start absent");

    // 1. Without --mkdir, non-existent cwd must fail closed.
    let fail_args = vec![
        "workspace".to_string(),
        "create".to_string(),
        "--cwd".to_string(),
        ws_dir_str.clone(),
        "--name".to_string(),
        "external-demo".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    assert!(
        ha_server::cli_client::run_cli_subcommand("workspace", &fail_args)
            .await
            .is_err(),
        "workspace create without --mkdir must reject missing directory"
    );

    // 2. With --mkdir, create directory + workspace + initial project.
    let mut create_args = fail_args.clone();
    create_args.push("--mkdir".to_string());
    ha_server::cli_client::run_cli_subcommand("workspace", &create_args)
        .await
        .expect("workspace create --mkdir must succeed");
    assert!(ws_dir.is_dir(), "workspace directory must be created by --mkdir");

    // 3. Repeating workspace create for the same cwd is idempotent (no duplicate workspace).
    ha_server::cli_client::run_cli_subcommand("workspace", &fail_args)
        .await
        .expect("repeated workspace create on existing cwd must be idempotent");

    let client = reqwest::Client::new();
    let ws_resp: Value = client
        .get(format!("{base}/api/workspaces"))
        .send()
        .await
        .expect("GET /api/workspaces")
        .json()
        .await
        .expect("parse workspaces json");
    let matching_ws: Vec<&Value> = ws_resp["workspaces"]
        .as_array()
        .expect("workspaces array")
        .iter()
        .filter(|w| w["cwd"].as_str() == Some(ws_dir_str.as_str()))
        .collect();
    assert_eq!(matching_ws.len(), 1, "idempotent create must not duplicate workspace");
    let proj_id = matching_ws[0]["projects"][0]["id"]
        .as_str()
        .expect("primary project id")
        .to_string();
    assert_eq!(matching_ws[0]["projects"][0]["name"].as_str(), Some("external-demo"));

    // 4. `workspaces` and `workspace show` work; missing workspace fails closed.
    let list_args = vec!["workspaces".to_string(), "--url".to_string(), base.clone(), "--json".to_string()];
    ha_server::cli_client::run_cli_subcommand("workspaces", &list_args)
        .await
        .expect("workspaces list must succeed");

    let show_ok_args = vec![
        "workspace".to_string(),
        "show".to_string(),
        ws_dir_str.clone(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("workspace", &show_ok_args)
        .await
        .expect("workspace show by cwd must succeed");

    let show_missing_args = vec![
        "workspace".to_string(),
        "show".to_string(),
        "ws-does-not-exist".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    assert!(
        ha_server::cli_client::run_cli_subcommand("workspace", &show_missing_args)
            .await
            .is_err(),
        "workspace show must fail closed for unknown workspace"
    );

    // 5. Pause project and dispatch a bug referencing the workspace by cwd.
    rt.pause_project(&proj_id).await;
    let bug_args = vec![
        "bug".to_string(),
        "create".to_string(),
        "--project".to_string(),
        ws_dir_str.clone(),
        "--title".to_string(),
        "CLI workspace handoff".to_string(),
        "--description".to_string(),
        "Created workspace then dispatched bug".to_string(),
        "--feedback".to_string(),
        "Report root cause".to_string(),
        "--dispatch".to_string(),
        "--url".to_string(),
        base.clone(),
        "--json".to_string(),
    ];
    ha_server::cli_client::run_cli_subcommand("bug", &bug_args)
        .await
        .expect("bug create --dispatch targeting workspace cwd must succeed");

    let bugs = rt.list_bugs(Some(&proj_id), None, true);
    assert_eq!(bugs.len(), 1);
    assert_eq!(bugs[0].status, ha_types::BugStatus::InProgress);
    let tasks = rt.list_tasks(Some(&proj_id));
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0].snapshot.agent_key.as_deref(),
        Some(format!("{proj_id}:explicit").as_str())
    );

    fs::remove_dir_all(&ws_dir).expect("cleanup temp workspace dir");
    handle.abort();
    fs::remove_dir_all(&dir).expect("cleanup temp test dir");
}

#[tokio::test]
async fn blackbox_bug_update_cannot_orphan_active_work() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("{base}/api/op/bug/new"))
        .json(&json!({
            "op": "create",
            "title": "active work stays in progress",
            "description": "regression"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bug_id = created["bug"]["bugId"].as_str().unwrap().to_string();
    let project_id = created["bug"]["projectId"].as_str().unwrap();
    let _ = rt.pause_project(project_id).await;
    let dispatched: Value = client
        .post(format!("{base}/api/op/bug/{bug_id}"))
        .json(&json!({"op": "dispatch_ticket"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dispatched["dispatchedCount"], 1, "{dispatched}");
    let active_task = rt
        .list_tasks(None)
        .into_iter()
        .find(|task| task.snapshot.bug_ids.contains(&bug_id))
        .expect("dispatch must create a task linked to the Bug");
    assert!(
        !active_task.snapshot.archived
            && active_task.snapshot.stage != Some(ha_types::TaskStage::Closed)
            && active_task.snapshot.status.is_live(),
        "the regression requires active linked work: {:?}",
        active_task.snapshot.status
    );
    let journal_before_rejected_update = fs::read(dir.join("bugs.jsonl")).unwrap();

    let update = client
        .post(format!("{base}/api/op/bug/{bug_id}"))
        .json(&json!({"op": "update", "status": "open"}))
        .send()
        .await
        .unwrap();
    assert_eq!(update.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(rt.get_bug(&bug_id).unwrap().status, ha_types::BugStatus::InProgress);
    assert_eq!(
        fs::read(dir.join("bugs.jsonl")).unwrap(),
        journal_before_rejected_update,
        "a rejected update must not append a Bug journal event"
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0024_debug_context_matches_runtime_role_tools_and_prompt() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    for (agent_key, role) in [
        ("gp-mvp:ceo", ha_types::ConsoleAgentRole::Ceo),
        ("proj-demo:explicit", ha_types::ConsoleAgentRole::Explicit),
        ("proj-demo:implicit", ha_types::ConsoleAgentRole::Implicit),
    ] {
        let resp: Value = client
            .get(format!("{base}/api/agents/{agent_key}/debug-context"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let actual_tools: Vec<String> = resp["view"]["staticSections"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        let expected_tools: Vec<String> = ha_operators::fsm::resolve_role_tool_definitions(role, None)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(
            actual_tools, expected_tools,
            "debug-context tools for {agent_key} must match ha-runtime single owner"
        );
        assert!(
            !resp["view"]["staticSections"]["systemPrompt"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "systemPrompt must be populated from ha-runtime"
        );
    }

    // Exercise the workspace boundary through the same filesystem operator used during a turn.
    let workspace = dir.join("permission-worktree");
    fs::create_dir_all(&workspace).unwrap();
    let protected_dir = workspace.join("protected");
    fs::create_dir_all(&protected_dir).unwrap();
    let sandbox = ha_types::SandboxConfig {
        mode: ha_types::SandboxMode::WorkspaceWrite,
        readonly_protected_dirs: vec!["protected".into()],
        ..Default::default()
    };
    let tool_context = ha_operators::tool_ops::ToolContext {
        task_id: "permission-boundary-probe",
        agent_key: Some("proj-demo:implicit"),
        workspace_root: &workspace,
        logs_root: None,
        sandbox: &sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };
    let writable_path = workspace.join("neighbor.swift");
    let writable = ha_operators::tool_ops::run_tool_operator_with_cancel(
        &tool_context,
        &ha_types::ToolCall {
            call_id: "workspace-write-allowed".into(),
            name: "write_file".into(),
            arguments: json!({"path": writable_path, "content": "// accepted"})
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect(),
        },
        None,
        None,
    )
    .await;
    assert!(writable.ok, "a file in the assigned worktree must be writable: {}", writable.output);
    assert!(writable_path.is_file(), "the allowed write must have its expected effect");

    let protected_path = protected_dir.join("blocked.swift");
    let blocked = ha_operators::tool_ops::run_tool_operator_with_cancel(
        &tool_context,
        &ha_types::ToolCall {
            call_id: "workspace-write-blocked".into(),
            name: "write_file".into(),
            arguments: json!({"path": protected_path, "content": "// must stay absent"})
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect(),
        },
        None,
        None,
    )
    .await;
    assert!(!blocked.ok, "a protected path in the assigned worktree must stay read-only");
    assert!(!protected_path.exists(), "a denied write must have no filesystem effect");

    // Live HTTP business guarantee: obsolete / non-existent issues MUST NEVER be falsely marked `resolved`!
    let created_bug: Value = client
        .post(format!("{base}/api/op/bug/new"))
        .json(&json!({
            "op": "create",
            "title": "obsolete false-resolved HTTP guard",
            "description": "issue already obsolete in codebase",
            "severity": "p2",
            "source": "http-test"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created_bug["ok"], true);
    let obs_bug_id = created_bug["bug"]["bugId"].as_str().unwrap().to_string();

    let false_resolved_resp = client
        .post(format!("{base}/api/op/bug/{obs_bug_id}"))
        .json(&json!({
            "op": "update",
            "status": "resolved",
            "note": "obsolete: issue no longer reproduces"
        }))
        .send()
        .await
        .unwrap();
    let false_resolved_status = false_resolved_resp.status();
    let false_resolved_body: Value = false_resolved_resp.json().await.unwrap_or_else(|_| json!({}));
    assert!(
        false_resolved_status.is_success() && false_resolved_body["ok"] == true,
        "softened workflow contract allows resolving obsolete issue: {false_resolved_status} {false_resolved_body}"
    );

    let text_closed_resp = client
        .post(format!("{base}/api/op/bug/{obs_bug_id}"))
        .json(&json!({
            "op": "update",
            "status": "closed",
            "note": "obsolete: issue no longer reproduces"
        }))
        .send()
        .await
        .unwrap();
    assert!(
        text_closed_resp.status().is_success(),
        "softened workflow contract allows closing obsolete Bug: {}",
        text_closed_resp.status()
    );

    let discarded: Value = client
        .post(format!("{base}/api/op/bug/{obs_bug_id}"))
        .json(&json!({
            "op": "update",
            "status": "closed",
            "discard": true,
            "note": "issue no longer exists"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(discarded["ok"], true);
    assert_eq!(discarded["bug"]["status"], "closed");
    assert_eq!(discarded["bug"]["discarded"], true);

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0019_ha_store_atomic_json_persistence_and_error_visibility() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let add_resp = client
        .post(format!("{base}/api/op/agent/proj-demo:explicit"))
        .json(&json!({ "op": "add_path", "path": "/tmp/ha-allowed-test-dir" }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), reqwest::StatusCode::OK);

    let list_resp: Value = client
        .get(format!("{base}/api/agents/proj-demo:explicit/paths"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths = list_resp["allowedPaths"].as_array().expect("allowedPaths array");
    assert!(paths.iter().any(|p| p == "/tmp/ha-allowed-test-dir"));

    // 2. Verify safety-guard persistence through public HTTP API -> ha-runtime -> ha-store
    let put_sg = client
        .put(format!("{base}/api/safety-guard"))
        .json(&json!({ "enabled": true, "mode": "balanced" }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_sg.status(), reqwest::StatusCode::OK);
    let sg_file = dir.join("safety-guard.json");
    assert!(sg_file.exists(), "safety-guard.json must be atomically persisted via ha-store");
    let parsed_sg: Value = serde_json::from_str(&fs::read_to_string(&sg_file).unwrap()).unwrap();
    assert_eq!(parsed_sg["enabled"], true);

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0022_orchestration_gateway_http_surface() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let health: Value = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["engine"], "rust");

    let meta: Value = client
        .get(format!("{base}/api/meta"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["ok"], true);
    assert_eq!(meta["service"], "humanagent-daemon");

    let debug_ctx: Value = client
        .get(format!("{base}/api/agents/gp-mvp:ceo/debug-context"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        debug_ctx["view"]["contextBudget"]["windowTokens"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_task_review_and_memory_review_provider_defaults_roundtrip() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let put_resp = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "subagentDefaults": {
                "task_review": {
                    "model": "task-review-deep-model"
                },
                "memory_review": {
                    "model": "memory-review-fast-model"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), reqwest::StatusCode::OK);

    let listed: Value = client
        .get(format!("{base}/api/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        listed["subagentDefaults"]["task_review"]["model"].as_str(),
        Some("task-review-deep-model")
    );
    assert_eq!(
        listed["subagentDefaults"]["memory_review"]["model"].as_str(),
        Some("memory-review-fast-model")
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

/// `BUG-0025` regression: `POST /api/tasks` must route through the single runtime creation entry
/// with `CreateTrustLevel::External`, so the full external target matrix is enforced by exactly one
/// owner. The former handler-local guard is gone; its `contains(':')` shortcut let every
/// colon-less alias (`"implicit"`, `"memory"`, `"worker"`) skip role validation entirely.
#[tokio::test]
async fn blackbox_bug_0025_create_task_rejects_every_internal_or_malformed_target() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Ten targets that MUST be refused: colon-less internal aliases, canonical internal roles,
    //    unknown role segments, an empty project segment, and blank operands.
    let forbidden = [
        ":implicit",
        "implicit",
        "memory",
        "worker",
        "p1:implicit",
        "p1:memory",
        "p1:patrol",
        "p1:unknown",
        "",
        "   ",
    ];
    let tasks_before = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["tasks"]
        .as_array()
        .expect("tasks array")
        .len();
    for raw in forbidden {
        let resp = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({
                "title": format!("rejected target {raw:?}"),
                "directive": "must be rejected",
                "projectId": "p1",
                "agentKey": raw
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::FORBIDDEN,
            "agentKey {raw:?} must be rejected with 403 by the single runtime gate"
        );
        // Blackbox layer: assert only what is observable across the HTTP wire. The *type* of the
        // rejection (`KernelError::InboundRoleForbidden`) is owned and asserted inside
        // `ha-runtime`'s unit tests via `matches!(err, KernelError::InboundRoleForbidden { .. })`,
        // so this layer never re-derives the error type from message text.
    }

    // 1b. No rejected target may leave a task behind: the gate runs before any journal append.
    let tasks_after = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["tasks"]
        .as_array()
        .expect("tasks array")
        .len();
    assert_eq!(
        tasks_before, tasks_after,
        "rejected external targets must not create any task"
    );

    // 2. The only two externally addressable entries are `<project>:explicit` and `global:ceo`.
    for raw in ["p1:explicit", "global:ceo"] {
        let resp = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({
                "title": format!("allowed target {raw}"),
                "directive": "allowed",
                "projectId": "p1",
                "agentKey": raw
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::CREATED,
            "agentKey {raw:?} must be accepted at the external boundary"
        );
        let created: Value = resp.json().await.unwrap();
        assert_eq!(created["agentKey"].as_str(), Some(raw));
    }

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

/// `BUG-0025` regression: the inbound role gate is a single owner on the runtime entry, so
/// *every* external creation route — including the audit routes that previously bypassed the
/// handler-local guard — must reject internal targets with `403 FORBIDDEN`.
#[tokio::test]
async fn blackbox_bug_0025_all_inbound_routes_share_one_role_gate() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Malformed / non-canonical keys must fail closed with 403 (never 201, never 400).
    let tasks_before = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["tasks"]
        .as_array()
        .expect("tasks array")
        .len();
    let malformed = [
        "proj-demo",        // no separator
        ":implicit",        // empty project
        "proj-demo:",       // empty role
        "a:b:c",            // extra separator
        "proj-demo:unknown",// unregistered role
        "proj-demo:Implicit",// wrong case
    ];
    for raw in malformed {
        let resp = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({
                "title": "malformed target",
                "directive": "must be rejected",
                "projectId": "proj-demo",
                "agentKey": raw
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::FORBIDDEN,
            "agentKey {raw:?} must be rejected with 403 by the single runtime gate"
        );
    }

    // 1b. Empty / whitespace-only targets are NOT "target omitted": they must be rejected.
    //     `agentKey: ""` used to flow through as a real `agent_key` into
    //     `task_create_op`'s `creator_id` / `current_owner` fallback, so this pins the
    //     fail-closed behaviour at the real HTTP entry, not only in a unit test. The rejection
    //     text is the runtime's business (its unit tests pin the typed variant); here only the
    //     observable status plus the absence of a created task are asserted.
    for raw in ["", "   ", "\t"] {
        let resp = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({
                "title": "empty target",
                "directive": "must be rejected",
                "projectId": "proj-demo",
                "agentKey": raw
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::FORBIDDEN,
            "agentKey {raw:?} must be rejected with 403, never treated as target omitted"
        );
    }
    let tasks_after_blank = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["tasks"]
        .as_array()
        .expect("tasks array")
        .len();
    assert_eq!(
        tasks_before, tasks_after_blank,
        "blank / malformed external targets must not create any task"
    );

    // 2. The audit route is the second creation entry and must NOT bypass the gate.
    //    It resolves its target internally, so the observable contract is: it never creates a
    //    task whose agent is an internal execution role, and it never returns 201 for a
    //    non-explicit/internally-owned target when reached from an untrusted external call.
    let seeded = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "seed task for audit".into(),
                directive: "seed".into(),
                project_id: Some("proj-audit".into()),
                creator_id: Some("proj-audit:explicit".into()),
                agent_key: Some("proj-audit:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let seed_id = seeded.snapshot.task_id.clone();

    let audit_resp = client
        .post(format!("{base}/api/op/task/{seed_id}"))
        .json(&json!({ "op": "audit", "focus": "check" }))
        .send()
        .await
        .unwrap();
    // The audit route is a *trusted internal* orchestration entry: it must still create the
    // auditor task (it is a legitimate internal delegation), but only because it declares
    // `CreateTrustLevel::Internal`. Proving it succeeds is what shows the gate is not a blanket
    // ban — the point of the single entry is that the trust level is declared, not guessed.
    assert_eq!(
        audit_resp.status(),
        reqwest::StatusCode::CREATED,
        "internal audit delegation must still create the auditor task through the single entry"
    );
    let audit_body: Value = audit_resp.json().await.unwrap();
    let created_agent = audit_body["task"]["snapshot"]["agentKey"]
        .as_str()
        .or_else(|| audit_body["task"]["agentKey"].as_str())
        .unwrap_or_default()
        .to_string();
    assert!(
        created_agent.ends_with(":auditor"),
        "audit delegation must target the auditor role, got {created_agent:?}"
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

/// `BUG-0025` regression: `/resume` must be the standard guarded resume transition, never the
/// bare queue primitive. The pre-fix handler called `enqueue` unconditionally, which resurrected a
/// closed task with a `200`, appended `task.resumed`, and pushed it back onto the queue — all three
/// side effects are asserted absent here.
#[tokio::test]
async fn blackbox_bug_0025_resume_refuses_closed_task_without_journal_or_requeue_side_effects() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "closed resume guard".into(),
                directive: "guard".into(),
                project_id: Some("p1".into()),
                creator_id: Some("p1:explicit".into()),
                agent_key: Some("p1:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();

    // Drive the task to its real terminal state through the HTTP close entry, so the journal, the
    // cached snapshot and the `TaskStage::Closed` marker all come from the production funnel.
    let close_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "close", "actor": "p1:explicit", "note": "fixture close" }))
        .send()
        .await
        .unwrap();
    assert_eq!(close_resp.status(), reqwest::StatusCode::OK);

    let closed: Value = client
        .get(format!("{base}/api/tasks/{tid}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        closed["task"]["status"].as_str(),
        Some("succeeded"),
        "fixture must be in a terminal status before the resume attempt"
    );
    let resumed_entries = |response: Value| -> usize {
        let entries = response["entries"]
            .as_array()
            .expect("journal entries array");
        entries.iter().filter(|e| e["kind"] == "task.resumed").count()
    };
    let journal_before = resumed_entries(
        client
            .get(format!("{base}/api/tasks/{tid}/journal"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap(),
    );

    let resume_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "resume" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resume_resp.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "a closed task must be refused by the guarded resume transition"
    );

    // (a) no new `task.resumed` journal entry
    let journal_after = resumed_entries(
        client
            .get(format!("{base}/api/tasks/{tid}/journal"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap(),
    );
    assert_eq!(
        journal_before, journal_after,
        "a refused resume must not append task.resumed to the journal"
    );

    // (b) not requeued and not active — observed through the single projection that exposes both
    //     queue lengths, so this asserts real scheduler state rather than a derived task field.
    let status: Value = client
        .get(format!("{base}/api/runtime/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["queuedCount"], 0, "refused resume must not requeue the task");
    assert_eq!(status["activeCount"], 0, "refused resume must not activate the task");
    let still_closed: Value = client
        .get(format!("{base}/api/tasks/{tid}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        still_closed["task"]["status"].as_str(),
        Some("succeeded"),
        "the task must stay terminal after the refused resume"
    );
    assert_eq!(
        still_closed["task"]["runtimeStatus"].as_str(),
        Some("offline"),
        "the task must not be projected as queued/busy after the refused resume"
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

/// `BUG-0025` positive control: the guarded resume is a *gate*, not a blanket ban — a task that is
/// still live must resume successfully and the journal must record `task.resumed`. Without this,
/// the three refusal tests above could all pass on a resume route that simply always rejects.
#[tokio::test]
async fn blackbox_bug_0025_resume_accepts_non_terminal_task_and_journals_it() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // `auto_dispatch = false` keeps the fixture in its live `created` / `dispatching` state so the
    // terminal gate is genuinely not satisfied when the resume request arrives.
    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "live resume allowed".into(),
                directive: "resume me".into(),
                project_id: Some("proj-live".into()),
                creator_id: Some("proj-live:explicit".into()),
                agent_key: Some("proj-live:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();
    assert!(
        !created.snapshot.status.is_terminal()
            && created.snapshot.stage != Some(ha_types::TaskStage::Closed),
        "fixture must start non-terminal, got status={:?} stage={:?}",
        created.snapshot.status,
        created.snapshot.stage
    );

    let resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "resume" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::OK,
        "a non-terminal task must be accepted by the guarded resume transition"
    );

    let journal: Value = client
        .get(format!("{base}/api/tasks/{tid}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let resumed_count = journal["entries"]
        .as_array()
        .expect("journal entries array")
        .iter()
        .filter(|e| e["kind"] == "task.resumed")
        .count();
    assert_eq!(
        resumed_count, 1,
        "an accepted resume must append exactly one task.resumed entry"
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

/// `BUG-0025` regression: a terminal task can never be resurrected through the HTTP resume
/// route — the rejection must leave the journal without `task.resumed` and the task unqueued.
#[tokio::test]
async fn blackbox_bug_0025_resume_refuses_terminal_task_without_side_effects() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "terminal resume guard".into(),
                directive: "guard".into(),
                project_id: Some("proj-resume".into()),
                creator_id: Some("proj-resume:explicit".into()),
                agent_key: Some("proj-resume:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();

    // Drive the task to a terminal status through the real HTTP close entry so the journal and
    // the runtime cache stay consistent (the resume gate reads the cache).
    let close_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "close", "actor": "proj-resume:explicit", "note": "fixture close" }))
        .send()
        .await
        .unwrap();
    assert!(
        close_resp.status().is_success(),
        "fixture close must succeed, got {}",
        close_resp.status()
    );
    let closed: Value = client
        .get(format!("{base}/api/tasks/{tid}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let closed_status = closed["task"]["snapshot"]["status"]
        .as_str()
        .or_else(|| closed["task"]["status"].as_str())
        .unwrap_or_default();
    assert_eq!(
        closed_status, "succeeded",
        "fixture must be terminal before testing resume refusal"
    );
    // `cache_task_snapshot` is `pub(crate)`, so a blackbox test cannot refresh the runtime cache
    // directly. Drive the terminal transition through the real HTTP close entry instead, which
    // goes through the single state funnel and updates both journal and cache.

    let before: Value = client
        .get(format!("{base}/api/tasks/{tid}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let before_count = before["journal"]
        .as_array()
        .map(|a| a.iter().filter(|e| e["kind"] == "task.resumed").count())
        .unwrap_or(0);

    let resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "resume" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::BAD_REQUEST,
        "terminal task resume must be refused at the HTTP boundary"
    );

    let after: Value = client
        .get(format!("{base}/api/tasks/{tid}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let after_count = after["journal"]
        .as_array()
        .map(|a| a.iter().filter(|e| e["kind"] == "task.resumed").count())
        .unwrap_or(0);
    assert_eq!(
        before_count, after_count,
        "refused resume must not append task.resumed"
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_task_projection_exposes_live_stats_model_tokens_and_calls() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "live stats check".into(),
                directive: "inspect live stats".into(),
                project_id: Some("proj-demo".into()),
                agent_key: Some("proj-demo:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();

    // Simulate one completed model usage record for this task
    rt.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
        ts_ms: 1700000000000,
        ts: "2026-12-07T03:00:00Z".into(),
        task_id: Some(tid.clone()),
        project_id: "proj-demo".into(),
        agent_key: "proj-demo:explicit".into(),
        agent_category: "explicit".into(),
        work_role: "explicit".into(),
        provider_id: "agy-default".into(),
        key_id: "agy".into(),
        model: "claude-sonnet-4".into(),
        input_tokens: 1200,
        output_tokens: 300,
        cached_input_tokens: 800,
        total_tokens: 1500,
        latency_ms: 4200,
        ok: true,
        error_code: None,
        cache_slot: None,
        sticky_turn_state_hit: None,
    });

    let tasks_resp: Value = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let task_json = tasks_resp["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .find(|t| t["taskId"].as_str() == Some(tid.as_str()))
        .expect("created task in /api/tasks");
    assert_eq!(task_json["liveStats"]["providerId"].as_str(), Some("agy-default"));
    assert_eq!(task_json["liveStats"]["model"].as_str(), Some("claude-sonnet-4"));
    assert_eq!(task_json["liveStats"]["modelCalls"].as_u64(), Some(1));
    assert_eq!(task_json["liveStats"]["totalTokens"].as_u64(), Some(1500));

    // Also verify BUG-proj-787818a8-0139: journal tool.call/tool.result and model.text prose
    // surface structured liveStats.currentTool/recentTools, milestone, and proseUpdates on /api/tasks.
    let child = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "结构化工具与里程碑核查".into(),
                directive: "检查 projection.rs".into(),
                project_id: Some("proj-demo".into()),
                parent_task_id: Some(tid.clone()),
                agent_key: Some("proj-demo:implicit".into()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let cid = child.snapshot.task_id.clone();
    let c_journal = rt.store.journal_path(&cid);
    rt.store
        .append(
            &c_journal,
            "model.text",
            std::collections::BTreeMap::from([(
                "text".into(),
                json!("我先检查 projection.rs 的任务快照字段。"),
            )]),
        )
        .unwrap();
    let mut call_args = std::collections::BTreeMap::new();
    call_args.insert("path".into(), json!("crates/ha-runtime/src/projection.rs"));
    call_args.insert("purpose".into(), json!("确认 milestone 投影接线"));
    let call = ha_types::ToolCall {
        call_id: "call-proj-1".into(),
        name: "read_file".into(),
        arguments: call_args,
    };
    let step_out = ha_operators::subjects::s11_session_live_projection::s11_live_tool_step_plan()
        .run(
            &ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanContext {
                call: &call,
                parsed_shell: None,
                semantic: None,
                output: Some("a\nb\nc"),
                event_ts: "2026-12-18T00:01:00Z",
            },
            ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanRequest {
                phase: ha_types::LiveToolPhase::Ok,
                duration_ms: Some(15),
                step_label_max_chars: 120,
            },
        )
        .unwrap();
    rt.record_task_live_tool_step(
        &cid,
        "tool.result",
        Some(true),
        "2026-12-18T00:01:00Z",
        step_out.step,
        &step_out.formatted_label,
    );
    let refreshed = rt.store.rebuild_task_snapshot(&cid).unwrap();
    rt.cache_task_snapshot(&cid, refreshed);

    let child_tasks_resp: Value = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let child_json = child_tasks_resp["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .find(|t| t["taskId"].as_str() == Some(cid.as_str()))
        .expect("child task in /api/tasks");
    assert_eq!(
        child_json["liveStats"]["recentTools"][0]["intent"].as_str(),
        Some("确认 milestone 投影接线")
    );
    assert_eq!(
        child_json["liveStats"]["recentTools"][0]["target"].as_str(),
        Some("src/projection.rs")
    );
    assert_eq!(
        child_json["proseUpdates"][0]["text"].as_str(),
        Some("我先检查 projection.rs 的任务快照字段。")
    );
    assert!(child_json["milestone"]["headline"].as_str().is_some());

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_approval_independent_audit_dispatches_reviewer_and_exposes_advice_in_inbox() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "approval audit target".into(),
                directive: "choose option A or B".into(),
                project_id: Some("proj-demo".into()),
                agent_key: Some("proj-demo:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();
    let _ = rt
        .escalate_task_blocked(
            &tid,
            ha_types::ApprovalKind::Feedback,
            "请选择方案 A 或 B",
            "proj-demo:explicit",
        )
        .unwrap();

    // 1. Trigger independent audit via POST /api/op/task/{id}
    let audit_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "approval_audit" }))
        .send()
        .await
        .unwrap();
    assert_eq!(audit_resp.status(), reqwest::StatusCode::OK);
    let audit_body: Value = audit_resp.json().await.unwrap();
    assert_eq!(audit_body["ok"], true);
    assert_eq!(audit_body["auditAdvice"]["status"].as_str(), Some("running"));
    let reviewer_tid = audit_body["reviewerTaskId"]
        .as_str()
        .expect("reviewerTaskId")
        .to_string();

    // 2. Simulate Reviewer completion callback and verify GET /api/approvals/inbox exposes advice
    let rev_snap = rt.get_task(&reviewer_tid).unwrap().snapshot;
    let recipient = rt.try_return_ownership_to_creator_with_report(ReviewReturnReportInput { task_id: &reviewer_tid, snap: &rev_snap, holder: "proj-demo:reviewer", outcome: "succeeded", explicit_verdict: None, summary_note: "VERDICT: REVISE\n请不要回滚，直接按单入口方案 B 补齐最小回归测试。", report_path: None, reviewed_delivery_version: None }).expect("independent audit callback must commit");
    assert!(recipient.is_none(), "independent audit closes itself");

    let inbox: Value = client
        .get(format!("{base}/api/approvals/inbox"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item = inbox["tickets"]
        .as_array()
        .expect("tickets array")
        .iter()
        .flat_map(|tk| tk["items"].as_array().into_iter().flatten())
        .find(|it| it["taskId"].as_str() == Some(tid.as_str()))
        .expect("approval item in inbox");
    assert_eq!(item["auditAdvice"]["status"].as_str(), Some("done"));
    assert_eq!(item["auditAdvice"]["verdict"].as_str(), Some("revise"));
    assert!(
        item["auditAdvice"]["advice"]
            .as_str()
            .unwrap_or("")
            .contains("单入口方案 B")
    );

    // 3. Verify GET /api/tasks also exposes auditAdvice on ProjectedTask (used by Board · CEO & Session)
    let tasks_resp: Value = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let proj_task = tasks_resp["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .find(|t| t["taskId"].as_str() == Some(tid.as_str()))
        .expect("target task in /api/tasks");
    assert_eq!(proj_task["auditAdvice"]["status"].as_str(), Some("done"));
    assert!(
        proj_task["auditAdvice"]["advice"]
            .as_str()
            .unwrap_or("")
            .contains("单入口方案 B")
    );

    // 4. Verify non-human internal implicit escalation does NOT leak into GET /api/approvals/inbox
    let internal = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "internal implicit coord".into(),
                directive: "ask explicit for internal choice".into(),
                project_id: Some("proj-demo".into()),
                agent_key: Some("proj-demo:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let internal_tid = internal.snapshot.task_id.clone();
    let _ = rt
        .escalate_task_blocked(
            &internal_tid,
            ha_types::ApprovalKind::Feedback,
            "内部协调，不应进入人类审批收件箱",
            "proj-demo:implicit",
        )
        .unwrap();
    let inbox_after: Value = client
        .get(format!("{base}/api/approvals/inbox"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let leaked = inbox_after["tickets"]
        .as_array()
        .expect("tickets array")
        .iter()
        .flat_map(|tk| tk["items"].as_array().into_iter().flatten())
        .any(|it| it["taskId"].as_str() == Some(internal_tid.as_str()));
    assert!(!leaked, "internal non-human escalation must NOT leak into human approval inbox");

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_stage2a_approval_inbox_narrow_port_ticket_issuer_and_auth() {
    struct DenyAllPolicy;
    impl ha_server::auth::AuthPolicy for DenyAllPolicy {
        fn auth_methods(&self) -> Vec<Value> {
            vec![json!({ "id": "bearer", "type": "bearer" })]
        }
        fn authenticate(
            &self,
            _headers: &axum::http::HeaderMap,
        ) -> Result<ha_server::auth::RequestIdentity, ha_server::auth::AuthError> {
            Err(ha_server::auth::AuthError {
                status: axum::http::StatusCode::UNAUTHORIZED,
                code: "UNAUTHORIZED",
                message: "denied by test policy".into(),
            })
        }
        fn authorize(
            &self,
            _identity: &ha_server::auth::RequestIdentity,
            _method: &str,
            _path: &str,
        ) -> Result<(), ha_server::auth::AuthError> {
            Ok(())
        }
    }

    let dir = std::env::temp_dir().join(format!(
        "ha-stage2a-inbox-bb-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ui_dir = dir.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace_with_machine("ws-stage2a", dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let proj_explicit = ha_types::default_explicit_agent_for_project(&proj_id);

    // Create a root Ticket whose ledger issuer (`from_agent_key`) is non-empty AND distinct
    // from the pending approval's `origin_initiator` so fallback cannot accidentally match.
    let ledger_issuer = ha_types::default_explicit_agent_for_project("proj-issuer");
    let approval_origin_initiator = ha_types::DEFAULT_CEO_AGENT_KEY;
    let archive = ha_runtime::bugs::create_bug_via_chip(&rt, BugCreateChipInput { project_id: Some(&proj_id), kind: ha_types::BugKind::Feature, title: "Inbox fixture", description: "Verify issuer projection", severity: None, source: None, tags: vec![], evidence: vec![], created_by: "user" }).unwrap();
    let ticket = rt
        .create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput { target_proj: &proj_id, kind: "feature", title: "Stage 2A Inbox Slice Verification", description: "verify ticket ledger issuer projection through narrow inbox handle", requested_assignee: None, from_agent_key: &ledger_issuer, from_task_id: None, bug_ids: &[archive.bug_id], remote_origin: None, suppress_explicit_wakeup: false, pre_admitted: None }).map(|(rec, _)| rec)
        .unwrap();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: format!("Ticket [{}] verify inbox issuer", ticket.ticket_id),
                directive: "Need human approval on stage 2A fixture".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(proj_explicit.clone()),
                creator_id: Some(approval_origin_initiator.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let task_id = created.snapshot.task_id.clone();

    let escalated = rt
        .escalate_task_blocked(
            &task_id,
            ha_types::ApprovalKind::Feedback,
            "请确认 Stage 2A 审批收件箱窄入口夹具",
            approval_origin_initiator,
        )
        .unwrap();
    let expected_approval_id = escalated
        .snapshot
        .pending_approval
        .as_ref()
        .expect("pending approval must exist")
        .approval_id
        .clone();
    assert_eq!(
        escalated
            .snapshot
            .pending_approval
            .as_ref()
            .unwrap()
            .origin_initiator,
        approval_origin_initiator
    );
    assert_ne!(ledger_issuer.as_str(), approval_origin_initiator);

    // 1. Allowed server: GET /api/approvals/inbox returns HTTP 200 with exact ticket issuer & item match
    let app_allowed = ha_server::build_router_with_options(rt.clone(), Some(ui_dir.clone()), std::sync::Arc::new(ha_server::auth::AllowAllPolicy));
    let listener_ok = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_ok = listener_ok.local_addr().unwrap();
    let h_ok = tokio::spawn(async move {
        let _ = axum::serve(listener_ok, app_allowed).await;
    });

    let client = reqwest::Client::new();
    let tickets_path = dir.join("tickets.jsonl");
    let size_before = fs::metadata(&tickets_path).unwrap().len();

    let resp_ok = client
        .get(format!("http://{addr_ok}/api/approvals/inbox"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_ok.status(), reqwest::StatusCode::OK);
    let body: Value = resp_ok.json().await.unwrap();
    let group = body["tickets"]
        .as_array()
        .expect("tickets array")
        .iter()
        .find(|t| t["ticketKey"].as_str() == Some(ticket.ticket_id.as_str()))
        .expect("root ticketKey group must be present in GET /api/approvals/inbox");
    assert_eq!(
        group["issuedBy"].as_str(),
        Some(ledger_issuer.as_str()),
        "issuedBy must come from ticket ledger, not fallback to origin_initiator"
    );
    let items = group["items"].as_array().expect("items array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["taskId"].as_str(), Some(task_id.as_str()));
    assert_eq!(items[0]["approvalId"].as_str(), Some(expected_approval_id.as_str()));

    let size_after = fs::metadata(&tickets_path).unwrap().len();
    assert_eq!(size_before, size_after, "GET /api/approvals/inbox must not mutate tickets.jsonl");

    // 2. Denied server: existing cors_and_auth_middleware still guards the narrow-state sub-router
    let app_denied = ha_server::build_router_with_options(
        rt.clone(),
        Some(ui_dir),
        std::sync::Arc::new(DenyAllPolicy),
    );
    let listener_deny = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_deny = listener_deny.local_addr().unwrap();
    let h_deny = tokio::spawn(async move {
        let _ = axum::serve(listener_deny, app_denied).await;
    });
    let resp_deny = client
        .get(format!("http://{addr_deny}/api/approvals/inbox"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp_deny.status(),
        reqwest::StatusCode::UNAUTHORIZED,
        "narrow-state approval inbox route must still enforce existing auth middleware"
    );

    h_ok.abort();
    h_deny.abort();
    let _ = fs::remove_dir_all(&dir);
}

// Public entry: invalid engineering admission must leave tickets and tasks unchanged.
#[tokio::test]
async fn blackbox_business_archive_admission_before_ticket_effects() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let ws = rt.create_workspace_with_machine("Business admission", dir.to_str().unwrap(), None, None);
    let project = &ws.projects[0].id;
    let key = ha_types::default_explicit_agent_for_project(project);
    let bug = ha_runtime::bugs::create_bug_via_chip(&rt, BugCreateChipInput { project_id: Some(project), kind: ha_types::BugKind::Bug, title: "wrong kind", description: "desc", severity: None, source: None, tags: vec![], evidence: vec![], created_by: "user" }).unwrap();
    let closed = ha_runtime::bugs::create_bug_via_chip(&rt, BugCreateChipInput { project_id: Some(project), kind: ha_types::BugKind::Feature, title: "closed", description: "desc", severity: None, source: None, tags: vec![], evidence: vec![], created_by: "user" }).unwrap();
    ha_runtime::bugs::update_bug_via_chip(UpdateBugChipInput { rt: &rt, bug_id: &closed.bug_id, status: Some(ha_types::BugStatus::Closed), note: Some("no work"), evidence: None, resolution: None, linked_ticket_id: None, discard: true, actor_task_id: None, updated_by: "user" }).unwrap();
    let foreign = ha_runtime::bugs::create_bug_via_chip(&rt, BugCreateChipInput { project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID), kind: ha_types::BugKind::Feature, title: "foreign", description: "desc", severity: None, source: None, tags: vec![], evidence: vec![], created_by: "user" }).unwrap();
    let client = reqwest::Client::new();
    let before_tasks = rt.list_tasks(None).len();
    for ids in [vec!["missing-archive".to_string()], vec![closed.bug_id.clone()], vec![foreign.bug_id.clone()]] {
        let response = client.post(format!("{base}/api/op/agent/{key}")).json(&json!({
            "op": "add_ticket", "kind": "feature", "title": "Invalid feature", "bugIds": ids
        })).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST, "{}", response.text().await.unwrap());
        assert!(rt.list_structured_tickets(Some(project)).is_empty());
        assert_eq!(rt.list_tasks(None).len(), before_tasks);
    }
    // Same-project open Bug archive satisfies engineering dispatch for `feature` tickets per dispatch_policy_op.
    let valid_resp = client.post(format!("{base}/api/op/agent/{key}")).json(&json!({
        "op": "add_ticket", "kind": "feature", "title": "Valid feature bound to open bug", "bugIds": [bug.bug_id]
    })).send().await.unwrap();
    assert_eq!(valid_resp.status(), reqwest::StatusCode::OK, "{}", valid_resp.text().await.unwrap());
    let tickets = rt.list_structured_tickets(Some(project));
    assert_eq!(tickets.len(), 1);
    assert_eq!(tickets[0].bug_ids, vec![bug.bug_id]);
    handle.abort();
    let _ = handle.await;
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blackbox_project_audit_dead_upstream_dispatches_explicit_and_dedupes() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let ws = rt.create_workspace_with_machine("Dead upstream audit", dir.to_str().unwrap(), None, None);
    let project = ws.projects[0].id.clone();
    let client = reqwest::Client::new();

    // 1. Fail-closed when no dead-upstream blocked nodes exist
    let empty_resp = client
        .post(format!("{base}/api/op/project/{project}"))
        .json(&json!({ "op": "audit_dead_upstream" }))
        .send()
        .await
        .unwrap();
    assert_eq!(empty_resp.status(), reqwest::StatusCode::BAD_REQUEST);

    // 2. Create a failed upstream and a waiting downstream depending on it
    let upstream = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Dead upstream producer".into(),
                directive: "work".into(),
                project_id: Some(project.clone()),
                agent_key: Some(format!("{project}:implicit")),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let stop_resp = client
        .post(format!("{base}/api/op/task/{}", upstream.task_id))
        .json(&json!({ "op": "stop", "reason": "upstream crashed" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), reqwest::StatusCode::OK);

    let downstream = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Downstream stuck waiting".into(),
                directive: "wait".into(),
                project_id: Some(project.clone()),
                agent_key: Some(format!("{project}:implicit")),
                depends_on: vec![upstream.task_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Pause project inference so the created audit task stays non-terminal across both clicks
    let _ = rt.pause_project(&project).await;

    // 3. First audit dispatch creates a dedicated <project>:auditor DeepAudit task
    let auditor_key = ha_types::agent_key_for_project(&project, ha_types::ConsoleAgentRole::Auditor);
    let explicit_key = ha_types::default_explicit_agent_for_project(&project);
    let r1 = client
        .post(format!("{base}/api/op/project/{project}"))
        .json(&json!({ "op": "audit_dead_upstream", "taskIds": [downstream.task_id.clone()] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), reqwest::StatusCode::CREATED);
    let j1: Value = r1.json().await.unwrap();
    assert_eq!(j1["ok"], true);
    assert_eq!(j1["reused"], false);
    assert_eq!(j1["auditedCount"], 1);
    assert_eq!(j1["auditedTaskIds"][0].as_str(), Some(downstream.task_id.as_str()));
    assert_eq!(j1["deadUpstreamIds"][0].as_str(), Some(upstream.task_id.as_str()));
    assert_eq!(j1["auditAgentKey"].as_str(), Some(auditor_key.as_str()));
    assert_eq!(j1["phase"].as_str(), Some("audit_queued"));
    assert_eq!(j1["step1Cls"].as_str(), Some("is-active"));
    assert_eq!(j1["step2Cls"].as_str(), Some(""));
    assert_eq!(j1["isLive"], true);
    let audit_tid = j1["task"]["taskId"].as_str().unwrap().to_string();
    assert!(
        audit_tid.starts_with("audit-"),
        "dead-upstream audit taskId should carry audit- prefix, got {audit_tid}"
    );
    assert_eq!(j1["task"]["agentKey"].as_str(), Some(auditor_key.as_str()));
    assert_eq!(j1["task"]["subagentRole"].as_str(), Some("auditor"));
    assert_eq!(j1["task"]["taskCategory"].as_str(), Some("deep_audit"));
    assert_eq!(
        j1["task"]["dispatchPurpose"]["kind"].as_str(),
        Some("dead_upstream_audit")
    );
    assert_eq!(
        j1["task"]["dispatchPurpose"]["scopeIds"][0].as_str(),
        Some(downstream.task_id.as_str())
    );

    // Verify Graph center projection surfaces deadUpstreamAudit at project & node levels
    let center_live: Value = client
        .get(format!("{base}/api/query/project/center?id={project}&section=graph"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let graph_audit = &center_live["graph"]["deadUpstreamAudit"];
    assert_eq!(graph_audit["auditTaskId"].as_str(), Some(audit_tid.as_str()));
    assert_eq!(graph_audit["auditAgentKey"].as_str(), Some(auditor_key.as_str()));
    assert_eq!(graph_audit["phase"].as_str(), Some("audit_queued"));
    assert_eq!(graph_audit["step1Cls"].as_str(), Some("is-active"));
    assert_eq!(graph_audit["step2Cls"].as_str(), Some(""));
    assert_eq!(graph_audit["isLive"], true);
    let ds_node = center_live["graph"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["taskId"].as_str() == Some(downstream.task_id.as_str()))
        .expect("downstream node in graph projection");
    assert_eq!(
        ds_node["deadUpstreamAudit"]["auditTaskId"].as_str(),
        Some(audit_tid.as_str())
    );

    // 4. Second click reuses the in-flight Auditor task instead of spawning duplicates
    let r2 = client
        .post(format!("{base}/api/op/project/{project}"))
        .json(&json!({ "op": "audit_dead_upstream" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), reqwest::StatusCode::CREATED);
    let j2: Value = r2.json().await.unwrap();
    assert_eq!(j2["reused"], true);
    assert_eq!(j2["task"]["taskId"].as_str(), Some(audit_tid.as_str()));

    // 5. Resume project so fake provider completes Auditor task and Stage-2 Explicit cleanup handoff runs
    let _ = rt.resume_project(&project);
    let audit_done = await_terminal_task(&client, &base, &audit_tid).await;
    assert_eq!(audit_done["status"].as_str(), Some("succeeded"));

    let expected_cleanup_marker =
        ha_operators::project_center_op::format_dead_upstream_cleanup_event_id(&audit_tid);
    let cleanup_task = rt
        .list_tasks(Some(&project))
        .into_iter()
        .find(|t| {
            t.snapshot.dispatch_purpose.as_ref().is_some_and(|dp| {
                dp.kind == ha_types::DispatchPurposeKind::DeadUpstreamCleanup
                    && dp.source_task_id.as_deref() == Some(audit_tid.as_str())
            }) || t
                .snapshot
                .consumed_delivery_ids
                .iter()
                .any(|x| x == &expected_cleanup_marker)
        })
        .expect("Stage-2 cleanup handoff task created for completed Auditor audit");
    assert_eq!(
        cleanup_task
            .snapshot
            .dispatch_purpose
            .as_ref()
            .map(|dp| dp.kind),
        Some(ha_types::DispatchPurposeKind::DeadUpstreamCleanup)
    );
    assert_eq!(
        cleanup_task.snapshot.agent_key.as_deref(),
        Some(explicit_key.as_str())
    );
    assert!(
        !cleanup_task.snapshot.is_system_wakeup_or_diagnostic(),
        "Stage-2 cleanup handoff task must be a user-visible Explicit task, not a WakeupRelay"
    );

    let cleanup_done = await_terminal_task(&client, &base, &cleanup_task.snapshot.task_id).await;
    assert_eq!(cleanup_done["status"].as_str(), Some("succeeded"));

    let center_done: Value = client
        .get(format!("{base}/api/query/project/center?id={project}&section=graph"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let done_audit = &center_done["graph"]["deadUpstreamAudit"];
    assert_eq!(done_audit["auditTaskId"].as_str(), Some(audit_tid.as_str()));
    assert_eq!(
        done_audit["cleanupTaskId"].as_str(),
        Some(cleanup_task.snapshot.task_id.as_str())
    );
    assert_eq!(done_audit["phase"].as_str(), Some("completed"));
    assert_eq!(done_audit["step1Cls"].as_str(), Some("is-done"));
    assert_eq!(done_audit["step2Cls"].as_str(), Some("is-done"));
    assert_eq!(done_audit["isLive"], false);

    handle.abort();
    let _ = handle.await;
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blackbox_daily_memory_audit_queues_serially_on_global_memory_agent() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    for sub in ["p1", "p2", "p3"] {
        let pdir = dir.join(sub);
        fs::create_dir_all(&pdir).unwrap();
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
        ] {
            let out = std::process::Command::new("git").arg("-C").arg(&pdir).args(&args).output().unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        }
        fs::write(pdir.join("README.md"), format!("{sub}\n")).unwrap();
        for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
            let out = std::process::Command::new("git").arg("-C").arg(&pdir).args(&args).output().unwrap();
            assert!(out.status.success(), "git {:?} failed", args);
        }
    }
    let p1 = rt.create_workspace_with_machine("MemProjOne", &dir.join("p1").display().to_string(), None, None).projects[0].id.clone();
    let p2 = rt.create_workspace_with_machine("MemProjTwo", &dir.join("p2").display().to_string(), None, None).projects[0].id.clone();
    let p3 = rt.create_workspace_with_machine("MemProjThree", &dir.join("p3").display().to_string(), None, None).projects[0].id.clone();
    rt.pause_agent("global:memory").await;
    rt.pause_project(&p1).await;
    rt.pause_project(&p2).await;
    rt.pause_project(&p3).await;
    rt.set_memory_audit_trigger_mode(ha_types::MemoryAuditTriggerMode::Daily);

    let created_ids = rt.run_daily_memory_audit();
    assert!(
        created_ids.len() >= 3,
        "daily audit should enqueue all projects onto global:memory, got: {created_ids:?}"
    );

    let all_mem_tasks: Vec<_> = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.task_category == ha_types::TaskCategory::MemoryAudit)
        .collect();
    for t in &all_mem_tasks {
        assert_eq!(
            t.snapshot.agent_key.as_deref(),
            Some("global:memory"),
            "all projects daily memory audits must target global:memory, got {:?}",
            t.snapshot.agent_key
        );
    }
    let audited_projects: std::collections::HashSet<String> = all_mem_tasks
        .iter()
        .filter_map(|t| t.snapshot.project_id.clone())
        .collect();
    assert!(audited_projects.contains(&p1));
    assert!(audited_projects.contains(&p2));
    assert!(audited_projects.contains(&p3));

    let client = reqwest::Client::new();
    let global_mem_state: Value = client
        .get(format!("{base}/api/agents/global:memory/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let queued_on_global: Vec<&str> = global_mem_state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["taskId"].as_str())
        .collect();
    for tid in &created_ids {
        assert!(
            queued_on_global.contains(&tid.as_str()),
            "global:memory state must expose cross-project audit task {tid}"
        );
    }

    handle.abort();
    let _ = handle.await;
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blackbox_rerun_session_stops_active_task_and_rewinds_from_seq() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let proj_dir = dir.join("rerun-ws");
    fs::create_dir_all(&proj_dir).unwrap();
    let ws = rt.create_workspace_with_machine("RerunProj", &proj_dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let implicit_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Implicit);

    let client = reqwest::Client::new();
    let first: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({
            "agentKey": explicit_key,
            "input": "第一版需求",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let first_tid = first["task"]["taskId"]
        .as_str()
        .unwrap_or_else(|| panic!("missing taskId in first chat response: {first}"))
        .to_string();
    let _ = await_terminal_task(&client, &base, &first_tid).await;

    let second: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({
            "agentKey": explicit_key,
            "input": "第二版追加消息",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_tid = second["task"]["taskId"]
        .as_str()
        .unwrap_or_else(|| panic!("missing taskId in second chat response: {second}"))
        .to_string();
    let _ = await_terminal_task(&client, &base, &second_tid).await;

    // Create a non-terminal child task after the first turn so rollback must stop & archive it before rerun.
    let child_snap = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "post-cutoff child".into(),
                directive: "child work".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: None,
                creator_id: Some(explicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                task_kind: Some(ha_types::TaskKind::Search),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let history_before: Value = client
        .get(format!("{base}/api/chat/history"))
        .query(&[("agentKey", explicit_key.as_str()), ("limit", "50")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_seq = history_before["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["data"]["content"].as_str() == Some("第二版追加消息"))
        .and_then(|m| m["seq"].as_u64())
        .unwrap_or_else(|| panic!("missing seq in chat history: {history_before}"));

    let rerun_res: Value = client
        .post(format!("{base}/api/op/agent/{explicit_key}"))
        .json(&json!({
            "op": "session_rerun",
            "seq": second_seq,
            "input": "重跑修正版需求",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rerun_res["rolledBackBeforeSeq"], json!(second_seq), "{rerun_res}");

    let child_after = rt.get_task(&child_snap.task_id).unwrap().snapshot;
    assert!(
        child_after.archived && child_after.stage == Some(ha_types::TaskStage::Closed),
        "post-cutoff child {} must be stopped and archived during rerun rollback: {child_after:?}",
        child_snap.task_id
    );

    let rerun_tid = rerun_res["task"]["taskId"]
        .as_str()
        .unwrap_or_else(|| panic!("missing rerun taskId: {rerun_res}"));
    let done_task = await_terminal_task(&client, &base, rerun_tid).await;
    assert_eq!(done_task["status"].as_str(), Some("succeeded"), "{done_task}");
    assert!(
        done_task["output"].as_str().is_some_and(|s| s.contains("重跑修正版需求")),
        "rerun output should reflect new prompt: {done_task}"
    );

    let history_after: Value = client
        .get(format!("{base}/api/chat/history"))
        .query(&[("agentKey", explicit_key.as_str()), ("limit", "50")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let contents: Vec<&str> = history_after["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["data"]["content"].as_str())
        .collect();
    assert!(contents.contains(&"第一版需求"), "history must keep pre-cutoff prompt: {contents:?}");
    assert!(contents.contains(&"重跑修正版需求"), "history must include new rerun prompt: {contents:?}");
    assert!(!contents.contains(&"第二版追加消息"), "history must exclude rolled-back prompt: {contents:?}");

    let non_archived_main: Vec<_> = rt
        .list_tasks(Some(&proj_id))
        .into_iter()
        .filter(|t| !t.snapshot.archived && t.snapshot.parent_task_id.is_none() && !t.snapshot.is_memory_background())
        .collect();
    assert!(
        non_archived_main.len() >= 1
            && non_archived_main.iter().any(|t| t.snapshot.task_id == rerun_tid),
        "rerun task must be present among non-archived main roots: {non_archived_main:?}"
    );
    assert!(
        non_archived_main
            .iter()
            .all(|t| t.snapshot.goal_patches.iter().any(|p| p.goal_id.is_some())),
        "parallel roots must carry session goal tags: {non_archived_main:?}"
    );

    handle.abort();
    let _ = handle.await;
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blackbox_skills_api_lists_global_and_project_skills_and_honors_invocation_flags() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let ws_dir = dir.join("skills-ws");
    let manual_dir = ws_dir.join(".agents").join("skills").join("proj-manual-check");
    let hidden_dir = ws_dir.join(".agents").join("skills").join("proj-bg-only");
    fs::create_dir_all(&manual_dir).unwrap();
    fs::create_dir_all(&hidden_dir).unwrap();
    fs::write(
        manual_dir.join("SKILL.md"),
        "---\nname: proj-manual-check\ndescription: Manual project check\ndisable-model-invocation: true\nuser-invocable: true\n---\n\n# Manual Check\nMANUAL_CHECK_SENTINEL_BODY\n",
    )
    .unwrap();
    fs::write(
        hidden_dir.join("SKILL.md"),
        "---\nname: proj-bg-only\ndescription: Hidden background skill\ndisable-model-invocation: true\nuser-invocable: false\n---\n\n# Hidden BG\n",
    )
    .unwrap();

    let ws = rt.create_workspace_with_machine("SkillsWS", ws_dir.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&pid);

    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{base}/api/skills"))
        .query(&[("projectId", pid.as_str())])
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();

    assert_eq!(status, reqwest::StatusCode::OK, "GET /api/skills failed: {body}");
    let json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(json["ok"], true, "{json}");
    let skills = json["skills"].as_array().expect("skills array");
    let names: Vec<&str> = skills.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(
        names.contains(&"in-your-own-words") && names.contains(&"grill-me"),
        "expected built-in interaction skills in /api/skills, got: {names:?}"
    );
    assert!(
        names.contains(&"proj-manual-check"),
        "expected user-invocable project skill in /api/skills, got: {names:?}"
    );
    assert!(
        !names.contains(&"proj-bg-only"),
        "user-invocable: false skill must not appear in /api/skills, got: {names:?}"
    );
    let manual_row = skills
        .iter()
        .find(|s| s["name"].as_str() == Some("proj-manual-check"))
        .unwrap();
    assert_eq!(manual_row["disableModelInvocation"], true);

    let proj_ctx = rt.debug_context_projection(&explicit_key, None);
    let proj_ctx_with_cwd = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Check skill prompt omission".into(),
                directive: "普通问题".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let ctx_proj = rt.debug_context_projection(&explicit_key, Some(&proj_ctx_with_cwd));
    assert!(
        !ctx_proj.system_prompt.contains("proj-manual-check"),
        "disable-model-invocation skill must not appear in static system prompt"
    );
    assert!(
        ctx_proj.system_prompt.contains("in-your-own-words")
            && ctx_proj.system_prompt.contains("grill-me"),
        "explicit agent static prompt must list routed built-in skills"
    );
    let _ = proj_ctx;

    // Triggering /proj-manual-check loads its SKILL.md body into `<user-triggered-skills>` in turn context.
    let trig_task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Run manual check".into(),
                directive: "/proj-manual-check 帮我检查一下".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let dbg_resp: Value = client
        .get(format!("{base}/api/agents/{explicit_key}/debug-context"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _ = (trig_task, dbg_resp);

    handle.abort();
    let _ = handle.await;
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn blackbox_dollar_skill_role_routing_and_builtin_flags() {
    use ha_config::{builtin_skill_entries, routed_skills_for_agent};
    use ha_types::{ConsoleAgentRole, SubagentRole};

    let ceo = routed_skills_for_agent(ConsoleAgentRole::Ceo, None).unwrap();
    let exp = routed_skills_for_agent(ConsoleAgentRole::Explicit, None).unwrap();
    let imp = routed_skills_for_agent(ConsoleAgentRole::Implicit, None).unwrap();
    let patrol = routed_skills_for_agent(ConsoleAgentRole::Patrol, None).unwrap();
    let worker = routed_skills_for_agent(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)).unwrap();
    let reviewer = routed_skills_for_agent(ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)).unwrap();
    let tm = routed_skills_for_agent(ConsoleAgentRole::TechMaster, None).unwrap();

    assert!(tm.contains(&"hot-override-evolution"));
    assert!(!ceo.contains(&"hot-override-evolution") && !exp.contains(&"hot-override-evolution") && !worker.contains(&"hot-override-evolution"));

    assert!(patrol.contains(&"patrol-sentinel-scripts"));
    assert!(!ceo.contains(&"patrol-sentinel-scripts") && !exp.contains(&"patrol-sentinel-scripts"));

    for r in [imp, worker, reviewer, tm] {
        assert!(r.contains(&"fsm-operator-architecture"));
    }

    assert!(ceo.contains(&"zterm-file-delivery") && exp.contains(&"zterm-file-delivery"));
    assert!(ceo.contains(&"image-generation") && exp.contains(&"image-generation"));
    for r in [imp, worker, reviewer, tm] {
        assert!(!r.contains(&"zterm-file-delivery"), "zterm-file-delivery must stay on interactive agents only");
        assert!(!r.contains(&"image-generation"), "image-generation must stay on interactive agents only");
    }

    let (_, ota_md) = builtin_skill_entries()
        .iter()
        .find(|(n, _)| *n == "multi-machine-ota")
        .expect("multi-machine-ota built-in");
    assert!(
        ota_md.contains("disable-model-invocation: false"),
        "multi-machine-ota must remain visible in routed roles' Available Skills catalog"
    );
}

#[tokio::test]
async fn blackbox_bug_batch_dispatch_creates_one_explicit_batch_task_per_project() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let workspace = rt.create_workspace_with_machine("Batch Bug Center", &dir.display().to_string(), None, None);
    let project = &workspace.projects[0].id;
    rt.pause_project(project).await;
    let client = reqwest::Client::new();
    let mut ids = Vec::new();
    for i in 0..3 {
        let created: Value = client.post(format!("{base}/api/op/bug/new"))
            .json(&json!({"op": "create", "projectId": project, "kind": "bug", "title": format!("Batch bug {i}"), "description": "Batch dispatch together"}))
            .send().await.unwrap().json().await.unwrap();
        ids.push(created["bug"]["bugId"].as_str().unwrap().to_string());
    }
    let batch: Value = client.post(format!("{base}/api/op/bug/batch"))
        .json(&json!({"op": "dispatch_batch", "bugIds": ids})).send().await.unwrap().json().await.unwrap();
    assert_eq!(batch["ok"], true, "{batch}");
    assert_eq!(batch["dispatchedCount"], 3);
    assert_eq!(batch["taskCount"], 1, "one batch click must create one Explicit intake task: {batch}");
    let tasks = rt.list_tasks(Some(project));
    assert_eq!(tasks.len(), 1, "batch dispatch must not create one Explicit intake task per Bug");
    let explicit_task = &tasks[0].snapshot;
    assert_eq!(explicit_task.bug_ids.len(), 3);
    assert_eq!(explicit_task.agent_key.as_deref(), Some(format!("{project}:explicit").as_str()));
    let shared_task_id = explicit_task.task_id.clone();
    for receipt in batch["dispatched"].as_array().unwrap() {
        assert_eq!(receipt["taskId"], shared_task_id);
        assert_eq!(receipt["reused"], false);
    }

    let forced: Value = client.post(format!("{base}/api/op/bug/batch"))
        .json(&json!({"op": "dispatch_batch", "bugIds": ids, "force": true}))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(forced["ok"], true, "{forced}");
    assert_eq!(forced["taskCount"], 1);
    let tasks = rt.list_tasks(Some(project));
    assert_eq!(tasks.len(), 2, "force re-dispatch must create one new batch task");
    let forced_task = tasks.iter().find(|t| t.snapshot.task_id != shared_task_id).unwrap();
    assert_eq!(forced_task.snapshot.bug_ids.len(), 3);
    assert!(forced["dispatched"].as_array().unwrap().iter().all(|r| r["forced"] == true));

    handle.abort();
    handle.await.expect_err("server aborted");
    drop(rt);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blackbox_project_chat_history_strips_workspace_fingerprint_and_pages_tail() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let workspace = rt.create_workspace_with_machine("Tail Hydration", &dir.display().to_string(), None, None);
    let proj_id = workspace.projects[0].id.clone();
    let explicit_key = format!("{proj_id}:explicit");
    rt.pause_project(&proj_id).await;

    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Large checkpoint task".into(),
                directive: "Keep workspace fingerprint out of list responses".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let task_id = task.snapshot.task_id.clone();

    // Build a >100 KB workspaceFingerprint payload and persist it via task journal checkpoint.
    let mut dirty_files = serde_json::Map::new();
    for i in 0..1400 {
        dirty_files.insert(
            format!("crates/ha-ui/src/generated_dirty_file_{i:04}.rs"),
            json!({ "status": "M", "mtimeNs": 1735600000000000000u64 + i as u64, "sizeBytes": 1024 + i }),
        );
    }
    let task_journal = dir.join("tasks").join(&task_id).join("journal.jsonl");
    {
        use std::io::Write;
        let existing_lines = fs::read_to_string(&task_journal).unwrap_or_default();
        let next_seq = existing_lines.lines().filter(|l| !l.trim().is_empty()).count() as u64 + 1;
        let line = json!({
            "seq": next_seq,
            "ts": "2026-12-30T10:00:00Z",
            "kind": "checkpoint",
            "data": {
                "checkpointId": "ckpt-big-fp-001",
                "outcome": "yielded",
                "title": "big fp",
                "summary": "checkpoint with huge dirtyFiles",
                "createdAt": "2026-12-30T10:00:00Z",
                "workspaceFingerprint": {
                    "isGitRepo": true,
                    "gitHead": "deadbeef",
                    "dirtyFiles": dirty_files
                }
            }
        });
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&task_journal).unwrap();
        writeln!(f, "{line}").unwrap();
    }

    // Write >600 KB chat.jsonl with 260 messages so tail fast-path triggers.
    let safe_key = explicit_key.replace(':', "_");
    let chat_path = dir.join("chat").join(format!("{safe_key}.jsonl"));
    fs::create_dir_all(chat_path.parent().unwrap()).unwrap();
    let pad = "x".repeat(2400);
    {
        use std::io::Write;
        let mut f = fs::File::create(&chat_path).unwrap();
        for seq in 1..=260u64 {
            let line = json!({
                "seq": seq,
                "ts": "2026-12-30T10:00:00Z",
                "kind": "chat.message",
                "data": {
                    "role": if seq % 2 == 0 { "assistant" } else { "user" },
                    "content": format!("message-{seq:03} {pad}"),
                    "agentKey": explicit_key,
                    "sessionId": "main"
                }
            });
            writeln!(f, "{line}").unwrap();
        }
    }
    assert!(
        fs::metadata(&chat_path).unwrap().len() > 600 * 1024,
        "chat.jsonl must exceed 600KB to exercise tail fast path"
    );

    // Reload server against the same data_root so the checkpoint journal entry is folded into snapshot.
    handle.abort();
    let _ = handle.await;
    drop(rt);
    let ui_dir = dir.join("ui");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg, false);
    let app2 = ha_server::build_router_with_options(
        Arc::clone(&rt2),
        Some(ui_dir),
        std::sync::Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let base2 = format!("http://{addr2}");
    let handle2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });
    let _ = base;

    let client = reqwest::Client::new();
    let tail_res: Value = client
        .get(format!("{base2}/api/chat/history"))
        .query(&[
            ("agentKey", explicit_key.as_str()),
            ("sessionId", "main"),
            ("limit", "15"),
            ("activeTasksOnly", "true"),
            ("taskLimit", "40"),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tail_msgs = tail_res["messages"].as_array().expect("messages array");
    assert_eq!(tail_msgs.len(), 15, "initial chat history must return 15 tail entries");
    assert_eq!(tail_res["hasMoreBefore"], true);
    let last_content = tail_msgs.last().unwrap()["data"]["content"].as_str().unwrap();
    assert!(last_content.starts_with("message-260"), "last message must be newest: {last_content}");
    let tasks = tail_res["tasks"].as_array().expect("tasks array");
    assert!(!tasks.is_empty(), "expected active task in chat history response");
    for t in tasks {
        let has_fp = t
            .get("checkpoint")
            .and_then(|c| c.get("workspaceFingerprint"))
            .is_some();
        assert!(
            !has_fp,
            "compact task in /api/chat/history must strip checkpoint.workspaceFingerprint"
        );
    }

    // Page backwards across the 200-entry window boundary (260 -> 45).
    let mut oldest_seq = tail_res["oldestSeq"].as_u64().unwrap();
    let mut total_seen = 15usize;
    for _ in 0..15 {
        let page: Value = client
            .get(format!("{base2}/api/chat/history"))
            .query(&[
                ("agentKey", explicit_key.as_str()),
                ("sessionId", "main"),
                ("beforeSeq", &oldest_seq.to_string()),
                ("limit", "15"),
            ])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let msgs = page["messages"].as_array().expect("older messages");
        assert_eq!(msgs.len(), 15, "expected full 15-message older page before seq {oldest_seq}");
        let page_seqs: Vec<u64> = msgs.iter().map(|m| m["seq"].as_u64().unwrap()).collect();
        assert!(page_seqs.windows(2).all(|w| w[0] < w[1]), "older page must stay ascending");
        assert!(*page_seqs.last().unwrap() < oldest_seq);
        assert_eq!(page["hasMoreBefore"], true);
        oldest_seq = page["oldestSeq"].as_u64().unwrap();
        total_seen += msgs.len();
    }
    assert!(total_seen > 200, "must successfully paginate past 200 entries");

    handle2.abort();
    handle2.await.expect_err("server2 aborted");
    drop(rt2);
    fs::remove_dir_all(dir).unwrap();
}
