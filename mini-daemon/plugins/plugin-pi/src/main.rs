//! Plane 2 — Execution Backend Sidecar: `plugin-pi`.
//!
//! Thin declarative descriptor over `plugin_common::handle_cli_backend_method`.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, handle_cli_backend_method, run_sidecar_server, CliBackendSpec, FnSidecarService,
    SidecarTransportConfig,
};

const PI_SPEC: CliBackendSpec = CliBackendSpec {
    backend_id: "pi",
    plugin_id: "plugin-pi",
    env_bin_override: "HA_PI_BIN",
    binary_name: "pi",
    prompt_flag: "--print",
    supports_capabilities: false,
    supports_clear_session: false,
    supports_native_flag: false,
    models: &["pi-default"],
};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-pi",
        "0.1.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        vec!["backend.pi", "backend.complete", "backend.stream_step"],
        vec!["backend.complete", "backend.stream_step", "backend.status"],
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_cli_backend_method(&PI_SPEC, method, params, ctx, &ver).await })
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
    async fn pi_stream_step_and_complete() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let s0 = handle_cli_backend_method(&PI_SPEC, "backend.stream_step", json!({ "prompt": "alpha beta", "step": 0 }), &ctx, "0.1.0")
            .await
            .expect("step 0");
        assert_eq!(s0["delta"].as_str(), Some("alpha"));
        assert_eq!(s0["done"].as_bool(), Some(false));

        let c = handle_cli_backend_method(&PI_SPEC, "backend.complete", json!({ "prompt": "hello pi" }), &ctx, "0.1.0")
            .await
            .expect("complete");
        assert_eq!(c["text"].as_str(), Some("[pi:0.1.0:humanagent] hello pi"));
    }
}
