use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{DeliveryOutcome, TaskSnapshot, TaskStage, TaskStatus, ToolCall};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};

struct Fixture {
    rt: Arc<KernelRuntime>,
    id: String,
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).expect("remove isolated journal");
    }
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ha-turn-{}", uuid::Uuid::new_v4()));
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(root.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let id = rt
            .create_task(
                TaskCreateInput {
                    title: "turn".into(),
                    directive: "[retry] finish".into(),
                    creator_id: Some("user".into()),
                    agent_key: Some("global:ceo".into()),
                    initial_owner: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        Self { rt, id, root }
    }

    fn event(&self, kind: &str, data: Value) {
        self.rt
            .store
            .append(
                &self.rt.store.journal_path(&self.id),
                kind,
                serde_json::from_value(data).unwrap(),
            )
            .unwrap();
    }

    fn read(&self) -> TaskSnapshot {
        self.rt.store.rebuild_task_snapshot(&self.id).unwrap()
    }

    async fn tool(&self, snap: &TaskSnapshot, name: &str, args: Value) {
        let reply = self
            .rt
            .handle_kernel_tool(
                &self.id,
                snap,
                "global:ceo",
                &ToolCall {
                    call_id: uuid::Uuid::new_v4().to_string(),
                    name: name.into(),
                    arguments: serde_json::from_value(args).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(reply.ok, "{}", reply.output);
    }
}

#[tokio::test]
async fn multistep_and_textless_turns_bind_to_start_even_with_different_snapshot_ages() {
    let f = Fixture::new();
    let before = f.read();
    f.event("task.started", json!({}));
    f.event("model.text", json!({"text":"a"}));
    f.event("task.retry", json!({"attempt":1}));
    f.event("model.text", json!({"text":"b"}));
    f.tool(&before, "task.close", json!({"summary":"done","stopReason":"completed","nextStep":"无需后续动作","userReply":"done"}))
        .await;
    let first = f.read();
    assert_eq!(first.output, "ab");
    assert_eq!(first.turn_count, 1);
    assert_eq!(first.checkpoints.len(), 1);
    assert_eq!(first.checkpoints[0].turn_count, 1);
    f.event("task.reopened", json!({}));
    f.event("task.started", json!({}));
    f.tool(&f.read(), "task.close", json!({"summary":"done","stopReason":"completed","nextStep":"无需后续动作","userReply":"done"}))
        .await;
    let second = f.read();
    assert_eq!(second.turn_count, 2);
    assert_eq!(
        second
            .checkpoints
            .iter()
            .map(|c| c.turn_count)
            .collect::<Vec<_>>(),
        [1, 2]
    );
}

#[tokio::test]
async fn closed_result_survives_historical_stray_checkpoint_and_reopen() {
    for (outcome, stop_reason, status) in [
        ("stopped", "cancelled", TaskStatus::Stopped),
        ("failed", "failed", TaskStatus::Failed),
    ] {
        let f = Fixture::new();
        f.event("task.started", json!({}));
        f.tool(
            &f.read(),
            "task.close",
            json!({"outcome":outcome,"stopReason":stop_reason,"nextStep":"等待重新调度","summary":"rejected","userReply":"任务已结束"}),
        )
        .await;
        let closed = f.read();
        assert_eq!(closed.stage, Some(TaskStage::Closed));
        assert_eq!(closed.checkpoints.len(), 1);
        f.event(
            "checkpoint",
            json!({"outcome":"succeeded","checkpointId":"stale",
            "summary":"rejected","turnCount":99,"deliveryOutcome":"verified_delivered"}),
        );
        let replayed = f.read();
        assert_eq!(replayed.status, status);
        assert_eq!(replayed.delivery_outcome, Some(DeliveryOutcome::Rejected));
        assert_eq!(replayed.checkpoint, closed.checkpoint);
        assert_eq!(replayed.turn_count, 1);
        f.event("task.reopened", json!({}));
        f.event("task.started", json!({}));
        f.tool(
            &f.read(),
            "task.close",
            json!({"outcome":outcome,"stopReason":stop_reason,"nextStep":"等待重新调度","summary":"rejected","userReply":"任务已结束"}),
        )
        .await;
        let reopened = f.read();
        assert_eq!(reopened.status, status);
        assert_eq!(reopened.checkpoints.len(), 2);
        assert_eq!(reopened.checkpoint.unwrap().turn_count, 2);
    }
}

#[tokio::test]
async fn textless_wait_rollback_and_stop_do_not_invent_results() {
    let f = Fixture::new();
    f.event("task.started", json!({}));
    f.event(
        "task.waiting",
        json!({"askedBy":"global:ceo","question":"continue?"}),
    );
    assert_eq!(f.read().turn_count, 1);
    f.event("task.resumed", json!({}));
    f.event("task.started", json!({}));
    f.tool(
        &f.read(),
        "turn.end",
        json!({"summary":"undo","shouldRollback":true}),
    )
    .await;
    let rolled = f.read();
    assert_eq!(rolled.turn_count, 2);
    // A rollback is still an auditable checkpoint, but it is recorded as an abandoned branch and
    // must never carry a task result: no status, no delivery outcome, no extra turn.
    assert_eq!(rolled.checkpoints.len(), 1);
    let rollback = &rolled.checkpoints[0];
    assert_eq!(rollback.outcome, "rollback");
    assert_eq!(rollback.branch_status, ha_types::CheckpointBranchStatus::Abandoned);
    assert!(!rolled.status.is_terminal());
    assert_eq!(rolled.delivery_outcome, None);
    let stopped = f.rt.stop_task(&f.id, "cancel").await.unwrap().snapshot;
    assert_eq!(stopped.status, TaskStatus::Stopped);
    assert_eq!(stopped.checkpoint.unwrap().turn_count, 2);
}
