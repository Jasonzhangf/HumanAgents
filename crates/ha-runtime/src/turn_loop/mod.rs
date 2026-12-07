//! Owns execution of an admitted task from lease acquisition through turn finalization.
//! `run_task` composes `context`, `stream`, `tool_exec`, and `finalize`.
//! Coordinates model and tool effects through operators and journal storage;
//! queue admission remains in `task_lifecycle` and protocol codecs in `ha-operators`.
use crate::KernelRuntime;
use ha_config::{default_allowed_tools, role_system_prompt};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{task_acquire_lease_op, task_close_op};
use ha_operators::tool_ops::{
    core_tool_definitions_for_role, parse_shell_tool_call, run_tool_operator, ToolContext,
};
use ha_types::TaskSnapshot;
use ha_types::{
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, MessageRole, ModelEvent,
    ModelMessage, ModelRequest, ModelUsage, ToolCall, ToolDefinition, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

mod context;
mod finalize;
mod stream;
mod tool_exec;

pub use context::AgentDebugContextProjection;

impl KernelRuntime {
    pub(crate) async fn run_task(self: &Arc<Self>, task_id: &str) {
        let (abort_tx, mut abort_rx) = watch::channel(false);
        let snap = {
            let mut st = self.write_state();
            st.abort_txs.insert(task_id.to_string(), abort_tx);
            match st.tasks.get(task_id).cloned() {
                Some(s) => s,
                None => return,
            }
        };

        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.into());
        if let Ok(leased) =
            task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false)
        {
            self.write_state().tasks.insert(task_id.to_string(), leased);
        }
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.started", {
                let mut m = BTreeMap::new();
                m.insert("holder".into(), Value::String(holder.clone()));
                m
            });
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update("task.started", json!({ "taskId": task_id }));

        let _ = self.store.ensure_hierarchical_checkpoint_index(
            task_id,
            0,
            self.config.context_window_tokens,
        );

        let ws_root = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        let live_turn_out = if self.config.provider_mode == "fake" {
            self.run_fake_turn(task_id, &snap, &holder);
            None
        } else {
            match self
                .run_live_turn(task_id, &snap, &holder, &ws_root, &mut abort_rx)
                .await
            {
                Ok(ctx) => Some(ctx),
                Err(()) => return,
            }
        };
        self.finalize_turn(task_id, live_turn_out);
    }
}
