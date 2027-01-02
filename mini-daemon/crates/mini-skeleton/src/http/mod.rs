//! HTTP & SSE gateway module for `mini-skeleton`.

pub mod cluster_ota_handlers;
pub mod compat_routes;
pub mod cua_mcp_routes;
pub mod handlers_core;
pub mod handlers_parity;
pub mod handlers_plugins;
pub mod legacy_compat;
pub mod op_query;
pub(crate) mod op_dispatch_table;
pub(crate) mod op_kernel_handlers;
pub(crate) mod op_query_helpers;
pub(crate) mod provider_toml;
pub mod router;
pub mod sse;

pub use router::build_app_router;
pub use sse::SseBroadcaster;
