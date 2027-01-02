//! Table-driven QQ Bot protocol opcodes, pairing rules, slash commands, and target routing.

use crate::state::read_json_safe;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

pub const QQ_FULL_INTENTS: u64 =
    (1 << 0) | (1 << 1) | (1 << 12) | (1 << 25) | (1 << 26) | (1 << 30);

pub const QQ_OP_DISPATCH: u64 = 0;
pub const QQ_OP_HEARTBEAT: u64 = 1;
pub const QQ_OP_IDENTIFY: u64 = 2;
pub const QQ_OP_RESUME: u64 = 6;
pub const QQ_OP_RECONNECT: u64 = 7;
pub const QQ_OP_INVALID_SESSION: u64 = 9;
pub const QQ_OP_HELLO: u64 = 10;
pub const QQ_OP_HEARTBEAT_ACK: u64 = 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqGatewayOpcodeKind {
    Dispatch,
    Heartbeat,
    Identify,
    Resume,
    Reconnect,
    InvalidSession,
    Hello,
    HeartbeatAck,
}

// @table:protocols object=QqGatewayOpcode module=plugin_qqbot_routing dir=in
pub const QQ_GATEWAY_OPCODE_TABLE: &[(u64, QqGatewayOpcodeKind)] = &[
    (QQ_OP_DISPATCH, QqGatewayOpcodeKind::Dispatch),
    (QQ_OP_HEARTBEAT, QqGatewayOpcodeKind::Heartbeat),
    (QQ_OP_IDENTIFY, QqGatewayOpcodeKind::Identify),
    (QQ_OP_RESUME, QqGatewayOpcodeKind::Resume),
    (QQ_OP_RECONNECT, QqGatewayOpcodeKind::Reconnect),
    (QQ_OP_INVALID_SESSION, QqGatewayOpcodeKind::InvalidSession),
    (QQ_OP_HELLO, QqGatewayOpcodeKind::Hello),
    (QQ_OP_HEARTBEAT_ACK, QqGatewayOpcodeKind::HeartbeatAck),
];

pub fn classify_gateway_opcode(op: u64) -> Option<QqGatewayOpcodeKind> {
    appsdk_table_engine::find_rule(QQ_GATEWAY_OPCODE_TABLE, |(code, _)| *code == op)
        .ok()
        .flatten()
        .map(|(_, kind)| *kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqDispatchEventKind {
    Ready,
    Resumed,
    C2cMessageCreate,
}

// @table:protocols object=QqDispatchEvent module=plugin_qqbot_routing dir=in
pub const QQ_DISPATCH_EVENT_TABLE: &[(&str, QqDispatchEventKind)] = &[
    ("READY", QqDispatchEventKind::Ready),
    ("RESUMED", QqDispatchEventKind::Resumed),
    ("C2C_MESSAGE_CREATE", QqDispatchEventKind::C2cMessageCreate),
];

pub fn classify_dispatch_event(event: &str) -> Option<QqDispatchEventKind> {
    appsdk_table_engine::find_rule(QQ_DISPATCH_EVENT_TABLE, |(name, _)| *name == event)
        .ok()
        .flatten()
        .map(|(_, kind)| *kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqWsCloseRecoveryRule {
    pub close_code: u16,
    pub clear_session: bool,
    pub force_refresh_token: bool,
}

// @table:decisions object=QqWsCloseRecoveryRule module=plugin_qqbot_routing
pub const QQ_WS_CLOSE_RECOVERY_TABLE: &[QqWsCloseRecoveryRule] = &[
    QqWsCloseRecoveryRule { close_code: 4004, clear_session: true, force_refresh_token: true },
    QqWsCloseRecoveryRule { close_code: 4006, clear_session: true, force_refresh_token: false },
    QqWsCloseRecoveryRule { close_code: 4007, clear_session: true, force_refresh_token: false },
    QqWsCloseRecoveryRule { close_code: 4009, clear_session: true, force_refresh_token: false },
];

pub fn decide_ws_close_recovery(close_code: u16) -> (bool, bool) {
    appsdk_table_engine::find_rule(QQ_WS_CLOSE_RECOVERY_TABLE, |r| r.close_code == close_code)
        .ok()
        .flatten()
        .map(|r| (r.clear_session, r.force_refresh_token))
        .unwrap_or((false, false))
}

pub const QQ_RECONNECT_BACKOFF_MS_TABLE: &[u64] = &[1_000, 2_000, 5_000, 10_000, 30_000, 60_000];

pub fn reconnect_delay_ms(attempt: usize) -> u64 {
    let idx = attempt.min(QQ_RECONNECT_BACKOFF_MS_TABLE.len().saturating_sub(1));
    QQ_RECONNECT_BACKOFF_MS_TABLE[idx]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqPairingBindAction {
    BindWithPairCodeAndAck { bound_via: &'static str, ack_text: &'static str },
    RebindWithPairCodeAndAck { bound_via: &'static str, ack_text: &'static str },
    AutoBindFirstC2cAndProceed { bound_via: &'static str },
    AllowBoundSender,
    DropUnauthorizedOrUnpaired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqPairingBindRule {
    pub has_bound_target: Option<bool>,
    pub has_active_pair_code: Option<bool>,
    pub content_matches_pair_code: Option<bool>,
    pub sender_matches_bound: Option<bool>,
    pub action: QqPairingBindAction,
}

// @table:decisions object=QqPairingBindRule module=plugin_qqbot_routing
pub const QQ_PAIRING_BIND_DECISION_TABLE: &[QqPairingBindRule] = &[
    QqPairingBindRule {
        has_bound_target: Some(false),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(false),
        sender_matches_bound: None,
        action: QqPairingBindAction::DropUnauthorizedOrUnpaired,
    },
    QqPairingBindRule {
        has_bound_target: Some(false),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(true),
        sender_matches_bound: None,
        action: QqPairingBindAction::BindWithPairCodeAndAck {
            bound_via: "bind_code",
            ack_text: "[CEO] 配对成功！已绑定 HumanAgent CEO 通信通道。",
        },
    },
    QqPairingBindRule {
        has_bound_target: Some(false),
        has_active_pair_code: Some(false),
        content_matches_pair_code: None,
        sender_matches_bound: None,
        action: QqPairingBindAction::AutoBindFirstC2cAndProceed { bound_via: "first_c2c" },
    },
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(true),
        sender_matches_bound: None,
        action: QqPairingBindAction::RebindWithPairCodeAndAck {
            bound_via: "bind_code_rebind",
            ack_text: "[CEO] 重新配对成功！已绑定到当前 QQ 账号。",
        },
    },
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(false),
        content_matches_pair_code: None,
        sender_matches_bound: Some(true),
        action: QqPairingBindAction::AllowBoundSender,
    },
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(false),
        sender_matches_bound: Some(true),
        action: QqPairingBindAction::AllowBoundSender,
    },
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(false),
        content_matches_pair_code: None,
        sender_matches_bound: Some(false),
        action: QqPairingBindAction::DropUnauthorizedOrUnpaired,
    },
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(false),
        sender_matches_bound: Some(false),
        action: QqPairingBindAction::DropUnauthorizedOrUnpaired,
    },
];

pub fn evaluate_pairing_bind_decision(
    has_bound_target: bool,
    active_pair_code: Option<&str>,
    content: &str,
    sender_matches_bound: bool,
) -> QqPairingBindAction {
    let has_code = active_pair_code.is_some();
    let code_matches = active_pair_code.is_some_and(|c| c == content.trim());
    let matches_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(QQ_PAIRING_BIND_DECISION_TABLE, |r| {
        matches_opt(r.has_bound_target, has_bound_target)
            && matches_opt(r.has_active_pair_code, has_code)
            && matches_opt(r.content_matches_pair_code, code_matches)
            && matches_opt(r.sender_matches_bound, sender_matches_bound)
    })
    .ok()
    .flatten()
    .map(|r| r.action)
    .unwrap_or(QqPairingBindAction::DropUnauthorizedOrUnpaired)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqSlashCommandKind {
    ListTargets,
    Status,
    Help,
}

// @table:protocols object=QqSlashCommandSpec module=plugin_qqbot_routing dir=in
pub const QQ_SLASH_COMMAND_SPEC_TABLE: &[(&[&str], QqSlashCommandKind)] = &[
    (&["/list", "/ls", "/targets"], QqSlashCommandKind::ListTargets),
    (&["/status"], QqSlashCommandKind::Status),
    (&["/help"], QqSlashCommandKind::Help),
];

pub const QQ_HELP_TEXT: &str = "[CEO] QQ Bot 使用说明\n\
- 直接发消息：默认发给全局 CEO\n\
- [project] 内容：发给本机对应项目显式 Agent\n\
- [machine.project] 内容：发给指定机器的项目显式 Agent\n\
- /list：列出可用投递目标\n\
- /status：查看节点与网关状态";

pub fn parse_slash_command(content: &str) -> Option<QqSlashCommandKind> {
    let trimmed = content.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let cmd = trimmed.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    appsdk_table_engine::find_rule(QQ_SLASH_COMMAND_SPEC_TABLE, |(aliases, _)| {
        aliases.contains(&cmd.as_str())
    })
    .ok()
    .flatten()
    .map(|(_, kind)| *kind)
}

pub fn format_slash_reply(cmd: QqSlashCommandKind, bot_name: &str, connected: bool) -> String {
    match cmd {
        QqSlashCommandKind::Help => QQ_HELP_TEXT.to_string(),
        QqSlashCommandKind::Status => format!(
            "[CEO] HumanAgent QQ Bot 状态\n- 引擎：rust-native\n- 当前机器人：{bot_name}\n- 网关状态：{}",
            if connected { "在线" } else { "离线" }
        ),
        QqSlashCommandKind::ListTargets => {
            "[CEO] 可用投递目标列表：\n- [ceo] 全局 CEO 总控\n- [project] 本机项目显式 Agent\n- [machine.project] 远端项目显式 Agent"
                .to_string()
        }
    }
}

// @table:protocols object=QqScopeEndpoint module=plugin_qqbot_routing dir=out
pub const QQ_SCOPE_ENDPOINT_TABLE: &[(&str, &str)] = &[
    ("group", "groups"),
    ("c2c", "users"),
];

pub fn normalize_target_scope(raw: Option<&str>) -> &'static str {
    match raw {
        Some("group") => "group",
        _ => "c2c",
    }
}

pub fn build_scope_endpoint(scope: &str, target_id: &str, resource: &str) -> String {
    let bucket = appsdk_table_engine::find_rule(QQ_SCOPE_ENDPOINT_TABLE, |(k, _)| *k == scope)
        .ok()
        .flatten()
        .map(|(_, v)| *v)
        .unwrap_or("users");
    format!("/v2/{bucket}/{target_id}/{resource}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqMediaUploadKindRow {
    pub kind: &'static str,
    pub file_type_code: u64,
    pub include_file_name: bool,
}

// @table:protocols object=QqMediaUploadKind module=plugin_qqbot_routing dir=out
pub const QQ_MEDIA_UPLOAD_KIND_TABLE: &[QqMediaUploadKindRow] = &[
    QqMediaUploadKindRow { kind: "file", file_type_code: 4, include_file_name: true },
    QqMediaUploadKindRow { kind: "image", file_type_code: 1, include_file_name: false },
];

pub fn lookup_media_upload_kind(kind: &str) -> &'static QqMediaUploadKindRow {
    appsdk_table_engine::find_rule(QQ_MEDIA_UPLOAD_KIND_TABLE, |r| r.kind == kind)
        .ok()
        .flatten()
        .unwrap_or(&QQ_MEDIA_UPLOAD_KIND_TABLE[1])
}

// @table:protocols object=QqAttachmentMimeExt module=plugin_qqbot_routing dir=in
pub const QQ_ATTACHMENT_MIME_EXT_TABLE: &[(&str, &str)] = &[
    ("image/png", ".png"),
    ("image/jpeg", ".jpg"),
    ("image/gif", ".gif"),
    ("image/webp", ".webp"),
    ("image/bmp", ".bmp"),
    ("application/pdf", ".pdf"),
    ("text/plain", ".txt"),
];

pub fn resolve_attachment_ext(content_type: &str, filename: &str) -> &'static str {
    let lower = content_type.to_ascii_lowercase();
    let base_ct = lower.split(';').next().unwrap_or("").trim();
    if let Ok(Some((_, ext))) =
        appsdk_table_engine::find_rule(QQ_ATTACHMENT_MIME_EXT_TABLE, |(ct, _)| *ct == base_ct)
    {
        return ext;
    }
    if base_ct.starts_with("image/") {
        return ".jpg";
    }
    if Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| !e.is_empty() && e.len() <= 16)
    {
        ""
    } else {
        ".bin"
    }
}

pub fn sanitize_path_segment(v: &str, fallback: &str) -> String {
    let s: String = v
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .take(120)
        .collect();
    if s.is_empty() { fallback.to_string() } else { s }
}

// @table:protocols object=QqNonAddressBadge module=plugin_qqbot_routing dir=in
pub const QQ_NON_ADDRESS_BADGE_TABLE: &[(&str, &str)] = &[
    ("需要你审批", "approval_notice"),
    ("审批仍未处理", "approval_reminder"),
    ("系统", "system_notice"),
];

pub fn is_non_address_badge(addr: &str) -> bool {
    let trimmed = addr.trim();
    appsdk_table_engine::find_rule(QQ_NON_ADDRESS_BADGE_TABLE, |(b, _)| *b == trimmed)
        .ok()
        .flatten()
        .is_some()
}

pub fn parse_leading_bracket_header(text: &str) -> (Option<String>, String) {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix('[') else {
        return (None, trimmed.to_string());
    };
    let Some((header, body)) = rest.split_once(']') else {
        return (None, trimmed.to_string());
    };
    let addr = header.trim();
    if addr.is_empty() || is_non_address_badge(addr) {
        return (None, trimmed.to_string());
    }
    (Some(addr.to_string()), body.trim().to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedRoute {
    Ceo { body: String },
    Project { address: String, body: String },
    RemoteProject { machine_id: String, project: String, body: String },
}

pub fn resolve_inbound_route(content: &str, quote_address: Option<&str>) -> ResolvedRoute {
    let (header, body) = parse_leading_bracket_header(content);
    let addr = header
        .or_else(|| quote_address.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string));
    match addr {
        None => ResolvedRoute::Ceo { body },
        Some(a) if a.eq_ignore_ascii_case("ceo") => ResolvedRoute::Ceo { body },
        Some(a) => match a.split_once('.') {
            Some((machine, proj)) if !machine.trim().is_empty() && !proj.trim().is_empty() => {
                ResolvedRoute::RemoteProject {
                    machine_id: machine.trim().to_string(),
                    project: proj.trim().to_string(),
                    body,
                }
            }
            _ => ResolvedRoute::Project { address: a, body },
        },
    }
}

#[derive(Debug, Clone, Default)]
pub struct QuoteInfo {
    pub is_quote: bool,
    pub address: Option<String>,
    pub agent_key: Option<String>,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub preview: String,
}

pub fn extract_quote_info(state_dir: &Path, msg: &Value) -> QuoteInfo {
    let mut ref_idx = msg
        .get("ref_msg_idx")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if ref_idx.is_empty() {
        if let Some(ext) = msg
            .get("message_scene")
            .and_then(|s| s.get("ext"))
            .and_then(Value::as_array)
        {
            if let Some(rest) = ext
                .iter()
                .filter_map(Value::as_str)
                .find_map(|kv| kv.strip_prefix("ref_msg_idx="))
            {
                ref_idx = rest.trim().to_string();
            }
        }
    }
    let ref_id = msg
        .get("message_reference")
        .and_then(|r| r.get("message_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if ref_idx.is_empty() && ref_id.is_empty() {
        return QuoteInfo::default();
    }
    let map = read_json_safe(&state_dir.join("ref-index.json"))
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let hit = (!ref_idx.is_empty())
        .then(|| map.get(&ref_idx))
        .flatten()
        .or_else(|| (!ref_id.is_empty()).then(|| map.get(&ref_id)).flatten());
    let field = |name: &str| {
        hit.and_then(|h| h.get(name))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    QuoteInfo {
        is_quote: true,
        address: field("address"),
        agent_key: field("agentKey"),
        project_id: field("projectId"),
        task_id: field("taskId"),
        preview: field("preview").unwrap_or_default(),
    }
}

// @table:protocols object=QqRpcMethodAlias module=plugin_qqbot_routing dir=in
pub const QQ_RPC_METHOD_ALIAS_TABLE: &[(&str, &str)] = &[
    ("qqbot.status", "qqbot.status"),
    ("channel.status", "qqbot.status"),
    ("qqbot.start", "qqbot.start"),
    ("channel.start", "qqbot.start"),
    ("qqbot.stop", "qqbot.stop"),
    ("channel.stop", "qqbot.stop"),
    ("qqbot.send", "qqbot.send"),
    ("channel.outbound", "qqbot.send"),
    ("qqbot.pair_code", "qqbot.pair_code"),
    ("channel.pair_code", "qqbot.pair_code"),
    ("qqbot.select_bot", "qqbot.select_bot"),
    ("qqbot.remove_bot", "qqbot.remove_bot"),
    ("qqbot.qr_start", "qqbot.qr_start"),
    ("channel.pair_qr", "qqbot.qr_start"),
    ("qqbot.qr_cancel", "qqbot.qr_cancel"),
];

pub fn canonical_rpc_method(method: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(QQ_RPC_METHOD_ALIAS_TABLE, |(alias, _)| *alias == method)
        .ok()
        .flatten()
        .map(|(_, canon)| *canon)
}

pub async fn post_chat_callback(
    client: &reqwest::Client,
    gateway_url: &str,
    payload: &Value,
) -> Result<(u16, Value), String> {
    let body = json!({
        "channel": "qqbot",
        "payload": payload,
    });
    let resp = client
        .post(gateway_url)
        .timeout(Duration::from_secs(15))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("POST {gateway_url} failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({ "raw": text }));
    if !(200..300).contains(&status) {
        return Err(format!("POST {gateway_url} HTTP {status}: {text}"));
    }
    Ok((status, parsed))
}
