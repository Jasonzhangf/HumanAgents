use ha_types::ToolDefinition;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const CONTROLLER_EXT_SOURCE: &str = include_str!("ha_pi_step_controller.mjs");
const CONTROLLER_EXT_FILENAME: &str = "ha-pi-step-controller.mjs";

/// Materializes the thin HumanAgent Pi step-controller extension under `<data_root>/runtime/`
/// (never inside any project workspace).
pub(crate) fn ensure_pi_step_controller_extension(data_root: &Path) -> Result<PathBuf, String> {
    let runtime_dir = data_root.join("runtime");
    std::fs::create_dir_all(&runtime_dir)
        .map_err(|e| format!("创建 Pi 运行时扩展目录失败：{e}"))?;
    let path = runtime_dir.join(CONTROLLER_EXT_FILENAME);
    let needs_write = match std::fs::read_to_string(&path) {
        Ok(existing) => existing != CONTROLLER_EXT_SOURCE,
        Err(_) => true,
    };
    if needs_write {
        ha_types::atomic_write_str(&path, CONTROLLER_EXT_SOURCE)
            .map_err(|e| format!("写入 Pi step controller 扩展失败：{e}"))?;
    }
    Ok(path)
}

/// Built-in HumanAgent filesystem/shell tool names superseded by Pi's native tools.
fn is_pi_builtin_superseded_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "write_file"
            | "edit_file"
            | "run_command"
            | "list_dir"
            | "search_files"
            | "grep_files"
            | "find_files"
    )
}

/// Builds the serialized `HA_PI_KERNEL_TOOLS_JSON` descriptor list plus a prompt-friendly
/// `(wire_name, kernel_name)` table so the model knows exact `ha_*` tool names.
pub(crate) fn build_pi_kernel_tool_descriptors(
    tools: &[ToolDefinition],
) -> Result<(String, Vec<(String, String)>), String> {
    let mut descriptors = Vec::new();
    let mut mapping = Vec::new();
    for tool in tools {
        if is_pi_builtin_superseded_tool(&tool.name) {
            continue;
        }
        let wire_name = ha_operators::pi_cli_op::encode_pi_kernel_tool_name(&tool.name);
        descriptors.push(json!({
            "wireName": wire_name,
            "kernelName": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        }));
        mapping.push((wire_name, tool.name.clone()));
    }
    let json_str = Value::Array(descriptors).to_string();
    Ok((json_str, mapping))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_fs_shell_builtins_and_encodes_kernel_tools() {
        let tools = vec![
            ToolDefinition {
                name: "read_file".into(),
                description: "read".into(),
                parameters: json!({"type": "object"}),
            },
            ToolDefinition {
                name: "turn.end".into(),
                description: "finish turn".into(),
                parameters: json!({"type": "object"}),
            },
            ToolDefinition {
                name: "review.write_report".into(),
                description: "write report".into(),
                parameters: json!({"type": "object"}),
            },
        ];
        let (raw, mapping) = build_pi_kernel_tool_descriptors(&tools).unwrap();
        assert_eq!(
            mapping,
            vec![
                ("ha_turn_end".into(), "turn.end".into()),
                ("ha_review_write_report".into(), "review.write_report".into()),
            ]
        );
        assert!(raw.contains("ha_turn_end"));
        assert!(!raw.contains("read_file"));
    }
}
