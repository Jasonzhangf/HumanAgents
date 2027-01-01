// @chip:circuit-pure
//! L0 domain-agnostic atomic pure chips and reusable step primitives.
//!
//! Every L0 primitive is pure zero-I/O, uses `pipeline_runtime::operators::*` and
//! `appsdk_table_engine`, locks hot wire sizes with compile-time assertions (`<= 64` bytes),
//! and is shared across `>= 2` L1/L2 circuits.

pub mod collection_fold;
pub mod compat_gate;
pub mod context_budget;
pub mod fsm_transition;
pub mod guard_circuit;
pub mod permission_gate;
pub mod scope_identity;

pub use collection_fold::*;
pub use compat_gate::*;
pub use context_budget::*;
pub use fsm_transition::*;
pub use guard_circuit::*;
pub use permission_gate::*;
pub use scope_identity::*;
