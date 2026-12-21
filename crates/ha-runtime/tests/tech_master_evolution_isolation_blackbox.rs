//! Blackbox tests for TechMaster evolution route isolation (BUG-proj-787818a8-0149):
//! 1. `tech_master.override_manage(kind="prompt", id="explicit")` MUST be denied while `id="tech_master"` succeeds.
//! 2. Daily 02:00 CST retrospective spawns a dedicated periodic prompt (`dry_run`, `基线` comparison,
//!    cautious check, workspace `<projectId>:explicit` escalation) and is excluded from ordinary business traces.

use chrono::{TimeZone, Utc};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ToolCall, ToolResult};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

fn make_isolated_runtime(label: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(&base).expect("create extension tmp base");
    let dir = base.join(format!(
        "ha-tm-evo-iso-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated data_root");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

fn cleanup_dir(dir: &PathBuf) {
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

async fn call_tool(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    holder: &str,
    name: &str,
    args: Value,
) -> ToolResult {
    let snap = rt.get_task(task_id).expect("task exists").snapshot;
    rt.handle_kernel_tool(
        task_id,
        &snap,
        holder,
        &ToolCall {
            call_id: format!("call-{}", uuid::Uuid::new_v4().simple()),
            name: name.into(),
            arguments: serde_json::from_value(args).expect("object args"),
        },
        &[],
    )
    .await
    .expect("tool dispatch result")
}

#[tokio::test]
async fn tech_master_override_manage_denies_foreign_role_prompt_and_allows_self_prompt() {
    let (rt, dir) = make_isolated_runtime("prompt-iso");
    let tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "tm prompt isolation".into(),
                directive: "test prompt override scope".into(),
                project_id: Some("proj-a".into()),
                initial_owner: Some("proj-a:tech_master".into()),
                agent_key: Some("proj-a:tech_master".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create tm task")
        .snapshot;

    let deny_explicit = call_tool(
        &rt,
        &tm_task.task_id,
        "proj-a:tech_master",
        "tech_master.override_manage",
        json!({
            "action": "stage_candidate",
            "kind": "prompt",
            "id": "explicit",
            "content": "foreign role tamper",
            "reason": "must be denied"
        }),
    )
    .await;
    assert!(
        !deny_explicit.ok,
        "TechMaster must NOT override foreign role prompt `explicit`"
    );
    assert!(
        deny_explicit.output.contains("tech_master"),
        "expected tech_master isolation error, got: {}",
        deny_explicit.output
    );

    let allow_self = call_tool(
        &rt,
        &tm_task.task_id,
        "proj-a:tech_master",
        "tech_master.override_manage",
        json!({
            "action": "stage_candidate",
            "kind": "prompt",
            "id": "tech_master",
            "content": "self-scoped prompt refinement",
            "reason": "allowed self override"
        }),
    )
    .await;
    assert!(
        allow_self.ok,
        "TechMaster must still be allowed to stage its own prompt override: {}",
        allow_self.output
    );

    cleanup_dir(&dir);
}

#[tokio::test]
async fn periodic_retrospective_uses_dedicated_prompt_and_is_excluded_from_business_traces() {
    let (rt, dir) = make_isolated_runtime("retro-iso");
    let biz_task = rt
        .create_task(
            TaskCreateInput {
                title: "Ordinary business analysis".into(),
                directive: "Analyze tool behavior".into(),
                project_id: Some("proj-a".into()),
                initial_owner: Some("proj-a:tech_master".into()),
                agent_key: Some("proj-a:tech_master".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create business task")
        .snapshot;

    let at_0200 = Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap();
    let retro_tid = rt
        .maybe_trigger_daily_tech_master_retrospective(at_0200)
        .unwrap()
        .expect("02:00 CST must spawn retrospective task");
    let retro_snap = rt.get_task(&retro_tid).expect("retro task exists").snapshot;
    assert_eq!(
        retro_snap.dispatch_purpose.as_ref().map(|d| d.kind),
        Some(ha_types::DispatchPurposeKind::TechMasterRetrospective),
        "periodic retrospective must carry DispatchPurposeKind::TechMasterRetrospective"
    );

    for required in [
        "dry_run",
        "基线",
        "上一轮",
        "本轮",
        "工具脚本",
        "<projectId>:explicit",
        "comm.send",
    ] {
        assert!(
            retro_snap.directive.contains(required),
            "periodic retrospective directive missing `{required}`:\n{}",
            retro_snap.directive
        );
    }

    let traces = rt.inspect_tech_master_evolution_traces(None, false, Some(24), 50);
    let ids: Vec<&str> = traces["traces"]
        .as_array()
        .expect("traces array")
        .iter()
        .filter_map(|v| v["taskId"].as_str())
        .collect();
    assert!(
        ids.contains(&biz_task.task_id.as_str()),
        "ordinary business TechMaster task must appear in traces: {ids:?}"
    );
    assert!(
        !ids.contains(&retro_tid.as_str()),
        "periodic retrospective task must be excluded from business traces: {ids:?}"
    );

    cleanup_dir(&dir);
}
