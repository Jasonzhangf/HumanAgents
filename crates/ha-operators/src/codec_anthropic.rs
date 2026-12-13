use futures_util::StreamExt;
use ha_types::{MessageRole, ModelEvent, ModelRequest};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;

/// Independent Anthropic Messages API (`/v1/messages`) codec with ephemeral cache breakpoints,
/// alternating tool_result merging, and base64 vision image support.
pub(crate) async fn anthropic_codec_op(
    client: &Client,
    req: &ModelRequest,
    first_response: crate::first_response_timeout_op::FirstResponseSignal,
    mut on_event: impl FnMut(ModelEvent),
) {
    let base = req.endpoint.base_url.trim_end_matches('/');
    let url = if base.ends_with("/messages") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };
    // Trust-boundary invariant: ensure 1:1 `tool_use` / `tool_result` pairing before wire encoding.
    let sanitized_owned;
    let effective_messages: &[ha_types::ModelMessage] =
        if crate::context_op::has_unpaired_tool_calls(&req.messages) {
            let mut cloned = req.messages.clone();
            let _ = crate::context_op::sanitize_tool_call_pairing(&mut cloned);
            sanitized_owned = cloned;
            &sanitized_owned
        } else {
            &req.messages
        };
    let wire_to_internal = crate::tool_wire_op::build_wire_tool_name_map(&req.tools, effective_messages);
    let system_text = effective_messages
        .iter()
        .filter(|m| m.role == MessageRole::System)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut non_system: Vec<Value> = Vec::new();
    for m in effective_messages {
        match m.role {
            MessageRole::System => continue,
            MessageRole::Tool => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.as_deref().unwrap_or("tool"),
                    "content": m.content,
                });
                let can_merge = non_system.last().and_then(|prev| {
                    let is_user = prev.get("role").and_then(|r| r.as_str()) == Some("user");
                    let all_tool = prev
                        .get("content")
                        .and_then(|c| c.as_array())
                        .map(|arr| !arr.is_empty() && arr.iter().all(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result")))
                        .unwrap_or(false);
                    Some(is_user && all_tool)
                }).unwrap_or(false);
                if can_merge {
                    if let Some(arr) = non_system.last_mut().and_then(|p| p.get_mut("content")).and_then(|c| c.as_array_mut()) {
                        arr.push(block);
                    }
                } else {
                    non_system.push(json!({ "role": "user", "content": [block] }));
                }
            }
            MessageRole::Assistant if !m.tool_calls.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.call_id,
                        "name": crate::tool_wire_op::encode_codex_tool_name(&tc.name),
                        "input": tc.arguments,
                    }));
                }
                non_system.push(json!({ "role": "assistant", "content": blocks }));
            }
            MessageRole::User if !m.images.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                for img in &m.images {
                    if img.data_url.is_empty() {
                        continue;
                    }
                    let base64 = img
                        .data_url
                        .split_once(',')
                        .map(|(_, b)| b)
                        .unwrap_or(img.data_url.as_str());
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": if img.mime_type.is_empty() { "image/png" } else { img.mime_type.as_str() },
                            "data": base64,
                        }
                    }));
                }
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                non_system.push(json!({ "role": "user", "content": blocks }));
            }
            _ => {
                let role_str = if m.role == MessageRole::Assistant { "assistant" } else { "user" };
                non_system.push(json!({ "role": role_str, "content": m.content }));
            }
        }
    }

    let mark_ephemeral_cache = |msg: &mut Value| {
        if let Some(text) = msg.get("content").and_then(|c| c.as_str()).map(str::to_string) {
            if !text.is_empty() {
                msg["content"] = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": { "type": "ephemeral" }
                }]);
            }
        } else if let Some(arr) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            if let Some(last_block) = arr.last_mut() {
                last_block["cache_control"] = json!({ "type": "ephemeral" });
            }
        }
    };

    // Breakpoint 3 & 4 (within Anthropic's 4-breakpoint limit: 1=system, 2=tools,
    // 3=directive/checkpoints anchor, 4=sliding conversation tail):
    // - Breakpoint 3 anchors the last leading `user` message before any `assistant` turn so
    //   frozen memory, persona, directive, and append-only checkpoints stay cached.
    // - Breakpoint 4 marks the latest message in `non_system` (when `non_system.len() > anchor_idx + 1`)
    //   so multi-step `tool_result` loops cache the growing tail instead of freezing at `anchor_idx`.
    let anchor_idx_opt = non_system
        .iter()
        .take_while(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
        .count()
        .checked_sub(1);
    if let Some(anchor_idx) = anchor_idx_opt {
        if let Some(anchor_msg) = non_system.get_mut(anchor_idx) {
            mark_ephemeral_cache(anchor_msg);
        }
    }
    if let Some(tail_idx) = non_system.len().checked_sub(1) {
        let distinct_from_anchor = anchor_idx_opt.map(|a| tail_idx > a).unwrap_or(true);
        if distinct_from_anchor {
            if let Some(tail_msg) = non_system.get_mut(tail_idx) {
                mark_ephemeral_cache(tail_msg);
            }
        }
    }

    let mut body = json!({
        "model": req.endpoint.model,
        "max_tokens": 4096,
        "stream": req.stream,
        "messages": non_system,
    });
    if let Some(eff) = req.endpoint.reasoning_effort.as_deref() {
        if let Some(budget) = crate::provider_routing_op::map_anthropic_thinking_budget(
            &req.endpoint.model,
            eff,
        ) {
            body["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": budget,
            });
            body["max_tokens"] = Value::from(budget.saturating_add(4096));
        }
    }
    if !system_text.is_empty() {
        body["system"] = json!([{
            "type": "text",
            "text": system_text,
            "cache_control": { "type": "ephemeral" },
        }]);
    }
    if !req.tools.is_empty() {
        let last_idx = req.tools.len() - 1;
        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let mut obj = json!({
                    "name": crate::tool_wire_op::encode_codex_tool_name(&t.name),
                    "description": t.description,
                    "input_schema": t.parameters,
                });
                if idx == last_idx {
                    obj["cache_control"] = json!({ "type": "ephemeral" });
                }
                obj
            })
            .collect();
        body["tools"] = Value::Array(tools_json);
    }

    let header_timeout = Duration::from_millis(req.endpoint.timeout_ms.unwrap_or(120_000));
    let mut builder = client
        .post(&url)
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01");
    // Do not set reqwest total-request `.timeout(...)` on SSE streams; guard headers + per-chunk idle separately.
    if !req.stream {
        builder = builder.timeout(header_timeout);
    }
    if let Some(key) = &req.endpoint.api_key {
        builder = builder.header("x-api-key", key);
    }
    for (hk, hv) in &req.endpoint.extra_headers {
        builder = builder.header(hk, hv);
    }

    let resp = match tokio::time::timeout(header_timeout, builder.json(&body).send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(err)) => {
            on_event(ModelEvent::Error {
                code: "provider.network".into(),
                message: err.to_string(),
                retryable: true,
            });
            return;
        }
        Err(_) => {
            on_event(ModelEvent::Error {
                code: "provider.header_timeout".into(),
                message: format!(
                    "Anthropic HTTP header timeout after {}ms before response started",
                    header_timeout.as_millis()
                ),
                retryable: true,
            });
            return;
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let code = status.as_u16();
        let text = resp.text().await.unwrap_or_default();
        on_event(ModelEvent::Error {
            code: format!("provider.{code}"),
            message: if text.is_empty() { format!("Anthropic HTTP {code}") } else { text },
            retryable: code == 429 || code >= 500,
        });
        return;
    }

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if !content_type.contains("text/event-stream") {
        let Ok(data) = resp.json::<Value>().await else {
            on_event(ModelEvent::Error {
                code: "provider.parse".into(),
                message: "invalid JSON from /v1/messages".into(),
                retryable: true,
            });
            return;
        };
        for ev in crate::stream_fold_op::fold_anthropic_json_response(&data, &wire_to_internal) {
            on_event(ev);
        }
        return;
    }

    let mut acc = crate::stream_fold_op::AnthropicStreamAccumulator::new();
    let mut buf = String::new();
    let chunk_idle_timeout = Duration::from_millis(
        req.endpoint
            .timeout_ms
            .unwrap_or(90_000)
            .clamp(50, 120_000),
    );
    let mut stream = resp.bytes_stream();

    loop {
        let next_chunk = match tokio::time::timeout(chunk_idle_timeout, stream.next()).await {
            Ok(Some(res)) => res,
            Ok(None) => break,
            Err(_) => {
                on_event(ModelEvent::Error {
                    code: "provider.stream_idle_timeout".into(),
                    message: format!(
                        "Anthropic SSE stream idle timeout after {}s with no bytes received",
                        chunk_idle_timeout.as_secs()
                    ),
                    retryable: true,
                });
                return;
            }
        };
        let bytes = match next_chunk {
            Ok(b) => b,
            Err(err) => {
                on_event(ModelEvent::Error {
                    code: "provider.stream_error".into(),
                    message: format!("Anthropic SSE stream read error: {err}"),
                    retryable: true,
                });
                return;
            }
        };
        buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(pos) = buf.find('\n') {
            let line = buf[..pos].trim().to_string();
            buf = buf[pos + 1..].to_string();
            let Some(raw) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if raw.is_empty() || raw == "[DONE]" {
                continue;
            }
            let Ok(evt) = serde_json::from_str::<Value>(raw) else {
                continue;
            };
            if is_first_tool_response_event(&evt) {
                first_response.notify();
            }
            for ev in acc.fold_sse_event(&evt, &wire_to_internal) {
                on_event(ev);
            }
        }
    }

    on_event(acc.into_completed_event());
}

fn is_first_tool_response_event(event: &Value) -> bool {
    match event.get("type").and_then(Value::as_str) {
        Some("content_block_start") => event
            .get("content_block")
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str)
            == Some("tool_use"),
        Some("content_block_delta") => event
            .get("delta")
            .filter(|delta| {
                delta.get("type").and_then(Value::as_str) == Some("input_json_delta")
            })
            .and_then(|delta| delta.get("partial_json"))
            .and_then(Value::as_str)
            .is_some_and(|partial| !partial.trim().is_empty()),
        _ => false,
    }
}
