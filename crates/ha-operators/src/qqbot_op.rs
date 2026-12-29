//! Single-Source Declarative QQ Bot Protocol, Gateway Opcode, Pairing, Slash Command & Target Routing Tables.
//!
//! Centralizes all pure protocol constants, RFC 6455 WebSocket frame/close rules, QQ Bot Gateway
//! opcodes & dispatch events, pairing/binding decision tables, `[address]` / `[machine.project]`
//! target routing tables, outbound relay/media rules, and attachment MIME normalization for
//! `ha-runtime::qqbot`.

use ha_types::{ConsoleAgentRole, QqbotSlashCommand, DEFAULT_CEO_AGENT_KEY};
use pipeline_runtime::operators::lut;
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
    lut::lookup_value(QQ_WS_FRAME_OPCODE_TABLE, &opcode)
        .expect("QQ_WS_FRAME_OPCODE_TABLE must have unique opcodes")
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
    lut::lookup_value(QQ_GATEWAY_OPCODE_TABLE, &op)
        .expect("QQ_GATEWAY_OPCODE_TABLE must have unique opcodes")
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
    lut::lookup_value(QQ_DISPATCH_EVENT_TABLE, &t)
        .expect("QQ_DISPATCH_EVENT_TABLE must have unique event names")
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

// @table:decisions object=QqSlashCommandMappingRule module=qqbot_op
const QQ_SLASH_COMMAND_MAPPING_TABLE: &[(QqSlashCommandKind, QqbotSlashCommand)] = &[
    (QqSlashCommandKind::ListTargets, QqbotSlashCommand::ListTargets),
    (QqSlashCommandKind::Status, QqbotSlashCommand::Status),
    (QqSlashCommandKind::Help, QqbotSlashCommand::Help),
];

pub fn qqbot_slash_command_for_kind(kind: QqSlashCommandKind) -> QqbotSlashCommand {
    pipeline_runtime::lut::lookup_value(QQ_SLASH_COMMAND_MAPPING_TABLE, &kind)
        .expect("QQ_SLASH_COMMAND_MAPPING_TABLE kinds must be unique")
        .expect("QQ_SLASH_COMMAND_MAPPING_TABLE covers every QQ slash command kind")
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
- 引用回复：直接解析原发件对象与任务（若为审批卡片将直接处理并清空审批箱；无法识别原发件方时交给全局 CEO；显式地址无效时提示错误）\n\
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
    lines.push("用法：直接发消息默认给 CEO；加前缀 [project] 或 [machine.project] 指定项目；引用机器人消息直接回复原发件方（审批卡片会直接处理并清空审批箱，无法识别原发件方时交给全局 CEO；显式地址无效时提示错误）。".into());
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
    if let Some(ext) = lut::lookup_value(QQ_ATTACHMENT_MIME_EXT_TABLE, &base_ct)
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

// @table:protocols object=QqScopeEndpointSpec module=qqbot_op dir=spec
pub const QQ_SCOPE_ENDPOINT_SPEC_TABLE: &[(&'static str, &'static str)] = &[
    ("group", "groups"),
    ("c2c", "users"),
];

// @table:decisions object=QqTargetScope module=qqbot_op
const QQ_TARGET_SCOPE_TABLE: &[(&'static str, &'static str)] = &[
    ("group", "group"),
    ("c2c", "c2c"),
];

pub fn normalize_qq_target_scope(raw: Option<&str>) -> &'static str {
    let raw = raw.unwrap_or("");
    match pipeline_runtime::lut::lookup_unique(QQ_TARGET_SCOPE_TABLE, |(key, _)| *key == raw) {
        Ok((_, scope)) => scope,
        Err("TABLE_NO_MATCH") => "c2c",
        Err(error) => {
            eprintln!("[qqbot_op] QQ_TARGET_SCOPE_TABLE duplicate keys: {error}");
            "c2c"
        }
    }
}

pub fn build_qq_scope_endpoint(scope: &str, target_id: &str, resource: &str) -> String {
    let bucket =
        match pipeline_runtime::lut::lookup_unique(QQ_SCOPE_ENDPOINT_SPEC_TABLE, |(key, _)| *key == scope) {
            Ok((_, bucket)) => bucket,
            Err("TABLE_NO_MATCH") => "users",
            Err(error) => {
                eprintln!("[qqbot_op] QQ_SCOPE_ENDPOINT_SPEC_TABLE duplicate scopes: {error}");
                "users"
            }
        };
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


pub(crate) fn opt_flag_matches(opt: Option<bool>, actual: bool) -> bool {
    opt.is_none_or(|v| v == actual)
}

/// Shared checked rule-matcher for exhaustive disjoint decision tables in QQ/routing operators.
pub(crate) fn find_decision_rule<R, P>(
    table: &[R],
    matches: impl Fn(&R) -> bool,
    choose: impl FnOnce(&R) -> P,
) -> P {
    let rule = appsdk_table_engine::find_rule(table, matches)
        .expect("decision table rules must be disjoint")
        .expect("decision table must be exhaustive");
    choose(rule)
}

pub fn decide_qq_outbound_delivery_plan(
    has_local_creds: bool,
    is_active_ceo_node: bool,
    has_image_path: bool,
    has_file_path: bool,
) -> QqOutboundDeliveryPlan {
    find_decision_rule(
        QQ_OUTBOUND_DELIVERY_DECISION_TABLE,
        |r| {
            opt_flag_matches(r.has_local_creds, has_local_creds)
                && opt_flag_matches(r.is_active_ceo_node, is_active_ceo_node)
                && opt_flag_matches(r.has_image_path, has_image_path)
                && opt_flag_matches(r.has_file_path, has_file_path)
        },
        |r| r.plan,
    )
}

// ---------------------------------------------------------------------------
// 11. `[address]` / `[machine.project]` / Quote-Reply Target Routing Table
// ---------------------------------------------------------------------------

// @table:protocols object=QqNonAddressBadge module=qqbot_op dir=in
pub const QQ_NON_ADDRESS_BADGE_TABLE: &[(&str, &str)] = &[
    ("需要你审批", "approval_notice"),
    ("审批仍未处理", "approval_reminder"),
    ("系统", "system_notice"),
];

pub fn is_qq_non_address_badge(addr: &str) -> bool {
    let trimmed = addr.trim();
    lut::lookup_value(QQ_NON_ADDRESS_BADGE_TABLE, &trimmed)
        .expect("QQ_NON_ADDRESS_BADGE_TABLE must have unique badge labels")
        .is_some()
}

/// Recovers a legacy `proj-...` identifier from the first line of pre-fix approval notices
/// such as `"[需要你审批] proj-48522357 · 「鸿蒙与 Android 接入 OTA 发布」"`.
pub fn extract_qq_legacy_project_from_preview(text: &str) -> Option<String> {
    let first_line = text.lines().next().unwrap_or("").trim();
    first_line.split_whitespace().find_map(|tok| {
        let cleaned = tok.trim_matches(|c: char| {
            matches!(c, '[' | ']' | '(' | ')' | '（' | '）' | '·' | ':' | '：' | ',' | '，')
        });
        let rest = cleaned.strip_prefix("proj-")?;
        let valid = !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
        valid.then(|| cleaned.to_string())
    })
}

/// Extracts a `task-...` identifier (6..=32 hex chars) from an approval notice preview or reply line.
pub fn extract_qq_task_id_from_text(text: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for tok in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '[' | ']' | '(' | ')' | '（' | '）' | ':' | '：' | ',' | '，' | '。' | '；' | ';' | '·' | '#' | '＃'
            )
    }) {
        if let Some(hex) = tok.strip_prefix("task-") {
            if (6..=32).contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                found = Some(tok.to_string());
            }
        }
    }
    found
}

/// Ensures outbound QQ text carries the canonical leading `[<address>]` sender header so
/// quote-replies always resolve directly back to the sending object.
pub fn ensure_qq_sender_header(text: &str, address: &str) -> String {
    let trimmed_addr = address.trim();
    if trimmed_addr.is_empty() {
        return text.to_string();
    }
    if let (Some(existing), _) = parse_qq_leading_bracket_header(text) {
        if !is_qq_non_address_badge(&existing) {
            let matches_exact = existing.eq_ignore_ascii_case(trimmed_addr);
            let matches_suffix = existing
                .rsplit_once('.')
                .is_some_and(|(_, proj)| proj.eq_ignore_ascii_case(trimmed_addr));
            if matches_exact || matches_suffix {
                return text.to_string();
            }
        }
    }
    format!("[{trimmed_addr}]\n{text}")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QqQuoteRouteInput<'a> {
    pub is_quote_reply: bool,
    pub quoted_address: Option<&'a str>,
    pub quoted_agent_key: Option<&'a str>,
    pub quoted_project_id: Option<&'a str>,
    pub quoted_text: Option<&'a str>,
}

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
    pub is_quote_reply: Option<bool>,
    pub outcome: QqTargetFallbackOutcome,
}

// @table:decisions object=QqTargetRouteRule module=qqbot_op
pub const QQ_TARGET_ROUTE_DECISION_TABLE: &[QqTargetFallbackRule] = &[
    QqTargetFallbackRule {
        id: "no_candidate_non_quote_default_ceo",
        has_candidate_addr: Some(false),
        is_ceo_keyword: None,
        is_explicit_header: Some(false),
        is_quote_reply: Some(false),
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
    QqTargetFallbackRule {
        id: "no_candidate_quote_default_ceo",
        has_candidate_addr: Some(false),
        is_ceo_keyword: None,
        is_explicit_header: Some(false),
        is_quote_reply: Some(true),
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
    QqTargetFallbackRule {
        id: "ceo_keyword_default_ceo",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(true),
        is_explicit_header: None,
        is_quote_reply: None,
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
    QqTargetFallbackRule {
        id: "explicit_header_not_found",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(false),
        is_explicit_header: Some(true),
        is_quote_reply: None,
        outcome: QqTargetFallbackOutcome::ExplicitNotFound,
    },
    QqTargetFallbackRule {
        id: "quoted_unresolved_default_ceo",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(false),
        is_explicit_header: Some(false),
        is_quote_reply: Some(true),
        outcome: QqTargetFallbackOutcome::DefaultCeo,
    },
    QqTargetFallbackRule {
        id: "non_quote_unresolved_not_found",
        has_candidate_addr: Some(true),
        is_ceo_keyword: Some(false),
        is_explicit_header: Some(false),
        is_quote_reply: Some(false),
        outcome: QqTargetFallbackOutcome::ExplicitNotFound,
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

fn evaluate_qq_target_fallback(
    has_candidate_addr: bool,
    is_ceo_keyword: bool,
    is_explicit_header: bool,
    is_quote_reply: bool,
) -> QqTargetFallbackOutcome {
    find_decision_rule(
        QQ_TARGET_ROUTE_DECISION_TABLE,
        |r| {
            opt_flag_matches(r.has_candidate_addr, has_candidate_addr)
                && opt_flag_matches(r.is_ceo_keyword, is_ceo_keyword)
                && opt_flag_matches(r.is_explicit_header, is_explicit_header)
                && opt_flag_matches(r.is_quote_reply, is_quote_reply)
        },
        |r| r.outcome,
    )
}

fn select_quoted_candidate_addr(quote: &QqQuoteRouteInput<'_>) -> Option<String> {
    let raw_addr = quote
        .quoted_address
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(addr) = raw_addr.filter(|a| !is_qq_non_address_badge(a)) {
        return Some(addr.to_string());
    }
    if let Some(pid) = quote
        .quoted_project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if ha_types::is_global_project(pid) {
            return Some("ceo".to_string());
        }
        return Some(pid.to_string());
    }
    if let Some(legacy_pid) = quote
        .quoted_text
        .and_then(extract_qq_legacy_project_from_preview)
    {
        return Some(legacy_pid);
    }
    if let Some(ak) = quote
        .quoted_agent_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if ha_types::is_ceo_agent(ak) {
            return Some("ceo".to_string());
        }
        let pid = ha_types::project_id_from_agent_key(ak);
        if !pid.is_empty() {
            return Some(pid.to_string());
        }
    }
    raw_addr.map(ToString::to_string)
}

fn resolve_local_agent_key_for_project(
    pid: &str,
    is_explicit: bool,
    quote: &QqQuoteRouteInput<'_>,
) -> String {
    if !is_explicit && quote.is_quote_reply {
        if let Some(ak) = quote
            .quoted_agent_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let same_project = ha_types::project_id_from_agent_key(ak) == pid;
            let role = ConsoleAgentRole::from_agent_key(ak);
            if same_project
                && matches!(role, ConsoleAgentRole::Explicit | ConsoleAgentRole::TechMaster)
            {
                return ak.to_string();
            }
        }
    }
    ha_types::agent_key_for_project(pid, ConsoleAgentRole::Explicit)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QqRouteQuoteOutcome {
    pub route: QqResolvedRoute,
    pub quote_unresolved_fallback: bool,
}

pub fn resolve_qqbot_route_with_quote_outcome(
    raw_text: &str,
    quote: &QqQuoteRouteInput<'_>,
    local_node_id: &str,
    workspaces: &[QqWorkspaceRouteView],
    peer_ids: &[String],
) -> QqRouteQuoteOutcome {
    let route = resolve_qqbot_route_pure_impl(raw_text, quote, local_node_id, workspaces, peer_ids);
    let explicit_address = parse_qq_leading_bracket_header(raw_text).0.is_some();
    // 只有决策表兜底（引用的候选地址缺失或无法落到任何可达对象）才算引用未解析；
    // 已解析到 CEO 的引用（quoted_address/quoted_agent_key 即 CEO）不是兜底。
    let quote_target_known = select_quoted_candidate_addr(quote)
        .is_some_and(|addr| addr.eq_ignore_ascii_case("ceo"));
    let quote_unresolved_fallback = quote.is_quote_reply
        && !explicit_address
        && !quote_target_known
        && matches!(
            &route,
            QqResolvedRoute::LocalAgent { agent_key, .. }
                if agent_key.as_str() == DEFAULT_CEO_AGENT_KEY
        );
    QqRouteQuoteOutcome { route, quote_unresolved_fallback }
}

pub fn format_qq_quoted_preview(preview: &str, max_chars: usize) -> String {
    format!("（引用消息：{}）", preview.chars().take(max_chars).collect::<String>())
}

pub fn resolve_qqbot_route_pure(
    raw_text: &str,
    quote: &QqQuoteRouteInput<'_>,
    local_node_id: &str,
    workspaces: &[QqWorkspaceRouteView],
    peer_ids: &[String],
) -> QqResolvedRoute {
    resolve_qqbot_route_with_quote_outcome(raw_text, quote, local_node_id, workspaces, peer_ids).route
}

fn resolve_qqbot_route_pure_impl(
    raw_text: &str,
    quote: &QqQuoteRouteInput<'_>,
    local_node_id: &str,
    workspaces: &[QqWorkspaceRouteView],
    peer_ids: &[String],
) -> QqResolvedRoute {
    let (explicit_addr, body) = parse_qq_leading_bracket_header(raw_text);
    let is_explicit = explicit_addr.is_some();
    let candidate_addr = if is_explicit {
        explicit_addr
    } else if quote.is_quote_reply {
        select_quoted_candidate_addr(quote)
    } else {
        None
    };

    let Some(addr) = candidate_addr else {
        let outcome = evaluate_qq_target_fallback(false, false, false, quote.is_quote_reply);
        return match outcome {
            QqTargetFallbackOutcome::DefaultCeo => QqResolvedRoute::LocalAgent {
                agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
                sender_header: "[CEO]".to_string(),
                body,
            },
            QqTargetFallbackOutcome::ExplicitNotFound => QqResolvedRoute::NotFound {
                requested: "被引用消息原发件方".to_string(),
            },
        };
    };

    if addr.eq_ignore_ascii_case("ceo") {
        return QqResolvedRoute::LocalAgent {
            agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
            sender_header: "[CEO]".to_string(),
            body,
        };
    }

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
                        agent_key: resolve_local_agent_key_for_project(&pid, is_explicit, quote),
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

    // 2. Unqualified `[project]`, `[workspace]`, or `[proj-id]` form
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
                agent_key: resolve_local_agent_key_for_project(pid, is_explicit, quote),
                sender_header: format!("[{}]", w.workspace_name),
                body,
            };
        }
    }

    // 3. Fallback via `QQ_TARGET_ROUTE_DECISION_TABLE` (only explicit headers fail closed)
    let outcome = evaluate_qq_target_fallback(true, false, is_explicit, quote.is_quote_reply);
    match outcome {
        QqTargetFallbackOutcome::ExplicitNotFound => QqResolvedRoute::NotFound { requested: addr },
        QqTargetFallbackOutcome::DefaultCeo => QqResolvedRoute::LocalAgent {
            agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
            sender_header: "[CEO]".to_string(),
            body,
        },
    }
}

// ---------------------------------------------------------------------------
// 12. Direct QQ Approval Command & Dispatch Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqApprovalVerb {
    Approve,
    Reject,
}

// @table:protocols object=QqApprovalVerbPrefix module=qqbot_op dir=in
pub const QQ_APPROVAL_VERB_PREFIX_TABLE: &[(&str, QqApprovalVerb)] = &[
    ("批准", QqApprovalVerb::Approve),
    ("同意", QqApprovalVerb::Approve),
    ("通过", QqApprovalVerb::Approve),
    ("拒绝", QqApprovalVerb::Reject),
    ("不同意", QqApprovalVerb::Reject),
    ("驳回", QqApprovalVerb::Reject),
    ("approve", QqApprovalVerb::Approve),
    ("approved", QqApprovalVerb::Approve),
    ("reject", QqApprovalVerb::Reject),
    ("rejected", QqApprovalVerb::Reject),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QqParsedApprovalCommand {
    pub verb: QqApprovalVerb,
    pub explicit_target_id: Option<String>,
    pub note: String,
}

fn is_approval_verb_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(ch, ':' | '：' | '#' | '＃' | ',' | '，' | '。' | '!' | '！')
}

fn looks_like_approval_target_id(token: &str) -> bool {
    let cleaned = token.trim_start_matches(['#', '＃']).trim();
    if cleaned.starts_with("task-") || cleaned.starts_with("appr-") {
        return cleaned.len() > 5;
    }
    (6..=32).contains(&cleaned.len()) && cleaned.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn parse_qq_approval_command(raw_text: &str) -> Option<QqParsedApprovalCommand> {
    let (_, body) = parse_qq_leading_bracket_header(raw_text);
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();
    let matched = appsdk_table_engine::find_rule(QQ_APPROVAL_VERB_PREFIX_TABLE, |(prefix, _)| {
        let rest_opt = if prefix.is_ascii() {
            lowered.strip_prefix(prefix).map(|r| &trimmed[trimmed.len() - r.len()..])
        } else {
            trimmed.strip_prefix(prefix)
        };
        rest_opt.is_some_and(|rest| {
            rest.is_empty() || rest.chars().next().is_some_and(is_approval_verb_boundary)
        })
    })
    .expect("QQ_APPROVAL_VERB_PREFIX_TABLE must have unambiguous prefixes")?;

    let (prefix, verb) = *matched;
    let rest_raw = if prefix.is_ascii() {
        &trimmed[prefix.len()..]
    } else {
        trimmed.strip_prefix(prefix).unwrap_or("")
    };
    let rest = rest_raw
        .trim_start_matches(|c: char| is_approval_verb_boundary(c))
        .trim();
    if rest.is_empty() {
        return Some(QqParsedApprovalCommand {
            verb,
            explicit_target_id: None,
            note: String::new(),
        });
    }
    let (first, tail) = match rest.split_once(char::is_whitespace) {
        Some((f, t)) => (f.trim(), t.trim()),
        None => (rest, ""),
    };
    if looks_like_approval_target_id(first) {
        let id = first.trim_start_matches(['#', '＃']).trim().to_string();
        Some(QqParsedApprovalCommand {
            verb,
            explicit_target_id: Some(id),
            note: tail.to_string(),
        })
    } else {
        Some(QqParsedApprovalCommand {
            verb,
            explicit_target_id: None,
            note: rest.to_string(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqApprovalDispatchDisposition {
    ResolveApproveExplicit,
    ResolveRejectExplicit,
    ResolveApproveQuoted,
    ResolveRejectQuoted,
    ResolveFeedbackQuotedFreeText,
    RequireExplicitPermissionVerb,
    NormalRoute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqApprovalDispatchRule {
    pub has_explicit_task_match: Option<bool>,
    pub has_quoted_pending_approval: Option<bool>,
    pub verb: Option<Option<QqApprovalVerb>>,
    pub is_permission_approval: Option<bool>,
    pub disposition: QqApprovalDispatchDisposition,
}

// @table:decisions object=QqApprovalDispatchRule module=qqbot_op
pub const QQ_APPROVAL_DISPATCH_TABLE: &[QqApprovalDispatchRule] = &[
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(true),
        has_quoted_pending_approval: None,
        verb: Some(Some(QqApprovalVerb::Approve)),
        is_permission_approval: None,
        disposition: QqApprovalDispatchDisposition::ResolveApproveExplicit,
    },
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(true),
        has_quoted_pending_approval: None,
        verb: Some(Some(QqApprovalVerb::Reject)),
        is_permission_approval: None,
        disposition: QqApprovalDispatchDisposition::ResolveRejectExplicit,
    },
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(false),
        has_quoted_pending_approval: Some(true),
        verb: Some(Some(QqApprovalVerb::Approve)),
        is_permission_approval: None,
        disposition: QqApprovalDispatchDisposition::ResolveApproveQuoted,
    },
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(false),
        has_quoted_pending_approval: Some(true),
        verb: Some(Some(QqApprovalVerb::Reject)),
        is_permission_approval: None,
        disposition: QqApprovalDispatchDisposition::ResolveRejectQuoted,
    },
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(false),
        has_quoted_pending_approval: Some(true),
        verb: Some(None),
        is_permission_approval: Some(false),
        disposition: QqApprovalDispatchDisposition::ResolveFeedbackQuotedFreeText,
    },
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(false),
        has_quoted_pending_approval: Some(true),
        verb: Some(None),
        is_permission_approval: Some(true),
        disposition: QqApprovalDispatchDisposition::RequireExplicitPermissionVerb,
    },
    QqApprovalDispatchRule {
        has_explicit_task_match: Some(false),
        has_quoted_pending_approval: Some(false),
        verb: None,
        is_permission_approval: None,
        disposition: QqApprovalDispatchDisposition::NormalRoute,
    },
];

pub fn evaluate_qq_approval_dispatch(
    has_explicit_task_match: bool,
    has_quoted_pending_approval: bool,
    verb: Option<QqApprovalVerb>,
    is_permission_approval: bool,
) -> QqApprovalDispatchDisposition {
    let m_bool = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let m_verb = |opt: Option<Option<QqApprovalVerb>>, actual: Option<QqApprovalVerb>| {
        opt.is_none_or(|v| v == actual)
    };
    appsdk_table_engine::find_rule(QQ_APPROVAL_DISPATCH_TABLE, |r| {
        m_bool(r.has_explicit_task_match, has_explicit_task_match)
            && m_bool(r.has_quoted_pending_approval, has_quoted_pending_approval)
            && m_verb(r.verb, verb)
            && m_bool(r.is_permission_approval, is_permission_approval)
    })
    .expect("QQ_APPROVAL_DISPATCH_TABLE rules must be disjoint")
    .expect("QQ_APPROVAL_DISPATCH_TABLE must be exhaustive")
    .disposition
}

// ---------------------------------------------------------------------------
// 13. Target-Sticky 30s Inbound Batch Coalescing Table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QqBatchTargetKey {
    LocalAgent(String),
    RemoteProject {
        machine_id: String,
        project_address: String,
    },
}

pub fn qq_batch_target_key_from_route(route: &QqResolvedRoute) -> Option<QqBatchTargetKey> {
    match route {
        QqResolvedRoute::LocalAgent { agent_key, .. } => {
            Some(QqBatchTargetKey::LocalAgent(agent_key.clone()))
        }
        QqResolvedRoute::RemoteProject {
            machine_id,
            project_address,
            ..
        } => Some(QqBatchTargetKey::RemoteProject {
            machine_id: machine_id.to_ascii_lowercase(),
            project_address: project_address.to_ascii_lowercase(),
        }),
        QqResolvedRoute::NotFound { .. } => None,
    }
}

pub fn qq_message_specifies_target(raw_text: &str, is_quote_reply: bool) -> bool {
    is_quote_reply || parse_qq_leading_bracket_header(raw_text).0.is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqBatchCoalesceAction {
    FlushPendingAndDispatchInvalidNow,
    StartNewBatch,
    AppendToExistingBatch,
    FlushExistingAndStartNewBatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqBatchCoalesceRule {
    pub has_pending_batch: Option<bool>,
    pub incoming_specifies_target: Option<bool>,
    pub incoming_target_resolved: Option<bool>,
    pub incoming_matches_pending_target: Option<bool>,
    pub action: QqBatchCoalesceAction,
}

// @table:decisions object=QqBatchCoalesceRule module=qqbot_op
pub const QQ_BATCH_COALESCE_DECISION_TABLE: &[QqBatchCoalesceRule] = &[
    QqBatchCoalesceRule {
        has_pending_batch: None,
        incoming_specifies_target: Some(true),
        incoming_target_resolved: Some(false),
        incoming_matches_pending_target: None,
        action: QqBatchCoalesceAction::FlushPendingAndDispatchInvalidNow,
    },
    QqBatchCoalesceRule {
        has_pending_batch: Some(false),
        incoming_specifies_target: Some(false),
        incoming_target_resolved: None,
        incoming_matches_pending_target: None,
        action: QqBatchCoalesceAction::StartNewBatch,
    },
    QqBatchCoalesceRule {
        has_pending_batch: Some(false),
        incoming_specifies_target: Some(true),
        incoming_target_resolved: Some(true),
        incoming_matches_pending_target: None,
        action: QqBatchCoalesceAction::StartNewBatch,
    },
    QqBatchCoalesceRule {
        has_pending_batch: Some(true),
        incoming_specifies_target: Some(false),
        incoming_target_resolved: None,
        incoming_matches_pending_target: None,
        action: QqBatchCoalesceAction::AppendToExistingBatch,
    },
    QqBatchCoalesceRule {
        has_pending_batch: Some(true),
        incoming_specifies_target: Some(true),
        incoming_target_resolved: Some(true),
        incoming_matches_pending_target: Some(true),
        action: QqBatchCoalesceAction::AppendToExistingBatch,
    },
    QqBatchCoalesceRule {
        has_pending_batch: Some(true),
        incoming_specifies_target: Some(true),
        incoming_target_resolved: Some(true),
        incoming_matches_pending_target: Some(false),
        action: QqBatchCoalesceAction::FlushExistingAndStartNewBatch,
    },
];

pub fn evaluate_qq_batch_coalesce_decision(
    has_pending_batch: bool,
    incoming_specifies_target: bool,
    incoming_target_resolved: bool,
    incoming_matches_pending_target: bool,
) -> QqBatchCoalesceAction {
    find_decision_rule(
        QQ_BATCH_COALESCE_DECISION_TABLE,
        |r| {
            let checks = (
                opt_flag_matches(r.has_pending_batch, has_pending_batch),
                opt_flag_matches(r.incoming_specifies_target, incoming_specifies_target),
                opt_flag_matches(r.incoming_target_resolved, incoming_target_resolved),
                opt_flag_matches(
                    r.incoming_matches_pending_target,
                    incoming_matches_pending_target,
                ),
            );
            checks.0 && checks.1 && checks.2 && checks.3
        },
        |r| r.action,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_workspaces() -> Vec<QqWorkspaceRouteView> {
        vec![QqWorkspaceRouteView {
            workspace_name: "FIClash".to_string(),
            machine_id: None,
            projects: vec![("proj-48522357".to_string(), "鸿蒙与 Android 接入 OTA 发布".to_string())],
        }]
    }

    #[test]
    fn qq_help_distinguishes_unknown_quote_from_invalid_explicit_address() {
        let targets = format_qq_targets_reply(&Value::Null);
        for text in [QQ_HELP_TEXT, targets.as_str()] {
            assert!(text.contains("无法识别原发件方时交给全局 CEO"));
            assert!(text.contains("显式地址无效时提示错误"));
        }
    }

    #[test]
    fn unresolved_quote_uses_ceo_without_overriding_explicit_target() {
        let ws = sample_workspaces();
        for quoted_address in [None, Some("需要你审批"), Some("stale-deleted-proj")] {
            let quote = QqQuoteRouteInput {
                is_quote_reply: true,
                quoted_address,
                ..Default::default()
            };
            assert_eq!(
                resolve_qqbot_route_pure("继续", &quote, "local", &ws, &[]),
                QqResolvedRoute::LocalAgent {
                    agent_key: DEFAULT_CEO_AGENT_KEY.into(),
                    sender_header: "[CEO]".into(),
                    body: "继续".into(),
                }
            );
            assert_eq!(
                resolve_qqbot_route_pure("[missing] 继续", &quote, "local", &ws, &[]),
                QqResolvedRoute::NotFound {
                    requested: "missing".into()
                }
            );
        }
    }

    #[test]
    fn resolved_ceo_quote_is_not_flagged_as_unresolved_fallback() {
        let ws = sample_workspaces();
        for quote in [
            QqQuoteRouteInput {
                is_quote_reply: true,
                quoted_address: Some("ceo"),
                ..Default::default()
            },
            QqQuoteRouteInput {
                is_quote_reply: true,
                quoted_agent_key: Some(DEFAULT_CEO_AGENT_KEY),
                ..Default::default()
            },
        ] {
            let outcome = resolve_qqbot_route_with_quote_outcome("继续", &quote, "local", &ws, &[]);
            assert_eq!(
                outcome.route,
                QqResolvedRoute::LocalAgent {
                    agent_key: DEFAULT_CEO_AGENT_KEY.into(),
                    sender_header: "[CEO]".into(),
                    body: "继续".into(),
                }
            );
            assert!(!outcome.quote_unresolved_fallback);
        }
    }

    #[test]
    fn unresolved_quote_fallback_flag_is_set_only_for_decision_table_ceo_default() {
        let ws = sample_workspaces();
        let unresolved = resolve_qqbot_route_with_quote_outcome(
            "继续",
            &QqQuoteRouteInput {
                is_quote_reply: true,
                quoted_address: Some("stale-deleted-proj"),
                ..Default::default()
            },
            "local",
            &ws,
            &[],
        );
        assert!(unresolved.quote_unresolved_fallback);
        let explicit = resolve_qqbot_route_with_quote_outcome(
            "[missing] 继续",
            &QqQuoteRouteInput {
                is_quote_reply: true,
                quoted_address: Some("stale-deleted-proj"),
                ..Default::default()
            },
            "local",
            &ws,
            &[],
        );
        assert_eq!(
            explicit.route,
            QqResolvedRoute::NotFound { requested: "missing".into() }
        );
        assert!(!explicit.quote_unresolved_fallback);
    }

    #[test]
    fn quote_reply_recovers_legacy_approval_preview_project_id() {
        let ws = sample_workspaces();
        let preview = "[需要你审批] proj-48522357 · 「鸿蒙与 Android 接入 OTA 发布」\n回复：批准 task-12561b91 或 拒绝 task-12561b91";
        let route = resolve_qqbot_route_pure(
            "你自己点击，帮我通过这个认证就好了，我授权你去接受这个协议",
            &QqQuoteRouteInput {
                is_quote_reply: true,
                quoted_address: Some("需要你审批"),
                quoted_text: Some(preview),
                ..Default::default()
            },
            "local",
            &ws,
            &[],
        );
        assert_eq!(
            route,
            QqResolvedRoute::LocalAgent {
                agent_key: "proj-48522357:explicit".to_string(),
                sender_header: "[FIClash]".to_string(),
                body: "你自己点击，帮我通过这个认证就好了，我授权你去接受这个协议".to_string(),
            }
        );
        assert_eq!(
            extract_qq_task_id_from_text(preview).as_deref(),
            Some("task-12561b91")
        );
    }

    #[test]
    fn qq_approval_dispatch_table_resolves_quoted_feedback_and_guards_permission() {
        assert_eq!(
            parse_qq_approval_command("批准 task-12561b91"),
            Some(QqParsedApprovalCommand {
                verb: QqApprovalVerb::Approve,
                explicit_target_id: Some("task-12561b91".into()),
                note: String::new(),
            })
        );
        assert_eq!(
            parse_qq_approval_command("拒绝 #f813461f"),
            Some(QqParsedApprovalCommand {
                verb: QqApprovalVerb::Reject,
                explicit_target_id: Some("f813461f".into()),
                note: String::new(),
            })
        );
        assert_eq!(
            parse_qq_approval_command("批准"),
            Some(QqParsedApprovalCommand {
                verb: QqApprovalVerb::Approve,
                explicit_target_id: None,
                note: String::new(),
            })
        );
        assert_eq!(parse_qq_approval_command("通过这个认证就好了"), None);
        assert_eq!(
            evaluate_qq_approval_dispatch(false, true, None, false),
            QqApprovalDispatchDisposition::ResolveFeedbackQuotedFreeText
        );
        assert_eq!(
            evaluate_qq_approval_dispatch(false, true, None, true),
            QqApprovalDispatchDisposition::RequireExplicitPermissionVerb
        );
        assert_eq!(
            evaluate_qq_approval_dispatch(false, true, Some(QqApprovalVerb::Approve), true),
            QqApprovalDispatchDisposition::ResolveApproveQuoted
        );
        assert_eq!(
            evaluate_qq_approval_dispatch(true, false, Some(QqApprovalVerb::Reject), false),
            QqApprovalDispatchDisposition::ResolveRejectExplicit
        );
    }

    #[test]
    fn qq_batch_coalesce_decision_table_is_exhaustive_and_disjoint() {
        for has_pending in [false, true] {
            for specifies in [false, true] {
                for resolved in [false, true] {
                    for matches_pending in [false, true] {
                        let actual = evaluate_qq_batch_coalesce_decision(
                            has_pending,
                            specifies,
                            resolved,
                            matches_pending,
                        );
                        let expected = if specifies && !resolved {
                            QqBatchCoalesceAction::FlushPendingAndDispatchInvalidNow
                        } else if !has_pending {
                            QqBatchCoalesceAction::StartNewBatch
                        } else if !specifies || matches_pending {
                            QqBatchCoalesceAction::AppendToExistingBatch
                        } else {
                            QqBatchCoalesceAction::FlushExistingAndStartNewBatch
                        };
                        assert_eq!(
                            actual, expected,
                            "pending={has_pending} specifies={specifies} resolved={resolved} matches={matches_pending}"
                        );
                    }
                }
            }
        }

        assert!(qq_message_specifies_target("普通后续补充", false) == false);
        assert!(qq_message_specifies_target("[FIClash] 补充", false));
        assert!(qq_message_specifies_target("补充", true));
        assert_eq!(
            qq_batch_target_key_from_route(&QqResolvedRoute::LocalAgent {
                agent_key: "proj-1:explicit".into(),
                sender_header: "[P]".into(),
                body: "hi".into(),
            }),
            Some(QqBatchTargetKey::LocalAgent("proj-1:explicit".into()))
        );
        assert_eq!(
            qq_batch_target_key_from_route(&QqResolvedRoute::RemoteProject {
                machine_id: "Mac-Studio".into(),
                project_address: "FIClash".into(),
                sender_header: "[Mac-Studio.FIClash]".into(),
                body: "hi".into(),
            }),
            Some(QqBatchTargetKey::RemoteProject {
                machine_id: "mac-studio".into(),
                project_address: "ficlash".into(),
            })
        );
        assert_eq!(
            qq_batch_target_key_from_route(&QqResolvedRoute::NotFound {
                requested: "ghost".into(),
            }),
            None
        );
    }
}


