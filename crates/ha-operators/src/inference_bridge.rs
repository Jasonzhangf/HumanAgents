//! Explicit field-preserving adapters between `ha_types` / `retry_op` and shared
//! `agent_inference_chips::ports`.

use crate::retry_op::RetryError;
use agent_inference_chips::ports::{
    EndpointSpec, HistoryItem, ImageData, Message, ModelEvent as ChipModelEvent, Protocol, Role,
    StepError, ToolCall as ChipToolCall, ToolSchema, Usage,
};
use ha_types::{
    CheckpointData, ImageAttachment, MessageRole, ModelEndpointConfig, ModelEvent, ModelMessage,
    ModelUsage, ProviderProtocol, ToolCall, ToolDefinition,
};

pub fn role_to_chip(role: MessageRole) -> Role {
    match role {
        MessageRole::System => Role::System,
        MessageRole::User => Role::User,
        MessageRole::Assistant => Role::Assistant,
        MessageRole::Tool => Role::Tool,
    }
}

pub fn role_from_chip(role: Role) -> MessageRole {
    match role {
        Role::System => MessageRole::System,
        Role::User => MessageRole::User,
        Role::Assistant => MessageRole::Assistant,
        Role::Tool => MessageRole::Tool,
    }
}

pub fn protocol_to_chip(p: ProviderProtocol) -> Protocol {
    match p {
        ProviderProtocol::Responses => Protocol::Responses,
        ProviderProtocol::CodexResponses => Protocol::CodexResponses,
        ProviderProtocol::Anthropic => Protocol::Anthropic,
    }
}

pub fn image_to_chip(img: &ImageAttachment) -> ImageData {
    ImageData {
        mime_type: img.mime_type.clone(),
        data_url: img.data_url.clone(),
    }
}

pub fn image_from_chip(img: &ImageData) -> ImageAttachment {
    ImageAttachment {
        id: None,
        name: None,
        mime_type: img.mime_type.clone(),
        data_url: img.data_url.clone(),
        size_bytes: None,
    }
}

pub fn tool_call_to_chip(c: &ToolCall) -> ChipToolCall {
    ChipToolCall {
        call_id: c.call_id.clone(),
        name: c.name.clone(),
        arguments: c.arguments.clone(),
    }
}

pub fn tool_call_from_chip(c: &ChipToolCall) -> ToolCall {
    ToolCall {
        call_id: c.call_id.clone(),
        name: c.name.clone(),
        arguments: c.arguments.clone(),
    }
}

pub fn tool_schema_to_chip(t: &ToolDefinition) -> ToolSchema {
    ToolSchema {
        name: t.name.clone(),
        description: t.description.clone(),
        parameters: t.parameters.clone(),
    }
}

pub fn message_to_chip(m: &ModelMessage) -> Message {
    Message {
        role: role_to_chip(m.role),
        content: m.content.clone(),
        images: m.images.iter().map(image_to_chip).collect(),
        tool_calls: m.tool_calls.iter().map(tool_call_to_chip).collect(),
        tool_call_id: m.tool_call_id.clone(),
    }
}

pub fn message_from_chip(m: &Message) -> ModelMessage {
    ModelMessage {
        role: role_from_chip(m.role),
        content: m.content.clone(),
        images: m.images.iter().map(image_from_chip).collect(),
        tool_calls: m.tool_calls.iter().map(tool_call_from_chip).collect(),
        tool_call_id: m.tool_call_id.clone(),
    }
}

pub fn endpoint_to_chip(ep: &ModelEndpointConfig) -> EndpointSpec {
    EndpointSpec {
        protocol: protocol_to_chip(ep.protocol),
        base_url: ep.base_url.clone(),
        model: ep.model.clone(),
        api_key: ep.api_key.clone(),
        reasoning_effort: ep.reasoning_effort.clone(),
        extra_headers: ep.extra_headers.clone(),
        timeout_ms: ep.timeout_ms,
    }
}

pub fn usage_from_chip(u: Usage) -> ModelUsage {
    ModelUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cached_input_tokens,
        total_tokens: u.total_tokens,
    }
}

pub fn usage_to_chip(u: &ModelUsage) -> Usage {
    Usage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cached_input_tokens,
        total_tokens: u.total_tokens,
    }
}

pub fn event_from_chip(e: ChipModelEvent) -> ModelEvent {
    match e {
        ChipModelEvent::FirstToken => ModelEvent::FirstToken,
        ChipModelEvent::ReasoningDelta { delta } => ModelEvent::ReasoningDelta { delta },
        ChipModelEvent::TextDelta { delta } => ModelEvent::TextDelta { delta },
        ChipModelEvent::ToolCall { call } => ModelEvent::ToolCall {
            call: tool_call_from_chip(&call),
        },
        ChipModelEvent::Completed {
            text,
            tool_calls,
            usage,
        } => ModelEvent::Completed {
            text,
            tool_calls: tool_calls.iter().map(tool_call_from_chip).collect(),
            usage: usage.map(usage_from_chip),
        },
        ChipModelEvent::Error {
            code,
            message,
            retryable,
        } => ModelEvent::Error {
            code,
            message,
            retryable,
        },
    }
}

pub fn retry_error_from_step(err: StepError) -> RetryError {
    RetryError {
        code: err.code,
        message: err.message,
        retryable: err.retryable,
    }
}

pub fn checkpoint_to_history_item(c: &CheckpointData) -> HistoryItem {
    HistoryItem {
        id: c.checkpoint_id.clone(),
        created_at: c.created_at.clone(),
        outcome: c.outcome.clone(),
        title: c.title.clone(),
        summary: c.summary.clone(),
        detail: c.detail.clone(),
    }
}
