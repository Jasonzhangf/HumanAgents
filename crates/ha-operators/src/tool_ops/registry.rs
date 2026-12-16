use ha_config::{
    compile_param_schema, lookup_op_contract, OpExecClass, OPERATION_CONTRACT_TABLE,
};
use ha_types::{ConsoleAgentRole, ToolDefinition, ToolResult};

/// Canonical model-exposed tool schemas projected directly from `ha_config::OPERATION_CONTRACT_TABLE`.
pub fn core_tool_definitions_slice() -> &'static [ToolDefinition] {
    static CACHE: std::sync::OnceLock<Vec<ToolDefinition>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            OPERATION_CONTRACT_TABLE
                .iter()
                .filter(|row| row.expose_to_model)
                .map(|row| ToolDefinition {
                    name: row.name.to_string(),
                    description: row.description.to_string(),
                    parameters: compile_param_schema(row.params),
                })
                .collect()
        })
        .as_slice()
}

pub fn core_tool_definitions() -> Vec<ToolDefinition> {
    core_tool_definitions_slice().to_vec()
}

pub fn core_tool_definitions_for_role(role: ConsoleAgentRole) -> Vec<ToolDefinition> {
    crate::fsm::turn_tool_policy_op::resolve_role_tool_definitions(role, None)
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
    !res.ok && res.semantic.as_ref().is_some_and(|s| s.permission_blocked)
}
