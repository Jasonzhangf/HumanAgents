//! Public kernel-tool entry for S1 Workspace Governance (`policy.manage`).
//! Failure mode: a policy mutation could be applied outside the actor's authority, or an
//! unknown scope/action could reach the policy store. This suite calls `handle_kernel_tool`
//! and checks the live runtime policy overrides after each call.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{TaskKind, TaskSnapshot, ToolResult};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

async fn call(rt: &Arc<KernelRuntime>, snap: &TaskSnapshot, holder: &str, args: Value) -> ToolResult {
    let arguments: BTreeMap<String, Value> =
        args.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    rt.handle_kernel_tool(
        &snap.task_id,
        snap,
        holder,
        &ha_types::ToolCall { call_id: "policy".into(), name: "policy.manage".into(), arguments },
        &[],
    )
    .await
    .expect("policy.manage is a registered kernel tool")
}

fn agent_task(rt: &Arc<KernelRuntime>, project_id: Option<&str>, key: &str) -> TaskSnapshot {
    rt.create_task(
        TaskCreateInput {
            title: "Policy governance".into(),
            directive: "Adjust runtime policy".into(),
            project_id: project_id.map(str::to_string),
            agent_key: Some(key.to_string()),
            initial_owner: Some(key.to_string()),
            creator_id: Some(key.to_string()),
            task_kind: Some(TaskKind::Fast),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    )
    .unwrap()
    .snapshot
}

#[tokio::test]
async fn policy_manage_applies_only_s1_authorized_plans() {
    let data_root = std::env::temp_dir().join(format!("ha-s1-governance-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&data_root).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("S1Governance", &data_root.to_string_lossy(), None, None);
    let project_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&project_id);
    let explicit = agent_task(&rt, Some(&project_id), &explicit_key);

    let own = call(&rt, &explicit, &explicit_key, json!({
        "action": "update_policy",
        "scope": "project",
        "roleSandboxUnrestricted": { "implicit": true },
    }))
    .await;
    assert!(own.ok, "own-project update failed: {}", own.output);
    let overrides = rt.get_runtime_policy_overrides();
    assert_eq!(
        overrides.project_overrides[&project_id].role_sandbox_unrestricted.get("implicit"),
        Some(&true)
    );

    let foreign = call(&rt, &explicit, &explicit_key, json!({
        "action": "update_policy",
        "scope": "project",
        "projectId": "other-project",
        "roleSandboxUnrestricted": { "implicit": true },
    }))
    .await;
    assert!(!foreign.ok && foreign.output.contains("越权拒绝"), "{}", foreign.output);

    let global = call(&rt, &explicit, &explicit_key, json!({
        "action": "update_policy",
        "scope": "global",
        "roleSandboxUnrestricted": { "implicit": true },
    }))
    .await;
    assert!(!global.ok && global.output.contains("无权修改全局策略表"), "{}", global.output);

    let unknown = call(&rt, &explicit, &explicit_key, json!({ "action": "drop_all", "scope": "project" })).await;
    assert!(!unknown.ok && unknown.output.contains("未知 action `drop_all`"), "{}", unknown.output);

    let after = rt.get_runtime_policy_overrides();
    assert!(after.role_sandbox_unrestricted.is_empty(), "rejected global mutation must not be applied");
    assert!(!after.project_overrides.contains_key("other-project"), "rejected foreign mutation must not be applied");

    let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY;
    let ceo = agent_task(&rt, None, ceo_key);
    let ceo_global = call(&rt, &ceo, ceo_key, json!({
        "action": "update_policy",
        "scope": "global",
        "roleSandboxUnrestricted": { "patrol": false },
    }))
    .await;
    assert!(ceo_global.ok, "ceo global update failed: {}", ceo_global.output);
    assert_eq!(rt.get_runtime_policy_overrides().role_sandbox_unrestricted.get("patrol"), Some(&false));

    let _ = std::fs::remove_dir_all(&data_root);
}

#[tokio::test]
async fn workspace_create_applies_only_s1_admitted_requests() {
    let data_root =
        std::env::temp_dir().join(format!("ha-s1-ws-create-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&data_root).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_root.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let seed_ws = rt.create_workspace_with_machine("Seed", &data_root.to_string_lossy(), None, None);
    let pid = seed_ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&pid);
    let explicit_snap = agent_task(&rt, Some(&pid), &explicit_key);

    let call_ws = |snap: &TaskSnapshot, holder: &str, args: Value| {
        let rt = rt.clone();
        let snap = snap.clone();
        let holder = holder.to_string();
        async move {
            let arguments: BTreeMap<String, Value> =
                args.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            rt.handle_kernel_tool(
                &snap.task_id,
                &snap,
                &holder,
                &ha_types::ToolCall { call_id: "ws-create".into(), name: "workspace.create".into(), arguments },
                &[],
            )
            .await
            .expect("workspace.create is registered")
        }
    };

    let target_dir = std::env::temp_dir().join(format!("ha-s1-target-{}", uuid::Uuid::new_v4().simple()));
    let non_ceo = call_ws(&explicit_snap, &explicit_key, json!({ "cwd": target_dir })).await;
    assert!(!non_ceo.ok && non_ceo.output.contains("仅本地 CEO"), "{}", non_ceo.output);

    let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY;
    let ceo_snap = agent_task(&rt, None, ceo_key);
    let internal_dir = data_root.join("tasks");
    let inside = call_ws(&ceo_snap, ceo_key, json!({ "cwd": internal_dir })).await;
    assert!(!inside.ok && inside.output.contains("内部运行态目录"), "{}", inside.output);

    let missing = call_ws(&ceo_snap, ceo_key, json!({ "cwd": target_dir })).await;
    assert!(!missing.ok && missing.output.contains("本地目录不存在"), "{}", missing.output);

    let created = call_ws(
        &ceo_snap,
        ceo_key,
        json!({ "cwd": target_dir, "name": "S1Created", "createIfMissing": true }),
    )
    .await;
    assert!(created.ok, "{}", created.output);
    let body: Value = serde_json::from_str(&created.output).unwrap();
    assert_eq!(body["alreadyExists"], false);

    let reused = call_ws(
        &ceo_snap,
        ceo_key,
        json!({ "cwd": target_dir, "name": "S1Created" }),
    )
    .await;
    assert!(reused.ok, "{}", reused.output);
    let reused_body: Value = serde_json::from_str(&reused.output).unwrap();
    assert_eq!(reused_body["alreadyExists"], true);

    let _ = std::fs::remove_dir_all(&target_dir);
    let _ = std::fs::remove_dir_all(&data_root);
}
