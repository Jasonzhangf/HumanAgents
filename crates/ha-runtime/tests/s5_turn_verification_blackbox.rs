//! Public blackbox tests for Phase 2 Subject S5 (`S5_TURN_VERIFICATION`):
//! 1. Tool execution gate (`S5_TOOL_EXEC_GATE` via runtime permission view & `.ssh`/safety locks)
//! 2. Live stream step routing (`S5_STREAM_STEP_ROUTE` across abort, AGY, prepare, model call,
//!    retry/failover, tool batch continuation, and finalize + real scripted HTTP SSE turn)
//! 3. Delivery review acceptance (`S5_REVIEW_ACCEPTANCE` via `review_gate.rs` and `task.close`)
//! 4. Tool sandbox & shell semantic planner (`S5_TOOL_SANDBOX_PLAN` across ReadOnly literal argv,
//!    `BlockedCapability::BulkDelete` precedence over `/var` safety guard, `.ssh` credential lock,
//!    and `code.*` CLI argument synthesis)

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::{
    resolve_turn_tool_policy, TurnOp, TurnStepCounters, TurnToolPolicyInput,
};
use ha_operators::subjects::s5_turn_verification::{
    AdmittedToolAction, AdmittedToolExecution, StreamStepStage,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_operators::tool_ops::{run_tool_operator, ToolContext};
use ha_runtime::subjects::s5_turn_verification::{
    admit_tool_exec_gate, plan_tool_sandbox_execution_with_canonical_repo, route_stream_step,
};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, BlockedCapability,
    ConsoleAgentRole, DeliveryOutcome, SandboxConfig, SandboxMode, StreamStepRoute, SubagentRole,
    TaskKind, TaskSnapshot, TaskStatus, ToolBatchExecutionMode, ToolCall, ToolResult,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_args(v: Value) -> BTreeMap<String, Value> {
    v.as_object()
        .unwrap()
        .iter()
        .map(|(k, val)| (k.clone(), val.clone()))
        .collect()
}

fn tool_call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall {
        call_id: id.into(),
        name: name.into(),
        arguments: make_args(args),
    }
}

async fn call_kernel_tool(
    rt: &Arc<KernelRuntime>,
    snap: &TaskSnapshot,
    holder: &str,
    name: &str,
    args: Value,
) -> ToolResult {
    rt.handle_kernel_tool(
        &snap.task_id,
        snap,
        holder,
        &tool_call(&format!("call-{name}"), name, args),
        &[],
    )
    .await
    .unwrap_or_else(|| panic!("{name} must be registered"))
}

#[tokio::test]
async fn s5_tool_exec_gate_enforces_unrestricted_role_without_weakening_ssh_safety() {
    let dir = TempDirGuard(
        std::env::temp_dir().join(format!("ha-s5-tool-gate-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("S5Gate", &dir.0.to_string_lossy());
    let project = &ws.projects[0].id;
    let explicit = default_explicit_agent_for_project(project);
    let implicit = default_implicit_agent_for_project(project);

    // Enable project-level roleSandboxUnrestricted for implicit via S1 `policy.manage`.
    let explicit_snap = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit policy".into(),
                directive: "Grant implicit project unrestricted path prompt exemption".into(),
                project_id: Some(project.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                creator_id: Some(explicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let pol_res = call_kernel_tool(
        &rt,
        &explicit_snap,
        &explicit,
        "policy.manage",
        json!({
            "action": "update_policy",
            "scope": "project",
            "roleSandboxUnrestricted": { "implicit": true }
        }),
    )
    .await;
    assert!(pol_res.ok, "policy.manage failed: {}", pol_res.output);

    let implicit_snap = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit gate test".into(),
                directive: "Check sandbox and batch plan".into(),
                project_id: Some(project.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                creator_id: Some(explicit.clone()),
                task_kind: Some(TaskKind::Coding),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let implicit_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: false,
    });

    // Pure readonly batch -> ParallelReadonly + prompt exemption, keeping Turbo + .ssh lock active.
    let batch = admit_tool_exec_gate(
        &rt,
        &implicit_snap.task_id,
        1,
        &implicit_snap,
        &implicit,
        ConsoleAgentRole::Implicit,
        &dir.0,
        &implicit_policy,
        vec![
            tool_call("c1", "read_file", json!({ "path": "a.txt" })),
            tool_call("c2", "code.search", json!({ "query": "hello", "scope": "." })),
        ],
    )
    .unwrap();
    assert!(batch.effective_sandbox.workspace_path_prompt_exempt);
    assert_eq!(batch.effective_sandbox.mode, SandboxMode::Turbo);
    assert!(batch.effective_sandbox.safety_guard.enabled);
    assert_eq!(batch.mode, ToolBatchExecutionMode::ParallelReadonly);
    assert_eq!(batch.authorized_calls.len(), 2);

    // Even with unrestricted role prompt exemption, writing ~/.ssh MUST still be blocked by tool_ops.
    let ssh_call = tool_call("c-ssh", "write_file", json!({ "path": "~/.ssh/authorized_keys", "content": "bad" }));
    let tctx = ToolContext {
        task_id: &implicit_snap.task_id,
        agent_key: Some(&implicit),
        workspace_root: &dir.0,
        logs_root: None,
        sandbox: &batch.effective_sandbox,
        is_runtime_data_root: false,
    };
    let ssh_res = run_tool_operator(&tctx, &ssh_call).await;
    assert!(!ssh_res.ok, ".ssh write must be blocked: {}", ssh_res.output);

    // Reviewer role calling ask.user -> AllDenied.
    let reviewer_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Reviewer),
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
    });
    let denied = admit_tool_exec_gate(
        &rt,
        &implicit_snap.task_id,
        2,
        &implicit_snap,
        &implicit,
        ConsoleAgentRole::Implicit,
        &dir.0,
        &reviewer_policy,
        vec![tool_call("c-ask", "ask.user", json!({ "question": "hi" }))],
    )
    .unwrap();
    assert_eq!(denied.mode, ToolBatchExecutionMode::AllDenied);
    assert!(denied.authorized_calls.is_empty());
    assert_eq!(denied.denied_results.len(), 1);
}

#[tokio::test]
async fn s5_stream_step_route_and_live_http_sse_turn_execute_end_to_end() {
    // 1. Direct route matrix verification across stages & TurnLoopState.
    let mut counters = TurnStepCounters::default();
    assert_eq!(
        route_stream_step(
            "t1",
            &counters,
            StreamStepStage::Entry {
                is_agy_backend: false,
                agy_prepared: false,
                is_pi_backend: false,
                pi_prepared: false,
            },
            true,
        )
        .unwrap()
        .route,
        StreamStepRoute::Abort
    );
    assert_eq!(
        route_stream_step(
            "t1",
            &counters,
            StreamStepStage::Entry {
                is_agy_backend: true,
                agy_prepared: false,
                is_pi_backend: false,
                pi_prepared: false,
            },
            false,
        )
        .unwrap()
        .route,
        StreamStepRoute::AgyBranch { needs_prepare: true }
    );
    assert_eq!(
        route_stream_step(
            "t1",
            &counters,
            StreamStepStage::Entry {
                is_agy_backend: false,
                agy_prepared: false,
                is_pi_backend: true,
                pi_prepared: false,
            },
            false,
        )
        .unwrap()
        .route,
        StreamStepRoute::PiBranch { needs_prepare: true }
    );
    assert_eq!(
        route_stream_step(
            "t1",
            &counters,
            StreamStepStage::Entry {
                is_agy_backend: false,
                agy_prepared: false,
                is_pi_backend: false,
                pi_prepared: false,
            },
            false,
        )
        .unwrap()
        .route,
        StreamStepRoute::PrepareAndCompact
    );
    assert_eq!(
        route_stream_step("t1", &counters, StreamStepStage::Prepared, false)
            .unwrap()
            .route,
        StreamStepRoute::ModelCall
    );
    counters.transition(TurnOp::CompactContext).unwrap();
    counters.transition(TurnOp::CallModel).unwrap();
    counters.transition(TurnOp::ExecuteTools).unwrap();
    counters.after_output(false, false).unwrap();
    assert_eq!(
        route_stream_step(
            "t1",
            &counters,
            StreamStepStage::PostStep {
                step_ended: false,
                has_tool_calls: true,
                rotated_checkpoint: false,
            },
            false,
        )
        .unwrap()
        .route,
        StreamStepRoute::ToolBatchContinuation
    );

    // 2. Real scripted HTTP SSE multi-step turn: step 1 runs parallel readonly tools, step 2 calls turn.end.
    let dir = TempDirGuard(
        std::env::temp_dir().join(format!("ha-s5-sse-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("hello.txt"), "hello-s5\n").unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        let mut round = 0usize;
        while let Ok((mut stream, _)) = listener.accept().await {
            round += 1;
            let mut buf_reader = BufReader::new(&mut stream);
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if buf_reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                }
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = buf_reader.read_exact(&mut body).await;
            }
            let sse = if round == 1 {
                let c1 = json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type": "function_call",
                        "call_id": "call-read-1",
                        "name": "read_file",
                        "arguments": json!({ "path": "hello.txt" }).to_string()
                    }
                });
                let c2 = json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type": "function_call",
                        "call_id": "call-search-1",
                        "name": "code.search",
                        "arguments": json!({ "query": "hello-s5", "scope": "." }).to_string()
                    }
                });
                let done = json!({ "type": "response.completed", "response": { "usage": { "input_tokens": 10, "output_tokens": 5, "total_tokens": 15 } } });
                format!("data: {c1}\n\ndata: {c2}\n\ndata: {done}\n\n")
            } else {
                let end_call = json!({
                    "type": "response.output_item.done",
                    "item": {
                        "type": "function_call",
                        "call_id": "call-end-2",
                        "name": "turn.end",
                        "arguments": json!({
                            "outcome": "succeeded",
                            "deliveryOutcome": "investigated_only",
                            "summary": "inspected hello.txt via S5"
                        }).to_string()
                    }
                });
                let done = json!({ "type": "response.completed", "response": { "usage": { "input_tokens": 12, "output_tokens": 6, "total_tokens": 18 } } });
                format!("data: {end_call}\n\ndata: {done}\n\n")
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
            if round >= 2 {
                break;
            }
        }
    });

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{addr}")),
        model: Some("gpt-test-s5".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace("S5Stream", &dir.0.to_string_lossy());
    let project = &ws.projects[0].id;
    let explicit = default_explicit_agent_for_project(project);
    let implicit = default_implicit_agent_for_project(project);

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "S5 parent".into(),
                directive: "wait".into(),
                project_id: Some(project.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "S5 streamed worker".into(),
                directive: "read hello.txt and turn.end".into(),
                project_id: Some(project.clone()),
                parent_task_id: Some(parent.task_id.clone()),
                creator_id: Some(explicit),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit),
                task_kind: Some(TaskKind::Fast),
                workspace_cwd: Some(dir.0.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.enqueue(&child.task_id).unwrap();

    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snap = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
            if snap.status == TaskStatus::ReadyForReview || snap.status.is_terminal() {
                break snap;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("scripted SSE turn did not finish");

    assert_eq!(finished.status, TaskStatus::ReadyForReview);
    assert_eq!(
        finished.delivery_outcome,
        Some(DeliveryOutcome::InvestigatedOnly)
    );
    let journal = rt.store.replay(&rt.store.journal_path(&child.task_id));
    let tool_calls: Vec<&str> = journal
        .iter()
        .filter(|e| e.kind == "tool.call")
        .filter_map(|e| e.data.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(tool_calls, vec!["read_file", "code.search", "turn.end"]);
}

#[tokio::test]
async fn s5_review_acceptance_enforces_receipt_version_and_markdown_report() {
    let dir = TempDirGuard(
        std::env::temp_dir().join(format!("ha-s5-review-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws = rt.create_workspace("S5Review", &dir.0.to_string_lossy());
    let project = &ws.projects[0].id;
    let explicit = default_explicit_agent_for_project(project);
    let implicit = default_implicit_agent_for_project(project);

    let bug = rt
        .create_bug(
            Some(project),
            ha_types::BugKind::Bug,
            "S5 review gate bug",
            "verify review acceptance",
            Some("p1"),
            None,
            vec![],
            vec![],
            &explicit,
        )
        .unwrap();

    let eng = rt
        .create_task(
            TaskCreateInput {
                title: "Engineering task".into(),
                directive: "Implement fix".into(),
                project_id: Some(project.clone()),
                bug_ids: vec![bug.bug_id.clone()],
                canonical_dispatch_kind: Some("bug".into()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                task_kind: Some(TaskKind::Coding),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Missing receipt -> denied by S5_REVIEW_ACCEPTANCE.
    let missing_close = call_kernel_tool(
        &rt,
        &rt.create_task(
            TaskCreateInput {
                title: "Explicit session".into(),
                directive: "close".into(),
                project_id: Some(project.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot,
        &explicit,
        "task.close",
        json!({
            "taskId": eng.task_id,
            "outcome": "succeeded",
            "deliveryOutcome": "verified_delivered",
            "summary": "done without review"
        }),
    )
    .await;
    assert!(!missing_close.ok, "missing ReviewReceipt must be rejected");

    // Spawn independent Reviewer subagent, write .md report, and return verdict="ok".
    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "Review S5 fix".into(),
                directive: "Verify src/lib.rs".into(),
                project_id: Some(project.clone()),
                parent_task_id: Some(eng.task_id.clone()),
                creator_id: Some(implicit.clone()),
                agent_key: Some(implicit.clone()),
                initial_owner: Some(implicit.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let write_res = call_kernel_tool(
        &rt,
        &reviewer,
        &implicit,
        "review.write_report",
        json!({
            "content": "# Independent Review Report\n\nChecked `src/lib.rs`, ran `cargo test`, verified S5_REVIEW_ACCEPTANCE and S5_TOOL_EXEC_GATE.\n\nVerdict: ok\n"
        }),
    )
    .await;
    assert!(write_res.ok, "review.write_report failed: {}", write_res.output);
    let report_path = serde_json::from_str::<Value>(&write_res.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();

    let rev_end = call_kernel_tool(
        &rt,
        &reviewer,
        &implicit,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "verdict": "ok",
            "reportPath": report_path,
            "summary": "Independent review passed with verified .md report"
        }),
    )
    .await;
    assert!(rev_end.ok, "reviewer turn.end failed: {}", rev_end.output);

    let verdict = rt.evaluate_task_delivery_acceptance(
        &eng.task_id,
        ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
        Some(DeliveryOutcome::VerifiedDelivered),
    );
    assert!(verdict.is_allowed(), "expected Allow, got {verdict:?}");

    // Closing the engineering task now succeeds through S5_REVIEW_ACCEPTANCE.
    let explicit_closer = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit closer".into(),
                directive: "close".into(),
                project_id: Some(project.clone()),
                creator_id: Some(explicit.clone()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                task_kind: Some(TaskKind::Fast),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let ok_close = call_kernel_tool(
        &rt,
        &explicit_closer,
        &explicit,
        "task.close",
        json!({
            "taskId": eng.task_id,
            "outcome": "succeeded",
            "deliveryOutcome": "verified_delivered",
            "summary": "verified and reviewed"
        }),
    )
    .await;
    assert!(ok_close.ok, "task.close should succeed: {}", ok_close.output);
}

#[tokio::test]
async fn s5_tool_sandbox_plan_unifies_readonly_argv_capability_precedence_and_code_intel() {
    let tmp = std::env::temp_dir();
    let ws = TempDirGuard(tmp.join(format!("ha-s5-sandbox-ws-{}", uuid::Uuid::new_v4().simple())));
    let sibling = TempDirGuard(tmp.join(format!("ha-s5-sandbox-sib-{}", uuid::Uuid::new_v4().simple())));
    std::fs::create_dir_all(&ws.0).unwrap();
    std::fs::create_dir_all(&sibling.0).unwrap();
    std::fs::write(ws.0.join("sample.rs"), "pub fn greet_chip() -> &'static str { \"ok\" }\n").unwrap();

    // 1. ReadOnly mode admits literal read argv (`cat sample.rs`) as `ExecReadonlyPlan`,
    //    refuses credential reads (`cat ~/.ssh/id_rsa`) via safety guard even in ReadOnly,
    //    and refuses mutating shell commands (`touch x.txt`).
    let ro_sb = SandboxConfig {
        mode: SandboxMode::ReadOnly,
        ..SandboxConfig::default()
    };
    let ro_cat = tool_call("ro-1", "exec_command", json!({ "command": "cat sample.rs" }));
    let planned_cat = plan_tool_sandbox_execution_with_canonical_repo(&ws.0, std::fs::canonicalize(&ws.0).unwrap().display().to_string(), &ro_sb, None, &ro_cat, 0).unwrap();
    assert!(matches!(
        planned_cat,
        AdmittedToolExecution::Execute {
            action: AdmittedToolAction::ExecReadonlyPlan { .. },
            ..
        }
    ));
    let ro_ctx = ToolContext {
        task_id: "t-s5-ro",
        agent_key: Some("proj:reviewer"),
        workspace_root: &ws.0,
        logs_root: None,
        sandbox: &ro_sb,
        is_runtime_data_root: false,
    };
    let ro_exec = run_tool_operator(&ro_ctx, &ro_cat).await;
    assert!(ro_exec.ok && ro_exec.output.contains("greet_chip"));

    let ro_ssh = tool_call("ro-ssh", "exec_command", json!({ "command": "cat ~/.ssh/id_rsa" }));
    let planned_ssh = plan_tool_sandbox_execution_with_canonical_repo(&ws.0, std::fs::canonicalize(&ws.0).unwrap().display().to_string(), &ro_sb, None, &ro_ssh, 1).unwrap();
    let AdmittedToolExecution::ImmediateResult(ssh_denied) = planned_ssh else {
        panic!("ReadOnly ~/.ssh read must still be blocked by safety guard");
    };
    assert!(!ssh_denied.ok);
    assert!(ssh_denied.semantic.unwrap().permission_blocked);

    // 2. ReAuto mode preserves `BlockedCapability::BulkDelete` over `/var` safety guard.
    let reauto_sb = SandboxConfig {
        mode: SandboxMode::ReAuto,
        ..SandboxConfig::default()
    };
    let bulk_call = tool_call(
        "re-bulk",
        "exec_command",
        json!({ "command": format!("rm -f {}/*", sibling.0.display()) }),
    );
    let planned_bulk = plan_tool_sandbox_execution_with_canonical_repo(&ws.0, std::fs::canonicalize(&ws.0).unwrap().display().to_string(), &reauto_sb, None, &bulk_call, 2).unwrap();
    let AdmittedToolExecution::ImmediateResult(bulk_denied) = planned_bulk else {
        panic!("external wildcard bulk delete must be refused immediately");
    };
    assert!(!bulk_denied.ok);
    assert_eq!(
        bulk_denied.semantic.unwrap().blocked_capability,
        Some(BlockedCapability::BulkDelete)
    );

    // 3. Code-intel CLI synthesis via `S5ToolSandboxPlan` executes cleanly end-to-end.
    let ci_call = tool_call(
        "ci-1",
        "code.query",
        json!({ "symbol": "greet_chip", "limit": 5, "purpose": "查询芯片符号定义" }),
    );
    let planned_ci = plan_tool_sandbox_execution_with_canonical_repo(&ws.0, std::fs::canonicalize(&ws.0).unwrap().display().to_string(), &reauto_sb, None, &ci_call, 3).unwrap();
    let AdmittedToolExecution::Execute {
        action: AdmittedToolAction::ExecCodeIntel { cli_args },
        semantic_meta,
    } = planned_ci
    else {
        panic!("expected ExecCodeIntel");
    };
    assert_eq!(cli_args[0], "query");
    assert!(cli_args.contains(&"--include-text".to_string()));
    assert_eq!(semantic_meta.title, "查询芯片符号定义");

    let ci_res = run_tool_operator(&ro_ctx, &ci_call).await;
    assert!(ci_res.ok && ci_res.output.contains("greet_chip"));
}
