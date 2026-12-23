use ha_operators::fsm::managed_exec_fsm_op::{
    managed_exec_kind_label, managed_exec_status_zh,
};
use ha_operators::fsm::tech_master_evolution_fsm_op::evolution_status_label;
use ha_types::{ManagedExecKind, ManagedExecStatus};

#[test]
fn batch26_managed_exec_status_labels_are_table_driven() {
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::Running), "运行中");
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::Succeeded), "成功");
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::Failed), "失败");
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::TimedOut), "超时");
    assert_eq!(managed_exec_status_zh(ManagedExecStatus::Cancelled), "已取消");
    assert_eq!(
        managed_exec_status_zh(ManagedExecStatus::InterruptedByRestart),
        "因服务重启中断"
    );
}

#[test]
fn batch26_managed_exec_kind_labels_are_table_driven() {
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
fn batch26_evolution_status_labels_are_table_driven() {
    use ha_operators::fsm::tech_master_evolution_fsm_op::EvolutionStatus;
    assert_eq!(evolution_status_label(EvolutionStatus::Base), "base");
    assert_eq!(evolution_status_label(EvolutionStatus::Confirmed), "confirmed");
    assert_eq!(evolution_status_label(EvolutionStatus::Verifying), "verifying");
    assert_eq!(
        evolution_status_label(EvolutionStatus::RolledBack),
        "rolled_back"
    );
}