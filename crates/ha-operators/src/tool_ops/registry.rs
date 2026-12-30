// @chip:circuit-pure
use crate::tool_ops::vdag_op::{is_high_density_mux_operator, HIGH_DENSITY_OP_LOWERING_TABLE};
use ha_config::{
    allowed_swarm_roles_for_mask, compile_param_schema, compile_param_schema_for_mask,
    compile_param_schema_l1_for_mask,
    lookup_op_contract, OpExecClass, RoleSurfaceMask, OPERATION_CONTRACT_TABLE,
};
use ha_types::{ConsoleAgentRole, ToolDefinition, ToolResult};
use serde_json::Value;

fn allowed_mux_actions_for_mask(
    mux_op: &str,
    mask: RoleSurfaceMask,
    is_active_ceo_node: bool,
) -> Vec<Value> {
    HIGH_DENSITY_OP_LOWERING_TABLE
        .iter()
        .filter(|entry| entry.mux_op == mux_op)
        .filter(|entry| {
            lookup_op_contract(entry.target_op).is_some_and(|target| {
                target.roles.contains(mask) && (is_active_ceo_node || !target.requires_active_ceo_node)
            })
        })
        .map(|entry| Value::String(entry.action.to_string()))
        .collect()
}

fn override_enum_prop(parameters: &mut Value, prop_name: &str, values: Vec<Value>) {
    let Some(field) = parameters
        .as_object_mut()
        .and_then(|root| root.get_mut("properties"))
        .and_then(Value::as_object_mut)
        .and_then(|props| props.get_mut(prop_name))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    field.insert("enum".to_string(), Value::Array(values));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ToolSchemaProjectionRule {
    tool_name: &'static str,
    full_l1_desc: bool,
    inject_swarm_roles: bool,
}

// @table:decisions object=ToolSchemaProjection module=registry
const TOOL_SCHEMA_PROJECTION_TABLE: &[ToolSchemaProjectionRule] = &[
    ToolSchemaProjectionRule {
        tool_name: "checkpoint.op",
        full_l1_desc: true,
        inject_swarm_roles: false,
    },
    ToolSchemaProjectionRule {
        tool_name: "swarm.spawn",
        full_l1_desc: false,
        inject_swarm_roles: true,
    },
    ToolSchemaProjectionRule {
        tool_name: "swarm.op",
        full_l1_desc: false,
        inject_swarm_roles: true,
    },
];

fn lookup_schema_projection_rule(tool_name: &str) -> Option<&'static ToolSchemaProjectionRule> {
    appsdk_table_engine::find_rule(TOOL_SCHEMA_PROJECTION_TABLE, |r| r.tool_name == tool_name)
        .expect("TOOL_SCHEMA_PROJECTION_TABLE must be conflict-free")
}

fn project_tool_definition_for_mask(
    row: &ha_config::OpContractRow,
    mask: RoleSurfaceMask,
    is_active_ceo_node: bool,
) -> Option<ToolDefinition> {
    let proj = lookup_schema_projection_rule(row.name);
    let mut parameters = proj
        .is_some_and(|r| r.full_l1_desc)
        .then(|| compile_param_schema_for_mask(row.params, mask))
        .unwrap_or_else(|| compile_param_schema_l1_for_mask(row.params, mask));
    let is_mux = is_high_density_mux_operator(row.name);
    let mux_actions = is_mux.then(|| allowed_mux_actions_for_mask(row.name, mask, is_active_ceo_node));
    mux_actions
        .iter()
        .filter(|list| !list.is_empty())
        .for_each(|list| override_enum_prop(&mut parameters, "action", list.clone()));
    let swarm_role_values = proj.is_some_and(|r| r.inject_swarm_roles).then(|| {
        allowed_swarm_roles_for_mask(mask)
            .iter()
            .map(|r| Value::String((*r).to_string()))
            .collect::<Vec<_>>()
    });
    swarm_role_values.iter().for_each(|values| {
        override_enum_prop(&mut parameters, "role", values.clone());
        override_enum_prop(&mut parameters, "subagentRole", values.clone());
    });
    let keep = mux_actions.is_none_or(|list| !list.is_empty());
    keep.then(|| ToolDefinition {
        name: row.name.to_string(),
        description: row.description.to_string(),
        parameters,
    })
}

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

/// Universal model-exposed tool schemas filtering both tools and parameters
/// by `RoleSurfaceMask` and `is_active_ceo_node`.
pub fn core_tool_definitions_for_mask_with_ceo(
    mask: RoleSurfaceMask,
    is_active_ceo_node: bool,
) -> Vec<ToolDefinition> {
    OPERATION_CONTRACT_TABLE
        .iter()
        .filter(|row| {
            row.expose_to_model
                && row.hot_roles.contains(mask)
                && (is_active_ceo_node || !row.requires_active_ceo_node)
        })
        .filter_map(|row| project_tool_definition_for_mask(row, mask, is_active_ceo_node))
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
