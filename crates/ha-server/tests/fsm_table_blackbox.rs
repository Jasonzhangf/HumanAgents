//! Real-HTTP Blackbox Table-Driven FSM Acceptance Suite.
//!
//! Spins up a real `ha-server` Axum HTTP router (`build_router`) backed by a real `KernelRuntime`
//! and temporary `data_root`, executing declarative transition tables strictly through the public
//! HTTP surface (`POST /api/op/{resource}/{id}`, `GET /api/bugs`, `GET /api/tasks/{id}`):
//! 1. Task lifecycle & illegal-edge zero-side-effect matrix
//! 2. Bug lifecycle, strict field validation, & availableOperations projection matrix
//! 3. Unknown resource / unknown op Fail-Closed matrix
//! 4. Persisted corrupted/unknown journal status recovery blackbox (`BugStatus::Unknown` -> `reopen`)

use axum::http::StatusCode;
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_server::build_router;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

struct TestServer {
    base: String,
    rt: Arc<KernelRuntime>,
    dir: PathBuf,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn boot_real_server() -> TestServer {
    let dir = std::env::temp_dir().join(format!("ha-fsm-bb-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HA</title>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = build_router(Arc::clone(&rt), ui_dir);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer {
        base: format!("http://{addr}"),
        rt,
        dir,
        handle,
    }
}

struct OpStep<'a> {
    label: &'a str,
    resource: &'a str,
    op: &'a str,
    payload: Value,
    expect_http: StatusCode,
}

async fn exec_op(
    client: &reqwest::Client,
    base: &str,
    resource: &str,
    id: &str,
    op: &str,
    mut payload: Value,
) -> (StatusCode, Value) {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("op".into(), json!(op));
    }
    let resp = client
        .post(format!("{base}/api/op/{resource}/{id}"))
        .json(&payload)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(json!({}));
    (status, body)
}

#[tokio::test]
async fn ota_restart_requires_the_confirmed_pending_release() {
    let srv = boot_real_server().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let releases = srv.dir.join("releases");
    fs::create_dir_all(&releases).unwrap();
    let manifest = releases.join("manifest.json");
    // Even a regression must stop at the missing binary before activation or self-restart.
    let original = json!({
        "currentReleaseId": "running",
        "pendingRelease": {
            "releaseId": "replacement", "version": "2", "stagedAt": "1",
            "source": "local_stage", "binaryPath": srv.dir.join("never-created")
        }
    }).to_string();
    fs::write(&manifest, &original).unwrap();

    for (payload, expected_error) in [
        (json!({"expectedReleaseId": "confirmed"}), "请重新确认"),
        (json!({}), "请重新确认"),
        (json!({"expectedReleaseId": 42}), "请重新确认"),
        (json!({"expectedReleaseId": "replacement"}), "待更新二进制文件不存在"),
    ] {
        let (status, body) = exec_op(
            &client, &srv.base, "daemon", "local", "apply_update_restart", payload,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["ok"], false);
        assert_eq!(fs::read_to_string(&manifest).unwrap(), original);
        assert!(!releases.join("current").is_symlink());
        assert!(!srv.rt.is_restarting_freeze());
        assert!(!srv.dir.join("planned-restart.marker").exists());
        assert!(body["error"].as_str().unwrap().contains(expected_error), "{body}");
    }
}

#[tokio::test]
async fn http_engineering_close_requires_delivery_before_any_success_write() {
    let srv = boot_real_server().await;
    let client = reqwest::Client::new();
    let root = srv.dir.join("project");
    fs::create_dir_all(&root).unwrap();
    let ws = srv
        .rt
        .create_workspace("close-test", root.to_str().unwrap());
    let pid = &ws.projects[0].id;
    let explicit = ha_types::default_explicit_agent_for_project(pid);
    let implicit = ha_types::default_implicit_agent_for_project(pid);
    let bug = srv
        .rt
        .create_bug(
            Some(pid),
            ha_types::BugKind::Bug,
            "unreviewed",
            "no receipt",
            None,
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let task = srv
        .rt
        .create_task(
            TaskCreateInput {
                title: "Fix unreviewed bug".into(),
                directive: "implement".into(),
                project_id: Some(pid.clone()),
                bug_ids: vec![bug.bug_id],
                canonical_dispatch_kind: Some("debug".into()),
                task_kind: Some(ha_types::TaskKind::Debug),
                write_scope: vec!["src/bug.rs".into()],
                creator_id: Some(explicit.clone()),
                initial_owner: Some(implicit.clone()),
                agent_key: Some(implicit),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let path = srv.rt.store.journal_path(&task.task_id);
    let before = fs::read(&path).unwrap();
    for outcome in ["verified_delivered", "unknown"] {
        let (code, body) = exec_op(
            &client,
            &srv.base,
            "task",
            &task.task_id,
            "close",
            json!({"actor": explicit, "deliveryOutcome": outcome}),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[tokio::test]
async fn task_journal_projects_input_sources_without_rewriting_old_records() {
    let srv = boot_real_server().await;
    let task = srv.rt.create_task(
        TaskCreateInput {
            title: "Journal projection".into(),
            directive: "read inputs".into(),
            agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.into()),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    let cases = [
        (json!({"source": "user"}), "user", true, "用户输入 / 补充"),
        (json!({"source": "swarm_directed"}), "swarm_directed", false, "Agent 定向任务指令"),
        (json!({"source": "swarm_board", "isSteer": true}), "swarm_board", false, "Swarm Board 通知"),
        (json!({"source": "comm_send", "deliveryEventId": format!("board:root:7:{}", task.task_id)}), "swarm_board", false, "Swarm Board 通知"),
        (json!({"isAnswer": true}), "answer", true, "用户选择 / 回答"),
        (json!({"isSteer": true}), "steer", true, "用户 Steer 转向"),
        (json!({}), "legacy_untagged", false, "任务输入 / 唤醒"),
    ];
    let path = srv.rt.store.journal_path(&task.task_id);
    for (input, ..) in &cases {
        let mut data: BTreeMap<String, Value> = serde_json::from_value(input.clone()).unwrap();
        data.insert("text".into(), json!("identical body"));
        srv.rt.store.append(&path, "task.input", data).unwrap();
    }
    let before = fs::read(&path).unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (suffix, field) in [("/journal", "entries"), ("", "journal")] {
        let body: Value = client.get(format!("{}/api/tasks/{}{}", srv.base, task.task_id, suffix))
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        let inputs = body[field].as_array().unwrap().iter()
            .filter(|entry| entry["kind"] == "task.input").collect::<Vec<_>>();
        assert_eq!(inputs.len(), cases.len());
        for (input, (_, source, human, label)) in inputs.into_iter().zip(&cases) {
            let data = &input["data"];
            assert_eq!(data["source"], *source);
            assert_eq!(data["isHumanOrigin"], *human);
            assert_eq!(data["uiTagLabel"], *label);
            assert_eq!(data["text"], "identical body");
        }
    }
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn http_task_list_preserves_current_review_and_rejects_missing_proof() {
    let srv = boot_real_server().await;
    let root = srv.dir.join("review-projection-project");
    fs::create_dir_all(&root).unwrap();
    let workspace = srv.rt.create_workspace("review projection", root.to_str().unwrap());
    let project_id = workspace.projects[0].id.clone();
    let owner = ha_types::default_implicit_agent_for_project(&project_id);
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let parent = srv.rt.create_task(
        TaskCreateInput {
            title: "reviewed delivery".into(),
            directive: "exercise public receipt projection".into(),
            project_id: Some(project_id),
            creator_id: Some(explicit),
            agent_key: Some(owner.clone()),
            initial_owner: Some(owner.clone()),
            task_kind: Some(ha_types::TaskKind::Work),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    let client = reqwest::Client::new();
    srv.rt.store.append(
        &srv.rt.store.journal_path(&parent.task_id),
        "task.updated",
        BTreeMap::from([("deliveryVersion".into(), Value::from(4))]),
    ).unwrap();

    let created = srv.rt.handle_kernel_tool(&parent.task_id, &parent, &owner, &ha_types::ToolCall {
        call_id: "spawn-reviewer".into(),
        name: "task.create".into(),
        arguments: BTreeMap::from([
            ("title".into(), json!("independent review")),
            ("directive".into(), json!("review the submitted delivery")),
            ("subagentRole".into(), json!("reviewer")),
        ]),
    }, &[]).await.unwrap();
    assert!(created.ok, "Reviewer task creation failed: {}", created.output);
    let reviewer_id = serde_json::from_str::<Value>(&created.output).unwrap()["taskId"]
        .as_str().unwrap().to_string();
    let reviewer = srv.rt.store.rebuild_task_snapshot(&reviewer_id).unwrap();
    let report = srv.rt.handle_kernel_tool(&reviewer_id, &reviewer, &owner, &ha_types::ToolCall {
        call_id: "review-report".into(),
        name: "review.write_report".into(),
        arguments: BTreeMap::from([("content".into(), json!("# Review\n\nThe submitted delivery passes."))]),
    }, &[]).await.unwrap();
    assert!(report.ok, "review report failed: {}", report.output);
    let report_path = serde_json::from_str::<Value>(&report.output).unwrap()["reportPath"]
        .as_str().unwrap().to_string();
    let ended = srv.rt.handle_kernel_tool(&reviewer_id, &reviewer, &owner, &ha_types::ToolCall {
        call_id: "review-end".into(),
        name: "turn.end".into(),
        arguments: BTreeMap::from([
            ("outcome".into(), json!("succeeded")),
            ("deliveryOutcome".into(), json!("verified_delivered")),
            ("verdict".into(), json!("ok")),
            ("reportPath".into(), json!(report_path)),
            ("summary".into(), json!("review passed")),
        ]),
    }, &[]).await.unwrap();
    assert!(ended.ok, "Reviewer completion failed: {}", ended.output);

    let tasks: Value = client.get(format!("{}/api/tasks", srv.base)).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    let delivery = tasks["tasks"].as_array().unwrap().iter()
        .find(|task| task["taskId"] == parent.task_id).unwrap();
    let receipt = &delivery["reviewReceipts"][0];
    assert_eq!(receipt["reviewerTaskId"], reviewer_id);
    assert_eq!(receipt["reviewedTaskId"], parent.task_id);
    assert_eq!(receipt["reviewedDeliveryVersion"], 4);
    assert_eq!(receipt["reviewedDeliveryVersion"], delivery["deliveryVersion"],
        "the public task list must expose the version that this receipt actually reviewed");
    assert_eq!(receipt["verdict"], "ok");
    assert!(receipt["reportPath"].as_str().is_some_and(|path| !path.is_empty()));
    let reviewer_task = tasks["tasks"].as_array().unwrap().iter()
        .find(|task| task["taskId"] == reviewer_id).unwrap();
    assert_eq!(reviewer_task["parentTaskId"], parent.task_id);
    assert_eq!(reviewer_task["subagentRole"], "reviewer");

    let unreviewed = srv.rt.create_task(
        TaskCreateInput {
            title: "unreviewed delivery".into(),
            directive: "must not show independent review proof".into(),
            project_id: Some(workspace.projects[0].id.clone()),
            creator_id: Some(ha_types::default_explicit_agent_for_project(&workspace.projects[0].id)),
            agent_key: Some(owner.clone()),
            initial_owner: Some(owner),
            task_kind: Some(ha_types::TaskKind::Work),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    let tasks: Value = client.get(format!("{}/api/tasks", srv.base)).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    let unreviewed = tasks["tasks"].as_array().unwrap().iter()
        .find(|task| task["taskId"] == unreviewed.task_id).unwrap();
    assert!(unreviewed["reviewReceipts"].as_array().is_none_or(Vec::is_empty),
        "the public projection must not fabricate review proof for an unreviewed delivery");
}

#[tokio::test]
async fn http_bug_update_requires_explicit_discard_and_reopen_invalidates_old_resolution() {
    let srv = boot_real_server().await;
    let bug = srv
        .rt
        .create_bug(
            None,
            ha_types::BugKind::Bug,
            "discard and reopen regression",
            "verify explicit discard semantics",
            None,
            Some("test"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();

    let (text_close, _) = exec_op(
        &reqwest::Client::new(),
        &srv.base,
        "bug",
        &bug.bug_id,
        "update",
        json!({ "status": "closed", "note": "obsolete: duplicate" }),
    )
    .await;
    assert_eq!(text_close, StatusCode::BAD_REQUEST);

    let (discarded_code, discarded) = exec_op(
        &reqwest::Client::new(),
        &srv.base,
        "bug",
        &bug.bug_id,
        "update",
        json!({ "status": "closed", "discard": true, "note": "confirmed duplicate" }),
    )
    .await;
    assert_eq!(discarded_code, StatusCode::OK, "{discarded}");
    assert_eq!(discarded["bug"]["discarded"], true);

    let (reopen_code, reopened) = exec_op(
        &reqwest::Client::new(),
        &srv.base,
        "bug",
        &bug.bug_id,
        "reopen",
        json!({ "reason": "issue recurred" }),
    )
    .await;
    assert_eq!(reopen_code, StatusCode::OK, "{reopened}");
    assert_eq!(reopened["bug"]["status"], "reopened");
    assert_eq!(reopened["bug"]["discarded"], false);
    assert!(reopened["bug"]["reopenedAt"].as_str().is_some());

    let (old_resolution, _) = exec_op(
        &reqwest::Client::new(),
        &srv.base,
        "bug",
        &bug.bug_id,
        "update",
        json!({ "status": "resolved", "note": "obsolete: duplicate" }),
    )
    .await;
    assert_eq!(old_resolution, StatusCode::BAD_REQUEST);
    let (text_close_after_reopen, _) = exec_op(
        &reqwest::Client::new(),
        &srv.base,
        "bug",
        &bug.bug_id,
        "update",
        json!({ "status": "closed", "note": "obsolete: duplicate" }),
    )
    .await;
    assert_eq!(text_close_after_reopen, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn blackbox_http_task_and_bug_fsm_tables_enforce_legal_illegal_and_unknown() {
    let srv = boot_real_server().await;
    let client = reqwest::Client::new();

    // ---- Table 1: Task Lifecycle Matrix via POST /api/op/task/{id} ----
    let task = srv
        .rt
        .create_task(
            TaskCreateInput {
                title: "Blackbox FSM Task".into(),
                directive: "Run table test".into(),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();

    let task_table = [
        OpStep {
            label: "illegal reopen on live Created task",
            resource: "task",
            op: "reopen",
            payload: json!({}),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "legal stop on live task",
            resource: "task",
            op: "stop",
            payload: json!({ "reason": "blackbox-stop" }),
            expect_http: StatusCode::OK,
        },
        OpStep {
            label: "illegal resume on Stopped task (zero side effects)",
            resource: "task",
            op: "resume",
            payload: json!({}),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "legal archive on Stopped task",
            resource: "task",
            op: "archive",
            payload: json!({}),
            expect_http: StatusCode::OK,
        },
        OpStep {
            label: "legal unarchive on archived task",
            resource: "task",
            op: "unarchive",
            payload: json!({}),
            expect_http: StatusCode::OK,
        },
        OpStep {
            label: "legal reopen on Stopped task",
            resource: "task",
            op: "reopen",
            payload: json!({}),
            expect_http: StatusCode::OK,
        },
    ];

    for step in &task_table {
        let (code, body) = exec_op(&client, &srv.base, step.resource, &tid, step.op, step.payload.clone()).await;
        assert_eq!(
            code, step.expect_http,
            "Task table step `{}` failed: status={code}, body={body}",
            step.label
        );
    }

    // Exercise task/close guards on a dedicated non-enqueued live task so `reopen`'s
    // background worker execution cannot auto-close the task before `close` runs.
    let close_task = srv
        .rt
        .create_task(
            TaskCreateInput {
                title: "Blackbox FSM Close Task".into(),
                directive: "Run close table test".into(),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let close_tid = close_task.snapshot.task_id.clone();
    for step in &[
        OpStep {
            label: "reject task/close missing required actor",
            resource: "task",
            op: "close",
            payload: json!({ "note": "missing actor" }),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "legal task/close with explicit actor",
            resource: "task",
            op: "close",
            payload: json!({ "actor": "user", "note": "closed cleanly" }),
            expect_http: StatusCode::OK,
        },
        OpStep {
            label: "illegal task/close on already Closed task",
            resource: "task",
            op: "close",
            payload: json!({ "actor": "user", "note": "duplicate close" }),
            expect_http: StatusCode::BAD_REQUEST,
        },
    ] {
        let (code, body) = exec_op(&client, &srv.base, step.resource, &close_tid, step.op, step.payload.clone()).await;
        assert_eq!(
            code, step.expect_http,
            "Task table step `{}` failed: status={code}, body={body}",
            step.label
        );
    }

    // ---- Table 2: Bug Lifecycle + Strict Validation Matrix via POST /api/op/bug/{id} ----
    let bug = srv
        .rt
        .create_bug(
            None,
            ha_types::BugKind::Bug,
            "Blackbox FSM Bug",
            "Repro steps",
            Some("p1"),
            Some("test"),
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let bid = bug.bug_id.clone();
    let open_bugs: Value = client.get(format!("{}/api/bugs", srv.base))
        .send().await.unwrap().json().await.unwrap();
    let open = open_bugs["bugs"].as_array().unwrap().iter()
        .find(|b| b["bugId"] == bid).expect("new bug in HTTP projection");
    assert_eq!(open["status"], "open");
    assert!(open["availableOperations"].as_array().unwrap().iter()
        .any(|op| op["op"] == "dispatch_ticket" && op["enabled"] == true));

    let bug_table = [
        OpStep {
            label: "reject bug/reopen missing required reason",
            resource: "bug",
            op: "reopen",
            payload: json!({}),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "reject bug/update with unknown status string",
            resource: "bug",
            op: "update",
            payload: json!({ "status": "bogus_status_v99" }),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "resolution prose alone cannot establish delivery",
            resource: "bug",
            op: "update",
            payload: json!({ "status": "resolved", "note": "fixed in blackbox" }),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "resolution text cannot mark an issue as discarded",
            resource: "bug",
            op: "update",
            payload: json!({ "status": "closed", "note": "obsolete: invalid sample" }),
            expect_http: StatusCode::BAD_REQUEST,
        },
        OpStep {
            label: "explicit user discard closes without claiming a fix",
            resource: "bug",
            op: "update",
            payload: json!({ "status": "closed", "discard": true, "note": "invalid sample" }),
            expect_http: StatusCode::OK,
        },
        OpStep {
            label: "bug/update open on a closed record executes the reopened transition plan",
            resource: "bug",
            op: "update",
            payload: json!({ "status": "open" }),
            expect_http: StatusCode::OK,
        },
        OpStep {
            label: "legal bug/reopen Closed -> Reopened with explicit reason",
            resource: "bug",
            op: "reopen",
            payload: json!({ "reason": "regression verified" }),
            expect_http: StatusCode::OK,
        },
    ];

    for step in &bug_table {
        let (code, body) = exec_op(&client, &srv.base, step.resource, &bid, step.op, step.payload.clone()).await;
        assert_eq!(
            code, step.expect_http,
            "Bug table step `{}` failed: status={code}, body={body}",
            step.label
        );
        if step.op == "update"
            && step.expect_http == StatusCode::OK
            && step.label != "bug/update open on a closed record executes the reopened transition plan"
        {
            let ops = body["bug"]["availableOperations"].as_array().expect("availableOperations projected");
            assert!(ops.iter().any(|o| o["op"] == "reopen" && o["enabled"] == true));
            assert!(ops.iter().any(|o| o["op"] == "dispatch_ticket" && o["enabled"] == false));
        }
        if step.label == "bug/update open on a closed record executes the reopened transition plan" {
            assert_eq!(body["bug"]["status"], "reopened", "{body}");
            assert_eq!(body["bug"]["reopenCount"], 1, "{body}");
            assert_eq!(body["bug"]["discarded"], false, "{body}");
            let listed: Value = client
                .get(format!("{}/api/bugs?includeClosed=true", srv.base))
                .send().await.unwrap().json().await.unwrap();
            let projected = listed["bugs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|bug| bug["bugId"] == bid)
                .expect("reopened bug in rebuilt HTTP projection");
            assert_eq!(projected["status"], "reopened", "{projected}");
            assert_eq!(projected["reopenCount"], 1, "{projected}");
            assert_eq!(projected["discarded"], false, "{projected}");
        }
        if step.op == "reopen" && step.expect_http == StatusCode::OK {
            assert_eq!(body["bug"]["status"], "reopened");
            assert!(body["bug"]["resolution"].is_null());
            assert_eq!(body["bug"]["reopenCount"], 1);
        }
    }

    // ---- Table 3: Unknown Resource / Unknown Op Fail-Closed Matrix ----
    for (res, id, op) in [
        ("unknown_resource", "id-1", "stop"),
        ("task", tid.as_str(), "nonexistent_op"),
        ("bug", bid.as_str(), ""),
        ("design", "d-1", "deliver_bug"),
    ] {
        let (code, body) = exec_op(&client, &srv.base, res, id, op, json!({})).await;
        assert_eq!(
            code,
            StatusCode::BAD_REQUEST,
            "Unknown/invalid ({res}, {op}) must fail closed with 400, got {code}: {body}"
        );
    }

    // ---- Table 4: Persisted Corrupted/Unknown Bug Status Recovery Blackbox ----
    let bugs_journal = srv.dir.join("bugs.jsonl");
    let mut corrupt_data = std::collections::BTreeMap::new();
    for (k, v) in [
        ("bugId", json!("BUG-CORRUPT-001")),
        ("projectId", json!("global")),
        ("kind", json!("bug")),
        ("title", json!("Corrupted Status Record")),
        ("description", json!("Persisted unknown status from future version")),
        ("status", json!("corrupted_future_v99")),
        ("source", json!("test")),
        ("reopenCount", json!(0)),
        ("createdBy", json!("test")),
        ("createdAt", json!("2026-12-09T00:00:00Z")),
        ("updatedAt", json!("2026-12-09T00:00:00Z")),
    ] {
        corrupt_data.insert(k.to_string(), v);
    }
    srv.rt
        .store
        .append(&bugs_journal, "bug.created", corrupt_data)
        .unwrap();

    let list_resp: Value = client
        .get(format!("{}/api/bugs?includeClosed=true", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let corrupt_bug = list_resp["bugs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["bugId"] == "BUG-CORRUPT-001")
        .expect("corrupted unknown status bug must NOT be silently dropped");
    assert_eq!(corrupt_bug["status"], "unknown");
    let c_ops = corrupt_bug["availableOperations"].as_array().unwrap();
    assert!(c_ops.iter().any(|o| o["op"] == "dispatch_ticket" && o["enabled"] == false));
    assert!(c_ops.iter().any(|o| o["op"] == "resolve" && o["enabled"] == false));
    assert!(c_ops.iter().any(|o| o["op"] == "reopen" && o["enabled"] == true));
    assert!(c_ops.iter().any(|o| o["op"] == "close" && o["enabled"] == true));

    // Recover the Unknown bug cleanly via POST /api/op/bug/BUG-CORRUPT-001
    let (rec_code, rec_body) = exec_op(
        &client,
        &srv.base,
        "bug",
        "BUG-CORRUPT-001",
        "reopen",
        json!({ "reason": "recover unknown status" }),
    )
    .await;
    assert_eq!(rec_code, StatusCode::OK, "recovering Unknown bug via reopen must succeed: {rec_body}");
    assert_eq!(rec_body["bug"]["status"], "reopened");

    // =========================================================================
    // Table 5: Code-Generated Single-Source-of-Truth Approval Authority Matrix
    // =========================================================================
    let mat_res = client
        .get(format!("{}/api/system/approval-matrix", srv.base))
        .send()
        .await
        .expect("GET /api/system/approval-matrix");
    let mat_code = mat_res.status();
    let mat_body: Value = mat_res.json().await.unwrap_or(Value::Null);
    assert_eq!(mat_code, StatusCode::OK, "GET /api/system/approval-matrix must succeed: {mat_body}");
    assert_eq!(mat_body["ok"], true);
    assert!(
        mat_body["roleScopeAndTools"].as_array().is_some_and(|a| a.len() == 11),
        "roleScopeAndTools must cover all 11 RoleProfileId entries"
    );
    assert!(
        mat_body["authorityRules"].as_array().is_some_and(|a| !a.is_empty()),
        "authorityRules must be non-empty"
    );
    assert!(
        mat_body["resolutionRules"].as_array().is_some_and(|a| !a.is_empty()),
        "resolutionRules must be non-empty"
    );

    // =========================================================================
    // Table 6: Live Executable DAG Tables & Runtime-Modifiable Policy Table API
    // =========================================================================
    let dag_res = client
        .get(format!("{}/api/system/dag-tables", srv.base))
        .send()
        .await
        .expect("GET /api/system/dag-tables");
    assert_eq!(dag_res.status(), StatusCode::OK);
    let dag_body: Value = dag_res.json().await.unwrap();
    assert_eq!(dag_body["ok"], true);
    assert_eq!(dag_body["engine"], "typed_composite_chip_sese_v2");
    assert_eq!(dag_body["compiler"], "appsdk_chip_compiler");
    let dag_tables = dag_body["tables"].as_array().expect("dag tables array");
    assert!(dag_tables.is_empty(), "legacy runtime DagTable registry must be empty after S1-S9 convergence");
    let subject_chips = dag_body["subjectChips"]
        .as_array()
        .expect("subjectChips array");
    assert_eq!(subject_chips.len(), 32);
    for expected in [
        "S1PolicyGovernance",
        "S1WorkspaceCreate",
        "S4TaskCreateAdmission",
        "S4TaskCloseTurn",
        "S5ToolExecGate",
        "S5ToolSandboxPlan",
        "S6EscalationTriage",
        "S6ChatIntakeRoute",
        "S7WatchdogSweep",
        "S8MemorySettlement",
        "S9QqbotInbound",
        "S10ProviderSelect",
        "S10ProviderFailover",
        "S11BoardProjection",
        "S11BugViewProjection",
        "S11ProjectOverview",
        "S11MemberDualStatus",
        "S11ExecutionGraph",
    ] {
        assert!(
            subject_chips.iter().any(|c| {
                c["name"] == expected
                    && c["mermaid"]
                        .as_str()
                        .is_some_and(|m| m.contains("flowchart TD"))
                    && c["graph"]["nodes"]
                        .as_array()
                        .is_some_and(|nodes| !nodes.is_empty())
                    && c["graph"]["edges"]
                        .as_array()
                        .is_some_and(|edges| !edges.is_empty())
            }),
            "missing subjectChip or compiler graph for {expected} in /api/system/dag-tables"
        );
    }

    // Dynamically modify runtime permission policy table without restart
    let put_ok = client
        .put(format!("{}/api/system/policy-table", srv.base))
        .json(&json!({
            "roleSandboxUnrestricted": { "implicit": true },
            "approvalRouteOverrides": []
        }))
        .send()
        .await
        .expect("PUT /api/system/policy-table valid");
    assert_eq!(put_ok.status(), StatusCode::OK);
    let put_ok_body: Value = put_ok.json().await.unwrap();
    assert_eq!(
        put_ok_body["runtimeOverrides"]["roleSandboxUnrestricted"]["implicit"],
        true
    );

    // Dynamic permission overrides remain configurable, but Worker writeScope cannot
    // expand access beyond the workspace sandbox.
    let put_bad_worker_scope = client
        .put(format!("{}/api/system/policy-table", srv.base))
        .json(&json!({
            "roleWriteScopeExtendsSandbox": { "worker": true }
        }))
        .send()
        .await
        .expect("PUT /api/system/policy-table worker writeScope extension");
    assert_eq!(put_bad_worker_scope.status(), StatusCode::BAD_REQUEST);

    // Verify GET /api/system/policy-table reflects the live update immediately
    let get_pol: Value = client
        .get(format!("{}/api/system/policy-table", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        get_pol["runtimeOverrides"]["roleSandboxUnrestricted"]["implicit"],
        true
    );

    // Fail-closed: unknown role or bypassing DestructiveCapability must return 400
    let put_bad_role = client
        .put(format!("{}/api/system/policy-table", srv.base))
        .json(&json!({
            "roleSandboxUnrestricted": { "unknown_role_xyz": true }
        }))
        .send()
        .await
        .expect("PUT /api/system/policy-table bad role");
    assert_eq!(put_bad_role.status(), StatusCode::BAD_REQUEST);

    let put_bad_destructive = client
        .put(format!("{}/api/system/policy-table", srv.base))
        .json(&json!({
            "approvalRouteOverrides": [{
                "role": "implicit",
                "trigger": "destructive_capability",
                "route": "self_decide_no_approval",
                "requiresHuman": false,
                "rationale": "should fail closed"
            }]
        }))
        .send()
        .await
        .expect("PUT /api/system/policy-table bad destructive");
    assert_eq!(put_bad_destructive.status(), StatusCode::BAD_REQUEST);

    // Project-scoped dynamic policy update via PUT /api/projects/{project_id}/policy-table
    let put_proj = client
        .put(format!("{}/api/projects/mac-wechat-auto/policy-table", srv.base))
        .json(&json!({
            "roleSandboxUnrestricted": { "implicit": true }
        }))
        .send()
        .await
        .expect("PUT /api/projects/mac-wechat-auto/policy-table");
    assert_eq!(put_proj.status(), StatusCode::OK);
    let put_proj_body: Value = put_proj.json().await.unwrap();
    assert_eq!(
        put_proj_body["runtimeOverrides"]["projectOverrides"]["mac-wechat-auto"]["roleSandboxUnrestricted"]["implicit"],
        true
    );

    // Anti-poisoning: runtime overrides must NEVER persist active policy-table.json on disk,
    // and every mutation must be recorded in the Memory-Agent audit trail.
    assert!(
        !srv.dir.join("policy-table.json").exists(),
        "ephemeral runtime policy overrides must never persist active policy-table.json across restarts"
    );
    let audit_body: Value = client
        .get(format!("{}/api/system/policy-audit", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(audit_body["ok"], true);
    assert_eq!(audit_body["ephemeralPolicyModel"], true);
    assert!(
        audit_body["count"].as_u64().unwrap_or(0) >= 2,
        "global + project mutations must be recorded in policy-audit: {audit_body}"
    );

    // DELETE /api/system/policy-table resets ephemeral overrides back to compiled baseline
    let del_res = client
        .delete(format!("{}/api/system/policy-table", srv.base))
        .send()
        .await
        .expect("DELETE /api/system/policy-table");
    assert_eq!(del_res.status(), StatusCode::OK);
    let del_body: Value = del_res.json().await.unwrap();
    assert!(
        del_body["runtimeOverrides"]["roleSandboxUnrestricted"]
            .as_object()
            .is_some_and(|m| m.is_empty()),
        "DELETE must clear ephemeral global overrides"
    );
    assert!(
        del_body["runtimeOverrides"]["projectOverrides"]
            .as_object()
            .is_some_and(|m| m.is_empty()),
        "DELETE must clear ephemeral project overrides"
    );

    // Cross-Object Lifecycle Coupling Table (`GET /api/system/coupling-table`)
    let coup_body: Value = client
        .get(format!("{}/api/system/coupling-table", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(coup_body["ok"], true);
    let relations = coup_body["relations"]
        .as_array()
        .expect("coupling-table relations array");
    for (from_obj, rel_name, to_obj, expected_card, expected_dir) in [
        ("Bug", "spawns", "Ticket", "0..* -> 0..*", "Ticket -> Bug (reconcile)"),
        ("Task", "tracks_archive", "Bug", "0..* -> 0..*", "Task -> Bug (verified delivery evidence)"),
        (
            "Ticket",
            "carried_by",
            "Task",
            "0..1 active / 0..* history",
            "Task -> Ticket (reconcile) & Ticket -> Task (exit conservation)",
        ),
        ("Task", "mints_evidence", "ReviewReceipt", "1 -> 0..*", "Reviewer Task -> Parent Task / Ticket (immutable evidence)"),
        ("Task", "projects_to", "BoardLane", "N -> 1", "Task -> Board (read-only)"),
    ] {
        let matched = relations
            .iter()
            .filter(|r| {
                r["fromObject"] == from_obj
                    && r["relation"] == rel_name
                    && r["toObject"] == to_obj
            })
            .collect::<Vec<_>>();
        assert_eq!(
            matched.len(),
            1,
            "expected unique ({from_obj} -[{rel_name}]-> {to_obj}) relation in coupling-table, got: {relations:?}"
        );
        assert_eq!(
            matched[0]["cardinality"].as_str(),
            Some(expected_card),
            "cardinality mismatch for ({from_obj} -[{rel_name}]-> {to_obj})"
        );
        assert_eq!(
            matched[0]["cascadeDirection"].as_str(),
            Some(expected_dir),
            "cascadeDirection mismatch for ({from_obj} -[{rel_name}]-> {to_obj})"
        );
        assert!(
            matched[0]["invariant"]
                .as_str()
                .is_some_and(|inv| !inv.trim().is_empty()),
            "invariant must be non-empty for ({from_obj} -[{rel_name}]-> {to_obj})"
        );
    }
    assert!(
        !relations.iter().any(|r| {
            r["fromObject"] == "Ticket" && r["toObject"] == "ReviewReceipt"
        }),
        "ReviewReceipt must be minted directly by Reviewer Task without internal Review Ticket intermediary"
    );
    assert!(coup_body["mermaid"]
        .as_str()
        .is_some_and(|m| m.contains("flowchart TD") && m.contains("Board")));

    // =========================================================================
    // Table 8: Sliced, Compact & Versioned Task APIs (Mobile First-Paint + Delta)
    // =========================================================================
    let slice_body: Value = client
        .get(format!("{}/api/tasks?statusGroup=active&limit=10", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let cur_ver = slice_body["tasksVersion"].as_u64().unwrap_or(0);
    assert!(cur_ver > 0, "tasksVersion must be positive: {slice_body}");
    assert!(slice_body["tasks"].is_array());
    assert!(slice_body["total"].is_u64());
    assert!(slice_body["hasMore"].is_boolean());

    // Passing matching sinceVersion must short-circuit with unchanged: true
    let delta_body: Value = client
        .get(format!(
            "{}/api/tasks?statusGroup=active&limit=10&sinceVersion={cur_ver}",
            srv.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(delta_body["unchanged"], true);
    assert_eq!(delta_body["tasksVersion"], cur_ver);

    // Compact single-task endpoint must omit journal/trace arrays
    let compact_body: Value = client
        .get(format!("{}/api/tasks/{tid}?view=compact", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(compact_body["task"]["taskId"], tid);
    assert!(compact_body.get("journal").is_none());
    assert!(compact_body.get("trace").is_none());
    assert_eq!(compact_body["tasksVersion"], cur_ver);

    // Agent state with completedLimit must return completedTotal & hasMoreCompleted
    let agent_state_body: Value = client
        .get(format!(
            "{}/api/agents/{}/state?completedLimit=1",
            srv.base,
            ha_types::DEFAULT_CEO_AGENT_KEY
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(agent_state_body["completedTotal"].is_u64());
    assert!(agent_state_body["hasMoreCompleted"].is_boolean());
    assert_eq!(agent_state_body["tasksVersion"], cur_ver);

    // =========================================================================
    // Table 9: Single-Source UI Schema + Sliced /api/bugs & /api/dashboard
    // =========================================================================
    let ui_schema: Value = client
        .get(format!("{}/api/system/ui-schema", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ui_schema["ok"], true);
    assert!(ui_schema["taskStatuses"]["running"]["activeRun"] == true);
    assert!(ui_schema["designStatuses"]["running"]["running"] == true);
    assert!(ui_schema["bugStatuses"]["open"].is_object());
    assert!(ui_schema["bugStatuses"]["open"].get("dispatchable").is_none());
    assert_eq!(
        ui_schema["providerDefaults"]["firstResponseTimeoutMs"],
        ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS
    );
    assert_eq!(ui_schema["roleVisibility"]["ceo"]["canQueryForeignProjectScope"], true);
    assert_eq!(ui_schema["roleVisibility"]["explicit"]["canQueryForeignProjectScope"], false);

    let ws_body: Value = client
        .get(format!("{}/api/workspaces", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ceo_agent = ws_body["globalProjects"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|p| p["agents"].as_array().into_iter().flatten())
        .find(|a| a["role"] == "ceo")
        .expect("global CEO agent must be projected in /api/workspaces");
    assert_eq!(ceo_agent["designQueryProjectId"], "");
    assert_eq!(ceo_agent["canQueryForeignProjectScope"], true);
    for proj in ws_body["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|w| w["projects"].as_array().into_iter().flatten())
    {
        let pid = proj["id"].as_str().unwrap_or("");
        for agent in proj["agents"].as_array().into_iter().flatten() {
            assert_eq!(agent["designQueryProjectId"], pid);
            assert_eq!(agent["canQueryForeignProjectScope"], false);
        }
    }

    let bugs_slice: Value = client
        .get(format!("{}/api/bugs?limit=1&offset=0", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bugs_slice["ok"], true);
    assert!(bugs_slice["total"].is_u64());
    assert!(bugs_slice["hasMore"].is_boolean());
    assert!(bugs_slice["bugs"].as_array().is_some_and(|a| a.len() <= 1));

    let dash_slice: Value = client
        .get(format!(
            "{}/api/runtime/status?statusGroup=active&limit=10",
            srv.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(dash_slice["tasks"].is_array());
    assert!(dash_slice["tasksTotal"].is_u64());
    assert!(dash_slice["tasksHasMore"].is_boolean());

    let rt_no_tasks: Value = client
        .get(format!("{}/api/runtime/status?includeTasks=false", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(rt_no_tasks.get("tasks").is_none());

    // Escalation decisions are part of the role policy projection.
    let mat2: Value = client
        .get(format!("{}/api/system/approval-matrix", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let policies = mat2["swarmRolePolicies"].as_array().unwrap();
    for (role, human) in [("ceo", true), ("explicit", true), ("implicit", false),
                          ("worker", false), ("reviewer", false)] {
        let mut rows = policies.iter().filter(|p| p["id"] == role);
        let routes = &rows.next().expect("role policy")["approvalRoutes"];
        assert!(rows.next().is_none(), "duplicate policy for {role}");
        assert_eq!(routes["escalateSingleHopToHuman"], human, "{role}");
        assert_eq!(routes["askUser"]["requiresHuman"], human, "{role}");
        assert_eq!(routes["askUser"]["route"], if human { "human" } else { "forbidden" });
    }

    // =========================================================================
    // Table 10: Single-Exit Authoritative State Snapshot (`GET /api/state/snapshot`)
    // =========================================================================
    let snap_body: Value = client
        .get(format!("{}/api/state/snapshot?activeLimit=20", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap_body["ok"], true);
    assert_eq!(snap_body["unchanged"], false);
    let snap_ver = snap_body["tasksVersion"].as_u64().unwrap_or(0);
    assert!(snap_ver > 0);
    assert!(snap_body["projection"]["global"]["liveCount"].is_u64());
    assert!(snap_body["projection"]["projects"].is_object());
    assert!(snap_body["projection"]["agents"].is_object());
    assert!(snap_body["activeTasks"].is_array());

    // Matching sinceVersion must short-circuit with unchanged: true
    let snap_unchanged: Value = client
        .get(format!(
            "{}/api/state/snapshot?sinceVersion={snap_ver}",
            srv.base
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap_unchanged["ok"], true);
    assert_eq!(snap_unchanged["unchanged"], true);
    assert_eq!(snap_unchanged["tasksVersion"], snap_ver);

    // GET /api/liveness must embed the same single-exit projection
    let live_body: Value = client
        .get(format!("{}/api/liveness", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(live_body["projection"]["tasksVersion"], snap_ver);

    // Table 11: Memory Gate + Explicit P0 Priority + Bug-Ticket Conservation in /api/system/coupling-table
    let coup2: Value = client
        .get(format!("{}/api/system/coupling-table", srv.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(coup2["memoryCurationTriggerRules"]
        .as_array()
        .is_some_and(|a| a.len() == 2));
    assert!(coup2["explicitPriorityRules"]
        .as_array()
        .is_some_and(|a| a.len() == 3));
    assert!(coup2["bugTicketConservationRules"]
        .as_array()
        .is_some_and(|a| a.len() == 4));
    assert!(coup2["sessionChatVisibilityRules"]
        .as_array()
        .is_some_and(|a| a.len() == 5));
}
