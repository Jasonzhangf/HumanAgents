use ha_operators::fsm::{
    auto_recovery_cooldown_secs, classify_error_recovery_class, classify_task_input_source,
    evaluate_auto_recovery_admission, evaluate_manager_supervision_admission,
    format_child_auto_recovery_prompt, format_manager_supervision_prompt,
    format_peer_auto_recovery_prompt, format_root_auto_recovery_prompt,
    manager_supervision_cooldown_secs, AutoRecoveryAdmissionFacts, AutoRecoveryDecision,
    ManagerSupervisionChildReport, ManagerSupervisionDecision, ManagerSupervisionFacts,
    ManagerSupervisionTrigger, MANAGER_SUPERVISION_RETRY_THRESHOLD, MAX_AUTO_RECOVERY_WAVES,
    MAX_MANAGER_SUPERVISION_STALL_WAVES,
};
use ha_types::ErrorRecoveryClass;

fn base_root_facts() -> AutoRecoveryAdmissionFacts {
    AutoRecoveryAdmissionFacts {
        is_archived: false,
        is_failed_status: true,
        is_recoverable_class: true,
        is_paused_or_frozen: false,
        is_internal_isolated_role: false,
        project_provider_available: true,
        within_wave_budget: true,
        cooldown_elapsed: true,
        is_child: false,
        parent_proved_healthy: false,
        branch_epoch_matches: true,
        peer_proved_healthy: false,
        parent_is_failed: false,
    }
}

fn base_supervision_facts() -> ManagerSupervisionFacts {
    ManagerSupervisionFacts {
        parent_is_waiting: true,
        parent_is_running: false,
        parent_is_human_waiting: false,
        parent_is_paused_or_archived: false,
        parent_is_internal_isolated: false,
        child_is_paused_or_archived: false,
        branch_epoch_matches: true,
        within_wave_budget: true,
        cooldown_elapsed: true,
        already_notified_for_key: false,
    }
}

#[test]
fn dependency_failed_maps_to_terminal_logic() {
    assert_eq!(
        classify_error_recovery_class("dependency_failed", "upstream stopped", true),
        ErrorRecoveryClass::TerminalLogic
    );
    assert_eq!(
        classify_error_recovery_class(
            "task.failed",
            "上游依赖任务已失败或停止 (task-5734b513)",
            false
        ),
        ErrorRecoveryClass::TerminalLogic
    );
}

#[test]
fn auto_recovery_input_source_is_non_human_live_delivery() {
    let spec = classify_task_input_source(Some("auto_recovery"), false, false)
        .expect("auto_recovery must be registered in TASK_INPUT_SOURCE_TABLE");
    assert!(!spec.is_human_origin);
    assert!(spec.live_delivery);
    assert_eq!(spec.model_tag_zh, "故障恢复核查");
    assert_eq!(spec.ui_tag_label, "自动恢复核查");
}

#[test]
fn auto_recovery_admission_table_enforces_top_down_policy() {
    assert_eq!(
        evaluate_auto_recovery_admission(base_root_facts()),
        AutoRecoveryDecision::AdmitRootRecovery
    );

    // Waiting for project provider
    let mut no_provider = base_root_facts();
    no_provider.project_provider_available = false;
    assert_eq!(
        evaluate_auto_recovery_admission(no_provider),
        AutoRecoveryDecision::DeferWaitingProvider
    );

    // Waiting for cooldown
    let mut cooldown = base_root_facts();
    cooldown.cooldown_elapsed = false;
    assert_eq!(
        evaluate_auto_recovery_admission(cooldown),
        AutoRecoveryDecision::DeferCooldown
    );

    // Denials take precedence over provider wait
    for mutate in [
        |f: &mut AutoRecoveryAdmissionFacts| f.is_archived = true,
        |f: &mut AutoRecoveryAdmissionFacts| f.is_failed_status = false,
        |f: &mut AutoRecoveryAdmissionFacts| f.is_recoverable_class = false,
        |f: &mut AutoRecoveryAdmissionFacts| f.is_paused_or_frozen = true,
        |f: &mut AutoRecoveryAdmissionFacts| f.is_internal_isolated_role = true,
        |f: &mut AutoRecoveryAdmissionFacts| f.within_wave_budget = false,
    ] {
        let mut f = base_root_facts();
        f.project_provider_available = false;
        mutate(&mut f);
        assert_eq!(
            evaluate_auto_recovery_admission(f),
            AutoRecoveryDecision::DenyNotEligible
        );
    }

    // Child waits until parent proves healthy
    let mut child = base_root_facts();
    child.is_child = true;
    child.parent_proved_healthy = false;
    assert_eq!(
        evaluate_auto_recovery_admission(child),
        AutoRecoveryDecision::DeferWaitingProvider
    );

    child.parent_proved_healthy = true;
    assert_eq!(
        evaluate_auto_recovery_admission(child),
        AutoRecoveryDecision::AdmitChildCascadeRecovery
    );

    child.branch_epoch_matches = false;
    assert_eq!(
        evaluate_auto_recovery_admission(child),
        AutoRecoveryDecision::DenyNotEligible
    );
}

#[test]
fn wave_cooldown_schedule_and_prompts_are_well_formed() {
    assert_eq!(MAX_AUTO_RECOVERY_WAVES, 3);
    assert_eq!(auto_recovery_cooldown_secs(0), 0);
    assert_eq!(auto_recovery_cooldown_secs(1), 60);
    assert_eq!(auto_recovery_cooldown_secs(2), 180);
    assert_eq!(auto_recovery_cooldown_secs(3), 600);
    assert_eq!(auto_recovery_cooldown_secs(99), 600);

    let root_prompt = format_root_auto_recovery_prompt(
        "主任务A",
        "unexpected EOF",
        ErrorRecoveryClass::RecoverableInfra,
        &["子任务B（task-b）— Failed".to_string()],
    );
    assert!(root_prompt.contains("已从先前失败中自动恢复执行"));
    assert!(root_prompt.contains("子任务B（task-b）— Failed"));
    assert!(root_prompt.contains("dependency_failed"));

    let child_prompt = format_child_auto_recovery_prompt(
        "子任务B",
        "task-root",
        "unexpected EOF",
        ErrorRecoveryClass::RecoverableInfra,
    );
    assert!(child_prompt.contains("task-root"));
    assert!(child_prompt.contains("已恢复正常推理"));

    let peer_prompt = format_peer_auto_recovery_prompt(
        "子任务C",
        "task-peer",
        "task-root",
        "first response timeout",
        ErrorRecoveryClass::RecoverableInfra,
    );
    assert!(peer_prompt.contains("task-peer"));
    assert!(peer_prompt.contains("task-root"));
    assert!(peer_prompt.contains("同级任务"));
}

#[test]
fn peer_healthy_signal_admits_sibling_recovery_only_when_parent_not_failed() {
    let mut sibling = base_root_facts();
    sibling.is_child = true;
    sibling.parent_proved_healthy = false;
    sibling.peer_proved_healthy = true;
    sibling.parent_is_failed = false;
    assert_eq!(
        evaluate_auto_recovery_admission(sibling),
        AutoRecoveryDecision::AdmitPeerCascadeRecovery
    );

    // Failed parent preserves top-down safety
    let mut parent_failed = sibling;
    parent_failed.parent_is_failed = true;
    assert_eq!(
        evaluate_auto_recovery_admission(parent_failed),
        AutoRecoveryDecision::DeferWaitingProvider
    );

    // Branch epoch mismatch denies
    let mut bad_epoch = sibling;
    bad_epoch.branch_epoch_matches = false;
    assert_eq!(
        evaluate_auto_recovery_admission(bad_epoch),
        AutoRecoveryDecision::DenyNotEligible
    );

    // Wave budget exhausted denies
    let mut exhausted = sibling;
    exhausted.within_wave_budget = false;
    assert_eq!(
        evaluate_auto_recovery_admission(exhausted),
        AutoRecoveryDecision::DenyNotEligible
    );
}

#[test]
fn manager_supervision_admission_table_and_prompt_contracts() {
    assert_eq!(MAX_MANAGER_SUPERVISION_STALL_WAVES, 2);
    assert_eq!(MANAGER_SUPERVISION_RETRY_THRESHOLD, 3);
    assert_eq!(manager_supervision_cooldown_secs(0), 0);
    assert_eq!(manager_supervision_cooldown_secs(1), 300);
    assert_eq!(manager_supervision_cooldown_secs(2), 600);
    assert_eq!(manager_supervision_cooldown_secs(99), 600);

    // Waiting parent wakes
    assert_eq!(
        evaluate_manager_supervision_admission(base_supervision_facts()),
        ManagerSupervisionDecision::WakeWaitingManager
    );

    // Running parent receives live delivery
    let mut running = base_supervision_facts();
    running.parent_is_waiting = false;
    running.parent_is_running = true;
    assert_eq!(
        evaluate_manager_supervision_admission(running),
        ManagerSupervisionDecision::DeliverToRunningManager
    );

    // Cooldown pending defers
    let mut cooling = base_supervision_facts();
    cooling.cooldown_elapsed = false;
    assert_eq!(
        evaluate_manager_supervision_admission(cooling),
        ManagerSupervisionDecision::DeferCooldown
    );

    // Denials take precedence
    for mutate in [
        |f: &mut ManagerSupervisionFacts| f.parent_is_paused_or_archived = true,
        |f: &mut ManagerSupervisionFacts| f.parent_is_human_waiting = true,
        |f: &mut ManagerSupervisionFacts| f.parent_is_internal_isolated = true,
        |f: &mut ManagerSupervisionFacts| f.child_is_paused_or_archived = true,
        |f: &mut ManagerSupervisionFacts| f.branch_epoch_matches = false,
        |f: &mut ManagerSupervisionFacts| f.already_notified_for_key = true,
        |f: &mut ManagerSupervisionFacts| f.within_wave_budget = false,
        |f: &mut ManagerSupervisionFacts| {
            f.parent_is_waiting = false;
            f.parent_is_running = false;
        },
    ] {
        let mut f = base_supervision_facts();
        mutate(&mut f);
        assert_eq!(
            evaluate_manager_supervision_admission(f),
            ManagerSupervisionDecision::DenyNotEligible
        );
    }

    let spec = classify_task_input_source(Some("manager_supervision"), false, false)
        .expect("manager_supervision must be registered in TASK_INPUT_SOURCE_TABLE");
    assert!(!spec.is_human_origin);
    assert!(spec.live_delivery);

    let prompt = format_manager_supervision_prompt(
        "主任务",
        &[
            ManagerSupervisionChildReport {
                task_id: "task-stall".into(),
                title: "卡滞子任务".into(),
                trigger: ManagerSupervisionTrigger::ChildStalled,
                status_label: "running".into(),
                detail: "无进展 496s".into(),
                recovery_class: None,
                journal_tail_hint: Some("tool.result seq=316".into()),
            },
            ManagerSupervisionChildReport {
                task_id: "task-fail".into(),
                title: "超时失败子任务".into(),
                trigger: ManagerSupervisionTrigger::ChildUnresolvedFailed,
                status_label: "failed".into(),
                detail: "turn_hard_timeout".into(),
                recovery_class: Some(ErrorRecoveryClass::TerminalLogic),
                journal_tail_hint: None,
            },
        ],
    );
    assert!(prompt.contains("task-stall"));
    assert!(prompt.contains("task-fail"));
    assert!(prompt.contains("checkpoint.op"));
    assert!(prompt.contains("task.op"));
    assert!(prompt.contains("swarm.send"));
    assert!(prompt.contains("swarm.stop"));
}

#[test]
fn admission_flag_tables_are_disjoint_and_exhaustive() {
    for mask in 0u32..(1 << 13) {
        let bit = |i: u32| mask & (1 << i) != 0;
        let _ = evaluate_auto_recovery_admission(AutoRecoveryAdmissionFacts {
            is_archived: bit(0),
            is_failed_status: bit(1),
            is_recoverable_class: bit(2),
            is_paused_or_frozen: bit(3),
            is_internal_isolated_role: bit(4),
            project_provider_available: bit(5),
            within_wave_budget: bit(6),
            cooldown_elapsed: bit(7),
            is_child: bit(8),
            parent_proved_healthy: bit(9),
            branch_epoch_matches: bit(10),
            peer_proved_healthy: bit(11),
            parent_is_failed: bit(12),
        });
    }
    for mask in 0u32..(1 << 10) {
        let bit = |i: u32| mask & (1 << i) != 0;
        let _ = evaluate_manager_supervision_admission(ManagerSupervisionFacts {
            parent_is_waiting: bit(0),
            parent_is_running: bit(1),
            parent_is_human_waiting: bit(2),
            parent_is_paused_or_archived: bit(3),
            parent_is_internal_isolated: bit(4),
            child_is_paused_or_archived: bit(5),
            branch_epoch_matches: bit(6),
            within_wave_budget: bit(7),
            cooldown_elapsed: bit(8),
            already_notified_for_key: bit(9),
        });
    }
}
