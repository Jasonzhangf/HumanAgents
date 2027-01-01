//! Persistence, due-fire evaluation, HTTP callback delivery, and background tick loop for `plugin-patrol`.

use crate::schedule::{
    compute_next_fire, format_utc_rfc3339, is_silenced, memory_audit_due_date, parse_rfc3339_utc,
    PatrolJob, PatrolSilenceEntry, PendingTimer, RuntimeSettings, ScheduleSpec,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use plugin_common::{atomic_write_json_file, read_json_file_or_default, BoundedRing, RpcServiceError};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

pub const DEFAULT_GATEWAY_URL: &str = "http://127.0.0.1:10086";
pub const TICK_INTERVAL_SECS: u64 = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryAuditState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_audit_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<String>,
    #[serde(default)]
    pub fire_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FirePayload {
    pub kind: String,
    pub id: String,
    pub idempotency_key: String,
    pub holder_agent: String,
    pub project_id: String,
    pub title: String,
    pub prompt: String,
    pub scheduled_fire_at: String,
    pub fired_at: String,
    pub fire_count: u64,
}

pub struct PatrolState {
    pub ticks: u64,
    pub received: BoundedRing,
    pub emitted: BoundedRing,
    pub last_delivery: Option<Value>,
}

impl Default for PatrolState {
    fn default() -> Self {
        Self {
            ticks: 0,
            received: BoundedRing::new(64),
            emitted: BoundedRing::new(64),
            last_delivery: None,
        }
    }
}

pub struct PatrolRuntime {
    pub state: Arc<Mutex<PatrolState>>,
    pub client: Client,
    pub gateway_url: String,
    pub fire_token: Option<String>,
}

impl PatrolRuntime {
    pub fn from_env() -> Result<Arc<Self>, RpcServiceError> {
        let gateway_url = std::env::var("HA_GATEWAY_URL")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_GATEWAY_URL.to_string());
        let fire_token = std::env::var("HA_PATROL_FIRE_TOKEN")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Self::new(gateway_url, fire_token)
    }

    pub fn new(gateway_url: String, fire_token: Option<String>) -> Result<Arc<Self>, RpcServiceError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| RpcServiceError::internal(format!("reqwest client init failed: {e}")))?;
        Ok(Arc::new(Self {
            state: Arc::new(Mutex::new(PatrolState::default())),
            client,
            gateway_url: gateway_url.trim_end_matches('/').to_string(),
            fire_token,
        }))
    }
}

pub fn timers_path(data_root: &Path) -> PathBuf {
    data_root.join("pending-timers.json")
}

pub fn jobs_path(data_root: &Path) -> PathBuf {
    data_root.join("patrol-jobs.json")
}

pub fn silence_path(data_root: &Path) -> PathBuf {
    data_root.join("patrol-silence.json")
}

pub fn runtime_settings_path(data_root: &Path) -> PathBuf {
    data_root.join("runtime-settings.json")
}

pub fn memory_audit_state_path(data_root: &Path) -> PathBuf {
    data_root.join("patrol").join("memory-audit-state.json")
}

pub fn load_timers(data_root: &Path) -> Result<Vec<PendingTimer>, RpcServiceError> {
    read_json_file_or_default(&timers_path(data_root))
}

pub fn save_timers(data_root: &Path, timers: &[PendingTimer]) -> Result<(), RpcServiceError> {
    atomic_write_json_file(&timers_path(data_root), &timers)
}

pub fn load_jobs(data_root: &Path) -> Result<Vec<PatrolJob>, RpcServiceError> {
    read_json_file_or_default(&jobs_path(data_root))
}

pub fn save_jobs(data_root: &Path, jobs: &[PatrolJob]) -> Result<(), RpcServiceError> {
    atomic_write_json_file(&jobs_path(data_root), &jobs)
}

pub fn load_silence(data_root: &Path) -> Result<BTreeMap<String, PatrolSilenceEntry>, RpcServiceError> {
    read_json_file_or_default(&silence_path(data_root))
}

pub fn load_runtime_settings(data_root: &Path) -> Result<RuntimeSettings, RpcServiceError> {
    read_json_file_or_default(&runtime_settings_path(data_root))
}

pub fn load_memory_audit_state(data_root: &Path) -> Result<MemoryAuditState, RpcServiceError> {
    read_json_file_or_default(&memory_audit_state_path(data_root))
}

pub fn save_memory_audit_state(data_root: &Path, state: &MemoryAuditState) -> Result<(), RpcServiceError> {
    atomic_write_json_file(&memory_audit_state_path(data_root), state)
}

pub fn new_timer_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("tmr-{}", &hex[..8])
}

pub fn new_job_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("pjob-{}", &hex[..8])
}

pub async fn deliver_fire(
    rt: &PatrolRuntime,
    payload: &FirePayload,
) -> Result<(u16, String), RpcServiceError> {
    let url = format!("{}/api/patrol/fire", rt.gateway_url);
    let mut req = rt.client.post(&url).json(payload);
    if let Some(token) = &rt.fire_token {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| RpcServiceError::internal(format!("POST {url} failed: {e}")))?;
    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| RpcServiceError::internal(format!("read response from {url} failed: {e}")))?;
    if status >= 400 {
        return Err(RpcServiceError::internal(format!(
            "POST {url} returned HTTP {status}: {body}"
        )));
    }
    Ok((status, body))
}

fn job_next_due_utc(job: &PatrolJob, now_utc: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let sched = job.schedule.as_ref()?;
    let anchor = job
        .last_run_at
        .as_deref()
        .or(job.created_at.as_deref())
        .and_then(|raw| parse_rfc3339_utc(raw).ok())
        .unwrap_or_else(|| now_utc - ChronoDuration::days(1));
    compute_next_fire(sched, anchor).ok()
}

pub struct DueCheckOutcome {
    pub tick: u64,
    pub fired: Vec<Value>,
    pub errors: Vec<Value>,
    pub skipped_silenced: usize,
}

fn record_fire_event(rt: &PatrolRuntime, kind: &str, payload: &FirePayload, status: Option<u16>) {
    if let Ok(mut guard) = rt.state.lock() {
        let entry = json!({
            "kind": payload.kind,
            "id": payload.id,
            "idempotencyKey": payload.idempotency_key,
            "httpStatus": status,
            "scheduledFireAt": payload.scheduled_fire_at,
            "firedAt": payload.fired_at,
        });
        guard.emitted.push_event(kind, entry.clone());
        guard.last_delivery = Some(entry);
    }
}

pub async fn evaluate_and_fire_due(
    rt: &Arc<PatrolRuntime>,
    data_root: &Path,
    now_utc: DateTime<Utc>,
    deliver: bool,
    dry_run: bool,
) -> Result<DueCheckOutcome, RpcServiceError> {
    let now_rfc = format_utc_rfc3339(now_utc);
    let now_secs = now_utc.timestamp().max(0) as u64;
    let silence = load_silence(data_root)?;
    let mut fired = Vec::new();
    let mut errors = Vec::new();
    let mut skipped_silenced = 0usize;

    // 1. Evaluate pending timers.
    let timers = load_timers(data_root)?;
    let mut next_timers = Vec::with_capacity(timers.len());
    let mut timers_dirty = false;
    for mut timer in timers {
        let due_at = parse_rfc3339_utc(&timer.fire_at).ok();
        let is_due = due_at.is_some_and(|dt| dt <= now_utc);
        if !is_due {
            next_timers.push(timer);
            continue;
        }
        let silence_key = format!("timer:{}", timer.timer_id);
        if is_silenced(&silence, &silence_key, now_secs) {
            skipped_silenced += 1;
            next_timers.push(timer);
            continue;
        }
        let next_count = timer.fire_count + 1;
        let payload = FirePayload {
            kind: "timer".to_string(),
            id: timer.timer_id.clone(),
            idempotency_key: format!("timer:{}:{}", timer.timer_id, timer.fire_at),
            holder_agent: timer.holder_agent.clone(),
            project_id: timer.project_id.clone(),
            title: timer.title.clone().unwrap_or_else(|| timer.timer_id.clone()),
            prompt: timer.reason.clone(),
            scheduled_fire_at: timer.fire_at.clone(),
            fired_at: now_rfc.clone(),
            fire_count: next_count,
        };
        let mut delivery_status = None;
        if deliver && !dry_run {
            match deliver_fire(rt, &payload).await {
                Ok((st, _)) => delivery_status = Some(st),
                Err(err) => {
                    errors.push(json!({ "kind": "timer", "id": timer.timer_id, "error": err.message }));
                    next_timers.push(timer);
                    continue;
                }
            }
        }
        record_fire_event(rt, "patrol.timer_due", &payload, delivery_status);
        fired.push(json!({ "payload": payload, "httpStatus": delivery_status, "dryRun": dry_run }));

        if dry_run {
            next_timers.push(timer);
            continue;
        }
        timers_dirty = true;
        if timer.recurring {
            timer.fire_count = next_count;
            timer.last_fired_at = Some(now_rfc.clone());
            if let Some(sched) = timer.schedule.as_ref() {
                if let Ok(next_dt) = compute_next_fire(sched, now_utc) {
                    timer.delay_secs = (next_dt - now_utc).num_seconds().max(0) as u64;
                    timer.fire_at = format_utc_rfc3339(next_dt);
                }
            } else if timer.delay_secs > 0 {
                let next_dt = now_utc + ChronoDuration::seconds(timer.delay_secs as i64);
                timer.fire_at = format_utc_rfc3339(next_dt);
            }
            next_timers.push(timer);
        }
    }
    if timers_dirty {
        save_timers(data_root, &next_timers)?;
    }

    // 2. Evaluate patrol jobs.
    let mut jobs = load_jobs(data_root)?;
    let mut jobs_dirty = false;
    for job in &mut jobs {
        if !job.enabled {
            continue;
        }
        let Some(due_dt) = job_next_due_utc(job, now_utc) else {
            continue;
        };
        if due_dt > now_utc {
            continue;
        }
        let silence_key = format!("patrol-job:{}", job.id);
        if is_silenced(&silence, &silence_key, now_secs) {
            skipped_silenced += 1;
            continue;
        }
        let scheduled_at = format_utc_rfc3339(due_dt);
        let holder = job
            .runner_agent_key
            .clone()
            .or_else(|| job.deliver_to_agent_key.clone())
            .unwrap_or_else(|| format!("{}:explicit", job.project_id));
        let next_count = job.run_count + 1;
        let payload = FirePayload {
            kind: "patrol_job".to_string(),
            id: job.id.clone(),
            idempotency_key: format!("patrol_job:{}:{scheduled_at}", job.id),
            holder_agent: holder,
            project_id: job.project_id.clone(),
            title: job.title.clone(),
            prompt: job.check_prompt.clone(),
            scheduled_fire_at: scheduled_at,
            fired_at: now_rfc.clone(),
            fire_count: next_count,
        };
        let mut delivery_status = None;
        if deliver && !dry_run {
            match deliver_fire(rt, &payload).await {
                Ok((st, _)) => delivery_status = Some(st),
                Err(err) => {
                    errors.push(json!({ "kind": "patrol_job", "id": job.id, "error": err.message }));
                    continue;
                }
            }
        }
        record_fire_event(rt, "patrol.job_due", &payload, delivery_status);
        fired.push(json!({ "payload": payload, "httpStatus": delivery_status, "dryRun": dry_run }));
        if !dry_run {
            job.run_count = next_count;
            job.last_run_at = Some(now_rfc.clone());
            job.updated_at = Some(now_rfc.clone());
            job.last_status = Some(if deliver { "fired" } else { "due_local" }.to_string());
            jobs_dirty = true;
        }
    }
    if jobs_dirty {
        save_jobs(data_root, &jobs)?;
    }

    // 3. Evaluate daily memory audit from runtime-settings.json.
    let settings = load_runtime_settings(data_root)?;
    let mut audit_state = load_memory_audit_state(data_root)?;
    if let Some(today) = memory_audit_due_date(&settings, audit_state.last_audit_date.as_deref(), now_utc) {
        let silence_key = "memory-audit";
        if is_silenced(&silence, silence_key, now_secs) {
            skipped_silenced += 1;
        } else {
            let next_count = audit_state.fire_count + 1;
            let payload = FirePayload {
                kind: "memory_audit".to_string(),
                id: format!("memory-audit-{today}"),
                idempotency_key: format!("memory_audit:{today}"),
                holder_agent: "global:memory".to_string(),
                project_id: "global".to_string(),
                title: format!("Daily Memory Audit {today}"),
                prompt: format!("Run daily memory audit for {today}"),
                scheduled_fire_at: now_rfc.clone(),
                fired_at: now_rfc.clone(),
                fire_count: next_count,
            };
            let mut delivery_status = None;
            let mut delivered_ok = true;
            if deliver && !dry_run {
                match deliver_fire(rt, &payload).await {
                    Ok((st, _)) => delivery_status = Some(st),
                    Err(err) => {
                        errors.push(json!({ "kind": "memory_audit", "id": payload.id, "error": err.message }));
                        delivered_ok = false;
                    }
                }
            }
            if delivered_ok {
                record_fire_event(rt, "patrol.memory_audit_due", &payload, delivery_status);
                fired.push(json!({ "payload": payload, "httpStatus": delivery_status, "dryRun": dry_run }));
                if !dry_run {
                    audit_state.last_audit_date = Some(today);
                    audit_state.last_fired_at = Some(now_rfc);
                    audit_state.fire_count = next_count;
                    save_memory_audit_state(data_root, &audit_state)?;
                }
            }
        }
    }

    let tick = {
        let mut guard = rt
            .state
            .lock()
            .map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
        guard.ticks += 1;
        guard.ticks
    };

    Ok(DueCheckOutcome {
        tick,
        fired,
        errors,
        skipped_silenced,
    })
}

pub fn build_schedule_from_params(params: &Value) -> Result<Option<ScheduleSpec>, RpcServiceError> {
    if let Some(raw) = params.get("schedule") {
        if raw.is_null() {
            return Ok(None);
        }
        let spec: ScheduleSpec = serde_json::from_value(raw.clone())
            .map_err(|e| RpcServiceError::invalid_params(format!("invalid `schedule`: {e}")))?;
        return Ok(Some(spec));
    }
    if let Some(ms) = params.get("intervalMs").and_then(Value::as_u64) {
        return Ok(Some(ScheduleSpec {
            kind: "interval".to_string(),
            time_of_day: None,
            timezone: None,
            weekdays: None,
            interval_minutes: None,
            interval_secs: None,
            interval_ms: Some(ms),
            cron: None,
            at: None,
            extra: BTreeMap::new(),
        }));
    }
    Ok(None)
}

pub fn tick_loop_disabled() -> bool {
    let flag = std::env::var("HA_PATROL_DISABLE_TICK")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"));
    let rehearsal = std::env::var("HA_PLUGIN_REHEARSAL_MODE")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    flag || rehearsal
}

pub fn spawn_background_tick_loop(rt: Arc<PatrolRuntime>, data_root: PathBuf) {
    if tick_loop_disabled() {
        return;
    }
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(TICK_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Skip immediate startup tick to let gateway finish binding.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if let Err(err) = evaluate_and_fire_due(&rt, &data_root, Utc::now(), true, false).await {
                eprintln!("[plugin-patrol] background tick error: {err}");
            }
        }
    });
}
