use ha_operators::runtime_policy_tables::{
    evolution_status_label, managed_exec_kind_label, managed_exec_status_zh,
};
use ha_types::{ManagedExecKind, ManagedExecStatus};
use ha_operators::fsm::tech_master_evolution_fsm_op::EvolutionStatus;

#[test]
fn batch27_common_policy_operator_owns_managed_exec_labels() {
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::Running), "运行中");
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::InterruptedByRestart), "因服务重启中断");
    assert_eq!(
        managed_exec_kind_label(ManagedExecKind::LocalShell, None),
        "local_shell"
    );
    assert_eq!(
        managed_exec_kind_label(ManagedExecKind::RemoteExec, Some("mac-studio")),
        "remote_exec(mac-studio)"
    );
    assert_eq!(
        managed_exec_kind_label(ManagedExecKind::RemoteExec, None),
        "remote_exec(unknown)"
    );
}

#[test]
fn batch27_common_policy_operator_owns_evolution_status_labels() {
    assert_eq!(evolution_status_label(EvolutionStatus::Base), "base");
    assert_eq!(evolution_status_label(EvolutionStatus::Confirmed), "confirmed");
    assert_eq!(evolution_status_label(EvolutionStatus::Verifying), "verifying");
    assert_eq!(evolution_status_label(EvolutionStatus::RolledBack), "rolled_back");
}

#[test]
fn batch27_fsm_modules_reuse_common_operator_without_duplicate_tables() {
    let _ = ha_operators::fsm::managed_exec_fsm_op::managed_exec_status_zh(ManagedExecStatus::Failed);
    let _ = ha_operators::fsm::managed_exec_fsm_op::managed_exec_kind_label(
        ManagedExecKind::LocalShell,
        None,
    );
    let _ = ha_operators::fsm::tech_master_evolution_fsm_op::evolution_status_label(
        EvolutionStatus::Base,
    );
}