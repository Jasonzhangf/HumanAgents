//! Real cluster metrics/upgrades, OTA release artifacts, provider health, usage stats,
//! system metrics, cluster envelopes/errors, and checkpoint backfill handlers.

use crate::cluster::{extract_peer_id, peer_candidate_urls};
use crate::dag_executor::ProviderMode;
use crate::runtime::MiniRuntime;
use crate::util::{atomic_write_bytes, guess_mime, now_ms, now_rfc3339, validate_safe_id};
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use mini_config::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind, TaskStatus,
    CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tokio::time::Duration;

const PEER_REQ_TIMEOUT_SECS: u64 = 3;
const DEFAULT_RELEASE_BIN_NAME: &str = "humanagent-rs";
const BACKEND_PLUGIN_IDS: &[&str] = &["plugin-http-llm", "plugin-agy", "plugin-pi"];

fn releases_dir(rt: &MiniRuntime) -> PathBuf {
    rt.data_root().join("releases")
}

fn release_artifacts_root(rt: &MiniRuntime) -> PathBuf {
    releases_dir(rt).join("artifacts")
}

fn update_notify_path(rt: &MiniRuntime) -> PathBuf {
    releases_dir(rt).join("notify.json")
}

fn updates_dir(rt: &MiniRuntime) -> PathBuf {
    rt.data_root().join("updates")
}

fn cluster_envelopes_path(rt: &MiniRuntime) -> PathBuf {
    rt.data_root().join("cluster-envelopes.jsonl")
}

fn provider_errors_path(rt: &MiniRuntime) -> PathBuf {
    rt.data_root().join("provider-errors.jsonl")
}

fn collect_task_status_counts(rt: &MiniRuntime) -> (usize, BTreeMap<&'static str, usize>) {
    let snap = rt.store.snapshot();
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::from([
        ("created", 0),
        ("queued", 0),
        ("running", 0),
        ("waiting", 0),
        ("blocked", 0),
        ("readyForReview", 0),
        ("succeeded", 0),
        ("failed", 0),
        ("stopped", 0),
    ]);
    let mut total = 0usize;
    for t in snap.tasks.values() {
        if crate::projection::is_task_archived(t) {
            continue;
        }
        total += 1;
        let bucket = match t.status {
            TaskStatus::Created => "created",
            TaskStatus::Queued => "queued",
            TaskStatus::Running => "running",
            TaskStatus::Waiting => "waiting",
            TaskStatus::Blocked => "blocked",
            TaskStatus::ReadyForReview => "readyForReview",
            TaskStatus::Succeeded => "succeeded",
            TaskStatus::Failed => "failed",
            TaskStatus::Stopped => "stopped",
        };
        if let Some(c) = counts.get_mut(bucket) {
            *c += 1;
        }
    }
    (total, counts)
}

pub fn collect_local_metrics_json(rt: &MiniRuntime) -> Value {
    let (active_total, counts) = collect_task_status_counts(&rt);
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    json!({
        "ok": true,
        "nodeId": rt.node_id,
        "role": rt.role,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "pid": std::process::id(),
        "cpuCores": cpu_cores,
        "uptimeMs": now_ms().saturating_sub(rt.started_at_ms),
        "latestSeq": rt.sse.latest_seq(),
        "tasksVersion": rt.tasks_version.load(Ordering::SeqCst),
        "taskTotal": active_total,
        "taskCounts": counts,
        "activeExecutions": rt.scheduler.active_tasks().len(),
        "declarativeRevision": rt.declarative.status().revision,
        "ota": rt.plugins.upgrade.ota_status(),
        "bootRecovery": rt.boot_report_snapshot(),
    })
}

/// `GET /api/system/metrics`
pub async fn system_metrics(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    Json(collect_local_metrics_json(&rt))
}

/// `GET /api/stats/usage`
pub async fn stats_usage(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let snap = rt.store.snapshot();
    let (active_total, counts) = collect_task_status_counts(&rt);
    let mut model_calls = 0u64;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cached_input_tokens = 0u64;
    let mut tool_calls = 0u64;
    for t in snap.tasks.values() {
        let Some(live) = t.extra.get("liveStats").and_then(Value::as_object) else {
            continue;
        };
        let get_u64 = |k: &str| live.get(k).and_then(Value::as_u64).unwrap_or(0);
        model_calls = model_calls.saturating_add(get_u64("modelCalls"));
        input_tokens = input_tokens.saturating_add(get_u64("inputTokens"));
        output_tokens = output_tokens.saturating_add(get_u64("outputTokens"));
        cached_input_tokens = cached_input_tokens.saturating_add(get_u64("cachedInputTokens"));
        tool_calls = tool_calls.saturating_add(get_u64("toolCalls"));
    }
    let total_tokens = input_tokens.saturating_add(output_tokens);
    Json(json!({
        "ok": true,
        "taskCount": snap.tasks.len(),
        "activeTaskCount": active_total,
        "taskCounts": counts,
        "latestSeq": rt.sse.latest_seq(),
        "modelCalls": model_calls,
        "toolCalls": tool_calls,
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
        "cachedInputTokens": cached_input_tokens,
        "totalTokens": total_tokens,
    }))
}

/// `GET /api/providers/health`
pub async fn providers_health(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let cfg = rt.kernel_config.load();
    let recent_errors: Vec<Value> = rt
        .store
        .read_jsonl_records::<Value>(&provider_errors_path(&rt))
        .map(|r| r.records)
        .unwrap_or_default();
    let mut active_backends = Vec::new();
    for id in BACKEND_PLUGIN_IDS {
        if rt.plugins.has_active_sidecar(id).await {
            active_backends.push(*id);
        }
    }
    let mut providers = Vec::with_capacity(cfg.provider_pool.len());
    let mut enabled_count = 0usize;
    for (id, entry) in &cfg.provider_pool {
        if entry.enabled {
            enabled_count += 1;
        }
        let err_count = recent_errors
            .iter()
            .filter(|e| e.get("provider").and_then(Value::as_str) == Some(id.as_str()))
            .count();
        let has_key = entry.api_key.as_deref().is_some_and(|s| !s.trim().is_empty());
        providers.push(json!({
            "id": id,
            "kind": entry.kind,
            "protocol": entry.protocol,
            "enabled": entry.enabled,
            "hasApiKey": has_key,
            "errorCount": err_count,
            "healthy": entry.enabled && err_count == 0,
        }));
    }
    let healthy = rt.config.provider_mode == ProviderMode::FakeEcho
        || (enabled_count > 0 && !active_backends.is_empty());
    Json(json!({
        "ok": true,
        "providerMode": rt.config.provider_mode,
        "healthy": healthy,
        "defaultProvider": cfg.default_provider_id,
        "enabledProviderCount": enabled_count,
        "activeBackendPlugins": active_backends,
        "recordedErrorCount": recent_errors.len(),
        "providers": providers,
    }))
}

fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(PEER_REQ_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("HTTP_CLIENT_INIT_FAILED: {e}"))
}

/// `GET /api/nodes/metrics`
pub async fn nodes_metrics(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let cluster = rt.store.load_cluster_state().unwrap_or_default();
    let local_metrics = collect_local_metrics_json(&rt);
    let mut nodes = vec![json!({
        "nodeId": rt.node_id,
        "local": true,
        "online": true,
        "metrics": local_metrics,
    })];
    if !cluster.peers.is_empty() {
        if let Ok(client) = build_http_client() {
            for peer in &cluster.peers {
                let peer_id = extract_peer_id(peer).unwrap_or("unknown");
                let mut fetched: Option<Value> = None;
                let mut last_err: Option<String> = None;
                for base in peer_candidate_urls(peer) {
                    let url = format!("{base}/api/system/metrics");
                    match client.get(&url).send().await {
                        Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                            Ok(val) => {
                                fetched = Some(val);
                                break;
                            }
                            Err(e) => last_err = Some(e.to_string()),
                        },
                        Ok(resp) => last_err = Some(format!("HTTP {}", resp.status().as_u16())),
                        Err(e) => last_err = Some(e.to_string()),
                    }
                }
                nodes.push(json!({
                    "nodeId": peer_id,
                    "local": false,
                    "online": fetched.is_some(),
                    "metrics": fetched,
                    "error": if fetched.is_none() { last_err } else { None },
                }));
            }
        }
    }
    Json(json!({ "ok": true, "localNodeId": rt.node_id, "nodes": nodes }))
}

fn execute_local_upgrade(rt: &MiniRuntime, confirm: bool) -> (StatusCode, Json<Value>) {
    let ota = rt.plugins.upgrade.ota_status();
    let Some(pending) = ota.pending_version.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "NO_PENDING_RELEASE", "ota": ota })),
        );
    };
    if confirm {
        return match mini_rollback::confirm_pending(&releases_dir(rt)) {
            Ok(active) => {
                rt.restarting_freeze.store(false, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "status": "confirmed",
                        "activeVersion": active,
                        "ota": rt.plugins.upgrade.ota_status(),
                    })),
                )
            }
            Err(e) => (
                StatusCode::CONFLICT,
                Json(json!({ "ok": false, "error": e, "ota": rt.plugins.upgrade.ota_status() })),
            ),
        };
    }
    let active_running = rt
        .store
        .snapshot()
        .tasks
        .values()
        .filter(|t| t.status == TaskStatus::Running && !crate::projection::is_task_archived(t))
        .count();
    rt.restarting_freeze.store(true, Ordering::SeqCst);
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "ok": true,
            "status": "pending_drain",
            "pendingVersion": pending,
            "activeRunningTasksCount": active_running,
            "ota": ota,
        })),
    )
}

async fn forward_peer_upgrade(client: &reqwest::Client, peer: &Value) -> Result<Value, String> {
    let mut last_err = "NO_PEER_ENDPOINT".to_string();
    for base in peer_candidate_urls(peer) {
        let url = format!("{base}/api/daemon/upgrade");
        match client.post(&url).json(&json!({})).send().await {
            Ok(resp) => {
                let status = resp.status();
                let code = status.as_u16();
                let body = resp.json::<Value>().await.unwrap_or_else(|_| json!({}));
                if status.is_success() {
                    return Ok(body);
                }
                last_err = format!("HTTP {code}: {body}");
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

/// `POST /api/nodes/{node_id}/upgrade`
pub async fn node_upgrade(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(node_id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    if node_id == rt.node_id || node_id == "local" {
        return execute_local_upgrade(&rt, false);
    }
    let cluster = rt.store.load_cluster_state().unwrap_or_default();
    let Some(peer) = cluster.peers.iter().find(|p| extract_peer_id(p) == Some(node_id.as_str())) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "NODE_NOT_FOUND", "nodeId": node_id })),
        );
    };
    let client = match build_http_client() {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
    };
    match forward_peer_upgrade(&client, peer).await {
        Ok(res) => (StatusCode::OK, Json(json!({ "ok": true, "nodeId": node_id, "result": res }))),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "nodeId": node_id, "error": e }))),
    }
}

/// `POST /api/nodes/upgrade-all`
pub async fn nodes_upgrade_all(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    let mut results = Vec::new();
    let (local_st, Json(local_body)) = execute_local_upgrade(&rt, false);
    results.push(json!({
        "nodeId": rt.node_id,
        "local": true,
        "ok": local_st.is_success() || local_st == StatusCode::ACCEPTED,
        "status": local_st.as_u16(),
        "result": local_body,
    }));
    let cluster = rt.store.load_cluster_state().unwrap_or_default();
    if !cluster.peers.is_empty() {
        if let Ok(client) = build_http_client() {
            for peer in &cluster.peers {
                let peer_id = extract_peer_id(peer).unwrap_or("unknown");
                match forward_peer_upgrade(&client, peer).await {
                    Ok(res) => results.push(json!({ "nodeId": peer_id, "local": false, "ok": true, "result": res })),
                    Err(e) => results.push(json!({ "nodeId": peer_id, "local": false, "ok": false, "error": e })),
                }
            }
        }
    }
    let any_ok = results.iter().any(|r| r.get("ok").and_then(Value::as_bool) == Some(true));
    let status = if any_ok { StatusCode::OK } else { StatusCode::CONFLICT };
    (status, Json(json!({ "ok": any_ok, "results": results })))
}

fn artifact_file_response(path: &Path, filename: &str) -> Response {
    match fs::read(path) {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, guess_mime(path))
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            )
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "ARTIFACT_NOT_FOUND", "file": filename })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

fn list_release_artifacts(root: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(os_rd) = fs::read_dir(root) else {
        return out;
    };
    for os_entry in os_rd.flatten() {
        let os_path = os_entry.path();
        if !os_path.is_dir() {
            continue;
        }
        let os_name = os_entry.file_name().to_string_lossy().into_owned();
        let Ok(arch_rd) = fs::read_dir(&os_path) else {
            continue;
        };
        for arch_entry in arch_rd.flatten() {
            let arch_path = arch_entry.path();
            if !arch_path.is_dir() {
                continue;
            }
            let arch_name = arch_entry.file_name().to_string_lossy().into_owned();
            let Ok(file_rd) = fs::read_dir(&arch_path) else {
                continue;
            };
            for file_entry in file_rd.flatten() {
                let fp = file_entry.path();
                if !fp.is_file() {
                    continue;
                }
                let Ok(meta) = fp.metadata() else {
                    continue;
                };
                let modified_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                out.push(json!({
                    "os": os_name,
                    "arch": arch_name,
                    "fileName": file_entry.file_name().to_string_lossy(),
                    "sizeBytes": meta.len(),
                    "modifiedAtMs": modified_ms,
                }));
            }
        }
    }
    out
}

/// `GET /api/daemon/releases/artifacts`
pub async fn daemon_releases_artifacts(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let artifacts = list_release_artifacts(&release_artifacts_root(&rt));
    Json(json!({ "ok": true, "ota": rt.plugins.upgrade.ota_status(), "artifacts": artifacts }))
}

/// `PUT /api/daemon/releases/artifacts/{os}/{arch}`
pub async fn daemon_releases_put(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath((os, arch)): AxumPath<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let (Ok(safe_os), Ok(safe_arch)) = (validate_safe_id(&os, "os"), validate_safe_id(&arch, "arch")) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "INVALID_PLATFORM_SEGMENT" })));
    };
    let raw_name = q.get("fileName").map(String::as_str).unwrap_or(DEFAULT_RELEASE_BIN_NAME);
    let Ok(safe_name) = validate_safe_id(raw_name, "fileName") else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "INVALID_FILE_NAME" })));
    };
    if body.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "EMPTY_ARTIFACT_BODY" })));
    }
    let dest = release_artifacts_root(&rt)
        .join(&safe_os)
        .join(&safe_arch)
        .join(&safe_name);
    if let Err(e) = atomic_write_bytes(&dest, &body) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })));
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "os": safe_os,
            "arch": safe_arch,
            "fileName": safe_name,
            "sizeBytes": body.len(),
            "stored": true,
        })),
    )
}

/// `GET /api/daemon/releases/download/{os}/{arch}`
pub async fn daemon_releases_download(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath((os, arch)): AxumPath<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let (Ok(safe_os), Ok(safe_arch)) = (validate_safe_id(&os, "os"), validate_safe_id(&arch, "arch")) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "INVALID_PLATFORM_SEGMENT" }))).into_response();
    };
    let raw_name = q.get("fileName").map(String::as_str).unwrap_or(DEFAULT_RELEASE_BIN_NAME);
    let Ok(safe_name) = validate_safe_id(raw_name, "fileName") else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "INVALID_FILE_NAME" }))).into_response();
    };
    let target = release_artifacts_root(&rt)
        .join(&safe_os)
        .join(&safe_arch)
        .join(&safe_name);
    artifact_file_response(&target, &safe_name)
}

/// `POST /api/daemon/update/notify`
pub async fn daemon_update_notify(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let Some(raw_version) = crate::tools::first_non_empty_str(&body, &["version", "releaseId"]) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "MISSING_VERSION" })));
    };
    let Ok(version) = validate_safe_id(raw_version, "version") else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "INVALID_VERSION" })));
    };
    let notification = json!({
        "version": version,
        "sourceUrl": body.get("sourceUrl"),
        "notes": body.get("notes"),
        "notifiedAtMs": now_ms(),
    });
    let Ok(bytes) = serde_json::to_vec_pretty(&notification) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": "SERIALIZE_FAILED" })));
    };
    if let Err(e) = atomic_write_bytes(&update_notify_path(&rt), &bytes) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })));
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "notified": true, "notification": notification, "ota": rt.plugins.upgrade.ota_status() })),
    )
}

/// `POST /api/daemon/update/pull`
pub async fn daemon_update_pull(
    State(rt): State<Arc<MiniRuntime>>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let parsed: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": format!("INVALID_JSON_BODY: {e}") }))),
        }
    };
    let notified = mini_store::read_json_optional::<Value>(&update_notify_path(&rt))
        .ok()
        .flatten();
    let version = crate::tools::first_non_empty_str(&parsed, &["version", "releaseId"])
        .map(str::to_string)
        .or_else(|| {
            notified
                .as_ref()
                .and_then(|n| n.get("version").and_then(Value::as_str))
                .map(str::to_string)
        });
    let Some(raw_version) = version.filter(|s| !s.trim().is_empty()) else {
        return (StatusCode::CONFLICT, Json(json!({ "ok": false, "error": "NO_UPDATE_AVAILABLE" })));
    };
    let Ok(version) = validate_safe_id(&raw_version, "version") else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "INVALID_VERSION" })));
    };
    let source_url = crate::tools::first_non_empty_str(&parsed, &["sourceUrl"])
        .map(str::to_string)
        .or_else(|| {
            notified
                .as_ref()
                .and_then(|n| n.get("sourceUrl").and_then(Value::as_str))
                .map(str::to_string)
        });
    let artifact_path = release_artifacts_root(&rt)
        .join(std::env::consts::OS)
        .join(std::env::consts::ARCH)
        .join(DEFAULT_RELEASE_BIN_NAME);
    if !artifact_path.is_file() {
        let Some(url) = source_url else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": "NO_RELEASE_ARTIFACT", "version": version })),
            );
        };
        let client = match build_http_client() {
            Ok(c) => c,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e }))),
        };
        let bytes = match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(b) => b,
                Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e.to_string() }))),
            },
            Ok(resp) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": format!("UPSTREAM_HTTP_{}", resp.status().as_u16()), "url": url })),
                );
            }
            Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e.to_string() }))),
        };
        if let Err(e) = atomic_write_bytes(&artifact_path, &bytes) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })));
        }
    }
    let deadline_ms = parsed
        .get("deadlineMs")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| now_ms() + 60_000);
    match rt.plugins.upgrade.stage_ota_release(&version, deadline_ms) {
        Ok(ota) => (StatusCode::OK, Json(json!({ "ok": true, "pulled": true, "version": version, "ota": ota }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))),
    }
}

/// `POST /api/daemon/upgrade`
pub async fn daemon_upgrade(
    State(rt): State<Arc<MiniRuntime>>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let confirm = if body.is_empty() {
        false
    } else {
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) => v.get("confirm").and_then(Value::as_bool).unwrap_or(false),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("INVALID_JSON_BODY: {e}") })),
                );
            }
        }
    };
    execute_local_upgrade(&rt, confirm)
}

/// `GET /updates/{file}`
pub async fn update_artifact(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    let Ok(safe_file) = validate_safe_id(&file, "file") else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "INVALID_ARTIFACT_PATH", "file": file })),
        )
            .into_response();
    };
    artifact_file_response(&updates_dir(&rt).join(&safe_file), &safe_file)
}

struct ClusterEventSpec {
    path_fn: fn(&MiniRuntime) -> PathBuf,
    id_keys: &'static [&'static str],
    id_field: &'static str,
    missing_error: &'static str,
    ts_field: &'static str,
    flag_field: &'static str,
    payload_field: &'static str,
}

const CLUSTER_ENVELOPE_SPEC: ClusterEventSpec = ClusterEventSpec {
    path_fn: cluster_envelopes_path,
    id_keys: &["kind"],
    id_field: "kind",
    missing_error: "MISSING_ENVELOPE_KIND",
    ts_field: "receivedAtMs",
    flag_field: "accepted",
    payload_field: "envelope",
};

const CLUSTER_PROVIDER_ERROR_SPEC: ClusterEventSpec = ClusterEventSpec {
    path_fn: provider_errors_path,
    id_keys: &["provider", "providerId"],
    id_field: "provider",
    missing_error: "MISSING_PROVIDER",
    ts_field: "recordedAtMs",
    flag_field: "recorded",
    payload_field: "report",
};

fn append_cluster_event(
    rt: &MiniRuntime,
    spec: &ClusterEventSpec,
    body: Value,
) -> (StatusCode, Json<Value>) {
    let Some(key_val) = crate::tools::first_non_empty_str(&body, spec.id_keys).map(str::to_string)
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": spec.missing_error })),
        );
    };
    let ts_ms = now_ms();
    let rec = json!({
        spec.ts_field: ts_ms,
        spec.id_field: key_val,
        spec.payload_field: body,
    });
    if let Err(e) = rt.store.append_jsonl_record(&(spec.path_fn)(rt), &rec) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            spec.flag_field: true,
            spec.id_field: key_val,
            spec.ts_field: ts_ms,
        })),
    )
}

/// `POST /api/cluster/envelope`
pub async fn cluster_envelope(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    append_cluster_event(&rt, &CLUSTER_ENVELOPE_SPEC, body)
}

/// `POST /api/cluster/provider-error`
pub async fn cluster_provider_error(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    append_cluster_event(&rt, &CLUSTER_PROVIDER_ERROR_SPEC, body)
}

/// `POST /api/checkpoints/backfill-three-tier`
pub async fn checkpoint_backfill(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    let task_ids = match rt.store.list_task_ids() {
        Ok(ids) => ids,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string() }))),
    };
    let mut backfilled = 0usize;
    let mut skipped_existing = 0usize;
    let mut skipped_empty = 0usize;
    for tid in &task_ids {
        if rt.store.load_latest_checkpoint(tid).ok().flatten().is_some() {
            skipped_existing += 1;
            continue;
        }
        let Ok(journal) = rt.store.read_journal(tid) else {
            skipped_empty += 1;
            continue;
        };
        if journal.records.is_empty() {
            skipped_empty += 1;
            continue;
        }
        let from_seq = journal.records.first().map(|e| e.seq);
        let to_seq = journal.records.last().map(|e| e.seq);
        let last_kind = journal.records.last().map(|e| e.kind.as_str()).unwrap_or("unknown");
        let cp = CheckpointData {
            checkpoint_id: format!("cp-backfill-{}", now_ms()),
            summary: format!("Backfilled from {} journal entries (last={last_kind})", journal.records.len()),
            detail: String::new(),
            created_at: now_rfc3339(),
            turn_count: journal.records.len() as u64,
            parent_checkpoint_id: None,
            kind: CheckpointKind::default(),
            compaction_status: CheckpointCompactionStatus::default(),
            branch_status: CheckpointBranchStatus::default(),
            journal_from_seq: from_seq,
            journal_to_seq: to_seq,
            tags: vec!["backfill".to_string()],
            compressed: None,
            recovery_state: None,
            policy_version: Some(CURRENT_POLICY_VERSION.to_string()),
            tool_schema_version: Some(CURRENT_TOOL_SCHEMA_VERSION.to_string()),
            extra: BTreeMap::new(),
        };
        if let Err(e) = rt.store.save_checkpoint(tid, &cp) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e.to_string(), "taskId": tid })));
        }
        backfilled += 1;
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "scannedTasks": task_ids.len(),
            "backfilled": backfilled,
            "skippedExisting": skipped_existing,
            "skippedEmpty": skipped_empty,
        })),
    )
}
