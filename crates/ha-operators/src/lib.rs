pub mod checkpoint_op;
pub mod codec_anthropic;
pub mod codec_responses;
pub mod intake_op;
pub mod retry_op;
pub mod task_ops;
pub mod tool_ops;

use ha_types::{ModelEvent, ModelRequest, ProviderProtocol};
use reqwest::Client;

/// Unified protocol dispatcher preserving independent Responses and Anthropic codec implementations.
pub async fn invoke_model_codec(
    client: &Client,
    req: &ModelRequest,
    on_event: impl FnMut(ModelEvent),
) {
    match req.endpoint.protocol {
        ProviderProtocol::Responses => codec_responses::responses_codec_op(client, req, on_event).await,
        ProviderProtocol::Anthropic => codec_anthropic::anthropic_codec_op(client, req, on_event).await,
    }
}
