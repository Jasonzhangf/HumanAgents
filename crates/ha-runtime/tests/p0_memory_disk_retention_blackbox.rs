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
    let dir = base.join(format!("p0-ret-{label}-{}", uuid::Uuid::new_v4().simple()));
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

#[test]
fn storage_retention_prunes_terminal_checkpoint_tails_and_stale_managed_exec_logs() {
    let dir = make_temp_dir("tails-and-logs");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        subagent_session_retention_days: Some(2),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", dir.to_str().unwrap(), None, None);
    let proj = rt.create_project(&ws.id, "Retention").expect("create project");
    let owner = ha_types::agent_key_for_project(&proj.id, ConsoleAgentRole::Implicit);

    // (a) Closed worker task with 2 checkpoint-tails files -> both pruned while journal.jsonl survives.
    let closed_tid = rt
        .create_task(
            TaskCreateInput {
                title: "Closed worker".into(),
                directive: "work".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(owner.clone()),
                initial_owner: Some(owner.clone()),
                agent_key: Some(owner.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create closed task")
        .snapshot
        .task_id;
    rt.store
        .append(
            &rt.store.journal_path(&closed_tid),
            "task.closed",
            BTreeMap::from([("outcome".into(), json!("succeeded"))]),
        )
        .expect("close journal");
    rt.store
        .append(
            &rt.store.journal_path(&closed_tid),
            "task.archived",
            BTreeMap::new(),
        )
        .expect("archive journal");
    let closed_snap = rt.store.rebuild_task_snapshot(&closed_tid).expect("rebuild closed");
    rt.cache_task_snapshot(&closed_tid, closed_snap);
    let closed_tails = rt.store.task_dir(&closed_tid).join("checkpoint-tails");
    std::fs::create_dir_all(&closed_tails).expect("mkdir closed tails");
    let c_tail1 = closed_tails.join("tail-a.json");
    let c_tail2 = closed_tails.join("tail-b.json");
    std::fs::write(&c_tail1, "{}").expect("write c_tail1");
    std::fs::write(&c_tail2, "{}").expect("write c_tail2");

    // (b) Reopenable stopped worker task with 1 active tail + 1 old orphaned tail.
    let stopped_tid = rt
        .create_task(
            TaskCreateInput {
                title: "Stopped worker".into(),
                directive: "work".into(),
                project_id: Some(proj.id.clone()),
                creator_id: Some(owner.clone()),
                initial_owner: Some(owner.clone()),
                agent_key: Some(owner.clone()),
                subagent_role: Some(ha_types::SubagentRole::Worker),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create stopped task")
        .snapshot
        .task_id;
    let prepared = prepare_checkpoint(CommitCheckpointInput {
        outcome: "stopped".into(),
        summary: "Stopped with active tail".into(),
        turn_count: 1,
        compressed: None,
        recovery_state: Some(json!({ "compactTail": { "artifactId": "active-tail" } })),
    });
    let saved_ckpt: CheckpointData = prepared
        .commit(&rt.store, &stopped_tid, None)
        .expect("commit active ckpt");
    rt.store
        .append(
            &rt.store.journal_path(&stopped_tid),
            "task.stopped",
            BTreeMap::from([("reason".into(), json!("test"))]),
        )
        .expect("stop journal");
    let stopped_snap = rt.store.rebuild_task_snapshot(&stopped_tid).expect("rebuild stopped");
    assert_eq!(
        stopped_snap.active_checkpoint_id.as_deref(),
        Some(saved_ckpt.checkpoint_id.as_str())
    );
    rt.cache_task_snapshot(&stopped_tid, stopped_snap);
    let stopped_tails = rt.store.task_dir(&stopped_tid).join("checkpoint-tails");
    std::fs::create_dir_all(&stopped_tails).expect("mkdir stopped tails");
    let s_active = stopped_tails.join("active-tail.json");
    let s_orphan = stopped_tails.join("orphan-tail.json");
    std::fs::write(&s_active, "{}").expect("write s_active");
    std::fs::write(&s_orphan, "{}").expect("write s_orphan");
    backdate_file(&s_active, 5 * 86_400);
    backdate_file(&s_orphan, 5 * 86_400);

    // (c) managed-exec logs: 1 old finished log (>2 days) + 1 fresh finished log.
    let exec_logs = dir.join("logs").join("managed-exec");
    std::fs::create_dir_all(&exec_logs).expect("mkdir exec logs");
    let old_log = exec_logs.join("exec-old00001.log");
    let fresh_log = exec_logs.join("exec-new00002.log");
    std::fs::write(&old_log, "old").expect("write old log");
    std::fs::write(&fresh_log, "fresh").expect("write fresh log");
    backdate_file(&old_log, 5 * 86_400);

    let report = rt.run_storage_retention_sweep_at(chrono::Utc::now(), 1024 * 1024 * 1024, 30);
    assert_eq!(report["ok"].as_bool(), Some(true));
    assert_eq!(report["prunedTerminalTailsCount"].as_u64(), Some(3));
    assert_eq!(report["prunedManagedExecLogsCount"].as_u64(), Some(1));

    // Closed task tails gone, WAL preserved.
    assert!(!c_tail1.exists());
    assert!(!c_tail2.exists());
    assert!(rt.store.journal_path(&closed_tid).exists());

    // Stopped task keeps active tail, prunes old orphan.
    assert!(s_active.exists());
    assert!(!s_orphan.exists());

    // Old managed-exec log pruned, fresh log kept.
    assert!(!old_log.exists());
    assert!(fresh_log.exists());

    drop(std::fs::remove_dir_all(&dir));
}
