//! Deterministic interleaving test for turn settlement (turn.end) on a live task.
//! Two turn.end calls race from the same admitted snapshot; the single-owner CAS
//! must allow only one settlement and leave ownership conserved on the creator.

use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::ToolCall;
use ha_operators::task_ops::TaskCreateInput;
use std::path::PathBuf;

fn temp_root(label: &str) -> PathBuf {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("ha-turn-settlement-{label}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("create temp root");
    dir
}

#[tokio::test]
async fn concurrent_turn_end_settles_once_and_conserves_single_owner() {
    let dir = temp_root("concurrent");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Settlement race worker".into(),
                directive: "Verify single turn settlement".into(),
                project_id: Some("p1".into()),
                creator_id: Some("p1:explicit".into()),
                initial_owner: Some("p1:implicit".into()),
                agent_key: Some("p1:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let task_id = created.snapshot.task_id.clone();

    let mut args = std::collections::BTreeMap::new();
    args.insert("outcome".into(), serde_json::Value::String("succeeded".into()));
    args.insert("title".into(), serde_json::Value::String("Settlement verified".into()));
    args.insert("summary".into(), serde_json::Value::String("Interleaving settlement".into()));
    args.insert("userSummary".into(), serde_json::Value::String("Interleaving settlement".into()));
    let call = ToolCall {
        call_id: "call-turn-end-race".into(),
        name: "turn.end".into(),
        arguments: args,
    };
    let snap = created.snapshot.clone();

    let (first, second) = tokio::join!(
        rt.handle_kernel_tool(&task_id, &snap, "p1:implicit", &call, &[]),
        rt.handle_kernel_tool(&task_id, &snap, "p1:implicit", &call, &[]),
    );
    let results: Vec<_> = [first, second]
        .into_iter()
        .map(|res| res.is_some_and(|out| out.ok))
        .collect();
    assert_eq!(
        results.iter().filter(|ok| **ok).count(),
        1,
        "exactly one turn.end may settle the admitted snapshot; got {results:?}"
    );

    let after = rt.get_task(&task_id).expect("task readable");
    assert_eq!(after.snapshot.current_owner.as_deref(), Some("p1:explicit"));
    assert_eq!(after.snapshot.stage, Some(ha_types::TaskStage::ReadyForReview));

    let entries = rt.store.replay(&rt.store.journal_path(&task_id));
    let checkpoint_events: Vec<_> = entries
        .iter()
        .filter(|e| e.kind.contains("checkpoint") && e.kind != "checkpoint.indexed")
        .collect();
    assert_eq!(
        checkpoint_events.len(),
        1,
        "a single turn settlement must write exactly one checkpoint event, got kinds: {:?}",
        entries.iter().map(|e| &e.kind).collect::<Vec<_>>()
    );
    assert_eq!(
        entries.iter().filter(|e| e.kind == "task.handoff" || e.kind == "task.turn_end").count(),
        1,
        "ownership handoff must only be committed once: {:?}",
        entries.iter().map(|e| &e.kind).collect::<Vec<_>>()
    );

    std::fs::remove_dir_all(&dir).expect("remove temp turn settlement dir");
}
