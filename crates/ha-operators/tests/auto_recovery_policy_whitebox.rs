use ha_operators::fsm::{
    auto_recovery_cooldown_secs, classify_error_recovery_class, classify_task_input_source,
    evaluate_auto_recovery_admission, format_child_auto_recovery_prompt,
    format_root_auto_recovery_prompt, AutoRecoveryAdmissionFacts, AutoRecoveryDecision,
    MAX_AUTO_RECOVERY_WAVES,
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
}
