//! Effectful workspace-instruction IO facade; pure context operators live under `subjects::s5_turn_context_plan::context_op`.
#[cfg(test)]
use ha_types::{CheckpointData, ConsoleAgentRole, ModelMessage, SubagentRole};
pub use crate::subjects::s5_turn_context_plan::context_op::*;
pub use crate::context_op_workspace_instructions::*;
pub use crate::context_op_browser_probe::*;

pub mod workspace_instructions {
    pub use crate::context_op_workspace_instructions::*;
}

#[cfg(test)]
mod tests;
