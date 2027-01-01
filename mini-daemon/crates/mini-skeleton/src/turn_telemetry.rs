//! Telemetry, live progress SSE broadcasting, HTTP provider resolution,
//! journal recap, and fold checkpoint helpers extracted from `turn_loop.rs`.

use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    CompressedCheckpoint, EventScope, MessageRole, ModelMessage, CURRENT_POLICY_VERSION,
    CURRENT_TOOL_SCHEMA_VERSION,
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
    let (entries, _, _) = rt.store.read_journal_tail(task_id, 32, 64 * 1024).ok()?;
    let mut lines = Vec::new();
    for e in entries {
        match e.kind.as_str() {
            "task.input" => {
                if let Some(s) = ["text", "directive", "message", "note"]
                    .iter()
                    .find_map(|k| e.data.get(*k).and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                {
                    lines.push(format!("[human/input] {}", truncate_chars(s, 600)));
                }
            }
            "task.steered" | "task.steer" => {
                if let Some(s) = ["message", "text"]
                    .iter()
                    .find_map(|k| e.data.get(*k).and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                {
                    lines.push(format!("[steered] {}", truncate_chars(s, 600)));
                }
            }
            "task.handoff" => {
                if let Some(s) = e
                    .data
                    .get("summary")
                    .or_else(|| e.data.get("progressNote"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    lines.push(format!("[handoff] {}", truncate_chars(s, 600)));
                }
            }
            "task.waiting" => {
                if let Some(r) = e.data.get("reason").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    lines.push(format!("[waiting] {}", truncate_chars(r, 200)));
                }
            }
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
    if lower.contains("codex") {
        "codex-responses"
    } else if lower.contains("anthropic") {
        "anthropic-messages"
    } else if lower.contains("responses") {
        "openai-responses"
    } else {
        "openai-chat-completions"
    }
}

pub(crate) struct ResolvedAgyProvider {
    pub(crate) provider_id: String,
    pub(crate) model: String,
}

pub(crate) enum ResolvedBackendRoute {
    Agy(ResolvedAgyProvider),
    HttpChain(Vec<ResolvedHttpProvider>),
}

/// Inspect highest-priority enabled provider for `(project_id, role)` and route
/// `kind == "agy"` directly to `plugin-agy`, otherwise build the HTTP failover chain.
pub(crate) fn resolve_backend_route_from_config(
    rt: &MiniRuntime,
    project_id: Option<&str>,
    role: &str,
) -> ResolvedBackendRoute {
    let cfg = rt.kernel_config.load();
    let proj_ov = project_id.and_then(|p| cfg.project_provider_overrides.get(p));
    let proj_role = proj_ov.and_then(|p| p.subagent_defaults.get(role));
    let role_def = cfg.subagent_defaults.get(role);

    let mut primary_candidates: Vec<(String, Option<String>)> = Vec::new();
    let mut push_cand = |pid: Option<&String>, model: Option<&String>| {
        if let Some(id) = pid.filter(|s| !s.is_empty()) {
            primary_candidates.push((id.clone(), model.cloned()));
        }
    };
    if let Some(pr) = proj_role {
        push_cand(pr.provider.as_ref(), pr.model.as_ref());
    }
    if let Some(rd) = role_def {
        push_cand(rd.provider.as_ref(), rd.model.as_ref());
    }
    if let Some(po) = proj_ov {
        push_cand(po.default_provider.as_ref(), po.default_model.as_ref());
    }
    push_cand(cfg.default_provider_id.as_ref(), cfg.default_model_id.as_ref());

    for (pid, model_hint) in primary_candidates {
        let Some(entry) = cfg.provider_pool.get(&pid) else {
            continue;
        };
        if !entry.enabled {
            continue;
        }
        if entry.kind.eq_ignore_ascii_case("agy") {
            let model = model_hint
                .filter(|s| !s.is_empty())
                .or_else(|| entry.model.clone().filter(|s| !s.is_empty()))
                .unwrap_or_else(|| "default".to_string());
            return ResolvedBackendRoute::Agy(ResolvedAgyProvider {
                provider_id: pid,
                model,
            });
        }
        if matches!(entry.kind.as_str(), "http" | "openai" | "anthropic" | "")
            && entry.base_url.as_ref().is_some_and(|s| !s.is_empty())
        {
            break;
        }
    }
    drop(cfg);
    ResolvedBackendRoute::HttpChain(resolve_http_provider_chain_from_config(rt, project_id, role))
}

pub(crate) fn is_recoverable_provider_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("sse read failed")
        || lower.contains("sse error")
        || lower.contains("empty sse stream")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("error sending request")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("eof")
        || lower.contains("http 429")
        || lower.contains("http 500")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
        || lower.contains("plugin_unavailable")
}

pub(crate) async fn ensure_sidecar_plugin_loaded(rt: &MiniRuntime, plugin_id: &str) -> bool {
    if rt.plugins.has_active_sidecar(plugin_id).await {
        return true;
    }
    let Some(dir) = &rt.config.plugins_search_dir else {
        return false;
    };
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    rt.plugins.ensure_plugin_loaded(dir, &exe_dir, plugin_id).await
}

/// Resolve the ordered failover chain of configured HTTP providers for `(project_id, role)`.
/// Order: project role -> global role -> project defaults -> global defaults -> `safe_backup_provider`.
/// Honors `failoverStrategy = "disabled"` by returning at most the first healthy entry.
pub(crate) fn resolve_http_provider_chain_from_config(
    rt: &MiniRuntime,
    project_id: Option<&str>,
    role: &str,
) -> Vec<ResolvedHttpProvider> {
    let cfg = rt.kernel_config.load();
    let proj_ov = project_id.and_then(|p| cfg.project_provider_overrides.get(p));
    let proj_role = proj_ov.and_then(|p| p.subagent_defaults.get(role));
    let role_def = cfg.subagent_defaults.get(role);

    let failover_disabled = proj_role
        .and_then(|r| r.failover_strategy.as_deref())
        .or_else(|| role_def.and_then(|r| r.failover_strategy.as_deref()))
        .or_else(|| proj_ov.and_then(|p| p.default_failover_strategy.as_deref()))
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("disabled"));

    let mut provider_candidates: Vec<(String, Option<String>)> = Vec::new();
    let mut push_cand = |pid: Option<&String>, model: Option<&String>| {
        if let Some(id) = pid.filter(|s| !s.is_empty()) {
            provider_candidates.push((id.clone(), model.cloned()));
        }
    };
    if let Some(pr) = proj_role {
        push_cand(pr.provider.as_ref(), pr.model.as_ref());
        push_cand(pr.fallback_provider.as_ref(), pr.fallback_model.as_ref());
        for fb in &pr.fallback_providers {
            push_cand(Some(fb), None);
        }
    }
    if let Some(rd) = role_def {
        push_cand(rd.provider.as_ref(), rd.model.as_ref());
        push_cand(rd.fallback_provider.as_ref(), rd.fallback_model.as_ref());
        for fb in &rd.fallback_providers {
            push_cand(Some(fb), None);
        }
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
    for fb in &cfg.global_fallback_providers {
        push_cand(Some(fb), None);
    }

    let mut out: Vec<ResolvedHttpProvider> = Vec::new();
    let mut seen: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut push_resolved = |hp: ResolvedHttpProvider| {
        let key = (hp.provider_id.clone(), hp.base_url.clone());
        if seen.insert(key) {
            out.push(hp);
        }
    };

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
        push_resolved(ResolvedHttpProvider {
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
        if failover_disabled {
            return out;
        }
    }

    if !failover_disabled {
        if let Some(sb) = cfg.extra.get("safe_backup_provider").and_then(Value::as_object) {
            let base_url = sb
                .get("baseUrl")
                .or_else(|| sb.get("base_url"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            if let Some(base) = base_url {
                let provider_id = sb
                    .get("providerId")
                    .or_else(|| sb.get("provider_id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("safe_backup_provider")
                    .to_string();
                let protocol = sb
                    .get("protocol")
                    .and_then(Value::as_str);
                let model = sb
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("auto")
                    .to_string();
                let api_key = sb
                    .get("apiKey")
                    .or_else(|| sb.get("api_key"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let timeout_ms = sb
                    .get("timeoutMs")
                    .or_else(|| sb.get("firstResponseTimeoutMs"))
                    .and_then(Value::as_u64)
                    .unwrap_or(90_000)
                    .max(30_000);
                push_resolved(ResolvedHttpProvider {
                    provider_id,
                    protocol: normalize_wire_protocol(protocol),
                    base_url: base.to_string(),
                    api_key,
                    model,
                    headers: BTreeMap::new(),
                    timeout_ms,
                });
            }
        }
    }

    out
}

pub(crate) fn estimate_messages_tokens(messages: &[ModelMessage], last_input_tokens: u64) -> u32 {
    let rough_chars: usize = messages
        .iter()
        .map(|m| {
            let tc_len: usize = m
                .tool_calls
                .iter()
                .map(|tc| tc.name.len() + tc.arguments.to_string().len() + 16)
                .sum();
            m.content.len() + tc_len
        })
        .sum();
    let rough_est = ((rough_chars / 4) as u32).max(64);
    if last_input_tokens > 0 {
        (last_input_tokens.min(u32::MAX as u64) as u32).max(rough_est)
    } else {
        rough_est
    }
}

/// Mechanically fold middle `messages[2..cut_idx]` into a persisted `CheckpointData` +
/// `"checkpoint"` journal entry, preserving `messages[0]` (system prefix) and `messages[1]`
/// (original user directive) plus a tool-call-paired tail of up to 6 recent messages.
pub(crate) fn compact_messages_and_commit_checkpoint(
    rt: &MiniRuntime,
    task_id: &str,
    messages: &mut Vec<ModelMessage>,
    step: u64,
    used_tokens: u32,
    win_tokens: u32,
) -> Option<String> {
    if messages.len() <= 4 {
        return None;
    }
    let mut cut_idx = messages.len().saturating_sub(6).max(2);
    while cut_idx < messages.len() && messages[cut_idx].role == MessageRole::Tool {
        cut_idx += 1;
    }
    if cut_idx >= messages.len() {
        cut_idx = messages.len().saturating_sub(6).max(2);
        while cut_idx > 2 && messages[cut_idx].role == MessageRole::Tool {
            cut_idx -= 1;
        }
    }
    if cut_idx <= 2 || messages[cut_idx].role == MessageRole::Tool {
        return None;
    }
    let dropped_count = cut_idx - 2;
    let mut lines = Vec::new();
    for m in &messages[2..cut_idx] {
        let line = match m.role {
            MessageRole::Assistant if !m.tool_calls.is_empty() => {
                let names: Vec<&str> = m.tool_calls.iter().map(|tc| tc.name.as_str()).collect();
                if m.content.trim().is_empty() {
                    format!("[tool.call] {}", names.join(", "))
                } else {
                    format!(
                        "[assistant] {} | [tool.call] {}",
                        truncate_chars(m.content.trim(), 180),
                        names.join(", ")
                    )
                }
            }
            MessageRole::Assistant => format!("[assistant] {}", truncate_chars(m.content.trim(), 220)),
            MessageRole::Tool => format!("[tool.result] {}", truncate_chars(m.content.trim(), 180)),
            MessageRole::User => format!("[user] {}", truncate_chars(m.content.trim(), 220)),
            MessageRole::System => continue,
        };
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    let summary_text = truncate_chars(&lines.join("\n"), 4_000);
    let cp_id = commit_fold_checkpoint(rt, task_id, &summary_text, step)?;
    append_journal_kv(
        rt,
        task_id,
        "checkpoint",
        BTreeMap::from([
            ("checkpointId".to_string(), json!(cp_id)),
            ("summary".to_string(), json!(summary_text)),
            ("turnCount".to_string(), json!(step)),
            ("compactionStatus".to_string(), json!("mechanical_only")),
            ("droppedMessages".to_string(), json!(dropped_count)),
            ("usedTokensBefore".to_string(), json!(used_tokens)),
            ("contextWindowTokens".to_string(), json!(win_tokens)),
        ]),
    );
    if let Some(mut cur) = rt.store.snapshot().tasks.get(task_id).cloned() {
        cur.extra
            .insert("activeCheckpointId".to_string(), json!(cp_id));
        rt.store.update_task_in_memory(cur);
    }
    let summary_msg = ModelMessage {
        role: MessageRole::User,
        content: format!("[Context Compaction Summary — Checkpoint {cp_id}]\n{summary_text}"),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        extra: BTreeMap::new(),
    };
    messages.splice(2..cut_idx, std::iter::once(summary_msg));
    Some(cp_id)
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

pub(crate) fn deliver_assistant_chat_message(
    rt: &MiniRuntime,
    scope: &EventScope,
    agent_key: &str,
    session_id: &str,
    task_id: &str,
    content: &str,
) {
    if let Err(err) = rt
        .store
        .append_chat_message_envelope(agent_key, session_id, "assistant", content, Some(task_id))
    {
        log_warn("append final assistant chat message", err);
    }
    if let Err(err) = rt.sse.publish(
        "chat.message",
        scope.clone(),
        &json!({
            "agentKey": agent_key,
            "sessionId": session_id,
            "taskId": task_id,
            "role": "assistant",
            "content": content,
        }),
    ) {
        log_warn("publish chat.message", err);
    }
}

/// Deduplicate backend reasoning text and legacy `reasoning.delta` SSE emissions:
/// only fold `events` deltas when `initial_reasoning` is empty, and only emit legacy
/// SSE frames when `!streamed_live`.
pub(crate) fn merge_reasoning_events(
    mut reasoning_acc: String,
    events: Option<&[Value]>,
    streamed_live: bool,
) -> (String, Vec<Value>) {
    let should_accumulate = reasoning_acc.is_empty();
    let mut legacy_deltas = Vec::new();
    if let Some(list) = events {
        for ev in list {
            let ev_type = ev.get("type").and_then(Value::as_str);
            if matches!(ev_type, Some("reasoning.delta" | "reasoning_delta")) {
                if should_accumulate {
                    if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                        reasoning_acc.push_str(d);
                    }
                }
                if !streamed_live {
                    legacy_deltas.push(ev["delta"].clone());
                }
            }
        }
    }
    (reasoning_acc, legacy_deltas)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::runtime::MiniRuntimeConfig;
    use mini_config::{ProjectProviderOverrideConfig, ProviderPoolEntry, SubagentDefaultConfig};
    use std::path::PathBuf;
    use std::sync::Arc;

    #[tokio::test]
    async fn failover_chain_orders_primary_fallback_global_backup_and_honors_disabled() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-failover-unit-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        let rt = MiniRuntime::boot(MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        })
        .await
        .expect("boot");

        let mk_entry = |id: &str, url: &str, model: &str| -> ProviderPoolEntry {
            serde_json::from_value(json!({
                "id": id,
                "kind": "http",
                "protocol": "responses",
                "baseUrl": url,
                "model": model,
                "enabled": true,
                "firstResponseTimeoutMs": 90_000,
                "timeoutMs": 90_000
            }))
            .expect("provider pool entry")
        };
        let mut cfg = (*rt.kernel_config.load_full()).clone();
        cfg.default_provider_id = Some("primary".into());
        cfg.default_model_id = Some("m-prim".into());
        cfg.default_fallback_provider_id = Some("fb1".into());
        cfg.default_fallback_model_id = Some("m-fb1".into());
        cfg.global_fallback_providers = vec!["fb2".into()];
        cfg.provider_pool.insert("primary".into(), mk_entry("primary", "http://127.0.0.1:44449", "m-prim"));
        cfg.provider_pool.insert("fb1".into(), mk_entry("fb1", "http://127.0.0.1:44450", "m-fb1"));
        cfg.provider_pool.insert("fb2".into(), mk_entry("fb2", "http://127.0.0.1:44451", "m-fb2"));
        cfg.extra.insert(
            "safe_backup_provider".into(),
            json!({
                "providerId": "backup",
                "baseUrl": "http://127.0.0.1:44452",
                "model": "m-bak",
                "protocol": "responses"
            }),
        );
        let mut disabled_ov = ProjectProviderOverrideConfig::default();
        disabled_ov.subagent_defaults.insert(
            "tech_master".into(),
            SubagentDefaultConfig {
                failover_strategy: Some("disabled".into()),
                ..SubagentDefaultConfig::default()
            },
        );
        cfg.project_provider_overrides.insert("proj-locked".into(), disabled_ov);
        rt.kernel_config.store(Arc::new(cfg));

        let chain = resolve_http_provider_chain_from_config(&rt, Some("proj-normal"), "explicit");
        let ids: Vec<&str> = chain.iter().map(|c| c.provider_id.as_str()).collect();
        assert_eq!(ids, vec!["primary", "fb1", "fb2", "backup"]);

        let disabled = resolve_http_provider_chain_from_config(&rt, Some("proj-locked"), "tech_master");
        let d_ids: Vec<&str> = disabled.iter().map(|c| c.provider_id.as_str()).collect();
        assert_eq!(d_ids, vec!["primary"]);

        // Same provider_id + base_url with different model hints must deduplicate.
        let mut cfg_dup = (*rt.kernel_config.load_full()).clone();
        cfg_dup.default_provider_id = Some("primary".into());
        cfg_dup.default_model_id = Some("m-a".into());
        cfg_dup.default_fallback_provider_id = Some("primary".into());
        cfg_dup.default_fallback_model_id = Some("m-b".into());
        rt.kernel_config.store(Arc::new(cfg_dup));
        let dedup = resolve_http_provider_chain_from_config(&rt, Some("proj-normal"), "explicit");
        let dedup_ids: Vec<&str> = dedup.iter().map(|c| c.provider_id.as_str()).collect();
        assert_eq!(dedup_ids, vec!["primary", "fb2", "backup"]);

        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn compact_messages_folds_middle_keeps_tool_pairs_and_skips_noops() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-compact-unit-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        let rt = MiniRuntime::boot(MiniRuntimeConfig {
            data_root: root.clone(),
            ui_root: None,
            provider_mode: ProviderMode::FakeEcho,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        })
        .await
        .expect("boot");
        let task = rt
            .create_task("compact".into(), "long task".into(), None, None)
            .expect("task");

        let mk_msg = |role: MessageRole, content: &str, tcs: Vec<mini_config::ModelToolCall>, tc_id: Option<&str>| ModelMessage {
            role,
            content: content.to_string(),
            images: Vec::new(),
            tool_calls: tcs,
            tool_call_id: tc_id.map(str::to_string),
            extra: BTreeMap::new(),
        };
        let mk_tc = |id: &str, name: &str| mini_config::ModelToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments: json!({"path": "a.rs"}),
            extra: BTreeMap::new(),
        };

        let mut msgs = vec![
            mk_msg(MessageRole::System, "SYS_PREFIX", vec![], None),
            mk_msg(MessageRole::User, "USER_DIRECTIVE", vec![], None),
            mk_msg(MessageRole::Assistant, "step1", vec![mk_tc("c1", "read_file")], None),
            mk_msg(MessageRole::Tool, "res1", vec![], Some("c1")),
            mk_msg(MessageRole::Assistant, "step2", vec![mk_tc("c2", "read_file")], None),
            mk_msg(MessageRole::Tool, "res2", vec![], Some("c2")),
            mk_msg(MessageRole::Assistant, "step3", vec![mk_tc("c3", "read_file")], None),
            mk_msg(MessageRole::Tool, "res3", vec![], Some("c3")),
            mk_msg(MessageRole::Assistant, "step4", vec![mk_tc("c4", "read_file")], None),
            mk_msg(MessageRole::Tool, "res4", vec![], Some("c4")),
        ];
        assert!(estimate_messages_tokens(&msgs, 210_000) >= 210_000);

        let cp_id = compact_messages_and_commit_checkpoint(&rt, &task.task_id, &mut msgs, 4, 210_000, 262_144)
            .expect("should compact");
        assert_eq!(msgs[0].content, "SYS_PREFIX");
        assert_eq!(msgs[1].content, "USER_DIRECTIVE");
        assert!(msgs[2].content.contains(&cp_id));
        assert_ne!(msgs[3].role, MessageRole::Tool, "no orphan tool message at tail boundary");
        assert!(msgs.len() < 10);

        // Journal contains checkpoint entry.
        let (entries, _, _) = rt.store.read_journal_tail(&task.task_id, 20, 64 * 1024).expect("journal");
        assert!(entries.iter().any(|e| e.kind == "checkpoint"));

        // Short messages must return None and never write stub checkpoints.
        let mut short = vec![
            mk_msg(MessageRole::System, "SYS", vec![], None),
            mk_msg(MessageRole::User, "U", vec![], None),
            mk_msg(MessageRole::Assistant, "A", vec![], None),
            mk_msg(MessageRole::User, "U2", vec![], None),
        ];
        assert!(compact_messages_and_commit_checkpoint(&rt, &task.task_id, &mut short, 1, 100, 262_144).is_none());

        rt.shutdown().await;
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn normalize_wire_protocol_distinguishes_codex_responses() {
        assert_eq!(normalize_wire_protocol(Some("codex-responses")), "codex-responses");
        assert_eq!(normalize_wire_protocol(Some("openai-responses")), "openai-responses");
        assert_eq!(normalize_wire_protocol(Some("anthropic-messages")), "anthropic-messages");
        assert_eq!(normalize_wire_protocol(None), "openai-chat-completions");
    }

    #[tokio::test]
    async fn resolve_backend_route_routes_agy_kind_to_plugin_agy() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-route-agy-{}", now_ms()));
        std::fs::create_dir_all(&root).expect("mkdir");
        let mut cfg = crate::runtime::MiniRuntimeConfig::for_data_root(root.clone());
        cfg.provider_mode = crate::dag_executor::ProviderMode::FakeEcho;
        let rt = MiniRuntime::boot(cfg).await.expect("boot");

        let mut kcfg = mini_config::KernelConfigFile::default();
        kcfg.default_provider_id = Some("agy-native".into());
        kcfg.default_model_id = Some("gemini-pro".into());
        kcfg.provider_pool.insert(
            "agy-native".into(),
            serde_json::from_value(json!({
                "id": "agy-native",
                "kind": "agy",
                "enabled": true,
                "model": "gemini-pro"
            }))
            .expect("parse ProviderPoolEntry"),
        );
        rt.kernel_config.store(std::sync::Arc::new(kcfg));
        match resolve_backend_route_from_config(&rt, Some("demo"), "worker") {
            ResolvedBackendRoute::Agy(a) => {
                assert_eq!(a.provider_id, "agy-native");
                assert_eq!(a.model, "gemini-pro");
            }
            ResolvedBackendRoute::HttpChain(_) => panic!("expected Agy route"),
        }
        rt.shutdown().await;
        if let Err(e) = std::fs::remove_dir_all(&root) {
            eprintln!("cleanup warning: {e}");
        }
    }

    #[test]
    fn merge_reasoning_events_avoids_doubling_and_skips_legacy_sse_when_streamed() {
        let events = vec![
            json!({ "type": "reasoning.delta", "delta": "think-" }),
            json!({ "type": "reasoning_delta", "delta": "step" }),
        ];
        let (acc, sse) = merge_reasoning_events("think-step".to_string(), Some(&events), false);
        assert_eq!(acc, "think-step");
        assert_eq!(sse.len(), 2);

        let (acc_live, sse_live) = merge_reasoning_events(String::new(), Some(&events), true);
        assert_eq!(acc_live, "think-step");
        assert!(sse_live.is_empty());
    }
}
