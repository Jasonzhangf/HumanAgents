use pipeline_runtime::operators::lut;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Standard Agent Client Protocol (ACP) major protocol version.
pub const ACP_PROTOCOL_VERSION: u32 = 1;
pub const HA_API_VERSION: &str = "v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    #[serde(default = "default_jsonrpc")]
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

fn default_jsonrpc() -> String {
    "2.0".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

pub fn jsonrpc_ok(id: Option<Value>, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

pub fn jsonrpc_err(id: Option<Value>, code: i64, message: impl Into<String>, data: Option<Value>) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
            data,
        }),
    }
}

pub fn jsonrpc_notification(method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
}

/// Pure ACP `initialize` handshake builder carrying HumanAgent distributed metadata in `_meta.humanagent`.
#[allow(clippy::too_many_arguments)]
pub fn build_acp_initialize_result(
    daemon_version: &str,
    mode: &str,
    node_id: &str,
    role: &str,
    ceo_url: Option<&str>,
    advertise_url: Option<&str>,
    auth_methods: Vec<Value>,
    capabilities: &[&str],
) -> Value {
    json!({
        "protocolVersion": ACP_PROTOCOL_VERSION,
        "agentInfo": {
            "name": "humanagent-daemon",
            "title": "HumanAgent Daemon",
            "version": daemon_version,
        },
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": {
                "embeddedContext": true,
                "image": true,
            },
            "mcpCapabilities": {},
        },
        "authMethods": auth_methods,
        "_meta": {
            "humanagent": {
                "apiVersion": HA_API_VERSION,
                "daemonVersion": daemon_version,
                "mode": mode,
                "nodeId": node_id,
                "role": role,
                "ceoUrl": ceo_url,
                "advertiseUrl": advertise_url,
                "capabilities": capabilities,
            }
        }
    })
}

/// Extracts prompt text from ACP `session/prompt` params (`prompt: [{type:"text", text:"..."}]` or fallback string).
pub fn parse_acp_prompt_text(params: &Value) -> Option<String> {
    if let Some(arr) = params.get("prompt").and_then(|v| v.as_array()) {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            } else if let Some(s) = item.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            }
        }
        let joined = parts.join("\n").trim().to_string();
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    for field in ["text", "input", "prompt"] {
        if let Some(s) = params.get(field).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub enum AcpEventProjection {
    Update(Value),
    Rpc {
        method: &'static str,
        params: Value,
    },
}

pub type AcpEventProjector = fn(&Value, &str, &str) -> AcpEventProjection;

fn project_acp_message_chunk(
    event: &Value,
    _session_id: &str,
    _kind: &str,
) -> AcpEventProjection {
    let text = event
        .get("delta")
        .or_else(|| event.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    AcpEventProjection::Update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": text },
    }))
}

fn project_acp_thought_chunk(
    event: &Value,
    _session_id: &str,
    _kind: &str,
) -> AcpEventProjection {
    let text = event
        .get("delta")
        .or_else(|| event.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    AcpEventProjection::Update(json!({
        "sessionUpdate": "agent_thought_chunk",
        "content": { "type": "text", "text": text },
    }))
}

fn project_acp_tool_call(
    event: &Value,
    _session_id: &str,
    _kind: &str,
) -> AcpEventProjection {
    let tool_call_id = event
        .get("callId")
        .or_else(|| event.get("toolCallId"))
        .and_then(|v| v.as_str())
        .unwrap_or("tool-call");
    let title = event
        .get("name")
        .or_else(|| event.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("tool");
    AcpEventProjection::Update(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": tool_call_id,
        "title": title,
        "status": "in_progress",
        "rawInput": event.get("arguments").cloned().unwrap_or(Value::Null),
    }))
}

fn project_acp_tool_result(
    event: &Value,
    _session_id: &str,
    _kind: &str,
) -> AcpEventProjection {
    let tool_call_id = event
        .get("callId")
        .or_else(|| event.get("toolCallId"))
        .and_then(|v| v.as_str())
        .unwrap_or("tool-call");
    let ok = event.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
    AcpEventProjection::Update(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": tool_call_id,
        "status": if ok { "completed" } else { "failed" },
        "rawOutput": event.get("output").cloned().unwrap_or(Value::Null),
    }))
}

fn project_acp_plan_update(
    event: &Value,
    _session_id: &str,
    _kind: &str,
) -> AcpEventProjection {
    let entries = event
        .get("steps")
        .or_else(|| event.get("entries"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    AcpEventProjection::Update(json!({
        "sessionUpdate": "plan",
        "entries": entries,
    }))
}

fn project_acp_permission_request(
    event: &Value,
    session_id: &str,
    _kind: &str,
) -> AcpEventProjection {
    AcpEventProjection::Rpc {
        method: "session/request_permission",
        params: json!({
            "sessionId": session_id,
            "taskId": event.get("taskId").cloned().unwrap_or(Value::Null),
            "toolCall": {
                "toolCallId": event.get("taskId").and_then(|v| v.as_str()).unwrap_or("approval"),
                "title": event.get("question").or_else(|| event.get("title")).and_then(|v| v.as_str()).unwrap_or("需要人工确认"),
            },
            "options": event.get("options").cloned().unwrap_or_else(|| json!([
                { "optionId": "approve", "name": "允许", "kind": "allow_once" },
                { "optionId": "reject", "name": "拒绝", "kind": "reject_once" }
            ])),
            "_meta": { "humanagent": event },
        }),
    }
}

fn project_acp_fallback(
    event: &Value,
    _session_id: &str,
    kind: &str,
) -> AcpEventProjection {
    AcpEventProjection::Update(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "" },
        "_meta": {
            "humanagent": {
                "eventType": kind,
                "payload": event,
            }
        }
    }))
}

// @table:protocols object=AcpEventProjection module=acp_op dir=out
pub const ACP_EVENT_KIND_TABLE: &[(&str, AcpEventProjector)] = &[
    ("model.delta", project_acp_message_chunk),
    ("chat.delta", project_acp_message_chunk),
    ("assistant.delta", project_acp_message_chunk),
    ("model.thought", project_acp_thought_chunk),
    ("thought.delta", project_acp_thought_chunk),
    ("tool.call", project_acp_tool_call),
    ("tool.start", project_acp_tool_call),
    ("tool.result", project_acp_tool_result),
    ("tool.done", project_acp_tool_result),
    ("plan.update", project_acp_plan_update),
    ("task.plan", project_acp_plan_update),
    ("approval.requested", project_acp_permission_request),
    ("permission.request", project_acp_permission_request),
];

/// Projects an internal HumanAgent runtime event into a standard ACP JSON-RPC notification.
pub fn project_runtime_event_to_acp_notification(event: &Value, filter_session: Option<&str>) -> Option<Value> {
    let kind = event
        .get("type")
        .or_else(|| event.get("kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("update");
    let session_id = event
        .get("agentKey")
        .or_else(|| event.get("sessionId"))
        .or_else(|| event.get("owner"))
        .and_then(|v| v.as_str())
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);

    if let Some(expected) = filter_session {
        if !expected.is_empty() && session_id != expected {
            return None;
        }
    }

    let projection = lut::lookup_value(ACP_EVENT_KIND_TABLE, &kind)
        .expect("ACP_EVENT_KIND_TABLE kinds must be unique")
        .map_or_else(
            || project_acp_fallback(event, session_id, kind),
            |projector| projector(event, session_id, kind),
        );
    match projection {
        AcpEventProjection::Update(update) => Some(jsonrpc_notification(
            "session/update",
            json!({
                "sessionId": session_id,
                "update": update,
            }),
        )),
        AcpEventProjection::Rpc { method, params } => Some(jsonrpc_notification(method, params)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_initialize_carries_protocol_and_humanagent_meta() {
        let res = build_acp_initialize_result(
            "0.1.0",
            "headless",
            "mac-node-1",
            "local_president",
            Some("http://100.64.0.1:10086"),
            Some("http://100.64.0.2:10086"),
            vec![],
            &["acp.v1", "cluster.direct_http"],
        );
        assert_eq!(res["protocolVersion"], 1);
        assert_eq!(res["agentInfo"]["name"], "humanagent-daemon");
        assert_eq!(res["authMethods"], json!([]));
        assert_eq!(res["_meta"]["humanagent"]["mode"], "headless");
        assert_eq!(res["_meta"]["humanagent"]["ceoUrl"], "http://100.64.0.1:10086");
    }

    #[test]
    fn acp_prompt_parser_supports_standard_content_blocks_and_plain_text() {
        let std_params = json!({
            "sessionId": "proj:explicit",
            "prompt": [
                { "type": "text", "text": "检查构建状态" },
                { "type": "text", "text": "并汇报结果" }
            ]
        });
        assert_eq!(
            parse_acp_prompt_text(&std_params).as_deref(),
            Some("检查构建状态\n并汇报结果")
        );
        let fallback = json!({ "text": "hello" });
        assert_eq!(parse_acp_prompt_text(&fallback).as_deref(), Some("hello"));
    }

    #[test]
    fn acp_event_projection_maps_delta_tool_and_permission() {
        let delta = json!({ "type": "model.delta", "agentKey": "p1:explicit", "delta": "hi" });
        let n1 = project_runtime_event_to_acp_notification(&delta, Some("p1:explicit")).unwrap();
        assert_eq!(n1["method"], "session/update");
        assert_eq!(n1["params"]["update"]["sessionUpdate"], "agent_message_chunk");
        assert_eq!(n1["params"]["update"]["content"]["text"], "hi");
        assert!(project_runtime_event_to_acp_notification(&delta, Some("other:explicit")).is_none());

        let perm = json!({ "type": "permission.request", "agentKey": "p1:explicit", "taskId": "t-1", "question": "允许删除吗？" });
        let n2 = project_runtime_event_to_acp_notification(&perm, None).unwrap();
        assert_eq!(n2["method"], "session/request_permission");
        assert_eq!(n2["params"]["taskId"], "t-1");
    }
}
