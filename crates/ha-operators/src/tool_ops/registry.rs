use ha_config::{
    compile_param_schema, lookup_op_contract, OpExecClass, OPERATION_CONTRACT_TABLE,
};
use ha_types::{ConsoleAgentRole, ToolDefinition, ToolResult};

/// Canonical model-exposed tool schemas projected directly from `ha_config::OPERATION_CONTRACT_TABLE`.
pub fn core_tool_definitions() -> Vec<ToolDefinition> {
    OPERATION_CONTRACT_TABLE
        .iter()
        .filter(|row| row.expose_to_model)
        .map(|row| ToolDefinition {
            name: row.name.to_string(),
            description: row.description.to_string(),
            parameters: compile_param_schema(row.params),
        })
        .collect()
}

pub fn core_tool_definitions_for_role(_role: ConsoleAgentRole) -> Vec<ToolDefinition> {
    core_tool_definitions()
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
