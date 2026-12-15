//! Typed HumanAgent bridge over `inference-hygiene-chip@0.1.0` (`appsdk-chip-wasm/v1`).

use super::runtime::{SealedChipHost, WasmChipError};
use ha_types::{ImageAttachment, MessageRole, ModelMessage, ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::sync::OnceLock;

pub const HYGIENE_CHIP_ID: &str = "inference-hygiene-chip";
pub const HYGIENE_CHIP_VERSION: &str = "0.1.0";

pub static HYGIENE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(HYGIENE_CHIP_ID, HYGIENE_CHIP_VERSION);

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HygienePolicyTable {
    pub missing_tool_note_template: String,
    pub head_percent: usize,
    pub max_tool_chars: usize,
    pub omit_notice_template: String,
    pub spill_notice_template: String,
    pub spin_failure_threshold: u8,
    pub spin_reason_template: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HygieneRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HygieneToolCall {
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HygieneMessage {
    pub role: HygieneRole,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<HygieneToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolBatchItem {
    pub index: usize,
    pub call_id: String,
    pub name: String,
    pub ok: bool,
    pub output: String,
    #[serde(default)]
    pub duration_ms: u128,
    #[serde(default)]
    pub spill_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
struct HygieneRequest {
    op: &'static str,
    #[serde(default)]
    messages: Vec<HygieneMessage>,
    #[serde(default)]
    drop_call_ids: Vec<String>,
    #[serde(default)]
    items: Vec<ToolBatchItem>,
    #[serde(default)]
    prev_failed_tool: Option<String>,
    #[serde(default)]
    prev_consecutive_failures: u8,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HygieneToolCallRef<'a> {
    call_id: &'a str,
    name: &'a str,
    arguments: &'a BTreeMap<String, Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HygieneMessageRef<'a> {
    role: HygieneRole,
    content: &'a str,
    tool_calls: Vec<HygieneToolCallRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct HygieneSanitizeRequestRef<'a> {
    op: &'static str,
    messages: Vec<HygieneMessageRef<'a>>,
    drop_call_ids: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizePairingOutput {
    pub messages: Vec<HygieneMessage>,
    pub synthesized_pairs: usize,
    pub dropped_orphans: usize,
    pub dropped_failed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReduceToolBatchOutput {
    pub paired_messages: Vec<HygieneMessage>,
    pub trace_labels: Vec<String>,
    #[serde(default)]
    pub last_failed_tool: Option<String>,
    pub consecutive_failures: u8,
    #[serde(default)]
    pub runaway_spin_reason: Option<String>,
}

pub const HA_MISSING_TOOL_NOTE_TEMPLATE: &str =
    "[tool={name} ok=false] skipped or interrupted before tool output was recorded";
pub const HA_OMIT_NOTICE_TEMPLATE: &str =
    "\n\n... [已按保头保尾策略省略中间 {omitted} 字符{spill}] ...\n\n";
pub const HA_SPILL_NOTICE_TEMPLATE: &str = "; 完整输出已落盘: {path}（可用 read_file 分段读取）";
pub const HA_SPIN_REASON_TEMPLATE: &str =
    "工具 {tool} 已连续失败 {count} 次。请停止重复相同调用，立即更换排查思路，或调用 turn.end(outcome=\"failed\", ...) 报告阻塞原因交回责任人。";

/// HumanAgent cold hygiene policy table injected into `inference-hygiene-chip@0.1.0`.
pub fn ha_hygiene_policy(max_tool_chars: usize, spin_failure_threshold: u8) -> HygienePolicyTable {
    HygienePolicyTable {
        missing_tool_note_template: HA_MISSING_TOOL_NOTE_TEMPLATE.to_string(),
        head_percent: 40,
        max_tool_chars,
        omit_notice_template: HA_OMIT_NOTICE_TEMPLATE.to_string(),
        spill_notice_template: HA_SPILL_NOTICE_TEMPLATE.to_string(),
        spin_failure_threshold,
        spin_reason_template: HA_SPIN_REASON_TEMPLATE.to_string(),
    }
}

fn default_pairing_policy_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES
        .get_or_init(|| {
            serde_json::to_vec(&ha_hygiene_policy(24_000, 0))
                .expect("static hygiene policy serializes")
        })
        .as_slice()
}

fn default_tool_batch_policy_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES
        .get_or_init(|| {
            serde_json::to_vec(&ha_hygiene_policy(
                24_000,
                crate::fsm::MAX_CONSECUTIVE_TOOL_FAILURES,
            ))
            .expect("static tool batch hygiene policy serializes")
        })
        .as_slice()
}

pub fn hygiene_role(role: MessageRole) -> HygieneRole {
    match role {
        MessageRole::System => HygieneRole::System,
        MessageRole::User => HygieneRole::User,
        MessageRole::Assistant => HygieneRole::Assistant,
        MessageRole::Tool => HygieneRole::Tool,
    }
}

pub fn model_role(role: HygieneRole) -> MessageRole {
    match role {
        HygieneRole::System => MessageRole::System,
        HygieneRole::User => MessageRole::User,
        HygieneRole::Assistant => MessageRole::Assistant,
        HygieneRole::Tool => MessageRole::Tool,
    }
}

pub fn to_hygiene_message(msg: &ModelMessage) -> HygieneMessage {
    HygieneMessage {
        role: hygiene_role(msg.role),
        content: msg.content.clone(),
        tool_calls: msg
            .tool_calls
            .iter()
            .map(|tc| HygieneToolCall {
                call_id: tc.call_id.clone(),
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            })
            .collect(),
        tool_call_id: msg.tool_call_id.clone(),
    }
}

pub fn to_model_message(msg: HygieneMessage, images: Vec<ImageAttachment>) -> ModelMessage {
    ModelMessage {
        role: model_role(msg.role),
        content: msg.content,
        images,
        tool_calls: msg
            .tool_calls
            .into_iter()
            .map(|tc| ToolCall {
                call_id: tc.call_id,
                name: tc.name,
                arguments: tc.arguments,
            })
            .collect(),
        tool_call_id: msg.tool_call_id,
    }
}

pub fn sanitize_pairing_with_policy_wasm(
    policy: &HygienePolicyTable,
    messages: &mut Vec<ModelMessage>,
    drop_call_ids: &[String],
) -> Result<(usize, usize, usize), WasmChipError> {
    let table_bytes =
        serde_json::to_vec(policy).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    sanitize_pairing_inner(&table_bytes, messages, drop_call_ids)
}

/// Repairs 1:1 tool-call/result pairing (and optionally strips `drop_call_ids`) via
/// `inference-hygiene-chip@0.1.0`, while preserving attached `User` images in exact order.
pub fn sanitize_pairing_wasm(
    messages: &mut Vec<ModelMessage>,
    drop_call_ids: &[String],
) -> Result<(usize, usize, usize), WasmChipError> {
    sanitize_pairing_inner(default_pairing_policy_bytes(), messages, drop_call_ids)
}

fn run_sanitize_pairing_raw(
    table_bytes: &[u8],
    messages: &[ModelMessage],
    drop_call_ids: &[String],
    topology_only: bool,
) -> Result<Option<SanitizePairingOutput>, WasmChipError> {
    let has_tool_traffic = !drop_call_ids.is_empty()
        || messages
            .iter()
            .any(|m| m.role == MessageRole::Tool || !m.tool_calls.is_empty());
    if !has_tool_traffic {
        return Ok(None);
    }

    static EMPTY_ARGS: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
    let empty_args = EMPTY_ARGS.get_or_init(BTreeMap::new);

    let hygiene_msgs: Vec<HygieneMessageRef<'_>> = messages
        .iter()
        .map(|msg| HygieneMessageRef {
            role: hygiene_role(msg.role),
            content: if topology_only { "" } else { &msg.content },
            tool_calls: msg
                .tool_calls
                .iter()
                .map(|tc| HygieneToolCallRef {
                    call_id: &tc.call_id,
                    name: &tc.name,
                    arguments: if topology_only {
                        empty_args
                    } else {
                        &tc.arguments
                    },
                })
                .collect(),
            tool_call_id: msg.tool_call_id.as_deref(),
        })
        .collect();

    let req = HygieneSanitizeRequestRef {
        op: "sanitize_pairing",
        messages: hygiene_msgs,
        drop_call_ids,
    };
    let input_bytes = serde_json::to_vec(&req).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    let out_bytes = HYGIENE_CHIP_HOST.eval_bytes(table_bytes, &input_bytes)?;
    let out: SanitizePairingOutput =
        serde_json::from_slice(&out_bytes).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    Ok(Some(out))
}

fn rebuild_repaired_messages(
    original: &[ModelMessage],
    out: SanitizePairingOutput,
) -> (Vec<ModelMessage>, usize, usize, usize) {
    let mut user_images: VecDeque<Vec<ImageAttachment>> = original
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.images.clone())
        .collect();
    let mut repaired = Vec::with_capacity(out.messages.len());
    for hm in out.messages {
        let imgs = if hm.role == HygieneRole::User {
            user_images.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        };
        repaired.push(to_model_message(hm, imgs));
    }
    (
        repaired,
        out.synthesized_pairs,
        out.dropped_orphans,
        out.dropped_failed,
    )
}

/// Zero-copy-when-clean 1:1 tool-call/result pairing check and repair via
/// `inference-hygiene-chip@0.1.0`, preserving attached `User` images in exact order.
pub fn sanitize_pairing_cow<'a>(
    messages: &'a [ModelMessage],
) -> Result<Cow<'a, [ModelMessage]>, WasmChipError> {
    let policy_bytes = default_pairing_policy_bytes();
    let Some(probe) = run_sanitize_pairing_raw(policy_bytes, messages, &[], true)? else {
        return Ok(Cow::Borrowed(messages));
    };
    if probe.synthesized_pairs == 0 && probe.dropped_orphans == 0 && probe.dropped_failed == 0 {
        return Ok(Cow::Borrowed(messages));
    }
    let out = run_sanitize_pairing_raw(policy_bytes, messages, &[], false)?
        .expect("tool traffic was present in probe");
    let (repaired, _, _, _) = rebuild_repaired_messages(messages, out);
    Ok(Cow::Owned(repaired))
}

fn sanitize_pairing_inner(
    table_bytes: &[u8],
    messages: &mut Vec<ModelMessage>,
    drop_call_ids: &[String],
) -> Result<(usize, usize, usize), WasmChipError> {
    let Some(out) = run_sanitize_pairing_raw(table_bytes, messages, drop_call_ids, false)? else {
        return Ok((0, 0, 0));
    };
    if out.synthesized_pairs == 0 && out.dropped_orphans == 0 && out.dropped_failed == 0 {
        return Ok((0, 0, 0));
    }
    let (repaired, syn, dropped, dropped_failed) = rebuild_repaired_messages(messages, out);
    *messages = repaired;
    Ok((syn, dropped, dropped_failed))
}

pub fn has_unpaired_tool_calls_wasm(messages: &[ModelMessage]) -> Result<bool, WasmChipError> {
    if !messages
        .iter()
        .any(|m| m.role == MessageRole::Tool || !m.tool_calls.is_empty())
    {
        return Ok(false);
    }
    let mut probe = messages.to_vec();
    let (synthesized, dropped, _) = sanitize_pairing_wasm(&mut probe, &[])?;
    Ok(synthesized > 0 || dropped > 0)
}

pub fn reduce_tool_batch_with_policy_wasm(
    policy: &HygienePolicyTable,
    items: Vec<ToolBatchItem>,
    prev_failed_tool: Option<String>,
    prev_consecutive_failures: u8,
) -> Result<ReduceToolBatchOutput, WasmChipError> {
    let req = HygieneRequest {
        op: "reduce_tool_batch",
        messages: Vec::new(),
        drop_call_ids: Vec::new(),
        items,
        prev_failed_tool,
        prev_consecutive_failures,
    };
    HYGIENE_CHIP_HOST.eval_json(policy, &req)
}

pub fn reduce_tool_batch_wasm(
    items: Vec<ToolBatchItem>,
    prev_failed_tool: Option<String>,
    prev_consecutive_failures: u8,
    max_tool_chars: usize,
    spin_failure_threshold: u8,
) -> Result<ReduceToolBatchOutput, WasmChipError> {
    let cached = if max_tool_chars == 24_000 && spin_failure_threshold == 0 {
        Some(default_pairing_policy_bytes())
    } else if max_tool_chars == 24_000
        && spin_failure_threshold == crate::fsm::MAX_CONSECUTIVE_TOOL_FAILURES
    {
        Some(default_tool_batch_policy_bytes())
    } else {
        None
    };
    if let Some(policy_bytes) = cached {
        let req = HygieneRequest {
            op: "reduce_tool_batch",
            messages: Vec::new(),
            drop_call_ids: Vec::new(),
            items,
            prev_failed_tool,
            prev_consecutive_failures,
        };
        let input_bytes =
            serde_json::to_vec(&req).map_err(|e| WasmChipError::Codec(e.to_string()))?;
        let out_bytes = HYGIENE_CHIP_HOST.eval_bytes(policy_bytes, &input_bytes)?;
        return serde_json::from_slice(&out_bytes).map_err(|e| WasmChipError::Codec(e.to_string()));
    }
    let policy = ha_hygiene_policy(max_tool_chars, spin_failure_threshold);
    reduce_tool_batch_with_policy_wasm(&policy, items, prev_failed_tool, prev_consecutive_failures)
}

pub fn prune_tool_result_wasm(
    tool_name: &str,
    ok: bool,
    duration_ms: u128,
    output: &str,
    max_chars: usize,
    spill_path: Option<&str>,
) -> Result<String, WasmChipError> {
    let mut reduced = reduce_tool_batch_wasm(
        vec![ToolBatchItem {
            index: 0,
            call_id: "prune".to_string(),
            name: tool_name.to_string(),
            ok,
            output: output.to_string(),
            duration_ms,
            spill_path: spill_path.map(str::to_string),
        }],
        None,
        0,
        max_chars,
        0,
    )?;
    Ok(reduced
        .paired_messages
        .pop()
        .map(|m| m.content)
        .unwrap_or_default())
}

/// Excerpts long live-turn work messages (`Tool` / `Assistant`) strictly through
/// `inference-hygiene-chip@0.1.0` with equal head/tail split (50%).
pub fn excerpt_text_wasm(text: &str, max_chars: usize) -> Result<String, WasmChipError> {
    let policy = HygienePolicyTable {
        missing_tool_note_template: HA_MISSING_TOOL_NOTE_TEMPLATE.to_string(),
        head_percent: 50,
        max_tool_chars: max_chars,
        omit_notice_template: "\n[…中间内容省略…]\n".to_string(),
        spill_notice_template: String::new(),
        spin_failure_threshold: 0,
        spin_reason_template: HA_SPIN_REASON_TEMPLATE.to_string(),
    };
    let mut reduced = reduce_tool_batch_with_policy_wasm(
        &policy,
        vec![ToolBatchItem {
            index: 0,
            call_id: "excerpt".to_string(),
            name: "excerpt".to_string(),
            ok: true,
            output: text.to_string(),
            duration_ms: 0,
            spill_path: None,
        }],
        None,
        0,
    )?;
    let full = reduced
        .paired_messages
        .pop()
        .map(|m| m.content)
        .unwrap_or_default();
    Ok(full
        .strip_prefix("[tool=excerpt ok=true duration=0ms]\n")
        .unwrap_or(&full)
        .to_string())
}
