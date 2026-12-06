use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{task_close_op, task_handoff_op, TaskCreateInput};
use ha_types::{
    CompressedCheckpoint, FileChangeRecord, TaskSnapshot, TaskStage, ToolCall,
    DEFAULT_CEO_AGENT_KEY,
};
use serde_json::json;
use std::sync::Arc;

mod close_turn;
mod create;
mod mutate;

impl KernelRuntime {
    pub(super) async fn handle_task_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
    ) -> Option<ha_types::ToolResult> {
        match call.name.as_str() {
            "task.create" => {
                self.handle_task_create_tool(task_id, snap, holder, call, turn_file_changes)
                    .await
            }
            "task.inspect" | "task.handoff" | "task.resume" | "task.update" | "plan.update" => {
                self.handle_task_mutate_tool(task_id, snap, holder, call, turn_file_changes)
                    .await
            }
            "task.close" | "turn.end" => {
                self.handle_task_close_turn_tool(task_id, snap, holder, call, turn_file_changes)
                    .await
            }
            _ => None,
        }
    }
}
