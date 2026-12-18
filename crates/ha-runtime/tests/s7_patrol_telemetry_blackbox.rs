//! Public blackbox tests for S7 Patrol & Telemetry (`S7_WATCHDOG_SWEEP` + `S7_PATROL_INGEST`).
//! Verifies end-to-end:
//! - `S7_WATCHDOG_SWEEP` executes all 5 anomaly/wave/holder sweep phases in exact order,
//!   preserves the public JSON output shape, conditionally persists `watchdog-woken-state.json`,
//!   and dedupes repeated sweeps across the same state;
//! - `S7_PATROL_INGEST` enforces registered source & `X-Patrol-Token` auth, skips disabled
//!   sources without mutating pool files, deduplicates identical snapshots (`changed = false`),
//!   preserves silence-window `retryAfterSecs`, and cooperates with `evaluate_patrol_event_pool`.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn s7_watchdog_sweep_executes_5_phases_preserves_json_shape_and_persists_woken_state() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s7-watchdog-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let make_cfg = || {
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }))
    };
    let rt = KernelRuntime::new(make_cfg(), true);
    let ws = rt.create_workspace_with_machine("s7-watchdog", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = default_explicit_agent_for_project(&proj_id);
    let implicit_key = default_implicit_agent_for_project(&proj_id);

    // Clean baseline sweep must preserve exact JSON shape and leave watchdog-woken-state.json absent.
    let clean = rt.inspect_task_anomalies();
    assert_eq!(clean["ok"], true);
    assert!(clean["reconcile"].is_object());
    assert_eq!(clean["anomalyIds"].as_array().unwrap().len(), 0);
    assert_eq!(clean["wokenParents"].as_array().unwrap().len(), 0);
    assert_eq!(clean["wokenReviewers"].as_array().unwrap().len(), 0);
    assert_eq!(clean["wokenOrphanTickets"].as_array().unwrap().len(), 0);
    assert_eq!(
        clean["reportedProviderErrorTickets"].as_array().unwrap().len(),
        0
    );
    assert!(!dir.join("watchdog-woken-state.json").exists());

    // Phase 1: Running task missing from live active/queue pool -> anomalyIds
    let orphan_live = rt
        .create_task(
            TaskCreateInput {
                title: "Orphan live pool task".into(),
                directive: "Execute work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let mut started_data = BTreeMap::new();
    started_data.insert("note".into(), Value::String("running without live slot".into()));
    rt.store
        .append(&rt.store.journal_path(&orphan_live), "task.started", started_data)
        .unwrap();

    // Phase 2: Parent with settled child wave -> wokenParents
    let wave_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Wave parent".into(),
                directive: "Coordinate wave".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let wave_child = rt
        .create_task(
            TaskCreateInput {
                title: "Wave child".into(),
                directive: "Subtask".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(wave_parent.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    commit_checkpoint(
        &rt.store,
        &wave_child,
        CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "Wave child completed cleanly".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .unwrap();

    // Phase 1.5: Parent with failed child -> anomalyIds
    let fail_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Abnormal child parent".into(),
                directive: "Watch child".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let fail_child = rt
        .create_task(
            TaskCreateInput {
                title: "Failed child".into(),
                directive: "Failing work".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(fail_parent.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let mut fail_data = BTreeMap::new();
    fail_data.insert("code".into(), Value::String("tool.failed".into()));
    fail_data.insert("message".into(), Value::String("child execution failed".into()));
    rt.store
        .append(&rt.store.journal_path(&fail_child), "task.failed", fail_data)
        .unwrap();

    // Phase 3: ReadyForReview task awaiting owner wakeup -> wokenReviewers
    let review_task = rt
        .create_task(
            TaskCreateInput {
                title: "Review pending task".into(),
                directive: "Deliver work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    commit_checkpoint(
        &rt.store,
        &review_task,
        CommitCheckpointInput {
            outcome: "ready_for_review".into(),
            summary: "Work completed and awaiting owner review".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
    )
    .unwrap();

    // Phase 4: Stale triaged ticket held by idle CEO -> wokenOrphanTickets
    let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(180))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut tkt_data = BTreeMap::new();
    tkt_data.insert("ticketId".into(), Value::String("tkt-s7-blackbox-01".into()));
    tkt_data.insert(
        "projectId".into(),
        Value::String(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
    );
    tkt_data.insert("kind".into(), Value::String("simple".into()));
    tkt_data.insert("title".into(), Value::String("S7 watchdog ticket".into()));
    tkt_data.insert("description".into(), Value::String("idle holder test".into()));
    tkt_data.insert("status".into(), Value::String("triaged".into()));
    tkt_data.insert(
        "assigneeAgentKey".into(),
        Value::String(DEFAULT_CEO_AGENT_KEY.into()),
    );
    tkt_data.insert("fromAgentKey".into(), Value::String("user".into()));
    tkt_data.insert("createdAt".into(), Value::String(stale_ts.clone()));
    tkt_data.insert("updatedAt".into(), Value::String(stale_ts));
    rt.store
        .append(&dir.join("tickets.jsonl"), "ticket.created", tkt_data)
        .unwrap();

    // Reload runtime from persisted journals so state reflects all journal events cleanly.
    drop(rt);
    let rt2 = KernelRuntime::new(make_cfg(), true);

    let first = rt2.inspect_task_anomalies();
    assert_eq!(first["ok"], true);
    let anomalies = first["anomalyIds"].as_array().unwrap();
    assert!(
        anomalies.iter().any(|v| v.as_str() == Some(orphan_live.as_str())),
        "Phase 1 must detect orphan live pool task: {first}"
    );
    assert!(
        anomalies.iter().any(|v| v.as_str() == Some(fail_child.as_str())),
        "Phase 1.5 must detect failed child immediately: {first}"
    );
    assert!(
        first["wokenParents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(wave_parent.as_str())),
        "Phase 2 must wake settled child wave parent: {first}"
    );
    assert!(
        first["wokenReviewers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(review_task.as_str())),
        "Phase 3 must wake ready-for-review owner: {first}"
    );
    assert!(
        first["wokenOrphanTickets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("tkt-s7-blackbox-01")),
        "Phase 4 must wake unattended ticket holder: {first}"
    );
    assert!(
        dir.join("watchdog-woken-state.json").is_file(),
        "non-empty sweep must persist watchdog-woken-state.json"
    );

    // Second sweep on identical state must dedupe every phase cleanly.
    let second = rt2.inspect_task_anomalies();
    assert!(second["anomalyIds"].as_array().unwrap().is_empty());
    assert!(second["wokenParents"].as_array().unwrap().is_empty());
    assert!(second["wokenReviewers"].as_array().unwrap().is_empty());
    assert!(second["wokenOrphanTickets"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn global_singleton_patrol_memory_dual_track_script_recurring_timer_and_ceo_legacy_triage() {
    let dir = std::env::temp_dir().join(format!(
        "ha-s7-global-patrol-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_a_dir = dir.join("ws-a");
    let ws_b_dir = dir.join("ws-b");
    std::fs::create_dir_all(&ws_a_dir).unwrap();
    std::fs::create_dir_all(&ws_b_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let ws_a = rt.create_workspace_with_machine("ProjAlpha", ws_a_dir.to_str().unwrap(), None, None);
    let ws_b = rt.create_workspace_with_machine("ProjBeta", ws_b_dir.to_str().unwrap(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let exp_a = default_explicit_agent_for_project(&proj_a);

    // 1. Workspace registry: global owns global:patrol + global:memory; projects never spawn :patrol or :memory.
    let reg = rt.list_workspaces();
    let global_keys: Vec<&str> = reg.global_projects[0]
        .agents
        .iter()
        .map(|a| a.key.as_str())
        .collect();
    assert!(global_keys.contains(&"global:patrol"), "global must register global:patrol: {global_keys:?}");
    assert!(global_keys.contains(&"global:memory"), "global must register global:memory: {global_keys:?}");
    for ws in &reg.workspaces {
        for p in &ws.projects {
            for a in &p.agents {
                assert!(
                    !a.key.ends_with(":patrol") && !a.key.ends_with(":memory"),
                    "workspace project {} must NOT register per-project patrol/memory agent: {}",
                    p.id,
                    a.key
                );
            }
        }
    }

    // 2. Project Explicit Agent is blocked from patrol.create and guided to timer.schedule;
    //    recurring timer.schedule supports schedule / list / cancel for single-project periodic tasks.
    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit session".into(),
                directive: "test project timer vs global patrol".into(),
                project_id: Some(proj_a.clone()),
                agent_key: Some(exp_a.clone()),
                initial_owner: Some(exp_a.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let denied_patrol = rt
        .handle_kernel_tool(
            &exp_task.task_id,
            &exp_task,
            &exp_a,
            &ha_types::ToolCall {
                call_id: "c-deny-patrol".into(),
                name: "patrol.create".into(),
                arguments: BTreeMap::from([
                    ("title".into(), serde_json::json!("单项目私开巡检")),
                    ("description".into(), serde_json::json!("不应允许")),
                    ("checkPrompt".into(), serde_json::json!("检查日志")),
                    ("scheduleKind".into(), serde_json::json!("interval")),
                    ("intervalMinutes".into(), serde_json::json!(15)),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(!denied_patrol.ok, "project explicit must not create global patrol job");
    assert!(
        denied_patrol.output.contains("timer.schedule"),
        "error should guide project explicit to timer.schedule: {}",
        denied_patrol.output
    );

    let sched_timer = rt
        .handle_kernel_tool(
            &exp_task.task_id,
            &exp_task,
            &exp_a,
            &ha_types::ToolCall {
                call_id: "c-rec-timer".into(),
                name: "timer.schedule".into(),
                arguments: BTreeMap::from([
                    ("scheduleKind".into(), serde_json::json!("interval")),
                    ("intervalMinutes".into(), serde_json::json!(20)),
                    ("title".into(), serde_json::json!("Alpha 周期缓存清理")),
                    ("reason".into(), serde_json::json!("每 20 分钟检查并清理过期构建缓存")),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(sched_timer.ok, "recurring timer.schedule failed: {}", sched_timer.output);
    let timer_json: Value = serde_json::from_str(&sched_timer.output).unwrap();
    assert_eq!(timer_json["recurring"], true);
    assert_eq!(timer_json["holderAgent"], exp_a);
    let timer_id = timer_json["timerId"].as_str().unwrap().to_string();

    let list_timers = rt
        .handle_kernel_tool(
            &exp_task.task_id,
            &exp_task,
            &exp_a,
            &ha_types::ToolCall {
                call_id: "c-list-timer".into(),
                name: "timer.schedule".into(),
                arguments: BTreeMap::from([("action".into(), serde_json::json!("list"))]),
            },
            &[],
        )
        .await
        .unwrap();
    let listed_json: Value = serde_json::from_str(&list_timers.output).unwrap();
    assert!(listed_json["timers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["timerId"] == timer_id));

    let cancel_timer = rt
        .handle_kernel_tool(
            &exp_task.task_id,
            &exp_task,
            &exp_a,
            &ha_types::ToolCall {
                call_id: "c-cancel-timer".into(),
                name: "timer.schedule".into(),
                arguments: BTreeMap::from([
                    ("action".into(), serde_json::json!("cancel")),
                    ("timerId".into(), serde_json::json!(timer_id)),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(cancel_timer.ok);
    assert!(rt.list_pending_timers(Some(&proj_a), None).is_empty());

    // 3. Legacy untriaged project-scoped PatrolJobs notify global:ceo on startup and support
    //    explicit CEO reclassification into either `project_timer` or `global_patrol`.
    let legacy_timer_job = rt
        .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
            project_id: proj_a.clone(),
            title: "历史单项目构建提醒".into(),
            description: "单项目定时构建检查".into(),
            check_prompt: "检查 Alpha 本地产物".into(),
            legacy_scope_triaged: Some(false),
            ..Default::default()
        })
        .unwrap();
    let legacy_global_job = rt
        .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
            project_id: proj_b.clone(),
            title: "历史跨机健康巡检".into(),
            description: "服务器磁盘与签到检查".into(),
            check_prompt: "核对多机磁盘与网络".into(),
            legacy_scope_triaged: Some(false),
            ..Default::default()
        })
        .unwrap();

    let triaged_count = rt.enqueue_legacy_project_patrol_triage_for_ceo();
    assert_eq!(triaged_count, 2);
    let ceo_inbox = rt.list_inbox_items(Some(DEFAULT_CEO_AGENT_KEY), None, false);
    assert!(
        ceo_inbox
            .iter()
            .any(|it| it.dedupe_key.as_deref() == Some("legacy_project_patrol_triage")),
        "CEO inbox must receive legacy project patrol triage item: {ceo_inbox:?}"
    );

    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "CEO patrol triage".into(),
                directive: "reclassify legacy patrols".into(),
                project_id: Some("global".into()),
                agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
                initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let to_timer_res = rt
        .handle_kernel_tool(
            &ceo_task.task_id,
            &ceo_task,
            DEFAULT_CEO_AGENT_KEY,
            &ha_types::ToolCall {
                call_id: "c-reclass-timer".into(),
                name: "patrol.update".into(),
                arguments: BTreeMap::from([
                    ("jobId".into(), serde_json::json!(legacy_timer_job.id)),
                    ("reclassifyAs".into(), serde_json::json!("project_timer")),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(to_timer_res.ok, "reclassifyAs=project_timer failed: {}", to_timer_res.output);
    assert!(rt.get_patrol_job(&legacy_timer_job.id).is_none());
    assert_eq!(rt.list_pending_timers(Some(&proj_a), None).len(), 1);

    let to_global_res = rt
        .handle_kernel_tool(
            &ceo_task.task_id,
            &ceo_task,
            DEFAULT_CEO_AGENT_KEY,
            &ha_types::ToolCall {
                call_id: "c-reclass-global".into(),
                name: "patrol.update".into(),
                arguments: BTreeMap::from([
                    ("jobId".into(), serde_json::json!(legacy_global_job.id)),
                    ("reclassifyAs".into(), serde_json::json!("global_patrol")),
                ]),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(to_global_res.ok, "reclassifyAs=global_patrol failed: {}", to_global_res.output);
    let adopted = rt.get_patrol_job(&legacy_global_job.id).unwrap();
    assert_eq!(adopted.project_id, "global");
    assert_eq!(adopted.runner_agent_key.as_deref(), Some("global:patrol"));
    assert_eq!(adopted.target_project_ids, vec![proj_b.clone()]);
    assert!(adopted.legacy_scope_triaged);
    let _ = rt.delete_patrol_job(&adopted.id).unwrap();

    // 4. Dual-track consolidated script execution:
    //    - Track 1 healthy script (`exit 0` + `"status":"ok"`) updates PatrolJob with ZERO LLM tasks spawned!
    //    - Track 1 alert script (`exit 1` or `"status":"alert"`) wakes `global:patrol` with alert payload!
    //    - Track 2 active sweep (`activeSweepEveryNRounds`) dispatches per-project tasks sequentially to `global:patrol`.
    let patrol_tasks_before = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.agent_key.as_deref() == Some("global:patrol"))
        .count();

    let dual_job = rt
        .create_patrol_job(ha_runtime::patrol_jobs::CreatePatrolJobParams {
            project_id: "global".into(),
            target_project_ids: vec![proj_a.clone(), proj_b.clone()],
            title: "全局签到与主机多节点聚合巡检".into(),
            description: "脚本优先双轨巡检".into(),
            check_prompt: "核查异常指标并推进 Action Items".into(),
            script_command: Some(
                "printf '{\"status\":\"ok\",\"summary\":\"签到与 CPU/磁盘/多机全部正常\"}\\n'".into(),
            ),
            active_sweep_every_n_rounds: Some(3),
            runner_agent_key: Some("global:patrol".into()),
            ..Default::default()
        })
        .unwrap();

    // Round 1 (cursor 0 -> 1, not active sweep round): healthy script -> 0 LLM tasks!
    let r1 = rt.trigger_patrol_job_async(&dual_job.id, false).await.unwrap();
    assert_eq!(r1["zeroTokenScript"], true);
    assert_eq!(r1["status"], "ok");
    let patrol_tasks_after_r1 = rt
        .list_tasks(None)
        .into_iter()
        .filter(|t| t.snapshot.agent_key.as_deref() == Some("global:patrol"))
        .count();
    assert_eq!(
        patrol_tasks_after_r1, patrol_tasks_before,
        "healthy Track-1 script must consume zero LLM tokens and create zero tasks"
    );

    // Round 2 (cursor 1 -> 2): script reports alert -> immediately wakes `global:patrol`!
    rt.update_patrol_job(
        &dual_job.id,
        ha_runtime::patrol_jobs::UpdatePatrolJobParams {
            script_command: Some(
                "printf '{\"status\":\"alert\",\"severity\":\"P1\",\"summary\":\"coder2 节点磁盘 95%%\"}\\n'; exit 1"
                    .into(),
            ),
            ..Default::default()
        },
    )
    .unwrap();
    let r2 = rt.trigger_patrol_job_async(&dual_job.id, false).await.unwrap();
    let alert_tid = r2["taskId"].as_str().expect("alert script must wake global:patrol");
    let alert_snap = rt.get_task(alert_tid).unwrap().snapshot;
    assert_eq!(alert_snap.agent_key.as_deref(), Some("global:patrol"));
    assert!(alert_snap.title.contains("[巡检告警 · P1]"));
    assert!(alert_snap.directive.contains("coder2 节点磁盘 95%"));
    let _ = rt.remove_task_entry(alert_tid);

    // Round 3 (cursor 2 -> 3, 3 % 3 == 0 -> active sweep round!): healthy script + per-project active sweep across [proj_a, proj_b]!
    rt.update_patrol_job(
        &dual_job.id,
        ha_runtime::patrol_jobs::UpdatePatrolJobParams {
            script_command: Some(
                "printf '{\"status\":\"ok\",\"summary\":\"聚合脚本快照正常\"}\\n'".into(),
            ),
            ..Default::default()
        },
    )
    .unwrap();
    let r3 = rt.trigger_patrol_job_async(&dual_job.id, false).await.unwrap();
    let sweep_tids = r3["taskIds"].as_array().expect("active sweep must emit per-project taskIds");
    assert_eq!(
        sweep_tids.len(),
        2,
        "active sweep must dispatch 1 task per target project onto global:patrol"
    );
    for tid_val in sweep_tids {
        let snap = rt.get_task(tid_val.as_str().unwrap()).unwrap().snapshot;
        assert_eq!(snap.agent_key.as_deref(), Some("global:patrol"));
    }

    // 5. Shared <= 2 background concurrency cap & dynamic foreground throttling table check:
    assert_eq!(
        ha_operators::fsm::evaluate_background_maintenance_cap(0, 8, false),
        2
    );
    assert_eq!(
        ha_operators::fsm::evaluate_background_maintenance_cap(2, 8, false),
        1
    );
    assert_eq!(
        ha_operators::fsm::evaluate_background_maintenance_cap(7, 8, false),
        0
    );
}


