//! Plane 7 — Patrol / Scheduled Jobs Sidecar: `plugin-patrol`.
//!
//! Persists jobs in `<data_root>/patrol-jobs.json`, supports CRUD (`list`/`create`/`update`/`delete`),
//! manual `patrol.trigger`, interval due-job evaluation in `patrol.tick`, and bounded signal rings.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    atomic_write_json_file, build_meta, now_ms, opt_bool, opt_str, opt_u64,
    read_json_array_or_field, resolve_data_root, run_sidecar_server, BoundedRing, FnSidecarService,
    RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct PatrolState {
    ticks: u64,
    received: BoundedRing,
    emitted: BoundedRing,
}

impl Default for PatrolState {
    fn default() -> Self {
        Self {
            ticks: 0,
            received: BoundedRing::new(64),
            emitted: BoundedRing::new(64),
        }
    }
}

fn jobs_path(data_root: &Path) -> PathBuf {
    data_root.join("patrol-jobs.json")
}

fn load_jobs(data_root: &Path) -> Result<Vec<Value>, RpcServiceError> {
    read_json_array_or_field(&jobs_path(data_root), "jobs")
}

fn save_jobs(data_root: &Path, jobs: &[Value]) -> Result<(), RpcServiceError> {
    atomic_write_json_file(&jobs_path(data_root), &jobs)
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
    state: &Arc<Mutex<PatrolState>>,
) -> Result<Value, RpcServiceError> {
    let data_root = resolve_data_root(&params);
    let now = opt_u64(&params, "nowMs").unwrap_or_else(now_ms);

    match method {
        "patrol.status" => {
            let jobs = load_jobs(&data_root)?;
            let guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            Ok(json!({
                "ok": true,
                "plugin": "patrol",
                "pluginVersion": version,
                "rehearsalMode": ctx.rehearsal_mode,
                "tickCount": guard.ticks,
                "receivedCount": guard.received.len(),
                "emittedCount": guard.emitted.len(),
                "jobs": jobs,
            }))
        }
        "patrol.list" => Ok(json!({ "ok": true, "jobs": load_jobs(&data_root)? })),
        "patrol.create" => {
            let id = opt_str(&params, "id").ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            jobs.retain(|j| j.get("id").and_then(Value::as_str) != Some(id));
            let job = json!({
                "id": id,
                "intervalMs": opt_u64(&params, "intervalMs").unwrap_or(60_000),
                "enabled": opt_bool(&params, "enabled").unwrap_or(true),
                "target": opt_str(&params, "target").unwrap_or("explicit"),
                "prompt": opt_str(&params, "prompt").unwrap_or(""),
                "lastRunAtMs": 0,
                "createdAtMs": now,
            });
            jobs.push(job.clone());
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "job": job, "count": jobs.len() }))
        }
        "patrol.update" => {
            let id = opt_str(&params, "id").ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let Some(job) = jobs.iter_mut().find(|j| j.get("id").and_then(Value::as_str) == Some(id)) else {
                return Err(RpcServiceError::invalid_params(format!("patrol job not found: {id}")));
            };
            if let Some(iv) = opt_u64(&params, "intervalMs") {
                job["intervalMs"] = json!(iv);
            }
            if let Some(en) = opt_bool(&params, "enabled") {
                job["enabled"] = json!(en);
            }
            if let Some(pr) = opt_str(&params, "prompt") {
                job["prompt"] = json!(pr);
            }
            let updated = job.clone();
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "job": updated }))
        }
        "patrol.delete" => {
            let id = opt_str(&params, "id").ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let before = jobs.len();
            jobs.retain(|j| j.get("id").and_then(Value::as_str) != Some(id));
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "deleted": before != jobs.len(), "id": id }))
        }
        "patrol.trigger" => {
            let id = opt_str(&params, "id").ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let Some(job) = jobs.iter_mut().find(|j| j.get("id").and_then(Value::as_str) == Some(id)) else {
                return Err(RpcServiceError::invalid_params(format!("patrol job not found: {id}")));
            };
            job["lastRunAtMs"] = json!(now);
            let triggered = job.clone();
            save_jobs(&data_root, &jobs)?;
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard.emitted.push_event("patrol.triggered", triggered.clone());
            Ok(json!({ "ok": true, "job": triggered, "event": ev }))
        }
        "patrol.receive" => {
            let source = opt_str(&params, "source").unwrap_or("kernel");
            let topic = opt_str(&params, "topic").unwrap_or("generic");
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let item = guard.received.push_event("patrol.received", json!({ "source": source, "topic": topic, "payload": params }));
            Ok(json!({ "ok": true, "accepted": true, "item": item, "receivedCount": guard.received.len() }))
        }
        "patrol.emit" => {
            let target = opt_str(&params, "target").unwrap_or("explicit");
            let event = opt_str(&params, "event").unwrap_or("patrol.notice");
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let item = guard.emitted.push_event(event, json!({ "target": target, "payload": params }));
            Ok(json!({ "ok": true, "emitted": item, "emittedCount": guard.emitted.len() }))
        }
        "patrol.tick" => {
            let mut jobs = load_jobs(&data_root)?;
            let mut fired_jobs = Vec::new();
            for job in &mut jobs {
                let enabled = job.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let interval_ms = job.get("intervalMs").and_then(Value::as_u64).unwrap_or(60_000);
                let last_run = job.get("lastRunAtMs").and_then(Value::as_u64).unwrap_or(0);
                if enabled && now.saturating_sub(last_run) >= interval_ms {
                    job["lastRunAtMs"] = json!(now);
                    fired_jobs.push(job.clone());
                }
            }
            if !fired_jobs.is_empty() {
                save_jobs(&data_root, &jobs)?;
            }
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            guard.ticks += 1;
            for fj in &fired_jobs {
                guard.emitted.push_event("patrol.job_due", fj.clone());
            }
            Ok(json!({
                "ok": true,
                "tick": guard.ticks,
                "inspectedSignals": guard.received.len(),
                "fired": fired_jobs.len(),
                "firedJobs": fired_jobs,
            }))
        }
        other => Err(RpcServiceError::method_not_found("plugin-patrol", other)),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-patrol",
        "0.1.0",
        PluginKind::Patrol,
        PluginRiskTier::Low,
        vec!["patrol.status", "patrol.list", "patrol.create", "patrol.tick", "patrol.receive", "patrol.emit"],
        vec![
            "patrol.status", "patrol.list", "patrol.create", "patrol.update",
            "patrol.delete", "patrol.trigger", "patrol.receive", "patrol.emit", "patrol.tick",
        ],
    );
    let version = meta.version.clone();
    let state = Arc::new(Mutex::new(PatrolState::default()));
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        let st = Arc::clone(&state);
        Box::pin(async move { handle_method(method, params, ctx, &ver, &st).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::DrainController;

    #[tokio::test]
    async fn patrol_persisted_crud_and_due_tick() {
        let tmp = PathBuf::from(format!("/Volumes/extension/tmp/humanagent/plugin-patrol-test-{}", std::process::id()));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("cleanup stale tmp");
        }
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let state = Arc::new(Mutex::new(PatrolState::default()));

        handle_method(
            "patrol.create",
            json!({ "dataRoot": tmp.display().to_string(), "id": "sweep", "intervalMs": 1000, "nowMs": 1000 }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("create");

        let tick1 = handle_method(
            "patrol.tick",
            json!({ "dataRoot": tmp.display().to_string(), "nowMs": 2000 }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("tick1");
        assert_eq!(tick1["fired"].as_u64(), Some(1));

        let tick2 = handle_method(
            "patrol.tick",
            json!({ "dataRoot": tmp.display().to_string(), "nowMs": 2500 }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("tick2");
        assert_eq!(tick2["fired"].as_u64(), Some(0));

        handle_method(
            "patrol.delete",
            json!({ "dataRoot": tmp.display().to_string(), "id": "sweep" }),
            &ctx,
            "0.1.0",
            &state,
        ).await.expect("delete");
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
