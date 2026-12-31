//! Kernel-local selected-task entry. No transport is installed by this module.

use super::{err_text, KernelToolCtx};
use ha_operators::fsm::AgentErrorCode;

const TRANSPORT_UNAVAILABLE: &str = "selected-task transport capability unavailable";

pub(super) fn op_task_delegate_selected(_: &KernelToolCtx<'_>) -> Result<String, String> {
    Err(err_text(
        AgentErrorCode::OperationFailed,
        TRANSPORT_UNAVAILABLE,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::RoleSurfaceMask;
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::ToolCall;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn selected_task_kernel_entry_refuses_without_transport() {
        const NAME: &str = "task.delegate_selected";
        const HOLDER: &str = "proj-selected-task:explicit";
        let dir = tempfile::tempdir_in(ha_types::test_tmp_root()).expect("test data root");
        let config = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.path().to_owned()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(config, true);
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "Selected task fixture".into(),
                    directive: "Verify the local refusal".into(),
                    project_id: Some("proj-selected-task".into()),
                    creator_id: Some("human".into()),
                    initial_owner: Some(HOLDER.into()),
                    agent_key: Some(HOLDER.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create fixture task");
        let snap = &created.snapshot;
        let call = ToolCall {
            call_id: "selected-task-call".into(),
            name: NAME.into(),
            arguments: BTreeMap::from([
                ("request_id".into(), json!("selected-task-test")),
                ("target".into(), json!("gemini")),
                ("prompt".into(), json!("local fixture")),
            ]),
        };
        let contract = ha_config::lookup_op_contract(NAME).expect("canonical schema row");
        assert!(!contract.expose_to_model);
        assert_eq!(contract.roles, RoleSurfaceMask::NONE);
        assert_eq!(contract.hot_roles, RoleSurfaceMask::NONE);
        assert!(ha_operators::tool_ops::core_tool_definitions_slice()
            .iter()
            .all(|tool| tool.name != NAME));
        assert!(!ha_config::authorized_tools_for_mask(RoleSurfaceMask::EXPLICIT).contains(&NAME));
        assert_eq!(
            contract
                .params
                .iter()
                .map(|p| (p.name, p.required))
                .collect::<Vec<_>>(),
            [("request_id", true), ("target", true), ("prompt", true)]
        );

        let result = rt
            .handle_kernel_tool(&snap.task_id, snap, HOLDER, &call, &[])
            .await
            .expect("registered kernel handler");
        assert_eq!(result.name, NAME);
        assert!(!result.ok);
        assert!(result.output.contains(TRANSPORT_UNAVAILABLE));
    }
}
