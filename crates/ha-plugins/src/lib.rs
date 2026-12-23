//! Standalone plugin bundle (`crates/ha-plugins`) hosting external CLI inference backends
//! (`agy_backend`, `pi_backend`, shared `ext_cli_common`) and peripheral edge gateways (`qqbot`).
//!
//! Extracted out of `ha-runtime` core so `ha-runtime` stays lean and free of concrete third-party
//! bot/CLI process implementations.

pub mod agy_backend;
pub mod ext_cli_common;
pub mod pi_backend;
pub mod qqbot;

use ha_runtime::KernelRuntime;
use std::sync::Arc;

/// Mounts the default external CLI backends (`agy`, `pi`) and edge gateway (`qqbot`) onto `runtime`.
pub fn install_default_plugins(runtime: &KernelRuntime) {
    runtime.register_cli_backend_plugin(Arc::new(agy_backend::AgyCliBackendPlugin));
    runtime.register_cli_backend_plugin(Arc::new(pi_backend::PiCliBackendPlugin));
    runtime.register_edge_gateway_plugin(Arc::new(qqbot::QqbotEdgeGatewayPlugin));
}
