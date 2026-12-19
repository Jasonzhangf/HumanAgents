//! Owns browser sessions, remote operation correlation, and human takeover handling.
//! `session`, `cdp`, and `takeover` separate session control, transport, and arbitration.
//! Browser adapters use `KernelRuntime` as the single entry to orchestration;
//! browser protocol and transport operators remain in `ha-operators`.
use crate::{KernelRuntime};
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
    ha_operators::context_op::probe_local_browser_capabilities().ego_browser_bin
}

fn ego_browser_available() -> bool {
    resolve_ego_browser_bin().is_some()
}

fn pick_browser_stream_target(
    targets: &[ha_operators::browser_bridge_op::RemoteWindowTargetSummary],
    preferred_backend: &str,
) -> Option<String> {
    ha_operators::browser_bridge_op::pick_browser_stream_target(targets, preferred_backend)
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
        if let Err(err) = stdin.shutdown().await {
            eprintln!("[ha-runtime][browser_bridge] shutdown ego-browser stdin failed: {err}");
        }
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

fn resolve_browser_target_routing(
    target_device_id: Option<&str>,
) -> (Option<ZTermDaemonRuntime>, &str, bool) {
    let zt = load_zterm_daemon_runtime();
    let target = target_device_id.map(str::trim).unwrap_or("");
    let is_local = target.is_empty()
        || target.eq_ignore_ascii_case("local")
        || zt
            .as_ref()
            .is_some_and(|r| r.device_id.eq_ignore_ascii_case(target));
    (zt, target, is_local)
}

pub(super) struct ZtermBrowserRpcSpec<'a> {
    pub rt: &'a ZTermDaemonRuntime,
    pub target: &'a str,
    pub topic: &'a str,
    pub body: Value,
    pub req_id: String,
    pub ttl_ms: u64,
    pub wait_ms: u64,
    pub label: &'a str,
}

impl KernelRuntime {
    fn project_browser_sessions_json(&self, include_details: bool) -> Vec<Value> {
        self.browser_bridge
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| {
                let mut v = json!({
                    "sessionId": s.session_id,
                    "backend": s.backend,
                    "controlMode": s.arbitrator.control_mode,
                    "streamTargetId": s.stream_target_id,
                    "url": s.last_url,
                    "title": s.last_title,
                    "leaseRevision": s.arbitrator.lease_revision,
                });
                if include_details {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert("spaceName".into(), json!(s.space_name));
                        obj.insert("takeoverReason".into(), json!(s.arbitrator.takeover_reason));
                    }
                }
                v
            })
            .collect()
    }

    pub(crate) fn build_browser_bridge_metadata(&self) -> Value {
        json!({
            "sessions": self.project_browser_sessions_json(false),
            "egoBrowserAvailable": ego_browser_available(),
            "port": self.gateway_port(),
        })
    }

    pub fn browser_list_local_sessions(&self) -> Value {
        json!({
            "ok": true,
            "egoBrowserAvailable": ego_browser_available(),
            "sessions": self.project_browser_sessions_json(true),
        })
    }

    pub(super) async fn zterm_browser_rpc_roundtrip<TResp>(
        &self,
        pending_map: &Mutex<HashMap<String, oneshot::Sender<TResp>>>,
        spec: ZtermBrowserRpcSpec<'_>,
    ) -> Result<TResp, String> {
        let ZtermBrowserRpcSpec {
            rt,
            target,
            topic,
            body,
            req_id,
            ttl_ms,
            wait_ms,
            label,
        } = spec;
        let (tx, rx) = oneshot::channel();
        pending_map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_id.clone(), tx);
        match zterm_send_browser_envelope(
            &self.client,
            rt,
            target,
            BROWSER_BRIDGE_APP_ID,
            topic,
            body,
            Some(req_id.clone()),
            "fail_fast",
            Some(ttl_ms),
        )
        .await
        {
            Err(err) => {
                pending_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!("failed to send {label} to {target}: {err}"));
            }
            Ok(res) if !res.ok => {
                pending_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(format!(
                    "zterm {label} delivery to {target} failed: status={} stage={:?} route={:?}",
                    res.status, res.stage, res.route_kind
                ));
            }
            Ok(_) => {}
        }
        match tokio::time::timeout(std::time::Duration::from_millis(wait_ms), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err(format!("remote browser {label} channel closed")),
            Err(_) => {
                pending_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(format!("remote browser {label} timed out after {wait_ms}ms on {target}"))
            }
        }
    }
}

mod cdp;
mod session;
mod takeover;
