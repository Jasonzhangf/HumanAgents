//! Blackbox contract for chat intake admission.
//!
//! Intake is routed by the deterministic admission table
//! (`SWARM_DISPATCH_ADMISSION_TABLE`), not by an LLM classifier, so a provider
//! outage can never block or reshape a delivery. These tests pin that contract:
//! the provider is never called, one delivery enters exactly one task, and a
//! repeated delivery id dedupes instead of dispatching again.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

struct TestRoot(std::path::PathBuf);

impl Drop for TestRoot {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// A provider endpoint that refuses every call, so any accidental dependency on
/// it during intake shows up as a failing call count instead of a silent pass.
async fn refusing_provider() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn({
        let calls = calls.clone();
        async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let calls = calls.clone();
                tokio::spawn(async move {
                    let mut chunk = [0u8; 4096];
                    let _ = socket.read(&mut chunk).await;
                    calls.fetch_add(1, Ordering::SeqCst);
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    let _ = socket.shutdown().await;
                });
            }
        }
    });
    (base_url, calls, server)
}

async fn runtime_with_provider(root: &TestRoot, base_url: String) -> (Arc<KernelRuntime>, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(base_url),
        model: Some("gpt-intake-test".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let workspace = rt.create_workspace_with_machine("intake", root.0.to_str().unwrap(), None, None);
    let explicit = ha_types::default_explicit_agent_for_project(&workspace.projects[0].id);
    (rt, explicit)
}

#[tokio::test]
async fn intake_admits_a_delivery_without_touching_the_provider() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-intake-admit-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let (base_url, calls, server) = refusing_provider().await;
    let (rt, explicit) = runtime_with_provider(&root, base_url).await;

    let result = rt
        .receive_chat_with_provider(
            "Please dispatch this task while the provider is down.",
            Some(&explicit),
            None,
            Vec::new(),
            None,
            None,
        )
        .await
        .unwrap();

    server.abort();
    eprintln!("DBGINTAKE {}", serde_json::to_string(&result).unwrap_or_default());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "intake admission is decided locally, never by a provider call"
    );
    assert_eq!(result["decision"]["kind"].as_str(), Some("dispatch"));
    assert_eq!(
        rt.list_tasks_for_agent(Some(&explicit)).len(),
        1,
        "one delivery must enter exactly one task"
    );
}

#[tokio::test]
async fn intake_dedupes_a_repeated_delivery_event_id() {
    let root = TestRoot(
        std::env::temp_dir().join(format!("ha-intake-dedupe-{}", uuid::Uuid::new_v4().simple())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let (base_url, calls, server) = refusing_provider().await;
    let (rt, explicit) = runtime_with_provider(&root, base_url).await;
    let delivery = "delivery-intake-once";

    let first = rt
        .receive_chat_with_provider_and_delivery_id(
            "Please dispatch this task once.",
            Some(&explicit),
            None,
            Vec::new(),
            None,
            None,
            Some(delivery),
        )
        .await
        .unwrap();
    let second = rt
        .receive_chat_with_provider_and_delivery_id(
            "Please dispatch this task once.",
            Some(&explicit),
            None,
            Vec::new(),
            None,
            None,
            Some(delivery),
        )
        .await
        .unwrap();

    server.abort();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(first["decision"]["kind"].as_str(), Some("dispatch"));
    assert_eq!(
        second["decision"]["kind"].as_str(),
        Some("dispatch"),
        "a deduped delivery replays the committed decision instead of re-dispatching"
    );
    assert_eq!(
        rt.list_tasks_for_agent(Some(&explicit)).len(),
        1,
        "a repeated delivery id must not create a second task"
    );
}