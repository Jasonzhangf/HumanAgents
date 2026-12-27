// @evolution:slow-bedrock
use std::sync::Arc;
use super::*;

impl KernelRuntime {
    pub(crate) fn execute_turn_output_for_plugin(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) {
        self.execute_turn_output(snap, holder, effect, text, process, changes);
    }

    pub(super) fn execute_turn_output(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) {
        use crate::review_gate::TurnFailureAuthority::{Checkpoint, Running};
        use ha_operators::fsm::object_coupling_table::OutputEffect::*;
        let id = &snap.task_id;
        if effect == RecordOnly {
            return;
        }
        let authorized = match self.turn_return_snapshot(id, snap) {
            Ok(current) => current,
            Err(err) => {
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": id, "reason": "stale_turn", "message": err.to_string()
                    }),
                );
                return;
            }
        };
        let report = |authority, code: &str, message: &str| {
            let detail = match self.record_authorized_failure(authority, code, message) {
                Ok(true) => message.to_owned(),
                Ok(false) => format!("{message}。原轮次已结束，保留当前状态。"),
                Err(err) => format!("{message}。无法登记原轮次失败，原因是 {err}"),
            };
            self.broadcast_update(
                "task.state_anomaly",
                json!({
                    "taskId": id, "reason": code, "message": detail,
                }),
            );
        };
        let summary: String = text.chars().take(240).collect();
        let close_actor = match effect {
            ReturnToCreator => {
                if let Err(err) = self.finish_delegated_turn(
                    &authorized,
                    holder,
                    &summary,
                    text,
                    process,
                    changes,
                ) {
                    report(Running(&authorized), "turn.return_failed", &err);
                }
                return;
            }
            RequireExit { .. } => {
                report(
                    Running(&authorized),
                    "missing_exit_contract",
                    "输出缺少执行权接收方。",
                );
                return;
            }
            CloseAsHolder => Some(holder),
            CloseAsCoordinator => Some("admin"),
            RecordOnly | WaitForDelegations { .. } | DisplayShared | WaitForTimer => None,
        };
        let admission = close_actor
            .map(|_| {
                self.admit_task_close(
                    &authorized,
                    true,
                    "succeeded",
                    authorized.delivery_outcome,
                    !changes.is_empty(),
                )
            })
            .transpose();
        let outcome = if admission.is_ok() {
            "succeeded"
        } else {
            "failed"
        };
        let result = self
            .store
            .with_task_journal(id, |journal| {
                commit_checkpoint(
                    journal,
                    id,
                    CommitCheckpointInput {
                        outcome: outcome.into(),
                        summary: summary.clone(),
                        turn_count: authorized.turn_count,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(authorized.title.clone()),
                            process: Some(process.into()),
                            result: Some(text.into()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: changes.to_vec(),
                        }),
                        recovery_state: None,
                    },
                )?;
                journal
                    .rebuild_task_snapshot(id)
                    .ok_or_else(|| ha_types::KernelError::UnknownTask(id.clone()))
            })
            .and_then(|result| result);
        let committed = match result {
            Ok(value) => value,
            Err(err) => {
                report(
                    Running(&authorized),
                    "checkpoint.write_failed",
                    &err.to_string(),
                );
                return;
            }
        };
        if let Err(err) = self.store.ensure_hierarchical_checkpoint_index(
            id,
            0,
            self.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {id}: {err}");
        }
        if let Err(err) = admission {
            report(Checkpoint(&committed), "task.close_failed", &err);
            return;
        }
        if let Some(actor) = close_actor {
            if let Err(err) = self.commit_admitted_close(&committed, actor, outcome, &summary) {
                report(Checkpoint(&committed), "task.close_failed", &err);
            }
            return;
        }
        if matches!(effect, DisplayShared | WaitForDelegations { display: true }) {
            self.append_chat("assistant", text, Some(holder), Some(id), &[]);
        }
        match effect {
            WaitForDelegations { .. } => self.broadcast_update(
                "task.updated",
                json!({ "taskId": id, "standbyWaitingChildren": true }),
            ),
            WaitForTimer => self.broadcast_update(
                "task.updated",
                json!({ "taskId": id, "waitingForTimer": true }),
            ),
            _ => {}
        }
    }
}
