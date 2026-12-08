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

use crate::{KernelRuntime, OrchestrationGateway};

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
    #[serde(default)]
    pub is_quote_reply: bool,
    #[serde(default)]
    pub quoted_address: Option<String>,
    #[serde(default)]
    pub quoted_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QqbotRouteTarget {
    LocalAgent {
        agent_key: String,
        sender_header: String,
        body: String,
    },
    RemoteProject {
        machine_id: String,
        project_address: String,
        sender_header: String,
        body: String,
    },
    NotFound {
        requested: String,
    },
}

impl KernelRuntime {
    pub fn qqbot_dir(&self) -> PathBuf {
        self.data_root().join("qqbot")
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
            if let Err(e) = ha_store::write_file_atomic(&script_path, ha_config::QQBOT_BRIDGE_SCRIPT) {
                eprintln!("qqbot warning: failed to write bridge script {}: {e}", script_path.display());
            }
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
            .arg("--max-old-space-size=48")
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

        let stderr_cfg = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(state_dir.join("gateway.log"))
            .map(std::process::Stdio::from)
            .unwrap_or_else(|_| std::process::Stdio::null());
        let node = resolve_node_bin();
        let child = tokio::process::Command::new(&node)
            .arg("--max-old-space-size=48")
            .arg(&script)
            .arg("gateway")
            .arg("--state-dir")
            .arg(&state_dir)
            .arg("--daemon-url")
            .arg(&daemon_url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(stderr_cfg)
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
                let json_body = serde_json::to_string_pretty(&v).unwrap_or_default();
                if let Err(e) = ha_store::write_file_atomic(&status_file, &json_body) {
                    eprintln!("qqbot warning: failed to write gateway status {}: {e}", status_file.display());
                }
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
        let state_dir = self.qqbot_state_dir();
        let has_local_creds = state_dir.join("credentials.json").is_file();
        // On remote `local_president` nodes without local QQBot credentials, relay transparently
        // to Active CEO (`POST /api/qqbot/send` with durable ZTerm `qqbot.send` fallback) so ALL
        // Explicit Agents across the cluster can reverse-deliver messages, images, and attachments.
        if !has_local_creds && !self.is_active_ceo_node() {
            let (ceo_id, ceo_http) = {
                let cluster = self.read_cluster();
                let cid = cluster.active_ceo_node_id.clone();
                let url = self.configured_ceo_url()
                    .or_else(|| {
                        cid.as_deref()
                            .and_then(|id| cluster.peers.get(id).and_then(|p| p.endpoint_url.clone()))
                    })
                    .map(|u| u.trim().trim_end_matches('/').to_string())
                    .filter(|u| !u.is_empty());
                (cid, url)
            };
            let relay_payload = json!({
                "text": text,
                "imagePath": image_path,
                "filePath": file_path,
                "fileName": file_name,
            });
            if let Some(base_url) = ceo_http {
                let url = format!("{base_url}/api/qqbot/send");
                if let Ok(resp) = self
                    .client
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(15))
                    .json(&relay_payload)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(v) = resp.json::<Value>().await {
                            return Ok(v);
                        }
                    }
                }
            }
            if let Some(cid) = ceo_id {
                let res = self
                    .send_remote_envelope(&cid, "qqbot.send", relay_payload, "durable_queue")
                    .await
                    .map_err(|e| format!("qqbot.send relay to CEO failed: {e}"))?;
                return Ok(json!({ "ok": res.ok, "relayedToCeo": cid, "delivery": res }));
            }
            return Err("no local QQBot credentials and Active CEO is unreachable".to_string());
        }

        let script = self.ensure_qqbot_bridge_script();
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

    /// Lists all addressable QQ Bot targets (`[ceo]`, local `[project]`, and remote `[machine.project]`)
    /// for `/list` slash command.
    pub fn qqbot_list_targets(&self) -> Value {
        let local_node = self.local_node_id();
        let reg = self.gateway_workspaces();
        let (active_tasks, peers) = {
            let (tasks, cluster) = self.task_and_cluster_snapshot();
            let tasks: Vec<ha_types::TaskSnapshot> = tasks
                .into_iter()
                .filter(|t| !t.archived && t.stage != Some(ha_types::TaskStage::Closed))
                .collect();
            let peers = cluster.peers;
            (tasks, peers)
        };

        let mut targets = Vec::new();
        let ceo_live = active_tasks
            .iter()
            .filter(|t| t.agent_key.as_deref() == Some(DEFAULT_CEO_AGENT_KEY))
            .count();
        targets.push(json!({
            "address": "ceo",
            "label": "全局 CEO 总控",
            "remote": false,
            "machineId": local_node,
            "online": true,
            "busy": ceo_live > 0,
            "liveCount": ceo_live,
        }));

        for w in &reg.workspaces {
            let is_remote = w.machine_id.is_some();
            let machine_id = w.machine_id.clone().unwrap_or_else(|| local_node.clone());
            let addr = if is_remote {
                format!("{}.{}", machine_id, w.name)
            } else {
                w.name.clone()
            };
            let proj_ids: Vec<&str> = w.projects.iter().map(|p| p.id.as_str()).collect();
            let live_cnt = active_tasks
                .iter()
                .filter(|t| {
                    t.project_id
                        .as_deref()
                        .map(|pid| proj_ids.contains(&pid))
                        .unwrap_or(false)
                })
                .count();
            let online = if is_remote {
                peers.get(&machine_id).map(|p| p.online).unwrap_or(true)
            } else {
                true
            };
            let label = w
                .projects
                .first()
                .map(|p| format!("{} / {}", w.name, p.name))
                .unwrap_or_else(|| w.name.clone());
            targets.push(json!({
                "address": addr,
                "label": label,
                "remote": is_remote,
                "machineId": machine_id,
                "online": online,
                "busy": live_cnt > 0,
                "liveCount": live_cnt,
            }));
        }

        json!({
            "ok": true,
            "localNodeId": local_node,
            "targets": targets,
        })
    }

    /// Resolves target from explicit leading `[address]` (including `[machine.project]`),
    /// or `quoted_address` from a QQ quote-reply header, defaulting to `global:ceo`.
    pub fn resolve_qqbot_target(
        &self,
        raw_text: &str,
        quoted_address: Option<&str>,
    ) -> QqbotRouteTarget {
        let trimmed = raw_text.trim_start();
        let (explicit_addr, body) = if let Some(rest) = trimmed.strip_prefix('[') {
            if let Some(close_idx) = rest.find(']') {
                let addr = rest[..close_idx].trim();
                let b = rest[close_idx + 1..].trim_start().to_string();
                if !addr.is_empty() {
                    (Some(addr.to_string()), b)
                } else {
                    (None, raw_text.trim().to_string())
                }
            } else {
                (None, raw_text.trim().to_string())
            }
        } else {
            (None, raw_text.trim().to_string())
        };

        let is_explicit = explicit_addr.is_some();
        let candidate_addr = explicit_addr.or_else(|| {
            quoted_address
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });

        let Some(addr) = candidate_addr else {
            return QqbotRouteTarget::LocalAgent {
                agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
                sender_header: "[CEO]".to_string(),
                body,
            };
        };

        if addr.eq_ignore_ascii_case("ceo") {
            return QqbotRouteTarget::LocalAgent {
                agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
                sender_header: "[CEO]".to_string(),
                body,
            };
        }

        let local_node = self.local_node_id();
        let reg = self.gateway_workspaces();

        // Check `[machine.project]` form first.
        if let Some((mach_raw, proj_raw)) = addr.split_once('.') {
            let mach = mach_raw.trim();
            let proj = proj_raw.trim();
            if !mach.is_empty() && !proj.is_empty() {
                if mach.eq_ignore_ascii_case(&local_node) || mach.eq_ignore_ascii_case("local") {
                    if let Some((pid, ws_name)) = reg.workspaces.iter().find_map(|w| {
                        if w.machine_id.is_none()
                            && (w.name.eq_ignore_ascii_case(proj)
                                || w.projects
                                    .iter()
                                    .any(|p| p.name.eq_ignore_ascii_case(proj) || p.id.eq_ignore_ascii_case(proj)))
                        {
                            w.projects.first().map(|p| (p.id.clone(), w.name.clone()))
                        } else {
                            None
                        }
                    }) {
                        return QqbotRouteTarget::LocalAgent {
                            agent_key: ha_types::agent_key_for_project(&pid, ConsoleAgentRole::Explicit),
                            sender_header: format!("[{ws_name}]"),
                            body,
                        };
                    }
                } else {
                    // Remote machine workspace registered locally OR known cluster peer.
                    let peer_match = {
                        let cluster = self.read_cluster();
                        cluster.peers.keys().find(|k| k.eq_ignore_ascii_case(mach)).cloned()
                    };
                    let ws_match = reg.workspaces.iter().find(|w| {
                        w.machine_id
                            .as_deref()
                            .map(|m| m.eq_ignore_ascii_case(mach))
                            .unwrap_or(false)
                            && (w.name.eq_ignore_ascii_case(proj)
                                || w.projects
                                    .iter()
                                    .any(|p| p.name.eq_ignore_ascii_case(proj) || p.id.eq_ignore_ascii_case(proj)))
                    });
                    if let Some(w) = ws_match {
                        let mid = w.machine_id.clone().unwrap_or_else(|| mach.to_string());
                        return QqbotRouteTarget::RemoteProject {
                            machine_id: mid.clone(),
                            project_address: w.name.clone(),
                            sender_header: format!("[{mid}.{}]", w.name),
                            body,
                        };
                    }
                    if let Some(peer_id) = peer_match {
                        return QqbotRouteTarget::RemoteProject {
                            machine_id: peer_id.clone(),
                            project_address: proj.to_string(),
                            sender_header: format!("[{peer_id}.{proj}]"),
                            body,
                        };
                    }
                }
            }
        }

        // Check local/proxy workspace by `[project]` or `[workspace]`.
        if let Some(w) = reg.workspaces.iter().find(|w| {
            w.name.eq_ignore_ascii_case(&addr)
                || w.projects
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&addr) || p.id.eq_ignore_ascii_case(&addr))
        }) {
            if let Some(ref mid) = w.machine_id {
                return QqbotRouteTarget::RemoteProject {
                    machine_id: mid.clone(),
                    project_address: w.name.clone(),
                    sender_header: format!("[{mid}.{}]", w.name),
                    body,
                };
            }
            if let Some(p) = w.projects.first() {
                return QqbotRouteTarget::LocalAgent {
                    agent_key: ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit),
                    sender_header: format!("[{}]", w.name),
                    body,
                };
            }
        }

        if is_explicit {
            QqbotRouteTarget::NotFound { requested: addr }
        } else {
            // Unrecognized quoted header falls back safely to CEO.
            QqbotRouteTarget::LocalAgent {
                agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
                sender_header: "[CEO]".to_string(),
                body,
            }
        }
    }

    /// Receives a coalesced inbound QQ Bot batch (text + downloaded local images/files)
    /// and delivers it straight into HumanAgent CEO or addressed local/remote project Explicit Agent.
    pub async fn qqbot_receive_inbound(
        self: &Arc<Self>,
        payload: QqbotInboundPayload,
    ) -> Result<Value, KernelError> {
        let route = self.resolve_qqbot_target(&payload.text, payload.quoted_address.as_deref());
        match route {
            QqbotRouteTarget::NotFound { requested } => {
                let err_msg = format!(
                    "[CEO] 未找到投递目标「{requested}」，请发送 /list 查看所有可用目标（支持 [project] 与 [machine.project]）。"
                );
                let _ = self.qqbot_send(Some(&err_msg), None, None, None).await;
                return Ok(json!({ "ok": false, "error": "target_not_found", "requested": requested }));
            }
            QqbotRouteTarget::RemoteProject {
                machine_id,
                project_address,
                sender_header,
                body,
            } => {
                let mut fwd = payload.clone();
                fwd.text = format!("[{project_address}] {body}");
                let endpoint = {
                    let cluster = self.read_cluster();
                    cluster
                        .peers
                        .get(&machine_id)
                        .and_then(|p| p.endpoint_url.clone())
                        .map(|u| u.trim().trim_end_matches('/').to_string())
                        .filter(|u| !u.is_empty())
                };
                if let Some(base_url) = endpoint {
                    let url = format!("{base_url}/api/qqbot/inbound");
                    if let Ok(resp) = self
                        .client
                        .post(&url)
                        .timeout(std::time::Duration::from_secs(10))
                        .json(&fwd)
                        .send()
                        .await
                    {
                        if resp.status().is_success() {
                            return Ok(json!({
                                "ok": true,
                                "remote": true,
                                "machineId": machine_id,
                                "target": sender_header,
                                "transport": "http",
                            }));
                        }
                    }
                }
                let res = self
                    .send_remote_envelope(&machine_id, "qqbot.inbound", json!(fwd), "durable_queue")
                    .await
                    .map_err(|e| KernelError::Invalid(format!("远端投递失败 ({machine_id}): {e}")))?;
                return Ok(json!({
                    "ok": res.ok,
                    "remote": true,
                    "machineId": machine_id,
                    "target": sender_header,
                    "transport": "zterm",
                }));
            }
            QqbotRouteTarget::LocalAgent {
                agent_key,
                sender_header,
                body,
            } => {
                let mut lines = Vec::new();
                lines.push(format!(
                    "[QQBot 用户来信 · 等价用户输入通道 · 哪里入哪里出：必须使用 qqbot.send 原路回复，正文第一行必须写 {sender_header}]"
                ));
                if payload.is_quote_reply {
                    if let Some(ref qt) = payload.quoted_text {
                        if !qt.trim().is_empty() {
                            lines.push(format!("（引用消息：{}）", qt.trim().chars().take(200).collect::<String>()));
                        }
                    }
                }
                if !body.is_empty() {
                    lines.push(body);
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
                    .receive_chat(&full_prompt, Some(&agent_key), None, images)
                    .await?;
                self.gateway_broadcast(
                    "qqbot.inbound",
                    json!({
                        "batchId": payload.batch_id,
                        "targetAgent": agent_key,
                        "senderHeader": sender_header,
                        "isQuoteReply": payload.is_quote_reply,
                        "messageCount": payload.message_ids.len(),
                        "attachmentCount": payload.attachments.len(),
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "targetAgent": agent_key,
                    "senderHeader": sender_header,
                    "chat": res,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn resolves_machine_project_and_quote_reply_headers() {
        let dir = std::env::temp_dir().join(format!(
            "ha-qqbot-route-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);
        let ws_local = rt.create_workspace("humanagent", "/tmp/ha-local");
        let local_pid = ws_local.projects[0].id.clone();
        let _ws_remote = rt.create_workspace_with_machine(
            "net-patrol",
            "/root/net-patrol",
            Some("homewrt".into()),
            Some("homewrt".into()),
        );

        // 1. Explicit [machine.project] routes to remote project
        let r1 = rt.resolve_qqbot_target("[homewrt.net-patrol] 检查链路状态", None);
        assert_eq!(
            r1,
            QqbotRouteTarget::RemoteProject {
                machine_id: "homewrt".into(),
                project_address: "net-patrol".into(),
                sender_header: "[homewrt.net-patrol]".into(),
                body: "检查链路状态".into(),
            }
        );

        // 2. Quote-reply with quoted header `[humanagent]` routes to local explicit agent
        let r2 = rt.resolve_qqbot_target("好的，请继续", Some("humanagent"));
        assert_eq!(
            r2,
            QqbotRouteTarget::LocalAgent {
                agent_key: ha_types::agent_key_for_project(&local_pid, ConsoleAgentRole::Explicit),
                sender_header: "[humanagent]".into(),
                body: "好的，请继续".into(),
            }
        );

        // 3. Unknown explicit address returns NotFound instead of silent misroute
        let r3 = rt.resolve_qqbot_target("[nonexistent.proj] hi", None);
        assert_eq!(
            r3,
            QqbotRouteTarget::NotFound {
                requested: "nonexistent.proj".into(),
            }
        );

        // 4. /list targets includes ceo, local project, and remote machine.project
        let list = rt.qqbot_list_targets();
        let addrs: Vec<&str> = list["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["address"].as_str())
            .collect();
        assert!(addrs.contains(&"ceo"));
        assert!(addrs.contains(&"humanagent"));
        assert!(addrs.contains(&"homewrt.net-patrol"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
