use crate::{KernelRuntime, OrchestrationGateway};
use ha_operators::chrome_cdp_op::{
    chrome_cdp_capture_frame_op, chrome_cdp_dispatch_input_op, chrome_cdp_exec_op,
};
use ha_operators::browser_bridge_op::{
    zterm_delete_remote_window_input_gate, zterm_heartbeat_browser_bridge,
    zterm_list_remote_window_targets, zterm_register_browser_bridge, zterm_send_browser_envelope,
    zterm_set_remote_window_input_gate, BrowserControlMode, BrowserFrameRequest,
    BrowserFrameResponse, BrowserHumanInputRequest, BrowserHumanInputResponse, BrowserOpKind,
    BrowserOpRequest, BrowserOpResponse, BrowserSessionArbitrator, BrowserTakeoverIntentAction,
    BrowserTakeoverIntentBody, BrowserTakeoverRequestBody, BrowserTakeoverResumedBody, GateAction,
    RemoteWindowInputGateMode, BROWSER_BRIDGE_APP_ID, BROWSER_FRAME_REQ_TOPIC,
    BROWSER_FRAME_RESP_TOPIC, BROWSER_INPUT_REQ_TOPIC, BROWSER_INPUT_RESP_TOPIC,
    BROWSER_OP_REQ_TOPIC, BROWSER_OP_RESP_TOPIC, BROWSER_TAKEOVER_INTENT_TOPIC,
    BROWSER_TAKEOVER_REQUEST_TOPIC, BROWSER_TAKEOVER_RESUMED_TOPIC, DEFAULT_INPUT_GATE_TTL_MS,
    ZTERM_CLIENT_APP_ID,
};
use ha_operators::zterm_bridge_op::{
    load_zterm_daemon_runtime, zterm_consume_message, zterm_directory, ZTermDaemonRuntime,
    ZTermInboundRecord,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use uuid::Uuid;

const EGO_JSON_MARKER: &str = "__HA_BROWSER_JSON__";

#[derive(Debug, Clone)]
pub struct BrowserSessionRecord {
    pub session_id: String,
    pub space_name: String,
    pub backend: String,
    pub cdp_port: Option<u16>,
    pub cdp_target_id: Option<String>,
    pub stream_target_id: Option<String>,
    pub requester_device_id: Option<String>,
    pub last_url: Option<String>,
    pub last_title: Option<String>,
    pub last_snapshot: Option<String>,
    pub arbitrator: BrowserSessionArbitrator,
}

#[derive(Default)]
pub struct BrowserBridgeState {
    pub sessions: Mutex<HashMap<String, BrowserSessionRecord>>,
    pub pending_remote_ops: Mutex<HashMap<String, oneshot::Sender<BrowserOpResponse>>>,
    pub pending_remote_frames: Mutex<HashMap<String, oneshot::Sender<BrowserFrameResponse>>>,
    pub pending_remote_inputs: Mutex<HashMap<String, oneshot::Sender<BrowserHumanInputResponse>>>,
    pub pending_takeover_resumes: Mutex<HashMap<String, Vec<oneshot::Sender<BrowserTakeoverResumedBody>>>>,
}

fn resolve_ego_browser_bin() -> Option<String> {
    let mut candidates = vec!["ego-browser".to_string()];
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            candidates.push(format!("{}/.local/bin/ego-browser", home.trim_end_matches('/')));
        }
    }
    candidates.push("/opt/homebrew/bin/ego-browser".to_string());
    candidates.push("/usr/local/bin/ego-browser".to_string());
    for bin in candidates {
        if std::process::Command::new(&bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Some(bin);
        }
    }
    None
}

fn ego_browser_available() -> bool {
    resolve_ego_browser_bin().is_some()
}

fn pick_browser_stream_target(
    targets: &[ha_operators::browser_bridge_op::RemoteWindowTargetSummary],
    preferred_backend: &str,
) -> Option<String> {
    // 1. Prefer targets with explicit browserMeta matching backend hint
    for t in targets {
        if let Some(ref meta) = t.browser_meta {
            let lower = meta.app_bundle_id.to_ascii_lowercase();
            if preferred_backend == "ego-browser" && lower.contains("ego") {
                return Some(t.stream_target_id.clone());
            }
            if preferred_backend == "chrome-cdp" && (lower.contains("chrome") || lower.contains("chromium")) {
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

fn build_ego_script(space_name: &str, req: &BrowserOpRequest, screenshot_path: Option<&str>) -> String {
    let space_json = serde_json::to_string(space_name).unwrap_or_else(|_| "\"ha-default\"".into());
    let op_str = serde_json::to_string(&req.op).unwrap_or_else(|_| "\"snapshot\"".into());
    let url_json = serde_json::to_string(&req.url).unwrap_or_else(|_| "null".into());
    let selector_json = serde_json::to_string(&req.selector).unwrap_or_else(|_| "null".into());
    let text_json = serde_json::to_string(&req.text).unwrap_or_else(|_| "null".into());
    let script_json = serde_json::to_string(&req.script).unwrap_or_else(|_| "null".into());
    let timeout_ms = req.timeout_ms.unwrap_or(15_000).clamp(1_000, 120_000);
    let shot_json = serde_json::to_string(&screenshot_path).unwrap_or_else(|_| "null".into());

    format!(
        r#"
const spaceName = {space_json};
const op = {op_str};
const targetUrl = {url_json};
const selector = {selector_json};
const fillText = {text_json};
const evalScript = {script_json};
const timeoutMs = {timeout_ms};
const shotPath = {shot_json};

async function run() {{
  const task = await taskSpace(spaceName);
  let pages = await task.pages();
  let page = pages.find((p) => p.label === "p1") || pages[0];
  if (op === "close") {{
    if (page) {{
      await page.close();
    }}
    await task.finish({{ keep: [] }});
    return {{ closed: true }};
  }}
  if (!page) {{
    page = await task.newPage();
  }}
  let textOut = null;
  let snapshotOut = null;
  let savedShot = null;

  if (op === "open" || op === "navigate") {{
    if (targetUrl) {{
      await page.goto(targetUrl, {{ timeout: timeoutMs }});
    }}
    snapshotOut = await page.snapshot();
  }} else if (op === "snapshot") {{
    snapshotOut = await page.snapshot();
  }} else if (op === "click") {{
    if (!selector) throw new Error("click requires selector");
    await page.click(selector, {{ timeout: timeoutMs }});
    snapshotOut = await page.snapshot();
  }} else if (op === "fill") {{
    if (!selector) throw new Error("fill requires selector");
    await page.fill(selector, fillText ?? "", {{ timeout: timeoutMs }});
    snapshotOut = await page.snapshot();
  }} else if (op === "extract") {{
    if (evalScript) {{
      const res = await page.evaluate(evalScript);
      textOut = typeof res === "string" ? res : JSON.stringify(res);
    }} else {{
      textOut = await page.evaluate(() => document.body ? document.body.innerText.slice(0, 16000) : "");
    }}
  }} else if (op === "screenshot") {{
    if (shotPath) {{
      await page.screenshot({{ path: shotPath }});
      savedShot = shotPath;
    }} else {{
      await page.screenshot();
    }}
  }} else if (op === "wait") {{
    if (selector) {{
      await page.waitForSelector(selector, {{ timeout: timeoutMs }});
    }} else if (targetUrl) {{
      await page.waitForURL(targetUrl, {{ timeout: timeoutMs }});
    }} else {{
      await page.waitForTimeout(Math.min(timeoutMs, 10000));
    }}
    snapshotOut = await page.snapshot();
  }}

  const curUrl = await page.url();
  const curTitle = await page.title();
  return {{
    url: curUrl,
    title: curTitle,
    snapshot: typeof snapshotOut === "string" ? snapshotOut.slice(0, 16000) : snapshotOut,
    text: textOut,
    screenshotPath: savedShot,
  }};
}}

run()
  .then((out) => console.log("{EGO_JSON_MARKER}" + JSON.stringify({{ ok: true, ...out }})))
  .catch((err) => {{
    console.log("{EGO_JSON_MARKER}" + JSON.stringify({{ ok: false, error: err?.message || String(err) }}));
    process.exitCode = 1;
  }});
"#
    )
}

async fn run_ego_raw_script(script: &str, timeout_ms: u64) -> Result<Value, String> {
    let bin = resolve_ego_browser_bin()
        .ok_or_else(|| "ego-browser binary not found in PATH or ~/.local/bin".to_string())?;
    let mut child = tokio::process::Command::new(&bin)
        .arg("nodejs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {bin}: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .await
            .map_err(|e| format!("failed to write ego-browser script: {e}"))?;
        let _ = stdin.shutdown().await;
    }

    let output = tokio::time::timeout(
        std::time::Duration::from_millis(timeout_ms),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| format!("ego-browser timed out after {timeout_ms}ms"))?
    .map_err(|e| format!("ego-browser wait failed: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stdout.lines().rev().chain(stderr.lines().rev()) {
        if let Some(json_str) = line.strip_prefix(EGO_JSON_MARKER) {
            let parsed: Value = serde_json::from_str(json_str)
                .map_err(|e| format!("ego-browser json parse failed: {e}"))?;
            if parsed.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                return Ok(parsed);
            }
            let err_msg = parsed
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("ego-browser operation failed");
            return Err(err_msg.to_string());
        }
    }
    Err(format!(
        "ego-browser exited without structured output (code={:?}): {}",
        output.status.code(),
        stderr.trim()
    ))
}

async fn run_ego_browser_op(
    space_name: &str,
    req: &BrowserOpRequest,
    screenshot_path: Option<&str>,
) -> Result<Value, String> {
    let script = build_ego_script(space_name, req, screenshot_path);
    let timeout_ms = req.timeout_ms.unwrap_or(30_000).clamp(5_000, 180_000) + 10_000;
    run_ego_raw_script(&script, timeout_ms).await
}

async fn run_ego_browser_frame(space_name: &str, quality: u8) -> Result<Value, String> {
    let space_json = serde_json::to_string(space_name).unwrap_or_else(|_| "\"ha-default\"".into());
    let q = quality.clamp(20, 95);
    let script = format!(
        r#"
const spaceName = {space_json};
async function run() {{
  const task = await taskSpace(spaceName);
  let pages = await task.pages();
  let page = pages.find((p) => p.label === "p1") || pages[0];
  if (!page) throw new Error("no active page in ego-browser space");
  const meta = await page.evaluate(() => ({{
    url: location.href || "",
    title: document.title || "",
    width: window.innerWidth || 1280,
    height: window.innerHeight || 800
  }}));
  const shot = await page.cdp("Page.captureScreenshot", {{ format: "jpeg", quality: {q} }});
  if (!shot || !shot.data) throw new Error("Page.captureScreenshot returned no data");
  return {{
    url: meta.url,
    title: meta.title,
    width: meta.width,
    height: meta.height,
    mimeType: "image/jpeg",
    dataBase64: shot.data
  }};
}}
run()
  .then((out) => console.log("{EGO_JSON_MARKER}" + JSON.stringify({{ ok: true, ...out }})))
  .catch((err) => {{
    console.log("{EGO_JSON_MARKER}" + JSON.stringify({{ ok: false, error: err?.message || String(err) }}));
    process.exitCode = 1;
  }});
"#
    );
    run_ego_raw_script(&script, 15_000).await
}

async fn run_ego_browser_input(
    space_name: &str,
    event: &ha_operators::browser_bridge_op::BrowserHumanInputEvent,
) -> Result<(), String> {
    let space_json = serde_json::to_string(space_name).unwrap_or_else(|_| "\"ha-default\"".into());
    let ev_json = serde_json::to_string(event).unwrap_or_else(|_| "{}".into());
    let script = format!(
        r#"
const spaceName = {space_json};
const ev = {ev_json};
async function run() {{
  const task = await taskSpace(spaceName);
  let pages = await task.pages();
  let page = pages.find((p) => p.label === "p1") || pages[0];
  if (!page) throw new Error("no active page in ego-browser space");
  if (ev.kind === "click") {{
    await page.mouse.click(ev.x, ev.y, {{ button: ev.button || "left", clickCount: ev.clickCount || 1 }});
  }} else if (ev.kind === "move") {{
    await page.mouse.move(ev.x, ev.y);
  }} else if (ev.kind === "wheel") {{
    await page.mouse.move(ev.x, ev.y);
    await page.mouse.wheel(ev.deltaX || 0, ev.deltaY || 0);
  }} else if (ev.kind === "insert_text") {{
    await page.keyboard.insertText(ev.text || "");
  }} else if (ev.kind === "key") {{
    await page.keyboard.press(ev.key || "Enter");
  }} else if (ev.kind === "navigate") {{
    await page.goto(ev.url, {{ timeout: 20000 }});
  }} else if (ev.kind === "back") {{
    await page.evaluate(() => history.back());
  }} else if (ev.kind === "forward") {{
    await page.evaluate(() => history.forward());
  }} else if (ev.kind === "reload") {{
    await page.reload({{ timeout: 20000 }});
  }}
  return {{ ok: true }};
}}
run()
  .then((out) => console.log("{EGO_JSON_MARKER}" + JSON.stringify(out)))
  .catch((err) => {{
    console.log("{EGO_JSON_MARKER}" + JSON.stringify({{ ok: false, error: err?.message || String(err) }}));
    process.exitCode = 1;
  }});
"#
    );
    run_ego_raw_script(&script, 25_000).await.map(|_| ())
}

async fn run_chrome_cdp_op(
    client: &reqwest::Client,
    cdp_port: u16,
    cdp_target_id: Option<&str>,
    req: &BrowserOpRequest,
    screenshot_path: Option<&str>,
) -> Result<Value, String> {
    chrome_cdp_exec_op(client, cdp_port, cdp_target_id, req, screenshot_path).await
}

impl KernelRuntime {
    pub(crate) fn build_browser_bridge_metadata(&self) -> Value {
        let sessions: Vec<Value> = self
            .browser_bridge
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| {
                json!({
                    "sessionId": s.session_id,
                    "backend": s.backend,
                    "controlMode": s.arbitrator.control_mode,
                    "streamTargetId": s.stream_target_id,
                    "url": s.last_url,
                    "title": s.last_title,
                    "leaseRevision": s.arbitrator.lease_revision,
                })
            })
            .collect();
        json!({
            "sessions": sessions,
            "egoBrowserAvailable": ego_browser_available(),
            "port": self.gateway_port(),
        })
    }

    pub fn browser_list_local_sessions(&self) -> Value {
        let sessions: Vec<Value> = self
            .browser_bridge
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| {
                json!({
                    "sessionId": s.session_id,
                    "spaceName": s.space_name,
                    "backend": s.backend,
                    "controlMode": s.arbitrator.control_mode,
                    "streamTargetId": s.stream_target_id,
                    "url": s.last_url,
                    "title": s.last_title,
                    "takeoverReason": s.arbitrator.takeover_reason,
                    "leaseRevision": s.arbitrator.lease_revision,
                })
            })
            .collect();
        json!({
            "ok": true,
            "egoBrowserAvailable": ego_browser_available(),
            "sessions": sessions,
        })
    }

    pub async fn browser_list_nodes(&self) -> Value {
        let local_ego = ego_browser_available();
        let local_sessions = self.browser_list_local_sessions();
        let Some(rt) = load_zterm_daemon_runtime() else {
            return json!({
                "ok": true,
                "ztermAvailable": false,
                "localDeviceId": "local",
                "egoBrowserAvailable": local_ego,
                "localSessions": local_sessions["sessions"],
                "nodes": [{
                    "deviceId": "local",
                    "deviceName": "local",
                    "isLocal": true,
                    "online": true,
                    "capabilities": if local_ego { json!(["ego-browser", "chrome-cdp"]) } else { json!(["chrome-cdp"]) },
                }],
            });
        };

        let dir = zterm_directory(&self.client, &rt, Some(BROWSER_BRIDGE_APP_ID))
            .await
            .ok();
        let local_targets = zterm_list_remote_window_targets(&self.client, &rt, None, None)
            .await
            .unwrap_or_default();
        let devices = dir
            .as_ref()
            .and_then(|d| d.get("directory"))
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut nodes: Vec<Value> = devices
            .into_iter()
            .filter_map(|dev| {
                let device_id = dev.get("deviceId").and_then(|v| v.as_str())?.to_string();
                let device_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&device_id)
                    .to_string();
                let apps = dev
                    .get("daemon")
                    .and_then(|d| d.get("apps"))
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let bb_app = apps.iter().find(|a| {
                    a.get("appId").and_then(|v| v.as_str()) == Some(BROWSER_BRIDGE_APP_ID)
                        && a.get("status").and_then(|v| v.as_str()) != Some("offline")
                });
                let is_local = device_id == rt.device_id;
                if bb_app.is_none() && !is_local {
                    return None;
                }
                Some(json!({
                    "deviceId": device_id,
                    "deviceName": device_name,
                    "isLocal": is_local,
                    "online": bb_app.is_some() || is_local,
                    "capabilities": bb_app.and_then(|a| a.get("capabilities")).cloned().unwrap_or_else(|| json!([])),
                    "metadata": bb_app.and_then(|a| a.get("metadata")).cloned().unwrap_or_else(|| json!({})),
                }))
            })
            .collect();

        if !nodes.iter().any(|n| n.get("isLocal").and_then(|v| v.as_bool()) == Some(true)) {
            nodes.insert(
                0,
                json!({
                    "deviceId": rt.device_id,
                    "deviceName": rt.device_id,
                    "isLocal": true,
                    "online": true,
                    "capabilities": if local_ego { json!(["ego-browser", "chrome-cdp", "remote-window-takeover"]) } else { json!(["chrome-cdp", "remote-window-takeover"]) },
                }),
            );
        }

        json!({
            "ok": true,
            "ztermAvailable": true,
            "localDeviceId": rt.device_id,
            "egoBrowserAvailable": local_ego,
            "localSessions": local_sessions["sessions"],
            "localRemoteWindowTargets": local_targets,
            "nodes": nodes,
        })
    }

    async fn apply_gate_action(
        &self,
        zt: Option<&ZTermDaemonRuntime>,
        stream_target_id: Option<&str>,
        lease_id: &str,
        action: GateAction,
        reason: Option<&str>,
    ) -> Option<u64> {
        let (Some(rt), Some(target_id)) = (zt, stream_target_id) else {
            return None;
        };
        let mode = match action {
            GateAction::None => return None,
            GateAction::LockObserveOnly => RemoteWindowInputGateMode::ObserveOnly,
            GateAction::UnlockOpen => RemoteWindowInputGateMode::Open,
        };
        match zterm_set_remote_window_input_gate(
            &self.client,
            rt,
            target_id,
            mode,
            BROWSER_BRIDGE_APP_ID,
            lease_id,
            DEFAULT_INPUT_GATE_TTL_MS,
            reason,
        )
        .await
        {
            Ok(gate) => Some(gate.lease_revision),
            Err(_) => None,
        }
    }

    async fn emit_takeover_request_to_zterm(
        &self,
        zt: Option<&ZTermDaemonRuntime>,
        session: &BrowserSessionRecord,
        reason: Option<String>,
    ) {
        let Some(rt) = zt else {
            return;
        };
        let Some(ref stream_target_id) = session.stream_target_id else {
            return;
        };
        let body = BrowserTakeoverRequestBody {
            device_id: rt.device_id.clone(),
            stream_target_id: stream_target_id.clone(),
            session_id: session.session_id.clone(),
            reason: reason.or_else(|| session.arbitrator.takeover_reason.clone()),
            url: session.last_url.clone(),
            title: session.last_title.clone(),
        };
        let body_val = serde_json::to_value(&body).unwrap_or_else(|_| json!({}));
        // Notify local zterm client
        let _ = zterm_send_browser_envelope(
            &self.client,
            rt,
            &rt.device_id,
            ZTERM_CLIENT_APP_ID,
            BROWSER_TAKEOVER_REQUEST_TOPIC,
            body_val.clone(),
            Some(session.session_id.clone()),
            "durable_queue",
            Some(300_000),
        )
        .await;
        // Also notify remote requester device if different
        if let Some(ref requester) = session.requester_device_id {
            if !requester.is_empty() && requester != &rt.device_id {
                let _ = zterm_send_browser_envelope(
                    &self.client,
                    rt,
                    requester,
                    ZTERM_CLIENT_APP_ID,
                    BROWSER_TAKEOVER_REQUEST_TOPIC,
                    body_val,
                    Some(session.session_id.clone()),
                    "durable_queue",
                    Some(300_000),
                )
                .await;
            }
        }
    }

    pub async fn execute_local_browser_op(&self, req: BrowserOpRequest) -> BrowserOpResponse {
        let zt = load_zterm_daemon_runtime();
        let local_device_id = zt
            .as_ref()
            .map(|r| r.device_id.clone())
            .unwrap_or_else(|| "local".to_string());

        // Read-only Status path never blocks on control_mode
        if req.op == BrowserOpKind::Status {
            let sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = sessions.get(&req.session_id) {
                return BrowserOpResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: true,
                    control_mode: s.arbitrator.control_mode,
                    device_id: Some(local_device_id),
                    stream_target_id: s.stream_target_id.clone(),
                    backend: Some(s.backend.clone()),
                    url: s.last_url.clone(),
                    title: s.last_title.clone(),
                    snapshot: s.last_snapshot.clone(),
                    text: None,
                    screenshot_path: None,
                    takeover_required: s.arbitrator.control_mode != BrowserControlMode::AgentActive,
                    reason: s.arbitrator.takeover_reason.clone(),
                    lease_revision: Some(s.arbitrator.lease_revision),
                    error: None,
                };
            }
            return BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::AgentActive,
                device_id: Some(local_device_id),
                stream_target_id: None,
                backend: None,
                url: None,
                title: None,
                snapshot: None,
                text: None,
                screenshot_path: None,
                takeover_required: false,
                reason: None,
                lease_revision: None,
                error: Some("browser session not found".into()),
            };
        }

        // Ensure session record exists
        let (backend, space_name, cdp_port, cdp_target_id, lease_id, mut stream_target_id) = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let rec = sessions.entry(req.session_id.clone()).or_insert_with(|| {
                let backend = if req.cdp_port.is_some() {
                    "chrome-cdp".to_string()
                } else if ego_browser_available() {
                    "ego-browser".to_string()
                } else {
                    "chrome-cdp".to_string()
                };
                BrowserSessionRecord {
                    session_id: req.session_id.clone(),
                    space_name: req
                        .space_name
                        .clone()
                        .unwrap_or_else(|| format!("ha-{}", req.session_id)),
                    backend,
                    cdp_port: req.cdp_port,
                    cdp_target_id: None,
                    stream_target_id: None,
                    requester_device_id: req.requester_device_id.clone(),
                    last_url: None,
                    last_title: None,
                    last_snapshot: None,
                    arbitrator: BrowserSessionArbitrator::new(format!("lease-{}", Uuid::new_v4())),
                }
            });
            if req.requester_device_id.is_some() {
                rec.requester_device_id = req.requester_device_id.clone();
            }
            (
                rec.backend.clone(),
                rec.space_name.clone(),
                rec.cdp_port.unwrap_or(9222),
                rec.cdp_target_id.clone(),
                rec.arbitrator.lease_id.clone(),
                rec.stream_target_id.clone(),
            )
        };

        // Explicit RequestTakeover path
        if req.op == BrowserOpKind::RequestTakeover {
            // Try binding stream_target_id if not yet bound
            if stream_target_id.is_none() {
                if let Some(ref rt) = zt {
                    if let Ok(targets) = zterm_list_remote_window_targets(&self.client, rt, None, None).await {
                        stream_target_id = pick_browser_stream_target(&targets, &backend);
                    }
                }
            }
            let (mode, action, snapshot_rec) = {
                let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
                let rec = sessions.get_mut(&req.session_id).unwrap();
                if rec.stream_target_id.is_none() {
                    rec.stream_target_id = stream_target_id.clone();
                }
                let (m, a) = rec.arbitrator.request_human_takeover(req.reason.clone());
                (m, a, rec.clone())
            };
            let new_rev = self
                .apply_gate_action(
                    zt.as_ref(),
                    snapshot_rec.stream_target_id.as_deref(),
                    &lease_id,
                    action,
                    req.reason.as_deref(),
                )
                .await;
            if let Some(rev) = new_rev {
                if let Some(rec) = self
                    .browser_bridge
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&req.session_id)
                {
                    rec.arbitrator.lease_revision = rev;
                }
            }
            if mode == BrowserControlMode::HumanControl {
                self.emit_takeover_request_to_zterm(zt.as_ref(), &snapshot_rec, req.reason.clone())
                    .await;
            }
            return BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: true,
                control_mode: mode,
                device_id: Some(local_device_id),
                stream_target_id: snapshot_rec.stream_target_id,
                backend: Some(snapshot_rec.backend),
                url: snapshot_rec.last_url,
                title: snapshot_rec.last_title,
                snapshot: snapshot_rec.last_snapshot,
                text: None,
                screenshot_path: None,
                takeover_required: true,
                reason: req.reason.or(snapshot_rec.arbitrator.takeover_reason),
                lease_revision: new_rev.or(Some(snapshot_rec.arbitrator.lease_revision)),
                error: None,
            };
        }

        // Acquire atomic op slot on arbitrator
        let begin_res = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let rec = sessions.get_mut(&req.session_id).unwrap();
            match rec.arbitrator.begin_agent_op(&req.request_id) {
                Ok(action) => Ok((action, rec.arbitrator.control_mode)),
                Err(msg) => Err((msg, rec.arbitrator.control_mode, rec.arbitrator.takeover_reason.clone())),
            }
        };
        let gate_before = match begin_res {
            Ok((action, _)) => action,
            Err((msg, mode, reason)) => {
                return BrowserOpResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: false,
                    control_mode: mode,
                    device_id: Some(local_device_id),
                    stream_target_id,
                    backend: Some(backend),
                    url: None,
                    title: None,
                    snapshot: None,
                    text: None,
                    screenshot_path: None,
                    takeover_required: mode != BrowserControlMode::AgentActive,
                    reason,
                    lease_revision: None,
                    error: Some(msg),
                };
            }
        };

        // Bind streamTargetId if available and lock window to observe_only
        if stream_target_id.is_none() {
            if let Some(ref rt) = zt {
                if let Ok(targets) = zterm_list_remote_window_targets(&self.client, rt, None, None).await {
                    stream_target_id = pick_browser_stream_target(&targets, &backend);
                    if stream_target_id.is_some() {
                        if let Some(rec) = self
                            .browser_bridge
                            .sessions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&req.session_id)
                        {
                            rec.stream_target_id = stream_target_id.clone();
                        }
                    }
                }
            }
        }
        if let Some(rev) = self
            .apply_gate_action(
                zt.as_ref(),
                stream_target_id.as_deref(),
                &lease_id,
                gate_before,
                Some("Agent 正在自动操作浏览器"),
            )
            .await
        {
            if let Some(rec) = self
                .browser_bridge
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&req.session_id)
            {
                rec.arbitrator.lease_revision = rev;
            }
        }

        // Prepare screenshot path if requested
        let shot_path = if req.op == BrowserOpKind::Screenshot {
            let dir = self.data_root().join("artifacts").join("browser");
            let _ = std::fs::create_dir_all(&dir);
            Some(
                dir.join(format!("{}-{}.png", req.session_id, Uuid::new_v4()))
                    .to_string_lossy()
                    .to_string(),
            )
        } else {
            None
        };

        // Execute atomic browser operation
        let exec_res = if backend == "ego-browser" {
            run_ego_browser_op(&space_name, &req, shot_path.as_deref()).await
        } else {
            run_chrome_cdp_op(
                &self.client,
                cdp_port,
                cdp_target_id.as_deref(),
                &req,
                shot_path.as_deref(),
            )
            .await
        };

        // Re-check streamTargetId after Open in case browser window just appeared
        if stream_target_id.is_none() && req.op == BrowserOpKind::Open {
            if let Some(ref rt) = zt {
                if let Ok(targets) = zterm_list_remote_window_targets(&self.client, rt, None, None).await {
                    stream_target_id = pick_browser_stream_target(&targets, &backend);
                }
            }
        }

        // Complete atomic op and check whether TakeoverPending now hands off to HumanControl
        let (post_action, final_mode, final_rev, post_snapshot_rec) = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if req.op == BrowserOpKind::Close {
                let removed = sessions.remove(&req.session_id);
                (
                    GateAction::UnlockOpen,
                    BrowserControlMode::AgentActive,
                    removed.as_ref().map(|r| r.arbitrator.lease_revision).unwrap_or(0),
                    removed,
                )
            } else if let Some(rec) = sessions.get_mut(&req.session_id) {
                if rec.stream_target_id.is_none() {
                    rec.stream_target_id = stream_target_id.clone();
                }
                if let Ok(ref val) = exec_res {
                    if let Some(tid) = val.get("cdpTargetId").and_then(|v| v.as_str()) {
                        rec.cdp_target_id = Some(tid.to_string());
                    }
                    if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                        rec.last_url = Some(u.to_string());
                    }
                    if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                        rec.last_title = Some(t.to_string());
                    }
                    if let Some(s) = val.get("snapshot").and_then(|v| v.as_str()) {
                        rec.last_snapshot = Some(s.to_string());
                    }
                }
                let action = rec.arbitrator.finish_agent_op(&req.request_id);
                (action, rec.arbitrator.control_mode, rec.arbitrator.lease_revision, Some(rec.clone()))
            } else {
                (GateAction::None, BrowserControlMode::AgentActive, 0, None)
            }
        };

        if req.op == BrowserOpKind::Close {
            if let (Some(ref rt), Some(ref tid)) = (&zt, &stream_target_id) {
                let _ = zterm_delete_remote_window_input_gate(
                    &self.client,
                    rt,
                    tid,
                    BROWSER_BRIDGE_APP_ID,
                    &lease_id,
                )
                .await;
            }
        } else if post_action == GateAction::UnlockOpen {
            let _ = self
                .apply_gate_action(
                    zt.as_ref(),
                    stream_target_id.as_deref(),
                    &lease_id,
                    GateAction::UnlockOpen,
                    Some("人工接管中"),
                )
                .await;
            if let Some(ref rec) = post_snapshot_rec {
                self.emit_takeover_request_to_zterm(zt.as_ref(), rec, None).await;
            }
        }

        match exec_res {
            Ok(val) => BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: true,
                control_mode: final_mode,
                device_id: Some(local_device_id),
                stream_target_id,
                backend: Some(backend),
                url: val.get("url").and_then(|v| v.as_str()).map(String::from),
                title: val.get("title").and_then(|v| v.as_str()).map(String::from),
                snapshot: val.get("snapshot").and_then(|v| v.as_str()).map(String::from),
                text: val.get("text").and_then(|v| v.as_str()).map(String::from),
                screenshot_path: val
                    .get("screenshotPath")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                takeover_required: final_mode == BrowserControlMode::HumanControl,
                reason: post_snapshot_rec.and_then(|r| r.arbitrator.takeover_reason),
                lease_revision: Some(final_rev),
                error: None,
            },
            Err(err) => BrowserOpResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: final_mode,
                device_id: Some(local_device_id),
                stream_target_id,
                backend: Some(backend),
                url: None,
                title: None,
                snapshot: None,
                text: None,
                screenshot_path: None,
                takeover_required: final_mode == BrowserControlMode::HumanControl,
                reason: None,
                lease_revision: Some(final_rev),
                error: Some(err),
            },
        }
    }

    pub async fn browser_exec(
        &self,
        target_device_id: Option<&str>,
        mut req: BrowserOpRequest,
    ) -> Result<BrowserOpResponse, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);

        if is_local {
            return Ok(self.execute_local_browser_op(req).await);
        }

        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally; cannot reach remote browser".into());
        };
        req.requester_device_id = Some(rt.device_id.clone());
        let req_id = req.request_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_remote_ops
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }

        let body = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
        let send_res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_OP_REQ_TOPIC,
            body,
            Some(req_id.clone()),
            "fail_fast",
            Some(60_000),
        )
        .await;

        match send_res {
            Err(err) => {
                self.browser_bridge
                    .pending_remote_ops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to send browser op to {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                self.browser_bridge
                    .pending_remote_ops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm delivery to {target} failed: status={} stage={:?} route={:?}",
                    res.status, res.stage, res.route_kind
                ));
            }
            Ok(_) => {}
        }

        let wait_ms = req.timeout_ms.unwrap_or(35_000).clamp(5_000, 180_000) + 10_000;
        match tokio::time::timeout(std::time::Duration::from_millis(wait_ms), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("remote browser op response channel closed".into()),
            Err(_) => {
                self.browser_bridge
                    .pending_remote_ops
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser op timed out after {wait_ms}ms on {target}"))
            }
        }
    }

    pub async fn execute_local_browser_frame(&self, req: BrowserFrameRequest) -> BrowserFrameResponse {
        let zt = load_zterm_daemon_runtime();
        let local_device_id = zt
            .as_ref()
            .map(|r| r.device_id.clone())
            .unwrap_or_else(|| "local".to_string());
        let session = {
            self.browser_bridge
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&req.session_id)
                .cloned()
        };
        let Some(rec) = session else {
            return BrowserFrameResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::AgentActive,
                device_id: Some(local_device_id),
                url: None,
                title: None,
                width: 0,
                height: 0,
                mime_type: None,
                data_base64: None,
                reason: None,
                lease_revision: 0,
                error: Some("browser session not found".into()),
            };
        };

        let quality = req.quality.unwrap_or(65);
        let cdp_port = rec.cdp_port.unwrap_or(9222);
        let frame_res = if rec.backend == "ego-browser" {
            run_ego_browser_frame(&rec.space_name, quality).await
        } else {
            chrome_cdp_capture_frame_op(
                &self.client,
                cdp_port,
                rec.cdp_target_id.as_deref(),
                quality,
            )
            .await
        };
        match frame_res {
            Ok(val) => {
                if let Some(tid) = val.get("cdpTargetId").and_then(|v| v.as_str()) {
                    if let Some(s) = self
                        .browser_bridge
                        .sessions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(&req.session_id)
                    {
                        if s.cdp_target_id.is_none() {
                            s.cdp_target_id = Some(tid.to_string());
                        }
                        if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                            s.last_url = Some(u.to_string());
                        }
                        if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                            s.last_title = Some(t.to_string());
                        }
                    }
                }
                BrowserFrameResponse {
                    request_id: req.request_id,
                    session_id: req.session_id,
                    ok: true,
                    control_mode: rec.arbitrator.control_mode,
                    device_id: Some(local_device_id),
                    url: val.get("url").and_then(|v| v.as_str()).map(String::from),
                    title: val.get("title").and_then(|v| v.as_str()).map(String::from),
                    width: val.get("width").and_then(|v| v.as_u64()).unwrap_or(1280) as u32,
                    height: val.get("height").and_then(|v| v.as_u64()).unwrap_or(800) as u32,
                    mime_type: Some("image/jpeg".into()),
                    data_base64: val
                        .get("dataBase64")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    reason: rec.arbitrator.takeover_reason.clone(),
                    lease_revision: rec.arbitrator.lease_revision,
                    error: None,
                }
            }
            Err(err) => BrowserFrameResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: rec.arbitrator.control_mode,
                device_id: Some(local_device_id),
                url: rec.last_url,
                title: rec.last_title,
                width: 0,
                height: 0,
                mime_type: None,
                data_base64: None,
                reason: rec.arbitrator.takeover_reason,
                lease_revision: rec.arbitrator.lease_revision,
                error: Some(err),
            },
        }
    }

    pub async fn execute_local_browser_human_input(
        &self,
        req: BrowserHumanInputRequest,
    ) -> BrowserHumanInputResponse {
        let session = {
            self.browser_bridge
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&req.session_id)
                .cloned()
        };
        let Some(rec) = session else {
            return BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::AgentActive,
                locked: false,
                error_code: Some("SESSION_NOT_FOUND".into()),
                error: Some("browser session not found".into()),
            };
        };
        if rec.arbitrator.control_mode != BrowserControlMode::HumanControl {
            return BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: rec.arbitrator.control_mode,
                locked: true,
                error_code: Some("REMOTE_WINDOW_INPUT_LOCKED_BY_APP".into()),
                error: Some(
                    "input locked while agent owns browser session; click request_takeover first"
                        .into(),
                ),
            };
        }
        let cdp_port = rec.cdp_port.unwrap_or(9222);
        let input_res = if rec.backend == "ego-browser" {
            run_ego_browser_input(&rec.space_name, &req.event).await
        } else {
            chrome_cdp_dispatch_input_op(
                &self.client,
                cdp_port,
                rec.cdp_target_id.as_deref(),
                &req.event,
            )
            .await
        };
        match input_res {
            Ok(()) => BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: true,
                control_mode: BrowserControlMode::HumanControl,
                locked: false,
                error_code: None,
                error: None,
            },
            Err(err) => BrowserHumanInputResponse {
                request_id: req.request_id,
                session_id: req.session_id,
                ok: false,
                control_mode: BrowserControlMode::HumanControl,
                locked: false,
                error_code: Some("CDP_INPUT_FAILED".into()),
                error: Some(err),
            },
        }
    }

    pub async fn browser_capture_frame(
        &self,
        target_device_id: Option<&str>,
        req: BrowserFrameRequest,
    ) -> Result<BrowserFrameResponse, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);
        if is_local {
            return Ok(self.execute_local_browser_frame(req).await);
        }
        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally".into());
        };
        let req_id = req.request_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_remote_frames
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }
        let send_res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_FRAME_REQ_TOPIC,
            serde_json::to_value(&req).unwrap_or_else(|_| json!({})),
            Some(req_id.clone()),
            "fail_fast",
            Some(25_000),
        )
        .await;
        match send_res {
            Err(err) => {
                self.browser_bridge
                    .pending_remote_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to request frame from {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                self.browser_bridge
                    .pending_remote_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm frame delivery to {target} failed: status={}",
                    res.status
                ));
            }
            Ok(_) => {}
        }
        match tokio::time::timeout(std::time::Duration::from_secs(35), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("remote browser frame channel closed".into()),
            Err(_) => {
                self.browser_bridge
                    .pending_remote_frames
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser frame timed out on {target}"))
            }
        }
    }

    pub async fn browser_dispatch_human_input(
        &self,
        target_device_id: Option<&str>,
        req: BrowserHumanInputRequest,
    ) -> Result<BrowserHumanInputResponse, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);
        if is_local {
            return Ok(self.execute_local_browser_human_input(req).await);
        }
        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally".into());
        };
        let req_id = req.request_id.clone();
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_remote_inputs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_id.clone(), tx);
        }
        let send_res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_INPUT_REQ_TOPIC,
            serde_json::to_value(&req).unwrap_or_else(|_| json!({})),
            Some(req_id.clone()),
            "fail_fast",
            Some(20_000),
        )
        .await;
        match send_res {
            Err(err) => {
                self.browser_bridge
                    .pending_remote_inputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to send input to {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                self.browser_bridge
                    .pending_remote_inputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm input delivery to {target} failed: status={}",
                    res.status
                ));
            }
            Ok(_) => {}
        }
        match tokio::time::timeout(std::time::Duration::from_secs(35), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err("remote browser input channel closed".into()),
            Err(_) => {
                self.browser_bridge
                    .pending_remote_inputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser input timed out on {target}"))
            }
        }
    }

    pub async fn browser_send_takeover_intent(
        &self,
        target_device_id: Option<&str>,
        intent: BrowserTakeoverIntentBody,
    ) -> Result<Value, String> {
        let zt = load_zterm_daemon_runtime();
        let target = target_device_id.map(str::trim).unwrap_or("");
        let is_local = target.is_empty()
            || target.eq_ignore_ascii_case("local")
            || zt
                .as_ref()
                .map(|r| r.device_id.eq_ignore_ascii_case(target))
                .unwrap_or(false);
        if is_local {
            let mode = self.handle_browser_takeover_intent(zt.as_ref(), intent).await?;
            return Ok(json!({ "ok": true, "controlMode": mode, "routed": "local" }));
        }
        let Some(rt) = zt else {
            return Err("zterm-daemon is not available locally".into());
        };
        let res = zterm_send_browser_envelope(
            &self.client,
            &rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            BROWSER_TAKEOVER_INTENT_TOPIC,
            serde_json::to_value(&intent).unwrap_or_else(|_| json!({})),
            Some(intent.session_id.clone()),
            "fail_fast",
            Some(30_000),
        )
        .await?;
        if !res.ok {
            return Err(format!(
                "takeover intent delivery to {target} failed: status={}",
                res.status
            ));
        }
        Ok(json!({ "ok": true, "routed": "zterm", "targetDeviceId": target, "status": res.status }))
    }

    pub async fn browser_wait_takeover_resume(
        &self,
        session_id: &str,
        timeout_secs: u64,
    ) -> Result<BrowserTakeoverResumedBody, String> {
        let (tx, rx) = oneshot::channel();
        {
            self.browser_bridge
                .pending_takeover_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(session_id.to_string())
                .or_default()
                .push(tx);
        }
        let dur = std::time::Duration::from_secs(timeout_secs.clamp(5, 1800));
        match tokio::time::timeout(dur, rx).await {
            Ok(Ok(resumed)) => Ok(resumed),
            Ok(Err(_)) => Err("takeover resume channel closed".into()),
            Err(_) => Err(format!(
                "timed out after {}s waiting for human to release browser session `{session_id}` back to agent",
                dur.as_secs()
            )),
        }
    }

    pub async fn handle_browser_takeover_intent(
        &self,
        zt: Option<&ZTermDaemonRuntime>,
        intent: BrowserTakeoverIntentBody,
    ) -> Result<BrowserControlMode, String> {
        let (mode, action, session_snap) = {
            let mut sessions = self.browser_bridge.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rec) = sessions.get_mut(&intent.session_id) else {
                return Err(format!("unknown browser session: {}", intent.session_id));
            };
            if rec.stream_target_id.is_none() && !intent.stream_target_id.is_empty() {
                rec.stream_target_id = Some(intent.stream_target_id.clone());
            }
            let (m, a) = match intent.action {
                BrowserTakeoverIntentAction::RequestTakeover => {
                    rec.arbitrator.request_human_takeover(Some("用户主动请求接管".into()))
                }
                BrowserTakeoverIntentAction::ReleaseToAgent => rec.arbitrator.release_to_agent(),
                BrowserTakeoverIntentAction::Cancel => rec.arbitrator.cancel_takeover(),
            };
            (m, a, rec.clone())
        };

        let new_rev = self
            .apply_gate_action(
                zt,
                session_snap.stream_target_id.as_deref(),
                &session_snap.arbitrator.lease_id,
                action,
                match mode {
                    BrowserControlMode::HumanControl => Some("人工接管中"),
                    BrowserControlMode::AgentActive => Some("Agent 已恢复控制"),
                    BrowserControlMode::TakeoverPending => Some("等待当前操作完成"),
                },
            )
            .await
            .unwrap_or(session_snap.arbitrator.lease_revision);

        if let Some(rec) = self
            .browser_bridge
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&intent.session_id)
        {
            rec.arbitrator.lease_revision = new_rev;
        }

        if matches!(
            intent.action,
            BrowserTakeoverIntentAction::ReleaseToAgent | BrowserTakeoverIntentAction::Cancel
        ) {
            // Capture fresh state after human takeover so Agent resumes with up-to-date URL/title/snapshot
            let mut fresh_url = session_snap.last_url.clone();
            let mut fresh_title = session_snap.last_title.clone();
            let mut fresh_snapshot = session_snap.last_snapshot.clone();
            let snap_req = BrowserOpRequest {
                request_id: format!("resume-snap-{}", Uuid::new_v4()),
                session_id: session_snap.session_id.clone(),
                op: BrowserOpKind::Snapshot,
                url: None,
                selector: None,
                text: None,
                script: None,
                timeout_ms: Some(10_000),
                reason: None,
                space_name: Some(session_snap.space_name.clone()),
                cdp_port: session_snap.cdp_port,
                requester_device_id: session_snap.requester_device_id.clone(),
            };
            let fresh_res = if session_snap.backend == "ego-browser" {
                run_ego_browser_op(&session_snap.space_name, &snap_req, None).await
            } else {
                run_chrome_cdp_op(
                    &self.client,
                    session_snap.cdp_port.unwrap_or(9222),
                    session_snap.cdp_target_id.as_deref(),
                    &snap_req,
                    None,
                )
                .await
            };
            if let Ok(val) = fresh_res {
                if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                    fresh_url = Some(u.to_string());
                }
                if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                    fresh_title = Some(t.to_string());
                }
                if let Some(s) = val.get("snapshot").and_then(|v| v.as_str()) {
                    fresh_snapshot = Some(s.to_string());
                }
            }

            let resumed = BrowserTakeoverResumedBody {
                device_id: zt.map(|r| r.device_id.clone()).unwrap_or_else(|| "local".into()),
                session_id: session_snap.session_id.clone(),
                stream_target_id: session_snap
                    .stream_target_id
                    .clone()
                    .unwrap_or_else(|| intent.stream_target_id.clone()),
                url: fresh_url,
                title: fresh_title,
                snapshot: fresh_snapshot,
                lease_revision: new_rev,
            };

            // Wake local waiters
            if let Some(waiters) = self
                .browser_bridge
                .pending_takeover_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&session_snap.session_id)
            {
                for tx in waiters {
                    let _ = tx.send(resumed.clone());
                }
            }

            // Notify remote calling Agent if session was opened from another device
            if let (Some(rt), Some(ref requester)) = (zt, &session_snap.requester_device_id) {
                if !requester.is_empty() && requester != &rt.device_id {
                    let _ = zterm_send_browser_envelope(
                        &self.client,
                        rt,
                        requester,
                        BROWSER_BRIDGE_APP_ID,
                        BROWSER_TAKEOVER_RESUMED_TOPIC,
                        serde_json::to_value(&resumed).unwrap_or_else(|_| json!({})),
                        Some(session_snap.session_id.clone()),
                        "durable_queue",
                        Some(120_000),
                    )
                    .await;
                }
            }
        }

        Ok(mode)
    }

    async fn handle_inbound_browser_bridge_message(
        self: &Arc<Self>,
        zt: &ZTermDaemonRuntime,
        rec: &ZTermInboundRecord,
    ) {
        let topic = rec.envelope.topic.as_str();
        let body = &rec.envelope.body;
        let sender_dev = rec.sender_device_id.clone();

        match topic {
            BROWSER_OP_REQ_TOPIC => {
                if let Ok(mut req) = serde_json::from_value::<BrowserOpRequest>(body.clone()) {
                    if req.requester_device_id.is_none() && !sender_dev.is_empty() {
                        req.requester_device_id = Some(sender_dev.clone());
                    }
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_browser_op(req).await;
                        let corr = resp.request_id.clone();
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = zterm_send_browser_envelope(
                            &rt_clone.client,
                            &zt_clone,
                            &reply_dev,
                            BROWSER_BRIDGE_APP_ID,
                            BROWSER_OP_RESP_TOPIC,
                            payload,
                            Some(corr),
                            "fail_fast",
                            Some(30_000),
                        )
                        .await;
                    });
                }
            }
            BROWSER_OP_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserOpResponse>(body.clone()) {
                    let tx = self
                        .browser_bridge
                        .pending_remote_ops
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            BROWSER_FRAME_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<BrowserFrameRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_browser_frame(req).await;
                        let corr = resp.request_id.clone();
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = zterm_send_browser_envelope(
                            &rt_clone.client,
                            &zt_clone,
                            &reply_dev,
                            BROWSER_BRIDGE_APP_ID,
                            BROWSER_FRAME_RESP_TOPIC,
                            payload,
                            Some(corr),
                            "fail_fast",
                            Some(20_000),
                        )
                        .await;
                    });
                }
            }
            BROWSER_FRAME_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserFrameResponse>(body.clone()) {
                    let tx = self
                        .browser_bridge
                        .pending_remote_frames
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            BROWSER_INPUT_REQ_TOPIC => {
                if let Ok(req) = serde_json::from_value::<BrowserHumanInputRequest>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    let reply_dev = sender_dev.clone();
                    tokio::spawn(async move {
                        let resp = rt_clone.execute_local_browser_human_input(req).await;
                        let corr = resp.request_id.clone();
                        let payload = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                        let _ = zterm_send_browser_envelope(
                            &rt_clone.client,
                            &zt_clone,
                            &reply_dev,
                            BROWSER_BRIDGE_APP_ID,
                            BROWSER_INPUT_RESP_TOPIC,
                            payload,
                            Some(corr),
                            "fail_fast",
                            Some(15_000),
                        )
                        .await;
                    });
                }
            }
            BROWSER_INPUT_RESP_TOPIC => {
                if let Ok(resp) = serde_json::from_value::<BrowserHumanInputResponse>(body.clone()) {
                    let tx = self
                        .browser_bridge
                        .pending_remote_inputs
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resp.request_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(resp);
                    }
                }
            }
            BROWSER_TAKEOVER_INTENT_TOPIC => {
                if let Ok(intent) = serde_json::from_value::<BrowserTakeoverIntentBody>(body.clone()) {
                    let rt_clone = Arc::clone(self);
                    let zt_clone = zt.clone();
                    tokio::spawn(async move {
                        let _ = rt_clone
                            .handle_browser_takeover_intent(Some(&zt_clone), intent)
                            .await;
                    });
                }
            }
            BROWSER_TAKEOVER_RESUMED_TOPIC => {
                if let Ok(resumed) = serde_json::from_value::<BrowserTakeoverResumedBody>(body.clone()) {
                    if let Some(waiters) = self
                        .browser_bridge
                        .pending_takeover_resumes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&resumed.session_id)
                    {
                        for tx in waiters {
                            let _ = tx.send(resumed.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        let _ = zterm_consume_message(&self.client, zt, &rec.message_id).await;
    }

    pub fn spawn_browser_bridge_loop(self: &Arc<Self>) {
        let rt = Arc::clone(self);
        let instance_id = format!("bb-{}", std::process::id());
        // 1. Register + periodic heartbeat + observe_only input-gate lease renewal
        let rt_hb = Arc::clone(&rt);
        let inst_hb = instance_id.clone();
        tokio::spawn(async move {
            let mut registered = false;
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(25));
            loop {
                interval.tick().await;
                let Some(zt) = load_zterm_daemon_runtime() else {
                    registered = false;
                    continue;
                };
                let caps: Vec<&str> = if ego_browser_available() {
                    vec!["ego-browser", "chrome-cdp", "remote-window-takeover"]
                } else {
                    vec!["chrome-cdp", "remote-window-takeover"]
                };
                let meta = rt_hb.build_browser_bridge_metadata();
                if !registered {
                    if zterm_register_browser_bridge(&rt_hb.client, &zt, &inst_hb, &caps, meta.clone())
                        .await
                        .is_ok()
                    {
                        registered = true;
                    }
                } else if let Ok(code) =
                    zterm_heartbeat_browser_bridge(&rt_hb.client, &zt, &inst_hb, "online", meta).await
                {
                    if code == 404 || code == 401 {
                        registered = false;
                    }
                }

                // Renew observe_only input-gates for active AgentActive sessions
                let active_leases: Vec<(String, String)> = rt_hb
                    .browser_bridge
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter(|s| s.arbitrator.control_mode == BrowserControlMode::AgentActive)
                    .filter_map(|s| {
                        s.stream_target_id
                            .as_ref()
                            .map(|tid| (tid.clone(), s.arbitrator.lease_id.clone()))
                    })
                    .collect();
                for (tid, lid) in active_leases {
                    let _ = zterm_set_remote_window_input_gate(
                        &rt_hb.client,
                        &zt,
                        &tid,
                        RemoteWindowInputGateMode::ObserveOnly,
                        BROWSER_BRIDGE_APP_ID,
                        &lid,
                        DEFAULT_INPUT_GATE_TTL_MS,
                        Some("Agent 正在自动操作浏览器"),
                    )
                    .await;
                }
            }
        });

        // 2. Inbound SSE consumer for appId=browser-bridge
        tokio::spawn(async move {
            loop {
                let Some(zt) = load_zterm_daemon_runtime() else {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    continue;
                };
                let url = format!(
                    "{}/v1/messages/stream?appId={}",
                    zt.base_url.trim_end_matches('/'),
                    BROWSER_BRIDGE_APP_ID
                );
                let mut resp = match rt
                    .client
                    .get(&url)
                    .bearer_auth(&zt.local_token)
                    .header("Accept", "text/event-stream")
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => r,
                    _ => {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let mut buf = String::new();
                while let Ok(Some(bytes)) = resp.chunk().await {
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buf.find("\n\n") {
                        let frame = buf[..pos].to_string();
                        buf.drain(..pos + 2);
                        let mut event_name = String::new();
                        let mut data_lines = Vec::new();
                        for line in frame.lines() {
                            if let Some(ev) = line.strip_prefix("event:") {
                                event_name = ev.trim().to_string();
                            } else if let Some(d) = line.strip_prefix("data:") {
                                data_lines.push(d.trim());
                            }
                        }
                        if event_name == "message" && !data_lines.is_empty() {
                            let data_str = data_lines.join("\n");
                            if let Ok(parsed) = serde_json::from_str::<Value>(&data_str) {
                                let msg_val = parsed.get("message").cloned().unwrap_or(parsed);
                                if let Ok(rec) = serde_json::from_value::<ZTermInboundRecord>(msg_val) {
                                    rt.handle_inbound_browser_bridge_message(&zt, &rec).await;
                                }
                            }
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn browser_bridge_takeover_pause_and_release_resume_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ha-bb-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            port: Some(0),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1. Trigger human takeover on a session
        let tk_resp = rt
            .execute_local_browser_op(BrowserOpRequest {
                request_id: "req-tk-1".into(),
                session_id: "sess-login".into(),
                op: BrowserOpKind::RequestTakeover,
                url: None,
                selector: None,
                text: None,
                script: None,
                timeout_ms: None,
                reason: Some("请扫码登录".into()),
                space_name: None,
                cdp_port: Some(19222),
                requester_device_id: None,
            })
            .await;
        assert!(tk_resp.ok);
        assert_eq!(tk_resp.control_mode, BrowserControlMode::HumanControl);
        assert!(tk_resp.takeover_required);

        // 2. Agent operation is explicitly rejected while human owns the window
        let blocked = rt
            .execute_local_browser_op(BrowserOpRequest {
                request_id: "req-nav-1".into(),
                session_id: "sess-login".into(),
                op: BrowserOpKind::Navigate,
                url: Some("https://example.com".into()),
                selector: None,
                text: None,
                script: None,
                timeout_ms: None,
                reason: None,
                space_name: None,
                cdp_port: Some(19222),
                requester_device_id: None,
            })
            .await;
        assert!(!blocked.ok);
        assert_eq!(blocked.control_mode, BrowserControlMode::HumanControl);
        assert!(blocked.error.unwrap_or_default().contains("human_control"));

        // 3. Status remains readable during human_control
        let status = rt
            .execute_local_browser_op(BrowserOpRequest {
                request_id: "req-st-1".into(),
                session_id: "sess-login".into(),
                op: BrowserOpKind::Status,
                url: None,
                selector: None,
                text: None,
                script: None,
                timeout_ms: None,
                reason: None,
                space_name: None,
                cdp_port: None,
                requester_device_id: None,
            })
            .await;
        assert!(status.ok);
        assert_eq!(status.control_mode, BrowserControlMode::HumanControl);

        // 4. Spawn waiter, then simulate zterm client clicking "完成并交还 Agent"
        let rt_wait = Arc::clone(&rt);
        let waiter = tokio::spawn(async move {
            rt_wait.browser_wait_takeover_resume("sess-login", 10).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        let next_mode = rt
            .handle_browser_takeover_intent(
                None,
                BrowserTakeoverIntentBody {
                    action: BrowserTakeoverIntentAction::ReleaseToAgent,
                    session_id: "sess-login".into(),
                    stream_target_id: "app-window:1:1".into(),
                    lease_revision: 1,
                },
            )
            .await
            .unwrap();
        assert_eq!(next_mode, BrowserControlMode::AgentActive);

        let resumed = waiter.await.unwrap().unwrap();
        assert_eq!(resumed.session_id, "sess-login");
        let expected_target = tk_resp
            .stream_target_id
            .clone()
            .unwrap_or_else(|| "app-window:1:1".into());
        assert_eq!(resumed.stream_target_id, expected_target);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
