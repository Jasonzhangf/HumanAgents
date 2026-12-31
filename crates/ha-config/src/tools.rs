use crate::op_contract_table::{
    lookup_acp_op_contract, lookup_http_ui_op_contract, lookup_op_contract, ParamSpec, ParamType,
    RoleSurfaceMask,
};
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
        RoleSurfaceMask::TECH_MASTER => TOOLS_TECH_MASTER,
        RoleSurfaceMask::SUB_REVIEWER => TOOLS_SUB_REVIEWER,
        RoleSurfaceMask::SUB_AUDITOR => TOOLS_SUB_AUDITOR,
        RoleSurfaceMask::SUB_WORKER => TOOLS_SUB_WORKER,
        RoleSurfaceMask::SUB_TECH_MASTER => TOOLS_SUB_TECH_MASTER,
        RoleSurfaceMask::DESIGN_AUTHOR => TOOLS_DESIGN_AUTHOR,
        RoleSurfaceMask::DESIGN_READONLY => TOOLS_DESIGN_READONLY,
        _ => &[],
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
            ParamType::StrMapEnum(vals) => {
                json!({ "type": "object", "additionalProperties": { "type": "string", "enum": vals } })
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
/// properties while omitting verbose per-parameter description prose.
pub fn compile_param_schema_l1_for_mask(params: &[ParamSpec], mask: RoleSurfaceMask) -> Value {
    compile_param_schema_filtered(params, Some(mask), false)
}

/// Shared JSON operation argument extractor across HTTP UI, ACP, and runtime channels.
pub use ha_types::{JsonFieldMap, JsonOpArgs};

// @table:protocols id=ha_config.polymorphic_param_bypass object=ParamSpec direction=inbound protocol=polymorphic-param
const POLYMORPHIC_PARAM_BYPASS_TABLE: &[(&str, bool)] = &[
    ("closeoutChecklist", true),
    ("learned", true),
    ("note", true),
];

fn is_polymorphic_param_bypass(name: &str) -> bool {
    appsdk_table_engine::find_rule(POLYMORPHIC_PARAM_BYPASS_TABLE, |row| row.0 == name)
        .expect("POLYMORPHIC_PARAM_BYPASS_TABLE must have unique keys")
        .is_some_and(|row| row.1)
}

fn validate_single_param_value(op_name: &str, spec: &ParamSpec, val: &Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    if is_polymorphic_param_bypass(spec.name) {
        return Ok(());
    }
    if spec.name == "needsUserCorrection" {
        let valid_flag = val.is_boolean() || val.as_i64().is_some_and(|n| n == 0 || n == 1);
        return if valid_flag {
            Ok(())
        } else {
            Err(format!(
                "invalid parameter type for `{}` in `{op_name}`: expected boolean or 0/1",
                spec.name
            ))
        };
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
        ParamType::StrMap | ParamType::StrMapEnum(_) => val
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
            _ if spec.required
                && !has_alias_satisfied(params, spec.name, |k| map.get(k)) => {
                    return Err(format!("missing required `{}` field", spec.name));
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
