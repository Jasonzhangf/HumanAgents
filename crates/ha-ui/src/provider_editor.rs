//! Pure state & payload builders for the full-width Provider Workbench editor
//! (`crates/ha-ui` center stage `active_center_tab == "providers"`).
//!
//! Keeps imperative draft curation, model list editing, per-model probe tracking,
//! and strict JSON payload construction out of circuit-pure UI chips.

use crate::store::{ProviderPoolOption, UiV2AppStore};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderModelProbeStatus {
    Probing,
    Ok,
    Err,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderModelProbeState {
    pub status: ProviderModelProbeStatus,
    pub latency_ms: Option<u64>,
    pub reply_preview: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEditorDraft {
    pub is_new: bool,
    pub editing_id: String,
    pub id: String,
    pub label: String,
    pub kind: String,
    pub protocol: String,
    pub base_url: String,
    pub api_key: String,
    pub has_api_key: bool,
    pub enabled: bool,
    pub default_model: String,
    pub models: Vec<String>,
    pub model_filter: String,
    pub new_model_input: String,
    pub max_tokens: u64,
    pub first_response_timeout_ms: u64,
    pub timeout_ms: String,
    pub max_in_flight: String,
    pub send_prompt_cache_key: String,
    pub prompt_cache_retention: String,
    pub anthropic_cache_ttl: String,
    pub headers_json: String,
    pub oauth_authorized: bool,
    pub oauth_email: String,
    pub show_advanced: bool,
    pub show_api_key: bool,
    pub dirty: bool,
    pub saving: bool,
    pub discovering: bool,
    pub discover_notice: Option<String>,
    pub discover_error: Option<String>,
    pub mobile_detail_open: bool,
}

impl Default for ProviderEditorDraft {
    fn default() -> Self {
        Self {
            is_new: false,
            editing_id: String::new(),
            id: String::new(),
            label: String::new(),
            kind: "http".to_string(),
            protocol: "responses".to_string(),
            base_url: String::new(),
            api_key: String::new(),
            has_api_key: false,
            enabled: true,
            default_model: String::new(),
            models: Vec::new(),
            model_filter: String::new(),
            new_model_input: String::new(),
            max_tokens: 32_768,
            first_response_timeout_ms: 90_000,
            timeout_ms: String::new(),
            max_in_flight: String::new(),
            send_prompt_cache_key: String::new(),
            prompt_cache_retention: String::new(),
            anthropic_cache_ttl: String::new(),
            headers_json: String::new(),
            oauth_authorized: false,
            oauth_email: String::new(),
            show_advanced: false,
            show_api_key: false,
            dirty: false,
            saving: false,
            discovering: false,
            discover_notice: None,
            discover_error: None,
            mobile_detail_open: false,
        }
    }
}

fn format_headers_json(headers: &BTreeMap<String, String>) -> String {
    if headers.is_empty() {
        return String::new();
    }
    serde_json::to_string_pretty(headers).unwrap_or_default()
}

fn parse_headers_json(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let val: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("Headers JSON 格式错误：{e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("Headers 必须是 JSON 对象（例如 {\"X-Custom\": \"val\"}）".to_string());
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let s = match v {
            Value::String(s) => s.trim().to_string(),
            Value::Null => continue,
            other => other.to_string(),
        };
        out.insert(key.to_string(), s);
    }
    Ok(out)
}

fn draft_from_pool_option(p: &ProviderPoolOption, preserve_ui_flags: Option<&ProviderEditorDraft>) -> ProviderEditorDraft {
    let default_model = if !p.default_model.trim().is_empty() {
        p.default_model.trim().to_string()
    } else {
        p.models.first().cloned().unwrap_or_default()
    };
    let proto = if p.protocol.trim().is_empty() {
        if p.kind == "codex-oauth" {
            "codex-responses".to_string()
        } else {
            "responses".to_string()
        }
    } else {
        normalize_editor_protocol(&p.protocol).to_string()
    };
    let (show_adv, show_key, filter, mobile_open, disc_notice, disc_err) = match preserve_ui_flags {
        Some(prev) => (
            prev.show_advanced,
            prev.show_api_key,
            prev.model_filter.clone(),
            prev.mobile_detail_open,
            prev.discover_notice.clone(),
            prev.discover_error.clone(),
        ),
        None => (false, false, String::new(), true, None, None),
    };
    ProviderEditorDraft {
        is_new: false,
        editing_id: p.id.clone(),
        id: p.id.clone(),
        label: p.label.clone(),
        kind: if p.kind.trim().is_empty() { "http".to_string() } else { p.kind.clone() },
        protocol: proto,
        base_url: p.base_url.clone(),
        api_key: String::new(),
        has_api_key: p.has_api_key,
        enabled: p.enabled,
        default_model,
        models: p.models.clone(),
        model_filter: filter,
        new_model_input: String::new(),
        max_tokens: if p.max_tokens > 0 { p.max_tokens } else { 32_768 },
        first_response_timeout_ms: if p.first_response_timeout_ms > 0 {
            p.first_response_timeout_ms
        } else {
            90_000
        },
        timeout_ms: p.timeout_ms.filter(|&v| v > 0).map(|v| v.to_string()).unwrap_or_default(),
        max_in_flight: p.max_in_flight.map(|v| v.to_string()).unwrap_or_default(),
        send_prompt_cache_key: match p.send_prompt_cache_key {
            Some(true) => "true".to_string(),
            Some(false) => "false".to_string(),
            None => String::new(),
        },
        prompt_cache_retention: p.prompt_cache_retention.clone(),
        anthropic_cache_ttl: p.anthropic_cache_ttl.clone(),
        headers_json: format_headers_json(&p.headers),
        oauth_authorized: p.oauth_authorized,
        oauth_email: p.oauth_email.clone(),
        show_advanced: show_adv,
        show_api_key: show_key,
        dirty: false,
        saving: false,
        discovering: false,
        discover_notice: disc_notice,
        discover_error: disc_err,
        mobile_detail_open: mobile_open,
    }
}

pub fn normalize_editor_protocol(raw: &str) -> &str {
    match raw.trim() {
        "chat-completions" | "openai-chat" => "openai-chat",
        "anthropic-messages" | "anthropic" => "anthropic",
        "codex-responses" => "codex-responses",
        _ => "responses",
    }
}

pub fn provider_probe_key(draft: &ProviderEditorDraft) -> String {
    let eid = draft.editing_id.trim();
    if !eid.is_empty() {
        return eid.to_string();
    }
    let id = draft.id.trim();
    if !id.is_empty() {
        return id.to_string();
    }
    "__draft__".to_string()
}

pub fn open_provider_editor_existing(store: &mut UiV2AppStore, provider_id: &str) {
    let pid = provider_id.trim();
    if let Some(entry) = store.provider_pool.iter().find(|p| p.id == pid) {
        let next = draft_from_pool_option(entry, None);
        store.provider_editor = next;
    }
}

pub fn open_provider_editor_new(store: &mut UiV2AppStore) {
    store.provider_editor = ProviderEditorDraft {
        is_new: true,
        mobile_detail_open: true,
        ..ProviderEditorDraft::default()
    };
}

pub fn reset_provider_editor_draft(store: &mut UiV2AppStore) {
    if store.provider_editor.is_new {
        open_provider_editor_new(store);
    } else {
        let target = store.provider_editor.editing_id.clone();
        if let Some(entry) = store.provider_pool.iter().find(|p| p.id == target) {
            store.provider_editor = draft_from_pool_option(entry, None);
        } else {
            ensure_provider_editor_selected(store);
        }
    }
}

pub fn ensure_provider_editor_selected(store: &mut UiV2AppStore) {
    if store.provider_editor.is_new {
        return;
    }
    let current_id = store.provider_editor.editing_id.trim().to_string();
    if !current_id.is_empty() {
        if let Some(entry) = store.provider_pool.iter().find(|p| p.id == current_id) {
            if !store.provider_editor.dirty && !store.provider_editor.saving {
                let prev = store.provider_editor.clone();
                store.provider_editor = draft_from_pool_option(entry, Some(&prev));
            }
            return;
        }
    }
    if store.active_center_tab != "providers" && current_id.is_empty() {
        return;
    }
    let preferred = if !store.default_provider_id.trim().is_empty() {
        store
            .provider_pool
            .iter()
            .find(|p| p.id == store.default_provider_id)
    } else {
        None
    };
    if let Some(entry) = preferred.or_else(|| store.provider_pool.first()) {
        let mut next = draft_from_pool_option(entry, None);
        next.mobile_detail_open = store.provider_editor.mobile_detail_open;
        store.provider_editor = next;
    } else if store.active_center_tab == "providers" {
        store.provider_editor = ProviderEditorDraft {
            is_new: true,
            mobile_detail_open: store.provider_editor.mobile_detail_open,
            ..ProviderEditorDraft::default()
        };
    }
}

pub fn set_provider_editor_field(store: &mut UiV2AppStore, field: &str, value: &str) {
    let d = &mut store.provider_editor;
    match field.trim() {
        "id" => {
            if d.is_new {
                let next = value.trim().to_string();
                if d.id != next {
                    d.id = next;
                    d.dirty = true;
                }
            }
        }
        "label" => {
            if d.label != value {
                d.label = value.to_string();
                d.dirty = true;
            }
        }
        "kind" => {
            let next_kind = value.trim().to_string();
            if d.kind != next_kind {
                d.kind = next_kind.clone();
                if next_kind == "codex-oauth" {
                    d.protocol = "codex-responses".to_string();
                } else if d.protocol == "codex-responses" {
                    d.protocol = "responses".to_string();
                }
                d.dirty = true;
            }
        }
        "protocol" => {
            let next = value.trim().to_string();
            if d.protocol != next {
                d.protocol = next;
                d.dirty = true;
            }
        }
        "base_url" | "baseUrl" => {
            let next = value.trim().to_string();
            if d.base_url != next {
                d.base_url = next;
                d.dirty = true;
            }
        }
        "api_key" | "apiKey" => {
            if d.api_key != value {
                d.api_key = value.to_string();
                if !value.is_empty() {
                    d.dirty = true;
                }
            }
        }
        "enabled" => {
            let next = matches!(value.trim(), "true" | "1" | "on");
            if d.enabled != next {
                d.enabled = next;
                d.dirty = true;
            }
        }
        "max_tokens" | "maxTokens" => {
            if let Ok(n) = value.trim().parse::<u64>() {
                let next = n.max(1024);
                if d.max_tokens != next {
                    d.max_tokens = next;
                    d.dirty = true;
                }
            }
        }
        "first_response_timeout_ms" | "firstResponseTimeoutMs" => {
            if let Ok(n) = value.trim().parse::<u64>() {
                if d.first_response_timeout_ms != n {
                    d.first_response_timeout_ms = n;
                    d.dirty = true;
                }
            }
        }
        "timeout_ms" | "timeoutMs" => {
            let next = value.trim().to_string();
            if d.timeout_ms != next {
                d.timeout_ms = next;
                d.dirty = true;
            }
        }
        "max_in_flight" | "maxInFlight" => {
            let next = value.trim().to_string();
            if d.max_in_flight != next {
                d.max_in_flight = next;
                d.dirty = true;
            }
        }
        "send_prompt_cache_key" | "sendPromptCacheKey" => {
            let next = value.trim().to_string();
            if d.send_prompt_cache_key != next {
                d.send_prompt_cache_key = next;
                d.dirty = true;
            }
        }
        "prompt_cache_retention" | "promptCacheRetention" => {
            let next = value.trim().to_string();
            if d.prompt_cache_retention != next {
                d.prompt_cache_retention = next;
                d.dirty = true;
            }
        }
        "anthropic_cache_ttl" | "anthropicCacheTtl" => {
            let next = value.trim().to_string();
            if d.anthropic_cache_ttl != next {
                d.anthropic_cache_ttl = next;
                d.dirty = true;
            }
        }
        "headers_json" | "headersJson" => {
            if d.headers_json != value {
                d.headers_json = value.to_string();
                d.dirty = true;
            }
        }
        "model_filter" | "modelFilter" => {
            d.model_filter = value.to_string();
        }
        "new_model_input" | "newModelInput" => {
            d.new_model_input = value.to_string();
        }
        _ => {}
    }
}

pub fn apply_provider_editor_json_patch(store: &mut UiV2AppStore, raw_json: &str) {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };
    for (k, v) in obj {
        if let Some(s) = v.as_str() {
            set_provider_editor_field(store, &k, s);
        } else if let Some(b) = v.as_bool() {
            set_provider_editor_field(store, &k, if b { "true" } else { "false" });
        } else if let Some(n) = v.as_u64() {
            set_provider_editor_field(store, &k, &n.to_string());
        }
    }
}

pub fn merge_discovered_models_into_draft(store: &mut UiV2AppStore, fetched: &[String]) -> usize {
    let d = &mut store.provider_editor;
    let mut added = 0usize;
    for raw in fetched {
        let model = raw.trim();
        if !model.is_empty() && !d.models.iter().any(|existing| existing == model) {
            d.models.push(model.to_string());
            added += 1;
        }
    }
    if d.default_model.trim().is_empty() {
        if let Some(first) = d.models.first() {
            d.default_model = first.clone();
        }
    }
    if added > 0 {
        d.dirty = true;
    }
    added
}

pub fn add_model_to_draft(store: &mut UiV2AppStore, raw: &str) -> bool {
    let d = &mut store.provider_editor;
    let source = if raw.trim().is_empty() {
        d.new_model_input.clone()
    } else {
        raw.to_string()
    };
    let mut added = 0usize;
    for part in source.split([',', '\n']) {
        let model = part.trim();
        if !model.is_empty() && !d.models.iter().any(|existing| existing == model) {
            d.models.push(model.to_string());
            added += 1;
        }
    }
    if d.default_model.trim().is_empty() {
        if let Some(first) = d.models.first() {
            d.default_model = first.clone();
        }
    }
    d.new_model_input.clear();
    if added > 0 {
        d.dirty = true;
    }
    added > 0
}

pub fn remove_model_from_draft(store: &mut UiV2AppStore, model: &str) -> bool {
    let target = model.trim();
    if target.is_empty() {
        return false;
    }
    let d = &mut store.provider_editor;
    let before = d.models.len();
    d.models.retain(|m| m != target);
    let removed = d.models.len() != before;
    if d.default_model.trim() == target {
        d.default_model = d.models.first().cloned().unwrap_or_default();
        d.dirty = true;
    }
    if removed {
        d.dirty = true;
    }
    removed
}

pub fn set_draft_default_model(store: &mut UiV2AppStore, model: &str) {
    let target = model.trim();
    if target.is_empty() {
        return;
    }
    let d = &mut store.provider_editor;
    if !d.models.iter().any(|m| m == target) {
        d.models.push(target.to_string());
    }
    d.default_model = target.to_string();
    d.dirty = true;
}

pub fn clear_draft_models(store: &mut UiV2AppStore) {
    let d = &mut store.provider_editor;
    if !d.models.is_empty() || !d.default_model.is_empty() {
        d.models.clear();
        d.default_model.clear();
        d.dirty = true;
    }
}

pub fn mark_draft_saved(store: &mut UiV2AppStore, val: &Value) {
    let d = &mut store.provider_editor;
    d.saving = false;
    d.dirty = false;
    let saved_id = d.id.trim().to_string();
    if !saved_id.is_empty() {
        d.editing_id = saved_id.clone();
        d.is_new = false;
    }
    if !d.api_key.trim().is_empty() {
        d.has_api_key = true;
    }
    d.api_key.clear();
    if let Some(pool) = val.get("pool").and_then(Value::as_array) {
        if pool
            .iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(saved_id.as_str()))
            .and_then(|e| e.get("hasApiKey").and_then(Value::as_bool))
            == Some(true)
        {
            d.has_api_key = true;
        }
    }
}

pub fn handle_draft_discover_response(store: &mut UiV2AppStore, val: &Value) {
    store.provider_editor.discovering = false;
    if val.get("ok").and_then(Value::as_bool) == Some(false) {
        let err = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("拉取模型列表失败")
            .to_string();
        store.provider_editor.discover_notice = None;
        store.provider_editor.discover_error = Some(err);
        return;
    }
    let fetched: Vec<String> = val
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("id").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    store.provider_editor.discover_error = None;
    if fetched.is_empty() {
        store.provider_editor.discover_notice = Some(
            "接口返回空模型列表，请检查 Base URL / API Key 或手动添加模型".to_string(),
        );
        return;
    }
    let added = merge_discovered_models_into_draft(store, &fetched);
    store.provider_editor.discover_notice = Some(format!(
        "已拉取 {} 个模型（新增 {} 个），可删除不想展示的模型后点击「保存配置」",
        fetched.len(),
        added
    ));
}

pub fn handle_model_probe_response(store: &mut UiV2AppStore, tag: &str, val: &Value) {
    let tracked = store.provider_probe_inflight_tags.remove(tag);
    let resp_model = val
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let Some((pkey, model)) = tracked.or_else(|| {
        resp_model.map(|m| (provider_probe_key(&store.provider_editor), m))
    }) else {
        return;
    };
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let latency_ms = val.get("latencyMs").and_then(Value::as_u64);
    let reply_preview = val
        .get("replyPreview")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let error = val
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    store.provider_model_probes.insert(
        (pkey, model.clone()),
        ProviderModelProbeState {
            status: if ok {
                ProviderModelProbeStatus::Ok
            } else {
                ProviderModelProbeStatus::Err
            },
            latency_ms,
            reply_preview,
            error,
        },
    );
    store.remote_flags.status_notice = Some(if ok {
        match latency_ms {
            Some(ms) => format!("模型 `{model}` 探活成功（{ms}ms）"),
            None => format!("模型 `{model}` 探活成功"),
        }
    } else {
        match latency_ms {
            Some(ms) => format!("模型 `{model}` 探活失败（{ms}ms）"),
            None => format!("模型 `{model}` 探活失败"),
        }
    });
}

pub fn handle_model_probe_http_error(store: &mut UiV2AppStore, tag: &str, err_msg: String) {
    if let Some((pkey, model)) = store.provider_probe_inflight_tags.remove(tag) {
        store.remote_flags.status_notice = Some(format!("模型 `{model}` 探活失败"));
        store.provider_model_probes.insert(
            (pkey, model),
            ProviderModelProbeState {
                status: ProviderModelProbeStatus::Err,
                latency_ms: None,
                reply_preview: String::new(),
                error: err_msg,
            },
        );
    }
}

pub fn build_provider_upsert_json_fields(draft: &ProviderEditorDraft) -> Result<String, String> {
    let id = if !draft.is_new && !draft.editing_id.trim().is_empty() {
        draft.editing_id.trim().to_string()
    } else {
        draft.id.trim().to_string()
    };
    if id.is_empty() {
        return Err("请先填写唯一的 Provider ID".to_string());
    }
    let headers = parse_headers_json(&draft.headers_json)?;
    let mut map = Map::new();
    map.insert("id".to_string(), Value::String(id.clone()));
    let label = draft.label.trim();
    map.insert(
        "label".to_string(),
        Value::String(if label.is_empty() {
            id
        } else {
            label.to_string()
        }),
    );
    let kind = draft.kind.trim();
    map.insert(
        "kind".to_string(),
        Value::String(if kind.is_empty() {
            "http".to_string()
        } else {
            kind.to_string()
        }),
    );
    let proto = draft.protocol.trim();
    if !proto.is_empty() {
        map.insert("protocol".to_string(), Value::String(proto.to_string()));
    }
    map.insert("enabled".to_string(), Value::Bool(draft.enabled));
    let base_url = draft.base_url.trim();
    if !base_url.is_empty() {
        map.insert("baseUrl".to_string(), Value::String(base_url.to_string()));
    }
    // Only emit apiKey when non-empty so blank preserves the existing secret on disk.
    let api_key = draft.api_key.trim();
    if !api_key.is_empty() {
        map.insert("apiKey".to_string(), Value::String(api_key.to_string()));
    }
    // Always emit the exact curated models array (including `[]`) so deletions persist.
    let clean_models: Vec<Value> = draft
        .models
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    let effective_default = if clean_models.is_empty() {
        String::new()
    } else if clean_models
        .iter()
        .any(|v| v.as_str() == Some(draft.default_model.trim()))
    {
        draft.default_model.trim().to_string()
    } else {
        clean_models
            .first()
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    map.insert("models".to_string(), Value::Array(clean_models));
    if !effective_default.is_empty() {
        map.insert("model".to_string(), Value::String(effective_default));
    }
    if draft.max_tokens > 0 {
        map.insert(
            "maxTokens".to_string(),
            Value::Number(draft.max_tokens.into()),
        );
    }
    if draft.first_response_timeout_ms > 0 {
        map.insert(
            "firstResponseTimeoutMs".to_string(),
            Value::Number(draft.first_response_timeout_ms.into()),
        );
    }
    let timeout_trim = draft.timeout_ms.trim();
    if !timeout_trim.is_empty() {
        let parsed = timeout_trim
            .parse::<u64>()
            .map_err(|_| "timeoutMs 必须为正整数（毫秒）".to_string())?;
        if parsed > 0 {
            map.insert("timeoutMs".to_string(), Value::Number(parsed.into()));
        }
    }
    let inflight_trim = draft.max_in_flight.trim();
    if inflight_trim.is_empty() {
        map.insert("maxInFlight".to_string(), Value::Null);
    } else {
        let parsed = inflight_trim
            .parse::<u64>()
            .map_err(|_| "maxInFlight 必须为非负整数".to_string())?;
        map.insert("maxInFlight".to_string(), Value::Number(parsed.into()));
    }
    if !headers.is_empty() {
        let h_map: Map<String, Value> = headers
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        map.insert("headers".to_string(), Value::Object(h_map));
    }
    match draft.send_prompt_cache_key.trim() {
        "true" => {
            map.insert("sendPromptCacheKey".to_string(), Value::Bool(true));
        }
        "false" => {
            map.insert("sendPromptCacheKey".to_string(), Value::Bool(false));
        }
        _ => {}
    }
    let pcr = draft.prompt_cache_retention.trim();
    if !pcr.is_empty() {
        map.insert(
            "promptCacheRetention".to_string(),
            Value::String(pcr.to_string()),
        );
    }
    let acttl = draft.anthropic_cache_ttl.trim();
    if !acttl.is_empty() {
        map.insert(
            "anthropicCacheTtl".to_string(),
            Value::String(acttl.to_string()),
        );
    }
    encode_object_inner(&map)
}

fn base_provider_req_map(draft: &ProviderEditorDraft) -> Map<String, Value> {
    let mut map = Map::new();
    if !draft.is_new && !draft.editing_id.trim().is_empty() {
        map.insert(
            "id".to_string(),
            Value::String(draft.editing_id.trim().to_string()),
        );
    }
    map.insert(
        "kind".to_string(),
        Value::String(if draft.kind.trim().is_empty() {
            "http".to_string()
        } else {
            draft.kind.trim().to_string()
        }),
    );
    if !draft.protocol.trim().is_empty() {
        map.insert(
            "protocol".to_string(),
            Value::String(draft.protocol.trim().to_string()),
        );
    }
    if !draft.base_url.trim().is_empty() {
        map.insert(
            "baseUrl".to_string(),
            Value::String(draft.base_url.trim().to_string()),
        );
    }
    if !draft.api_key.trim().is_empty() {
        map.insert(
            "apiKey".to_string(),
            Value::String(draft.api_key.trim().to_string()),
        );
    }
    if let Ok(headers) = parse_headers_json(&draft.headers_json) {
        if !headers.is_empty() {
            let h_map: Map<String, Value> = headers
                .into_iter()
                .map(|(k, v)| (k, Value::String(v)))
                .collect();
            map.insert("headers".to_string(), Value::Object(h_map));
        }
    }
    map
}

pub fn build_provider_discover_json_fields(draft: &ProviderEditorDraft) -> String {
    let mut map = base_provider_req_map(draft);
    map.insert("persist".to_string(), Value::Bool(false));
    encode_object_inner(&map).unwrap_or_default()
}

pub fn build_provider_probe_json_fields(draft: &ProviderEditorDraft, model: &str) -> String {
    let mut map = base_provider_req_map(draft);
    let clean_model = model.trim();
    if !clean_model.is_empty() {
        map.insert("model".to_string(), Value::String(clean_model.to_string()));
    }
    encode_object_inner(&map).unwrap_or_default()
}

fn encode_object_inner(map: &Map<String, Value>) -> Result<String, String> {
    let json = serde_json::to_string(&Value::Object(map.clone()))
        .map_err(|e| format!("序列化请求失败：{e}"))?;
    Ok(json
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or("")
        .to_string())
}
