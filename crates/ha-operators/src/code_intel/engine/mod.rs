//! Implements repository search, symbol analysis, call tracing, and value-flow queries.
//! Re-exports the index command entry; symbols and calls_flow provide analysis helpers.
//! Stays within source analysis and filesystem access, independent of the runtime.
mod calls_flow;
mod index;
mod symbols;

#[allow(unused_imports)]
pub use index::*;
