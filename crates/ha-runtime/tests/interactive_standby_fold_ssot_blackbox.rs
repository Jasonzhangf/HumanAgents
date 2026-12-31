//! Blackbox test verifying that when an interactive user-facing session (`:explicit`)
//! yields into `Waiting` via `turn.end`, it commits through the single context-fold exit:
//! appends `turn.compacted`, resets stale `last_request_input_tokens`, and clears reusable
//! external CLI (`agy-session.json`) state (`BUG-proj-787818a8-0240`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::retry_op::RetryError;
use ha_operators::stats_op::UsageLedgerRecord;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::plugins::{
    ExecutionBackend, ExecutionContextPrepArgs, ExecutionSessionClearScope,
    ExecutionStreamStepArgs, PluginFuture, PreparedExecutionRequest,
};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskKind, TaskStatus, ToolCall};
use serde_json::json;
use std::ops::ControlFlow;

struct MockAgyBackend;

impl ExecutionBackend for MockAgyBackend {
    fn id(&self) -> &'static str {
        "agy"
    }

    fn parse_endpoint_marker(&self, base_url: &str) -> Option<(String, Option<String>)> {
        base_url.strip_prefix("agy://").map(|m| (m.to_string(), None))
    }

    fn clear_session(&self, data_root: &Path, scope: ExecutionSessionClearScope<'_>) {
        let p = match scope {
            ExecutionSessionClearScope::Agent(ak) => data_root
                .join("agents")
                .join(ha_types::sanitize_agent_dir_key(ak))
                .join("agy-session.json"),
            ExecutionSessionClearScope::Task(tid) => {
                data_root.join("tasks").join(tid).join("agy-session.json")
            }
        };
        drop(std::fs::remove_file(p));
    }

    fn prepare_turn<'a>(
        &'a self,
        _rt: &'a KernelRuntime,
        _args: ExecutionContextPrepArgs<'a>,
    ) -> Result<PreparedExecutionRequest, RetryError> {
        Ok(Box::new("mock-agy".to_string()))
    }

    fn stream_step<'a>(
        &'a self,
        _rt: &'a Arc<KernelRuntime>,
        _args: ExecutionStreamStepArgs<'a>,
    ) -> PluginFuture<'a, ControlFlow<(), RetryError>> {
        Box::pin(async { ControlFlow::Break(()) })
    }
}

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "ssot_standby_fold_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            drop(std::fs::remove_dir_all(&self.path));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_turn_end_wait_folds_context_resets_live_tokens_and_clears_agy_session() {
    let tmp = TempRunDir::new("explicit_wait");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt: Arc<KernelRuntime> = KernelRuntime::new(cfg, false);
    rt.register_cli_backend_plugin(Arc::new(MockAgyBackend));
    let ws = rt.create_workspace_with_machine(
        "StandbyFold",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "撤回VPN完成结论".into(),
                directive: "Verify native identity then delegate".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Active child task so `turn.end(handed_off)` parks the interactive root into `Waiting`.
    let _child = rt
        .create_task(
            TaskCreateInput {
                title: "续接 Native 完整重写".into(),
                directive: "Continue native rewrite".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(root.task_id.clone()),
                creator_id: Some(explicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                canonical_dispatch_kind: Some("work".into()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // Seed stale high-watermark telemetry (158.9K tokens) as observed on AGY failover.
    rt.record_model_usage(&UsageLedgerRecord {
        ts: chrono::Utc::now().to_rfc3339(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
        provider_id: "agy-native".into(),
        key_id: "oauth:test".into(),
        model: "gemini-4-hydrogen-medium".into(),
        project_id: proj_id.clone(),
        agent_key: explicit_key.clone(),
        agent_category: "explicit".into(),
        work_role: "interaction".into(),
        task_id: Some(root.task_id.clone()),
        ok: true,
        error_code: None,
        input_tokens: 158_900,
        output_tokens: 681,
        cached_input_tokens: 155_504,
        total_tokens: 159_581,
        latency_ms: 1200,
        cache_slot: None,
        sticky_turn_state_hit: None,
    });

    // Seed persisted reusable AGY session for the interactive holder.
    let agy_session_file = tmp
        .path
        .join("agents")
        .join(ha_types::sanitize_agent_dir_key(&explicit_key))
        .join("agy-session.json");
    std::fs::create_dir_all(agy_session_file.parent().unwrap()).unwrap();
    std::fs::write(
        &agy_session_file,
        json!({
            "providerId": "agy-native",
            "readonly": false,
            "conversationId": "conv-stale-158k",
            "model": "gemini-4-hydrogen-medium",
            "promptMode": "native",
            "cwd": tmp.ws_dir.to_str().unwrap(),
            "cumulativeTokens": 158900,
            "turnCount": 8,
            "updatedAt": chrono::Utc::now().to_rfc3339(),
            "lastTaskId": root.task_id
        })
        .to_string(),
    )
    .unwrap();
    assert!(agy_session_file.exists());

    // Invoke `turn.end` handing off to the active child -> parks root in `Waiting`.
    let end_res = rt
        .handle_kernel_tool(
            &root.task_id,
            &rt.get_task(&root.task_id).unwrap().snapshot,
            &explicit_key,
            &ToolCall {
                call_id: "c-explicit-wait".into(),
                name: "turn.end".into(),
                arguments: [
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("handed_off")),
                    (
                        "summary".into(),
                        json!("已派发后台负责人续接 Native 重写，等待回执后汇报。"),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(end_res.ok, "turn.end failed: {}", end_res.output);

    let after = rt.get_task(&root.task_id).unwrap();
    assert_eq!(after.snapshot.status, TaskStatus::Waiting);

    // 1. Journal must contain `turn.compacted` AFTER the TurnTerminal checkpoint.
    let entries = rt.store.replay(&rt.store.journal_path(&root.task_id));
    let ckpt_pos = entries
        .iter()
        .rposition(|e| e.kind == "checkpoint")
        .expect("checkpoint appended");
    let ckpt_id = entries[ckpt_pos]
        .data
        .get("checkpointId")
        .and_then(|v| v.as_str())
        .expect("checkpointId");
    let fold_entry = entries[ckpt_pos + 1..]
        .iter()
        .find(|e| e.kind == "turn.compacted")
        .expect("expected turn.compacted fold event after interactive standby checkpoint");
    assert_eq!(
        fold_entry.data.get("historyThroughId").and_then(|v| v.as_str()),
        Some(ckpt_id),
        "turn.compacted must anchor historyThroughId to the TurnTerminal checkpoint"
    );

    // 2. Projected live single-request token watermark must no longer stay at 158_900.
    let proj_json = serde_json::to_value(&after).unwrap();
    let live_tokens = proj_json["liveStats"]["lastRequestInputTokens"]
        .as_u64()
        .unwrap_or(0);
    assert!(
        live_tokens < 158_900,
        "expected lastRequestInputTokens to drop below stale 158900 after fold, got {live_tokens}"
    );
    let projected_after = rt.get_task(&root.task_id).expect("projected task after fold");
    let debug_projection = rt.debug_context_projection(&explicit_key, Some(&projected_after));
    let system_prompt_tokens =
        ha_operators::context_op::budget::estimate(&debug_projection.system_prompt) as u64;
    let tool_schema_tokens =
        ha_operators::context_op::budget::tool_tokens(&debug_projection.tools) as u64;
    assert!(system_prompt_tokens > 100, "test requires a real static system prompt");
    assert!(
        live_tokens >= system_prompt_tokens + tool_schema_tokens,
        "post-fold context {live_tokens} must include system prompt {system_prompt_tokens} + tools {tool_schema_tokens}"
    );

    // 3. Stale reusable AGY session binding must be cleared.
    assert!(
        !agy_session_file.exists(),
        "expected stale agy-session.json to be cleared after interactive standby fold"
    );
}
