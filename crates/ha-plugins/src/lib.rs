//! Standalone plugin bundle (`crates/ha-plugins`) hosting external CLI inference backends
//! (`agy_backend`, `pi_backend`, shared `ext_cli_common`), peripheral edge gateways (`qqbot`),
//! hot-load override engine (`hot_override`), and scheduled patrol jobs (`patrol_jobs`).
//!
//! Extracted out of `ha-runtime` core so `ha-runtime` stays lean and free of concrete third-party
//! bot/CLI/peripheral implementations.

pub mod agy_backend;
pub mod ext_cli_common;
pub mod hot_override;
pub mod patrol_jobs;
pub mod pi_backend;
pub mod qqbot;

use ha_runtime::KernelRuntime;
use std::sync::Arc;

/// Mounts the default external execution backends (`agy`, `pi`), edge gateway (`qqbot`),
/// hot-load override engine (`hot_override`), and patrol jobs manager (`patrol_jobs`) onto `runtime`.
pub fn install_default_plugins(runtime: &KernelRuntime) {
    runtime.register_execution_backend(Arc::new(agy_backend::AgyCliBackendPlugin));
    runtime.register_execution_backend(Arc::new(pi_backend::PiCliBackendPlugin));
    runtime.register_edge_gateway_plugin(Arc::new(qqbot::QqbotEdgeGatewayPlugin));
    runtime.register_hot_override_plugin(Arc::new(hot_override::DefaultHotOverridePlugin));
    runtime.register_patrol_plugin(Arc::new(patrol_jobs::DefaultPatrolPlugin));
}
