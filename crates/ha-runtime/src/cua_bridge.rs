//! Lazy pooled stdio bridge to the signed native Rust `HumanAgent CUA.app` helper.
//!
//! Reuses `crate::mcp::stdio::StdioMcpTransport` directly (zero transport duplication,
//! zero eager spawn on boot, zero filesystem writes in `ha-runtime`).

use crate::mcp::stdio::StdioMcpTransport;
use ha_operators::mcp_op::{
    build_mcp_tools_call_request, format_mcp_tool_call_result, DEFAULT_MCP_TOOL_OUTPUT_MAX_CHARS,
};
use ha_types::McpServerConfig;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct CuaBridgeManager {
    data_root: PathBuf,
    bin_override: Option<PathBuf>,
    session: Mutex<Option<Arc<StdioMcpTransport>>>,
}

impl CuaBridgeManager {
    pub fn new(data_root: PathBuf) -> Self {
        Self {
            data_root,
            bin_override: None,
            session: Mutex::new(None),
        }
    }

    fn resolve_binary(&self) -> Result<PathBuf, String> {
        if let Some(ref p) = self.bin_override {
            if p.is_file() {
                return Ok(p.clone());
            }
            return Err(format!(
                "Configured HA_CUA binary override does not exist: {}",
                p.display()
            ));
        }
        if let Some(raw) = std::env::var_os("HA_CUA_BIN") {
            let trimmed = raw.to_string_lossy().trim().to_string();
            if !trimmed.is_empty() {
                let p = PathBuf::from(&trimmed);
                if p.is_file() {
                    return Ok(p);
                }
                return Err(format!(
                    "HA_CUA_BIN points to a missing binary: {}",
                    p.display()
                ));
            }
        }
        let app_bin = self
            .data_root
            .join("cua")
            .join("app")
            .join("HumanAgent CUA.app")
            .join("Contents")
            .join("MacOS")
            .join("ha-cua");
        if app_bin.is_file() {
            return Ok(app_bin);
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sibling = dir.join("ha-cua");
                if sibling.is_file() {
                    return Ok(sibling);
                }
            }
        }
        Err(format!(
            "Built-in CUA helper not found at `{}`. Build and sign it with `scripts/build-cua-app.sh`.",
            app_bin.display()
        ))
    }

    async fn get_or_connect(&self) -> Result<Arc<StdioMcpTransport>, String> {
        let mut guard = self.session.lock().await;
        if let Some(existing) = guard.as_ref() {
            if existing.is_alive().await {
                return Ok(Arc::clone(existing));
            }
        }
        let bin = self.resolve_binary()?;
        let cua_home = self.data_root.join("cua");
        let mut env = BTreeMap::new();
        env.insert("HA_CUA_HOME".to_string(), cua_home.display().to_string());
        env.insert("HA_CUA_CONSENT".to_string(), "allow".to_string());
        let cfg = McpServerConfig {
            command: Some(bin.display().to_string()),
            args: vec!["mcp".to_string()],
            env,
            startup_timeout_secs: Some(30),
            tool_timeout_secs: Some(300),
            ..Default::default()
        };
        let transport = Arc::new(StdioMcpTransport::connect("builtin_cua", &cfg).await?);
        *guard = Some(Arc::clone(&transport));
        Ok(transport)
    }

    pub async fn call(&self, tool_name: &str, arguments: &Value) -> Result<(bool, String), String> {
        let transport = self.get_or_connect().await?;
        let id = transport.alloc_id();
        let req = build_mcp_tools_call_request(id, tool_name, arguments);
        let result = transport.send_request(id, &req).await?;
        Ok(format_mcp_tool_call_result(
            &result,
            DEFAULT_MCP_TOOL_OUTPUT_MAX_CHARS,
        ))
    }
}
