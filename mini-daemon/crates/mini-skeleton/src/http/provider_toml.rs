//! Surgical line-preserving TOML editor for `~/.humanagent/config.toml`.
//! Preserves `[[agents]]`, comments, blank lines, and all unrelated sections verbatim.

use crate::http::legacy_compat::sanitize_provider_pool;
use crate::runtime::MiniRuntime;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;

/// Format a JSON scalar or string array as a TOML value literal.
pub(crate) fn format_toml_value(val: &Value) -> Option<String> {
    match val {
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => serde_json::to_string(s).ok(),
        Value::Array(arr) => {
            let mut items = Vec::with_capacity(arr.len());
            for item in arr {
                items.push(format_toml_value(item)?);
            }
            Some(format!("[{}]", items.join(", ")))
        }
        _ => None,
    }
}

fn is_toml_section_header(trimmed: &str) -> bool {
    trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2
}

fn extract_header_name(trimmed: &str) -> Option<&str> {
    if trimmed.starts_with("[[") || !is_toml_section_header(trimmed) {
        return None;
    }
    Some(trimmed[1..trimmed.len() - 1].trim())
}

fn extract_assignment_key(trimmed: &str) -> Option<&str> {
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let eq = trimmed.find('=')?;
    if eq == 0 {
        return None;
    }
    Some(trimmed[..eq].trim().trim_matches('"').trim_matches('\''))
}

fn key_matches_any(key: &str, targets: &[&str]) -> bool {
    targets.iter().any(|t| *t == key)
}

/// Upsert top-level keys (before the first `[section]` header) while preserving all sections verbatim.
pub(crate) fn upsert_toml_top_level_keys(raw: &str, updates: &[(String, String)]) -> String {
    if updates.is_empty() {
        return raw.to_string();
    }
    let mut lines: Vec<String> = raw.lines().map(ToOwned::to_owned).collect();
    let first_section = lines
        .iter()
        .position(|l| is_toml_section_header(l.trim()))
        .unwrap_or(lines.len());
    let mut applied = vec![false; updates.len()];
    for line in lines.iter_mut().take(first_section) {
        if let Some(k) = extract_assignment_key(line.trim()) {
            if let Some(idx) = updates.iter().position(|(uk, _)| uk == k) {
                *line = format!("{} = {}", updates[idx].0, updates[idx].1);
                applied[idx] = true;
            }
        }
    }
    let mut insert_at = first_section;
    while insert_at > 0 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }
    for (idx, (uk, uv)) in updates.iter().enumerate() {
        if !applied[idx] {
            lines.insert(insert_at, format!("{uk} = {uv}"));
            insert_at += 1;
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Upsert/remove keys inside `[section_header]`, preserving comments, `[[agents]]`, and all other sections.
pub(crate) fn upsert_toml_section_keys(
    raw: &str,
    section_header: &str,
    updates: &[(String, String)],
    remove_keys: &[&str],
) -> String {
    let mut lines: Vec<String> = raw.lines().map(ToOwned::to_owned).collect();
    let mut sec_start: Option<usize> = None;
    let mut sec_end: usize = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(start) = sec_start {
            if i > start && is_toml_section_header(trimmed) {
                sec_end = i;
                break;
            }
        } else if extract_header_name(trimmed) == Some(section_header) {
            sec_start = Some(i);
        }
    }

    if let Some(start) = sec_start {
        let mut applied = vec![false; updates.len()];
        let mut kept: Vec<String> = Vec::with_capacity(sec_end - start);
        for line in &lines[start..sec_end] {
            let trimmed = line.trim();
            if let Some(k) = extract_assignment_key(trimmed) {
                if key_matches_any(k, remove_keys) {
                    continue;
                }
                if let Some(idx) = updates.iter().position(|(uk, _)| uk == k) {
                    kept.push(format!("{} = {}", updates[idx].0, updates[idx].1));
                    applied[idx] = true;
                    continue;
                }
            }
            kept.push(line.clone());
        }
        // Append unapplied keys before trailing blank lines of the section.
        let mut insert_at = kept.len();
        while insert_at > 1 && kept[insert_at - 1].trim().is_empty() {
            insert_at -= 1;
        }
        for (idx, (uk, uv)) in updates.iter().enumerate() {
            if !applied[idx] {
                kept.insert(insert_at, format!("{uk} = {uv}"));
                insert_at += 1;
            }
        }
        lines.splice(start..sec_end, kept);
    } else if !updates.is_empty() {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(format!("[{section_header}]"));
        for (uk, uv) in updates {
            lines.push(format!("{uk} = {uv}"));
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Remove `[section_header]` (and optionally sections matching a prefix like `projects.<id>.subagents.`).
pub(crate) fn remove_toml_sections(
    raw: &str,
    exact: &str,
    prefix: Option<&str>,
) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if is_toml_section_header(trimmed) {
            skipping = match extract_header_name(trimmed) {
                Some(name) => name == exact || prefix.is_some_and(|p| name.starts_with(p)),
                None => false,
            };
            if skipping {
                continue;
            }
        }
        if !skipping {
            kept.push(line);
        }
    }
    let mut out = kept.join("\n");
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn push_opt_field(
    updates: &mut Vec<(String, String)>,
    remove_keys: &mut Vec<&'static str>,
    obj: &serde_json::Map<String, Value>,
    toml_key: &'static str,
    aliases: &'static [&'static str],
    skip_empty_str: bool,
) {
    for &alias in aliases {
        if let Some(val) = obj.get(alias) {
            if val.is_null() {
                if !skip_empty_str {
                    for &a in aliases {
                        remove_keys.push(a);
                    }
                    remove_keys.push(toml_key);
                }
                return;
            }
            if let Some(s) = val.as_str() {
                if skip_empty_str && s.trim().is_empty() {
                    return;
                }
                if s.trim().is_empty() && !skip_empty_str {
                    for &a in aliases {
                        remove_keys.push(a);
                    }
                    remove_keys.push(toml_key);
                    return;
                }
            }
            if let Some(formatted) = format_toml_value(val) {
                updates.push((toml_key.to_string(), formatted));
                for &a in aliases {
                    if a != toml_key {
                        remove_keys.push(a);
                    }
                }
            }
            return;
        }
    }
}

fn collect_subagent_updates(
    obj: &serde_json::Map<String, Value>,
) -> (Vec<(String, String)>, Vec<&'static str>) {
    let mut updates = Vec::new();
    let mut remove_keys = Vec::new();
    let specs: &[(&'static str, &'static [&'static str])] = &[
        ("provider", &["provider", "defaultProvider", "default_provider"]),
        ("model", &["model", "defaultModel", "default_model"]),
        ("effort", &["effort"]),
        ("fallbackProvider", &["fallbackProvider", "fallback_provider"]),
        ("fallbackModel", &["fallbackModel", "fallback_model"]),
        ("fallbackProviders", &["fallbackProviders", "fallback_providers"]),
        ("failoverStrategy", &["failoverStrategy", "failover_strategy"]),
    ];
    for &(toml_key, aliases) in specs {
        push_opt_field(&mut updates, &mut remove_keys, obj, toml_key, aliases, false);
    }
    (updates, remove_keys)
}

fn persist_and_reload(rt: &MiniRuntime, next_toml: &str) -> Result<(), (StatusCode, String)> {
    rt.store
        .save_config_toml(next_toml)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let reloaded = rt
        .store
        .load_kernel_config_toml()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    rt.kernel_config.store(Arc::new(reloaded));
    Ok(())
}

/// Persist `config.set_playground` as top-level `playgroundDir` in `config.toml`.
pub(crate) fn set_playground_dir(rt: &MiniRuntime, dir: &str) -> Result<Value, (StatusCode, String)> {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "playgroundDir is required".to_string()));
    }
    let formatted = serde_json::to_string(trimmed)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let raw = rt
        .store
        .read_config_toml()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .unwrap_or_default();
    let next = upsert_toml_top_level_keys(&raw, &[("playgroundDir".to_string(), formatted)]);
    persist_and_reload(rt, &next)?;
    Ok(json!({ "ok": true, "op": "config.set_playground", "playgroundDir": trimmed }))
}

/// Handle `provider.upsert`, `provider.set_defaults`, and `provider.delete` against `config.toml`.
pub(crate) fn handle_provider_kernel_op(
    rt: &MiniRuntime,
    op_key: &str,
    id: &str,
    body: &Value,
) -> Result<Value, (StatusCode, String)> {
    let raw = rt
        .store
        .read_config_toml()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .unwrap_or_default();

    match super::op_dispatch_table::resolve_provider_kernel_op(op_key) {
        Some(super::op_dispatch_table::ProviderKernelOp::Upsert) => {
            let src = body
                .get("provider")
                .and_then(Value::as_object)
                .or_else(|| body.as_object())
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "provider payload must be an object".to_string()))?;
            let pid = src
                .get("id")
                .or_else(|| body.get("providerId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let t = id.trim();
                    (!t.is_empty() && t != "new" && t != "global").then_some(t)
                })
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing provider id".to_string()))?
                .to_string();

            let mut updates = Vec::new();
            let mut remove_keys = Vec::new();
            let fields: &[(&'static str, &'static [&'static str], bool)] = &[
                ("kind", &["kind"], false),
                ("label", &["label"], false),
                ("enabled", &["enabled"], false),
                ("protocol", &["protocol"], false),
                ("baseUrl", &["baseUrl", "base_url"], false),
                ("apiKey", &["apiKey", "api_key"], true),
                ("profile", &["profile"], false),
                ("model", &["model"], false),
                ("models", &["models"], false),
                ("effort", &["effort"], false),
                ("promptMode", &["promptMode", "prompt_mode"], false),
                ("customSystemPrompt", &["customSystemPrompt", "custom_system_prompt"], false),
                ("timeoutMs", &["timeoutMs", "timeout_ms"], false),
                ("firstResponseTimeoutMs", &["firstResponseTimeoutMs", "first_response_timeout_ms"], false),
                ("maxTokens", &["maxTokens", "max_tokens"], false),
                ("sendPromptCacheKey", &["sendPromptCacheKey", "send_prompt_cache_key"], false),
                ("promptCacheRetention", &["promptCacheRetention", "prompt_cache_retention"], false),
                ("anthropicCacheTtl", &["anthropicCacheTtl", "anthropic_cache_ttl"], false),
            ];
            for &(toml_key, aliases, skip_empty) in fields {
                push_opt_field(&mut updates, &mut remove_keys, src, toml_key, aliases, skip_empty);
            }
            let section = format!("providers.{pid}");
            let next = upsert_toml_section_keys(&raw, &section, &updates, &remove_keys);
            persist_and_reload(rt, &next)?;
            let (providers, _) = sanitize_provider_pool(rt);
            Ok(json!({
                "ok": true,
                "op": op_key,
                "providerId": pid,
                "providers": providers,
            }))
        }
        Some(super::op_dispatch_table::ProviderKernelOp::Delete) => {
            let pid = body
                .get("providerId")
                .or_else(|| body.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.trim());
            if pid.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "missing provider id".to_string()));
            }
            let section = format!("providers.{pid}");
            let next = remove_toml_sections(&raw, &section, None);
            persist_and_reload(rt, &next)?;
            let (providers, _) = sanitize_provider_pool(rt);
            Ok(json!({
                "ok": true,
                "op": op_key,
                "deleted": pid,
                "providers": providers,
            }))
        }
        Some(super::op_dispatch_table::ProviderKernelOp::SetDefaults) => {
            let Some(obj) = body.as_object() else {
                return Err((StatusCode::BAD_REQUEST, "body must be an object".to_string()));
            };
            let mut next = raw;
            let project_id = obj
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let role = obj
                .get("role")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let clear_project = obj
                .get("clearProjectOverride")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if let Some(pid) = project_id {
                let base_sec = format!("projects.{pid}");
                if clear_project {
                    let prefix = format!("projects.{pid}.subagents.");
                    next = remove_toml_sections(&next, &base_sec, Some(&prefix));
                } else {
                    let mut updates = Vec::new();
                    let mut remove_keys = Vec::new();
                    let pfields: &[(&'static str, &'static [&'static str])] = &[
                        ("defaultProvider", &["defaultProvider", "default_provider", "provider"]),
                        ("defaultModel", &["defaultModel", "default_model", "model"]),
                        ("defaultFallbackProvider", &["defaultFallbackProvider", "default_fallback_provider"]),
                        ("defaultFallbackModel", &["defaultFallbackModel", "default_fallback_model"]),
                        ("defaultFailoverStrategy", &["defaultFailoverStrategy", "default_failover_strategy"]),
                    ];
                    for &(tk, aliases) in pfields {
                        push_opt_field(&mut updates, &mut remove_keys, obj, tk, aliases, false);
                    }
                    if !updates.is_empty() || !remove_keys.is_empty() {
                        next = upsert_toml_section_keys(&next, &base_sec, &updates, &remove_keys);
                    }
                    if let Some(r) = role {
                        let (su, sr) = collect_subagent_updates(obj);
                        let sub_sec = format!("projects.{pid}.subagents.{r}");
                        next = upsert_toml_section_keys(&next, &sub_sec, &su, &sr);
                    }
                    if let Some(map) = obj.get("subagentDefaults").and_then(Value::as_object) {
                        for (r, rv) in map {
                            if let Some(rm) = rv.as_object() {
                                let (su, sr) = collect_subagent_updates(rm);
                                let sub_sec = format!("projects.{pid}.subagents.{r}");
                                next = upsert_toml_section_keys(&next, &sub_sec, &su, &sr);
                            }
                        }
                    }
                }
            } else if role.is_some() || obj.get("subagentDefaults").is_some() {
                if let Some(r) = role {
                    let (su, sr) = collect_subagent_updates(obj);
                    next = upsert_toml_section_keys(&next, &format!("subagents.{r}"), &su, &sr);
                }
                if let Some(map) = obj.get("subagentDefaults").and_then(Value::as_object) {
                    for (r, rv) in map {
                        if let Some(rm) = rv.as_object() {
                            let (su, sr) = collect_subagent_updates(rm);
                            next = upsert_toml_section_keys(&next, &format!("subagents.{r}"), &su, &sr);
                        }
                    }
                }
            } else {
                let mut updates = Vec::new();
                let mut remove_keys = Vec::new();
                let gfields: &[(&'static str, &'static [&'static str])] = &[
                    ("defaultProvider", &["defaultProvider", "default_provider", "default_provider_id"]),
                    ("defaultModel", &["defaultModel", "default_model", "default_model_id"]),
                    ("defaultFallbackProvider", &["defaultFallbackProvider", "default_fallback_provider"]),
                    ("defaultFallbackModel", &["defaultFallbackModel", "default_fallback_model"]),
                    ("defaultFailoverStrategy", &["defaultFailoverStrategy", "default_failover_strategy"]),
                ];
                for &(tk, aliases) in gfields {
                    push_opt_field(&mut updates, &mut remove_keys, obj, tk, aliases, false);
                }
                if !updates.is_empty() || !remove_keys.is_empty() {
                    next = upsert_toml_section_keys(&next, "provider", &updates, &remove_keys);
                }
                if let Some(gf) = obj
                    .get("globalFallbackProviders")
                    .or_else(|| obj.get("global_fallback_providers"))
                    .and_then(format_toml_value)
                {
                    next = upsert_toml_top_level_keys(
                        &next,
                        &[("globalFallbackProviders".to_string(), gf)],
                    );
                }
            }

            persist_and_reload(rt, &next)?;
            let cfg = rt.kernel_config.load();
            Ok(json!({
                "ok": true,
                "op": op_key,
                "projectId": project_id,
                "defaultProvider": cfg.default_provider_id,
                "defaultModel": cfg.default_model_id,
                "projectProviderOverrides": cfg.project_provider_overrides,
                "subagentDefaults": cfg.subagent_defaults,
            }))
        }
        None => Err((StatusCode::NOT_IMPLEMENTED, format!("KERNEL_OP_NOT_IMPLEMENTED:{op_key}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag_executor::ProviderMode;
    use crate::http::op_query::handle_op;
    use crate::runtime::MiniRuntimeConfig;
    use axum::extract::{Path as AxumPath, State};
    use axum::Json;
    use std::path::PathBuf;

    #[tokio::test]
    async fn provider_ops_preserve_agents_array_and_comments_verbatim() {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-provider-toml-{}", crate::util::now_ms()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let seed = "# top comment\n\
[[agents]]\n\
key = \"global:ceo\"\n\
role = \"ceo\"\n\n\
[serve]\n\
port = 10086\n\n\
[provider]\n\
defaultProvider = \"rcc-responses\"\n\
defaultModel = \"auto\"\n\n\
[providers.rcc-responses]\n\
kind = \"http\"\n\
baseUrl = \"http://127.0.0.1:4444\"\n\
apiKey = \"secret-keep\"\n\
model = \"auto\"\n";
        std::fs::write(dir.join("config.toml"), seed).expect("seed config.toml");

        let mut cfg = MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = ProviderMode::FakeEcho;
        let rt = MiniRuntime::boot(cfg).await.expect("boot");

        // 1. Upsert updates existing provider without wiping apiKey when omitted/empty.
        let (st, Json(up)) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "rcc-responses".into())),
            Json(json!({ "op": "upsert", "model": "gpt-5", "apiKey": "", "label": "Main RCC" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "up={up}");
        let raw_after_up = std::fs::read_to_string(dir.join("config.toml")).expect("read");
        assert!(raw_after_up.contains("# top comment"));
        assert!(raw_after_up.contains("[[agents]]"));
        assert!(raw_after_up.contains("key = \"global:ceo\""));
        assert!(raw_after_up.contains("[serve]"));
        assert!(raw_after_up.contains("apiKey = \"secret-keep\""));
        assert!(raw_after_up.contains("model = \"gpt-5\""));
        assert!(raw_after_up.contains("label = \"Main RCC\""));

        // 2. Upsert new provider + set global defaults + subagent + project override + clear.
        let (st2, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "new".into())),
            Json(json!({
                "op": "upsert",
                "id": "custom-1",
                "kind": "http",
                "baseUrl": "http://127.0.0.1:9999",
                "model": "m1",
                "enabled": true
            })),
        )
        .await;
        assert_eq!(st2, StatusCode::OK);
        assert!(rt.kernel_config.load().provider_pool.contains_key("custom-1"));

        let (st3, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "defaults".into())),
            Json(json!({ "op": "set_defaults", "defaultProvider": "custom-1", "defaultModel": "m1" })),
        )
        .await;
        assert_eq!(st3, StatusCode::OK);
        assert_eq!(rt.kernel_config.load().default_provider_id.as_deref(), Some("custom-1"));

        let (st4, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "defaults".into())),
            Json(json!({ "op": "set_defaults", "role": "worker", "provider": "custom-1", "model": "m2" })),
        )
        .await;
        assert_eq!(st4, StatusCode::OK);
        assert_eq!(
            rt.kernel_config.load().subagent_defaults.get("worker").and_then(|s| s.model.as_deref()),
            Some("m2")
        );

        let (st5, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "defaults".into())),
            Json(json!({ "op": "set_defaults", "projectId": "proj-x", "defaultProvider": "custom-1", "defaultModel": "mx" })),
        )
        .await;
        assert_eq!(st5, StatusCode::OK);
        assert!(rt.kernel_config.load().project_provider_overrides.contains_key("proj-x"));

        let (st6, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "defaults".into())),
            Json(json!({ "op": "set_defaults", "projectId": "proj-x", "clearProjectOverride": true })),
        )
        .await;
        assert_eq!(st6, StatusCode::OK);
        assert!(!rt.kernel_config.load().project_provider_overrides.contains_key("proj-x"));

        // 3. Delete provider.
        let (st7, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("provider".into(), "custom-1".into())),
            Json(json!({ "op": "delete" })),
        )
        .await;
        assert_eq!(st7, StatusCode::OK);
        assert!(!rt.kernel_config.load().provider_pool.contains_key("custom-1"));

        // 4. Playground dir preserved top-level.
        let (st8, _) = handle_op(
            State(Arc::clone(&rt)),
            AxumPath(("config".into(), "global".into())),
            Json(json!({ "op": "set_playground", "playgroundDir": "/Volumes/extension/playground" })),
        )
        .await;
        assert_eq!(st8, StatusCode::OK);
        assert_eq!(rt.kernel_config.load().playground_dir.as_deref(), Some("/Volumes/extension/playground"));

        let final_raw = std::fs::read_to_string(dir.join("config.toml")).expect("read final");
        assert!(final_raw.contains("[[agents]]"));
        assert!(final_raw.contains("[serve]"));
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }
}
