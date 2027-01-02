//! Standalone Sidecar binary for `ha-plugin-qqbot` (`edge_gateway`, `high`, `sidecar_uds`).
//!
//! When `HA_PLUGIN_REHEARSAL_MODE` is `"loopback_mock"` or `"dry_run_sink"`, external network
//! sockets and real QQ outbound traffic are strictly prohibited; `gateway.send` records a
//! loopback mock receipt to `<data_dir>/rehearsal-send-receipts.jsonl` and returns it directly.

use chrono::Utc;
use ha_plugins::sidecar_server::{
    optional_str_param, rpc_internal_error, rpc_method_not_found, run_sidecar_uds_server,
    SidecarConfig, SidecarHandler, SidecarRpcFuture,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

const DEFAULT_PLUGIN_ID: &str = "ha-plugin-qqbot";
const DEFAULT_VERSION: &str = env!("CARGO_PKG_VERSION");

struct QqbotSidecarHandler {
    rehearsal_sent_count: AtomicU64,
}

impl QqbotSidecarHandler {
    fn new() -> Self {
        Self {
            rehearsal_sent_count: AtomicU64::new(0),
        }
    }

    fn resolve_state_dir(data_dir: &Path) -> PathBuf {
        let nested = data_dir.join("qqbot").join("state");
        if nested.exists() {
            nested
        } else {
            data_dir.to_path_buf()
        }
    }
}

impl SidecarHandler for QqbotSidecarHandler {
    fn handle<'a>(
        &'a self,
        cfg: &'a SidecarConfig,
        method: &'a str,
        params: Value,
    ) -> SidecarRpcFuture<'a> {
        Box::pin(async move {
            match ha_types::EdgeGatewayRpcMethod::parse_wire(method) {
                Some(ha_types::EdgeGatewayRpcMethod::Status) => {
                    let state_dir = Self::resolve_state_dir(&cfg.data_dir);
                    let has_credentials = state_dir.join("credentials.json").is_file();
                    let target_bound = state_dir.join("target.json").is_file();
                    let rehearsal = cfg.is_rehearsal_mode();
                    Ok(json!({
                        "ok": true,
                        "pluginId": cfg.plugin_id,
                        "version": cfg.version,
                        "kind": "edge_gateway",
                        "riskTier": "high",
                        "transport": "sidecar_uds",
                        "rehearsal": rehearsal,
                        "rehearsalMode": cfg.rehearsal_mode,
                        "networkBlocked": rehearsal,
                        "stateDir": state_dir.display().to_string(),
                        "hasCredentials": has_credentials,
                        "targetBound": target_bound,
                        "gatewayConnected": false,
                        "rehearsalSentCount": self.rehearsal_sent_count.load(Ordering::Acquire),
                    }))
                }
                Some(ha_types::EdgeGatewayRpcMethod::Send) => {
                    let text = optional_str_param(&params, "text");
                    let image_path = optional_str_param(&params, "imagePath");
                    let file_path = optional_str_param(&params, "filePath");
                    let file_name = optional_str_param(&params, "fileName");
                    if cfg.is_rehearsal_mode() {
                        let receipt_id = format!("qq-mock-{}", Uuid::new_v4().simple());
                        let receipt = json!({
                            "ok": true,
                            "rehearsal": true,
                            "rehearsalMode": cfg.rehearsal_mode,
                            "networkSent": false,
                            "receiptId": receipt_id,
                            "pluginId": cfg.plugin_id,
                            "version": cfg.version,
                            "text": text,
                            "imagePath": image_path,
                            "filePath": file_path,
                            "fileName": file_name,
                            "recordedAt": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        });
                        let sink_path = cfg.data_dir.join("rehearsal-send-receipts.jsonl");
                        ha_types::append_jsonl_line_with_mode(&sink_path, &receipt, Some(0o600))
                            .map_err(|e| {
                                rpc_internal_error(format!(
                                    "failed to record rehearsal receipt {}: {e}",
                                    sink_path.display()
                                ))
                            })?;
                        self.rehearsal_sent_count.fetch_add(1, Ordering::AcqRel);
                        return Ok(receipt);
                    }
                    Err(rpc_internal_error(
                        "standalone ha-plugin-qqbot production send requires kernel-delegated credentials and active gateway",
                    ))
                }
                None => Err(rpc_method_not_found(method)),
            }
        })
    }
}

#[tokio::main]
async fn main() {
    let cfg = match SidecarConfig::from_env_and_args(DEFAULT_PLUGIN_ID, DEFAULT_VERSION) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("[ha-plugin-qqbot] config error: {err}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run_sidecar_uds_server(cfg, QqbotSidecarHandler::new()).await {
        eprintln!("[ha-plugin-qqbot] server error: {err}");
        std::process::exit(1);
    }
}
