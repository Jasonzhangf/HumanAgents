//! Blackbox tests for the dispatch-return invariant (BUG-proj-787818a8-0146), scoped by the
//! strict CEO/global escalation boundary (BUG-2026-1221-CEO-ESCALATION-BOUNDARY):
//! Within one project, a delegated child returns to its exact dispatcher. A non-global project
//! child NEVER bypasses `<project>:explicit` to wake a global/background dispatcher; that lineage
//! stays inside the owning project. `spawn_dry_run_shadow_worker` inherits parent lineage/project
//! slot without racing bindings.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, SubagentRole, TaskStatus, ToolCall, ToolResult,
};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn make_rt(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let base_tmp = PathBuf::from("/Volumes/extension/tmp/humanagent");
    fs::create_dir_all(&base_tmp).unwrap();
    let dir = base_tmp.join(format!("universal-return-{tag}-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    (rt, dir)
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
async fn blackbox_tech_master_dry_run_inherits_lineage_stands_by_and_wakes_parent() {
    let (rt, dir) = make_rt("tm-dry-run");
    let ws = rt.create_workspace_with_machine("Server WS", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;

    let tm_key = format!("{proj_id}:tech_master");
    let parent_task = rt
        .create_task(
            TaskCreateInput {
                title: "Upgrade web-search skill".into(),
                directive: "stage candidate and dry-run".into(),
                project_id: Some(proj_id.clone()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                manager_id: Some(tm_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let dr = rt
        .manage_hot_override_json_with_caller(
            "web-search",
            &json!({
                "action": "dry_run",
                "kind": "skill",
                "id": "web-search",
                "content": "---\nname: web-search\ndescription: dry-run test\n---\n# Test",
                "mode": "overlay",
                "directive": "run isolated comparison"
            }),
            Some(&parent_task),
        )
        .unwrap();
    let shadow_tid = dr["shadowTaskId"].as_str().unwrap().to_string();

    // 1. Lineage & project slot are inherited strictly from caller task.
    let shadow_snap = rt.get_task(&shadow_tid).expect("shadow task").snapshot;
    let imp_key = format!("{proj_id}:implicit");
    assert_eq!(shadow_snap.parent_task_id.as_deref(), Some(parent_task.as_str()));
    assert_eq!(shadow_snap.project_id.as_deref(), Some(proj_id.as_str()));
    assert_eq!(shadow_snap.agent_key.as_deref(), Some(imp_key.as_str()));
    assert_eq!(shadow_snap.subagent_role, Some(SubagentRole::TechMaster));
    assert_eq!(shadow_snap.creator_id.as_deref(), Some(tm_key.as_str()));
    assert_eq!(shadow_snap.manager_id.as_deref(), Some(tm_key.as_str()));

    // 2. Dry-run binding exists immediately (no race before dispatch).
    let reg = rt.load_hot_override_registry().unwrap();
    assert!(reg.dry_run_bindings.contains_key(&shadow_tid));

    // 3. Parent yielding via turn.end while shadow child is in-flight enters standbyWaitingChildren!
    let parent_end = call_tool(
        &rt,
        &parent_task,
        &tm_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "Waiting on shadow dry-run worker",
            "userSummary": "影子 worker 正在运行，等待结果。"
        }),
    )
    .await;
    assert!(parent_end.ok, "parent turn.end failed: {}", parent_end.output);
    let end_json: Value = serde_json::from_str(&parent_end.output).unwrap();
    assert_eq!(end_json["standbyWaitingChildren"], true, "must standby on live shadow child: {end_json}");
    assert_eq!(rt.get_task(&parent_task).unwrap().snapshot.status, TaskStatus::Waiting);

    // 4. Shadow child finishing via real `turn.end` wakes parent with correlated task_outcome input.
    let shadow_end = call_tool(
        &rt,
        &shadow_tid,
        &imp_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "Candidate beat baseline 6/6",
            "result": "Full comparison report ready"
        }),
    )
    .await;
    assert!(shadow_end.ok, "shadow turn.end failed: {}", shadow_end.output);
    let shadow_end_json: Value = serde_json::from_str(&shadow_end.output).unwrap();
    assert_eq!(shadow_end_json["returnedToCreator"].as_str(), Some(tm_key.as_str()));
    assert!(shadow_end_json["deliveryEventId"].as_str().is_some());

    let _cleanup = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_non_explicit_dispatchers_receive_outcome_wakeup_via_turn_end() {
    let (rt, dir) = make_rt("role-agnostic");
    let ws = rt.create_workspace_with_machine("Role Test WS", &dir.display().to_string(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;

    let imp_key = format!("{proj_id}:implicit");
    let patrol_key = ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Patrol);
    let proj_explicit = default_explicit_agent_for_project(&proj_id);

    // A) Global background singleton (patrol) parent -> non-global worker child. Under the
    // strict escalation boundary, this child's outcome MUST stay inside the owning project and
    // never wake the global dispatcher; the resolved return target is the project explicit hub.
    let patrol_parent = rt
        .create_task(
            TaskCreateInput {
                title: "Patrol root".into(),
                directive: "monitor".into(),
                project_id: Some(proj_id.clone()),
                initial_owner: Some(patrol_key.clone()),
                agent_key: Some(patrol_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let patrol_child = rt
        .create_task(
            TaskCreateInput {
                title: "Patrol delegated check".into(),
                directive: "check service".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(patrol_parent.clone()),
                initial_owner: Some(imp_key.clone()),
                agent_key: Some(imp_key.clone()),
                creator_id: Some(patrol_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let child_end = call_tool(
        &rt,
        &patrol_child,
        &imp_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "All checks green"
        }),
    )
    .await;
    assert!(child_end.ok, "patrol child turn.end failed: {}", child_end.output);
    let child_end_json: Value = serde_json::from_str(&child_end.output).unwrap();
    assert_eq!(
        child_end_json["returnedToCreator"].as_str(),
        Some(proj_explicit.as_str()),
        "non-global child must NOT return to the global patrol dispatcher; lineage stays in project"
    );
    assert!(child_end_json["deliveryEventId"].as_str().is_some());

    // B) TechMaster parent -> TechMaster child (user-facing role as child still returns to dispatcher!)
    let tm_key = format!("{proj_id}:tech_master");
    let tm_parent = rt
        .create_task(
            TaskCreateInput {
                title: "TechMaster root".into(),
                directive: "coordinate".into(),
                project_id: Some(proj_id.clone()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                manager_id: Some(tm_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;
    let tm_child = rt
        .create_task(
            TaskCreateInput {
                title: "TechMaster delegated child".into(),
                directive: "investigate".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(tm_parent.clone()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                creator_id: Some(tm_key.clone()),
                manager_id: Some(tm_key.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
        .task_id;

    let tm_child_end = call_tool(
        &rt,
        &tm_child,
        &tm_key,
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "Investigation ready",
            "userSummary": "done"
        }),
    )
    .await;
    assert!(tm_child_end.ok, "tm child turn.end failed: {}", tm_child_end.output);
    let tm_child_end_json: Value = serde_json::from_str(&tm_child_end.output).unwrap();
    assert_eq!(tm_child_end_json["returnedToCreator"].as_str(), Some(tm_key.as_str()));
    assert!(tm_child_end_json["deliveryEventId"].as_str().is_some());

    let _cleanup = fs::remove_dir_all(&dir);
}
