use crate::op_contract_table::{
    lookup_acp_op_contract, lookup_http_ui_op_contract, lookup_op_contract,
    lookup_tool_group, lookup_tool_group_by_code, OpContractRow, ParamSpec, ParamType,
    RoleSurfaceMask, OPERATION_CONTRACT_TABLE, TOOL_GROUP_TABLE,
};
use ha_types::ConsoleAgentRole;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

include!(concat!(env!("OUT_DIR"), "/compiled_op_lists.rs"));

pub fn authorized_tools_for_mask(bit: RoleSurfaceMask) -> &'static [&'static str] {
    match bit {
        RoleSurfaceMask::CEO => TOOLS_CEO,
        RoleSurfaceMask::EXPLICIT => TOOLS_EXPLICIT,
        RoleSurfaceMask::PATROL => TOOLS_PATROL,
        RoleSurfaceMask::IMPLICIT => TOOLS_IMPLICIT,
        RoleSurfaceMask::MEMORY => TOOLS_MEMORY,
        RoleSurfaceMask::AUDITOR => TOOLS_AUDITOR,
        RoleSurfaceMask::SUB_REVIEWER => TOOLS_SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR => TOOLS_SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER => TOOLS_SUB_WORKER,
        RoleSurfaceMask::DESIGN_AUTHOR => TOOLS_DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY => TOOLS_DESIGN_READONLY,
        _ => &[],
    }
}

pub fn model_exposed_tools_for_mask(bit: RoleSurfaceMask) -> &'static [&'static str] {
    match bit {
        RoleSurfaceMask::CEO => MODEL_TOOLS_CEO,
        RoleSurfaceMask::EXPLICIT => MODEL_TOOLS_EXPLICIT,
        RoleSurfaceMask::PATROL => MODEL_TOOLS_PATROL,
        RoleSurfaceMask::IMPLICIT => MODEL_TOOLS_IMPLICIT,
        RoleSurfaceMask::MEMORY => MODEL_TOOLS_MEMORY,
        RoleSurfaceMask::AUDITOR => MODEL_TOOLS_AUDITOR,
        RoleSurfaceMask::SUB_REVIEWER => MODEL_TOOLS_SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR => MODEL_TOOLS_SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER => MODEL_TOOLS_SUB_WORKER,
        RoleSurfaceMask::DESIGN_AUTHOR => MODEL_TOOLS_DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY => MODEL_TOOLS_DESIGN_READONLY,
        _ => &[],
    }
}

pub fn hot_tools_for_mask(bit: RoleSurfaceMask) -> &'static [&'static str] {
    match bit {
        RoleSurfaceMask::CEO => HOT_TOOLS_CEO,
        RoleSurfaceMask::EXPLICIT => HOT_TOOLS_EXPLICIT,
        RoleSurfaceMask::PATROL => HOT_TOOLS_PATROL,
        RoleSurfaceMask::IMPLICIT => HOT_TOOLS_IMPLICIT,
        RoleSurfaceMask::MEMORY => HOT_TOOLS_MEMORY,
        RoleSurfaceMask::AUDITOR => HOT_TOOLS_AUDITOR,
        RoleSurfaceMask::SUB_REVIEWER => HOT_TOOLS_SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR => HOT_TOOLS_SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER => HOT_TOOLS_SUB_WORKER,
        RoleSurfaceMask::DESIGN_AUTHOR => HOT_TOOLS_DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY => HOT_TOOLS_DESIGN_READONLY,
        _ => &[],
    }
}

pub fn default_allowed_tools(role: ConsoleAgentRole) -> &'static [&'static str] {
    match role {
        ConsoleAgentRole::Ceo => TOOLS_CEO,
        ConsoleAgentRole::Explicit => TOOLS_EXPLICIT,
        ConsoleAgentRole::Patrol => TOOLS_PATROL,
        ConsoleAgentRole::Implicit => TOOLS_IMPLICIT,
        ConsoleAgentRole::Memory => TOOLS_MEMORY,
        ConsoleAgentRole::Auditor => TOOLS_AUDITOR,
    }
}

fn compile_param_schema_filtered(
    params: &[ParamSpec],
    mask: Option<RoleSurfaceMask>,
    include_desc: bool,
) -> Value {
    let mut props = Map::with_capacity(params.len());
    let mut required = Vec::new();
    for p in params {
        if let Some(role_mask) = mask {
            if !p.visible_roles.contains(role_mask) {
                continue;
            }
        }
        let mut field = match p.ty {
            ParamType::Str => json!({ "type": "string" }),
            ParamType::Int => json!({ "type": "integer" }),
            ParamType::Num => json!({ "type": "number" }),
            ParamType::Bool => json!({ "type": "boolean" }),
            ParamType::StrEnum(vals) => json!({ "type": "string", "enum": vals }),
            ParamType::StrArray => json!({ "type": "array", "items": { "type": "string" } }),
            ParamType::IntArray => json!({ "type": "array", "items": { "type": "integer" } }),
            ParamType::BoolMap => {
                json!({ "type": "object", "additionalProperties": { "type": "boolean" } })
            }
            ParamType::StrMap => {
                json!({ "type": "object", "additionalProperties": { "type": "string" } })
            }
            ParamType::AnyObj => json!({ "type": "object" }),
            ParamType::Obj(sub) => compile_param_schema_filtered(sub, mask, include_desc),
            ParamType::ObjArray(sub) => json!({
                "type": "array",
                "items": compile_param_schema_filtered(sub, mask, include_desc),
            }),
        };
        if include_desc && !p.desc.is_empty() {
            if let Some(obj) = field.as_object_mut() {
                obj.insert("description".into(), Value::String(p.desc.into()));
            }
        }
        props.insert(p.name.into(), field);
        if p.required {
            required.push(Value::String(p.name.into()));
        }
    }
    let mut root = Map::with_capacity(3);
    root.insert("type".into(), Value::String("object".into()));
    root.insert("properties".into(), Value::Object(props));
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    Value::Object(root)
}

pub fn compile_param_schema(params: &[ParamSpec]) -> Value {
    compile_param_schema_filtered(params, None, true)
}

pub fn compile_param_schema_for_mask(params: &[ParamSpec], mask: RoleSurfaceMask) -> Value {
    compile_param_schema_filtered(params, Some(mask), true)
}

/// Compact Layer-1 parameter schema: preserves types, enums, required flags, and role-scoped
/// properties while omitting verbose per-parameter description prose (available via `tool.help`).
pub fn compile_param_schema_l1_for_mask(params: &[ParamSpec], mask: RoleSurfaceMask) -> Value {
    compile_param_schema_filtered(params, Some(mask), false)
}

fn is_authorized_model_row(row: &OpContractRow, mask: RoleSurfaceMask, is_active_ceo_node: bool) -> bool {
    row.expose_to_model
        && row.roles.contains(mask)
        && (is_active_ceo_node || !row.requires_active_ceo_node)
}

/// Static Layer-1 index of authorized Layer-2 cold tools grouped by `TOOL_GROUP_TABLE`.
/// Appended to `tool.help`'s description once per role so `tools[]` stays byte-0 static.
pub fn build_cold_tool_index_for_mask(mask: RoleSurfaceMask, is_active_ceo_node: bool) -> String {
    let mut lines = Vec::new();
    for grp in TOOL_GROUP_TABLE {
        let names: Vec<&str> = OPERATION_CONTRACT_TABLE
            .iter()
            .filter(|r| {
                is_authorized_model_row(r, mask, is_active_ceo_node)
                    && !r.hot_roles.contains(mask)
                    && r.group == grp.id
            })
            .map(|r| r.name)
            .collect();
        if !names.is_empty() {
            lines.push(format!("  - {}: {}", grp.code, names.join(", ")));
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "Cold groups (tool.help(group=...) for schemas/examples, tool.call(name, arguments) to run):\n{}",
            lines.join("\n")
        )
    }
}

fn render_tool_help_entry(row: &OpContractRow, mask: RoleSurfaceMask) -> Value {
    let tier = if row.hot_roles.contains(mask) {
        "hot"
    } else {
        "cold"
    };
    let group_code = lookup_tool_group(row.group).code;
    let mut entry = json!({
        "name": row.name,
        "group": group_code,
        "tier": tier,
        "execClass": format!("{:?}", row.exec_class),
        "description": row.description,
        "parameters": compile_param_schema_for_mask(row.params, mask),
    });
    if !row.l2_guide.is_empty() {
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("l2Guide".into(), Value::String(row.l2_guide.into()));
        }
    }
    entry
}

/// On-demand Layer-2 documentation resolver driven strictly by `OPERATION_CONTRACT_TABLE`.
pub fn render_tool_help_json(
    mask: RoleSurfaceMask,
    is_active_ceo_node: bool,
    group: Option<&str>,
    names: &[String],
) -> Value {
    let authorized: Vec<&OpContractRow> = OPERATION_CONTRACT_TABLE
        .iter()
        .filter(|r| is_authorized_model_row(r, mask, is_active_ceo_node))
        .collect();

    if !names.is_empty() {
        let mut tools = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut missing = Vec::new();
        for raw in names {
            let q = raw.trim();
            if q.is_empty() {
                continue;
            }
            if let Some(row) = authorized
                .iter()
                .copied()
                .find(|r| r.name == q || r.aliases.contains(&q))
            {
                if seen.insert(row.name) {
                    tools.push(render_tool_help_entry(row, mask));
                }
            } else {
                missing.push(q.to_string());
            }
        }
        let mut out = json!({
            "ok": true,
            "tools": tools,
        });
        if !missing.is_empty() {
            if let Some(obj) = out.as_object_mut() {
                obj.insert("notFoundOrUnauthorized".into(), json!(missing));
            }
        }
        return out;
    }

    if let Some(raw_group) = group.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all")) {
        let Some(grp) = lookup_tool_group_by_code(raw_group) else {
            let available: Vec<&str> = TOOL_GROUP_TABLE
                .iter()
                .filter(|g| authorized.iter().any(|r| r.group == g.id))
                .map(|g| g.code)
                .collect();
            return json!({
                "ok": false,
                "error": format!("unknown tool group `{raw_group}`"),
                "availableGroups": available,
            });
        };
        let tools: Vec<Value> = authorized
            .iter()
            .copied()
            .filter(|r| r.group == grp.id)
            .map(|r| render_tool_help_entry(r, mask))
            .collect();
        return json!({
            "ok": true,
            "group": grp.code,
            "summary": grp.summary,
            "tools": tools,
        });
    }

    let groups: Vec<Value> = TOOL_GROUP_TABLE
        .iter()
        .filter_map(|grp| {
            let mut hot = Vec::new();
            let mut cold = Vec::new();
            for r in authorized.iter().copied().filter(|r| r.group == grp.id) {
                if r.hot_roles.contains(mask) {
                    hot.push(r.name);
                } else {
                    cold.push(r.name);
                }
            }
            if hot.is_empty() && cold.is_empty() {
                None
            } else {
                Some(json!({
                    "code": grp.code,
                    "summary": grp.summary,
                    "hotTools": hot,
                    "coldTools": cold,
                }))
            }
        })
        .collect();
    json!({
        "ok": true,
        "groups": groups,
    })
}

/// Shared JSON operation argument extractor across HTTP UI, ACP, and runtime channels.
pub use ha_types::{JsonFieldMap, JsonOpArgs};

fn validate_single_param_value(op_name: &str, spec: &ParamSpec, val: &Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    let ok = match spec.ty {
        ParamType::Str | ParamType::StrEnum(_) => val.is_string(),
        ParamType::Int => val.is_i64() || val.is_u64(),
        ParamType::Num => val.is_number(),
        ParamType::Bool => val.is_boolean(),
        ParamType::StrArray => val.as_array().is_some_and(|arr| {
            arr.iter()
                .all(|it| it.is_string() || it.get("label").and_then(Value::as_str).is_some())
        }),
        ParamType::IntArray => val
            .as_array()
            .is_some_and(|arr| arr.iter().all(|it| it.is_i64() || it.is_u64())),
        ParamType::BoolMap => val
            .as_object()
            .is_some_and(|obj| obj.values().all(Value::is_boolean)),
        ParamType::StrMap => val
            .as_object()
            .is_some_and(|obj| obj.values().all(Value::is_string)),
        ParamType::AnyObj => val.is_object(),
        ParamType::Obj(sub) => {
            if !val.is_object() {
                false
            } else {
                validate_op_params_value(op_name, sub, val)?;
                true
            }
        }
        ParamType::ObjArray(sub) => {
            let Some(arr) = val.as_array() else {
                return Err(format!(
                    "invalid `{}` for `{op_name}`: expected array of objects",
                    spec.name
                ));
            };
            for item in arr {
                if !item.is_object() {
                    return Err(format!(
                        "invalid `{}` item for `{op_name}`: expected object",
                        spec.name
                    ));
                }
                validate_op_params_value(op_name, sub, item)?;
            }
            true
        }
    };
    if !ok {
        return Err(format!(
            "invalid parameter type for `{}` in `{op_name}`",
            spec.name
        ));
    }
    Ok(())
}

fn has_alias_satisfied<'a>(
    params: &[ParamSpec],
    primary: &str,
    mut lookup: impl FnMut(&str) -> Option<&'a Value>,
) -> bool {
    params.iter().any(|cand| {
        cand.name != primary
            && cand.desc.contains("Alias for ")
            && cand.desc.contains(primary)
            && lookup(cand.name).is_some_and(|v| !v.is_null())
    })
}

/// Shared cross-channel parameter validator driven directly by `ParamSpec`.
pub fn validate_op_params_value(
    op_name: &str,
    params: &[ParamSpec],
    args: &Value,
) -> Result<(), String> {
    if params.is_empty() {
        return Ok(());
    }
    let Some(map) = args.as_object() else {
        if args.is_null() && params.iter().all(|p| !p.required) {
            return Ok(());
        }
        return Err(format!("invalid arguments for `{op_name}`: expected JSON object"));
    };
    for spec in params {
        match map.get(spec.name) {
            Some(v) if !v.is_null() => validate_single_param_value(op_name, spec, v)?,
            _ if spec.required => {
                if !has_alias_satisfied(params, spec.name, |k| map.get(k)) {
                    return Err(format!("missing required `{}` field", spec.name));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn validate_op_param_types_map(
    op_name: &str,
    params: &[ParamSpec],
    args: &BTreeMap<String, Value>,
) -> Result<(), String> {
    for spec in params {
        if let Some(v) = args.get(spec.name) {
            if !v.is_null() {
                validate_single_param_value(op_name, spec, v)?;
            }
        }
    }
    Ok(())
}

pub fn validate_kernel_tool_args(
    tool_name: &str,
    args: &BTreeMap<String, Value>,
) -> Result<(), String> {
    let Some(row) = lookup_op_contract(tool_name) else {
        return Ok(());
    };
    validate_op_param_types_map(tool_name, row.params, args)
}

pub fn validate_http_ui_op_args(route: &str, body: &Value) -> Result<(), String> {
    let Some(row) = lookup_http_ui_op_contract(route) else {
        return Err(format!("unregistered HTTP UI operation contract: {route}"));
    };
    validate_op_params_value(route, row.params, body)
}

pub fn validate_acp_op_args(method: &str, params: &Value) -> Result<(), String> {
    let Some(row) = lookup_acp_op_contract(method) else {
        return Err(format!("unregistered ACP operation contract: {method}"));
    };
    validate_op_params_value(method, row.params, params)
}
