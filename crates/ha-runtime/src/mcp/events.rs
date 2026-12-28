//! Persistent SEP-3415 (`io.modelcontextprotocol/events`) subscription manager.
//!
//! Responsibilities:
//! - Stores subscriptions (including `cursor`, dedup ring, webhook metadata) atomically at
//!   `<data_root>/mcp-event-subscriptions.json`.
//! - Runs isolated background workers for Push (`events/stream`), Poll (`events/poll`), and
//!   Webhook (`events/subscribe` TTL renewal).
//! - Verifies incoming Standard Webhooks (`webhook-id`, `webhook-timestamp`, `webhook-signature`
//!   HMAC-SHA256 via `ring`).
//! - Delivers deduplicated events to the project's interaction agent (`<project>:explicit`)
//!   with explicit `<mcp-event-payload untrusted="true">` provenance framing.

use crate::task_lifecycle::CreateTrustLevel;
use crate::{KernelRuntime, TaskCreateInput};
use ha_operators::mcp_op::{
    clamp_mcp_event_poll_interval_ms, classify_mcp_event_notification,
    decode_standard_webhook_secret, evaluate_mcp_event_delivery_selection,
    evaluate_mcp_event_subscription_transition, format_mcp_event_notification_directive,
    parse_mcp_event_occurrence, parse_standard_webhook_signatures, record_mcp_event_dedup,
    resolve_mcp_event_reconnect_backoff_ms, validate_standard_webhook_timestamp,
    McpEventNotificationKind, McpEventSubscriptionOp, DEFAULT_MCP_EVENT_DEDUP_CAP,
    DEFAULT_MCP_EVENT_PAYLOAD_MAX_CHARS, DEFAULT_MCP_WEBHOOK_TTL_MS,
    MAX_MCP_EVENT_NOTIFICATION_BYTES, MCP_WEBHOOK_TIMESTAMP_TOLERANCE_SECS,
};
use ha_types::{
    canonical_project_id, default_explicit_agent_for_project, McpEventDeliveryMode,
    McpEventOccurrence, McpEventSubscription, McpEventSubscriptionStatus, McpEventSubscriptionView,
};
use reqwest::header::HeaderMap;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::task::JoinHandle;

const SUBSCRIPTIONS_FILENAME: &str = "mcp-event-subscriptions.json";
const STREAM_ACTIVATION_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventSubscribeRequest {
    pub server: String,
    pub event_name: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub workspace_cwd: Option<String>,
    #[serde(default)]
    pub delivery_mode: Option<McpEventDeliveryMode>,
    #[serde(default)]
    pub callback_url: Option<String>,
    #[serde(default)]
    pub webhook_secret: Option<String>,
    #[serde(default)]
    pub ttl_ms: Option<u64>,
    #[serde(default)]
    pub poll_interval_ms: Option<u64>,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpWebhookIngestResult {
    pub subscription_id: String,
    pub received: usize,
    pub delivered: usize,
    pub deduped: usize,
    pub terminated: bool,
}

#[derive(Debug, Clone)]
pub enum McpWebhookError {
    NotFound(String),
    PayloadTooLarge(String),
    Unauthorized(String),
    BadRequest(String),
}

impl McpWebhookError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::NotFound(_) => 404,
            Self::PayloadTooLarge(_) => 413,
            Self::Unauthorized(_) => 401,
            Self::BadRequest(_) => 400,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(m)
            | Self::PayloadTooLarge(m)
            | Self::Unauthorized(m)
            | Self::BadRequest(m) => m.as_str(),
        }
    }
}

struct McpEventState {
    subscriptions: HashMap<String, McpEventSubscription>,
    workers: HashMap<String, JoinHandle<()>>,
}

pub struct McpEventManager {
    store_path: PathBuf,
    state: StdMutex<McpEventState>,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn generate_webhook_secret() -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 32];
    rng.fill(&mut bytes)
        .map_err(|_| "failed to generate random webhook secret".to_string())?;
    Ok(format!("whsec_{}", ha_types::base64_encode(&bytes)))
}

fn compute_webhook_refresh_sleep(refresh_before: Option<&str>, ttl_ms: Option<u64>) -> Duration {
    if let Some(ts_str) = refresh_before {
        if let Ok(target) = chrono::DateTime::parse_from_rfc3339(ts_str.trim()) {
            let now = chrono::Utc::now();
            let remain_secs = target.signed_duration_since(now).num_seconds();
            if remain_secs <= 60 {
                return Duration::from_secs(5);
            }
            let wait_secs = (remain_secs - 60).clamp(5, 3_600) as u64;
            return Duration::from_secs(wait_secs);
        }
    }
    let ttl = ttl_ms.unwrap_or(DEFAULT_MCP_WEBHOOK_TTL_MS);
    let eighty_pct_ms = (ttl.saturating_mul(4) / 5).clamp(5_000, 3_600_000);
    Duration::from_millis(eighty_pct_ms)
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

impl McpEventManager {
    pub fn new(data_root: PathBuf) -> Self {
        let store_path = data_root.join(SUBSCRIPTIONS_FILENAME);
        Self {
            store_path,
            state: StdMutex::new(McpEventState {
                subscriptions: HashMap::new(),
                workers: HashMap::new(),
            }),
        }
    }

    fn persist_snapshot(&self, snapshot: Vec<McpEventSubscription>) {
        if let Err(err) = ha_store::write_json_document(&self.store_path, &snapshot) {
            eprintln!(
                "[ha-runtime][mcp-events] persist failed ({}): {err}",
                self.store_path.display()
            );
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, McpEventState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn snapshot_all_locked(st: &McpEventState) -> Vec<McpEventSubscription> {
        let mut list: Vec<McpEventSubscription> = st.subscriptions.values().cloned().collect();
        list.sort_by(|a, b| a.subscription_id.cmp(&b.subscription_id));
        list
    }

    fn update_status(
        &self,
        sub_id: &str,
        op: McpEventSubscriptionOp,
        last_error: Option<String>,
        clear_error: bool,
    ) -> Option<McpEventSubscriptionStatus> {
        let (next_opt, snap) = {
            let mut st = self.lock_state();
            let sub = st.subscriptions.get_mut(sub_id)?;
            let next = match evaluate_mcp_event_subscription_transition(sub.status, op) {
                Ok(n) => n,
                Err(_) => return Some(sub.status),
            };
            sub.status = next;
            if clear_error {
                sub.last_error = None;
            } else if let Some(err) = last_error {
                sub.last_error = Some(err);
            }
            sub.updated_at = now_rfc3339();
            (Some(next), Self::snapshot_all_locked(&st))
        };
        self.persist_snapshot(snap);
        next_opt
    }

    fn update_cursor_and_truncated(
        &self,
        sub_id: &str,
        cursor: Option<String>,
        truncated: Option<bool>,
    ) {
        let snap = {
            let mut st = self.lock_state();
            let Some(sub) = st.subscriptions.get_mut(sub_id) else {
                return;
            };
            let mut changed = false;
            if let Some(c) = cursor {
                if !c.trim().is_empty() && sub.cursor.as_deref() != Some(c.trim()) {
                    sub.cursor = Some(c.trim().to_string());
                    changed = true;
                }
            }
            if let Some(t) = truncated {
                if sub.truncated != t {
                    sub.truncated = t;
                    changed = true;
                }
            }
            if !changed {
                return;
            }
            sub.updated_at = now_rfc3339();
            Self::snapshot_all_locked(&st)
        };
        self.persist_snapshot(snap);
    }

    fn abort_worker(&self, sub_id: &str) {
        let handle = self.lock_state().workers.remove(sub_id);
        if let Some(h) = handle {
            h.abort();
        }
    }

    pub fn list_subscriptions(
        &self,
        project_id: Option<&str>,
        server: Option<&str>,
    ) -> Vec<McpEventSubscriptionView> {
        let proj_filter = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(canonical_project_id);
        let srv_filter = server.map(str::trim).filter(|s| !s.is_empty());
        let st = self.lock_state();
        let mut out: Vec<McpEventSubscriptionView> = st
            .subscriptions
            .values()
            .filter(|s| {
                proj_filter
                    .as_deref()
                    .is_none_or(|p| s.project_id == p)
                    && srv_filter.is_none_or(|sv| s.server == sv)
            })
            .map(McpEventSubscriptionView::from)
            .collect();
        out.sort_by(|a, b| a.subscription_id.cmp(&b.subscription_id));
        out
    }

    pub fn get_subscription(&self, subscription_id: &str) -> Option<McpEventSubscriptionView> {
        self.lock_state()
            .subscriptions
            .get(subscription_id.trim())
            .map(McpEventSubscriptionView::from)
    }

    pub async fn create_subscription(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        req: McpEventSubscribeRequest,
    ) -> Result<McpEventSubscriptionView, String> {
        let server = req.server.trim();
        let event_name = req.event_name.trim();
        if server.is_empty() {
            return Err("MCP event subscription requires non-empty `server`".to_string());
        }
        if event_name.is_empty() {
            return Err("MCP event subscription requires non-empty `eventName`".to_string());
        }
        let arguments = if req.arguments.is_null() {
            json!({})
        } else if req.arguments.is_object() {
            req.arguments.clone()
        } else {
            return Err("MCP event subscription `arguments` must be a JSON object".to_string());
        };

        let project_id = canonical_project_id(
            req.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("global"),
        )
        .to_string();
        let target_agent_key = default_explicit_agent_for_project(&project_id);
        let workspace_cwd = req
            .workspace_cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| rt.find_project_cwd(&project_id));

        let events = rt
            .mcp_manager
            .list_events(workspace_cwd.as_deref(), server, false)
            .await?;
        let def = events
            .iter()
            .find(|e| e.name == event_name)
            .ok_or_else(|| {
                format!("MCP server `{server}` does not advertise event `{event_name}`")
            })?;

        let callback_url = req
            .callback_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let delivery_mode = evaluate_mcp_event_delivery_selection(
            req.delivery_mode,
            &def.delivery,
            callback_url.is_some(),
        )?;

        let mut webhook_secret = None;
        let mut refresh_before = None;
        let mut initial_cursor = req
            .cursor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut effective_ttl = req.ttl_ms;

        let sub_id = format!("mevt-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let mut initial_status = McpEventSubscriptionStatus::Connecting;
        let mut effective_callback_url = callback_url.clone();

        if delivery_mode == McpEventDeliveryMode::Webhook {
            let cb = callback_url
                .ok_or_else(|| "Webhook delivery mode requires a non-empty `callbackUrl`".to_string())?;
            let secret = match req
                .webhook_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(s) => s.to_string(),
                None => generate_webhook_secret()?,
            };
            let ttl = req.ttl_ms.unwrap_or(DEFAULT_MCP_WEBHOOK_TTL_MS);
            let res = rt
                .mcp_manager
                .subscribe_webhook(
                    workspace_cwd.as_deref(),
                    server,
                    event_name,
                    &arguments,
                    &cb,
                    &secret,
                    Some(ttl),
                )
                .await?;
            webhook_secret = Some(secret);
            refresh_before = res.refresh_before;
            if initial_cursor.is_none() {
                initial_cursor = res.cursor;
            }
            effective_ttl = res.ttl_ms.or(Some(ttl));
            effective_callback_url = Some(cb);
            initial_status = McpEventSubscriptionStatus::Active;
        }

        let now = now_rfc3339();
        let sub = McpEventSubscription {
            subscription_id: sub_id.clone(),
            server: server.to_string(),
            event_name: event_name.to_string(),
            arguments,
            project_id,
            target_agent_key,
            workspace_cwd,
            delivery_mode,
            status: initial_status,
            cursor: initial_cursor,
            truncated: false,
            callback_url: effective_callback_url,
            webhook_secret,
            refresh_before,
            ttl_ms: effective_ttl,
            poll_interval_ms: req.poll_interval_ms.map(|v| clamp_mcp_event_poll_interval_ms(Some(v))),
            recent_event_ids: Vec::new(),
            delivered_count: 0,
            last_event_id: None,
            last_event_at: None,
            last_error: None,
            created_at: now.clone(),
            updated_at: now,
        };
        let view = McpEventSubscriptionView::from(&sub);
        let snap = {
            let mut st = self.lock_state();
            st.subscriptions.insert(sub_id.clone(), sub);
            Self::snapshot_all_locked(&st)
        };
        self.persist_snapshot(snap);
        self.spawn_worker(rt, sub_id);
        Ok(view)
    }

    pub async fn delete_subscription(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        subscription_id: &str,
    ) -> Result<bool, String> {
        let sub_id = subscription_id.trim();
        self.abort_worker(sub_id);
        let (removed, snap) = {
            let mut st = self.lock_state();
            let removed = st.subscriptions.remove(sub_id);
            let snap = Self::snapshot_all_locked(&st);
            (removed, snap)
        };
        let Some(sub) = removed else {
            return Ok(false);
        };
        self.persist_snapshot(snap);
        if sub.delivery_mode == McpEventDeliveryMode::Webhook {
            if let Some(cb) = sub.callback_url.as_deref() {
                if let Err(err) = rt
                    .mcp_manager
                    .unsubscribe_webhook(
                        sub.workspace_cwd.as_deref(),
                        &sub.server,
                        &sub.event_name,
                        &sub.arguments,
                        cb,
                    )
                    .await
                {
                    eprintln!(
                        "[ha-runtime][mcp-events] unsubscribe_webhook `{}` warning: {err}",
                        sub.subscription_id
                    );
                }
            }
        }
        Ok(true)
    }

    pub async fn pause_subscription(
        self: &Arc<Self>,
        subscription_id: &str,
    ) -> Result<McpEventSubscriptionView, String> {
        let sub_id = subscription_id.trim();
        let view_and_snap = {
            let mut st = self.lock_state();
            let sub = st
                .subscriptions
                .get_mut(sub_id)
                .ok_or_else(|| format!("MCP event subscription `{sub_id}` not found"))?;
            let next =
                evaluate_mcp_event_subscription_transition(sub.status, McpEventSubscriptionOp::Pause)?;
            sub.status = next;
            sub.updated_at = now_rfc3339();
            let view = McpEventSubscriptionView::from(&*sub);
            let snap = Self::snapshot_all_locked(&st);
            (view, snap)
        };
        self.abort_worker(sub_id);
        self.persist_snapshot(view_and_snap.1);
        Ok(view_and_snap.0)
    }

    pub async fn resume_subscription(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        subscription_id: &str,
    ) -> Result<McpEventSubscriptionView, String> {
        let sub_id = subscription_id.trim();
        let view_and_snap = {
            let mut st = self.lock_state();
            let sub = st
                .subscriptions
                .get_mut(sub_id)
                .ok_or_else(|| format!("MCP event subscription `{sub_id}` not found"))?;
            let next =
                evaluate_mcp_event_subscription_transition(sub.status, McpEventSubscriptionOp::Resume)?;
            sub.status = next;
            sub.last_error = None;
            sub.updated_at = now_rfc3339();
            let view = McpEventSubscriptionView::from(&*sub);
            let snap = Self::snapshot_all_locked(&st);
            (view, snap)
        };
        self.persist_snapshot(view_and_snap.1);
        self.spawn_worker(rt, sub_id.to_string());
        Ok(view_and_snap.0)
    }

    pub async fn reconcile_server_change(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        server_name: &str,
    ) {
        let target = server_name.trim();
        let server_exists = rt
            .mcp_manager
            .list_servers(None)
            .await
            .into_iter()
            .any(|s| s.name == target && s.enabled);

        let affected: Vec<String> = {
            let st = self.lock_state();
            st.subscriptions
                .values()
                .filter(|s| s.server == target && s.status.should_restore_on_boot())
                .map(|s| s.subscription_id.clone())
                .collect()
        };

        for sub_id in affected {
            self.abort_worker(&sub_id);
            if server_exists {
                self.update_status(&sub_id, McpEventSubscriptionOp::Start, None, true);
                self.spawn_worker(rt, sub_id);
            } else {
                self.update_status(
                    &sub_id,
                    McpEventSubscriptionOp::Pause,
                    Some(format!("MCP server `{target}` removed or disabled")),
                    false,
                );
            }
        }
    }

    pub fn restore_subscriptions(self: &Arc<Self>, rt: &Arc<KernelRuntime>) {
        let Ok(raw) = std::fs::read_to_string(&self.store_path) else {
            return;
        };
        let Ok(subs) = serde_json::from_str::<Vec<McpEventSubscription>>(&raw) else {
            eprintln!(
                "[ha-runtime][mcp-events] failed to parse {}",
                self.store_path.display()
            );
            return;
        };
        let mut to_spawn = Vec::new();
        {
            let mut st = self.lock_state();
            for sub in subs {
                if sub.status.should_restore_on_boot() {
                    to_spawn.push(sub.subscription_id.clone());
                }
                st.subscriptions.insert(sub.subscription_id.clone(), sub);
            }
        }
        for sub_id in to_spawn {
            self.spawn_worker(rt, sub_id);
        }
    }

    pub fn deliver_event_occurrence(
        &self,
        rt: &Arc<KernelRuntime>,
        sub_id: &str,
        occ: &McpEventOccurrence,
        truncated_notice: bool,
    ) -> Result<bool, String> {
        let sub_clone = {
            let mut st = self.lock_state();
            let sub = st
                .subscriptions
                .get_mut(sub_id)
                .ok_or_else(|| format!("MCP event subscription `{sub_id}` missing"))?;
            if let Some(ref c) = occ.cursor {
                if !c.trim().is_empty() {
                    sub.cursor = Some(c.trim().to_string());
                }
            }
            if truncated_notice {
                sub.truncated = true;
            }
            let is_new =
                record_mcp_event_dedup(&mut sub.recent_event_ids, &occ.event_id, DEFAULT_MCP_EVENT_DEDUP_CAP);
            sub.updated_at = now_rfc3339();
            if !is_new {
                let snap = Self::snapshot_all_locked(&st);
                drop(st);
                self.persist_snapshot(snap);
                return Ok(false);
            }
            sub.clone()
        };

        let (title, directive) = format_mcp_event_notification_directive(
            &sub_clone,
            occ,
            truncated_notice,
            DEFAULT_MCP_EVENT_PAYLOAD_MAX_CHARS,
        );
        let target_explicit = default_explicit_agent_for_project(&sub_clone.project_id);
        let delivery_event_id = format!("event:mcp:{}:{}", sub_clone.subscription_id, occ.event_id);

        rt.create_task(
            TaskCreateInput {
                title,
                directive,
                project_id: Some(sub_clone.project_id.clone()),
                parent_task_id: None,
                creator_id: Some(target_explicit.clone()),
                initial_owner: Some(target_explicit.clone()),
                agent_key: Some(target_explicit.clone()),
                workspace_cwd: sub_clone
                    .workspace_cwd
                    .clone()
                    .or_else(|| rt.find_project_cwd(&sub_clone.project_id)),
                delivery_event_id: Some(delivery_event_id),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .map_err(|e| format!("failed to wake `{target_explicit}` for MCP event: {e}"))?;

        let snap = {
            let mut st = self.lock_state();
            if let Some(sub) = st.subscriptions.get_mut(sub_id) {
                sub.delivered_count = sub.delivered_count.saturating_add(1);
                sub.last_event_id = Some(occ.event_id.clone());
                sub.last_event_at = Some(now_rfc3339());
                sub.last_error = None;
                sub.updated_at = now_rfc3339();
            }
            Self::snapshot_all_locked(&st)
        };
        self.persist_snapshot(snap);

        rt.broadcast_update(
            "mcp.event",
            json!({
                "subscriptionId": sub_clone.subscription_id,
                "server": sub_clone.server,
                "eventName": occ.name,
                "eventId": occ.event_id,
                "projectId": sub_clone.project_id,
                "targetAgentKey": target_explicit,
                "deliveryMode": sub_clone.delivery_mode.as_wire_str(),
            }),
        );
        Ok(true)
    }

    pub async fn handle_incoming_webhook(
        self: &Arc<Self>,
        rt: &Arc<KernelRuntime>,
        subscription_id: &str,
        headers: &HeaderMap,
        raw_body: &[u8],
    ) -> Result<McpWebhookIngestResult, McpWebhookError> {
        let sub_id = subscription_id.trim();
        let sub = self
            .lock_state()
            .subscriptions
            .get(sub_id)
            .cloned()
            .ok_or_else(|| McpWebhookError::NotFound(format!("unknown subscription `{sub_id}`")))?;

        if sub.delivery_mode != McpEventDeliveryMode::Webhook
            || matches!(
                sub.status,
                McpEventSubscriptionStatus::Paused | McpEventSubscriptionStatus::Terminated
            )
        {
            return Err(McpWebhookError::NotFound(format!(
                "webhook subscription `{sub_id}` is not active"
            )));
        }
        if raw_body.len() > MAX_MCP_EVENT_NOTIFICATION_BYTES {
            return Err(McpWebhookError::PayloadTooLarge(
                "webhook payload exceeds 1 MiB limit".to_string(),
            ));
        }

        let webhook_id = header_str(headers, "webhook-id")
            .ok_or_else(|| McpWebhookError::Unauthorized("missing webhook-id header".into()))?;
        let webhook_ts = header_str(headers, "webhook-timestamp").ok_or_else(|| {
            McpWebhookError::Unauthorized("missing webhook-timestamp header".into())
        })?;
        let webhook_sig = header_str(headers, "webhook-signature").ok_or_else(|| {
            McpWebhookError::Unauthorized("missing webhook-signature header".into())
        })?;

        let now_unix = chrono::Utc::now().timestamp();
        validate_standard_webhook_timestamp(
            webhook_ts,
            now_unix,
            MCP_WEBHOOK_TIMESTAMP_TOLERANCE_SECS,
        )
        .map_err(McpWebhookError::Unauthorized)?;

        let secret_str = sub.webhook_secret.as_deref().ok_or_else(|| {
            McpWebhookError::Unauthorized("subscription has no webhook secret".into())
        })?;
        let secret_bytes = decode_standard_webhook_secret(secret_str)
            .map_err(McpWebhookError::Unauthorized)?;
        let candidates = parse_standard_webhook_signatures(webhook_sig);
        if candidates.is_empty() {
            return Err(McpWebhookError::Unauthorized(
                "no valid v1 webhook-signature tokens found".into(),
            ));
        }

        let mut signed_content =
            Vec::with_capacity(webhook_id.len() + 1 + webhook_ts.len() + 1 + raw_body.len());
        signed_content.extend_from_slice(webhook_id.as_bytes());
        signed_content.push(b'.');
        signed_content.extend_from_slice(webhook_ts.as_bytes());
        signed_content.push(b'.');
        signed_content.extend_from_slice(raw_body);

        let key = hmac::Key::new(hmac::HMAC_SHA256, &secret_bytes);
        let verified = candidates.iter().any(|b64_sig| {
            ha_types::base64_decode(b64_sig)
                .ok()
                .is_some_and(|sig_bytes| hmac::verify(&key, &signed_content, &sig_bytes).is_ok())
        });
        if !verified {
            return Err(McpWebhookError::Unauthorized(
                "invalid webhook-signature HMAC".into(),
            ));
        }

        let payload: Value = serde_json::from_slice(raw_body)
            .map_err(|e| McpWebhookError::BadRequest(format!("invalid webhook JSON: {e}")))?;

        if payload
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|m| {
                classify_mcp_event_notification(m) == Some(McpEventNotificationKind::Terminated)
            })
        {
            self.abort_worker(sub_id);
            self.update_status(
                sub_id,
                McpEventSubscriptionOp::ServerTerminated,
                Some("terminated by webhook notification".to_string()),
                false,
            );
            return Ok(McpWebhookIngestResult {
                subscription_id: sub_id.to_string(),
                received: 0,
                delivered: 0,
                deduped: 0,
                terminated: true,
            });
        }

        let truncated = payload
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut occurrences = Vec::new();
        if let Some(arr) = payload.get("events").and_then(Value::as_array) {
            for item in arr {
                if let Some(occ) = parse_mcp_event_occurrence(item) {
                    occurrences.push(occ);
                }
            }
        } else if let Some(occ) = parse_mcp_event_occurrence(&payload) {
            occurrences.push(occ);
        } else if let Some(params) = payload.get("params") {
            if let Some(occ) = parse_mcp_event_occurrence(params) {
                occurrences.push(occ);
            }
        }

        let mut delivered = 0usize;
        let mut deduped = 0usize;
        for occ in &occurrences {
            match self.deliver_event_occurrence(rt, sub_id, occ, truncated) {
                Ok(true) => delivered += 1,
                Ok(false) => deduped += 1,
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][mcp-events] webhook delivery failed ({sub_id}): {err}"
                    );
                    return Err(McpWebhookError::BadRequest(err));
                }
            }
        }
        if let Some(cursor) = payload
            .get("cursor")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        {
            self.update_cursor_and_truncated(sub_id, Some(cursor), Some(truncated));
        }

        Ok(McpWebhookIngestResult {
            subscription_id: sub_id.to_string(),
            received: occurrences.len(),
            delivered,
            deduped,
            terminated: false,
        })
    }

    fn spawn_worker(self: &Arc<Self>, rt: &Arc<KernelRuntime>, sub_id: String) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let delivery_mode = {
            let st = self.lock_state();
            let Some(sub) = st.subscriptions.get(&sub_id) else {
                return;
            };
            if !sub.status.should_restore_on_boot() {
                return;
            }
            sub.delivery_mode
        };

        let mgr = Arc::clone(self);
        let rt_clone = Arc::clone(rt);
        let id_clone = sub_id.clone();
        let handle = tokio::spawn(async move {
            match delivery_mode {
                McpEventDeliveryMode::Push => mgr.run_push_worker(rt_clone, id_clone).await,
                McpEventDeliveryMode::Poll => mgr.run_poll_worker(rt_clone, id_clone).await,
                McpEventDeliveryMode::Webhook => {
                    mgr.run_webhook_renew_worker(rt_clone, id_clone).await
                }
            }
        });

        if let Some(prev) = self.lock_state().workers.insert(sub_id, handle) {
            prev.abort();
        }
    }

    async fn run_push_worker(self: Arc<Self>, rt: Arc<KernelRuntime>, sub_id: String) {
        let mut attempt: u32 = 0;
        loop {
            if rt.is_restarting_freeze() {
                return;
            }
            let sub = {
                let st = self.lock_state();
                match st.subscriptions.get(&sub_id).cloned() {
                    Some(s) if s.status.should_restore_on_boot() => s,
                    _ => return,
                }
            };

            let stream_res = tokio::time::timeout(
                STREAM_ACTIVATION_TIMEOUT,
                rt.mcp_manager.open_event_stream(
                    sub.workspace_cwd.as_deref(),
                    &sub.server,
                    &sub.event_name,
                    &sub.arguments,
                    sub.cursor.as_deref(),
                ),
            )
            .await;

            let mut stream = match stream_res {
                Ok(Ok(s)) => s,
                Ok(Err(err)) => {
                    attempt = attempt.saturating_add(1);
                    self.update_status(
                        &sub_id,
                        McpEventSubscriptionOp::TransientFailure,
                        Some(err),
                        false,
                    );
                    tokio::time::sleep(Duration::from_millis(
                        resolve_mcp_event_reconnect_backoff_ms(attempt),
                    ))
                    .await;
                    continue;
                }
                Err(_) => {
                    attempt = attempt.saturating_add(1);
                    self.update_status(
                        &sub_id,
                        McpEventSubscriptionOp::TransientFailure,
                        Some("events/stream open timed out".to_string()),
                        false,
                    );
                    tokio::time::sleep(Duration::from_millis(
                        resolve_mcp_event_reconnect_backoff_ms(attempt),
                    ))
                    .await;
                    continue;
                }
            };

            let mut heartbeat_timeout = Duration::from_secs(180);
            let mut active_seen = false;
            let mut truncated_pending = false;
            let mut server_terminated = false;

            loop {
                let wait_dur = if active_seen {
                    heartbeat_timeout
                } else {
                    STREAM_ACTIVATION_TIMEOUT
                };
                match tokio::time::timeout(wait_dur, stream.recv()).await {
                    Ok(Some(notif)) => {
                        match classify_mcp_event_notification(&notif.method) {
                            Some(McpEventNotificationKind::Active) => {
                                active_seen = true;
                                attempt = 0;
                                if let Some(hb_ms) = notif
                                    .params
                                    .get("heartbeatMs")
                                    .or_else(|| notif.params.get("heartbeat_ms"))
                                    .and_then(Value::as_u64)
                                {
                                    heartbeat_timeout =
                                        Duration::from_millis((hb_ms.saturating_mul(3)).max(15_000));
                                }
                                let cursor = notif
                                    .params
                                    .get("cursor")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string);
                                let truncated = notif
                                    .params
                                    .get("truncated")
                                    .and_then(Value::as_bool);
                                truncated_pending = truncated.unwrap_or(false);
                                self.update_cursor_and_truncated(&sub_id, cursor, truncated);
                                self.update_status(
                                    &sub_id,
                                    McpEventSubscriptionOp::Activated,
                                    None,
                                    true,
                                );
                            }
                            Some(McpEventNotificationKind::Event) => {
                                if let Some(occ) = parse_mcp_event_occurrence(&notif.params) {
                                    let trunc = truncated_pending;
                                    truncated_pending = false;
                                    if let Err(err) =
                                        self.deliver_event_occurrence(&rt, &sub_id, &occ, trunc)
                                    {
                                        eprintln!(
                                            "[ha-runtime][mcp-events] push deliver error ({sub_id}): {err}"
                                        );
                                    }
                                }
                            }
                            Some(McpEventNotificationKind::Heartbeat) => {
                                let cursor = notif
                                    .params
                                    .get("cursor")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string);
                                self.update_cursor_and_truncated(&sub_id, cursor, None);
                            }
                            Some(McpEventNotificationKind::Terminated) => {
                                let reason = notif
                                    .params
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .unwrap_or("terminated by MCP server")
                                    .to_string();
                                self.update_status(
                                    &sub_id,
                                    McpEventSubscriptionOp::ServerTerminated,
                                    Some(reason),
                                    false,
                                );
                                server_terminated = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        self.update_status(
                            &sub_id,
                            McpEventSubscriptionOp::TransientFailure,
                            Some("events/stream heartbeat timeout".to_string()),
                            false,
                        );
                        break;
                    }
                }
            }

            if server_terminated {
                return;
            }
            attempt = attempt.saturating_add(1);
            self.update_status(
                &sub_id,
                McpEventSubscriptionOp::TransientFailure,
                Some("events/stream closed; reconnecting".to_string()),
                false,
            );
            tokio::time::sleep(Duration::from_millis(
                resolve_mcp_event_reconnect_backoff_ms(attempt),
            ))
            .await;
        }
    }

    async fn run_poll_worker(self: Arc<Self>, rt: Arc<KernelRuntime>, sub_id: String) {
        let mut attempt: u32 = 0;
        loop {
            if rt.is_restarting_freeze() {
                return;
            }
            let sub = {
                let st = self.lock_state();
                match st.subscriptions.get(&sub_id).cloned() {
                    Some(s) if s.status.should_restore_on_boot() => s,
                    _ => return,
                }
            };
            match rt
                .mcp_manager
                .poll_events(
                    sub.workspace_cwd.as_deref(),
                    &sub.server,
                    &sub.event_name,
                    &sub.arguments,
                    sub.cursor.as_deref(),
                )
                .await
            {
                Ok(res) => {
                    attempt = 0;
                    self.update_status(&sub_id, McpEventSubscriptionOp::Activated, None, true);
                    for (idx, occ) in res.events.iter().enumerate() {
                        let trunc = res.truncated && idx == 0;
                        if let Err(err) = self.deliver_event_occurrence(&rt, &sub_id, occ, trunc) {
                            eprintln!(
                                "[ha-runtime][mcp-events] poll deliver error ({sub_id}): {err}"
                            );
                        }
                    }
                    self.update_cursor_and_truncated(
                        &sub_id,
                        res.cursor,
                        if res.truncated { Some(true) } else { None },
                    );
                    let wait_ms =
                        clamp_mcp_event_poll_interval_ms(res.next_poll_ms.or(sub.poll_interval_ms));
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
                Err(err) => {
                    attempt = attempt.saturating_add(1);
                    self.update_status(
                        &sub_id,
                        McpEventSubscriptionOp::TransientFailure,
                        Some(err),
                        false,
                    );
                    tokio::time::sleep(Duration::from_millis(
                        resolve_mcp_event_reconnect_backoff_ms(attempt),
                    ))
                    .await;
                }
            }
        }
    }

    async fn run_webhook_renew_worker(self: Arc<Self>, rt: Arc<KernelRuntime>, sub_id: String) {
        let mut attempt: u32 = 0;
        loop {
            if rt.is_restarting_freeze() {
                return;
            }
            let sub = {
                let st = self.lock_state();
                match st.subscriptions.get(&sub_id).cloned() {
                    Some(s) if s.status.should_restore_on_boot() => s,
                    _ => return,
                }
            };
            let sleep_dur =
                compute_webhook_refresh_sleep(sub.refresh_before.as_deref(), sub.ttl_ms);
            tokio::time::sleep(sleep_dur).await;

            let sub = {
                let st = self.lock_state();
                match st.subscriptions.get(&sub_id).cloned() {
                    Some(s) if s.status.should_restore_on_boot() => s,
                    _ => return,
                }
            };
            let (Some(cb), Some(secret)) =
                (sub.callback_url.as_deref(), sub.webhook_secret.as_deref())
            else {
                return;
            };
            match rt
                .mcp_manager
                .subscribe_webhook(
                    sub.workspace_cwd.as_deref(),
                    &sub.server,
                    &sub.event_name,
                    &sub.arguments,
                    cb,
                    secret,
                    sub.ttl_ms,
                )
                .await
            {
                Ok(res) => {
                    attempt = 0;
                    let snap = {
                        let mut st = self.lock_state();
                        if let Some(cur) = st.subscriptions.get_mut(&sub_id) {
                            cur.refresh_before = res.refresh_before;
                            if let Some(c) = res.cursor {
                                cur.cursor = Some(c);
                            }
                            if let Some(ttl) = res.ttl_ms {
                                cur.ttl_ms = Some(ttl);
                            }
                            if let Err(err) = ha_operators::mcp_op::apply_mcp_event_subscription_transition(
                                &mut cur.status,
                                ha_operators::mcp_op::McpEventSubscriptionOp::Activated,
                            ) {
                                eprintln!("[ha-runtime][mcp] activate subscription transition skipped: {err}");
                            }
                            cur.last_error = None;
                            cur.updated_at = now_rfc3339();
                        }
                        Self::snapshot_all_locked(&st)
                    };
                    self.persist_snapshot(snap);
                }
                Err(err) => {
                    attempt = attempt.saturating_add(1);
                    self.update_status(
                        &sub_id,
                        McpEventSubscriptionOp::TransientFailure,
                        Some(format!("webhook renewal failed: {err}")),
                        false,
                    );
                    tokio::time::sleep(Duration::from_millis(
                        resolve_mcp_event_reconnect_backoff_ms(attempt),
                    ))
                    .await;
                }
            }
        }
    }
}
