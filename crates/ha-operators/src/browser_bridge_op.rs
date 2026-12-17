use crate::zterm_bridge_op::{ZTermDaemonRuntime, ZTermEnvelope, ZTermSendResult};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const BROWSER_BRIDGE_APP_ID: &str = "browser-bridge";
pub const ZTERM_CLIENT_APP_ID: &str = "zterm";

pub const BROWSER_TAKEOVER_REQUEST_TOPIC: &str = "browser.takeover.request.v1";
pub const BROWSER_TAKEOVER_INTENT_TOPIC: &str = "browser.takeover.intent.v1";
pub const BROWSER_TAKEOVER_RESUMED_TOPIC: &str = "browser.takeover.resumed.v1";
pub const BROWSER_OP_REQ_TOPIC: &str = "browser.op.req.v1";
pub const BROWSER_OP_RESP_TOPIC: &str = "browser.op.resp.v1";
pub const BROWSER_FRAME_REQ_TOPIC: &str = "browser.frame.req.v1";
pub const BROWSER_FRAME_RESP_TOPIC: &str = "browser.frame.resp.v1";
pub const BROWSER_INPUT_REQ_TOPIC: &str = "browser.input.req.v1";
pub const BROWSER_INPUT_RESP_TOPIC: &str = "browser.input.resp.v1";

pub const DEFAULT_INPUT_GATE_TTL_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserControlMode {
    AgentActive,
    TakeoverPending,
    HumanControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteWindowInputGateMode {
    Open,
    ObserveOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWindowBrowserMeta {
    pub pid: u32,
    pub window_id: String,
    pub app_bundle_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp_port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWindowInputGateState {
    pub mode: RemoteWindowInputGateMode,
    #[serde(default)]
    pub owner_app_id: String,
    #[serde(default)]
    pub lease_id: String,
    #[serde(default)]
    pub lease_revision: u64,
    #[serde(default)]
    pub expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteWindowTargetSummary {
    pub stream_target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_meta: Option<RemoteWindowBrowserMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_gate: Option<RemoteWindowInputGateState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_target: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTakeoverRequestBody {
    pub device_id: String,
    pub stream_target_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserTakeoverIntentAction {
    RequestTakeover,
    ReleaseToAgent,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTakeoverIntentBody {
    pub action: BrowserTakeoverIntentAction,
    pub session_id: String,
    pub stream_target_id: String,
    #[serde(default)]
    pub lease_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTakeoverResumedBody {
    pub device_id: String,
    pub session_id: String,
    pub stream_target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub lease_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserOpKind {
    Open,
    Navigate,
    Snapshot,
    Click,
    Fill,
    Extract,
    Screenshot,
    Wait,
    Close,
    RequestTakeover,
    Status,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpRequest {
    pub request_id: String,
    pub session_id: String,
    pub op: BrowserOpKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_device_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserOpResponse {
    pub request_id: String,
    pub session_id: String,
    pub ok: bool,
    pub control_mode: BrowserControlMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_path: Option<String>,
    #[serde(default)]
    pub takeover_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserHumanInputEvent {
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<String>,
        #[serde(default, rename = "clickCount")]
        click_count: Option<u32>,
    },
    Move {
        x: f64,
        y: f64,
    },
    Wheel {
        x: f64,
        y: f64,
        #[serde(rename = "deltaX")]
        delta_x: f64,
        #[serde(rename = "deltaY")]
        delta_y: f64,
    },
    Key {
        key: String,
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default, rename = "keyCode")]
        key_code: Option<u32>,
    },
    InsertText {
        text: String,
    },
    Navigate {
        url: String,
    },
    Back,
    Forward,
    Reload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrameRequest {
    pub request_id: String,
    pub session_id: String,
    #[serde(default)]
    pub quality: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFrameResponse {
    pub request_id: String,
    pub session_id: String,
    pub ok: bool,
    pub control_mode: BrowserControlMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub lease_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHumanInputRequest {
    pub request_id: String,
    pub session_id: String,
    pub event: BrowserHumanInputEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserHumanInputResponse {
    pub request_id: String,
    pub session_id: String,
    pub ok: bool,
    pub control_mode: BrowserControlMode,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Pure deterministic control-ownership state machine for one browser session.
/// Enforces atomic operation boundaries: human takeover never interrupts an in-flight
/// operation mid-flight, and no new agent operation can start once takeover is requested
/// or active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserSessionArbitrator {
    pub control_mode: BrowserControlMode,
    pub in_flight_op_id: Option<String>,
    pub lease_id: String,
    pub lease_revision: u64,
    pub takeover_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateAction {
    None,
    LockObserveOnly,
    UnlockOpen,
}

impl BrowserSessionArbitrator {
    pub fn new(lease_id: impl Into<String>) -> Self {
        Self {
            control_mode: BrowserControlMode::AgentActive,
            in_flight_op_id: None,
            lease_id: lease_id.into(),
            lease_revision: 0,
            takeover_reason: None,
        }
    }

    pub fn begin_agent_op(&mut self, op_id: &str) -> Result<GateAction, String> {
        let cur_state = crate::fsm::BrowserArbitratorState::from_parts(
            self.control_mode,
            self.in_flight_op_id.is_some(),
        );
        let (next_state, gate) = crate::fsm::evaluate_browser_arbitrator_transition(
            cur_state,
            crate::fsm::BrowserArbitratorOp::BeginAgentOp,
        )
        .map_err(|msg| {
            if let Some(ref current) = self.in_flight_op_id {
                if cur_state == crate::fsm::BrowserArbitratorState::AgentInFlight {
                    return format!("another browser operation is already in flight: {current}");
                }
            }
            msg
        })?;
        self.in_flight_op_id = Some(op_id.to_string());
        self.control_mode = next_state.control_mode();
        Ok(gate)
    }

    pub fn finish_agent_op(&mut self, op_id: &str) -> GateAction {
        let had_in_flight = self.in_flight_op_id.is_some();
        let matched = self.in_flight_op_id.as_deref() == Some(op_id);
        if matched {
            self.in_flight_op_id = None;
        }
        if !matched && self.in_flight_op_id.is_some() {
            return GateAction::None;
        }
        let cur_state = crate::fsm::BrowserArbitratorState::from_parts(
            self.control_mode,
            had_in_flight,
        );
        if let Ok((next_state, gate)) = crate::fsm::evaluate_browser_arbitrator_transition(
            cur_state,
            crate::fsm::BrowserArbitratorOp::FinishAgentOp,
        ) {
            self.control_mode = next_state.control_mode();
            gate
        } else {
            GateAction::None
        }
    }

    pub fn request_human_takeover(&mut self, reason: Option<String>) -> (BrowserControlMode, GateAction) {
        if reason.is_some() {
            self.takeover_reason = reason;
        }
        let cur_state = crate::fsm::BrowserArbitratorState::from_parts(
            self.control_mode,
            self.in_flight_op_id.is_some(),
        );
        let (next_state, gate) = crate::fsm::evaluate_browser_arbitrator_transition(
            cur_state,
            crate::fsm::BrowserArbitratorOp::RequestHumanTakeover,
        )
        .unwrap_or((cur_state, GateAction::None));
        self.control_mode = next_state.control_mode();
        (self.control_mode, gate)
    }

    pub fn release_to_agent(&mut self) -> (BrowserControlMode, GateAction) {
        let cur_state = crate::fsm::BrowserArbitratorState::from_parts(
            self.control_mode,
            self.in_flight_op_id.is_some(),
        );
        let (next_state, gate) = crate::fsm::evaluate_browser_arbitrator_transition(
            cur_state,
            crate::fsm::BrowserArbitratorOp::ReleaseToAgent,
        )
        .unwrap_or((
            crate::fsm::BrowserArbitratorState::AgentIdle,
            GateAction::LockObserveOnly,
        ));
        self.control_mode = next_state.control_mode();
        self.takeover_reason = None;
        (self.control_mode, gate)
    }

    pub fn cancel_takeover(&mut self) -> (BrowserControlMode, GateAction) {
        let cur_state = crate::fsm::BrowserArbitratorState::from_parts(
            self.control_mode,
            self.in_flight_op_id.is_some(),
        );
        let (next_state, gate) = crate::fsm::evaluate_browser_arbitrator_transition(
            cur_state,
            crate::fsm::BrowserArbitratorOp::CancelTakeover,
        )
        .unwrap_or((
            crate::fsm::BrowserArbitratorState::AgentIdle,
            GateAction::LockObserveOnly,
        ));
        self.control_mode = next_state.control_mode();
        self.takeover_reason = None;
        (self.control_mode, gate)
    }
}

pub async fn zterm_register_browser_bridge(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    instance_id: &str,
    capabilities: &[&str],
    metadata: Value,
) -> Result<Value, String> {
    let url = format!("{}/v1/apps/register", rt.base_url.trim_end_matches('/'));
    let payload = json!({
        "appId": BROWSER_BRIDGE_APP_ID,
        "instanceId": instance_id,
        "version": env!("CARGO_PKG_VERSION"),
        "protocolVersion": 1,
        "status": "online",
        "capabilities": capabilities,
        "metadata": metadata,
        "leaseTtlMs": 90_000,
    });
    client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("browser-bridge register failed: {e}"))?
        .json::<Value>()
        .await
        .map_err(|e| format!("browser-bridge register parse failed: {e}"))
}

pub async fn zterm_heartbeat_browser_bridge(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    instance_id: &str,
    status: &str,
    metadata: Value,
) -> Result<u16, String> {
    let url = format!("{}/v1/apps/heartbeat", rt.base_url.trim_end_matches('/'));
    let payload = json!({
        "appId": BROWSER_BRIDGE_APP_ID,
        "instanceId": instance_id,
        "status": status,
        "metadata": metadata,
        "leaseTtlMs": 90_000,
    });
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("browser-bridge heartbeat failed: {e}"))?;
    Ok(resp.status().as_u16())
}

pub async fn zterm_list_remote_window_targets(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    pid: Option<u32>,
    window_id: Option<&str>,
) -> Result<Vec<RemoteWindowTargetSummary>, String> {
    let mut url = format!("{}/v1/remote-windows/targets", rt.base_url.trim_end_matches('/'));
    let mut params = Vec::new();
    if let Some(p) = pid {
        params.push(format!("pid={p}"));
    }
    if let Some(w) = window_id.filter(|s| !s.trim().is_empty()) {
        params.push(format!("windowId={}", w.trim()));
    }
    if !params.is_empty() {
        url.push('?');
        url.push_str(&params.join("&"));
    }
    let resp = client
        .get(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("remote-windows targets request failed: {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("remote-windows targets parse failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("remote-windows targets HTTP {}: {}", status.as_u16(), val));
    }
    let targets = val
        .get("targets")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    serde_json::from_value(targets)
        .map_err(|e| format!("remote-windows targets decode failed: {e}"))
}

pub async fn zterm_set_remote_window_input_gate(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    stream_target_id: &str,
    mode: RemoteWindowInputGateMode,
    owner_app_id: &str,
    lease_id: &str,
    ttl_ms: u64,
    reason: Option<&str>,
) -> Result<RemoteWindowInputGateState, String> {
    let url = format!(
        "{}/v1/remote-windows/targets/{}/input-gate",
        rt.base_url.trim_end_matches('/'),
        stream_target_id
    );
    let mut payload = json!({
        "mode": mode,
        "ownerAppId": owner_app_id,
        "leaseId": lease_id,
        "ttlMs": ttl_ms,
    });
    if let Some(r) = reason.filter(|s| !s.trim().is_empty()) {
        payload["reason"] = Value::String(r.to_string());
    }
    let resp = client
        .post(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("set input-gate request failed: {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("set input-gate parse failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("set input-gate HTTP {}: {}", status.as_u16(), val));
    }
    let gate_val = val
        .get("inputGate")
        .cloned()
        .ok_or_else(|| format!("set input-gate missing inputGate field: {val}"))?;
    serde_json::from_value(gate_val).map_err(|e| format!("inputGate decode failed: {e}"))
}

pub async fn zterm_delete_remote_window_input_gate(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    stream_target_id: &str,
    owner_app_id: &str,
    lease_id: &str,
) -> Result<RemoteWindowInputGateState, String> {
    let url = format!(
        "{}/v1/remote-windows/targets/{}/input-gate",
        rt.base_url.trim_end_matches('/'),
        stream_target_id
    );
    let resp = client
        .delete(&url)
        .bearer_auth(&rt.local_token)
        .timeout(std::time::Duration::from_secs(5))
        .json(&json!({
            "ownerAppId": owner_app_id,
            "leaseId": lease_id,
        }))
        .send()
        .await
        .map_err(|e| format!("delete input-gate request failed: {e}"))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("delete input-gate parse failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("delete input-gate HTTP {}: {}", status.as_u16(), val));
    }
    let gate_val = val
        .get("inputGate")
        .cloned()
        .ok_or_else(|| format!("delete input-gate missing inputGate field: {val}"))?;
    serde_json::from_value(gate_val).map_err(|e| format!("inputGate decode failed: {e}"))
}

pub async fn zterm_send_browser_envelope(
    client: &Client,
    rt: &ZTermDaemonRuntime,
    target_device_id: &str,
    target_app_id: &str,
    topic: &str,
    body: Value,
    correlation_id: Option<String>,
    delivery_mode: &str,
    ttl_ms: Option<u64>,
) -> Result<ZTermSendResult, String> {
    let envelope = ZTermEnvelope {
        message_id: format!("bb-{}", uuid::Uuid::new_v4()),
        source_app_id: BROWSER_BRIDGE_APP_ID.to_string(),
        target_app_id: target_app_id.to_string(),
        topic: topic.to_string(),
        content_type: "application/json".to_string(),
        body,
        correlation_id,
        delivery_mode: delivery_mode.to_string(),
        ttl_ms,
    };
    crate::zterm_bridge_op::zterm_send_message(client, rt, target_device_id, &envelope).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn arbitrator_respects_atomic_op_boundary_during_takeover() {
        let mut arb = BrowserSessionArbitrator::new("lease-1");
        assert_eq!(arb.control_mode, BrowserControlMode::AgentActive);

        // Start atomic op -> locks window to observe_only
        assert_eq!(arb.begin_agent_op("op-1").unwrap(), GateAction::LockObserveOnly);

        // Concurrent op rejected while op-1 is in flight
        assert!(arb.begin_agent_op("op-2").is_err());

        // Human requests takeover mid-op -> transitions to TakeoverPending (does not unlock yet)
        let (mode, action) = arb.request_human_takeover(Some("login required".into()));
        assert_eq!(mode, BrowserControlMode::TakeoverPending);
        assert_eq!(action, GateAction::None);

        // New agent op blocked while pending
        assert!(arb.begin_agent_op("op-3").is_err());

        // Completing op-1 cleanly hands over to HumanControl and unlocks input gate
        assert_eq!(arb.finish_agent_op("op-1"), GateAction::UnlockOpen);
        assert_eq!(arb.control_mode, BrowserControlMode::HumanControl);

        // Agent ops still blocked while human owns window
        assert!(arb.begin_agent_op("op-4").is_err());

        // Human releases control back to agent -> re-locks to observe_only
        let (mode, action) = arb.release_to_agent();
        assert_eq!(mode, BrowserControlMode::AgentActive);
        assert_eq!(action, GateAction::LockObserveOnly);
        assert!(arb.begin_agent_op("op-5").is_ok());
    }

    #[test]
    fn arbitrator_immediate_takeover_when_idle() {
        let mut arb = BrowserSessionArbitrator::new("lease-idle");
        let (mode, action) = arb.request_human_takeover(Some("captcha".into()));
        assert_eq!(mode, BrowserControlMode::HumanControl);
        assert_eq!(action, GateAction::UnlockOpen);
        assert_eq!(arb.takeover_reason.as_deref(), Some("captcha"));
    }

    #[test]
    fn contracts_serialize_exact_zterm_v1_camel_case() {
        let req = BrowserTakeoverRequestBody {
            device_id: "macbookair".into(),
            stream_target_id: "app-window:4242:9001".into(),
            session_id: "sess-1".into(),
            reason: Some("请扫码登录".into()),
            url: Some("https://example.com/login".into()),
            title: Some("Login".into()),
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["deviceId"], "macbookair");
        assert_eq!(v["streamTargetId"], "app-window:4242:9001");
        assert_eq!(v["sessionId"], "sess-1");

        let intent: BrowserTakeoverIntentBody = serde_json::from_value(json!({
            "action": "release_to_agent",
            "sessionId": "sess-1",
            "streamTargetId": "app-window:4242:9001",
            "leaseRevision": 3
        }))
        .unwrap();
        assert_eq!(intent.action, BrowserTakeoverIntentAction::ReleaseToAgent);
        assert_eq!(intent.lease_revision, 3);
    }

    #[tokio::test]
    async fn remote_windows_http_operators_call_exact_zterm_endpoints() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // Expect 1: GET /v1/remote-windows/targets?pid=4242&windowId=9001
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = s1.read(&mut buf).await.unwrap();
            let req1 = String::from_utf8_lossy(&buf[..n]);
            assert!(req1.contains("GET /v1/remote-windows/targets?pid=4242&windowId=9001"));
            assert!(req1.contains("authorization: Bearer tok-test") || req1.contains("Authorization: Bearer tok-test"));
            let body1 = json!({
                "ok": true,
                "targets": [{
                    "streamTargetId": "app-window:4242:9001",
                    "browserMeta": {
                        "pid": 4242,
                        "windowId": "9001",
                        "appBundleId": "com.google.Chrome",
                        "cdpPort": 9222
                    }
                }]
            })
            .to_string();
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body1.len(),
                body1
            );
            s1.write_all(resp1.as_bytes()).await.unwrap();

            // Expect 2: POST /v1/remote-windows/targets/app-window:4242:9001/input-gate
            let (mut s2, _) = listener.accept().await.unwrap();
            let n2 = s2.read(&mut buf).await.unwrap();
            let req2 = String::from_utf8_lossy(&buf[..n2]);
            assert!(req2.contains("POST /v1/remote-windows/targets/app-window:4242:9001/input-gate"));
            assert!(req2.contains("\"mode\":\"observe_only\""));
            let body2 = json!({
                "ok": true,
                "streamTargetId": "app-window:4242:9001",
                "leaseRevision": 1,
                "inputGate": {
                    "mode": "observe_only",
                    "ownerAppId": "browser-bridge",
                    "leaseId": "lease-1",
                    "leaseRevision": 1,
                    "expiresAtMs": 9999999999999u64,
                    "reason": "Agent operating"
                }
            })
            .to_string();
            let resp2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body2.len(),
                body2
            );
            s2.write_all(resp2.as_bytes()).await.unwrap();
        });

        let rt = ZTermDaemonRuntime {
            base_url: format!("http://{addr}"),
            ws_url: None,
            local_token: "tok-test".into(),
            device_id: "mac-studio".into(),
            daemon_host_id: Some("mac-studio".into()),
            protocol_version: 1,
            pid: None,
            updated_at: None,
        };
        let client = Client::new();
        let targets = zterm_list_remote_window_targets(&client, &rt, Some(4242), Some("9001"))
            .await
            .unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].stream_target_id, "app-window:4242:9001");
        assert_eq!(targets[0].browser_meta.as_ref().unwrap().cdp_port, Some(9222));

        let gate = zterm_set_remote_window_input_gate(
            &client,
            &rt,
            "app-window:4242:9001",
            RemoteWindowInputGateMode::ObserveOnly,
            BROWSER_BRIDGE_APP_ID,
            "lease-1",
            60_000,
            Some("Agent operating"),
        )
        .await
        .unwrap();
        assert_eq!(gate.mode, RemoteWindowInputGateMode::ObserveOnly);
        assert_eq!(gate.lease_revision, 1);
        server.await.unwrap();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserBackendKind {
    EgoBrowser,
    ChromeCdp,
}

impl BrowserBackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EgoBrowser => "ego-browser",
            Self::ChromeCdp => "chrome-cdp",
        }
    }

    pub fn from_backend_str(raw: &str) -> Self {
        if raw == "ego-browser" {
            Self::EgoBrowser
        } else {
            Self::ChromeCdp
        }
    }
}

#[derive(Clone, Copy)]
struct BrowserBackendSelectionRule {
    has_valid_cdp_port: Option<bool>,
    ego_available: Option<bool>,
    backend: BrowserBackendKind,
}

// @table:decisions object=BrowserBackendSelection module=browser_bridge_op
const BROWSER_BACKEND_SELECTION_TABLE: &[BrowserBackendSelectionRule] = &[
    BrowserBackendSelectionRule {
        has_valid_cdp_port: Some(true),
        ego_available: None,
        backend: BrowserBackendKind::ChromeCdp,
    },
    BrowserBackendSelectionRule {
        has_valid_cdp_port: Some(false),
        ego_available: Some(true),
        backend: BrowserBackendKind::EgoBrowser,
    },
    BrowserBackendSelectionRule {
        has_valid_cdp_port: Some(false),
        ego_available: Some(false),
        backend: BrowserBackendKind::ChromeCdp,
    },
];

pub fn select_browser_backend(has_valid_cdp_port: bool, ego_available: bool) -> BrowserBackendKind {
    let opt_eq = |rule_val: Option<bool>, fact_val: bool| rule_val.is_none_or(|v| v == fact_val);
    let rule = appsdk_table_engine::find_rule(BROWSER_BACKEND_SELECTION_TABLE, |r| {
        opt_eq(r.has_valid_cdp_port, has_valid_cdp_port) && opt_eq(r.ego_available, ego_available)
    })
    .expect("BROWSER_BACKEND_SELECTION_TABLE unique")
    .expect("BROWSER_BACKEND_SELECTION_TABLE total");
    rule.backend
}

#[derive(Clone, Copy)]
struct BrowserStreamTargetMatchRule {
    preferred_backend: BrowserBackendKind,
    app_bundle_contains_ego: Option<bool>,
    app_bundle_contains_chrome: Option<bool>,
}

// @table:decisions object=BrowserStreamTarget module=browser_bridge_op
const BROWSER_STREAM_TARGET_MATCH_TABLE: &[BrowserStreamTargetMatchRule] = &[
    BrowserStreamTargetMatchRule {
        preferred_backend: BrowserBackendKind::EgoBrowser,
        app_bundle_contains_ego: Some(true),
        app_bundle_contains_chrome: None,
    },
    BrowserStreamTargetMatchRule {
        preferred_backend: BrowserBackendKind::ChromeCdp,
        app_bundle_contains_ego: None,
        app_bundle_contains_chrome: Some(true),
    },
];

pub fn pick_browser_stream_target(
    targets: &[RemoteWindowTargetSummary],
    preferred_backend: &str,
) -> Option<String> {
    let preferred = BrowserBackendKind::from_backend_str(preferred_backend);
    let opt_eq = |rule_val: Option<bool>, fact_val: bool| rule_val.is_none_or(|v| v == fact_val);
    // 1. Prefer targets with explicit browserMeta matching backend hint
    for t in targets {
        if let Some(ref meta) = t.browser_meta {
            let lower = meta.app_bundle_id.to_ascii_lowercase();
            let is_ego = lower.contains("ego");
            let is_chrome = lower.contains("chrome") || lower.contains("chromium");
            let matched = appsdk_table_engine::find_rule(BROWSER_STREAM_TARGET_MATCH_TABLE, |r| {
                r.preferred_backend == preferred
                    && opt_eq(r.app_bundle_contains_ego, is_ego)
                    && opt_eq(r.app_bundle_contains_chrome, is_chrome)
            })
            .expect("BROWSER_STREAM_TARGET_MATCH_TABLE unique")
            .is_some();
            if matched {
                return Some(t.stream_target_id.clone());
            }
        }
    }
    // 2. Fallback to any known browser window with browserMeta
    targets
        .iter()
        .find(|t| t.browser_meta.is_some())
        .map(|t| t.stream_target_id.clone())
}

#[derive(Clone, Copy)]
struct BrowserControlModeReasonRule {
    mode: BrowserControlMode,
    reason: &'static str,
}

// @table:decisions object=BrowserControlModeReason module=browser_bridge_op
const BROWSER_CONTROL_MODE_REASON_TABLE: &[BrowserControlModeReasonRule] = &[
    BrowserControlModeReasonRule {
        mode: BrowserControlMode::HumanControl,
        reason: "人工接管中",
    },
    BrowserControlModeReasonRule {
        mode: BrowserControlMode::AgentActive,
        reason: "Agent 已恢复控制",
    },
    BrowserControlModeReasonRule {
        mode: BrowserControlMode::TakeoverPending,
        reason: "等待当前操作完成",
    },
];

pub fn browser_control_mode_reason(mode: BrowserControlMode) -> Option<&'static str> {
    appsdk_table_engine::find_rule(BROWSER_CONTROL_MODE_REASON_TABLE, |r| r.mode == mode)
        .expect("BROWSER_CONTROL_MODE_REASON_TABLE unique")
        .map(|r| r.reason)
}

