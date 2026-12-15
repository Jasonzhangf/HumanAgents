//! Shared tool wire-name encoding/decoding delegating to `agent_inference_chips::protocol::tool_wire`.

use crate::inference_bridge::{message_to_chip, tool_schema_to_chip};
use std::collections::BTreeMap;

/// Encodes dotted/non-conforming internal tool names (e.g. `file.read`, `code.search`) into
/// wire-compliant names matching `^[a-zA-Z0-9_-]+$` (`file__read`).
#[allow(dead_code)]
pub(crate) fn encode_codex_tool_name(name: &str) -> String {
    agent_inference_chips::protocol::tool_wire::encode_wire_tool_name(name)
}

/// Builds a wire-name -> canonical-internal-name lookup map for all declared tools and history calls.
pub(crate) fn build_wire_tool_name_map(
    tools: &[ha_types::ToolDefinition],
    messages: &[ha_types::ModelMessage],
) -> BTreeMap<String, String> {
    let chip_tools: Vec<_> = tools.iter().map(tool_schema_to_chip).collect();
    let chip_msgs: Vec<_> = messages.iter().map(message_to_chip).collect();
    agent_inference_chips::protocol::tool_wire::build_wire_tool_name_map(&chip_tools, &chip_msgs)
}

/// Resolves an incoming wire tool name back to the declared canonical tool name.
pub(crate) fn decode_wire_tool_name(
    wire: &str,
    wire_to_internal: &BTreeMap<String, String>,
    allow_double_underscore_fallback: bool,
) -> String {
    agent_inference_chips::protocol::tool_wire::decode_wire_tool_name(
        wire,
        wire_to_internal,
        allow_double_underscore_fallback,
    )
}
