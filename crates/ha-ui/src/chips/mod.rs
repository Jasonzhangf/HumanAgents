//! Tier-2 Composite High-Level Surface Chips (`C1`..`C7`) for HumanAgent UI V2 (`crates/ha-ui`).
//!
//! Built strictly by composing Tier-1 Shared Micro-Chips (`MC01`..`MC10`) and Tier-0 Shared Base
//! Operators (`O01`..`O12`) through compile-time port-checked `UiCircuit2` / `UiCircuit3` pipelines.

pub mod app_shell_chip;
pub mod borderless_stream_chip;
pub mod ceo_pulse_ckpt_chip;
pub mod composer_inject_chip;
pub mod dual_layer_settings_chip;
pub mod project_global_panels_chip;
pub mod space_index_chip;

pub use app_shell_chip::*;
pub use borderless_stream_chip::*;
pub use ceo_pulse_ckpt_chip::*;
pub use composer_inject_chip::*;
pub use dual_layer_settings_chip::*;
pub use project_global_panels_chip::*;
pub use space_index_chip::*;

#[cfg(test)]
mod z3h_zero_branch_whitebox;
