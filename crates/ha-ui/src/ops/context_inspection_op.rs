//! Context inspection drawer projection: ordered, collapsible layers and per-request context composition.
//!
//! Mirrors the V1 context panel contract: task layers are listed in prompt order (`#1..#9`), and
//! model requests are listed newest-first with their request messages/tools/response in context order.

use crate::ops::escape_html;
use crate::store::{
    DebugContextBudget, DebugContextLayerRow, DebugContextLiveContext, DebugContextLiveMessageRow,
    DebugContextLiveRoleStat, DebugContextMessageRow, DebugContextRequestView,
    DebugContextSnapshot, DebugRequestIndexRow, UiV2AppStore,
};
use pipeline_runtime::operators::mux;
use serde_json::Value;

fn truncate_text(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_string();
    }
    let mut out: String = raw.chars().take(max_chars).collect();
    out.push_str("\n…（已截断）");
    out
}

fn value_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn parse_layer_rows(arr: &[Value]) -> Vec<DebugContextLayerRow> {
    let mut rows: Vec<DebugContextLayerRow> = arr
        .iter()
        .enumerate()
        .map(|(idx, l)| DebugContextLayerRow {
            order: l
                .get("order")
                .and_then(Value::as_u64)
                .unwrap_or((idx + 1) as u64),
            layer: l
                .get("layer")
                .or_else(|| l.get("name"))
                .or_else(|| l.get("label"))
                .and_then(Value::as_str)
                .unwrap_or("上下文分层")
                .to_string(),
            role: l
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            bytes: l
                .get("bytes")
                .and_then(Value::as_u64)
                .or_else(|| l.get("estimatedTokens").and_then(Value::as_u64).map(|t| t * 4))
                .unwrap_or(0),
            summary: l
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            content: l
                .get("content")
                .map(value_text)
                .unwrap_or_default(),
        })
        .collect();
    rows.sort_by_key(|r| r.order);
    rows
}

fn parse_message_rows(arr: &[Value]) -> Vec<DebugContextMessageRow> {
    arr.iter()
        .map(|m| {
            let role = m
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("msg")
                .to_string();
            let mut content = m.get("content").map(value_text).unwrap_or_default();
            let tool_calls = m
                .get("toolCalls")
                .or_else(|| m.get("tool_calls"))
                .map(value_text)
                .unwrap_or_default();
            if !tool_calls.is_empty() && tool_calls != "null" {
                if !content.is_empty() {
                    content.push_str("\n");
                }
                content.push_str("[toolCalls] ");
                content.push_str(&tool_calls);
            }
            DebugContextMessageRow {
                role,
                content: truncate_text(&content, 4000),
            }
        })
        .collect()
}

fn parse_request_view(active: &Value) -> Option<DebugContextRequestView> {
    let data = active.get("data")?;
    let request = data.get("request");
    let response = data.get("response");
    let messages = request
        .and_then(|r| r.get("messages").and_then(Value::as_array))
        .map(|arr| parse_message_rows(arr))
        .unwrap_or_default();
    let tools = request
        .and_then(|r| r.get("tools").and_then(Value::as_array))
        .map(|arr| {
            arr.iter()
                .map(|t| match t {
                    Value::String(s) => s.clone(),
                    other => other
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let response_text = response
        .and_then(|r| r.get("text"))
        .map(value_text)
        .unwrap_or_default();
    let response_tool_calls = response
        .and_then(|r| r.get("toolCalls").and_then(Value::as_array))
        .map(|arr| {
            arr.iter()
                .map(|tc| {
                    let name = tc.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = tc.get("arguments").map(value_text).unwrap_or_default();
                    truncate_text(&format!("{name}({args})"), 1200)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let layers = data
        .get("layers")
        .or_else(|| data.get("taskLayers"))
        .and_then(Value::as_array)
        .map(|arr| parse_layer_rows(arr))
        .unwrap_or_default();
    let mut usage_parts: Vec<String> = Vec::new();
    if let Some(model) = data.get("model").and_then(Value::as_str) {
        if !model.is_empty() {
            usage_parts.push(model.to_string());
        }
    }
    if let Some(usage) = response.and_then(|r| r.get("usage")) {
        let input = usage.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
        let output = usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
        if input > 0 || output > 0 {
            usage_parts.push(format!("入 {} / 出 {}", format_tokens_k(input), format_tokens_k(output)));
        }
    }
    if let Some(hit) = response.and_then(|r| r.get("cacheHitRate")).and_then(Value::as_f64) {
        usage_parts.push(format!("缓存 {hit}%"));
    }
    let index = active
        .get("index")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    Some(DebugContextRequestView {
        index,
        request_id: data
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        phase: data
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("call")
            .to_string(),
        model: data
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        ts: active
            .get("ts")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        layers,
        messages,
        tools,
        response_text: truncate_text(&response_text, 6000),
        response_tool_calls,
        usage_line: usage_parts.join(" · "),
    })
}

fn format_tokens_k(t: u64) -> String {
    if t >= 1000 {
        format!("{:.1}K", t as f64 / 1000.0)
    } else {
        t.to_string()
    }
}

fn parse_live_context(val: Option<&Value>) -> Option<DebugContextLiveContext> {
    let lc = val?;
    if !lc.is_object() {
        return None;
    }
    let by_role = lc
        .get("byRole")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|r| DebugContextLiveRoleStat {
                    role: r.get("role").and_then(Value::as_str).unwrap_or("msg").to_string(),
                    count: r.get("count").and_then(Value::as_u64).unwrap_or(0),
                    chars: r.get("chars").and_then(Value::as_u64).unwrap_or(0),
                    estimated_tokens: r.get("estimatedTokens").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let messages = lc
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(pos, m)| DebugContextLiveMessageRow {
                    index: m.get("index").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(pos),
                    role: m.get("role").and_then(Value::as_str).unwrap_or("msg").to_string(),
                    chars: m.get("chars").and_then(Value::as_u64).unwrap_or(0),
                    estimated_tokens: m.get("estimatedTokens").and_then(Value::as_u64).unwrap_or(0),
                    truncated: m.get("truncated").and_then(Value::as_bool).unwrap_or(false),
                    preview: m.get("preview").and_then(Value::as_str).unwrap_or("").to_string(),
                    content: m.get("content").map(value_text).unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(DebugContextLiveContext {
        message_count: lc
            .get("messageCount")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(messages.len()),
        total_chars: lc.get("totalChars").and_then(Value::as_u64).unwrap_or(0),
        estimated_tokens: lc.get("estimatedTokens").and_then(Value::as_u64).unwrap_or(0),
        by_role,
        messages,
    })
}

fn parse_context_budget(val: Option<&Value>) -> Option<DebugContextBudget> {
    let cb = val?;
    cb.is_object().then(|| DebugContextBudget {
        used_tokens: cb.get("usedTokens").and_then(Value::as_u64).unwrap_or(0),
        window_tokens: cb.get("windowTokens").and_then(Value::as_u64).unwrap_or(0),
        system_prompt_tokens: cb.get("systemPromptTokens").and_then(Value::as_u64).unwrap_or(0),
        role_prompt_tokens: cb.get("rolePromptTokens").and_then(Value::as_u64).unwrap_or(0),
        tools_tokens: cb.get("toolsTokens").and_then(Value::as_u64).unwrap_or(0),
        checkpoints_total_tokens: cb
            .get("checkpointsTotalTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        live_turn_tokens: cb.get("liveTurnTokens").and_then(Value::as_u64).unwrap_or(0),
        live_turn_estimated_tokens: cb
            .get("liveTurnEstimatedTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        usage_source: cb
            .get("usageSource")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        is_estimated: cb.get("isEstimated").and_then(Value::as_bool).unwrap_or(true),
    })
}

pub fn parse_debug_context(val: &Value) -> DebugContextSnapshot {
    let view = val.get("view").unwrap_or(val);
    let task_layers = val
        .get("taskLayers")
        .or_else(|| view.get("taskLayers"))
        .and_then(Value::as_array)
        .map(|arr| parse_layer_rows(arr))
        .unwrap_or_default();
    let mut request_index: Vec<DebugRequestIndexRow> = val
        .get("requestIndex")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(pos, r)| DebugRequestIndexRow {
                    index: r
                        .get("index")
                        .and_then(Value::as_u64)
                        .map(|v| v as usize)
                        .unwrap_or(pos),
                    request_id: r
                        .get("requestId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    phase: r
                        .get("phase")
                        .and_then(Value::as_str)
                        .unwrap_or("call")
                        .to_string(),
                    model: r
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    ts: r
                        .get("ts")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    request_index.sort_by_key(|r| r.index);
    let active_index = val
        .get("activeIndex")
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    let mut active_request = val
        .get("activeRequest")
        .and_then(parse_request_view);
    if let Some(req) = active_request.as_mut() {
        if let Some(idx) = active_index {
            req.index = idx;
        }
    }
    let total_requests = val
        .get("totalRequests")
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(request_index.len());
    let live_context = parse_live_context(
        val.get("liveContext")
            .or_else(|| view.get("liveContext"))
            .or_else(|| view.get("contextBudget").and_then(|cb| cb.get("liveContext"))),
    );
    let budget = parse_context_budget(
        val.get("contextBudget")
            .or_else(|| view.get("contextBudget")),
    );
    DebugContextSnapshot {
        task_layers,
        request_index,
        active_index,
        selected_index: active_index,
        active_request,
        total_requests,
        live_context,
        budget,
    }
}

fn layer_scope(role: &str) -> (&'static str, &'static str) {
    match role {
        "system" | "tools" | "persona" => ("lifetime", "PREFIX"),
        "directive" | "memory" => ("task", "TASK"),
        "checkpoints" | "pointer" => ("history", "HISTORY"),
        "live" => ("turn", "TURN"),
        _ => ("other", "OTHER"),
    }
}

fn group_meta(key: &str) -> (&'static str, &'static str, &'static str) {
    match key {
        "lifetime" => ("PREFIX", "会话固定前缀", "会话期间固定 · 跨请求复用 / Prompt Cache 前缀"),
        "task" => ("TASK", "任务上下文", "任务生命周期内稳定，任务变更时更新"),
        "history" => ("HISTORY", "持久化历史", "append-only Checkpoints 与尾部指针"),
        "turn" => ("TURN", "当前轮动态", "每轮请求重建，不属于固定缓存前缀"),
        _ => ("OTHER", "其他分层", ""),
    }
}

fn truncate_inline(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_string();
    }
    let mut out: String = raw.chars().take(max_chars).collect();
    out.push_str("…");
    out
}

fn render_layer_node(layer: &DebugContextLayerRow) -> String {
    let order = layer.order;
    let title = escape_html(&layer.layer);
    let summary = escape_html(&layer.summary);
    let content = escape_html(&truncate_inline(&layer.content, 700));
    let (group, badge) = layer_scope(&layer.role);
    let est_tokens = layer.bytes / 4;
    let size = mux::mux2_lazy(
        layer.bytes == 0,
        (),
        |_| "未加载".to_string(),
        |_| format!("~{} tok", format_tokens_k(est_tokens)),
    );
    let summary_html = if layer.summary.trim().is_empty() {
        String::new()
    } else {
        format!(r#"<div class="ctx-layer-summary">{summary}</div>"#)
    };
    format!(
        r#"<details class="ctx-layer-node" data-ctx-layer="{order}" data-morph-key="ctx-layer-{order}"><summary class="ctx-layer-head"><span class="ctx-life-badge is-{group}">{badge}</span><span class="ctx-layer-name">{title}</span><span class="ctx-layer-bytes">{size}</span><button type="button" class="ctx-layer-detail-btn" data-ui-act="ctx-layer-detail" data-layer-order="{order}">详情 ›</button></summary><div class="ctx-layer-body">{summary_html}<pre class="ctx-layer-content ctx-layer-excerpt">{content}</pre></div></details>"#,
        group = group,
        badge = badge,
    )
}

fn render_layer_nodes(layers: &[DebugContextLayerRow]) -> String {
    layers.iter().map(render_layer_node).collect::<String>()
}

fn render_layer_group(key: &str, layers: &[&DebugContextLayerRow]) -> String {
    let (badge, title, meta) = group_meta(key);
    let mut out = format!(
        r#"<details class="ctx-layer-group" data-ctx-group="{key}" open><summary class="ctx-group-head"><span class="ctx-life-badge is-{key}">{badge}</span><span class="ctx-group-title">{title}</span><span class="ctx-group-meta">{meta}</span></summary><div class="ctx-group-body">"#,
        key = key,
        badge = badge,
        title = title,
        meta = meta,
    );
    for layer in layers {
        out.push_str(&render_layer_node(layer));
    }
    out.push_str("</div></details>");
    out
}

fn live_effective_tokens(ctx: &DebugContextSnapshot) -> u64 {
    let budget_tokens = ctx
        .budget
        .as_ref()
        .map(|b| b.live_turn_tokens)
        .unwrap_or(0);
    if budget_tokens > 0 {
        return budget_tokens;
    }
    ctx.live_context
        .as_ref()
        .map(|lc| {
            lc.estimated_tokens.max(
                lc.messages
                    .iter()
                    .map(|m| m.estimated_tokens)
                    .sum::<u64>(),
            )
        })
        .unwrap_or(0)
}

fn format_delta_i64(delta: i64, unit: &str) -> String {
    let num = if delta > 0 {
        format!("+{delta}")
    } else if delta < 0 {
        format!("{delta}")
    } else {
        "±0".to_string()
    };
    if unit.is_empty() {
        num
    } else {
        format!("{num} {unit}")
    }
}

fn live_message_diff_text(
    cur: &DebugContextLiveMessageRow,
    prev: Option<&DebugContextLiveMessageRow>,
) -> String {
    let Some(prev) = prev else {
        return "首条 · 无上一轮对比".to_string();
    };
    let mut parts = vec![format!(
        "Δtok {} · Δ字 {}",
        format_delta_i64(cur.estimated_tokens as i64 - prev.estimated_tokens as i64, ""),
        format_delta_i64(cur.chars as i64 - prev.chars as i64, ""),
    )];
    if !cur.role.eq_ignore_ascii_case(&prev.role) {
        parts.push(format!(
            "{}→{}",
            role_label(&prev.role),
            role_label(&cur.role)
        ));
    }
    if cur.content == prev.content {
        parts.push("内容无变化".to_string());
    } else {
        let a: Vec<char> = prev.content.chars().collect();
        let b: Vec<char> = cur.content.chars().collect();
        let mut prefix = 0;
        while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < a.len().saturating_sub(prefix)
            && suffix < b.len().saturating_sub(prefix)
            && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let removed = a.len().saturating_sub(prefix + suffix);
        let added = b.len().saturating_sub(prefix + suffix);
        parts.push(format!("内容 +{added}字 / -{removed}字"));
    }
    parts.join(" · ")
}

fn render_live_treemap_cell(
    live: &DebugContextLiveContext,
    live_tokens: u64,
    total_tokens: u64,
) -> String {
    let pct = (live_tokens as f64 / total_tokens as f64) * 100.0;
    let height = ((pct / 100.0 * 340.0).round() as u64).max(120);
    let size = format!("~{} tok", format_tokens_k(live_tokens));
    let n = live.messages.len();
    let mut panes = String::new();
    for (pos, msg) in live.messages.iter().enumerate() {
        let is_last = pos + 1 == n;
        let prev = pos.checked_sub(1).and_then(|i| live.messages.get(i));
        let diff = escape_html(&live_message_diff_text(msg, prev));
        let raw_preview = if msg.preview.trim().is_empty() {
            msg.content.as_str()
        } else {
            msg.preview.as_str()
        };
        let preview = escape_html(&friendly_preview(raw_preview));
        let active_cls = if is_last { " is-active" } else { "" };
        let hidden_attr = if is_last { "" } else { " hidden" };
        panes.push_str(&format!(
            r#"<div class="ctx-live-step-pane{active_cls}" data-live-pane="{pos}"{hidden_attr}><button type="button" class="ctx-live-step-main" data-ui-act="ctx-live-detail" data-live-index="{pos}"><span class="ctx-live-step-meta"><span class="ctx-msg-role">{role}</span><span class="ctx-live-step-size">~{tok} tok · {chars} 字</span></span><span class="ctx-live-step-preview">{preview}</span></button><span class="ctx-live-step-diff" data-live-diff="{pos}">较上一轮：{diff}</span></div>"#,
            pos = pos,
            role = role_label(&msg.role),
            tok = format_tokens_k(msg.estimated_tokens),
            chars = format_chars(msg.chars),
            preview = preview,
            diff = diff,
        ));
    }
    if panes.is_empty() {
        panes.push_str(r#"<div class="ctx-live-step-empty">当前无活跃消息</div>"#);
    }
    let prev_disabled = if n <= 1 { " disabled" } else { "" };
    let next_disabled = " disabled";
    let nav = if n == 0 {
        String::new()
    } else {
        format!(
            r#"<div class="ctx-live-step-nav"><button type="button" class="ctx-live-step-btn" data-ctx-live-step="prev"{prev_disabled}>‹ 上一条（旧）</button><span class="ctx-live-step-counter">第 {n} / {n} 条</span><button type="button" class="ctx-live-step-btn" data-ctx-live-step="next"{next_disabled}>下一条（新） ›</button></div>"#,
        )
    };
    format!(
        r#"<div class="ctx-treemap-cell is-turn ctx-treemap-live" data-ctx-live-treemap="1" style="height:{height}px"><div class="ctx-treemap-row"><span class="ctx-life-badge is-turn">TURN</span><span class="ctx-treemap-name">当前轮消息</span><span class="ctx-treemap-size">{size}</span><span class="ctx-treemap-pct">{pct:.1}%</span></div><div class="ctx-live-step-panes">{panes}</div>{nav}</div>"#
    )
}

fn render_layer_treemap(ctx: &DebugContextSnapshot) -> String {
    let mut layers: Vec<&DebugContextLayerRow> = ctx
        .task_layers
        .iter()
        .filter(|layer| layer.bytes > 0)
        .collect();
    layers.sort_by_key(|layer| layer.order);
    let live = ctx
        .live_context
        .as_ref()
        .filter(|lc| !lc.messages.is_empty() || lc.estimated_tokens > 0);
    let live_tokens = live_effective_tokens(ctx);
    if layers.is_empty() && live.is_none() {
        return r#"<div class="ctx-treemap-empty">暂无可展示的分层占用</div>"#.to_string();
    }
    let layer_tokens: u64 = layers
        .iter()
        .map(|layer| (layer.bytes / 4).max(1))
        .sum();
    let total_tokens: u64 = layer_tokens.saturating_add(live_tokens).max(1);
    let mut out = String::from(r#"<div class="ctx-treemap" data-ctx-treemap="1">"#);
    for layer in layers {
        let est_tokens = (layer.bytes / 4).max(1);
        let pct = (est_tokens as f64 / total_tokens as f64) * 100.0;
        let height = ((pct / 100.0 * 340.0).round() as u64).max(30);
        let (group, badge) = layer_scope(&layer.role);
        let title = escape_html(&layer.layer);
        let size = format!("~{} tok", format_tokens_k(est_tokens));
        let summary = escape_html(&layer.summary);
        let summary_html = if height >= 54 && !layer.summary.trim().is_empty() {
            format!(r#"<span class="ctx-treemap-summary">{summary}</span>"#)
        } else {
            String::new()
        };
        out.push_str(&format!(
            r#"<button type="button" class="ctx-treemap-cell is-{group}" style="height:{height}px" data-ui-act="ctx-layer-detail" data-layer-order="{order}" title="{title} · {size} · {pct:.1}%"><span class="ctx-treemap-row"><span class="ctx-life-badge is-{group}">{badge}</span><span class="ctx-treemap-name">{title}</span><span class="ctx-treemap-size">{size}</span><span class="ctx-treemap-pct">{pct:.1}%</span></span>{summary_html}</button>"#,
            order = layer.order,
        ));
    }
    if let Some(live) = live {
        out.push_str(&render_live_treemap_cell(live, live_tokens.max(1), total_tokens));
    }
    out.push_str("</div>");
    out
}

fn render_context_budget(ctx: &DebugContextSnapshot, store: &UiV2AppStore) -> String {
    let b = ctx.budget.as_ref();
    let used = b
        .map(|x| x.used_tokens)
        .filter(|v| *v > 0)
        .unwrap_or(u64::from(store.provider_model.context_used_tokens));
    let window = b
        .map(|x| x.window_tokens)
        .filter(|v| *v > 0)
        .unwrap_or(u64::from(store.provider_model.context_limit_tokens));
    let pct = if window > 0 {
        ((used as f64 / window as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let system = b.map(|x| x.system_prompt_tokens).unwrap_or(0);
    let tools = b.map(|x| x.tools_tokens).unwrap_or(0);
    let ckpt = b.map(|x| x.checkpoints_total_tokens).unwrap_or(0);
    let live = b.map(|x| x.live_turn_tokens).unwrap_or(0);
    let live_est = b.map(|x| x.live_turn_estimated_tokens).unwrap_or(0);
    let source = b
        .map(|x| if x.is_estimated { "字符估算" } else { "最近请求观测" })
        .unwrap_or("估算");
    let lifetime = system.saturating_add(tools);
    let live_note = if live_est > 0 && live > 0 && live_est.abs_diff(live) > live / 5 {
        format!("按最近请求观测切片；消息字符估算 {} tok", format_tokens_k(live_est))
    } else {
        "按最近一次请求输入中的活跃消息切片".to_string()
    };
    format!(
        r#"<div class="ctx-budget-card" data-ctx-budget="1"><div class="ctx-budget-top"><span class="ctx-budget-title">窗口占用</span><b class="ctx-budget-used">{used_k} / {win_k}</b><span class="ctx-budget-pct">{pct:.1}%</span><span class="ctx-budget-source">{source}</span></div><div class="ctx-budget-bar"><i style="width:{bar_pct:.1}%"></i></div><div class="ctx-budget-segs"><div class="ctx-budget-seg is-lifetime"><div class="ctx-budget-seg-head"><span class="ctx-life-badge is-lifetime">PREFIX</span><span class="ctx-budget-seg-name">固定前缀</span><span class="ctx-budget-seg-val">{life_k} tok</span></div><div class="ctx-budget-seg-note">系统提示 {sys_k}（含角色/规则） · 工具清单 {tools_k}</div></div><div class="ctx-budget-seg is-history"><div class="ctx-budget-seg-head"><span class="ctx-life-badge is-history">HISTORY</span><span class="ctx-budget-seg-name">检查点</span><span class="ctx-budget-seg-val">{ckpt_k} tok</span></div><div class="ctx-budget-seg-note">append-only 历史摘要</div></div><div class="ctx-budget-seg is-turn"><div class="ctx-budget-seg-head"><span class="ctx-life-badge is-turn">TURN</span><span class="ctx-budget-seg-name">当前轮消息</span><span class="ctx-budget-seg-val">{live_k} tok</span></div><div class="ctx-budget-seg-note">{live_note}</div></div></div></div>"#,
        used_k = format_tokens_k(used),
        win_k = format_tokens_k(window),
        pct = pct,
        bar_pct = pct.clamp(0.0, 100.0),
        source = source,
        life_k = format_tokens_k(lifetime),
        sys_k = format_tokens_k(system),
        tools_k = format_tokens_k(tools),
        ckpt_k = format_tokens_k(ckpt),
        live_k = format_tokens_k(live),
        live_note = escape_html(&live_note),
    )
}

fn render_request_view_body(req: &DebugContextRequestView) -> String {
    let mut out = String::new();
    if !req.usage_line.is_empty() {
        out.push_str(&format!(
            r#"<div class="ctx-request-usage">{}</div>"#,
            escape_html(&req.usage_line)
        ));
    }
    if !req.layers.is_empty() {
        out.push_str(r#"<div class="ctx-sub-title">请求分层（按顺序）</div><div class="ctx-layer-list">"#);
        out.push_str(&render_layer_nodes(&req.layers));
        out.push_str("</div>");
    }
    out.push_str(&format!(
        r#"<div class="ctx-sub-title">Request 消息（{} 条 · 按上下文顺序）</div>"#,
        req.messages.len()
    ));
    if req.messages.is_empty() {
        out.push_str(r#"<div class="ctx-empty-line">此请求未记录消息</div>"#);
    } else {
        for (idx, msg) in req.messages.iter().enumerate() {
            out.push_str(&format!(
                r#"<details class="ctx-msg-node" data-ctx-msg="{idx}" data-morph-key="ctx-msg-{idx}"><summary class="ctx-msg-head"><span class="ctx-msg-role">{}</span></summary><pre class="ctx-msg-content">{}</pre></details>"#,
                escape_html(&msg.role),
                escape_html(&msg.content)
            ));
        }
    }
    out.push_str(&format!(
        r#"<details class="ctx-tool-node" data-morph-key="ctx-tools"><summary class="ctx-msg-head"><span class="ctx-msg-role">工具清单（{}）</span></summary><pre class="ctx-layer-content">{}</pre></details>"#,
        req.tools.len(),
        escape_html(&req.tools.join(", "))
    ));
    if !req.response_text.is_empty() {
        out.push_str(&format!(
            r#"<details class="ctx-tool-node" data-morph-key="ctx-resp-text"><summary class="ctx-msg-head"><span class="ctx-msg-role">Response 文本（{} 字符）</span></summary><pre class="ctx-layer-content">{}</pre></details>"#,
            req.response_text.chars().count(),
            escape_html(&req.response_text)
        ));
    }
    if !req.response_tool_calls.is_empty() {
        out.push_str(&format!(
            r#"<details class="ctx-tool-node" data-morph-key="ctx-resp-calls"><summary class="ctx-msg-head"><span class="ctx-msg-role">Response 工具调用（{}）</span></summary>"#,
            req.response_tool_calls.len()
        ));
        for (idx, call) in req.response_tool_calls.iter().enumerate() {
            out.push_str(&format!(
                r#"<pre class="ctx-layer-content">#{}. {}</pre>"#,
                idx + 1,
                escape_html(call)
            ));
        }
        out.push_str("</details>");
    }
    out
}

fn format_chars(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}K", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn role_label(role: &str) -> &'static str {
    match role.to_ascii_lowercase().as_str() {
        "system" => "系统",
        "user" => "用户",
        "assistant" => "助手",
        "tool" => "工具",
        _ => "其他",
    }
}

fn friendly_preview(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    let without_tag = if trimmed.starts_with('<') {
        match trimmed.find('>') {
            Some(pos) => trimmed[pos + 1..].trim(),
            None => trimmed,
        }
    } else {
        trimmed
    };
    let text = if without_tag.is_empty() { trimmed } else { without_tag };
    text.chars().take(180).collect()
}

fn render_live_context(ctx: &DebugContextLiveContext) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        r#"<div class="ctx-live-context" data-ctx-live-context="1"><div class="ctx-inspect-head"><span class="ctx-inspect-title">本轮活跃消息</span><span class="ctx-inspect-meta">{} 条 · 字符估算 {} tok · {} 字符</span></div>"#,
        ctx.message_count,
        format_tokens_k(ctx.estimated_tokens),
        format_chars(ctx.total_chars)
    ));
    if !ctx.by_role.is_empty() {
        out.push_str(r#"<div class="ctx-role-stats">"#);
        for stat in &ctx.by_role {
            if stat.count == 0 {
                continue;
            }
            out.push_str(&format!(
                r#"<span class="ctx-role-stat"><b>{}</b> {} 条 · 约 {} tok</span>"#,
                role_label(&stat.role),
                stat.count,
                format_tokens_k(stat.estimated_tokens)
            ));
        }
        out.push_str("</div>");
    }
    if ctx.messages.is_empty() {
        out.push_str(r#"<div class="ctx-empty-line">当前没有活跃消息</div>"#);
        out.push_str("</div>");
        return out;
    }
    out.push_str(r#"<div class="ctx-live-list">"#);
    for msg in &ctx.messages {
        let role_lower = msg.role.to_ascii_lowercase();
        let role_cls = match role_lower.as_str() {
            "system" => "ctx-role-system",
            "user" => "ctx-role-user",
            "assistant" => "ctx-role-assistant",
            "tool" => "ctx-role-tool",
            _ => "ctx-role-msg",
        };
        let raw_preview = if msg.preview.trim().is_empty() {
            msg.content.as_str()
        } else {
            msg.preview.as_str()
        };
        let preview = escape_html(&friendly_preview(raw_preview));
        let content = escape_html(&msg.content);
        let trunc_mark = if msg.truncated { " · 已截断" } else { "" };
        out.push_str(&format!(
            r#"<details class="ctx-msg-node ctx-live-msg" data-ctx-live-msg="{idx}" data-morph-key="ctx-live-msg-{idx}"><summary class="ctx-msg-head ctx-live-msg-head"><span class="ctx-msg-role {role_cls}">{role_label}</span><span class="ctx-msg-tokens">~{tok} tok · {chars} 字{trunc_mark}</span><span class="ctx-msg-preview">{preview}</span></summary><pre class="ctx-msg-content">{content}</pre></details>"#,
            idx = msg.index,
            role_label = role_label(&msg.role),
            role_cls = role_cls,
            tok = format_tokens_k(msg.estimated_tokens),
            chars = format_chars(msg.chars),
            trunc_mark = trunc_mark,
            preview = preview,
            content = content,
        ));
    }
    out.push_str("</div></div>");
    out
}

pub fn render_context_inspection_html(store: &UiV2AppStore) -> String {
    let ctx = &store.debug_context;
    let mut out = String::with_capacity(10000);
    out.push_str(r#"<div class="ctx-inspect" data-ctx-inspect="1">"#);
    out.push_str(r#"<section class="ctx-request-frame" data-ctx-request-frame="1">"#);
    out.push_str(r#"<div class="ctx-inspect-head"><span class="ctx-inspect-title">本次请求上下文</span><span class="ctx-inspect-meta">"#);
    let (used, window) = ctx
        .budget
        .as_ref()
        .map(|b| (b.used_tokens, b.window_tokens))
        .filter(|(_, w)| *w > 0)
        .unwrap_or((
            u64::from(store.provider_model.context_used_tokens),
            u64::from(store.provider_model.context_limit_tokens),
        ));
    out.push_str(&format!(
        "窗口 {}/{} tokens",
        format_tokens_k(used),
        format_tokens_k(window)
    ));
    out.push_str(r#"</span><button type="button" class="subtle-btn" data-ui-act="ctx-collapse-all" title="折叠全部上下文节点">全部折叠</button></div>"#);
    out.push_str(&render_context_budget(ctx, store));
    out.push_str(&render_layer_treemap(ctx));

    let group_order = ["lifetime", "task", "history", "turn", "other"];
    let mut rendered_any = false;
    for key in group_order {
        let grouped: Vec<&DebugContextLayerRow> = ctx
            .task_layers
            .iter()
            .filter(|l| layer_scope(&l.role).0 == key)
            .collect();
        let has_live = key == "turn" && ctx.live_context.is_some();
        if grouped.is_empty() && !has_live {
            continue;
        }
        rendered_any = true;
        out.push_str(&render_layer_group(key, &grouped));
        if let Some(live) = ctx.live_context.as_ref().filter(|_| key == "turn") {
            out.push_str(&render_live_context(live));
        }
    }
    if !rendered_any {
        out.push_str(r#"<div class="ctx-empty-line">当前会话暂无上下文分层记录</div>"#);
    }
    out.push_str("</section>");

    out.push_str(r#"<div class="ctx-inspect-head"><span class="ctx-inspect-title">历史请求（最新优先）</span><span class="ctx-inspect-meta">"#);
    out.push_str(&format!("{} 个请求", ctx.total_requests));
    out.push_str(r#"</span></div>"#);
    if ctx.request_index.is_empty() && ctx.active_request.is_none() {
        out.push_str(r#"<div class="ctx-empty-line">暂无模型请求记录</div>"#);
    } else {
        out.push_str(r#"<div class="ctx-request-list">"#);
        let newest_index = ctx.request_index.last().map(|r| r.index);
        for row in ctx.request_index.iter().rev() {
            let selected = ctx.active_request.as_ref().is_some_and(|r| r.index == row.index)
                || ctx.selected_index == Some(row.index);
            let is_newest = newest_index == Some(row.index);
            let phase = escape_html(&row.phase);
            let model = escape_html(&row.model);
            let ts_short = escape_html(row.ts.get(11..19).unwrap_or(&row.ts));
            let req_id_fallback = format!("#{}", row.index + 1);
            let req_id = escape_html(if row.request_id.is_empty() {
                &req_id_fallback
            } else {
                &row.request_id
            });
            let open_attr = if selected { " open" } else { "" };
            let selected_cls = if selected { " is-selected" } else { "" };
            let newest_badge = if is_newest {
                r#"<span class="ctx-badge">最新</span>"#
            } else {
                ""
            };
            out.push_str(&format!(
                r#"<details class="ctx-request-node{selected_cls}" data-ctx-req="{idx}" data-morph-key="ctx-req-{idx}"{open_attr}><summary class="ctx-request-head"><span class="ctx-request-phase">[{phase}]</span><span class="ctx-request-model">{model}</span>{newest_badge}<span class="ctx-request-meta">{ts_short}</span></summary><div class="ctx-request-body">"#,
                idx = row.index,
            ));
            let matching = ctx.active_request.as_ref().filter(|r| r.index == row.index);
            if let Some(req) = matching {
                out.push_str(&render_request_view_body(req));
            } else {
                out.push_str(&format!(
                    r#"<div class="ctx-request-hint">请求 {req_id}</div><button type="button" class="subtle-btn ctx-load-req-btn" data-ui-act="debug-pick-req" data-req-index="{idx}">查看这一轮上下文</button>"#,
                    idx = row.index,
                ));
            }
            out.push_str("</div></details>");
        }
        out.push_str("</div>");
    }
    out.push_str("</div>");
    out
}

fn render_live_message_detail_drawer(store: &UiV2AppStore, idx: usize) -> Option<String> {
    let live = store.debug_context.live_context.as_ref()?;
    let msg = live.messages.get(idx)?;
    let prev = idx.checked_sub(1).and_then(|i| live.messages.get(i));
    let diff = escape_html(&live_message_diff_text(msg, prev));
    let total = live.messages.len();
    let (_, _, group_meta) = group_meta("turn");
    let size = format!("~{} tok", format_tokens_k(msg.estimated_tokens));
    Some(format!(
        r#"<div class="ctx-detail-overlay" data-ctx-detail="1"><button type="button" class="ctx-detail-backdrop" data-ui-act="ctx-layer-detail-close" aria-label="关闭详情"></button><aside class="ctx-detail-drawer" role="dialog" aria-label="当前轮消息详情"><div class="ctx-detail-head"><div class="ctx-detail-title-wrap"><span class="ctx-life-badge is-turn">TURN</span><b class="ctx-detail-title">当前轮消息 · {role} · 第 {pos} / {total} 条</b></div><button type="button" class="subtle-btn" data-ui-act="ctx-layer-detail-close">关闭</button></div><div class="ctx-detail-meta"><span>关系：当前轮动态 · {group_meta}</span><span>生命周期：TURN</span><span>大小：{size} · {chars} 字</span><span>角色：{role}</span></div><div class="ctx-detail-summary">较上一轮：{diff}</div><pre class="ctx-detail-content">{content}</pre></aside></div>"#,
        role = role_label(&msg.role),
        pos = idx + 1,
        total = total,
        group_meta = escape_html(group_meta),
        size = size,
        chars = format_chars(msg.chars),
        diff = diff,
        content = escape_html(&msg.content),
    ))
}

fn render_layer_detail_drawer(store: &UiV2AppStore) -> String {
    if let Some(idx) = store.selected_context_live_msg {
        if let Some(html) = render_live_message_detail_drawer(store, idx) {
            return html;
        }
    }
    let Some(order) = store.selected_context_layer else {
        return String::new();
    };
    let Some(layer) = store
        .debug_context
        .task_layers
        .iter()
        .find(|l| l.order == order)
    else {
        return String::new();
    };
    let (group, badge) = layer_scope(&layer.role);
    let (_, group_title, group_meta) = group_meta(group);
    let size = mux::mux2_lazy(
        layer.bytes == 0,
        (),
        |_| "未加载".to_string(),
        |_| format!("~{} tok", format_tokens_k(layer.bytes / 4)),
    );
    format!(
        r#"<div class="ctx-detail-overlay" data-ctx-detail="1"><button type="button" class="ctx-detail-backdrop" data-ui-act="ctx-layer-detail-close" aria-label="关闭详情"></button><aside class="ctx-detail-drawer" role="dialog" aria-label="上下文分层详情"><div class="ctx-detail-head"><div class="ctx-detail-title-wrap"><span class="ctx-life-badge is-{group}">{badge}</span><b class="ctx-detail-title">{title}</b></div><button type="button" class="subtle-btn" data-ui-act="ctx-layer-detail-close">关闭</button></div><div class="ctx-detail-meta"><span>关系：{group_title} · {group_meta}</span><span>生命周期：{badge}</span><span>大小：{size}</span><span>角色：{role}</span></div><div class="ctx-detail-summary">{summary}</div><pre class="ctx-detail-content">{content}</pre></aside></div>"#,
        group = group,
        badge = badge,
        title = escape_html(&layer.layer),
        group_title = group_title,
        group_meta = escape_html(group_meta),
        size = size,
        role = escape_html(&layer.role),
        summary = escape_html(&layer.summary),
        content = escape_html(&layer.content),
    )
}

pub fn render_context_inspection_drawer(store: &UiV2AppStore) -> String {
    let mut out = String::with_capacity(10000);
    out.push_str(&render_context_inspection_html(store));
    out.push_str(r#"<div class="ctx-compact-row"><button type="button" class="subtle-btn" data-slash-cmd="/compact" title="将当前轮对话提纯写入 L3 Checkpoint">立即执行 /compact 归档压缩</button></div>"#);
    out.push_str(&render_layer_detail_drawer(store));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2AppStore;
    use serde_json::json;

    fn sample_debug_context() -> Value {
        json!({
            "agentKey": "proj-demo:explicit",
            "totalRequests": 3,
            "activeIndex": 2,
            "requestIndex": [
                {"index": 0, "ts": "2026-12-24T10:00:00Z", "requestId": "req-1", "phase": "execution", "model": "m1"},
                {"index": 1, "ts": "2026-12-24T10:01:00Z", "requestId": "req-2", "phase": "execution", "model": "m2"},
                {"index": 2, "ts": "2026-12-24T10:02:00Z", "requestId": "req-3", "phase": "execution", "model": "m3"}
            ],
            "activeRequest": {
                "seq": 9,
                "ts": "2026-12-24T10:02:00Z",
                "kind": "debug.exchange",
                "data": {
                    "requestId": "req-3",
                    "phase": "execution",
                    "model": "m3",
                    "request": {
                        "messages": [
                            {"role": "system", "content": "system prompt"},
                            {"role": "user", "content": "latest turn"}
                        ],
                        "tools": [{"name": "bash"}, {"name": "read_file"}]
                    },
                    "response": {
                        "text": "final answer",
                        "toolCalls": [{"name": "bash", "arguments": "{\"cmd\":\"ls\"}"}],
                        "usage": {"inputTokens": 1200, "outputTokens": 50},
                        "cacheHitRate": 80
                    }
                }
            },
            "taskLayers": [
                {"order": 2, "layer": "角色提示词与规则", "role": "system", "bytes": 200, "summary": "agent=proj", "content": "role body"},
                {"order": 1, "layer": "系统骨架提示词", "role": "system", "bytes": 100, "summary": "skeleton", "content": "system body"}
            ],
            "liveContext": {
                "messageCount": 2,
                "totalChars": 420,
                "estimatedTokens": 130,
                "byRole": [
                    {"role": "user", "count": 1, "chars": 100, "estimatedTokens": 40},
                    {"role": "tool", "count": 1, "chars": 320, "estimatedTokens": 90}
                ],
                "messages": [
                    {"index": 0, "role": "user", "chars": 100, "estimatedTokens": 40, "truncated": false, "preview": "user live msg", "content": "user live body"},
                    {"index": 1, "role": "tool", "chars": 320, "estimatedTokens": 90, "truncated": false, "preview": "tool live msg", "content": "tool live body"}
                ]
            },
            "view": {
                "contextBudget": {"usedTokens": 1200, "windowTokens": 262144}
            }
        })
    }

    #[test]
    fn parses_layers_in_order_and_requests_newest_first_with_expandable_content() {
        let snap = parse_debug_context(&sample_debug_context());
        assert_eq!(snap.task_layers.iter().map(|l| l.order).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(snap.request_index.len(), 3);
        let req = snap.active_request.as_ref().expect("active request");
        assert_eq!(req.request_id, "req-3");
        assert_eq!(req.messages.len(), 2);
        assert_eq!(req.tools, vec!["bash", "read_file"]);

        let mut store = UiV2AppStore::new(1440);
        store.debug_context = snap;
        store.provider_model.context_used_tokens = 1200;
        store.provider_model.context_limit_tokens = 262144;
        store.provider_model.context_layer_summary = "总计 1.2K / 262.1K · 系统 0.4K · 工具 0.2K · Checkpoints 0.1K · 活跃消息 0.5K".to_string();
        let html = render_context_inspection_drawer(&store);
        let layer1 = html.find("data-ctx-layer=\"1\"").unwrap();
        let layer2 = html.find("data-ctx-layer=\"2\"").unwrap();
        assert!(layer1 < layer2, "task layers must follow prompt order");
        let req3 = html.find("data-ctx-req=\"2\"").unwrap();
        let req2 = html.find("data-ctx-req=\"1\"").unwrap();
        let req1 = html.find("data-ctx-req=\"0\"").unwrap();
        assert!(req3 < req2 && req2 < req1, "requests must be newest-first");
        assert!(html.contains("system prompt"));
        assert!(html.contains("latest turn"));
        assert!(html.contains("final answer"));
        assert!(html.contains("查看这一轮上下文"));
        assert!(html.contains("role body"));
        assert!(html.contains("PREFIX"));
        assert!(!html.contains("LIFETIME"));
        assert!(html.contains("会话固定前缀"));
        assert!(html.contains("窗口占用"));
        assert!(html.contains("1.2K / 262.1K"));
        assert!(html.contains("本轮活跃消息"));
        assert!(html.contains("user live body"));
        assert!(html.contains("tool live body"));
        assert!(html.contains("data-ctx-live-msg=\"0\""));
        assert!(html.contains("data-ctx-live-msg=\"1\""));
    }

    #[test]
    fn context_registry_rows_are_unnumbered_foldable_and_open_layer_detail_drawer() {
        let mut store = UiV2AppStore::new(1440);
        store.debug_context = parse_debug_context(&sample_debug_context());
        let html = render_context_inspection_drawer(&store);
        assert!(html.contains("data-ctx-request-frame=\"1\""));
        let frame_start = html.find("data-ctx-request-frame=\"1\"").unwrap();
        let frame_end = html.find("历史请求（最新优先）").unwrap();
        let frame = &html[frame_start..frame_end];
        assert!(frame.contains("本次请求上下文"));
        assert!(frame.contains("data-ctx-treemap=\"1\""));
        assert!(frame.contains("data-ctx-live-context=\"1\""));
        assert!(html.contains("data-ctx-treemap=\"1\""));
        assert!(html.contains("ctx-treemap-cell"));
        let cell1 = html.find("data-layer-order=\"1\"").unwrap();
        let cell2 = html.find("data-layer-order=\"2\"").unwrap();
        assert!(cell1 < cell2, "treemap cells follow top-to-bottom layer order");
        let live_cell = html.find("data-ctx-live-treemap=\"1\"").unwrap();
        assert!(cell2 < live_cell, "live turn cell sits below fixed layers");
        assert!(html.contains("data-layer-order=\"1\""));
        assert!(html.contains("12.2%"));
        assert!(html.contains("24.4%"));
        assert!(html.contains("63.4%"));
        assert!(html.contains("data-live-pane=\"0\" hidden"));
        assert!(html.contains("data-live-pane=\"1\">"));
        assert!(html.contains("tool live msg"));
        assert!(html.contains("较上一轮："));
        assert!(html.contains("Δtok +50 · Δ字 +220 · 用户→工具"));
        assert!(html.contains("data-ctx-live-step=\"prev\""));
        assert!(html.contains("data-ctx-live-step=\"next\" disabled"));
        assert!(html.contains("data-ctx-group=\"lifetime\" open"));
        assert!(html.contains("data-ctx-layer=\"1\""));
        assert!(html.contains("ctx-layer-detail-btn"));
        assert!(!html.contains("ctx-layer-order"));
        assert!(!html.contains("ctx-request-num"));
        assert!(!html.contains("ctx-msg-index"));
        assert!(!html.contains("data-ctx-detail"));

        let action = crate::store::UiV2Action::from_json_value(
            &json!({"act": "select_context_layer", "layer_order": 1}),
        )
        .unwrap();
        store.apply_action(action).unwrap();
        assert_eq!(store.selected_context_layer, Some(1));
        let html = render_context_inspection_drawer(&store);
        assert!(html.contains("data-ctx-detail=\"1\""));
        assert!(html.contains("ctx-detail-drawer"));
        assert!(html.contains("关系："));
        assert!(html.contains("system body"));

        store
            .apply_action(crate::store::UiV2Action::SelectContextLayer { order: None })
            .unwrap();
        assert!(!render_context_inspection_drawer(&store).contains("data-ctx-detail"));

        let action = crate::store::UiV2Action::from_json_value(
            &json!({"act": "select_context_live_msg", "live_index": 1}),
        )
        .unwrap();
        store.apply_action(action).unwrap();
        assert_eq!(store.selected_context_live_msg, Some(1));
        let html = render_context_inspection_drawer(&store);
        assert!(html.contains("当前轮消息 · 工具 · 第 2 / 2 条"));
        assert!(html.contains("较上一轮："));
        assert!(html.contains("tool live body"));
        store
            .apply_action(crate::store::UiV2Action::SelectContextLayer { order: None })
            .unwrap();
        assert!(!render_context_inspection_drawer(&store).contains("data-ctx-detail"));
    }

    #[test]
    fn select_debug_request_action_fetches_the_selected_turn() {
        let mut store = UiV2AppStore::new(1440);
        store.live_sync_enabled = true;
        store.live_base_url = "http://127.0.0.1:10086".to_string();
        store.active_agent_key = "proj-demo:explicit".to_string();
        store
            .apply_action(crate::store::UiV2Action::SelectDebugRequest { index: 1 })
            .unwrap();
        assert_eq!(store.debug_context.selected_index, Some(1));
        let effect = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag.starts_with("debug_ctx:"))
            .expect("debug context fetch effect");
        assert!(effect.request.url.contains("debug-context?reqIndex=1"));
    }
}
