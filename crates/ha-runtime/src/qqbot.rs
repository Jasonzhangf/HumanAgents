//! Native integrated QQ Bot channel manager for HumanAgent CEO (Zero-Collab).
//!
//! Manages:
//! - Embedding & installing `qqbot-bridge.mjs` under `<data_root>/qqbot/`
//! - QR code pairing (`startQrConnect` -> live PNG data-URL in `qr-session.json`)
//! - Bind-code pairing (`pairing.json` 6-char code with 10m TTL)
//! - Single-instance managed WebSocket gateway (`kill_on_drop`)
//! - Inbound coalesced batch delivery (`POST /api/qqbot/inbound` -> CEO / `[workspace]` explicit)
//! - Outbound text, image, and file sending (`qqbot.send` tool & `/api/qqbot/send`)

use ha_types::{ConsoleAgentRole, ImageAttachment, KernelError, DEFAULT_CEO_AGENT_KEY};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use crate::KernelRuntime;

struct ManagedChildren {
    gateway: Option<tokio::process::Child>,
    qr_pair: Option<tokio::process::Child>,
}

fn qqbot_children() -> &'static Mutex<ManagedChildren> {
    static CELL: OnceLock<Mutex<ManagedChildren>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(ManagedChildren {
            gateway: None,
            qr_pair: None,
        })
    })
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn resolve_node_bin() -> String {
    for cand in [
        "/opt/homebrew/bin/node",
        "/usr/local/bin/node",
        "/usr/bin/node",
    ] {
        if std::path::Path::new(cand).is_file() {
            return cand.to_string();
        }
    }
    "node".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotInboundAttachment {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotInboundPayload {
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub sender_id: String,
    #[serde(default)]
    pub target_scope: String,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<QqbotInboundAttachment>,
    #[serde(default)]
    pub failed_attachments: Vec<Value>,
    #[serde(default)]
    pub message_ids: Vec<String>,
    #[serde(default)]
    pub newly_bound: bool,
}

impl KernelRuntime {
    pub fn qqbot_dir(&self) -> PathBuf {
        self.config.data_root.join("qqbot")
    }

    pub fn qqbot_state_dir(&self) -> PathBuf {
        self.qqbot_dir().join("state")
    }

    pub fn ensure_qqbot_bridge_script(&self) -> PathBuf {
        let dir = self.qqbot_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::create_dir_all(self.qqbot_state_dir());
        let script_path = dir.join("qqbot-bridge.mjs");
        let needs_write = std::fs::read_to_string(&script_path)
            .map(|existing| existing != ha_config::QQBOT_BRIDGE_SCRIPT)
            .unwrap_or(true);
        if needs_write {
            let _ = std::fs::write(&script_path, ha_config::QQBOT_BRIDGE_SCRIPT);
        }
        script_path
    }

    pub async fn qqbot_status(&self) -> Value {
        let script = self.ensure_qqbot_bridge_script();
        let state_dir = self.qqbot_state_dir();
        let node = resolve_node_bin();
        let out = tokio::process::Command::new(&node)
            .arg(&script)
            .arg("status")
            .arg("--state-dir")
            .arg(&state_dir)
            .output()
            .await;
        match out {
            Ok(res) if res.status.success() => {
                let stdout = String::from_utf8_lossy(&res.stdout);
                serde_json::from_str::<Value>(stdout.trim()).unwrap_or_else(|_| {
                    json!({ "ok": false, "error": "invalid status JSON from qqbot-bridge" })
                })
            }
            Ok(res) => {
                let stderr = String::from_utf8_lossy(&res.stderr).trim().to_string();
                json!({ "ok": false, "error": if stderr.is_empty() { "qqbot status failed".into() } else { stderr } })
            }
            Err(e) => json!({ "ok": false, "error": format!("failed to run node: {e}") }),
        }
    }

    pub async fn qqbot_start_qr_pair(&self) -> Result<Value, String> {
        let script = self.ensure_qqbot_bridge_script();
        let state_dir = self.qqbot_state_dir();
        let qr_file = state_dir.join("qr-session.json");
        let _ = std::fs::remove_file(&qr_file);

        // Cancel any previous QR pairing child.
        {
            let mut guard = qqbot_children().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut old) = guard.qr_pair.take() {
                let _ = old.start_kill();
            }
        }

        let node = resolve_node_bin();
        let child = tokio::process::Command::new(&node)
            .arg(&script)
            .arg("qr-pair")
            .arg("--state-dir")
            .arg(&state_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("failed to spawn qqbot qr-pair: {e}"))?;

        {
            let mut guard = qqbot_children().lock().unwrap_or_else(|e| e.into_inner());
            guard.qr_pair = Some(child);
        }

        // Wait up to 8 seconds for qr-session.json to emit `waiting_scan` + `qrDataUrl`.
        for _ in 0..32 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if let Ok(raw) = std::fs::read_to_string(&qr_file) {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    let st = val.get("status").and_then(|v| v.as_str()).unwrap_or("");
                    if st == "waiting_scan" || st == "scanned" || st == "error" {
                        return Ok(json!({ "ok": st != "error", "qrSession": val }));
                    }
                }
            }
        }
        Ok(json!({
            "ok": true,
            "qrSession": { "status": "starting" }
        }))
    }

    pub fn qqbot_cancel_qr_pair(&self) -> Value {
        let mut guard = qqbot_children().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut old) = guard.qr_pair.take() {
            let _ = old.start_kill();
        }
        let _ = std::fs::remove_file(self.qqbot_state_dir().join("qr-session.json"));
        json!({ "ok": true, "cancelled": true })
    }

    pub fn qqbot_generate_pair_code(&self) -> Result<Value, String> {
        let state_dir = self.qqbot_state_dir();
        let _ = std::fs::create_dir_all(&state_dir);
        let code = format!(
            "HA{}",
            &uuid::Uuid::new_v4().simple().to_string()[..6].to_uppercase()
        );
        let expires_at = (chrono::Utc::now() + chrono::Duration::minutes(10))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let payload = json!({
            "code": code,
            "createdAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "expiresAt": expires_at,
        });
        std::fs::write(
            state_dir.join("pairing.json"),
            serde_json::to_string_pretty(&payload).unwrap_or_default(),
        )
        .map_err(|e| format!("failed to write pairing.json: {e}"))?;
        Ok(json!({
            "ok": true,
            "code": code,
            "expiresAt": expires_at,
        }))
    }

    pub async fn qqbot_start_gateway(&self, daemon_port: u16) -> Result<Value, String> {
        let script = self.ensure_qqbot_bridge_script();
        let state_dir = self.qqbot_state_dir();
        let daemon_url = format!("http://127.0.0.1:{daemon_port}");

        // Stop any existing managed gateway child first so only one WebSocket connection runs.
        {
            let mut guard = qqbot_children().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut old) = guard.gateway.take() {
                let _ = old.start_kill();
            }
        }

        let node = resolve_node_bin();
        let child = tokio::process::Command::new(&node)
            .arg(&script)
            .arg("gateway")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--daemon-url")
            .arg(&daemon_url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("failed to spawn qqbot gateway: {e}"))?;

        let pid = child.id();
        {
            let mut guard = qqbot_children().lock().unwrap_or_else(|e| e.into_inner());
            guard.gateway = Some(child);
        }

        // Brief settle wait so `gateway-status.json` reflects `ready` if fast.
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        let status = self.qqbot_status().await;
        Ok(json!({
            "ok": true,
            "pid": pid,
            "status": status,
        }))
    }

    pub fn qqbot_stop_gateway(&self) -> Value {
        let mut guard = qqbot_children().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut old) = guard.gateway.take() {
            let _ = old.start_kill();
        }
        let status_file = self.qqbot_state_dir().join("gateway-status.json");
        if let Ok(raw) = std::fs::read_to_string(&status_file) {
            if let Ok(mut v) = serde_json::from_str::<Value>(&raw) {
                v["connected"] = Value::Bool(false);
                v["event"] = Value::String("stopped".into());
                let _ = std::fs::write(&status_file, serde_json::to_string_pretty(&v).unwrap_or_default());
            }
        }
        json!({ "ok": true, "stopped": true })
    }

    pub async fn qqbot_select_bot(&self, app_id: &str, daemon_port: u16) -> Result<Value, String> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err("appId is required".to_string());
        }
        let script = self.ensure_qqbot_bridge_script();
        let state_dir = self.qqbot_state_dir();
        let node = resolve_node_bin();
        let out = tokio::process::Command::new(&node)
            .arg(&script)
            .arg("select-bot")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--app-id")
            .arg(app_id)
            .output()
            .await
            .map_err(|e| format!("failed to run select-bot: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() { "select-bot failed".into() } else { err });
        }
        let selected = serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|_| json!({ "ok": true }));
        let _ = self.qqbot_start_gateway(daemon_port).await;
        let status = self.qqbot_status().await;
        Ok(json!({ "ok": true, "selected": selected, "status": status }))
    }

    pub async fn qqbot_remove_bot(&self, app_id: &str, daemon_port: u16) -> Result<Value, String> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err("appId is required".to_string());
        }
        let script = self.ensure_qqbot_bridge_script();
        let state_dir = self.qqbot_state_dir();
        let node = resolve_node_bin();
        let out = tokio::process::Command::new(&node)
            .arg(&script)
            .arg("remove-bot")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--app-id")
            .arg(app_id)
            .output()
            .await
            .map_err(|e| format!("failed to run remove-bot: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() { "remove-bot failed".into() } else { err });
        }
        let removed = serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|_| json!({ "ok": true }));
        let remaining = removed.get("remainingCount").and_then(|v| v.as_u64()).unwrap_or(0);
        if remaining > 0 {
            let _ = self.qqbot_start_gateway(daemon_port).await;
        } else {
            let _ = self.qqbot_stop_gateway();
        }
        let status = self.qqbot_status().await;
        Ok(json!({ "ok": true, "removed": removed, "status": status }))
    }

    pub async fn qqbot_send(
        &self,
        text: Option<&str>,
        image_path: Option<&str>,
        file_path: Option<&str>,
        file_name: Option<&str>,
    ) -> Result<Value, String> {
        let script = self.ensure_qqbot_bridge_script();
        let state_dir = self.qqbot_state_dir();
        let node = resolve_node_bin();

        let (kind, media_file) = if let Some(img) = image_path.map(str::trim).filter(|s| !s.is_empty()) {
            ("image", Some(img))
        } else if let Some(fp) = file_path.map(str::trim).filter(|s| !s.is_empty()) {
            ("file", Some(fp))
        } else {
            ("text", None)
        };

        let mut cmd = tokio::process::Command::new(&node);
        cmd.arg(&script)
            .arg("send")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--kind")
            .arg(kind);
        if let Some(t) = text.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg("--text").arg(t);
        }
        if let Some(f) = media_file {
            cmd.arg("--file").arg(f);
        }
        if let Some(fnm) = file_name.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg("--file-name").arg(fnm);
        }

        let out = tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output())
            .await
            .map_err(|_| "qqbot send timed out (30s)".to_string())?
            .map_err(|e| format!("failed to run qqbot send: {e}"))?;

        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !out.status.success() {
            return Err(if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("qqbot send exited with {}", out.status)
            });
        }
        serde_json::from_str::<Value>(&stdout)
            .map_err(|e| format!("invalid JSON from qqbot send: {e} (raw: {stdout})"))
    }

    /// Resolves optional leading `[workspaceName]` prefix to `<projectId>:explicit`,
    /// otherwise routes directly to `global:ceo`.
    fn resolve_qqbot_target_agent(&self, raw_text: &str) -> (String, String) {
        let trimmed = raw_text.trim_start();
        if let Some(rest) = trimmed.strip_prefix('[') {
            if let Some(close_idx) = rest.find(']') {
                let addr = rest[..close_idx].trim();
                let body = rest[close_idx + 1..].trim_start().to_string();
                if !addr.is_empty() && !addr.eq_ignore_ascii_case("ceo") {
                    let reg = self.list_workspaces();
                    if let Some(pid) = reg.workspaces.iter().find_map(|w| {
                        if w.name.eq_ignore_ascii_case(addr) {
                            w.projects.first().map(|p| p.id.clone())
                        } else {
                            w.projects
                                .iter()
                                .find(|p| p.name.eq_ignore_ascii_case(addr) || p.id.eq_ignore_ascii_case(addr))
                                .map(|p| p.id.clone())
                        }
                    }) {
                        return (
                            ha_types::agent_key_for_project(&pid, ConsoleAgentRole::Explicit),
                            body,
                        );
                    }
                }
                if addr.eq_ignore_ascii_case("ceo") {
                    return (DEFAULT_CEO_AGENT_KEY.to_string(), body);
                }
            }
        }
        (DEFAULT_CEO_AGENT_KEY.to_string(), raw_text.trim().to_string())
    }

    /// Receives a coalesced inbound QQ Bot batch (text + downloaded local images/files)
    /// and delivers it straight into HumanAgent CEO (or addressed project Explicit Agent).
    pub async fn qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError> {
        let (target_agent, body_text) = self.resolve_qqbot_target_agent(&payload.text);
        let mut lines = Vec::new();
        lines.push("[QQBot 来信 · 请在得出结论后调用 qqbot.send 工具原路回复（文本开头带 [CEO]，图片/文件传本地绝对路径）]".to_string());
        if !body_text.is_empty() {
            lines.push(body_text);
        }
        let mut images = Vec::new();
        for att in &payload.attachments {
            if !att.path.is_empty() {
                lines.push(format!("附件路径：{}", att.path));
                if att.content_type.to_lowercase().starts_with("image/") && att.size <= 4 * 1024 * 1024 {
                    if let Ok(bytes) = std::fs::read(&att.path) {
                        let b64 = encode_base64(&bytes);
                        let mime = att
                            .content_type
                            .split(';')
                            .next()
                            .unwrap_or("image/jpeg")
                            .trim()
                            .to_string();
                        images.push(ImageAttachment {
                            id: Some(format!("qq-img-{}", images.len() + 1)),
                            name: Some(att.filename.clone()),
                            mime_type: mime.clone(),
                            data_url: format!("data:{mime};base64,{b64}"),
                            size_bytes: Some(bytes.len() as u64),
                        });
                    }
                }
            }
        }
        if !payload.failed_attachments.is_empty() {
            lines.push(format!("部分附件下载失败：{}", json!(payload.failed_attachments)));
        }
        let full_prompt = lines.join("\n");
        let res = self
            .receive_chat(&full_prompt, Some(&target_agent), None, images)
            .await?;
        self.broadcast_update(
            "qqbot.inbound",
            json!({
                "batchId": payload.batch_id,
                "targetAgent": target_agent,
                "messageCount": payload.message_ids.len(),
                "attachmentCount": payload.attachments.len(),
            }),
        );
        Ok(json!({
            "ok": true,
            "targetAgent": target_agent,
            "chat": res,
        }))
    }
}
