use ha_operators::mcp_op::{format_mcp_content_block, MCP_CONTENT_BLOCK_TABLE};
use serde_json::json;

#[test]
fn mcp_content_block_table_formats_known_types_and_generic_fallback() {
    assert_eq!(MCP_CONTENT_BLOCK_TABLE.len(), 3);
    assert_eq!(
        format_mcp_content_block(&json!({ "type": "text", "text": "hello" })),
        Some("hello".to_string())
    );
    assert_eq!(
        format_mcp_content_block(&json!({
            "type": "resource",
            "resource": { "uri": "file:///a", "text": "body" }
        })),
        Some("[resource file:///a]\nbody".to_string())
    );
    assert_eq!(
        format_mcp_content_block(&json!({
            "type": "image",
            "mimeType": "image/png"
        })),
        Some("[image content: image/png]".to_string())
    );
    assert_eq!(
        format_mcp_content_block(&json!({ "type": "audio", "id": 7 })),
        Some("[audio] {\"id\":7,\"type\":\"audio\"}".to_string())
    );
    assert_eq!(format_mcp_content_block(&json!({ "type": "text" })), None);
}
