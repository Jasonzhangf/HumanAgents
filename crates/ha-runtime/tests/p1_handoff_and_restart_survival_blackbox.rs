use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::checkpoint_op::{prepare_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{CheckpointData, ConsoleAgentRole};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

fn make_temp_dir(label: &str) -> std::path::PathBuf {
    let base = std::path::Path::new("/Volumes/extension/tmp/humanagent");
    std::fs::create_dir_all(base).expect("create test tmp base");
    let dir = base.join(format!("p1-restart-{label}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("create test dir");
    dir
}

fn backdate_file(path: &std::path::Path, age_secs: u64) {
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open file to backdate");
    f.set_modified(SystemTime::now() - Duration::from_secs(age_secs))
        .expect("backdate mtime");
}

#[tokio::test]
async fn stopped_task_active_compact_tail_survives_full_daemon_restart_and_retention_sweep() {
    let dir = make_temp_dir("tail-wal-fallback");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        subagent_session_retention_days: Some(2),
        ..Default::default()
    }));

    // ---- Boot #1 ----
    let rt1 = KernelRuntime::new(cfg.clone(), false);
    let ws = rt1.create_workspace_with_machine("WS", dir.to_str().unwrap(), None, None);
    let proj = rt1.create_project(&ws.id, "RestartProof").expect("create project");
    let implicit_owner = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    let stopped_tid = rt1
        .create_task(
            TaskCreateInput {
                title: "Stopped worker".into(),
                directive: "work".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(implicit_owner.clone()),
                initial_owner: Some(implicit_owner.clone()),
                agent_key: Some(implicit_owner.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create stopped task")
        .snapshot
        .task_id;
    let saved_ckpt: CheckpointData = prepare_checkpoint(CommitCheckpointInput {
        outcome: "stopped".into(),
        summary: "Stopped with active tail".into(),
        turn_count: 1,
        compressed: None,
        recovery_state: Some(json!({ "compactTail": { "artifactId": "tail-active" } })),
    })
    .commit(&rt1.store, &stopped_tid, None)
    .expect("commit active ckpt");
    assert!(!saved_ckpt.checkpoint_id.is_empty());
    rt1.store
        .append(
            &rt1.store.journal_path(&stopped_tid),
            "task.stopped",
            BTreeMap::from([("reason".into(), json!("test"))]),
        )
        .expect("stop journal");
    let stopped_tails = rt1.store.task_dir(&stopped_tid).join("checkpoint-tails");
    std::fs::create_dir_all(&stopped_tails).expect("mkdir stopped tails");
    let active_tail = stopped_tails.join("tail-active.json");
    let orphan_tail = stopped_tails.join("tail-orphan.json");
    std::fs::write(&active_tail, "{}").expect("write active tail");
    std::fs::write(&orphan_tail, "{}").expect("write orphan tail");
    backdate_file(&active_tail, 30 * 86_400);
    backdate_file(&orphan_tail, 30 * 86_400);

    let freeze_report = rt1.freeze_for_graceful_restart("test_slot_flush", 200).await;
    assert!(freeze_report.is_object());
    drop(rt1);

    // ---- Boot #2 (Full Simulated Daemon Restart) ----
    // boot_recovery runs slim_cold_task_snapshot (clearing in-memory recovery_state for stopped
    // non-shared_main tasks); retention sweep MUST preserve tail-active.json via WAL fallback.
    let rt2 = KernelRuntime::new(cfg, false);
    let report = rt2.run_storage_retention_sweep_at(chrono::Utc::now(), 1024 * 1024 * 1024, 30);
    assert_eq!(report["ok"].as_bool(), Some(true));
    assert!(
        active_tail.exists(),
        "active compactTail must survive restart + retention sweep"
    );
    assert!(
        !orphan_tail.exists(),
        "orphaned old compactTail must be pruned"
    );

    drop(rt2);
    drop(std::fs::remove_dir_all(&dir));
}
