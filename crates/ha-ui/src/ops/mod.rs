//! Tier-0 Shared Base Operators (`O01`..`O12`) for HumanAgent UI V2 (`crates/ha-ui`).
//!
//! All Tier-1 micro-chips and Tier-2 composite surface chips MUST compose these 12 base operators
//! instead of re-implementing ad-hoc DOM string concatenation, HTTP/401 guards, SSE sequence merges,
//! selection sets, scroll anchors, or task status branches.

pub mod client_bridge_op;
pub mod context_inspection_op;
pub mod dom_signal_op;
pub mod drawer_sheet_op;
pub mod endpoint_keyring_op;
pub mod fold_selection_op;
pub mod http_op_client;
pub mod markdown_diff_op;
pub mod scroll_anchor_op;
pub mod sse_delta_sync_op;
pub mod task_fsm_gate_op;
pub mod typed_chip_pipe_op;

pub use client_bridge_op::*;
pub use context_inspection_op::*;
pub use dom_signal_op::*;
pub use drawer_sheet_op::*;
pub use endpoint_keyring_op::*;
pub use fold_selection_op::*;
pub use http_op_client::*;
pub use markdown_diff_op::*;
pub use scroll_anchor_op::*;
pub use sse_delta_sync_op::*;
pub use task_fsm_gate_op::*;
pub use typed_chip_pipe_op::*;
