//! Legacy REST shortcut routes, plugin callbacks (`qqbot`, `patrol/fire`),
//! and Codex OAuth provider op forwarding (`plugin-http-llm`).

use crate::http::handlers_plugins::forward_plugin;
use crate::http::op_query;
use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_rfc3339};
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::Json;
use mini_config::{TaskSnapshot, ToolIdempotencyRecord};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

async fn forward_resource_op(
    rt: Arc<MiniRuntime>,
    resource: &'static str,
    id: String,
    op_name: &'static str,
    body: Option<Value>,
) -> (StatusCode, Json<Value>) {
    let mut payload = body.unwrap_or_else(|| json!({}));
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("op".to_string(), json!(op_name));
    }
    op_query::handle_op(
        State(rt),
        AxumPath((resource.to_string(), id)),
        Json(payload),
    )
    .await
}

pub async fn task_close(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "task", id, "task.close", body.map(|Json(v)| v)).await
}

pub async fn task_reopen(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "task", id, "task.reopen", body.map(|Json(v)| v)).await
}

pub async fn task_resume(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "task", id, "task.resume", body.map(|Json(v)| v)).await
}

pub async fn task_stop(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "task", id, "task.stop", body.map(|Json(v)| v)).await
}

pub async fn task_audit_post(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "task", id, "task.audit", body.map(|Json(v)| v)).await
}

pub async fn task_approval_post(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "task", id, "task.approve", body.map(|Json(v)| v)).await
}

fn task_json_projection(
    rt: &MiniRuntime,
    id: &str,
    build: impl FnOnce(TaskSnapshot) -> Value,
) -> (StatusCode, Json<Value>) {
    let Some(task) = rt.store.snapshot().tasks.get(id).cloned() else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "TASK_NOT_FOUND", "taskId": id })),
        );
    };
    (StatusCode::OK, Json(build(task)))
}

pub async fn task_audit_get(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    task_json_projection(&rt, &id, |task| {
        json!({
            "ok": true,
            "taskId": task.task_id,
            "status": task.status,
            "stage": task.stage,
            "reviewReceipts": task.review_receipts,
            "audit": task.extra.get("audit").cloned().unwrap_or(Value::Null),
        })
    })
}

pub async fn task_approval_audit_get(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    task_json_projection(&rt, &id, |task| {
        json!({
            "ok": true,
            "taskId": task.task_id,
            "pendingApproval": task.pending_approval,
            "pendingAsk": task.pending_ask,
            "approvalAudit": task.extra.get("approvalAudit").cloned().unwrap_or_else(|| json!([])),
        })
    })
}

pub async fn bug_reopen(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "bug", id, "bug.reopen", body.map(|Json(v)| v)).await
}

pub async fn bug_update(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    forward_resource_op(rt, "bug", id, "bug.update", body.map(|Json(v)| v)).await
}

pub async fn approval_matrix(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    let decl = rt.declarative.snapshot();
    let matrix = json!([
        { "action": "host_destructive_command", "enforcement": "hard_block", "requiresHuman": false },
        { "action": "sensitive_credential_path", "enforcement": "hard_block", "requiresHuman": false },
        { "action": "plugin_gate2_promote", "enforcement": "human_ui_only", "requiresHuman": true },
        { "action": "ask_user_wait", "enforcement": "passive_hitl", "requiresHuman": true },
        { "action": "workflow_acceptance", "enforcement": "soft_guidance", "requiresHuman": false }
    ]);
    Json(json!({
        "ok": true,
        "policyVersion": mini_config::CURRENT_POLICY_VERSION,
        "declarativeRevision": decl.revision,
        "matrix": matrix,
    }))
}

pub async fn qqbot_status(State(rt): State<Arc<MiniRuntime>>) -> (StatusCode, Json<Value>) {
    forward_plugin(&rt, "plugin-qqbot", "qqbot.status", json!({})).await
}

fn list_json_array_response(
    rt: &MiniRuntime,
    filename: &str,
    primary_key: &str,
    alias_key: &str,
) -> Json<Value> {
    let items = crate::http::legacy_compat::read_json_array_file(&rt.data_root().join(filename));
    Json(json!({ "ok": true, primary_key: items.clone(), alias_key: items }))
}

pub async fn list_timers(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    list_json_array_response(&rt, "pending-timers.json", "timers", "pendingTimers")
}

pub async fn list_patrol_jobs(State(rt): State<Arc<MiniRuntime>>) -> Json<Value> {
    list_json_array_response(&rt, "patrol-jobs.json", "jobs", "patrolJobs")
}

pub async fn op_qqbot(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let raw_op = body.get("op").and_then(Value::as_str).unwrap_or(&id).trim();
    let method = if raw_op.starts_with("qqbot.") {
        raw_op.to_string()
    } else {
        format!("qqbot.{raw_op}")
    };
    let mut params = body.clone();
    if let Some(obj) = params.as_object_mut() {
        obj.entry("id".to_string()).or_insert_with(|| json!(id));
    }
    forward_plugin(&rt, "plugin-qqbot", &method, params).await
}

fn map_codex_oauth_method(op: &str) -> Option<&'static str> {
    match op {
        "codex_oauth_import" | "provider.codex_oauth_import" => Some("oauth.import_local"),
        "codex_oauth_disconnect" | "provider.codex_oauth_disconnect" => Some("oauth.disconnect"),
        "codex_oauth_status" | "provider.codex_oauth_status" => Some("oauth.status"),
        "codex_oauth_refresh" | "provider.codex_oauth_refresh" => Some("oauth.refresh"),
        _ => None,
    }
}

pub async fn op_provider(
    State(rt): State<Arc<MiniRuntime>>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let raw_op = body.get("op").and_then(Value::as_str).unwrap_or("").trim();
    if let Some(method) = map_codex_oauth_method(raw_op) {
        let mut params = body.clone();
        if let Some(obj) = params.as_object_mut() {
            obj.entry("providerId".to_string())
                .or_insert_with(|| json!(id));
        }
        return forward_plugin(&rt, "plugin-http-llm", method, params).await;
    }
    op_query::handle_op(
        State(rt),
        AxumPath(("provider".to_string(), id)),
        Json(body),
    )
    .await
}

/// `POST /api/patrol/fire` — receives due timer/patrol/memory_audit fires from `plugin-patrol`
/// and enqueues an idempotent task for `holderAgent`/`projectId`.
pub async fn patrol_fire(
    State(rt): State<Arc<MiniRuntime>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("patrol_job");
    let fire_id = body
        .get("id")
        .or_else(|| body.get("timerId"))
        .or_else(|| body.get("jobId"))
        .and_then(Value::as_str)
        .unwrap_or("patrol-fire");
    let scheduled_at = body
        .get("scheduledFireAt")
        .or_else(|| body.get("firedAt"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let idempotency_key = body
        .get("idempotencyKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("patrol:{kind}:{fire_id}:{scheduled_at}"));

    if let Ok(Some(prev)) = rt.store.find_tool_idempotency(&idempotency_key) {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "deduplicated": true,
                "idempotencyKey": idempotency_key,
                "taskId": prev.task_id,
                "previousOutcome": prev.outcome,
            })),
        );
    }

    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned);
    let holder = body
        .get("holderAgent")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| project_id.as_deref().map(|p| format!("{p}:explicit")))
        .or_else(|| Some("global:ceo".to_string()));
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fire_id)
        .to_string();
    let prompt = body
        .get("prompt")
        .or_else(|| body.get("reason"))
        .or_else(|| body.get("directive"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&title)
        .to_string();

    let mut task = match rt.create_task(title, prompt, project_id, holder) {
        Ok(t) => t,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    task.extra.insert("patrolFireKind".to_string(), json!(kind));
    task.extra.insert("patrolFireId".to_string(), json!(fire_id));
    task.extra
        .insert("idempotencyKey".to_string(), json!(idempotency_key));
    if let Err(err) = rt.upsert_task(task.clone()) {
        log_warn("patrol_fire upsert task metadata", err);
    }

    let ts = now_rfc3339();
    if let Err(err) = rt.store.record_tool_idempotency(&ToolIdempotencyRecord {
        tool_call_id: idempotency_key.clone(),
        task_id: task.task_id.clone(),
        tool_name: "patrol.fire".to_string(),
        status: "queued".to_string(),
        outcome: Some(json!({ "taskId": task.task_id, "kind": kind, "id": fire_id })),
        created_at: ts.clone(),
        updated_at: ts,
        extra: BTreeMap::new(),
    }) {
        log_warn("record patrol.fire idempotency", err);
    }

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "deduplicated": false,
            "idempotencyKey": idempotency_key,
            "taskId": task.task_id,
            "kind": kind,
            "id": fire_id,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;
    use crate::util::now_ms;
    use std::path::PathBuf;

    async fn test_rt(tag: &str) -> (Arc<MiniRuntime>, PathBuf) {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-compat-{tag}-{}", now_ms()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut cfg = MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = ProviderMode::FakeEcho;
        let rt = MiniRuntime::boot(cfg).await.expect("boot");
        (rt, dir)
    }

    #[tokio::test]
    async fn patrol_fire_creates_task_and_deduplicates_repeat_key() {
        let (rt, dir) = test_rt("patrol-fire").await;
        let body = json!({
            "kind": "memory_audit",
            "id": "memory-audit-2027-01-01",
            "idempotencyKey": "memory_audit:memory-audit-2027-01-01:2027-01-01T02:00:00+08:00",
            "holderAgent": "global:memory",
            "projectId": "global",
            "title": "Daily Memory Audit",
            "prompt": "Audit episodic logs.",
            "scheduledFireAt": "2027-01-01T02:00:00+08:00",
            "firedAt": "2027-01-01T02:00:01+08:00",
            "fireCount": 1
        });
        let (s1, Json(r1)) = patrol_fire(State(Arc::clone(&rt)), Json(body.clone())).await;
        assert_eq!(s1, StatusCode::OK);
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["deduplicated"], false);
        let tid = r1["taskId"].as_str().expect("taskId").to_string();

        let (s2, Json(r2)) = patrol_fire(State(Arc::clone(&rt)), Json(body)).await;
        assert_eq!(s2, StatusCode::OK);
        assert_eq!(r2["deduplicated"], true);
        assert_eq!(r2["taskId"], tid);

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[tokio::test]
    async fn approval_matrix_and_codex_oauth_mapping_work() {
        let (rt, dir) = test_rt("matrix").await;
        let Json(m) = approval_matrix(State(Arc::clone(&rt))).await;
        assert_eq!(m["ok"], true);
        assert!(m["matrix"].as_array().is_some_and(|a| a.len() >= 4));
        assert_eq!(map_codex_oauth_method("codex_oauth_import"), Some("oauth.import_local"));
        assert_eq!(map_codex_oauth_method("codex_oauth_disconnect"), Some("oauth.disconnect"));
        assert_eq!(map_codex_oauth_method("codex_oauth_status"), Some("oauth.status"));
        assert_eq!(map_codex_oauth_method("codex_oauth_refresh"), Some("oauth.refresh"));
        assert_eq!(map_codex_oauth_method("update"), None);

        // Without plugin-http-llm loaded, Codex OAuth op returns 503 PLUGIN_UNAVAILABLE.
        let (st, Json(resp)) = op_provider(
            State(Arc::clone(&rt)),
            AxumPath("codex-main".into()),
            Json(json!({ "op": "codex_oauth_status" })),
        )
        .await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp["error"], "PLUGIN_UNAVAILABLE");

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }
}
