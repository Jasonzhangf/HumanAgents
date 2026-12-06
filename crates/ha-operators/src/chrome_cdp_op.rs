use crate::browser_bridge_op::{BrowserHumanInputEvent, BrowserOpKind, BrowserOpRequest};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const BASE64_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(BASE64_TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut val = 0u32;
    let mut bits = 0i32;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let d = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte: {b}")),
        };
        val = (val << 6) | (d as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((val >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn parse_ws_url(ws_url: &str) -> Result<(String, String), String> {
    let stripped = ws_url
        .strip_prefix("ws://")
        .ok_or_else(|| format!("unsupported CDP WebSocket URL (expected ws://): {ws_url}"))?;
    let (host_port, path) = match stripped.find('/') {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, "/"),
    };
    if host_port.is_empty() {
        return Err(format!("empty host in CDP WebSocket URL: {ws_url}"));
    }
    Ok((host_port.to_string(), path.to_string()))
}

/// Minimal RFC 6455 WebSocket client for local Chrome DevTools Protocol (`ws://127.0.0.1:...`).
pub struct CdpWsClient {
    stream: TcpStream,
    read_buf: Vec<u8>,
    next_id: u64,
}

impl CdpWsClient {
    pub async fn connect(ws_url: &str, timeout_ms: u64) -> Result<Self, String> {
        let (host_port, path) = parse_ws_url(ws_url)?;
        let mut stream = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            TcpStream::connect(&host_port),
        )
        .await
        .map_err(|_| format!("CDP WebSocket connect timed out: {host_port}"))?
        .map_err(|e| format!("CDP WebSocket connect failed ({host_port}): {e}"))?;

        let key_bytes = *uuid::Uuid::new_v4().as_bytes();
        let ws_key = base64_encode(&key_bytes);
        let handshake = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host_port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(handshake.as_bytes())
            .await
            .map_err(|e| format!("CDP WebSocket handshake write failed: {e}"))?;

        let mut buf = Vec::with_capacity(1024);
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            let n = tokio::time::timeout(Duration::from_millis(timeout_ms), stream.read(&mut tmp))
                .await
                .map_err(|_| "CDP WebSocket handshake timed out".to_string())?
                .map_err(|e| format!("CDP WebSocket handshake read failed: {e}"))?;
            if n == 0 {
                return Err("CDP WebSocket closed during handshake".into());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 16_384 {
                return Err("CDP WebSocket handshake header too large".into());
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]);
        if !header_str.starts_with("HTTP/1.1 101") {
            let first_line = header_str.lines().next().unwrap_or("unknown");
            return Err(format!("CDP WebSocket upgrade rejected: {first_line}"));
        }
        let leftover = buf[header_end..].to_vec();
        Ok(Self {
            stream,
            read_buf: leftover,
            next_id: 1,
        })
    }

    async fn read_exact_buffered(&mut self, len: usize) -> Result<Vec<u8>, String> {
        let mut tmp = [0u8; 4096];
        while self.read_buf.len() < len {
            let n = self
                .stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("CDP WebSocket read failed: {e}"))?;
            if n == 0 {
                return Err("CDP WebSocket connection closed".into());
            }
            self.read_buf.extend_from_slice(&tmp[..n]);
        }
        let out = self.read_buf.drain(..len).collect();
        Ok(out)
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f)); // FIN + opcode
        let mask_bit = 0x80u8;
        let len = payload.len();
        if len < 126 {
            frame.push(mask_bit | (len as u8));
        } else if len <= 65535 {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask_uuid = uuid::Uuid::new_v4();
        let mask_key = &mask_uuid.as_bytes()[..4];
        frame.extend_from_slice(mask_key);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask_key[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .await
            .map_err(|e| format!("CDP WebSocket write failed: {e}"))
    }

    async fn read_text_message(&mut self) -> Result<String, String> {
        let mut msg_bytes = Vec::new();
        let mut in_fragment = false;
        loop {
            let hdr = self.read_exact_buffered(2).await?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let len7 = (hdr[1] & 0x7f) as u64;
            let payload_len = if len7 == 126 {
                let ext = self.read_exact_buffered(2).await?;
                u16::from_be_bytes([ext[0], ext[1]]) as usize
            } else if len7 == 127 {
                let ext = self.read_exact_buffered(8).await?;
                u64::from_be_bytes([
                    ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                ]) as usize
            } else {
                len7 as usize
            };
            let mask_key = if masked {
                Some(self.read_exact_buffered(4).await?)
            } else {
                None
            };
            let mut payload = self.read_exact_buffered(payload_len).await?;
            if let Some(mask) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }
            match opcode {
                0x8 => {
                    let _ = self.send_frame(0x8, &[]).await;
                    return Err("CDP WebSocket closed by peer".into());
                }
                0x9 => {
                    // Ping -> Pong
                    let _ = self.send_frame(0xA, &payload).await;
                }
                0xA => {
                    // Pong -> ignore
                }
                0x1 => {
                    msg_bytes.clear();
                    msg_bytes.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(msg_bytes)
                            .map_err(|e| format!("CDP invalid UTF-8 text frame: {e}"));
                    }
                    in_fragment = true;
                }
                0x0 if in_fragment => {
                    msg_bytes.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(msg_bytes)
                            .map_err(|e| format!("CDP invalid UTF-8 fragmented frame: {e}"));
                    }
                }
                _ => {}
            }
        }
    }

    pub async fn call(&mut self, method: &str, params: Value, timeout_ms: u64) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        self.send_frame(0x1, payload.as_bytes()).await?;

        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!("CDP call `{method}` timed out after {timeout_ms}ms"));
            }
            let text = tokio::time::timeout(remaining, self.read_text_message())
                .await
                .map_err(|_| format!("CDP call `{method}` timed out after {timeout_ms}ms"))??;
            let parsed: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if parsed.get("id").and_then(|v| v.as_u64()) != Some(id) {
                // Unsolicited CDP event; skip
                continue;
            }
            if let Some(err) = parsed.get("error") {
                let msg = err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown CDP error");
                return Err(format!("CDP `{method}` error: {msg}"));
            }
            return Ok(parsed.get("result").cloned().unwrap_or_else(|| json!({})));
        }
    }

    pub async fn eval_json(&mut self, expression: &str, timeout_ms: u64) -> Result<Value, String> {
        let res = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "awaitPromise": true,
                    "returnByValue": true,
                }),
                timeout_ms,
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            let desc = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(|v| v.as_str())
                .or_else(|| exc.get("text").and_then(|v| v.as_str()))
                .unwrap_or("JS evaluation exception");
            return Err(format!("page evaluation failed: {desc}"));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }
}

const CDP_SNAPSHOT_JS: &str = r#"(() => {
  const title = document.title || "";
  const url = location.href || "";
  const items = [];
  const interactive = document.querySelectorAll('a[href],button,input,textarea,select,[role="button"],[role="link"],[role="textbox"]');
  let idx = 0;
  for (const el of interactive) {
    if (idx >= 80) break;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) continue;
    const tag = el.tagName.toLowerCase();
    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '').trim().replace(/\s+/g, ' ').slice(0, 80);
    const id = el.id ? ('#' + el.id) : '';
    const name = el.getAttribute('name') ? ('[name="' + el.getAttribute('name') + '"]') : '';
    const sel = id || (name ? (tag + name) : tag);
    items.push(`[${idx}] ${tag} ${sel}${text ? ': ' + text : ''}`);
    idx++;
  }
  const bodyText = (document.body ? document.body.innerText : '').trim().slice(0, 8000);
  const snapshot = [
    `URL: ${url}`,
    `Title: ${title}`,
    items.length ? `Interactive:\n${items.join('\n')}` : 'Interactive: (none)',
    bodyText ? `Text:\n${bodyText}` : ''
  ].filter(Boolean).join('\n\n').slice(0, 16000);
  return { url, title, snapshot };
})()"#;

fn build_selector_locate_js(selector: &str) -> String {
    let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  const raw = {sel_json};
  let el = null;
  if (raw.startsWith('text=')) {{
    const needle = raw.slice(5).trim().toLowerCase();
    for (const cand of document.querySelectorAll('a,button,input,textarea,label,[role="button"],[role="link"],span,div')) {{
      const t = (cand.innerText || cand.value || cand.getAttribute('aria-label') || '').trim().toLowerCase();
      if (t && t.includes(needle)) {{ el = cand; break; }}
    }}
  }} else {{
    try {{ el = document.querySelector(raw); }} catch (_) {{}}
  }}
  if (!el) return {{ found: false }};
  el.scrollIntoView({{ block: 'center', inline: 'center' }});
  const rect = el.getBoundingClientRect();
  return {{
    found: true,
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2,
    width: rect.width,
    height: rect.height
  }};
}})()"#
    )
}

fn build_selector_fill_js(selector: &str, text: &str) -> String {
    let sel_json = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".into());
    let txt_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  const raw = {sel_json};
  const val = {txt_json};
  const el = document.querySelector(raw);
  if (!el) return {{ found: false }};
  el.scrollIntoView({{ block: 'center', inline: 'center' }});
  el.focus();
  if ('value' in el) {{
    const proto = el.tagName === 'TEXTAREA' ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
    if (setter) setter.call(el, val);
    else el.value = val;
  }} else if (el.isContentEditable) {{
    el.textContent = val;
  }}
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return {{ found: true }};
}})()"#
    )
}

async fn resolve_cdp_page_target(
    client: &Client,
    cdp_port: u16,
    existing_target_id: Option<&str>,
    create_if_missing: bool,
) -> Result<(String, String), String> {
    let list_url = format!("http://127.0.0.1:{cdp_port}/json/list");
    let pages: Vec<Value> = client
        .get(&list_url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("chrome CDP unavailable on port {cdp_port}: {e}"))?
        .json()
        .await
        .map_err(|e| format!("chrome CDP /json/list parse failed: {e}"))?;

    if let Some(tid) = existing_target_id {
        if let Some(found) = pages.iter().find(|p| {
            p.get("id").and_then(|v| v.as_str()) == Some(tid)
                && p.get("webSocketDebuggerUrl").and_then(|v| v.as_str()).is_some()
        }) {
            return Ok((
                tid.to_string(),
                found["webSocketDebuggerUrl"].as_str().unwrap().to_string(),
            ));
        }
    }

    if create_if_missing {
        let new_url = format!("http://127.0.0.1:{cdp_port}/json/new?about:blank");
        if let Ok(resp) = client
            .put(&new_url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            if let Ok(created) = resp.json::<Value>().await {
                if let (Some(id), Some(ws)) = (
                    created.get("id").and_then(|v| v.as_str()),
                    created.get("webSocketDebuggerUrl").and_then(|v| v.as_str()),
                ) {
                    return Ok((id.to_string(), ws.to_string()));
                }
            }
        }
    }

    if let Some(first_page) = pages.iter().find(|p| {
        p.get("type").and_then(|v| v.as_str()) == Some("page")
            && p.get("webSocketDebuggerUrl").and_then(|v| v.as_str()).is_some()
    }) {
        return Ok((
            first_page["id"].as_str().unwrap_or("").to_string(),
            first_page["webSocketDebuggerUrl"].as_str().unwrap().to_string(),
        ));
    }

    Err(format!("no debuggable Chrome page target found on port {cdp_port}"))
}

/// Execute any atomic `BrowserOpRequest` directly against Chrome DevTools Protocol (`127.0.0.1:<cdp_port>`).
/// Works identically on Linux headless/headed Chrome, macOS, and Windows without requiring `ego-browser`.
pub async fn chrome_cdp_exec_op(
    client: &Client,
    cdp_port: u16,
    existing_target_id: Option<&str>,
    req: &BrowserOpRequest,
    screenshot_path: Option<&str>,
) -> Result<Value, String> {
    let timeout_ms = req.timeout_ms.unwrap_or(20_000).clamp(2_000, 120_000);

    if req.op == BrowserOpKind::Close {
        if let Some(tid) = existing_target_id {
            let close_url = format!("http://127.0.0.1:{cdp_port}/json/close/{tid}");
            let _ = client
                .get(&close_url)
                .timeout(Duration::from_secs(5))
                .send()
                .await;
        }
        return Ok(json!({ "ok": true, "closed": true }));
    }

    let create_if_missing = req.op == BrowserOpKind::Open && existing_target_id.is_none();
    let (target_id, ws_url) =
        resolve_cdp_page_target(client, cdp_port, existing_target_id, create_if_missing).await?;
    let mut ws = CdpWsClient::connect(&ws_url, timeout_ms.min(10_000)).await?;
    let _ = ws.call("Page.enable", json!({}), 5_000).await;
    let _ = ws.call("Runtime.enable", json!({}), 5_000).await;

    let mut text_out: Option<String> = None;
    let mut shot_out: Option<String> = None;

    match req.op {
        BrowserOpKind::Open | BrowserOpKind::Navigate => {
            if let Some(target_url) = req.url.as_deref().filter(|u| !u.trim().is_empty()) {
                ws.call("Page.navigate", json!({ "url": target_url }), timeout_ms)
                    .await?;
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                while tokio::time::Instant::now() < deadline {
                    if let Ok(state) = ws.eval_json("document.readyState", 3_000).await {
                        if matches!(state.as_str(), Some("complete") | Some("interactive")) {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
        }
        BrowserOpKind::Snapshot => {}
        BrowserOpKind::Click => {
            let selector = req
                .selector
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "click requires non-empty selector".to_string())?;
            let loc = ws.eval_json(&build_selector_locate_js(selector), timeout_ms).await?;
            if loc.get("found").and_then(|v| v.as_bool()) != Some(true) {
                return Err(format!("click selector not found: {selector}"));
            }
            let x = loc.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = loc.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
                5_000,
            )
            .await?;
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                5_000,
            )
            .await?;
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                5_000,
            )
            .await?;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        BrowserOpKind::Fill => {
            let selector = req
                .selector
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "fill requires non-empty selector".to_string())?;
            let text = req.text.as_deref().unwrap_or("");
            let res = ws
                .eval_json(&build_selector_fill_js(selector, text), timeout_ms)
                .await?;
            if res.get("found").and_then(|v| v.as_bool()) != Some(true) {
                return Err(format!("fill selector not found: {selector}"));
            }
        }
        BrowserOpKind::Extract => {
            let expr = req
                .script
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("document.body ? document.body.innerText.slice(0, 16000) : ''");
            let val = ws.eval_json(expr, timeout_ms).await?;
            text_out = Some(match val {
                Value::String(s) => s,
                other => other.to_string(),
            });
        }
        BrowserOpKind::Screenshot => {
            let res = ws
                .call("Page.captureScreenshot", json!({ "format": "png" }), timeout_ms)
                .await?;
            let b64 = res
                .get("data")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Page.captureScreenshot returned no image data".to_string())?;
            if let Some(path) = screenshot_path {
                let bytes = base64_decode(b64)?;
                std::fs::write(path, bytes)
                    .map_err(|e| format!("failed to write screenshot {path}: {e}"))?;
                shot_out = Some(path.to_string());
            }
        }
        BrowserOpKind::Wait => {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
            if let Some(selector) = req.selector.as_deref().filter(|s| !s.trim().is_empty()) {
                let check_js = build_selector_locate_js(selector);
                let mut found = false;
                while tokio::time::Instant::now() < deadline {
                    if let Ok(v) = ws.eval_json(&check_js, 3_000).await {
                        if v.get("found").and_then(|b| b.as_bool()) == Some(true) {
                            found = true;
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                if !found {
                    return Err(format!("wait timed out for selector: {selector}"));
                }
            } else if let Some(url_sub) = req.url.as_deref().filter(|u| !u.trim().is_empty()) {
                let mut matched = false;
                while tokio::time::Instant::now() < deadline {
                    if let Ok(v) = ws.eval_json("location.href", 3_000).await {
                        if v.as_str().map(|s| s.contains(url_sub)).unwrap_or(false) {
                            matched = true;
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                if !matched {
                    return Err(format!("wait timed out for URL containing: {url_sub}"));
                }
            } else {
                tokio::time::sleep(Duration::from_millis(timeout_ms.min(10_000))).await;
            }
        }
        BrowserOpKind::Close | BrowserOpKind::RequestTakeover | BrowserOpKind::Status => {}
    }

    let snap = ws.eval_json(CDP_SNAPSHOT_JS, 5_000).await.unwrap_or_else(|_| json!({}));
    Ok(json!({
        "ok": true,
        "cdpTargetId": target_id,
        "url": snap.get("url").and_then(|v| v.as_str()).unwrap_or(""),
        "title": snap.get("title").and_then(|v| v.as_str()).unwrap_or(""),
        "snapshot": snap.get("snapshot").and_then(|v| v.as_str()),
        "text": text_out,
        "screenshotPath": shot_out,
    }))
}

/// Capture a live JPEG screencast frame + viewport dimensions from headless/headed Chrome via CDP.
pub async fn chrome_cdp_capture_frame_op(
    client: &Client,
    cdp_port: u16,
    existing_target_id: Option<&str>,
    quality: u8,
) -> Result<Value, String> {
    let (target_id, ws_url) =
        resolve_cdp_page_target(client, cdp_port, existing_target_id, false).await?;
    let mut ws = CdpWsClient::connect(&ws_url, 8_000).await?;
    let meta = ws
        .eval_json(
            "({ url: location.href || '', title: document.title || '', width: window.innerWidth || 1280, height: window.innerHeight || 800 })",
            5_000,
        )
        .await
        .unwrap_or_else(|_| json!({ "url": "", "title": "", "width": 1280, "height": 800 }));
    let shot = ws
        .call(
            "Page.captureScreenshot",
            json!({
                "format": "jpeg",
                "quality": quality.clamp(20, 95),
            }),
            10_000,
        )
        .await?;
    let data = shot
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Page.captureScreenshot returned no jpeg data".to_string())?;
    Ok(json!({
        "ok": true,
        "cdpTargetId": target_id,
        "url": meta.get("url").and_then(|v| v.as_str()).unwrap_or(""),
        "title": meta.get("title").and_then(|v| v.as_str()).unwrap_or(""),
        "width": meta.get("width").and_then(|v| v.as_u64()).unwrap_or(1280),
        "height": meta.get("height").and_then(|v| v.as_u64()).unwrap_or(800),
        "mimeType": "image/jpeg",
        "dataBase64": data,
    }))
}

/// Dispatch human mouse, wheel, keyboard, text, or navigation input into Chrome via CDP.
pub async fn chrome_cdp_dispatch_input_op(
    client: &Client,
    cdp_port: u16,
    existing_target_id: Option<&str>,
    event: &BrowserHumanInputEvent,
) -> Result<(), String> {
    let (_target_id, ws_url) =
        resolve_cdp_page_target(client, cdp_port, existing_target_id, false).await?;
    let mut ws = CdpWsClient::connect(&ws_url, 8_000).await?;
    match event {
        BrowserHumanInputEvent::Click {
            x,
            y,
            button,
            click_count,
        } => {
            let btn = button.as_deref().unwrap_or("left");
            let count = click_count.unwrap_or(1).clamp(1, 3);
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
                5_000,
            )
            .await?;
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": x, "y": y, "button": btn, "clickCount": count }),
                5_000,
            )
            .await?;
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": x, "y": y, "button": btn, "clickCount": count }),
                5_000,
            )
            .await?;
        }
        BrowserHumanInputEvent::Move { x, y } => {
            ws.call(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
                5_000,
            )
            .await?;
        }
        BrowserHumanInputEvent::Wheel {
            x,
            y,
            delta_x,
            delta_y,
        } => {
            ws.call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel",
                    "x": x,
                    "y": y,
                    "deltaX": delta_x,
                    "deltaY": delta_y
                }),
                5_000,
            )
            .await?;
        }
        BrowserHumanInputEvent::Key {
            key,
            code,
            text,
            key_code,
        } => {
            let mut down = json!({ "type": "keyDown", "key": key });
            if let Some(c) = code {
                down["code"] = Value::String(c.clone());
            }
            if let Some(t) = text {
                down["text"] = Value::String(t.clone());
            }
            if let Some(kc) = key_code {
                down["windowsVirtualKeyCode"] = json!(kc);
                down["nativeVirtualKeyCode"] = json!(kc);
            }
            ws.call("Input.dispatchKeyEvent", down, 5_000).await?;
            let mut up = json!({ "type": "keyUp", "key": key });
            if let Some(c) = code {
                up["code"] = Value::String(c.clone());
            }
            if let Some(kc) = key_code {
                up["windowsVirtualKeyCode"] = json!(kc);
                up["nativeVirtualKeyCode"] = json!(kc);
            }
            ws.call("Input.dispatchKeyEvent", up, 5_000).await?;
        }
        BrowserHumanInputEvent::InsertText { text } => {
            ws.call("Input.insertText", json!({ "text": text }), 5_000)
                .await?;
        }
        BrowserHumanInputEvent::Navigate { url } => {
            ws.call("Page.navigate", json!({ "url": url }), 10_000)
                .await?;
        }
        BrowserHumanInputEvent::Back => {
            let _ = ws.eval_json("history.back()", 5_000).await;
        }
        BrowserHumanInputEvent::Forward => {
            let _ = ws.eval_json("history.forward()", 5_000).await;
        }
        BrowserHumanInputEvent::Reload => {
            ws.call("Page.reload", json!({}), 10_000).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn write_server_ws_text(sock: &mut TcpStream, msg: &str) {
        let b = msg.as_bytes();
        let mut frame = vec![0x81u8];
        if b.len() < 126 {
            frame.push(b.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(b.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(b);
        sock.write_all(&frame).await.unwrap();
    }

    async fn read_client_ws_text(sock: &mut TcpStream) -> Option<String> {
        let mut hdr = [0u8; 2];
        if sock.read_exact(&mut hdr).await.is_err() {
            return None;
        }
        let opcode = hdr[0] & 0x0f;
        if opcode == 0x8 {
            return None;
        }
        let len7 = (hdr[1] & 0x7f) as usize;
        let len = if len7 == 126 {
            let mut ext = [0u8; 2];
            sock.read_exact(&mut ext).await.ok()?;
            u16::from_be_bytes(ext) as usize
        } else {
            len7
        };
        let mut mask = [0u8; 4];
        sock.read_exact(&mut mask).await.ok()?;
        let mut data = vec![0u8; len];
        sock.read_exact(&mut data).await.ok()?;
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        String::from_utf8(data).ok()
    }

    #[test]
    fn base64_roundtrips_binary_png_header() {
        let png_sig = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let enc = base64_encode(&png_sig);
        let dec = base64_decode(&enc).unwrap();
        assert_eq!(dec, png_sig);
    }

    #[tokio::test]
    async fn chrome_cdp_exec_op_full_ws_roundtrip_navigate_click_fill_screenshot() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/T1");

        let server = tokio::spawn(async move {
            let mut handled = 0;
            while handled < 12 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                handled += 1;
                let ws_url_c = ws_url.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /json/list") {
                        let body = json!([{
                            "id": "T1",
                            "type": "page",
                            "title": "Mock Page",
                            "url": "https://example.com",
                            "webSocketDebuggerUrl": ws_url_c
                        }])
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if req.starts_with("GET /devtools/page/T1") {
                        let upgrade = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: mock\r\n\r\n";
                        let _ = sock.write_all(upgrade.as_bytes()).await;
                        while let Some(txt) = read_client_ws_text(&mut sock).await {
                            let cmd: Value = serde_json::from_str(&txt).unwrap();
                            let id = cmd["id"].as_u64().unwrap();
                            let method = cmd["method"].as_str().unwrap();
                            let result = match method {
                                "Page.enable" | "Runtime.enable" | "Page.navigate" | "Input.dispatchMouseEvent" => json!({}),
                                "Page.captureScreenshot" => json!({ "data": base64_encode(b"FAKEPNG") }),
                                "Runtime.evaluate" => {
                                    let expr = cmd["params"]["expression"].as_str().unwrap_or("");
                                    if expr == "document.readyState" {
                                        json!({ "result": { "value": "complete" } })
                                    } else if expr.contains("scrollIntoView") {
                                        json!({ "result": { "value": { "found": true, "x": 42.0, "y": 24.0 } } })
                                    } else {
                                        json!({ "result": { "value": {
                                            "url": "https://example.com/search?q=zterm",
                                            "title": "Search Results",
                                            "snapshot": "URL: https://example.com/search?q=zterm\nTitle: Search Results"
                                        } } })
                                    }
                                }
                                _ => json!({}),
                            };
                            write_server_ws_text(&mut sock, &json!({ "id": id, "result": result }).to_string()).await;
                        }
                    }
                });
            }
        });

        let client = Client::new();
        // 1. Navigate
        let nav = chrome_cdp_exec_op(
            &client,
            port,
            Some("T1"),
            &BrowserOpRequest {
                request_id: "r1".into(),
                session_id: "s1".into(),
                op: BrowserOpKind::Navigate,
                url: Some("https://example.com/search?q=zterm".into()),
                selector: None,
                text: None,
                script: None,
                timeout_ms: Some(5_000),
                reason: None,
                space_name: None,
                cdp_port: Some(port),
                requester_device_id: None,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(nav["ok"], true);
        assert_eq!(nav["cdpTargetId"], "T1");
        assert_eq!(nav["title"], "Search Results");

        // 2. Fill
        let fill = chrome_cdp_exec_op(
            &client,
            port,
            Some("T1"),
            &BrowserOpRequest {
                request_id: "r2".into(),
                session_id: "s1".into(),
                op: BrowserOpKind::Fill,
                url: None,
                selector: Some("input[name=q]".into()),
                text: Some("zterm".into()),
                script: None,
                timeout_ms: Some(5_000),
                reason: None,
                space_name: None,
                cdp_port: Some(port),
                requester_device_id: None,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(fill["ok"], true);

        // 3. Click
        let click = chrome_cdp_exec_op(
            &client,
            port,
            Some("T1"),
            &BrowserOpRequest {
                request_id: "r3".into(),
                session_id: "s1".into(),
                op: BrowserOpKind::Click,
                url: None,
                selector: Some("button[type=submit]".into()),
                text: None,
                script: None,
                timeout_ms: Some(5_000),
                reason: None,
                space_name: None,
                cdp_port: Some(port),
                requester_device_id: None,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(click["ok"], true);

        // 4. Screenshot
        let shot_file = std::env::temp_dir().join(format!("ha-cdp-shot-{}.png", uuid::Uuid::new_v4()));
        let shot = chrome_cdp_exec_op(
            &client,
            port,
            Some("T1"),
            &BrowserOpRequest {
                request_id: "r4".into(),
                session_id: "s1".into(),
                op: BrowserOpKind::Screenshot,
                url: None,
                selector: None,
                text: None,
                script: None,
                timeout_ms: Some(5_000),
                reason: None,
                space_name: None,
                cdp_port: Some(port),
                requester_device_id: None,
            },
            Some(shot_file.to_str().unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(shot["ok"], true);
        assert_eq!(std::fs::read(&shot_file).unwrap(), b"FAKEPNG");
        let _ = std::fs::remove_file(&shot_file);
        server.abort();
    }
}
