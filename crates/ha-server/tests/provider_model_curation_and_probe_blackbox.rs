//! Blackbox verification for provider model curation persistence & per-model live probe
//! against a local mock OpenAI/RCC `responses` endpoint (BUG-proj-787818a8-0249).

use ha_config::{install_builtin_skills, resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_runtime::codex_oauth::ProviderProbeReq;
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_mock_rcc_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = match sock.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = raw.lines().next().unwrap_or("");
                if first_line.starts_with("GET /v1/models") {
                    let body = json!({
                        "data": [
                            { "id": "rcc-gpt-5.4" },
                            { "id": "rcc-bad-model" },
                            { "id": "rcc-legacy-drop" }
                        ]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes()).await.ok();
                    return;
                }
                let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("{}");
                let req_json: Value = serde_json::from_str(body_str).unwrap_or(Value::Null);
                let model = req_json.get("model").and_then(Value::as_str).unwrap_or("");
                if model == "rcc-bad-model" {
                    let err_body = json!({
                        "error": { "message": "model rcc-bad-model not available" }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        err_body.len(),
                        err_body
                    );
                    sock.write_all(resp.as_bytes()).await.ok();
                } else {
                    let sse = concat!(
                        "event: response.output_text.delta\n",
                        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"OK\"}\n\n",
                        "event: response.completed\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\"}}\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    sock.write_all(resp.as_bytes()).await.ok();
                }
            });
        }
    });
    (format!("http://{addr}/v1"), handle)
}

#[tokio::test]
async fn blackbox_rcc_upsert_prunes_models_and_probes_requested_model_independently() {
    let (mock_base, _srv) = spawn_mock_rcc_server().await;
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-rcc-probe-bb-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    install_builtin_skills(&dir);

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);

    // 1. Save provider with 3 models and secret key.
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "rcc-bb".into(),
        kind: "http".into(),
        label: Some("RCC BB".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some(mock_base.clone()),
        api_key: Some("secret-rcc-key".into()),
        profile: None,
        model: Some("rcc-legacy-drop".into()),
        models: vec!["rcc-legacy-drop".into(), "rcc-gpt-5.4".into(), "rcc-bad-model".into()],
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

    // 2. Prune deleted default model (`rcc-legacy-drop`) while omitting apiKey to preserve secret.
    let updated = rt
        .upsert_provider_pool_entry(ProviderPoolEntry {
            id: "rcc-bb".into(),
            kind: "http".into(),
            label: Some("RCC BB".into()),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: Some(mock_base.clone()),
            api_key: None,
            profile: None,
            model: Some("rcc-gpt-5.4".into()),
            models: vec!["rcc-gpt-5.4".into(), "rcc-bad-model".into()],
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
    let pool_entry = updated["pool"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "rcc-bb")
        .unwrap();
    assert_eq!(pool_entry["models"], json!(["rcc-gpt-5.4", "rcc-bad-model"]));
    assert_eq!(pool_entry["model"], "rcc-gpt-5.4");
    assert_eq!(pool_entry["hasApiKey"], true);

    // 3. Reload from config.toml and verify deleted model does not resurrect.
    let reloaded = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rcc_reloaded = reloaded.provider_pool.get("rcc-bb").unwrap();
    assert_eq!(rcc_reloaded.models, vec!["rcc-gpt-5.4", "rcc-bad-model"]);
    assert_eq!(rcc_reloaded.model.as_deref(), Some("rcc-gpt-5.4"));
    assert_eq!(rcc_reloaded.api_key.as_deref(), Some("secret-rcc-key"));

    // 4. Probe healthy model vs failing model independently.
    let ok_res = rt
        .probe_provider(&ProviderProbeReq {
            id: Some("rcc-bb".into()),
            kind: "http".into(),
            protocol: Some("responses".into()),
            base_url: Some(mock_base.clone()),
            api_key: None,
            model: Some("rcc-gpt-5.4".into()),
            headers: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(ok_res["ok"], true, "expected rcc-gpt-5.4 probe ok: {ok_res}");
    assert_eq!(ok_res["model"], "rcc-gpt-5.4");

    let err_res = rt
        .probe_provider(&ProviderProbeReq {
            id: Some("rcc-bb".into()),
            kind: "http".into(),
            protocol: Some("responses".into()),
            base_url: Some(mock_base.clone()),
            api_key: None,
            model: Some("rcc-bad-model".into()),
            headers: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(err_res["ok"], false, "expected rcc-bad-model probe fail: {err_res}");
    assert_eq!(err_res["model"], "rcc-bad-model");
    assert!(
        err_res["error"].as_str().unwrap_or("").contains("rcc-bad-model"),
        "expected error detail naming model: {err_res}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
