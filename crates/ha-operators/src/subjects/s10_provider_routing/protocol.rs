use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderProtocolWireRow {
    wire: &'static str,
    protocol: ProviderProtocol,
    fallback_provider_id: &'static str,
    fallback_kind: &'static str,
}

// @table:protocols object=ProviderProtocolWire module=s10_provider_routing dir=wire
const PROVIDER_PROTOCOL_WIRE_TABLE: &[ProviderProtocolWireRow] = &[
    ProviderProtocolWireRow {
        wire: "anthropic",
        protocol: ProviderProtocol::Anthropic,
        fallback_provider_id: "rcc-anthropic",
        fallback_kind: "http",
    },
    ProviderProtocolWireRow {
        wire: "codex-responses",
        protocol: ProviderProtocol::CodexResponses,
        fallback_provider_id: "codex-oauth",
        fallback_kind: "codex-oauth",
    },
    ProviderProtocolWireRow {
        wire: "responses",
        protocol: ProviderProtocol::Responses,
        fallback_provider_id: "rcc-responses",
        fallback_kind: "http",
    },
    ProviderProtocolWireRow {
        wire: "openai-chat",
        protocol: ProviderProtocol::OpenAiChat,
        fallback_provider_id: "rcc-openai-chat",
        fallback_kind: "http",
    },
];

pub fn resolve_wire_protocol(
    wire: Option<&str>,
    default_protocol: ProviderProtocol,
) -> ProviderProtocol {
    wire.map(str::trim)
        .and_then(|w| {
            appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_TABLE, |r| {
                r.wire.eq_ignore_ascii_case(w)
            })
            .expect("unambiguous wire protocol")
            .map(|r| r.protocol)
        })
        .unwrap_or(default_protocol)
}

pub fn fallback_provider_meta_for_protocol(
    protocol: ProviderProtocol,
) -> (&'static str, &'static str) {
    appsdk_table_engine::find_rule(PROVIDER_PROTOCOL_WIRE_TABLE, |r| r.protocol == protocol)
        .expect("unambiguous provider protocol")
        .map(|r| (r.fallback_provider_id, r.fallback_kind))
        .expect("registered provider protocol")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProviderTransportRow {
    kind: &'static str,
    mode: ProviderTransportMode,
}

// @table:protocols object=ProviderTransport module=s10_provider_routing dir=transport
const PROVIDER_TRANSPORT_TABLE: &[ProviderTransportRow] = &[
    ProviderTransportRow {
        kind: "codex-oauth",
        mode: ProviderTransportMode::CodexOauth,
    },
    ProviderTransportRow {
        kind: "agy",
        mode: ProviderTransportMode::AgyCli,
    },
    ProviderTransportRow {
        kind: "pi",
        mode: ProviderTransportMode::PiCli,
    },
    ProviderTransportRow {
        kind: "http",
        mode: ProviderTransportMode::HttpEndpoint,
    },
];

pub fn resolve_provider_transport_mode(kind: &str) -> ProviderTransportMode {
    let trimmed = kind.trim();
    appsdk_table_engine::find_rule(PROVIDER_TRANSPORT_TABLE, |r| r.kind == trimmed)
        .expect("unambiguous provider transport")
        .map(|r| r.mode)
        .unwrap_or(ProviderTransportMode::HttpEndpoint)
}
