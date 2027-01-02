//! Plane 7 — Patrol & Timers Sidecar: `plugin-patrol`.
//!
//! Real persistent scheduler with 100% schema parity for `pending-timers.json`,
//! `patrol-jobs.json`, `patrol-silence.json`, and `runtime-settings.json`.
//! Runs a 5-second background tick loop posting due fires to
//! `${HA_GATEWAY_URL:-http://127.0.0.1:10086}/api/patrol/fire` (disabled when
//! `HA_PATROL_DISABLE_TICK=1` or in rehearsal mode).

mod runner;
mod schedule;

use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, opt_bool, opt_str, opt_u64, resolve_data_root,
    run_sidecar_server, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use runner::{
    build_schedule_from_params, deliver_fire, evaluate_and_fire_due, load_jobs, load_silence,
    load_timers, load_runtime_settings, new_job_id, new_timer_id, save_jobs, save_timers,
    spawn_background_tick_loop, FirePayload, PatrolRuntime,
};
use schedule::{compute_next_fire, format_utc_rfc3339, parse_rfc3339_utc, PatrolJob, PendingTimer};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

fn resolve_now_utc(params: &Value) -> Result<DateTime<Utc>, RpcServiceError> {
    if let Some(rfc) = opt_str(params, "nowAt") {
        return parse_rfc3339_utc(rfc).map_err(RpcServiceError::invalid_params);
    }
    if let Some(ms) = opt_u64(params, "nowMs") {
        return Utc
            .timestamp_millis_opt(ms as i64)
            .single()
            .ok_or_else(|| RpcServiceError::invalid_params("invalid `nowMs`"));
    }
    Ok(Utc::now())
}

#[derive(Clone, Copy)]
enum PatrolMethod {
    Status,
    List,
    Create,
    Update,
    Toggle,
    Delete,
    Trigger,
    Receive,
    Emit,
    TimersList,
    TimersCreate,
    TimersCancel,
    DueCheck,
}

// @table:protocols object=PatrolMethod module=plugin_patrol dir=in
const PATROL_METHOD_TABLE: &[(&str, PatrolMethod)] = &[
    ("patrol.status", PatrolMethod::Status),
    ("patrol.list", PatrolMethod::List),
    ("patrol.create", PatrolMethod::Create),
    ("patrol.update", PatrolMethod::Update),
    ("patrol.toggle", PatrolMethod::Toggle),
    ("patrol.delete", PatrolMethod::Delete),
    ("patrol.trigger_now", PatrolMethod::Trigger),
    ("patrol.trigger", PatrolMethod::Trigger),
    ("patrol.receive", PatrolMethod::Receive),
    ("patrol.emit", PatrolMethod::Emit),
    ("timers.list", PatrolMethod::TimersList),
    ("timers.create", PatrolMethod::TimersCreate),
    ("timers.cancel", PatrolMethod::TimersCancel),
    ("timers.due_check", PatrolMethod::DueCheck),
    ("patrol.tick", PatrolMethod::DueCheck),
];

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
    rt: &Arc<PatrolRuntime>,
) -> Result<Value, RpcServiceError> {
    let data_root = resolve_data_root(&params);
    let now_utc = resolve_now_utc(&params)?;
    let now_rfc = format_utc_rfc3339(now_utc);
    let hermetic = is_hermetic_mode(&params, ctx);
    let Some((_, action)) = plugin_common::find_rule(PATROL_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("patrol method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-patrol", method));
    };

    match action {
        PatrolMethod::Status => {
            let jobs = load_jobs(&data_root)?;
            let timers = load_timers(&data_root)?;
            let silence = load_silence(&data_root)?;
            let settings = load_runtime_settings(&data_root)?;
            let guard = rt
                .state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            Ok(json!({
                "ok": true,
                "plugin": "patrol",
                "pluginVersion": version,
                "gatewayUrl": rt.gateway_url,
                "rehearsalMode": ctx.rehearsal_mode,
                "tickCount": guard.ticks,
                "receivedCount": guard.received.len(),
                "emittedCount": guard.emitted.len(),
                "lastDelivery": guard.last_delivery,
                "timerCount": timers.len(),
                "jobCount": jobs.len(),
                "silenceCount": silence.len(),
                "memoryAuditTriggerMode": settings.memory_audit_trigger_mode,
                "statsTimezone": settings.stats_timezone,
                "jobs": jobs,
            }))
        }
        PatrolMethod::List => Ok(json!({ "ok": true, "jobs": load_jobs(&data_root)? })),
        PatrolMethod::Create => {
            let id = opt_str(&params, "id").map(str::to_string).unwrap_or_else(new_job_id);
            let schedule = build_schedule_from_params(&params)?;
            let mut jobs = load_jobs(&data_root)?;
            jobs.retain(|j| j.id != id);
            let job = PatrolJob {
                id: id.clone(),
                project_id: opt_str(&params, "projectId").unwrap_or("global").to_string(),
                title: opt_str(&params, "title").unwrap_or(&id).to_string(),
                description: opt_str(&params, "description").map(str::to_string),
                check_prompt: opt_str(&params, "checkPrompt")
                    .or_else(|| opt_str(&params, "prompt"))
                    .unwrap_or("")
                    .to_string(),
                schedule,
                script_round_cursor: opt_u64(&params, "scriptRoundCursor"),
                project_sweep_cursor: opt_u64(&params, "projectSweepCursor"),
                legacy_scope_triaged: opt_bool(&params, "legacyScopeTriaged"),
                inbox_address: opt_str(&params, "inboxAddress").map(str::to_string),
                deliver_to_agent_key: opt_str(&params, "deliverToAgentKey").map(str::to_string),
                runner_agent_key: opt_str(&params, "runnerAgentKey")
                    .or_else(|| opt_str(&params, "target"))
                    .map(str::to_string),
                created_by_agent: opt_str(&params, "createdByAgent").map(str::to_string),
                enabled: opt_bool(&params, "enabled").unwrap_or(true),
                created_at: Some(now_rfc.clone()),
                updated_at: Some(now_rfc),
                last_run_at: None,
                last_status: None,
                last_summary: None,
                last_task_id: None,
                last_changed_at: None,
                last_delta: None,
                playbook_path: opt_str(&params, "playbookPath").map(str::to_string),
                run_count: 0,
                check_state: params.get("checkState").cloned(),
                action_items: params.get("actionItems").cloned(),
                delta_log: params.get("deltaLog").cloned(),
                extra: BTreeMap::new(),
            };
            jobs.push(job.clone());
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "job": job, "count": jobs.len() }))
        }
        PatrolMethod::Update => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let Some(job) = jobs.iter_mut().find(|j| j.id == id) else {
                return Err(RpcServiceError::invalid_params(format!("patrol job not found: {id}")));
            };
            if let Some(title) = opt_str(&params, "title") {
                job.title = title.to_string();
            }
            if let Some(desc) = opt_str(&params, "description") {
                job.description = Some(desc.to_string());
            }
            if let Some(prompt) = opt_str(&params, "checkPrompt").or_else(|| opt_str(&params, "prompt")) {
                job.check_prompt = prompt.to_string();
            }
            if let Some(enabled) = opt_bool(&params, "enabled") {
                job.enabled = enabled;
            }
            if params.get("schedule").is_some() || params.get("intervalMs").is_some() {
                job.schedule = build_schedule_from_params(&params)?;
            }
            if let Some(runner) = opt_str(&params, "runnerAgentKey") {
                job.runner_agent_key = Some(runner.to_string());
            }
            if let Some(deliver_to) = opt_str(&params, "deliverToAgentKey") {
                job.deliver_to_agent_key = Some(deliver_to.to_string());
            }
            if let Some(cs) = params.get("checkState") {
                job.check_state = Some(cs.clone());
            }
            if let Some(ai) = params.get("actionItems") {
                job.action_items = Some(ai.clone());
            }
            if let Some(dl) = params.get("deltaLog") {
                job.delta_log = Some(dl.clone());
            }
            job.updated_at = Some(now_rfc);
            let updated = job.clone();
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "job": updated }))
        }
        PatrolMethod::Toggle => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let Some(job) = jobs.iter_mut().find(|j| j.id == id) else {
                return Err(RpcServiceError::invalid_params(format!("patrol job not found: {id}")));
            };
            job.enabled = opt_bool(&params, "enabled").unwrap_or(!job.enabled);
            job.updated_at = Some(now_rfc);
            let toggled = job.clone();
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "id": toggled.id, "enabled": toggled.enabled, "job": toggled }))
        }
        PatrolMethod::Delete => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let before = jobs.len();
            jobs.retain(|j| j.id != id);
            save_jobs(&data_root, &jobs)?;
            Ok(json!({ "ok": true, "deleted": before != jobs.len(), "id": id }))
        }
        PatrolMethod::Trigger => {
            let id = opt_str(&params, "id")
                .ok_or_else(|| RpcServiceError::invalid_params("missing `id`"))?;
            let mut jobs = load_jobs(&data_root)?;
            let Some(job) = jobs.iter_mut().find(|j| j.id == id) else {
                return Err(RpcServiceError::invalid_params(format!("patrol job not found: {id}")));
            };
            let holder = job
                .runner_agent_key
                .clone()
                .or_else(|| job.deliver_to_agent_key.clone())
                .unwrap_or_else(|| format!("{}:explicit", job.project_id));
            let next_count = job.run_count + 1;
            let payload = FirePayload {
                kind: "patrol_job".to_string(),
                id: job.id.clone(),
                idempotency_key: format!("patrol_job:{}:manual:{now_rfc}", job.id),
                holder_agent: holder,
                project_id: job.project_id.clone(),
                title: job.title.clone(),
                prompt: job.check_prompt.clone(),
                scheduled_fire_at: now_rfc.clone(),
                fired_at: now_rfc.clone(),
                fire_count: next_count,
            };
            let deliver = opt_bool(&params, "deliver").unwrap_or(!hermetic);
            let http_status = if deliver {
                Some(deliver_fire(rt, &payload).await?.0)
            } else {
                None
            };
            job.run_count = next_count;
            job.last_run_at = Some(now_rfc.clone());
            job.updated_at = Some(now_rfc);
            job.last_status = Some("triggered".to_string());
            let triggered = job.clone();
            save_jobs(&data_root, &jobs)?;
            let ev = {
                let mut guard = rt
                    .state
                    .lock()
                    .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
                guard.emitted.push_event("patrol.triggered", json!({ "payload": payload, "httpStatus": http_status }))
            };
            Ok(json!({ "ok": true, "job": triggered, "fire": payload, "httpStatus": http_status, "event": ev }))
        }
        PatrolMethod::Receive => {
            let source = opt_str(&params, "source").unwrap_or("kernel");
            let topic = opt_str(&params, "topic").unwrap_or("generic");
            let mut guard = rt
                .state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let item = guard.received.push_event(
                "patrol.received",
                json!({ "source": source, "topic": topic, "payload": params }),
            );
            Ok(json!({ "ok": true, "accepted": true, "item": item, "receivedCount": guard.received.len() }))
        }
        PatrolMethod::Emit => {
            let target = opt_str(&params, "target").unwrap_or("explicit");
            let event = opt_str(&params, "event").unwrap_or("patrol.notice");
            let mut guard = rt
                .state
                .lock()
                .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let item = guard
                .emitted
                .push_event(event, json!({ "target": target, "payload": params }));
            Ok(json!({ "ok": true, "emitted": item, "emittedCount": guard.emitted.len() }))
        }
        PatrolMethod::TimersList => Ok(json!({ "ok": true, "timers": load_timers(&data_root)? })),
        PatrolMethod::TimersCreate => {
            let timer_id = opt_str(&params, "timerId")
                .or_else(|| opt_str(&params, "id"))
                .map(str::to_string)
                .unwrap_or_else(new_timer_id);
            let schedule = build_schedule_from_params(&params)?;
            let recurring = opt_bool(&params, "recurring").unwrap_or(schedule.is_some());
            let (fire_at_dt, delay_secs) = if let Some(explicit_fire) =
                opt_str(&params, "fireAt").filter(|s| !s.trim().is_empty())
            {
                let dt = parse_rfc3339_utc(explicit_fire).map_err(RpcServiceError::invalid_params)?;
                let delay = (dt - now_utc).num_seconds().max(0) as u64;
                (dt, opt_u64(&params, "delaySecs").filter(|v| *v > 0).unwrap_or(delay))
            } else if let Some(ref sched) = schedule {
                let dt = compute_next_fire(sched, now_utc).map_err(RpcServiceError::invalid_params)?;
                let delay = (dt - now_utc).num_seconds().max(0) as u64;
                (dt, opt_u64(&params, "delaySecs").filter(|v| *v > 0).unwrap_or(delay))
            } else {
                let delay = opt_u64(&params, "delaySecs")
                    .filter(|v| *v > 0)
                    .or_else(|| {
                        opt_u64(&params, "delayMs")
                            .filter(|v| *v > 0)
                            .map(|ms| ms.div_ceil(1000))
                    })
                    .unwrap_or(60);
                (now_utc + ChronoDuration::seconds(delay as i64), delay)
            };
            let timer = PendingTimer {
                timer_id: timer_id.clone(),
                holder_agent: opt_str(&params, "holderAgent")
                    .unwrap_or("global:ceo")
                    .to_string(),
                project_id: opt_str(&params, "projectId").unwrap_or("global").to_string(),
                title: opt_str(&params, "title").map(str::to_string),
                delay_secs,
                reason: opt_str(&params, "reason").unwrap_or("").to_string(),
                fire_at: format_utc_rfc3339(fire_at_dt),
                recurring,
                schedule,
                fire_count: 0,
                last_fired_at: None,
                extra: BTreeMap::new(),
            };
            let mut timers = load_timers(&data_root)?;
            timers.retain(|t| t.timer_id != timer_id);
            timers.push(timer.clone());
            save_timers(&data_root, &timers)?;
            Ok(json!({ "ok": true, "timer": timer, "count": timers.len() }))
        }
        PatrolMethod::TimersCancel => {
            let timer_id = opt_str(&params, "timerId")
                .or_else(|| opt_str(&params, "id"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `timerId`"))?;
            let mut timers = load_timers(&data_root)?;
            let before = timers.len();
            timers.retain(|t| t.timer_id != timer_id);
            save_timers(&data_root, &timers)?;
            Ok(json!({ "ok": true, "cancelled": before != timers.len(), "timerId": timer_id }))
        }
        PatrolMethod::DueCheck => {
            let deliver = opt_bool(&params, "deliver").unwrap_or(!hermetic);
            let dry_run = opt_bool(&params, "dryRun").unwrap_or(false);
            let outcome = evaluate_and_fire_due(rt, &data_root, now_utc, deliver, dry_run).await?;
            Ok(json!({
                "ok": outcome.errors.is_empty(),
                "tick": outcome.tick,
                "fired": outcome.fired.len(),
                "firedItems": outcome.fired,
                "skippedSilenced": outcome.skipped_silenced,
                "errors": outcome.errors,
            }))
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-patrol",
        "0.2.0",
        PluginKind::Patrol,
        PluginRiskTier::Low,
        vec![
            "patrol.status", "patrol.list", "patrol.create", "patrol.update",
            "patrol.toggle", "patrol.trigger_now", "timers.list", "timers.create",
            "timers.cancel", "timers.due_check", "patrol.receive", "patrol.emit",
        ],
        vec![
            "patrol.status", "patrol.list", "patrol.create", "patrol.update",
            "patrol.toggle", "patrol.trigger_now", "patrol.trigger", "patrol.delete",
            "patrol.receive", "patrol.emit", "patrol.tick",
            "timers.list", "timers.create", "timers.cancel", "timers.due_check",
        ],
    );
    let version = meta.version.clone();
    let rt = PatrolRuntime::from_env()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.message))?;
    let default_data_root = resolve_data_root(&json!({}));
    spawn_background_tick_loop(Arc::clone(&rt), default_data_root);
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        let runtime = Arc::clone(&rt);
        Box::pin(async move { handle_method(method, params, ctx, &ver, &runtime).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::{memory_audit_due_date, RuntimeSettings, ScheduleSpec};
    use plugin_common::DrainController;
    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_tmp(label: &str) -> PathBuf {
        let dir = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-patrol-{label}-{}",
            std::process::id()
        ));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("cleanup stale tmp");
        }
        std::fs::create_dir_all(&dir).expect("create tmp");
        dir
    }

    fn base_sched(kind: &str) -> ScheduleSpec {
        ScheduleSpec {
            kind: kind.to_string(),
            time_of_day: None,
            timezone: None,
            weekdays: None,
            interval_minutes: None,
            interval_secs: None,
            interval_ms: None,
            cron: None,
            at: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn schedule_daily_shanghai_rollover_interval_once_and_cron() {
        let mut daily = base_sched("daily");
        daily.time_of_day = Some("19:00".to_string());
        daily.timezone = Some("Asia/Shanghai".to_string());
        let before = parse_rfc3339_utc("2027-01-01T10:59:00Z").expect("valid");
        assert_eq!(format_utc_rfc3339(compute_next_fire(&daily, before).expect("next")), "2027-01-01T11:00:00Z");
        let at_exact = parse_rfc3339_utc("2027-01-01T11:00:00Z").expect("valid");
        assert_eq!(format_utc_rfc3339(compute_next_fire(&daily, at_exact).expect("rollover")), "2027-01-02T11:00:00Z");

        let mut interval = base_sched("interval");
        interval.timezone = Some("Asia/Shanghai".to_string());
        interval.interval_minutes = Some(30);
        assert_eq!(format_utc_rfc3339(compute_next_fire(&interval, at_exact).expect("interval")), "2027-01-01T11:30:00Z");

        let mut once = base_sched("once");
        once.at = Some("2027-02-01T08:00:00Z".to_string());
        assert_eq!(format_utc_rfc3339(compute_next_fire(&once, at_exact).expect("once")), "2027-02-01T08:00:00Z");

        let mut cron = base_sched("cron");
        cron.timezone = Some("Asia/Shanghai".to_string());
        cron.cron = Some("0 7 * * 1-5".to_string());
        // 2027-01-02 is Saturday; next Mon-Fri 07:00 CST (+08:00) is Monday 2027-01-04 07:00 CST = 2027-01-03T23:00:00Z
        let sat = parse_rfc3339_utc("2027-01-02T00:00:00Z").expect("valid");
        assert_eq!(format_utc_rfc3339(compute_next_fire(&cron, sat).expect("cron")), "2027-01-03T23:00:00Z");

        let settings = RuntimeSettings {
            memory_audit_trigger_mode: Some("daily".to_string()),
            stats_timezone: Some("Asia/Shanghai".to_string()),
            extra: BTreeMap::new(),
        };
        // 2027-01-01T16:30:00Z is 2027-01-02 00:30 CST -> rolls to 2027-01-02.
        let cst_midnight_plus = parse_rfc3339_utc("2027-01-01T16:30:00Z").expect("valid");
        assert_eq!(
            memory_audit_due_date(&settings, Some("2027-01-01"), cst_midnight_plus).as_deref(),
            Some("2027-01-02")
        );
        assert_eq!(
            memory_audit_due_date(&settings, Some("2027-01-02"), cst_midnight_plus),
            None
        );
    }

    #[tokio::test]
    async fn due_check_delivers_mock_http_and_advances_recurring() {
        let tmp = test_tmp("mock-http");
        std::fs::write(
            tmp.join("runtime-settings.json"),
            r#"{"memoryAuditTriggerMode":"daily","statsTimezone":"Asia/Shanghai"}"#,
        )
        .expect("write runtime settings");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut received_bodies = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.expect("read");
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                let (_, body) = raw.split_once("\r\n\r\n").unwrap_or(("", ""));
                received_bodies.push(serde_json::from_str::<Value>(body).expect("valid fire json"));
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";
                stream.write_all(resp.as_bytes()).await.expect("write resp");
                stream.flush().await.expect("flush");
            }
            received_bodies
        });

        let rt = PatrolRuntime::new(format!("http://{addr}"), None).expect("rt");
        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };

        handle_method(
            "timers.create",
            json!({
                "dataRoot": tmp.display().to_string(),
                "timerId": "tmr-test1",
                "holderAgent": "global:ceo",
                "projectId": "global",
                "title": "Evening Brief",
                "reason": "Collect evening news",
                "fireAt": "2027-01-01T11:00:00Z",
                "recurring": true,
                "schedule": { "kind": "daily", "timeOfDay": "19:00", "timezone": "Asia/Shanghai" }
            }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("timers.create");

        handle_method(
            "patrol.create",
            json!({
                "dataRoot": tmp.display().to_string(),
                "id": "pjob-test1",
                "projectId": "global",
                "title": "Morning Sweep",
                "checkPrompt": "Check status",
                "schedule": { "kind": "interval", "intervalMinutes": 10, "timezone": "Asia/Shanghai" },
                "nowAt": "2027-01-01T10:40:00Z"
            }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("patrol.create");

        let due = handle_method(
            "timers.due_check",
            json!({
                "dataRoot": tmp.display().to_string(),
                "nowAt": "2027-01-01T11:00:05Z",
                "deliver": true
            }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("due_check");
        assert_eq!(due["fired"].as_u64(), Some(3));
        assert_eq!(due["errors"].as_array().map(Vec::len), Some(0));

        let bodies = server.await.expect("server join");
        let kinds: Vec<&str> = bodies
            .iter()
            .filter_map(|v| v.get("kind").and_then(Value::as_str))
            .collect();
        assert!(kinds.contains(&"timer"));
        assert!(kinds.contains(&"patrol_job"));
        assert!(kinds.contains(&"memory_audit"));

        let timers = handle_method(
            "timers.list",
            json!({ "dataRoot": tmp.display().to_string() }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("timers.list");
        assert_eq!(timers["timers"][0]["fireAt"].as_str(), Some("2027-01-02T11:00:00Z"));
        assert_eq!(timers["timers"][0]["fireCount"].as_u64(), Some(1));

        let toggled = handle_method(
            "patrol.toggle",
            json!({ "dataRoot": tmp.display().to_string(), "id": "pjob-test1" }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("toggle");
        assert_eq!(toggled["enabled"].as_bool(), Some(false));

        let cancelled = handle_method(
            "timers.cancel",
            json!({ "dataRoot": tmp.display().to_string(), "timerId": "tmr-test1" }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("cancel");
        assert_eq!(cancelled["cancelled"].as_bool(), Some(true));

        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }

    #[tokio::test]
    async fn timers_create_supports_delay_ms_and_ignores_empty_fire_at() {
        let tmp = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "patrol-delay-ms-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let rt = PatrolRuntime::new("http://127.0.0.1:9".to_string(), None).expect("rt");
        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };

        let created = handle_method(
            "timers.create",
            json!({
                "dataRoot": tmp.display().to_string(),
                "timerId": "tmr-delay-ms",
                "nowAt": "2027-01-01T11:00:00Z",
                "fireAt": "",
                "delayMs": 120000,
                "reason": "check progress"
            }),
            &ctx,
            "0.2.0",
            &rt,
        )
        .await
        .expect("timers.create delayMs");
        assert_eq!(created["timer"]["delaySecs"].as_u64(), Some(120));
        assert_eq!(created["timer"]["fireAt"].as_str(), Some("2027-01-01T11:02:00Z"));
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
