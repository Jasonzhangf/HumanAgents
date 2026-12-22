// @chip:circuit-pure
use pipeline_runtime::operators::{cmp, mux};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SingleTurnTransportRoute {
    AgyCli {
        prompt_mode: String,
        effort: Option<String>,
    },
    PiCli {
        prompt_mode: String,
        effort: Option<String>,
    },
    HttpCodec,
    RejectInvalidEndpoint {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleTurnTransportKind {
    AgyCli,
    PiCli,
    HttpCodec,
    RejectInvalidEndpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleTurnTransportRule {
    pub is_agy_marker: bool,
    pub is_pi_marker: bool,
    pub has_http_scheme: Option<bool>,
    pub kind: SingleTurnTransportKind,
}

// @table:decisions object=SingleTurnTransport module=s10_provider_routing
pub const SINGLE_TURN_TRANSPORT_TABLE: &[SingleTurnTransportRule] = &[
    SingleTurnTransportRule {
        is_agy_marker: true,
        is_pi_marker: false,
        has_http_scheme: None,
        kind: SingleTurnTransportKind::AgyCli,
    },
    SingleTurnTransportRule {
        is_agy_marker: false,
        is_pi_marker: true,
        has_http_scheme: None,
        kind: SingleTurnTransportKind::PiCli,
    },
    SingleTurnTransportRule {
        is_agy_marker: false,
        is_pi_marker: false,
        has_http_scheme: Some(true),
        kind: SingleTurnTransportKind::HttpCodec,
    },
    SingleTurnTransportRule {
        is_agy_marker: false,
        is_pi_marker: false,
        has_http_scheme: Some(false),
        kind: SingleTurnTransportKind::RejectInvalidEndpoint,
    },
];

/// Table-driven single-turn transport lookup (`agy://` vs `pi://` vs HTTP codec vs invalid scheme; borrows `&str` without cloning `base_url`).
pub fn resolve_single_turn_transport_with_table(
    table: &[SingleTurnTransportRule],
    raw_base_url: &str,
) -> Result<SingleTurnTransportRoute, String> {
    let trimmed = raw_base_url.trim();
    let agy_marker = crate::stream_fold_op::parse_agy_endpoint_marker(trimmed);
    let pi_marker = crate::pi_cli_op::parse_pi_endpoint_marker(trimmed);
    let has_http_scheme = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    let is_agy_marker = agy_marker.is_some();
    let is_pi_marker = pi_marker.is_some();
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        r.is_agy_marker == is_agy_marker
            && r.is_pi_marker == is_pi_marker
            && m(r.has_http_scheme, has_http_scheme)
    })
    .map_err(|code| format!("SINGLE_TURN_TRANSPORT_TABLE conflict: {code}"))?
    .ok_or_else(|| "SINGLE_TURN_TRANSPORT_TABLE missing rule".to_string())?;

    let agy_route = cmp::eq(rule.kind, SingleTurnTransportKind::AgyCli).then(|| {
        let (prompt_mode, effort) = agy_marker.expect("is_agy_marker guarantees Some");
        SingleTurnTransportRoute::AgyCli {
            prompt_mode,
            effort,
        }
    });
    let pi_route = cmp::eq(rule.kind, SingleTurnTransportKind::PiCli).then(|| {
        let (prompt_mode, effort) = pi_marker.expect("is_pi_marker guarantees Some");
        SingleTurnTransportRoute::PiCli {
            prompt_mode,
            effort,
        }
    });
    let http_route = cmp::eq(rule.kind, SingleTurnTransportKind::HttpCodec)
        .then_some(SingleTurnTransportRoute::HttpCodec);
    let reject_route =
        cmp::eq(rule.kind, SingleTurnTransportKind::RejectInvalidEndpoint).then(|| {
            let shown = mux::mux2(trimmed.is_empty(), "<empty>", trimmed);
            SingleTurnTransportRoute::RejectInvalidEndpoint {
                reason: format!("Provider baseUrl 无效或缺少协议前缀: {shown}"),
            }
        });
    agy_route
        .or(pi_route)
        .or(http_route)
        .or(reject_route)
        .ok_or_else(|| "unknown single turn transport kind".to_string())
}

pub fn resolve_single_turn_transport(
    raw_base_url: &str,
) -> Result<SingleTurnTransportRoute, String> {
    resolve_single_turn_transport_with_table(SINGLE_TURN_TRANSPORT_TABLE, raw_base_url)
}
