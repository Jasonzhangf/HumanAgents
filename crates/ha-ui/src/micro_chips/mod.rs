//! Tier-1 Shared Micro-Chips (`MC01`..`MC13`) for HumanAgent UI V2 (`crates/ha-ui`).
//!
//! Each micro-chip is built strictly on top of Tier-0 Shared Base Operators (`O01`..`O12`)
//! and reused across multiple Tier-2 Composite Surface Chips (`C1`..`C7`), eliminating
//! duplicated HTML concatenation, selection sets, status heuristics, and modal controllers.

pub mod action_bar_card;
pub mod batch_triage_list;
pub mod bento_grid_picker;
pub mod endpoint_account;
pub mod form_field_card;
pub mod mcp_picker;
pub mod pill_tab_strip;
pub mod planar_group_list;
pub mod present_deliverable;
pub mod provider_model_picker;
pub mod section_fold;
pub mod status_semantic;
pub mod task_action_strip;
pub mod tool_trace_fold;

pub use action_bar_card::*;
pub use batch_triage_list::*;
pub use bento_grid_picker::*;
pub use endpoint_account::*;
pub use form_field_card::*;
pub use mcp_picker::*;
pub use pill_tab_strip::*;
pub use planar_group_list::*;
pub use present_deliverable::*;
pub use provider_model_picker::*;
pub use section_fold::*;
pub use status_semantic::*;
pub use task_action_strip::*;
pub use tool_trace_fold::*;
