//! Native Rust Computer Use (`ha-cua`) library and MCP/CLI runtime.

pub mod engine;
pub mod geometry;
pub mod grants;
pub mod mcp;
pub mod platform;
pub mod tables;
pub mod types;

pub use engine::CuaEngine;
pub use platform::default_backend;
pub use types::{ConsentMode, CuaConfig, CuaError, CuaErrorCode, OpOutput, OpRequest};
