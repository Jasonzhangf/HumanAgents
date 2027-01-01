//! Plane 3 — Edge Gateway Sidecar: `plugin-qqbot`.
//!
//! Gateway adapter state machine (bot selection, start/stop, QR/pair-code onboarding,
//! webhook inbound ingestion, HTTP outbound delivery) with `loopback_mock` rehearsal mode.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, http_post_json_plain, is_hermetic_mode, opt_str, opt_u64, run_sidecar_server,
    BoundedRing, FnSidecarService, RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct GatewayState {
    running: bool,
    selected_bot: String,
    inbound: BoundedRing,
    outbound: BoundedRing,
}

impl Default for GatewayState {
    fn default() -> Self {
        Self {
            running: true,
            selected_bot: "default-qq-bot".to_string(),
            inbound: BoundedRing::new(64),
            outbound: BoundedRing::new(64),
        }
    }
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
    state: &Arc<Mutex<GatewayState>>,
) -> Result<Value, RpcServiceError> {
    let rehearsal_mode = ctx.rehearsal_mode.as_deref().unwrap_or("loopback_mock");

    match method {
        "channel.status" => {
            let guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            Ok(json!({
                "ok": true,
                "channel": "qqbot",
                "pluginVersion": version,
                "running": guard.running,
                "selectedBot": guard.selected_bot,
                "external_channel_rehearsal_mode": "loopback_mock",
                "activeMode": rehearsal_mode,
                "connected": guard.running,
                "inboundCount": guard.inbound.len(),
                "outboundCount": guard.outbound.len(),
            }))
        }
        "channel.bots" => {
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            if let Some(select) = opt_str(&params, "selectBot") {
                guard.selected_bot = select.to_string();
            }
            Ok(json!({
                "ok": true,
                "selectedBot": guard.selected_bot,
                "bots": [
                    { "id": guard.selected_bot, "status": if guard.running { "online" } else { "stopped" } }
                ],
            }))
        }
        "channel.start" => {
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            guard.running = true;
            if let Some(bot) = opt_str(&params, "botId") {
                guard.selected_bot = bot.to_string();
            }
            Ok(json!({ "ok": true, "running": true, "selectedBot": guard.selected_bot }))
        }
        "channel.stop" => {
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            guard.running = false;
            Ok(json!({ "ok": true, "running": false }))
        }
        "channel.pair_qr" => Ok(json!({
            "ok": true,
            "mode": rehearsal_mode,
            "qrPayload": format!("qqbot://pair?bot=default-qq-bot&mode={rehearsal_mode}"),
            "expiresInSec": 120,
        })),
        "channel.pair_code" => {
            let code = opt_str(&params, "code").unwrap_or("000000");
            Ok(json!({
                "ok": true,
                "paired": code.len() >= 4,
                "code": code,
                "mode": rehearsal_mode,
            }))
        }
        "channel.inbound" => {
            let sender = opt_str(&params, "from").unwrap_or("qq-loopback-user");
            let text = opt_str(&params, "text").unwrap_or("");
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let bot = guard.selected_bot.clone();
            let ev = guard.inbound.push_event(
                "qqbot.inbound",
                json!({ "from": sender, "text": text, "bot": bot, "raw": params }),
            );
            Ok(json!({
                "ok": true,
                "accepted": true,
                "channel": "qqbot",
                "message": ev,
                "inboundCount": guard.inbound.len(),
            }))
        }
        "channel.outbound" => {
            let target = opt_str(&params, "to").unwrap_or("qq-loopback-user");
            let text = opt_str(&params, "text").unwrap_or("");
            let base_url = opt_str(&params, "baseUrl");
            let token = opt_str(&params, "token");
            let delivered_remote = if let Some(url) = base_url {
                if is_hermetic_mode(&params, ctx) {
                    json!({ "mode": "loopback_mock", "status": 200 })
                } else {
                    let payload = json!({ "to": target, "text": text });
                    let (status, resp_body) = http_post_json_plain(url, token, &payload, opt_u64(&params, "timeoutMs").unwrap_or(5_000)).await?;
                    json!({ "mode": "http_gateway", "status": status, "body": resp_body })
                }
            } else {
                json!({ "mode": rehearsal_mode, "status": 200 })
            };
            let mut guard = state.lock().map_err(|e| RpcServiceError::internal(format!("state lock poisoned: {e}")))?;
            let ev = guard.outbound.push_event(
                "qqbot.outbound",
                json!({ "to": target, "text": text, "delivery": delivered_remote }),
            );
            Ok(json!({
                "ok": true,
                "channel": "qqbot",
                "external_channel_rehearsal_mode": "loopback_mock",
                "receipt": {
                    "deliveryId": format!("qq-out-{}", ev["seq"]),
                    "to": target,
                    "text": text,
                    "delivered": true,
                    "delivery": delivered_remote,
                },
                "outboundCount": guard.outbound.len(),
            }))
        }
        other => Err(RpcServiceError::method_not_found("plugin-qqbot", other)),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-qqbot",
        "0.1.0",
        PluginKind::EdgeGateway,
        PluginRiskTier::High,
        vec!["gateway.qqbot", "channel.inbound", "channel.outbound", "rehearsal.loopback_mock"],
        vec![
            "channel.status", "channel.inbound", "channel.outbound",
            "channel.start", "channel.stop", "channel.bots",
            "channel.pair_qr", "channel.pair_code",
        ],
    );
    let version = meta.version.clone();
    let state = Arc::new(Mutex::new(GatewayState::default()));
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        let st = Arc::clone(&state);
        Box::pin(async move { handle_method(method, params, ctx, &ver, &st).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::DrainController;

    #[tokio::test]
    async fn qqbot_state_machine_and_loopback() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("loopback_mock".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let state = Arc::new(Mutex::new(GatewayState::default()));
        handle_method("channel.stop", json!({}), &ctx, "0.1.0", &state).await.expect("stop");
        assert_eq!(handle_method("channel.status", json!({}), &ctx, "0.1.0", &state).await.unwrap()["running"].as_bool(), Some(false));
        handle_method("channel.start", json!({ "botId": "bot-2" }), &ctx, "0.1.0", &state).await.expect("start");
        let inbound = handle_method("channel.inbound", json!({ "from": "u1", "text": "hi" }), &ctx, "0.1.0", &state).await.unwrap();
        assert_eq!(inbound["accepted"].as_bool(), Some(true));
        let outbound = handle_method("channel.outbound", json!({ "to": "u1", "text": "yo" }), &ctx, "0.1.0", &state).await.unwrap();
        assert_eq!(outbound["receipt"]["delivered"].as_bool(), Some(true));
        assert_eq!(handle_method("channel.pair_code", json!({ "code": "123456" }), &ctx, "0.1.0", &state).await.unwrap()["paired"].as_bool(), Some(true));
    }
}
