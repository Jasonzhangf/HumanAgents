//! Shared, domain-agnostic Chip library for Agent Context Assembly, Model Protocol Codecs,
//! and Inference Turn Orchestration.
//!
//! Built directly on public AppSDK primitives (`pipeline_runtime`, `appsdk-chip-compiler`,
//! `appsdk-table-engine`) with zero HumanAgent-specific domain types or runtime coupling.
//!
//! Port-name mismatches fail at compile time:
//! ```compile_fail
//! use appsdk_chip_compiler::compile_chips;
//! use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
//!
//! fn a(_: &(), x: u32) -> Result<u32, String> { Ok(x + 1) }
//! fn b(_: &(), x: u32) -> Result<u64, String> { Ok(u64::from(x)) }
//!
//! #[compile_chips(typed)]
//! fn mismatched_port_chain() -> impl CompositeChip<(), u32, u64> {
//!     StaticChain::bind_chips(
//!         "BrokenPort",
//!         "in_u32",
//!         "out_u64",
//!         [
//!             Chip::new("StepA", "in_u32", "mid_a", Effect::Pure, a),
//!             Chip::new("StepB", "wrong_port", "out_u64", Effect::Pure, b),
//!         ],
//!     )
//! }
//! let _ = mismatched_port_chain();
//! ```
//!
//! Adjacent Rust port type mismatches also fail at compile time:
//! ```compile_fail
//! use appsdk_chip_compiler::compile_chips;
//! use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
//!
//! fn a(_: &(), x: u32) -> Result<u32, String> { Ok(x + 1) }
//! fn b(_: &(), s: String) -> Result<usize, String> { Ok(s.len()) }
//!
//! #[compile_chips(typed)]
//! fn mismatched_type_chain() -> impl CompositeChip<(), u32, usize> {
//!     StaticChain::bind_chips(
//!         "BrokenType",
//!         "in_u32",
//!         "out_len",
//!         [
//!             Chip::new("StepA", "in_u32", "mid", Effect::Pure, a),
//!             Chip::new("StepB", "mid", "out_len", Effect::Pure, b),
//!         ],
//!     )
//! }
//! let _ = mismatched_type_chain();
//! ```

pub mod catalog;
pub mod context;
#[cfg(feature = "async-driver")]
pub mod driver;
pub mod inference;
pub mod ports;
pub mod protocol;
mod table_util;

pub use catalog::{all_inference_chip_inspections, export_inference_chip_catalog_json};
#[cfg(feature = "async-driver")]
pub use driver::{
    EngineEvent, FinalDisposition, HostFuture, HostToolAuth, InferenceEngine,
    InferenceEnginePolicies, InferenceHost, TurnFinalizePlan, TurnRunConfig, TurnRunOutcome,
};
pub use ports::*;
