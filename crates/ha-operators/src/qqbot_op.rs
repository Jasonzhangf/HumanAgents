//! Single-Source Declarative QQ Bot Protocol, Gateway Opcode, Pairing, Slash Command & Target Routing Tables.
//!
//! Centralizes all pure protocol constants, RFC 6455 WebSocket frame/close rules, QQ Bot Gateway
//! opcodes & dispatch events, pairing/binding decision tables, `[address]` / `[machine.project]`
//! target routing tables, outbound relay/media rules, and attachment MIME normalization for
//! `ha-runtime::qqbot`.

use ha_types::{ConsoleAgentRole, QqbotSlashCommand, DEFAULT_CEO_AGENT_KEY};
use serde_json::Value;
use std::path::Path;

pub const QQ_FULL_INTENTS: u64 =
    (1 << 0) | (1 << 1) | (1 << 12) | (1 << 25) | (1 << 26) | (1 << 30);

// ---------------------------------------------------------------------------
// 1. RFC 6455 WebSocket Frame Opcode Table (`QQ_WS_FRAME_OPCODE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqWsFrameKind {
    Continuation,
    TextOrBinary,
    Close,
    Ping,
    Pong,
}

// @table:protocols object=QqWsFrameOpcode module=qqbot_op dir=in
pub const QQ_WS_FRAME_OPCODE_TABLE: &[(u8, QqWsFrameKind)] = &[
    (0x0, QqWsFrameKind::Continuation),
    (0x1, QqWsFrameKind::TextOrBinary),
    (0x2, QqWsFrameKind::TextOrBinary),
    (0x8, QqWsFrameKind::Close),
    (0x9, QqWsFrameKind::Ping),
    (0xA, QqWsFrameKind::Pong),
];

pub fn classify_ws_frame_opcode(opcode: u8) -> Option<QqWsFrameKind> {
    appsdk_table_engine::find_rule(QQ_WS_FRAME_OPCODE_TABLE, |(code, _)| *code == opcode)
        .expect("QQ_WS_FRAME_OPCODE_TABLE must have unique opcodes")
        .map(|(_, kind)| *kind)
}

// ---------------------------------------------------------------------------
// 2. WebSocket Close Code Recovery Policy (`QQ_WS_CLOSE_RECOVERY_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqWsCloseRecoveryRule {
    pub close_code: u16,
    pub clear_session: bool,
    pub force_refresh_token: bool,
}

// @table:decisions object=QqWsCloseRecoveryRule module=qqbot_op
pub const QQ_WS_CLOSE_RECOVERY_TABLE: &[QqWsCloseRecoveryRule] = &[
    QqWsCloseRecoveryRule {
        close_code: 4004,
        clear_session: true,
        force_refresh_token: true,
    },
    QqWsCloseRecoveryRule {
        close_code: 4006,
        clear_session: true,
        force_refresh_token: false,
    },
    QqWsCloseRecoveryRule {
        close_code: 4007,
        clear_session: true,
        force_refresh_token: false,
    },
    QqWsCloseRecoveryRule {
        close_code: 4009,
        clear_session: true,
        force_refresh_token: false,
    },
];

pub fn decide_ws_close_recovery(close_code: u16) -> (bool, bool) {
    appsdk_table_engine::find_rule(QQ_WS_CLOSE_RECOVERY_TABLE, |r| r.close_code == close_code)
        .expect("QQ_WS_CLOSE_RECOVERY_TABLE must have unique close codes")
        .map(|r| (r.clear_session, r.force_refresh_token))
        .unwrap_or((false, false))
}

// ---------------------------------------------------------------------------
// 3. QQ Bot Gateway JSON Opcode Table (`QQ_GATEWAY_OPCODE_TABLE`)
// ---------------------------------------------------------------------------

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

// @table:protocols object=QqGatewayOpcode module=qqbot_op dir=out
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

pub fn classify_qq_gateway_opcode(op: u64) -> Option<QqGatewayOpcodeKind> {
    appsdk_table_engine::find_rule(QQ_GATEWAY_OPCODE_TABLE, |(code, _)| *code == op)
        .expect("QQ_GATEWAY_OPCODE_TABLE must have unique opcodes")
        .map(|(_, kind)| *kind)
}

// ---------------------------------------------------------------------------
// 4. QQ Bot Gateway `t` Dispatch Event Table (`QQ_DISPATCH_EVENT_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqDispatchEventKind {
    Ready,
    Resumed,
    C2cMessageCreate,
}

// @table:protocols object=QqDispatchEvent module=qqbot_op dir=in
pub const QQ_DISPATCH_EVENT_TABLE: &[(&str, QqDispatchEventKind)] = &[
    ("READY", QqDispatchEventKind::Ready),
    ("RESUMED", QqDispatchEventKind::Resumed),
    ("C2C_MESSAGE_CREATE", QqDispatchEventKind::C2cMessageCreate),
];

pub fn classify_qq_dispatch_event(t: &str) -> Option<QqDispatchEventKind> {
    appsdk_table_engine::find_rule(QQ_DISPATCH_EVENT_TABLE, |(name, _)| *name == t)
        .expect("QQ_DISPATCH_EVENT_TABLE must have unique event names")
        .map(|(_, kind)| *kind)
}

// ---------------------------------------------------------------------------
// 5. Reconnect Backoff Ladder Table (`QQ_RECONNECT_BACKOFF_MS_TABLE`)
// ---------------------------------------------------------------------------

pub const QQ_RECONNECT_BACKOFF_MS_TABLE: &[u64] = &[1000, 2000, 5000, 10000, 30000, 60000];
pub const QQ_RATE_LIMIT_BACKOFF_MS_TABLE: &[u64] = &[60_000, 120_000, 300_000, 600_000, 900_000];

pub fn qq_reconnect_delay_ms(attempt: usize) -> u64 {
    let idx = attempt.min(QQ_RECONNECT_BACKOFF_MS_TABLE.len().saturating_sub(1));
    QQ_RECONNECT_BACKOFF_MS_TABLE[idx]
}

pub fn qq_gateway_error_delay_ms(attempt: usize, err_msg: &str) -> u64 {
    let lower = err_msg.to_ascii_lowercase();
    let is_rate_limit = err_msg.contains("100017")
        || err_msg.contains("频率限制")
        || err_msg.contains("429")
        || lower.contains("rate limit");
    if is_rate_limit {
        let idx = attempt.min(QQ_RATE_LIMIT_BACKOFF_MS_TABLE.len().saturating_sub(1));
        QQ_RATE_LIMIT_BACKOFF_MS_TABLE[idx]
    } else {
        qq_reconnect_delay_ms(attempt)
    }
}

// ---------------------------------------------------------------------------
// 6. C2C Pairing & Sender Authorization Decision Table (`QQ_PAIRING_BIND_DECISION_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqPairingBindAction {
    BindWithPairCodeAndAck {
        bound_via: &'static str,
        ack_text: &'static str,
    },
    RebindWithPairCodeAndAck {
        bound_via: &'static str,
        ack_text: &'static str,
    },
    AutoBindFirstC2cAndProceed {
        bound_via: &'static str,
    },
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

// @table:decisions object=QqPairingBindRule module=qqbot_op
pub const QQ_PAIRING_BIND_DECISION_TABLE: &[QqPairingBindRule] = &[
    // Unbound + active pair code + mismatch -> drop silently
    QqPairingBindRule {
        has_bound_target: Some(false),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(false),
        sender_matches_bound: None,
        action: QqPairingBindAction::DropUnauthorizedOrUnpaired,
    },
    // Unbound + active pair code + match -> bind via code, remove pairing.json, send ack, stop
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
    // Unbound + no active pair code -> auto-bind first C2C message and proceed
    QqPairingBindRule {
        has_bound_target: Some(false),
        has_active_pair_code: Some(false),
        content_matches_pair_code: None,
        sender_matches_bound: None,
        action: QqPairingBindAction::AutoBindFirstC2cAndProceed {
            bound_via: "first_c2c",
        },
    },
    // Already bound + active pair code matched -> rebind to current sender, remove pairing.json, send ack, stop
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
    // Already bound + no active pair code + sender matches bound -> allow
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(false),
        content_matches_pair_code: None,
        sender_matches_bound: Some(true),
        action: QqPairingBindAction::AllowBoundSender,
    },
    // Already bound + active pair code mismatch + sender matches bound -> allow
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(false),
        sender_matches_bound: Some(true),
        action: QqPairingBindAction::AllowBoundSender,
    },
    // Already bound + no active pair code + sender does not match bound -> drop
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(false),
        content_matches_pair_code: None,
        sender_matches_bound: Some(false),
        action: QqPairingBindAction::DropUnauthorizedOrUnpaired,
    },
    // Already bound + active pair code mismatch + sender does not match bound -> drop
    QqPairingBindRule {
        has_bound_target: Some(true),
        has_active_pair_code: Some(true),
        content_matches_pair_code: Some(false),
        sender_matches_bound: Some(false),
        action: QqPairingBindAction::DropUnauthorizedOrUnpaired,
    },
];

pub fn evaluate_qq_pairing_bind_decision(
    has_bound_target: bool,
    active_pair_code: Option<&str>,
    content: &str,
    sender_matches_bound: bool,
) -> QqPairingBindAction {
    let has_code = active_pair_code.is_some();
    let code_matches = active_pair_code.is_some_and(|c| c == content);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(QQ_PAIRING_BIND_DECISION_TABLE, |r| {
        m(r.has_bound_target, has_bound_target)
            && m(r.has_active_pair_code, has_code)
            && m(r.content_matches_pair_code, code_matches)
            && m(r.sender_matches_bound, sender_matches_bound)
    })
    .expect("QQ_PAIRING_BIND_DECISION_TABLE rules must be disjoint")
    .expect("QQ_PAIRING_BIND_DECISION_TABLE must be exhaustive")
    .action
}

// ---------------------------------------------------------------------------
// 7. Slash Command Table (`QQ_SLASH_COMMAND_SPEC_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqSlashCommandKind {
    ListTargets,
    Status,
    Help,
}

struct QqSlashCommandMappingRule {
    kind: QqSlashCommandKind,
    command: QqbotSlashCommand,
}

// @table:decisions object=QqSlashCommandMappingRule module=qqbot_op
const QQ_SLASH_COMMAND_MAPPING_TABLE: &[QqSlashCommandMappingRule] = &[
    QqSlashCommandMappingRule {
        kind: QqSlashCommandKind::ListTargets,
        command: QqbotSlashCommand::ListTargets,
    },
    QqSlashCommandMappingRule {
        kind: QqSlashCommandKind::Status,
        command: QqbotSlashCommand::Status,
    },
    QqSlashCommandMappingRule {
        kind: QqSlashCommandKind::Help,
        command: QqbotSlashCommand::Help,
    },
];

pub fn qqbot_slash_command_for_kind(kind: QqSlashCommandKind) -> QqbotSlashCommand {
    appsdk_table_engine::find_rule(QQ_SLASH_COMMAND_MAPPING_TABLE, |rule| rule.kind == kind)
        .expect("QQ_SLASH_COMMAND_MAPPING_TABLE kinds must be unique")
        .expect("QQ_SLASH_COMMAND_MAPPING_TABLE covers every QQ slash command kind")
        .command
}

pub const QQ_SLASH_COMMAND_SPEC_TABLE: &[(&[&str], QqSlashCommandKind)] = &[
    (&["/list", "/ls", "/targets"], QqSlashCommandKind::ListTargets),
    (&["/status"], QqSlashCommandKind::Status),
    (&["/help"], QqSlashCommandKind::Help),
];

pub const QQ_HELP_TEXT: &str = "[CEO] QQ Bot 使用说明（哪里入哪里出）\n\
- 直接发消息：默认发给全局 CEO\n\
- [project] 内容：发给本机对应项目显式 Agent\n\
- [machine.project] 内容：发给指定机器的项目显式 Agent\n\
- 引用回复：自动解析被引用消息首行 [xxx] 发回对应 Agent\n\
- 30 秒合并：上一条发出后 30 秒内的连续文字/图片自动合并投递\n\
- /list：列出所有可投递对象\n\
- /status：查看节点与网关状态";

pub fn parse_qq_slash_command(content: &str) -> Option<QqSlashCommandKind> {
    let trimmed = content.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let cmd = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    appsdk_table_engine::find_rule(QQ_SLASH_COMMAND_SPEC_TABLE, |(aliases, _)| {
        aliases.contains(&cmd.as_str())
    })
    .expect("QQ_SLASH_COMMAND_SPEC_TABLE must have unique aliases")
    .map(|(_, kind)| *kind)
}

pub fn format_qq_targets_reply(data: &Value) -> String {
    let mut lines = vec!["[CEO] 可用投递目标列表：".to_string()];
    for t in data
        .get("targets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let busy = t.get("busy").and_then(Value::as_bool).unwrap_or(false);
        let live = t.get("liveCount").and_then(Value::as_u64).unwrap_or(1);
        let online = t.get("online").and_then(Value::as_bool).unwrap_or(true);
        let badge = if busy {
            format!("忙碌({live})")
        } else if !online {
            "离线".into()
        } else {
            "空闲".into()
        };
        let remote = t.get("remote").and_then(Value::as_bool).unwrap_or(false);
        let mid = t.get("machineId").and_then(Value::as_str).unwrap_or("local");
        let scope = if remote {
            format!("远端 {mid}")
        } else {
            "本机".into()
        };
        let addr = t.get("address").and_then(Value::as_str).unwrap_or("ceo");
        let label = t.get("label").and_then(Value::as_str).unwrap_or(addr);
        lines.push(format!("- [{addr}] {label} ({scope} · {badge})"));
    }
    lines.push(String::new());
    lines.push("用法：直接发消息默认给 CEO；加前缀 [project] 或 [machine.project] 指定项目；引用机器人消息回复自动路由给原发件方。".into());
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// 8. Attachment MIME Extension & Media Scope Endpoint Tables
// ---------------------------------------------------------------------------

// @table:protocols object=QqAttachmentMimeExt module=qqbot_op dir=spec
pub const QQ_ATTACHMENT_MIME_EXT_TABLE: &[(&str, &str)] = &[
    ("image/png", ".png"),
    ("image/jpeg", ".jpg"),
    ("image/gif", ".gif"),
    ("image/webp", ".webp"),
    ("image/bmp", ".bmp"),
    ("application/pdf", ".pdf"),
    ("text/plain", ".txt"),
];

pub fn resolve_qq_attachment_ext(content_type: &str, filename: &str) -> &'static str {
    let ct = content_type.to_ascii_lowercase();
    let base_ct = ct.split(';').next().unwrap_or("").trim();
    if let Some((_, ext)) =
        appsdk_table_engine::find_rule(QQ_ATTACHMENT_MIME_EXT_TABLE, |(m, _)| *m == base_ct)
            .expect("QQ_ATTACHMENT_MIME_EXT_TABLE must have unique MIME types")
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

pub fn sanitize_qq_path_segment(v: &str, fallback: &str) -> String {
    let s: String = v
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqScopeBucketRow {
    pub scope: &'static str,
    pub rest_bucket: &'static str,
}

// @table:protocols object=QqScopeEndpointSpec module=qqbot_op dir=spec
pub const QQ_SCOPE_ENDPOINT_SPEC_TABLE: &[QqScopeBucketRow] = &[
    QqScopeBucketRow {
        scope: "group",
        rest_bucket: "groups",
    },
    QqScopeBucketRow {
        scope: "c2c",
        rest_bucket: "users",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqTargetScopeRule {
    pub raw: &'static str,
    pub scope: &'static str,
}

// @table:decisions object=QqTargetScope module=qqbot_op
const QQ_TARGET_SCOPE_TABLE: &[QqTargetScopeRule] = &[
    QqTargetScopeRule { raw: "group", scope: "group" },
    QqTargetScopeRule { raw: "c2c", scope: "c2c" },
];

pub fn normalize_qq_target_scope(raw: Option<&str>) -> &'static str {
    let raw = raw.unwrap_or("");
    appsdk_table_engine::find_rule(QQ_TARGET_SCOPE_TABLE, |rule| rule.raw == raw)
        .expect("QQ_TARGET_SCOPE_TABLE raw values must be unique")
        .map(|rule| rule.scope)
        .unwrap_or("c2c")
}

pub fn build_qq_scope_endpoint(scope: &str, target_id: &str, resource: &str) -> String {
    let bucket = appsdk_table_engine::find_rule(QQ_SCOPE_ENDPOINT_SPEC_TABLE, |r| r.scope == scope)
        .expect("QQ_SCOPE_ENDPOINT_SPEC_TABLE must have unique scopes")
        .map(|r| r.rest_bucket)
        .unwrap_or("users");
    format!("/v2/{bucket}/{target_id}/{resource}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqMediaUploadKindRow {
    pub kind: &'static str,
    pub file_type_code: u64,
    pub include_file_name: bool,
}

// @table:protocols object=QqMediaUploadKindSpec module=qqbot_op dir=spec
pub const QQ_MEDIA_UPLOAD_KIND_TABLE: &[QqMediaUploadKindRow] = &[
    QqMediaUploadKindRow {
        kind: "file",
        file_type_code: 4,
        include_file_name: true,
    },
    QqMediaUploadKindRow {
        kind: "image",
        file_type_code: 1,
        include_file_name: false,
    },
];

pub fn lookup_qq_media_upload_kind(kind: &str) -> &'static QqMediaUploadKindRow {
    appsdk_table_engine::find_rule(QQ_MEDIA_UPLOAD_KIND_TABLE, |r| r.kind == kind)
        .expect("QQ_MEDIA_UPLOAD_KIND_TABLE must have unique kinds")
        .unwrap_or(&QQ_MEDIA_UPLOAD_KIND_TABLE[1])
}

// ---------------------------------------------------------------------------
// 9. Outbound Delivery Routing Decision Table (`QQ_OUTBOUND_DELIVERY_DECISION_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqOutboundDeliveryPlan {
    RelayToActiveCeo,
    LocalSendImage,
    LocalSendFile,
    LocalSendText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqOutboundDeliveryRule {
    pub has_local_creds: Option<bool>,
    pub is_active_ceo_node: Option<bool>,
    pub has_image_path: Option<bool>,
    pub has_file_path: Option<bool>,
    pub plan: QqOutboundDeliveryPlan,
}

// @table:decisions object=QqOutboundDeliveryRule module=qqbot_op
pub const QQ_OUTBOUND_DELIVERY_DECISION_TABLE: &[QqOutboundDeliveryRule] = &[
    QqOutboundDeliveryRule {
        has_local_creds: Some(false),
        is_active_ceo_node: Some(false),
        has_image_path: None,
        has_file_path: None,
        plan: QqOutboundDeliveryPlan::RelayToActiveCeo,
    },
    QqOutboundDeliveryRule {
        has_local_creds: Some(true),
        is_active_ceo_node: None,
        has_image_path: Some(true),
        has_file_path: None,
        plan: QqOutboundDeliveryPlan::LocalSendImage,
    },
    QqOutboundDeliveryRule {
        has_local_creds: Some(false),
        is_active_ceo_node: Some(true),
        has_image_path: Some(true),
        has_file_path: None,
        plan: QqOutboundDeliveryPlan::LocalSendImage,
    },
    QqOutboundDeliveryRule {
        has_local_creds: Some(true),
        is_active_ceo_node: None,
        has_image_path: Some(false),
        has_file_path: Some(true),
        plan: QqOutboundDeliveryPlan::LocalSendFile,
    },
    QqOutboundDeliveryRule {
        has_local_creds: Some(false),
        is_active_ceo_node: Some(true),
        has_image_path: Some(false),
        has_file_path: Some(true),
        plan: QqOutboundDeliveryPlan::LocalSendFile,
    },
    QqOutboundDeliveryRule {
        has_local_creds: Some(true),
        is_active_ceo_node: None,
        has_image_path: Some(false),
        has_file_path: Some(false),
        plan: QqOutboundDeliveryPlan::LocalSendText,
    },
    QqOutboundDeliveryRule {
        has_local_creds: Some(false),
        is_active_ceo_node: Some(true),
        has_image_path: Some(false),
        has_file_path: Some(false),
        plan: QqOutboundDeliveryPlan::LocalSendText,
    },
];

pub fn decide_qq_outbound_delivery_plan(
    has_local_creds: bool,
    is_active_ceo_node: bool,
    has_image_path: bool,
    has_file_path: bool,
) -> QqOutboundDeliveryPlan {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(QQ_OUTBOUND_DELIVERY_DECISION_TABLE, |r| {
        m(r.has_local_creds, has_local_creds)
            && m(r.is_active_ceo_node, is_active_ceo_node)
            && m(r.has_image_path, has_image_path)
            && m(r.has_file_path, has_file_path)
    })
    .expect("QQ_OUTBOUND_DELIVERY_DECISION_TABLE rules must be disjoint")
    .expect("QQ_OUTBOUND_DELIVERY_DECISION_TABLE must be exhaustive")
    .plan
}

// ---------------------------------------------------------------------------
// 11. `[address]` / `[machine.project]` / Quote-Reply Target Routing Table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QqWorkspaceRouteView {
    pub workspace_name: String,
    pub machine_id: Option<String>,
    /// `(project_id, project_name)` pairs registered under this workspace.
    pub projects: Vec<(String, String)>,
}

impl QqWorkspaceRouteView {
    fn matches_project_token(&self, token: &str) -> bool {
        self.workspace_name.eq_ignore_ascii_case(token)
            || self
                .projects
                .iter()
                .any(|(pid, pname)| pname.eq_ignore_ascii_case(token) || pid.eq_ignore_ascii_case(token))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QqResolvedRoute {
    LocalAgent {
        agent_key: String,
        sender_header: String,
        body: String,
    },
    RemoteProject {
        machine_id: String,
        project_address: String,
        sender_header: String,
        body: String,
    },
    NotFound {
        requested: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqTargetFallbackOutcome {
    DefaultCeo,
    ExplicitNotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqTargetFallbackRule {
    pub id: &'static str,
    pub has_candidate_addr: Option<bool>,
    pub is_ceo_keyword: Option<bool>,
    pub is_explicit_header: Option<bool>,
    pub outcome: QqTargetFallbackOutcome,
}

// @table:decisions object=QqTargetRouteRule module=qqbot_op
pub const QQ_TARGET_ROUTE_DECISION_TABLE: &[QqTargetFallbackRule] = &[
    QqTargetFallbackRule {
        id: "no_candidate_default_ceo",
        has_candidate_addr: Some(false),
        is_ceo_keyword: None,
        is_explicit_header: None,
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
    QqTargetFallbackRule {
        id: "ceo_keyword_default_ceo",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(true),
        is_explicit_header: None,
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
    QqTargetFallbackRule {
        id: "explicit_header_not_found",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(false),
        is_explicit_header: Some(true),
        outcome: QqTargetFallbackOutcome::ExplicitNotFound,
    },
    QqTargetFallbackRule {
        id: "quoted_stale_default_ceo",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(false),
        is_explicit_header: Some(false),
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
];

pub fn parse_qq_leading_bracket_header(raw_text: &str) -> (Option<String>, String) {
    let trimmed = raw_text.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some(close_idx) = rest.find(']') {
            let addr = rest[..close_idx].trim();
            if !addr.is_empty() {
                let body = rest[close_idx + 1..].trim_start().to_string();
                return (Some(addr.to_string()), body);
            }
        }
    }
    (None, raw_text.trim().to_string())
}

pub fn resolve_qqbot_route_pure(
    raw_text: &str,
    quoted_address: Option<&str>,
    local_node_id: &str,
    workspaces: &[QqWorkspaceRouteView],
    peer_ids: &[String],
) -> QqResolvedRoute {
    let (explicit_addr, body) = parse_qq_leading_bracket_header(raw_text);
    let is_explicit = explicit_addr.is_some();
    let candidate_addr = explicit_addr.or_else(|| {
        quoted_address
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    });

    let is_ceo = candidate_addr
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case("ceo"));
    if candidate_addr.is_none() || is_ceo {
        return QqResolvedRoute::LocalAgent {
            agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
            sender_header: "[CEO]".to_string(),
            body,
        };
    }

    let addr = candidate_addr.unwrap();

    // 1. Dotted `[machine.project]` form
    if let Some((mach_raw, proj_raw)) = addr.split_once('.') {
        let mach = mach_raw.trim();
        let proj = proj_raw.trim();
        if !mach.is_empty() && !proj.is_empty() {
            if mach.eq_ignore_ascii_case(local_node_id) || mach.eq_ignore_ascii_case("local") {
                if let Some((pid, ws_name)) = workspaces.iter().find_map(|w| {
                    if w.machine_id.is_none() && w.matches_project_token(proj) {
                        w.projects
                            .first()
                            .map(|(pid, _)| (pid.clone(), w.workspace_name.clone()))
                    } else {
                        None
                    }
                }) {
                    return QqResolvedRoute::LocalAgent {
                        agent_key: ha_types::agent_key_for_project(&pid, ConsoleAgentRole::Explicit),
                        sender_header: format!("[{ws_name}]"),
                        body,
                    };
                }
            } else {
                let peer_match = peer_ids
                    .iter()
                    .find(|k| k.eq_ignore_ascii_case(mach))
                    .cloned();
                let ws_match = workspaces.iter().find(|w| {
                    w.machine_id
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case(mach))
                        && w.matches_project_token(proj)
                });
                if let Some(w) = ws_match {
                    let mid = w.machine_id.clone().unwrap_or_else(|| mach.to_string());
                    return QqResolvedRoute::RemoteProject {
                        machine_id: mid.clone(),
                        project_address: w.workspace_name.clone(),
                        sender_header: format!("[{mid}.{}]", w.workspace_name),
                        body,
                    };
                }
                if let Some(peer_id) = peer_match {
                    return QqResolvedRoute::RemoteProject {
                        machine_id: peer_id.clone(),
                        project_address: proj.to_string(),
                        sender_header: format!("[{peer_id}.{proj}]"),
                        body,
                    };
                }
            }
        }
    }

    // 2. Unqualified `[project]` or `[workspace]` form
    if let Some(w) = workspaces.iter().find(|w| w.matches_project_token(&addr)) {
        if let Some(ref mid) = w.machine_id {
            return QqResolvedRoute::RemoteProject {
                machine_id: mid.clone(),
                project_address: w.workspace_name.clone(),
                sender_header: format!("[{mid}.{}]", w.workspace_name),
                body,
            };
        }
        if let Some((pid, _)) = w.projects.first() {
            return QqResolvedRoute::LocalAgent {
                agent_key: ha_types::agent_key_for_project(pid, ConsoleAgentRole::Explicit),
                sender_header: format!("[{}]", w.workspace_name),
                body,
            };
        }
    }

    // 3. Fallback via `QQ_TARGET_ROUTE_DECISION_TABLE`
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let outcome = appsdk_table_engine::decide(&(QQ_TARGET_ROUTE_DECISION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        m(r.has_candidate_addr, true)
            && m(r.is_ceo_keyword, false)
            && m(r.is_explicit_header, is_explicit)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|r| r.outcome)
    .unwrap_or(QqTargetFallbackOutcome::DefaultCeo);

    match outcome {
        QqTargetFallbackOutcome::ExplicitNotFound => QqResolvedRoute::NotFound { requested: addr },
        QqTargetFallbackOutcome::DefaultCeo => QqResolvedRoute::LocalAgent {
            agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
            sender_header: "[CEO]".to_string(),
            body,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qq_pairing_and_outbound_tables_cover_all_16_boolean_combinations() {
        for bound in [false, true] {
            for code in [false, true] {
                for matched in [false, true] {
                    for sender_ok in [false, true] {
                        let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
                        assert!(
                            QQ_PAIRING_BIND_DECISION_TABLE.iter().any(|r| {
                                m(r.has_bound_target, bound)
                                    && m(r.has_active_pair_code, code)
                                    && m(r.content_matches_pair_code, matched)
                                    && m(r.sender_matches_bound, sender_ok)
                            }),
                            "missing pairing rule for ({bound}, {code}, {matched}, {sender_ok})"
                        );
                    }
                }
            }
        }

        for creds in [false, true] {
            for ceo in [false, true] {
                for img in [false, true] {
                    for file in [false, true] {
                        let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
                        assert!(
                            QQ_OUTBOUND_DELIVERY_DECISION_TABLE.iter().any(|r| {
                                m(r.has_local_creds, creds)
                                    && m(r.is_active_ceo_node, ceo)
                                    && m(r.has_image_path, img)
                                    && m(r.has_file_path, file)
                            }),
                            "missing outbound rule for ({creds}, {ceo}, {img}, {file})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn qq_gateway_close_slash_and_target_routing_tables_behave_deterministically() {
        assert_eq!(decide_ws_close_recovery(4004), (true, true));
        assert_eq!(decide_ws_close_recovery(4009), (true, false));
        assert_eq!(decide_ws_close_recovery(1006), (false, false));

        assert_eq!(parse_qq_slash_command("/ls"), Some(QqSlashCommandKind::ListTargets));
        assert_eq!(parse_qq_slash_command("/status now"), Some(QqSlashCommandKind::Status));
        assert_eq!(parse_qq_slash_command("/help"), Some(QqSlashCommandKind::Help));
        assert_eq!(parse_qq_slash_command("hello"), None);

        let ws = vec![
            QqWorkspaceRouteView {
                workspace_name: "humanagent".into(),
                machine_id: None,
                projects: vec![("proj-ha".into(), "humanagent".into())],
            },
            QqWorkspaceRouteView {
                workspace_name: "net-patrol".into(),
                machine_id: Some("homewrt".into()),
                projects: vec![("proj-np".into(), "net-patrol".into())],
            },
        ];
        let peers = vec!["homewrt".to_string()];

        assert_eq!(
            resolve_qqbot_route_pure("[homewrt.net-patrol] ping", None, "mac-studio", &ws, &peers),
            QqResolvedRoute::RemoteProject {
                machine_id: "homewrt".into(),
                project_address: "net-patrol".into(),
                sender_header: "[homewrt.net-patrol]".into(),
                body: "ping".into(),
            }
        );
        assert_eq!(
            resolve_qqbot_route_pure("ok", Some("stale-deleted-proj"), "mac-studio", &ws, &peers),
            QqResolvedRoute::LocalAgent {
                agent_key: DEFAULT_CEO_AGENT_KEY.into(),
                sender_header: "[CEO]".into(),
                body: "ok".into(),
            }
        );
    }
}

#[cfg(test)]
mod wave3_qqbot_cartesian_uniqueness_tests {
    use super::*;

    #[test]
    fn qq_pairing_and_outbound_tables_are_complete_and_disjoint_over_all_16_states() {
        for bound in [false, true] {
            for code in [None, Some("123456")] {
                for msg in ["hello", "123456"] {
                    for sender_ok in [false, true] {
                        let _ = evaluate_qq_pairing_bind_decision(bound, code, msg, sender_ok);
                    }
                }
            }
        }
        for creds in [false, true] {
            for ceo in [false, true] {
                for img in [false, true] {
                    for file in [false, true] {
                        let _ = decide_qq_outbound_delivery_plan(creds, ceo, img, file);
                    }
                }
            }
        }
    }

    #[test]
    fn qq_gateway_error_delay_escalates_on_rate_limit_100017() {
        let rl_err = r#"qqbot API /gateway HTTP 400 Bad Request: {"message":"接口调用超过频率限制","code":100017}"#;
        assert_eq!(qq_gateway_error_delay_ms(0, rl_err), 60_000);
        assert_eq!(qq_gateway_error_delay_ms(1, rl_err), 120_000);
        assert_eq!(qq_gateway_error_delay_ms(4, rl_err), 900_000);
        assert_eq!(qq_gateway_error_delay_ms(10, rl_err), 900_000);
        assert_eq!(qq_gateway_error_delay_ms(0, "HTTP 429 Too Many Requests"), 60_000);
        assert_eq!(qq_gateway_error_delay_ms(0, "rate limit exceeded"), 60_000);
        assert_eq!(qq_gateway_error_delay_ms(0, "connection reset by peer"), 1_000);
        assert_eq!(qq_gateway_error_delay_ms(2, "dns timeout"), 5_000);
    }
}
