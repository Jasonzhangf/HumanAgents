//! HTTP blackbox tests for per-project / CEO / per-task provider routing overrides.
//! Bug: BUG-2026-1221-PROVIDER-SESSION-OVERRIDE-AND-TASK-PRIORITY

use ha_config::{install_builtin_skills, resolve_kernel_config, ConfigOverrides, ProviderPoolEntry, SubagentDefaultConfig};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::provider_router::resolve_live_task_endpoint_via_chip;
use ha_runtime::KernelRuntime;
use ha_types::SubagentRole;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-prov-routing-bb-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();
    install_builtin_skills(&dir);

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);

    for (id, model) in [("p1", "m1"), ("p2", "m2")] {
        rt.upsert_provider_pool_entry(ProviderPoolEntry {
            id: id.into(),
            kind: "http".into(),
            label: Some(id.to_uppercase()),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: Some("http://127.0.0.1:4444".into()),
            api_key: Some("test-key".into()),
            profile: None,
            model: Some(model.into()),
            models: vec![model.into(), format!("{model}-alt")],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: 60_000,
            max_tokens: 32_768,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        })
        .unwrap();
    }

    let mut roles = BTreeMap::new();
    roles.insert(
        "explicit".into(),
        SubagentDefaultConfig {
            provider: Some("p1".into()),
            model: Some("m1".into()),
            ..Default::default()
        },
    );
    roles.insert(
        "ceo".into(),
        SubagentDefaultConfig {
            provider: Some("p1".into()),
            model: Some("m1".into()),
            ..Default::default()
        },
    );
    roles.insert(
        "worker".into(),
        SubagentDefaultConfig {
            provider: Some("p1".into()),
            model: Some("m1".into()),
            ..Default::default()
        },
    );
    rt.update_provider_defaults(Some("p1".into()), Some("m1".into()), None, None, roles)
        .unwrap();

    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        Some(ui_dir),
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("test server error: {err}");
        }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn project_override_syncs_open_session_task_and_wins_over_global_role_routing() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // Existing open task stamped with old provider p1 / m1 on proj-a:explicit.
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "open explicit task".into(),
                directive: "work".into(),
                project_id: Some("proj-a".into()),
                agent_key: Some("proj-a:explicit".into()),
                initial_owner: Some("proj-a:explicit".into()),
                provider_id: Some("p1".into()),
                model_override: Some("m1".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();

    let res: Value = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "projectId": "proj-a",
            "defaultProvider": "p2",
            "defaultModel": "m2",
            "subagentDefaults": {},
            "syncOpenSessionAgentKey": "proj-a:explicit"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["projectOverrides"]["proj-a"]["defaultProvider"], "p2");
    assert_eq!(res["projectOverrides"]["proj-a"]["defaultModel"], "m2");
    assert_eq!(res["defaultProvider"], "p1");

    let refreshed = rt.get_task(&tid).unwrap().snapshot;
    assert!(
        refreshed.provider_id.is_none() && refreshed.model_override.is_none(),
        "syncOpenSessionAgentKey must clear stale task provider/model override on open session task"
    );

    let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &refreshed)
        .await
        .unwrap();
    assert_eq!(pid, "p2");
    assert_eq!(ep.model, "m2");

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn ceo_routing_scope_updates_only_ceo_role_without_mutating_global_default() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "open ceo task".into(),
                directive: "plan".into(),
                project_id: Some("global".into()),
                agent_key: Some("global:ceo".into()),
                initial_owner: Some("global:ceo".into()),
                provider_id: Some("p1".into()),
                model_override: Some("m1".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = ceo_task.snapshot.task_id.clone();

    let res: Value = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "routingScope": "ceo",
            "defaultProvider": "p2",
            "defaultModel": "m2",
            "syncOpenSessionAgentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["defaultProvider"], "p1");
    assert_eq!(res["defaultModel"], "m1");
    assert_eq!(res["subagentDefaults"]["ceo"]["provider"], "p2");
    assert_eq!(res["subagentDefaults"]["ceo"]["model"], "m2");
    assert_eq!(res["subagentDefaults"]["explicit"]["provider"], "p1");

    let refreshed = rt.get_task(&tid).unwrap().snapshot;
    let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &refreshed)
        .await
        .unwrap();
    assert_eq!(pid, "p2");
    assert_eq!(ep.model, "m2");

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn chat_endpoint_preserves_model_override_on_created_task() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let res: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({
            "agentKey": "proj-b:explicit",
            "input": "hello with explicit model",
            "providerId": "p2",
            "modelOverride": "m2-alt"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = res["task"]["taskId"]
        .as_str()
        .or_else(|| res["task"]["snapshot"]["taskId"].as_str())
        .unwrap_or_else(|| panic!("task created, got: {res}"))
        .to_string();
    let snap = rt.get_task(&tid).unwrap().snapshot;
    assert_eq!(snap.provider_id.as_deref(), Some("p2"));
    assert_eq!(snap.model_override.as_deref(), Some("m2-alt"));

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn subagent_switch_model_overrides_role_routing_without_touching_project_overrides() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "subagent worker".into(),
                directive: "execute".into(),
                project_id: Some("proj-c".into()),
                agent_key: Some("proj-c:implicit".into()),
                initial_owner: Some("proj-c:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = worker.snapshot.task_id.clone();

    let res: Value = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({
            "op": "switch_model",
            "providerId": "p2",
            "model": "m2-alt",
            "resume": false
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);

    let refreshed = rt.get_task(&tid).unwrap().snapshot;
    let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &refreshed)
        .await
        .unwrap();
    assert_eq!(pid, "p2");
    assert_eq!(ep.model, "m2-alt");

    let providers: Value = client
        .get(format!("{base}/api/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        providers["projectOverrides"]
            .as_object()
            .is_some_and(|m| m.is_empty()),
        "switch_model must never reverse-write projectOverrides"
    );

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn project_override_sync_preserves_explicitly_pinned_task_override() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // Open session task explicitly pinned via switch_model.
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "explicitly pinned main task".into(),
                directive: "work".into(),
                project_id: Some("proj-pin".into()),
                agent_key: Some("proj-pin:explicit".into()),
                initial_owner: Some("proj-pin:explicit".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();

    let pin_res: Value = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({
            "op": "switch_model",
            "providerId": "p1",
            "model": "m1-alt",
            "resume": false
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pin_res["ok"], true);
    assert!(rt.get_task(&tid).unwrap().snapshot.provider_override_pinned);

    // Update project override with syncOpenSessionAgentKey -> pinned task MUST keep p1 / m1-alt!
    let res: Value = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "projectId": "proj-pin",
            "defaultProvider": "p2",
            "defaultModel": "m2",
            "subagentDefaults": {},
            "syncOpenSessionAgentKey": "proj-pin:explicit"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["projectOverrides"]["proj-pin"]["defaultProvider"], "p2");

    let refreshed = rt.get_task(&tid).unwrap().snapshot;
    assert_eq!(refreshed.provider_id.as_deref(), Some("p1"));
    assert_eq!(refreshed.model_override.as_deref(), Some("m1-alt"));
    assert!(refreshed.provider_override_pinned);

    let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &refreshed)
        .await
        .unwrap();
    assert_eq!(pid, "p1");
    assert_eq!(ep.model, "m1-alt");

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn tech_master_role_override_syncs_open_tasks_and_chat_applies_chosen_model() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // Open unpinned task on proj-tm:tech_master stamped with old provider p1/m1.
    let tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "open tm task".into(),
                directive: "diagnose".into(),
                project_id: Some("proj-tm".into()),
                agent_key: Some("proj-tm:tech_master".into()),
                initial_owner: Some("proj-tm:tech_master".into()),
                provider_id: Some("p1".into()),
                model_override: Some("m1".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let tm_tid = tm_task.snapshot.task_id.clone();

    // Global [subagents.tech_master] update with syncOpenSessionAgentKey must sync open unpinned task.
    let g_res: Value = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "subagentDefaults": {
                "tech_master": { "provider": "p2", "model": "m2" }
            },
            "syncOpenSessionAgentKey": "proj-tm:tech_master"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(g_res["ok"], true);
    let tm_refreshed = rt.get_task(&tm_tid).unwrap().snapshot;
    assert_eq!(tm_refreshed.provider_id, None);
    let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &tm_refreshed)
        .await
        .unwrap();
    assert_eq!(pid, "p2");
    assert_eq!(ep.model, "m2");

    // Project-scoped tech_master override wins for TechMaster without changing normal explicit routing.
    let p_res: Value = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "projectId": "proj-tm",
            "defaultProvider": "p1",
            "defaultModel": "m1",
            "subagentDefaults": {
                "tech_master": { "provider": "p2", "model": "m2-alt" }
            },
            "syncOpenSessionAgentKey": "proj-tm:tech_master"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p_res["ok"], true);

    let (tm_ep, tm_pid, _) = resolve_live_task_endpoint_via_chip(&rt, &tm_refreshed)
        .await
        .unwrap();
    assert_eq!(tm_pid, "p2");
    assert_eq!(tm_ep.model, "m2-alt");

    // Normal proj-tm:explicit task still uses p1/m1.
    let exp_task = rt
        .create_task(
            TaskCreateInput {
                title: "normal explicit".into(),
                directive: "work".into(),
                project_id: Some("proj-tm".into()),
                agent_key: Some("proj-tm:explicit".into()),
                initial_owner: Some("proj-tm:explicit".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let (exp_ep, exp_pid, _) = resolve_live_task_endpoint_via_chip(&rt, &exp_task.snapshot)
        .await
        .unwrap();
    assert_eq!(exp_pid, "p1");
    assert_eq!(exp_ep.model, "m1");

    // Explicit interactive mode task resolves to tech_master's p2/m2-alt too.
    let mode_task = rt
        .create_task(
            TaskCreateInput {
                title: "explicit in tm mode".into(),
                directive: "work".into(),
                project_id: Some("proj-tm".into()),
                agent_key: Some("proj-tm:explicit".into()),
                initial_owner: Some("proj-tm:explicit".into()),
                interactive_mode: Some(ha_types::InteractiveMode::TechMaster),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let (mode_ep, mode_pid, _) = resolve_live_task_endpoint_via_chip(&rt, &mode_task.snapshot)
        .await
        .unwrap();
    assert_eq!(mode_pid, "p2");
    assert_eq!(mode_ep.model, "m2-alt");

    // POST /api/chat with agentMode=tech_master, providerId, and modelOverride persists and resolves chosen model.
    let chat_res: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({
            "agentKey": "proj-chat-tm:explicit",
            "agentMode": "tech_master",
            "providerId": "p1",
            "modelOverride": "m1-alt",
            "input": "排查路由"
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let created_tid = chat_res["task"]["snapshot"]["taskId"]
        .as_str()
        .or_else(|| chat_res["task"]["taskId"].as_str())
        .or_else(|| chat_res["taskId"].as_str())
        .unwrap_or_else(|| panic!("chat taskId missing in response: {chat_res}"));
    let created_snap = rt.get_task(created_tid).unwrap().snapshot;
    assert_eq!(created_snap.provider_id.as_deref(), Some("p1"));
    assert_eq!(created_snap.model_override.as_deref(), Some("m1-alt"));
    let (chat_ep, chat_pid, _) = resolve_live_task_endpoint_via_chip(&rt, &created_snap)
        .await
        .unwrap();
    assert_eq!(chat_pid, "p1");
    assert_eq!(chat_ep.model, "m1-alt");

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn interactive_project_override_syncs_already_dispatched_workers_immediately() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "dispatched root".into(),
                directive: "run".into(),
                project_id: Some("proj-live".into()),
                agent_key: Some("proj-live:explicit".into()),
                initial_owner: Some("proj-live:explicit".into()),
                provider_id: Some("p1".into()),
                model_override: Some("m1".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "dispatched lead".into(),
                directive: "coord".into(),
                project_id: Some("proj-live".into()),
                parent_task_id: Some(root.snapshot.task_id.clone()),
                agent_key: Some("proj-live:implicit".into()),
                initial_owner: Some("proj-live:implicit".into()),
                provider_id: Some("p1".into()),
                model_override: Some("m1".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "dispatched worker".into(),
                directive: "exec".into(),
                project_id: Some("proj-live".into()),
                parent_task_id: Some(lead.snapshot.task_id.clone()),
                agent_key: Some("proj-live:implicit".into()),
                initial_owner: Some("proj-live:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                provider_id: Some("p1".into()),
                model_override: Some("m1".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let pinned = rt
        .create_task(
            TaskCreateInput {
                title: "pinned worker".into(),
                directive: "exec".into(),
                project_id: Some("proj-live".into()),
                parent_task_id: Some(lead.snapshot.task_id.clone()),
                agent_key: Some("proj-live:implicit".into()),
                initial_owner: Some("proj-live:implicit".into()),
                subagent_role: Some(SubagentRole::Worker),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    client
        .post(format!("{base}/api/op/task/{}", pinned.snapshot.task_id))
        .json(&json!({
            "op": "switch_model",
            "providerId": "p1",
            "model": "m1-alt",
            "resume": false
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    // Update project override WITHOUT syncOpenSessionAgentKey -> must still sync root + lead + worker!
    let res: Value = client
        .post(format!("{base}/api/op/provider/defaults"))
        .json(&json!({
            "op": "set_defaults",
            "projectId": "proj-live",
            "defaultProvider": "p2",
            "defaultModel": "m2",
            "subagentDefaults": {}
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);

    for tid in [
        &root.snapshot.task_id,
        &lead.snapshot.task_id,
        &worker.snapshot.task_id,
    ] {
        let snap = rt.get_task(tid).unwrap().snapshot;
        assert!(snap.provider_id.is_none() && snap.model_override.is_none(), "stale override cleared for {tid}");
        let (ep, pid, _) = resolve_live_task_endpoint_via_chip(&rt, &snap)
            .await
            .unwrap();
        assert_eq!((pid.as_str(), ep.model.as_str()), ("p2", "m2"), "live switch for {tid}");
    }

    let pinned_snap = rt.get_task(&pinned.snapshot.task_id).unwrap().snapshot;
    let (pinned_ep, pinned_pid, _) = resolve_live_task_endpoint_via_chip(&rt, &pinned_snap)
        .await
        .unwrap();
    assert_eq!((pinned_pid.as_str(), pinned_ep.model.as_str()), ("p1", "m1-alt"));

    srv.abort();
    std::fs::remove_dir_all(&dir).unwrap();
}
