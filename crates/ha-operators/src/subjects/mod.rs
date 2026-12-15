//! First-class Subject operators composed as typed `CompositeChip`s.
//!
//! All 28 Subject chips are validated at compile time by
//! `#[appsdk_chip_compiler::compile_chips(typed)]` and `pipeline_runtime::ontology::StaticChain`.
//!
//! A disconnected or mismatched port name fails to compile:
//! ```compile_fail
//! use appsdk_chip_compiler::compile_chips;
//! use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
//!
//! fn step_a(_: &(), x: u32) -> Result<u32, String> { Ok(x + 1) }
//! fn step_b(_: &(), x: u32) -> Result<u64, String> { Ok(u64::from(x)) }
//!
//! #[compile_chips(typed)]
//! fn broken_port_wiring() -> impl CompositeChip<(), u32, u64> {
//!     StaticChain::bind_chips(
//!         "BrokenPort",
//!         "in_u32",
//!         "out_u64",
//!         [
//!             Chip::new("StepA", "in_u32", "mid_a", Effect::Pure, step_a),
//!             Chip::new("StepB", "wrong_mid", "out_u64", Effect::Pure, step_b),
//!         ],
//!     )
//! }
//! let _ = broken_port_wiring();
//! ```
//!
//! An adjacent Rust output/input type mismatch also fails to compile:
//! ```compile_fail
//! use appsdk_chip_compiler::compile_chips;
//! use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
//!
//! fn step_a(_: &(), x: u32) -> Result<u32, String> { Ok(x + 1) }
//! fn step_b(_: &(), s: String) -> Result<usize, String> { Ok(s.len()) }
//!
//! #[compile_chips(typed)]
//! fn broken_type_wiring() -> impl CompositeChip<(), u32, usize> {
//!     StaticChain::bind_chips(
//!         "BrokenType",
//!         "in_u32",
//!         "out_len",
//!         [
//!             Chip::new("StepA", "in_u32", "mid", Effect::Pure, step_a),
//!             Chip::new("StepB", "mid", "out_len", Effect::Pure, step_b),
//!         ],
//!     )
//! }
//! let _ = broken_type_wiring();
//! ```
pub mod s1_governance;
pub mod s2_archive;
pub mod s3_commitment;
pub mod s4_execution;
pub mod s5_turn_verification;
pub mod s6_escalation_intake;
pub mod s7_patrol_telemetry;
pub mod s8_knowledge_design;
pub mod s9_edge_channels;
pub mod s10_provider_routing;
pub mod s11_projection;
