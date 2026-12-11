use ha_config::{
    compile_param_schema, lookup_op_contract, lookup_task_create_variant, OpExecClass,
    TaskCreateSchemaTier, OPERATION_CONTRACT_TABLE,
};
use ha_types::{ConsoleAgentRole, ToolDefinition, ToolResult};

/// Canonical tool schema table projected directly from `ha_config::OPERATION_CONTRACT_TABLE`.
pub fn core_tool_definitions() -> Vec<ToolDefinition> {
    core_tool_definitions_for_role(ConsoleAgentRole::Implicit)
}

fn task_create_tier_for_role(role: ConsoleAgentRole) -> TaskCreateSchemaTier {
    let policy = crate::fsm::lookup_role_policy(role, None, false);
    if policy.is_control_plane_slot {
        TaskCreateSchemaTier::ManagerControlPlane
    } else if policy.profile == crate::fsm::RoleProfileId::Patrol {
        TaskCreateSchemaTier::PatrolLocal
    } else {
        TaskCreateSchemaTier::ImplicitOrchestrator
    }
}

pub fn core_tool_definitions_for_role(role: ConsoleAgentRole) -> Vec<ToolDefinition> {
    let tc_variant = lookup_task_create_variant(task_create_tier_for_role(role));
    OPERATION_CONTRACT_TABLE
        .iter()
        .map(|row| {
            let (desc, params) = if row.name == "task.create" {
                (tc_variant.description, tc_variant.params)
            } else {
                (row.description, row.params)
            };
            ToolDefinition {
                name: row.name.to_string(),
                description: desc.to_string(),
                parameters: compile_param_schema(params),
            }
        })
        .collect()
}

pub fn is_pure_readonly_tool(name: &str) -> bool {
    if matches!(name, "file.read" | "list_dir" | "find_by_name" | "grep_search") {
        return true;
    }
    lookup_op_contract(name)
        .map(|r| r.exec_class == OpExecClass::PureReadonly)
        .unwrap_or(false)
}

pub fn is_permission_block_error(res: &ToolResult) -> bool {
    if res
        .semantic
        .as_ref()
        .map(|s| s.permission_blocked)
        .unwrap_or(false)
    {
        return true;
    }
    let lower = res.output.to_ascii_lowercase();
    lower.starts_with("sandbox:")
        || lower.starts_with("safety guard")
        || lower.starts_with("turbo safety guard")
        || lower.contains("permission denied (os error 13)")
        || lower.contains("eacces")
}
