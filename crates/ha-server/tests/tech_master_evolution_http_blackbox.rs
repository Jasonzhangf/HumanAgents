//! HTTP blackbox tests for TechMaster self-evolution query & debug-context isolation routes.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::tech_master_evolution::TechMasterStageInput;
use ha_runtime::KernelRuntime;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-tm-evo-http-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        Some(ui_dir),
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
        eprintln!("test server exited: {err}");
    }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn tech_master_evolution_http_queries_and_debug_context_isolation() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let marker = "HTTP_TM_EVO_ONLY_77412";

    let staged = rt
        .stage_tech_master_evolution(TechMasterStageInput {
            reason: "http blackbox check".into(),
            role_prompt_overlay: Some(format!("Overlay marker: {marker}")),
            system_prompt_overlay: None,
            skills: None,
            tests: Some(BTreeMap::from([(
                "smoke.sh".into(),
                format!("#!/bin/sh\ngrep -q '{marker}' \"$HA_TM_EVO_ROLE_OVERLAY\"\n"),
            )])),
            allow_test_removal_reason: None,
        })
        .unwrap();
    let ver = staged["version"].as_str().unwrap();
    let promoted = rt.promote_tech_master_evolution(ver, chrono::Utc::now()).unwrap();
    let verification_tid = promoted["verificationTaskId"]
        .as_str()
        .expect("verificationTaskId")
        .to_string();

    let client = reqwest::Client::new();

    let status: Value = client
        .get(format!("{base}/api/query/tech_master_evolution/status"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["ok"], true);
    assert_eq!(status["state"]["activeVersion"], ver);
    assert_eq!(status["state"]["status"], "verifying");

    let history: Value = client
        .get(format!("{base}/api/query/tech_master_evolution/history?limit=10"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history["ok"], true);
    assert!(history["total"].as_u64().unwrap() >= 2);

    let tm_ctx: Value = client
        .get(format!("{base}/api/agents/global:tech_master/debug-context"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let tm_sys = tm_ctx["view"]["staticSections"]["systemPrompt"]
        .as_str()
        .expect("tm systemPrompt");
    assert!(tm_sys.contains(marker));

    // The promoted verification task runs on global:ceo in TechMaster mode, so task-scoped
    // debug context must expose the overlay for that task only.
    let ceo_tm_ctx: Value = client
        .get(format!(
            "{base}/api/agents/global:ceo/debug-context?taskId={verification_tid}"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let ceo_tm_sys = ceo_tm_ctx["view"]["staticSections"]["systemPrompt"]
        .as_str()
        .expect("ceo techmaster-mode systemPrompt");
    assert!(ceo_tm_sys.contains(marker));

    let normal = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "CEO normal debug context".into(),
                directive: "normal ceo work".into(),
                project_id: Some("global".into()),
                agent_key: Some("global:ceo".into()),
                initial_owner: Some("global:ceo".into()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let normal_tid = normal.snapshot.task_id.clone();
    let ceo_ctx: Value = client
        .get(format!(
            "{base}/api/agents/global:ceo/debug-context?taskId={normal_tid}"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let ceo_sys = ceo_ctx["view"]["staticSections"]["systemPrompt"]
        .as_str()
        .expect("ceo systemPrompt");
    assert!(!ceo_sys.contains(marker));

    srv.abort();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("cleanup test dir");
    }
}
