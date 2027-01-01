//! Plane 2 — Execution Backend Sidecar: `plugin-agy`.
//!
//! Thin declarative descriptor over `plugin_common::handle_cli_backend_method`.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, handle_cli_backend_method, run_sidecar_server, CliBackendSpec, FnSidecarService,
    SidecarTransportConfig,
};

const AGY_SPEC: CliBackendSpec = CliBackendSpec {
    backend_id: "agy",
    plugin_id: "plugin-agy",
    env_bin_override: "HA_AGY_BIN",
    binary_name: "agy",
    prompt_flag: "--prompt",
    supports_capabilities: true,
    supports_clear_session: true,
    supports_native_flag: true,
    models: &["agy-default", "gemini-2.5-pro", "gemini-2.5-flash"],
};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-agy",
        "0.1.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        vec!["backend.agy", "backend.complete", "backend.stream_step", "backend.capabilities"],
        vec!["backend.complete", "backend.stream_step", "backend.status", "backend.capabilities", "backend.clear_session"],
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_cli_backend_method(&AGY_SPEC, method, params, ctx, &ver).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::{DrainController, SidecarCallContext};
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn agy_status_capabilities_prompt_mode_and_complete() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let status = handle_cli_backend_method(&AGY_SPEC, "backend.status", json!({ "promptMode": "native" }), &ctx, "0.2.0")
            .await
            .expect("status");
        assert_eq!(status["promptMode"].as_str(), Some("native"));

        let caps = handle_cli_backend_method(&AGY_SPEC, "backend.capabilities", json!({}), &ctx, "0.2.0")
            .await
            .expect("caps");
        assert_eq!(caps["toolBridge"].as_bool(), Some(true));

        let done = handle_cli_backend_method(
            &AGY_SPEC,
            "backend.complete",
            json!({ "prompt": "ping", "sessionId": "s-1", "promptMode": "native" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("complete");
        assert_eq!(done["text"].as_str(), Some("[agy:0.2.0:native] ping"));
        assert!(!done["events"].as_array().unwrap().is_empty());
    }
}
