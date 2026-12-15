//! Pure wire protocol codecs (tool wire names, request encoding, SSE/JSON decoding).

pub mod decode;
pub mod encode;
pub mod tool_wire;

pub use decode::{
    compute_model_timing, decode_anthropic_json_response, decode_responses_json_response,
    decode_sse_batch_chip, invalid, parse_anthropic_usage, parse_responses_usage,
    AnthropicContentBlockKind, AnthropicDeltaKind, AnthropicSseEventKind, AnthropicStreamDecoder,
    ResponsesOutputItemKind, ResponsesSseEventKind, ResponsesStreamDecoder, SseDecodeBatchInput,
    TerminalKind, ANTHROPIC_CONTENT_BLOCK_TABLE, ANTHROPIC_DELTA_KIND_TABLE,
    ANTHROPIC_SSE_EVENT_TABLE, ANTHROPIC_STOP_TABLE, RESPONSES_OUTPUT_ITEM_TABLE,
    RESPONSES_SSE_EVENT_TABLE, RESPONSES_STATUS_TABLE,
};
pub use encode::{
    encode_anthropic_request_chip, encode_model_request_chip, encode_responses_request_chip,
    resolve_codex_responses_url, ModelRequestEncodeInput, CODEX_DEFAULT_BASE_URL,
    DEFAULT_CODEX_INSTRUCTIONS,
};
pub use tool_wire::{build_wire_tool_name_map, decode_wire_tool_name, encode_wire_tool_name};
