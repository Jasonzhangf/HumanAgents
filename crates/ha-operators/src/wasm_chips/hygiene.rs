//! Typed HumanAgent zero-copy bridge over native `inference-hygiene-chip@0.1.0`.

use super::native_hygiene;
use super::runtime::{map_error_code, ChipWireRole, SealedChipHost, WasmChipError};
use ha_types::{ImageAttachment, MessageRole, ModelMessage, ToolCall};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};

pub const HYGIENE_CHIP_ID: &str = "inference-hygiene-chip";
pub const HYGIENE_CHIP_VERSION: &str = "0.1.0";

pub static HYGIENE_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(HYGIENE_CHIP_ID, HYGIENE_CHIP_VERSION);

fn default_missing_tool_note() -> String {
    "[tool={name} ok=false] skipped or interrupted before tool output was recorded".to_string()
}
fn default_head_percent() -> usize {
    40
}
fn default_max_tool_chars() -> usize {
    24_000
}
fn default_omit_notice() -> String {
    "\n\n... [omitted {omitted} chars{spill}] ...\n\n".to_string()
}
fn default_spill_notice() -> String {
    "; saved at: {path}".to_string()
}
fn default_spin_reason() -> String {
    "tool `{tool}` failed {count} consecutive times; runaway spin breaker tripped".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct HygienePolicyTable {
    #[serde(default = "default_missing_tool_note")]
    pub missing_tool_note_template: String,
    #[serde(default = "default_head_percent")]
    pub head_percent: usize,
    #[serde(default = "default_max_tool_chars")]
    pub max_tool_chars: usize,
    #[serde(default = "default_omit_notice")]
    pub omit_notice_template: String,
    #[serde(default = "default_spill_notice")]
    pub spill_notice_template: String,
    #[serde(default)]
    pub spin_failure_threshold: u8,
    #[serde(default = "default_spin_reason")]
    pub spin_reason_template: String,
}

pub type HygieneRole = ChipWireRole;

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
pub const HA_SPILL_NOTICE_TEMPLATE: &str =
    "; 完整输出已落盘: {path}（优先用 code.op 或 read_file 按行局部读取；阶段结论落定后可调 checkpoint.op(action=\"save\") 清场）";
pub const HA_SPIN_REASON_TEMPLATE: &str =
    "工具 {tool} 已连续失败 {count} 次。请停止重复相同调用：若当前路线走不通请调 checkpoint.op(action=\"load\", ...) 回退主干，核对参数与报错后重试，或调用 turn.end(outcome=\"failed\", ...) 报告阻塞原因交回责任人。";

/// HumanAgent cold hygiene policy table passed to native `inference-hygiene-chip@0.1.0`.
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

fn hygiene_role(role: MessageRole) -> HygieneRole {
    role.into()
}

fn model_role(role: HygieneRole) -> MessageRole {
    role.into()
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

fn to_hygiene_messages(messages: &[ModelMessage]) -> Vec<HygieneMessage> {
    messages
        .iter()
        .map(|msg| HygieneMessage {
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
        })
        .collect()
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

/// Repairs 1:1 tool-call/result pairing (and optionally strips `drop_call_ids`) via
/// native `inference-hygiene-chip@0.1.0`, while preserving attached `User` images in exact order.
pub fn sanitize_pairing_wasm(
    messages: &mut Vec<ModelMessage>,
    drop_call_ids: &[String],
) -> Result<(usize, usize, usize), WasmChipError> {
    if drop_call_ids.is_empty() && !native_hygiene::has_unpaired_model_messages(messages) {
        return Ok((0, 0, 0));
    }
    let policy = ha_hygiene_policy(24_000, 0);
    let out = native_hygiene::sanitize_pairing_direct(
        &policy,
        to_hygiene_messages(messages),
        drop_call_ids,
    )
    .map_err(map_error_code)?;
    if out.synthesized_pairs == 0 && out.dropped_orphans == 0 && out.dropped_failed == 0 {
        return Ok((0, 0, 0));
    }
    let (repaired, syn, dropped, dropped_failed) = rebuild_repaired_messages(messages, out);
    *messages = repaired;
    Ok((syn, dropped, dropped_failed))
}

/// Zero-copy-when-clean 1:1 tool-call/result pairing check and repair via
/// native `inference-hygiene-chip@0.1.0`, preserving attached `User` images in exact order.
pub fn sanitize_pairing_cow<'a>(
    messages: &'a [ModelMessage],
) -> Result<Cow<'a, [ModelMessage]>, WasmChipError> {
    if !native_hygiene::has_unpaired_model_messages(messages) {
        return Ok(Cow::Borrowed(messages));
    }
    let policy = ha_hygiene_policy(24_000, 0);
    let out =
        native_hygiene::sanitize_pairing_direct(&policy, to_hygiene_messages(messages), &[])
            .map_err(map_error_code)?;
    if out.synthesized_pairs == 0 && out.dropped_orphans == 0 && out.dropped_failed == 0 {
        return Ok(Cow::Borrowed(messages));
    }
    let (repaired, _, _, _) = rebuild_repaired_messages(messages, out);
    Ok(Cow::Owned(repaired))
}

pub fn reduce_tool_batch_with_policy_wasm(
    policy: &HygienePolicyTable,
    items: Vec<ToolBatchItem>,
    prev_failed_tool: Option<String>,
    prev_consecutive_failures: u8,
) -> Result<ReduceToolBatchOutput, WasmChipError> {
    native_hygiene::reduce_tool_batch_direct(
        policy,
        items,
        prev_failed_tool,
        prev_consecutive_failures,
    )
    .map_err(map_error_code)
}

pub fn reduce_tool_batch_wasm(
    items: Vec<ToolBatchItem>,
    prev_failed_tool: Option<String>,
    prev_consecutive_failures: u8,
    max_tool_chars: usize,
    spin_failure_threshold: u8,
) -> Result<ReduceToolBatchOutput, WasmChipError> {
    let policy = ha_hygiene_policy(max_tool_chars, spin_failure_threshold);
    reduce_tool_batch_with_policy_wasm(&policy, items, prev_failed_tool, prev_consecutive_failures)
}

/// Excerpts long live-turn work messages (`Tool` / `Assistant`) strictly through
/// native `inference-hygiene-chip@0.1.0` with equal head/tail split (50%).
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
