use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{should_sweep_stale_live_turn_context_on_boot, CreateTrustLevel, KernelRuntime};
use ha_types::TaskStatus;
use std::collections::BTreeMap;

fn test_cfg(label: &str) -> (std::path::PathBuf, ha_config::KernelRuntimeConfig) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
    let dir = temp_root.join(format!(
        "boot-quarantine-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create test temp dir");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (dir, cfg)
}

#[tokio::test]
async fn single_crashing_task_quarantines_while_healthy_sibling_continues() {
    let (dir, cfg) = test_cfg("sibling");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);

    let poison = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Poison task".into(),
                directive: "Crash on boot".into(),
                project_id: Some("proj-iso".into()),
                agent_key: Some("proj-iso:worker-poison".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create poison task");
    let healthy = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Healthy sibling".into(),
                directive: "Complete normally".into(),
                project_id: Some("proj-iso".into()),
                agent_key: Some("proj-iso:worker-healthy".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create healthy sibling");

    let p_journal = rt_seed.store.journal_path(&poison.snapshot.task_id);
    let h_journal = rt_seed.store.journal_path(&healthy.snapshot.task_id);

    rt_seed
        .store
        .append(&p_journal, "task.started", BTreeMap::new())
        .unwrap();
    for _ in 0..ha_types::POISON_PILL_CRASH_THRESHOLD {
        rt_seed
            .store
            .append(&p_journal, "task.runtime_fault", BTreeMap::new())
            .unwrap();
    }
    rt_seed
        .store
        .append(&h_journal, "task.started", BTreeMap::new())
        .unwrap();
    // Daemon-level restart markers on the bystander sibling must never be counted as
    // task-attributable poison-pill strikes.
    for _ in 0..3 {
        rt_seed
            .store
            .append(&h_journal, "task.startup_self_check", BTreeMap::new())
            .unwrap();
    }

    // Boot quarantines only the task with attributed runtime faults; the sibling keeps going.
    let rt_boot = KernelRuntime::new(cfg, false);

    let q_rec = rt_boot
        .store
        .has_task_quarantine(&poison.snapshot.task_id)
        .expect("poison task must have active task.quarantined record");
    assert_eq!(q_rec.task_id, poison.snapshot.task_id);
    assert_eq!(q_rec.crash_strikes, ha_types::POISON_PILL_CRASH_THRESHOLD);
    assert!(q_rec.reason.contains("poison_pill_crash_loop"));
    assert!(q_rec.evidence.contains(&poison.snapshot.task_id));

    let poison_after = rt_boot
        .get_task(&poison.snapshot.task_id)
        .expect("poison task remains inspectable");
    assert_eq!(poison_after.snapshot.status, TaskStatus::Failed);
    assert_eq!(
        poison_after.snapshot.error.as_ref().map(|e| e.code.as_str()),
        Some("poison_pill_quarantined")
    );
    assert!(
        rt_boot
            .store
            .has_task_quarantine(&healthy.snapshot.task_id)
            .is_none(),
        "healthy sibling must NOT be quarantined"
    );
    let healthy_after = rt_boot
        .get_task(&healthy.snapshot.task_id)
        .expect("healthy sibling exists");
    assert_ne!(healthy_after.snapshot.status, TaskStatus::Failed);
    assert!(
        !rt_boot.get_startup_inference_gate().paused,
        "single poison pill must not trip global startup inference gate"
    );

    let p_entries = rt_boot.store.replay(&p_journal);
    let quarantined_count = p_entries
        .iter()
        .filter(|e| e.kind == "task.quarantined")
        .count();
    assert_eq!(quarantined_count, 1);

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn single_poison_pill_never_trips_global_startup_gate() {
    let (dir, cfg) = test_cfg("no-global-gate");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let poison = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Solo poison".into(),
                directive: "Repeatedly crash".into(),
                project_id: Some("proj-solo".into()),
                agent_key: Some("proj-solo:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create solo poison task");
    let p_journal = rt_seed.store.journal_path(&poison.snapshot.task_id);
    rt_seed
        .store
        .append(&p_journal, "task.started", BTreeMap::new())
        .unwrap();
    for _ in 0..ha_types::POISON_PILL_CRASH_THRESHOLD {
        rt_seed
            .store
            .append(&p_journal, "task.runtime_fault", BTreeMap::new())
            .unwrap();
    }
    // Seed 12 recent startups inside the 5-minute window to simulate a restart storm.
    let now = chrono::Utc::now().timestamp();
    let history: Vec<i64> = (0..12).map(|i| now - i).collect();
    ha_store::write_json_document(&dir.join("startup-history.json"), &history).unwrap();

    let rt_boot = KernelRuntime::new(cfg, false);
    assert!(rt_boot
        .store
        .has_task_quarantine(&poison.snapshot.task_id)
        .is_some());
    assert!(
        !rt_boot.get_startup_inference_gate().paused,
        "quarantining the sole poison pill clears boot work so global gate stays open"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn retry_exhaustion_quarantines_task_and_clean_turn_resets_strikes() {
    let (dir, cfg) = test_cfg("retry-and-reset");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);

    let exhausted = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Retry exhausted".into(),
                directive: "Keep failing".into(),
                project_id: Some("proj-retry".into()),
                agent_key: Some("proj-retry:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create exhausted task");
    let e_journal = rt_seed.store.journal_path(&exhausted.snapshot.task_id);
    for _ in 0..ha_types::POISON_PILL_RETRY_THRESHOLD {
        rt_seed
            .store
            .append(&e_journal, "task.retry", BTreeMap::new())
            .unwrap();
    }

    let recovered = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Recovered after turn".into(),
                directive: "Succeeds between restarts".into(),
                project_id: Some("proj-retry".into()),
                agent_key: Some("proj-retry:worker-ok".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create recovered task");
    let r_journal = rt_seed.store.journal_path(&recovered.snapshot.task_id);
    for _ in 0..2 {
        rt_seed
            .store
            .append(&r_journal, "task.runtime_fault", BTreeMap::new())
            .unwrap();
    }
    rt_seed
        .store
        .append(&r_journal, "turn.end", BTreeMap::new())
        .unwrap();
    rt_seed
        .store
        .append(&r_journal, "task.runtime_fault", BTreeMap::new())
        .unwrap();
    for _ in 0..2 {
        rt_seed
            .store
            .append(&r_journal, "task.startup_self_check", BTreeMap::new())
            .unwrap();
    }
    rt_seed
        .store
        .append(&r_journal, "task.started", BTreeMap::new())
        .unwrap();

    let rt_boot = KernelRuntime::new(cfg, false);
    assert!(
        rt_boot
            .store
            .has_task_quarantine(&exhausted.snapshot.task_id)
            .is_none(),
        "softened policy must not quarantine task on retry exhaustion alone"
    );
    assert!(
        rt_boot
            .store
            .has_task_quarantine(&recovered.snapshot.task_id)
            .is_none(),
        "turn.end must reset consecutive crash strikes"
    );
    assert_eq!(
        rt_boot
            .store
            .count_consecutive_task_crash_strikes(&recovered.snapshot.task_id),
        1
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn boot_sweeps_stale_live_turn_context_but_preserves_ask_user_and_midturn() {
    let (dir, cfg) = test_cfg("boot-sweep");
    let rt_seed = KernelRuntime::new(cfg.clone(), false);

    // (a) Terminal task with stale live-turn-context.json -> swept
    let term = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Terminal stale".into(),
                directive: "done".into(),
                project_id: Some("proj-sweep".into()),
                agent_key: Some("proj-sweep:explicit".into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let term_id = term.snapshot.task_id;
    ha_operators::task_ops::task_close_op(
        &rt_seed.store,
        &term_id,
        "proj-sweep:explicit",
        &[
            ha_types::TaskAuthorityRole::Executor,
            ha_types::TaskAuthorityRole::Creator,
        ],
        "succeeded",
        Some("done"),
    )
    .unwrap();
    let term_ltc = rt_seed.live_turn_context_path(&term_id);
    std::fs::create_dir_all(term_ltc.parent().unwrap()).unwrap();
    std::fs::write(&term_ltc, "{}").unwrap();

    // (b) Idle checkpoint-settled non-terminal Waiting task -> preserved across planned OTA boot
    let idle = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Idle settled".into(),
                directive: "work".into(),
                project_id: Some("proj-sweep".into()),
                agent_key: Some("proj-sweep:explicit".into()),
                session_id: Some("s-idle".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let idle_id = idle.snapshot.task_id;
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt_seed.store,
        &idle_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "folded".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Waiting),
    )
    .unwrap();
    rt_seed
        .store
        .append(
            &rt_seed.store.journal_path(&idle_id),
            "turn.end",
            BTreeMap::new(),
        )
        .unwrap();
    let idle_ltc = rt_seed.live_turn_context_path(&idle_id);
    std::fs::create_dir_all(idle_ltc.parent().unwrap()).unwrap();
    std::fs::write(&idle_ltc, "{}").unwrap();

    // (c) Task waiting on human ask.user -> preserved
    let mut ask_snap = rt_seed.store.rebuild_task_snapshot(&idle_id).unwrap();
    ask_snap.status = TaskStatus::Waiting;
    ask_snap.pending_approval = Some(ha_types::PendingApproval {
        approval_id: "appr-ask".into(),
        kind: ha_types::ApprovalKind::Feedback,
        reason: "need confirmation".into(),
        requested_by: "proj-sweep:explicit".into(),
        origin_initiator: "proj-sweep:explicit".into(),
        current_approver: "user".into(),
        escalation_chain: Vec::new(),
        requires_human: true,
        blocked_capability: None,
        created_at: "2026-12-24T00:00:00Z".into(),
    });
    assert!(!should_sweep_stale_live_turn_context_on_boot(
        &ask_snap, false
    ));

    // (d) Interrupted mid-turn task (unfinished inbound) -> preserved
    let mid_snap = rt_seed.store.rebuild_task_snapshot(&idle_id).unwrap();
    assert!(!should_sweep_stale_live_turn_context_on_boot(
        &mid_snap, true
    ));

    let mid = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Mid-turn".into(),
                directive: "running work".into(),
                project_id: Some("proj-sweep".into()),
                agent_key: Some("proj-sweep:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let mid_id = mid.snapshot.task_id;
    let mid_ltc = rt_seed.live_turn_context_path(&mid_id);
    std::fs::create_dir_all(mid_ltc.parent().unwrap()).unwrap();
    std::fs::write(&mid_ltc, "{}").unwrap();

    // (e) Archived non-closed task with stale live-turn-context.json -> swept
    let arch = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Archived stale".into(),
                directive: "archived work".into(),
                project_id: Some("proj-sweep".into()),
                agent_key: Some("proj-sweep:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let arch_id = arch.snapshot.task_id;
    rt_seed
        .store
        .append(
            &rt_seed.store.journal_path(&arch_id),
            "task.archived",
            BTreeMap::new(),
        )
        .unwrap();
    let arch_snap = rt_seed.store.rebuild_task_snapshot(&arch_id).unwrap();
    assert!(arch_snap.archived);
    assert!(should_sweep_stale_live_turn_context_on_boot(
        &arch_snap, false
    ));
    let arch_ltc = rt_seed.live_turn_context_path(&arch_id);
    std::fs::create_dir_all(arch_ltc.parent().unwrap()).unwrap();
    std::fs::write(&arch_ltc, "{}").unwrap();

    // (f) Idle shared_main session (Succeeded, non-closed, non-archived) -> preserved
    let shared_main = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Shared main idle".into(),
                directive: "main standby".into(),
                project_id: Some("proj-sweep".into()),
                agent_key: Some("proj-sweep:explicit".into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let shared_main_id = shared_main.snapshot.task_id;
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt_seed.store,
        &shared_main_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "main yielded".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Succeeded),
    )
    .unwrap();
    let shared_main_ltc = rt_seed.live_turn_context_path(&shared_main_id);
    std::fs::create_dir_all(shared_main_ltc.parent().unwrap()).unwrap();
    std::fs::write(&shared_main_ltc, "{}").unwrap();

    // (g) Failed shared_main session (non-closed, Failed) -> swept
    let failed_shared = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Shared main failed".into(),
                directive: "main failed".into(),
                project_id: Some("proj-sweep".into()),
                agent_key: Some("proj-sweep:explicit".into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let failed_shared_id = failed_shared.snapshot.task_id;
    ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
        &rt_seed.store,
        &failed_shared_id,
        ha_operators::checkpoint_op::CommitCheckpointInput {
            outcome: "failed".into(),
            summary: "main crashed".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        },
        Some(TaskStatus::Failed),
    )
    .unwrap();
    let failed_shared_ltc = rt_seed.live_turn_context_path(&failed_shared_id);
    std::fs::create_dir_all(failed_shared_ltc.parent().unwrap()).unwrap();
    std::fs::write(&failed_shared_ltc, "{}").unwrap();

    let _rt_boot = KernelRuntime::new(cfg, false);
    assert!(
        !term_ltc.is_file(),
        "terminal stale live-turn-context.json must be swept"
    );
    assert!(
        idle_ltc.is_file(),
        "non-terminal waiting task must preserve warm live-turn-context.json across OTA restart"
    );
    assert!(
        !arch_ltc.is_file(),
        "archived stale live-turn-context.json must be swept"
    );
    assert!(
        mid_ltc.is_file(),
        "interrupted mid-turn live-turn-context.json must be preserved"
    );
    assert!(
        shared_main_ltc.is_file(),
        "idle non-closed succeeded shared_main must preserve warm live-turn-context.json across OTA restart"
    );
    assert!(
        !failed_shared_ltc.is_file(),
        "failed shared_main live-turn-context.json must be swept"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn planned_ota_restarts_do_not_quarantine_running_task() {
    let (dir, cfg) = test_cfg("planned-ota");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let task = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Long audit task".into(),
                directive: "Keep running across OTA".into(),
                project_id: Some("proj-iso".into()),
                agent_key: Some("global:memory".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = task.snapshot.task_id.clone();
    let jpath = rt_seed.store.journal_path(&tid);
    rt_seed
        .store
        .append(&jpath, "task.started", BTreeMap::new())
        .unwrap();
    drop(rt_seed);

    for i in 0..3 {
        ha_runtime::write_planned_restart_marker(&dir, "planned_ota_restart");
        let rt_boot = KernelRuntime::new(cfg.clone(), false);
        assert_eq!(
            rt_boot.store.count_consecutive_task_crash_strikes(&tid),
            0,
            "planned OTA restart #{i} must not add crash strikes"
        );
        assert!(
            rt_boot.store.has_task_quarantine(&tid).is_none(),
            "planned OTA restart #{i} must not quarantine task"
        );
        let after = rt_boot.get_task(&tid).expect("task exists");
        assert_ne!(after.snapshot.status, TaskStatus::Failed);
        // Simulate task resumed and running before the next planned restart.
        rt_boot
            .store
            .append(&jpath, "task.started", BTreeMap::new())
            .unwrap();
        drop(rt_boot);
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn unplanned_restart_storm_pauses_auto_resume_without_quarantining_tasks() {
    let (dir, cfg) = test_cfg("storm-no-quarantine");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let mut tids = Vec::new();
    for (idx, key) in ["proj-storm:implicit", "proj-storm:implicit"]
        .into_iter()
        .enumerate()
    {
        let task = rt_seed
            .create_task(
                TaskCreateInput {
                    title: format!("Bystander {idx}"),
                    directive: "Long-running work interrupted by daemon crashes".into(),
                    project_id: Some("proj-storm".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(key.into()),
                    agent_key: Some(key.into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create bystander task");
        let jpath = rt_seed.store.journal_path(&task.snapshot.task_id);
        let mut lease = BTreeMap::new();
        lease.insert("status".into(), serde_json::Value::String("running".into()));
        rt_seed
            .store
            .append(&jpath, "task.started", lease)
            .unwrap();
        // Two prior crash-interrupted boots (daemon-level, not attributed to the task).
        for _ in 0..2 {
            rt_seed
                .store
                .append(&jpath, "task.startup_self_check", BTreeMap::new())
                .unwrap();
        }
        tids.push(task.snapshot.task_id);
    }
    // Two recent startups in the window -> this boot is the 3rd non-planned restart.
    let now = chrono::Utc::now().timestamp();
    let history: Vec<i64> = vec![now - 20, now - 10];
    ha_store::write_json_document(&dir.join("startup-history.json"), &history).unwrap();

    let rt_boot = KernelRuntime::new(cfg, false);
    for tid in &tids {
        assert!(
            rt_boot.store.has_task_quarantine(tid).is_none(),
            "daemon restart storms must never quarantine bystander task {tid}"
        );
        assert_eq!(rt_boot.store.count_consecutive_task_crash_strikes(tid), 0);
        let after = rt_boot.get_task(tid).expect("task exists");
        assert_ne!(after.snapshot.status, TaskStatus::Failed);
    }
    let gate = rt_boot.get_startup_inference_gate();
    assert!(
        gate.paused,
        "3rd unplanned restart within the window must pause auto-resume for human confirmation"
    );
    assert!(gate.recent_restarts >= 3);
    assert_eq!(gate.pending_task_ids.len(), 2);
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn quarantined_parent_prunes_unsettled_child_with_terminal_wal_event() {
    let (dir, cfg) = test_cfg("orphan-child");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let parent = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Quarantined parent".into(),
                directive: "crash loop".into(),
                project_id: Some("proj-orphan".into()),
                agent_key: Some("proj-orphan:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let parent_id = parent.snapshot.task_id.clone();
    let child = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Child of quarantined parent".into(),
                directive: "unsettled child work".into(),
                project_id: Some("proj-orphan".into()),
                agent_key: Some("proj-orphan:worker-child".into()),
                parent_task_id: Some(parent_id.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child_id = child.snapshot.task_id.clone();
    let p_journal = rt_seed.store.journal_path(&parent_id);
    let c_journal = rt_seed.store.journal_path(&child_id);
    rt_seed.store.append(&p_journal, "task.started", BTreeMap::new()).unwrap();
    for _ in 0..ha_types::POISON_PILL_CRASH_THRESHOLD {
        rt_seed.store.append(&p_journal, "task.runtime_fault", BTreeMap::new()).unwrap();
    }
    rt_seed.store.append(&c_journal, "task.started", BTreeMap::new()).unwrap();
    drop(rt_seed);

    let rt_boot = KernelRuntime::new(cfg, false);
    assert!(rt_boot.store.has_task_quarantine(&parent_id).is_some());
    let parent_after = rt_boot.store.rebuild_task_snapshot(&parent_id).expect("parent retained");
    assert_eq!(parent_after.status, TaskStatus::Failed);
    assert_eq!(parent_after.stage, Some(ha_types::TaskStage::Closed));
    let child_after = rt_boot.store.rebuild_task_snapshot(&child_id).expect("child WAL retained");
    assert_eq!(child_after.status, TaskStatus::Failed);
    assert_eq!(child_after.stage, Some(ha_types::TaskStage::Closed));
    assert_eq!(
        child_after.error.as_ref().map(|e| e.code.as_str()),
        Some("orphan_parent_unavailable")
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn historical_strikes_on_waiting_task_do_not_quarantine_on_restart() {
    let (dir, cfg) = test_cfg("waiting-strikes");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let task = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Waiting on human".into(),
                directive: "wait for approval".into(),
                project_id: Some("proj-wait".into()),
                agent_key: Some("proj-wait:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();
    let j = rt_seed.store.journal_path(&tid);
    rt_seed.store.append(&j, "task.started", BTreeMap::new()).unwrap();
    for _ in 0..ha_types::POISON_PILL_CRASH_THRESHOLD {
        rt_seed.store.append(&j, "task.runtime_fault", BTreeMap::new()).unwrap();
    }
    rt_seed.store.append(&j, "task.waiting", BTreeMap::new()).unwrap();
    drop(rt_seed);

    let rt_boot = KernelRuntime::new(cfg, false);
    assert!(
        rt_boot.store.has_task_quarantine(&tid).is_none(),
        "historical runtime faults on a waiting task must not quarantine it on restart"
    );
    let after = rt_boot.get_task(&tid).expect("task exists");
    assert_ne!(after.snapshot.status, TaskStatus::Failed);
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn startup_gate_deferred_survives_restart_and_retains_pending_tasks() {
    let (dir, cfg) = test_cfg("gate-deferred");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let task = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Interrupted work".into(),
                directive: "resume after storm".into(),
                project_id: Some("proj-gate".into()),
                creator_id: Some("user".into()),
                initial_owner: Some("proj-gate:implicit".into()),
                agent_key: Some("proj-gate:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();
    let j = rt_seed.store.journal_path(&tid);
    rt_seed.store.append(&j, "task.started", BTreeMap::new()).unwrap();
    let now = chrono::Utc::now().timestamp();
    ha_store::write_json_document(
        &dir.join("startup-history.json"),
        &vec![now - 20, now - 10],
    )
    .unwrap();
    drop(rt_seed);

    let rt_boot = tokio::task::spawn_blocking({
        let cfg = cfg.clone();
        move || KernelRuntime::new(cfg, false)
    })
    .await
    .unwrap();
    let gate = rt_boot.get_startup_inference_gate();
    assert!(gate.paused);
    let _after_decline = rt_boot.resolve_startup_inference_gate(false);
    assert!(dir.join("startup-inference-gate.json").is_file());
    drop(rt_boot);

    let rt_restart = tokio::task::spawn_blocking({
        let cfg = cfg.clone();
        move || KernelRuntime::new(cfg, false)
    })
    .await
    .unwrap();
    let gate_after = rt_restart.get_startup_inference_gate();
    assert!(!gate_after.paused);
    assert!(gate_after.deferred);
    assert!(gate_after.pending_task_ids.iter().any(|id| id == &tid));
    let after = rt_restart.get_task(&tid).expect("task exists");
    assert_ne!(
        after.snapshot.status,
        TaskStatus::Queued,
        "deferred task must not auto-resume on restart before human allows inference"
    );
    drop(rt_restart);
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn pruned_blocked_orphan_child_refreshes_in_memory_snapshot_and_leaves_active_projection() {
    let (dir, cfg) = test_cfg("orphan-prune-mem-sync");
    let rt_seed = KernelRuntime::new(cfg.clone(), true);
    let parent = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Quarantined parent for blocked child".into(),
                directive: "crash loop".into(),
                project_id: Some("proj-orphan-sync".into()),
                agent_key: Some("proj-orphan-sync:worker".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let parent_id = parent.snapshot.task_id.clone();
    let child = rt_seed
        .create_task(
            TaskCreateInput {
                title: "Blocked orphan child".into(),
                directive: "awaiting approval before parent died".into(),
                project_id: Some("proj-orphan-sync".into()),
                agent_key: Some("proj-orphan-sync:worker-child".into()),
                parent_task_id: Some(parent_id.clone()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let child_id = child.snapshot.task_id.clone();
    let p_journal = rt_seed.store.journal_path(&parent_id);
    let c_journal = rt_seed.store.journal_path(&child_id);
    rt_seed
        .store
        .append(&p_journal, "task.started", BTreeMap::new())
        .unwrap();
    for _ in 0..ha_types::POISON_PILL_CRASH_THRESHOLD {
        rt_seed
            .store
            .append(&p_journal, "task.runtime_fault", BTreeMap::new())
            .unwrap();
    }
    let mut blocked_data = BTreeMap::new();
    blocked_data.insert(
        "approval".into(),
        serde_json::json!({
            "approvalId": "apr-orphan-1",
            "createdAt": "2026-12-30T02:00:00Z",
            "currentApprover": "proj-orphan-sync:explicit",
            "escalationChain": ["proj-orphan-sync:implicit", "proj-orphan-sync:explicit", "human"],
            "kind": "feedback",
            "reason": "waiting on parent"
        }),
    );
    rt_seed
        .store
        .append(&c_journal, "task.blocked", blocked_data)
        .unwrap();
    drop(rt_seed);

    let rt_boot = KernelRuntime::new(cfg, false);
    assert!(rt_boot.store.has_task_quarantine(&parent_id).is_some());

    // In-memory snapshot served by get_task / get_task_full must match WAL (Failed/Closed),
    // never stale Blocked.
    let child_mem = rt_boot.get_task(&child_id).expect("child in memory");
    assert_eq!(
        child_mem.snapshot.status,
        TaskStatus::Failed,
        "boot_recovery orphan prune must refresh scheduler.tasks in memory"
    );
    assert_eq!(child_mem.snapshot.stage, Some(ha_types::TaskStage::Closed));
    assert_eq!(
        child_mem.snapshot.error.as_ref().map(|e| e.code.as_str()),
        Some("orphan_parent_unavailable")
    );

    let child_full = rt_boot.get_task_full(&child_id).expect("child full projection");
    assert_eq!(child_full.snapshot.status, TaskStatus::Failed);
    assert_eq!(child_full.snapshot.stage, Some(ha_types::TaskStage::Closed));

    let rt_status = rt_boot.runtime_status();
    let active_ids: Vec<String> = rt_status["tasks"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|t| {
                    matches!(
                        t["status"].as_str(),
                        Some("running" | "waiting" | "blocked" | "queued" | "ready_for_review")
                    )
                })
                .filter_map(|t| t["taskId"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        !active_ids.iter().any(|id| id == &child_id),
        "pruned orphan child must not remain in active/blocked projection: {active_ids:?}"
    );
    drop(std::fs::remove_dir_all(&dir));
}
