//! Unified read-only facade for the 4 native pure Rust inference chips
//! (`inference-budget-chip`, `inference-hygiene-chip`, `inference-wire-encode-chip`,
//! `inference-sse-decode-chip`), ported directly from AppSDK rev `98423b0` (pure native Rust).

pub mod budget;
pub mod hygiene;
mod native_budget;
mod native_hygiene;
mod native_sse_decode;
mod native_wire_encode;
pub mod runtime;
pub mod sse_decode;
pub mod wire_encode;

pub use runtime::{set_wasm_pool_low_power, WasmChipError};
