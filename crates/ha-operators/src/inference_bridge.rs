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

// ---------------------------------------------------------------------------
// HumanAgent Domain Cold Policy Constants (&C injected into generic Chips)
// ---------------------------------------------------------------------------

use agent_inference_chips::context::budget::is_gpt_or_o_family;
use agent_inference_chips::context::{
    CheckpointRotatePolicy, ContextAssemblePolicy, ReasoningCapabilityRule,
    StepBudgetPolicy, ToolPrunePolicy, DEFAULT_CHECKPOINT_ROTATE_POLICY,
    DEFAULT_CONTEXT_ASSEMBLE_POLICY, DEFAULT_STEP_BUDGET_POLICY, DEFAULT_TOOL_PRUNE_POLICY,
};
use agent_inference_chips::inference::{
    ErrorAdjudicatePolicy, OutputAdjudicatePolicy, ToolReducePolicy,
    DEFAULT_ERROR_ADJUDICATE_POLICY, DEFAULT_OUTPUT_ADJUDICATE_POLICY, DEFAULT_TOOL_REDUCE_POLICY,
};
use agent_inference_chips::ports::{Protocol as ChipProtocol, Role as ChipRole, SlotSpec};
use agent_inference_chips::protocol::{
    AnthropicEncodePolicy, ProtocolDecodePolicy, ProtocolEncodePolicy, ResponsesEncodePolicy,
    DEFAULT_ANTHROPIC_ENCODE_POLICY, DEFAULT_PROTOCOL_DECODE_POLICY,
    DEFAULT_RESPONSES_ENCODE_POLICY,
};

pub const HA_EXCERPT_MARKER: &str = "\n[…中间内容省略…]\n";

pub const HA_TOOL_PRUNE_POLICY: ToolPrunePolicy = ToolPrunePolicy {
    omission_prefix: "\n\n... [已按保头保尾策略省略中间 ",
    omission_suffix: " 字符] ...\n\n",
    spill_note_prefix: "; 完整输出已落盘: ",
    spill_note_suffix: "（可用 read_file 分段读取）",
    ..DEFAULT_TOOL_PRUNE_POLICY
};

fn ha_supports_xhigh_model(lower: &str) -> bool {
    lower.contains("codex")
        || lower.contains("gpt-6")
        || lower.contains("gpt-5.2")
        || lower.contains("gpt-5.3")
        || lower.contains("gpt-5.4")
}

pub const HA_REASONING_CAPABILITY_TABLE: &[ReasoningCapabilityRule] = &[
    ReasoningCapabilityRule {
        matches: |proto, _| proto == ChipProtocol::CodexResponses,
        supports_xhigh: true,
    },
    ReasoningCapabilityRule {
        matches: |proto, lower| {
            proto != ChipProtocol::CodexResponses
                && is_gpt_or_o_family(lower)
                && ha_supports_xhigh_model(lower)
        },
        supports_xhigh: true,
    },
    ReasoningCapabilityRule {
        matches: |proto, lower| {
            proto != ChipProtocol::CodexResponses
                && is_gpt_or_o_family(lower)
                && !ha_supports_xhigh_model(lower)
        },
        supports_xhigh: false,
    },
];

pub const HA_STEP_BUDGET_POLICY: StepBudgetPolicy = StepBudgetPolicy {
    reasoning_capabilities: HA_REASONING_CAPABILITY_TABLE,
    ..DEFAULT_STEP_BUDGET_POLICY
};

pub const HA_CONTEXT_SLOTS: &[SlotSpec] = &[
    SlotSpec {
        slot_id: "system",
        role: ChipRole::System,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "memory",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "persona",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "directive",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "checkpoints",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: true,
    },
    SlotSpec {
        slot_id: "active",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "internal",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "followup",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "executor",
        role: ChipRole::User,
        dedup_tail: 8,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "provider",
        role: ChipRole::User,
        dedup_tail: 8,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "diagnosis",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
    SlotSpec {
        slot_id: "inbox",
        role: ChipRole::User,
        dedup_tail: 0,
        in_frozen_prefix: false,
    },
];

pub const HA_CONTEXT_ASSEMBLE_POLICY: ContextAssemblePolicy = ContextAssemblePolicy {
    slot_specs: HA_CONTEXT_SLOTS,
    active_slot_id: "active",
    history_slot_id: "checkpoints",
    history_policy: crate::context_op::layers::HISTORY,
    history_header: "## 历史对话引用（仅作参考，非当前指令）\n按时间顺序排列，错误分区索引只显示标题。以最新用户输入为准。使用 checkpoint.search、checkpoint.read 查询历史详情和早期索引。",
    handoff_preamble: "\">\n本轮交接，沿已查证据和下一步继续。以最新用户指令为准。\n",
    missing_tool_note: "skipped or interrupted before tool output was recorded",
    ..DEFAULT_CONTEXT_ASSEMBLE_POLICY
};

pub const HA_CHECKPOINT_ROTATE_POLICY: CheckpointRotatePolicy = CheckpointRotatePolicy {
    budget_policy: &HA_STEP_BUDGET_POLICY,
    excerpt_marker: HA_EXCERPT_MARKER,
    ..DEFAULT_CHECKPOINT_ROTATE_POLICY
};

pub const HA_RESPONSES_ENCODE_POLICY: ResponsesEncodePolicy = ResponsesEncodePolicy {
    default_codex_instructions: "You are HumanAgent.",
    codex_static_headers: &[("OpenAI-Beta", "responses=experimental"), ("originator", "pi")],
    session_header_name: Some("x-routecodex-session-id"),
    budget_policy: &HA_STEP_BUDGET_POLICY,
    ..DEFAULT_RESPONSES_ENCODE_POLICY
};

pub const HA_ANTHROPIC_ENCODE_POLICY: AnthropicEncodePolicy = AnthropicEncodePolicy {
    budget_policy: &HA_STEP_BUDGET_POLICY,
    ..DEFAULT_ANTHROPIC_ENCODE_POLICY
};

pub const HA_PROTOCOL_ENCODE_POLICY: ProtocolEncodePolicy = ProtocolEncodePolicy {
    responses: &HA_RESPONSES_ENCODE_POLICY,
    anthropic: &HA_ANTHROPIC_ENCODE_POLICY,
};

pub const HA_PROTOCOL_DECODE_POLICY: ProtocolDecodePolicy = DEFAULT_PROTOCOL_DECODE_POLICY;

pub const HA_OUTPUT_ADJUDICATE_POLICY: OutputAdjudicatePolicy = OutputAdjudicatePolicy {
    default_empty_nudge: "你上一轮返回了空响应（无正文且无工具调用），严禁在未完成目标时静默停止。请立即继续调用工具完成本轮任务，或调用合法结束工具收口。",
    default_exit_contract_nudge: "当前任务尚未通过合法工具收口，不能仅靠纯文本停下来。请继续调用工具完成目标或调用合法收口工具。",
    ..DEFAULT_OUTPUT_ADJUDICATE_POLICY
};

pub const HA_ERROR_ADJUDICATE_POLICY: ErrorAdjudicatePolicy = DEFAULT_ERROR_ADJUDICATE_POLICY;

pub const HA_TOOL_REDUCE_POLICY: ToolReducePolicy = ToolReducePolicy {
    prune_policy: &HA_TOOL_PRUNE_POLICY,
    ..DEFAULT_TOOL_REDUCE_POLICY
};
