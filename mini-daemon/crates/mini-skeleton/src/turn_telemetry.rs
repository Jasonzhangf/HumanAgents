//! Telemetry, live progress SSE broadcasting, HTTP provider resolution,
//! journal recap, and fold checkpoint helpers extracted from `turn_loop.rs`.

use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    CompressedCheckpoint, EventScope, CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let mut chars = raw.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[derive(Default, Clone)]
pub(crate) struct StepUsageTelemetry {
    pub(crate) model: Option<String>,
    pub(crate) provider_id: Option<String>,
    pub(crate) model_calls: u64,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cached_input_tokens: u64,
    pub(crate) last_input_tokens: u64,
    pub(crate) last_output_tokens: u64,
    pub(crate) last_cached_tokens: u64,
    pub(crate) last_latency_ms: u64,
    pub(crate) total_latency_ms: u64,
}

#[derive(Default)]
pub(crate) struct BackendStepMeta {
    pub(crate) model: Option<String>,
    pub(crate) provider_id: Option<String>,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cached_input_tokens: u64,
    pub(crate) latency_ms: Option<u64>,
}

pub(crate) struct ResolvedHttpProvider {
    pub(crate) provider_id: String,
    pub(crate) protocol: &'static str,
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) timeout_ms: u64,
}

pub(crate) fn build_resumed_tail_recap(rt: &MiniRuntime, task_id: &str) -> Option<String> {
    let (entries, _, _) = rt.store.read_journal_tail(task_id, 16, 48 * 1024).ok()?;
    let mut lines = Vec::new();
    for e in entries {
        match e.kind.as_str() {
            "checkpoint" => {
                if let Some(s) = e
                    .data
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    lines.push(format!("[checkpoint] {}", truncate_chars(s, 800)));
                }
            }
            "model.text" => {
                if let Some(s) = e
                    .data
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    lines.push(format!("[assistant] {}", truncate_chars(s, 400)));
                }
            }
            "tool.call" => {
                if let Some(name) = e.data.get("name").and_then(Value::as_str) {
                    lines.push(format!("[tool.call] {name}"));
                }
            }
            "tool.result" => {
                let name = e.data.get("name").and_then(Value::as_str).unwrap_or("tool");
                let ok = e.data.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let out = e
                    .data
                    .get("output")
                    .and_then(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .or_else(|| Some(v.to_string()))
                    })
                    .unwrap_or_default();
                lines.push(format!(
                    "[tool.result {name} ok={ok}] {}",
                    truncate_chars(&out, 400)
                ));
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    Some(truncate_chars(&joined, 6000))
}

pub(crate) fn append_journal_kv(
    rt: &MiniRuntime,
    task_id: &str,
    kind: &str,
    data: BTreeMap<String, Value>,
) {
    if let Err(err) = rt.store.append_journal_entry(task_id, kind, data) {
        log_warn(&format!("append journal {kind} for {task_id}"), err);
    }
}

pub(crate) fn update_task_live_progress(
    rt: &MiniRuntime,
    task_id: &str,
    scope: &EventScope,
    step: usize,
    tool_calls: usize,
    stats: Option<&StepUsageTelemetry>,
    note: Option<&str>,
) {
    let mut updated_opt = None;
    let now_ts = now_rfc3339();
    if let Some(mut task) = rt.store.snapshot().tasks.get(task_id).cloned() {
        task.updated_at = now_ts.clone();
        task.turn_count = task.turn_count.max((step + 1) as u64);
        let prev = task.extra.get("liveStats").and_then(Value::as_object);
        let prev_u64 = |k: &str| {
            prev.and_then(|m| m.get(k))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let mut live = serde_json::Map::new();
        live.insert("step".to_string(), json!(step + 1));
        live.insert("toolCalls".to_string(), json!(tool_calls));
        live.insert(
            "modelCalls".to_string(),
            json!(stats
                .map(|s| s.model_calls)
                .unwrap_or_else(|| prev_u64("modelCalls"))),
        );
        live.insert(
            "model".to_string(),
            stats
                .and_then(|s| s.model.clone())
                .map(Value::String)
                .or_else(|| prev.and_then(|m| m.get("model")).cloned())
                .unwrap_or(Value::Null),
        );
        live.insert(
            "providerId".to_string(),
            stats
                .and_then(|s| s.provider_id.clone())
                .map(Value::String)
                .or_else(|| prev.and_then(|m| m.get("providerId")).cloned())
                .unwrap_or(Value::Null),
        );
        live.insert(
            "inputTokens".to_string(),
            json!(stats
                .map(|s| s.input_tokens)
                .unwrap_or_else(|| prev_u64("inputTokens"))),
        );
        live.insert(
            "outputTokens".to_string(),
            json!(stats
                .map(|s| s.output_tokens)
                .unwrap_or_else(|| prev_u64("outputTokens"))),
        );
        live.insert(
            "cachedInputTokens".to_string(),
            json!(stats
                .map(|s| s.cached_input_tokens)
                .unwrap_or_else(|| prev_u64("cachedInputTokens"))),
        );
        live.insert(
            "totalTokens".to_string(),
            json!(stats
                .map(|s| s.input_tokens.saturating_add(s.output_tokens))
                .unwrap_or_else(|| prev_u64("totalTokens"))),
        );
        live.insert(
            "lastRequestInputTokens".to_string(),
            json!(stats
                .map(|s| s.last_input_tokens)
                .unwrap_or_else(|| prev_u64("lastRequestInputTokens"))),
        );
        live.insert(
            "lastRequestOutputTokens".to_string(),
            json!(stats
                .map(|s| s.last_output_tokens)
                .unwrap_or_else(|| prev_u64("lastRequestOutputTokens"))),
        );
        live.insert(
            "lastRequestCachedInputTokens".to_string(),
            json!(stats
                .map(|s| s.last_cached_tokens)
                .unwrap_or_else(|| prev_u64("lastRequestCachedInputTokens"))),
        );
        live.insert(
            "lastRequestLatencyMs".to_string(),
            json!(stats
                .map(|s| s.last_latency_ms)
                .unwrap_or_else(|| prev_u64("lastRequestLatencyMs"))),
        );
        live.insert(
            "totalLatencyMs".to_string(),
            json!(stats
                .map(|s| s.total_latency_ms)
                .unwrap_or_else(|| prev_u64("totalLatencyMs"))),
        );
        live.insert(
            "lastStepLabel".to_string(),
            note.map(|s| json!(truncate_chars(s, 80)))
                .or_else(|| prev.and_then(|m| m.get("lastStepLabel")).cloned())
                .unwrap_or(Value::Null),
        );
        live.insert("lastActivityAt".to_string(), json!(now_ts));
        live.insert("lastExecutionAt".to_string(), json!(now_ts));
        task.extra
            .insert("liveStats".to_string(), Value::Object(live));
        if let Some(n) = note.filter(|s| !s.is_empty()) {
            task.extra
                .insert("progressNote".to_string(), Value::String(truncate_chars(n, 240)));
        }
        updated_opt = Some(task.clone());
        rt.store.update_task_in_memory(task);
    }
    if let Some(t) = updated_opt {
        let ver = rt.bump_tasks_version();
        let snap = rt.store.snapshot();
        let all: Vec<_> = snap.tasks.values().collect();
        let projection = crate::projection::build_ui_projection(&all, ver);
        if let Err(err) = rt.sse.publish(
            "task.updated",
            scope.clone(),
            &json!({
                "taskId": t.task_id,
                "status": t.status,
                "stage": t.stage,
                "ownerEpoch": t.owner_epoch,
                "turnCount": t.turn_count,
                "tasksVersion": ver,
                "task": crate::projection::project_task_for_ui(&t),
                "projection": projection,
            }),
        ) {
            log_warn("publish step task.updated", err);
        }
    }
}

pub(crate) fn normalize_wire_protocol(raw: Option<&str>) -> &'static str {
    let lower = raw.unwrap_or("").trim().to_ascii_lowercase();
    if lower.contains("anthropic") {
        "anthropic-messages"
    } else if lower.contains("responses") {
        "openai-responses"
    } else {
        "openai-chat-completions"
    }
}

pub(crate) fn resolve_http_provider_from_config(
    rt: &MiniRuntime,
    project_id: Option<&str>,
    role: &str,
) -> Option<ResolvedHttpProvider> {
    let cfg = rt.kernel_config.load();
    let proj_ov = project_id.and_then(|p| cfg.project_provider_overrides.get(p));
    let proj_role = proj_ov.and_then(|p| p.subagent_defaults.get(role));
    let role_def = cfg.subagent_defaults.get(role);

    let mut provider_candidates: Vec<(String, Option<String>)> = Vec::new();
    let mut push_cand = |pid: Option<&String>, model: Option<&String>| {
        if let Some(id) = pid.filter(|s| !s.is_empty()) {
            provider_candidates.push((id.clone(), model.cloned()));
        }
    };
    if let Some(pr) = proj_role {
        push_cand(pr.provider.as_ref(), pr.model.as_ref());
        push_cand(pr.fallback_provider.as_ref(), pr.fallback_model.as_ref());
    }
    if let Some(rd) = role_def {
        push_cand(rd.provider.as_ref(), rd.model.as_ref());
        push_cand(rd.fallback_provider.as_ref(), rd.fallback_model.as_ref());
    }
    if let Some(po) = proj_ov {
        push_cand(po.default_provider.as_ref(), po.default_model.as_ref());
        push_cand(
            po.default_fallback_provider.as_ref(),
            po.default_fallback_model.as_ref(),
        );
    }
    push_cand(cfg.default_provider_id.as_ref(), cfg.default_model_id.as_ref());
    push_cand(
        cfg.default_fallback_provider_id.as_ref(),
        cfg.default_fallback_model_id.as_ref(),
    );

    for (pid, model_hint) in provider_candidates {
        let Some(entry) = cfg.provider_pool.get(&pid) else {
            continue;
        };
        if !entry.enabled || !matches!(entry.kind.as_str(), "http" | "openai" | "anthropic" | "") {
            continue;
        }
        let Some(base_url) = entry.base_url.as_ref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let model = model_hint
            .filter(|s| !s.is_empty())
            .or_else(|| entry.model.clone().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "auto".to_string());
        return Some(ResolvedHttpProvider {
            provider_id: pid,
            protocol: normalize_wire_protocol(entry.protocol.as_deref()),
            base_url: base_url.clone(),
            api_key: entry.api_key.clone().unwrap_or_default(),
            model,
            headers: entry.headers.clone(),
            timeout_ms: entry
                .timeout_ms
                .unwrap_or(entry.first_response_timeout_ms)
                .max(30_000),
        });
    }
    None
}

pub(crate) fn commit_fold_checkpoint(
    rt: &MiniRuntime,
    task_id: &str,
    summary: &str,
    turn_count: u64,
) -> Option<String> {
    let cp_id = format!("cp-{}-{}", now_ms(), turn_count);
    let cp = CheckpointData {
        checkpoint_id: cp_id.clone(),
        summary: summary.to_string(),
        detail: String::new(),
        created_at: now_rfc3339(),
        turn_count,
        parent_checkpoint_id: None,
        kind: CheckpointKind::AutoRotation,
        compaction_status: CheckpointCompactionStatus::MechanicalOnly,
        branch_status: CheckpointBranchStatus::Active,
        journal_from_seq: None,
        journal_to_seq: None,
        tags: vec!["auto".to_string()],
        compressed: Some(CompressedCheckpoint {
            summary: summary.to_string(),
            purpose: None,
            process: None,
            result: None,
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            extra: BTreeMap::new(),
        }),
        recovery_state: None,
        policy_version: Some(CURRENT_POLICY_VERSION.to_string()),
        tool_schema_version: Some(CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        extra: BTreeMap::new(),
    };
    match rt.store.save_checkpoint(task_id, &cp) {
        Ok(_path) => Some(cp_id),
        Err(err) => {
            log_warn("save fold checkpoint", err);
            None
        }
    }
}
