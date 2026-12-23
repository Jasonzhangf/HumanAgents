// @chip:circuit-pure
use ha_config::{
    build_cold_tool_index_for_mask, compile_param_schema, compile_param_schema_l1_for_mask,
    lookup_op_contract, OpExecClass, RoleSurfaceMask, OPERATION_CONTRACT_TABLE,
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

/// Layer-1 hot role-scoped model-exposed tool schemas filtering both tools and parameters
/// by `RoleSurfaceMask` and `is_active_ceo_node`. Verbose parameter descriptions are stripped
/// in L1 and served on demand via `tool.help`; `tool.help` carries the static cold-group index
/// so `tools[]` stays byte-0 static per role.
pub fn core_tool_definitions_for_mask_with_ceo(
    mask: RoleSurfaceMask,
    is_active_ceo_node: bool,
) -> Vec<ToolDefinition> {
    let cold_index = build_cold_tool_index_for_mask(mask, is_active_ceo_node);
    OPERATION_CONTRACT_TABLE
        .iter()
        .filter(|row| {
            row.expose_to_model
                && row.hot_roles.contains(mask)
                && (is_active_ceo_node || !row.requires_active_ceo_node)
        })
        .map(|row| {
            let description = (row.name == "tool.help" && !cold_index.is_empty())
                .then(|| format!("{}\n{}", row.description, cold_index))
                .unwrap_or_else(|| row.description.to_string());
            ToolDefinition {
                name: row.name.to_string(),
                description,
                parameters: compile_param_schema_l1_for_mask(row.params, mask),
            }
        })
        .collect()
}

/// Role-scoped model-exposed Layer-1 hot tool schemas (assuming active CEO node).
pub fn core_tool_definitions_for_mask(mask: RoleSurfaceMask) -> Vec<ToolDefinition> {
    core_tool_definitions_for_mask_with_ceo(mask, true)
}

pub fn core_tool_definitions_for_role(role: ConsoleAgentRole) -> Vec<ToolDefinition> {
    crate::fsm::turn_tool_policy_op::resolve_role_tool_definitions(role, None)
}

pub fn is_pure_readonly_tool(name: &str) -> bool {
    ["file.read", "fs.read_batch", "list_dir", "find_by_name", "grep_search"].contains(&name)
        || lookup_op_contract(name)
            .map(|r| r.exec_class == OpExecClass::PureReadonly)
            .unwrap_or(false)
}

pub fn is_permission_block_error(res: &ToolResult) -> bool {
    !res.ok && res.semantic.as_ref().is_some_and(|s| s.permission_blocked)
}
