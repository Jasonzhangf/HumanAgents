//! Typed HumanAgent zero-copy bridge over native `inference-budget-chip@0.1.0`.

use super::native_budget;
use super::runtime::{map_error_code, SealedChipHost, WasmChipError};
use ha_types::{ModelEndpointConfig, ModelMessage, ProviderProtocol, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const BUDGET_CHIP_ID: &str = "inference-budget-chip";
pub const BUDGET_CHIP_VERSION: &str = "0.1.0";

pub static BUDGET_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(BUDGET_CHIP_ID, BUDGET_CHIP_VERSION);

fn default_output_reserve() -> usize {
    4096
}
fn default_keep_recent() -> usize {
    20
}
fn default_per_message_overhead() -> usize {
    16
}
fn default_image_tokens() -> usize {
    2048
}
fn default_reject_code() -> String {
    "context.budget".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetPolicyTable {
    pub window_tokens: usize,
    pub threshold_percent: usize,
    #[serde(default = "default_output_reserve")]
    pub output_reserve_tokens: usize,
    #[serde(default)]
    pub thinking_reserve_tokens: usize,
    #[serde(default)]
    pub rotation_interval_steps: usize,
    #[serde(default = "default_keep_recent")]
    pub keep_recent_steps: usize,
    #[serde(default = "default_per_message_overhead")]
    pub per_message_overhead: usize,
    #[serde(default = "default_image_tokens")]
    pub image_tokens: usize,
    #[serde(default = "default_reject_code")]
    pub reject_code: String,
    #[serde(default)]
    pub reject_prefix: Option<String>,
    #[serde(default)]
    pub fail_closed_on_reject: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetStage {
    Live,
    Folded,
    Auxiliary,
    Final,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetAction {
    Send,
    Fold,
    RotateCheckpoint,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationReason {
    ContextThresholdExceeded,
    PeriodicStepInterval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotationDecision {
    NormalStep,
    SummaryCheckpoint(RotationReason),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct TokenCursor {
    #[serde(default)]
    pub scanned_len: usize,
    #[serde(default)]
    pub running_tokens: usize,
    #[serde(default)]
    pub frozen_tokens: usize,
    #[serde(default)]
    pub frozen_scanned_len: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetToolCallRef<'a> {
    pub call_id: &'a str,
    pub name: &'a str,
    pub arguments: &'a BTreeMap<String, Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetMessageRef<'a> {
    pub role: &'static str,
    pub content: &'a str,
    pub image_count: usize,
    pub tool_calls: Vec<BudgetToolCallRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<&'a str>,
}

impl<'a> BudgetMessageRef<'a> {
    pub const fn text(role: &'static str, content: &'a str) -> Self {
        Self {
            role,
            content,
            image_count: 0,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetToolSchemaRef<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub parameters: &'a Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetEvalInputRef<'a> {
    pub stage: BudgetStage,
    pub cursor: TokenCursor,
    pub force_rescan: bool,
    pub frozen_len: usize,
    pub steps_since_checkpoint: usize,
    pub new_fold_boundary: usize,
    pub tools_tokens: Option<usize>,
    pub tools: Vec<BudgetToolSchemaRef<'a>>,
    pub messages: Vec<BudgetMessageRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transient_prompt: Option<BudgetMessageRef<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    Send,
    FoldHistory,
    RotateCheckpoint,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetStepPlan {
    pub action: PlanAction,
    pub estimated_tokens: usize,
    pub trigger: usize,
    pub limit: usize,
    pub next_cursor: TokenCursor,
    #[serde(default)]
    pub new_boundary: Option<usize>,
    #[serde(default)]
    pub retain_from_idx: Option<usize>,
    #[serde(default)]
    pub reason: Option<RotationReason>,
    #[serde(default)]
    pub reject_code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

type ThinkingBudgetSelector = fn(&ha_types::ContextTunables) -> Option<usize>;

const ANTHROPIC_THINKING_BUDGET_SELECTORS: &[(&str, ThinkingBudgetSelector)] = &[
    ("off", |_| None),
    ("none", |_| None),
    ("disabled", |_| None),
    ("minimal", |t| Some(t.thinking_budget_low.min(1_024))),
    ("low", |t| Some(t.thinking_budget_low)),
    ("medium", |t| Some(t.thinking_budget_medium)),
    ("med", |t| Some(t.thinking_budget_medium)),
    ("high", |t| Some(t.thinking_budget_high)),
    ("max", |t| Some(t.thinking_budget_max)),
    ("xhigh", |t| Some(t.thinking_budget_max)),
];

pub(crate) const ANTHROPIC_THINKING_BUDGET_RULES: &[(&str, Option<u64>)] = &[
    ("off", None),
    ("none", None),
    ("disabled", None),
    ("minimal", Some(1024)),
    ("low", Some(2048)),
    ("medium", Some(8192)),
    ("med", Some(8192)),
    ("high", Some(16384)),
    ("max", Some(32768)),
    ("xhigh", Some(32768)),
];

/// HumanAgent cold thinking token reserve table for Anthropic Claude models using `ContextTunables`.
pub fn ha_thinking_reserve_tokens_with_tunables(
    endpoint: &ModelEndpointConfig,
    tunables: &ha_types::ContextTunables,
) -> usize {
    if endpoint.protocol != ProviderProtocol::Anthropic
        || !endpoint.model.to_ascii_lowercase().contains("claude")
    {
        return 0;
    }
    let Some(effort) = endpoint.reasoning_effort.as_deref() else {
        return 0;
    };
    let trimmed = effort.trim();
    appsdk_table_engine::find_rule(ANTHROPIC_THINKING_BUDGET_SELECTORS, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .flatten()
    .and_then(|r| (r.1)(tunables))
    .unwrap_or(0)
}

/// HumanAgent cold thinking token reserve table for Anthropic Claude models.
pub fn ha_thinking_reserve_tokens(endpoint: &ModelEndpointConfig) -> usize {
    ha_thinking_reserve_tokens_with_tunables(endpoint, &ha_types::ContextTunables::default())
}

pub fn ha_budget_policy_with_reserve(
    window_tokens: usize,
    threshold_percent: usize,
    thinking_reserve_tokens: usize,
    rotation_interval_steps: usize,
    keep_recent_steps: usize,
    fail_closed_on_reject: bool,
    output_reserve_tokens: usize,
) -> BudgetPolicyTable {
    BudgetPolicyTable {
        window_tokens: window_tokens.max(1),
        threshold_percent: threshold_percent.clamp(50, 95),
        output_reserve_tokens,
        thinking_reserve_tokens,
        rotation_interval_steps,
        keep_recent_steps,
        per_message_overhead: 16,
        image_tokens: 2048,
        reject_code: "context.budget".to_string(),
        reject_prefix: None,
        fail_closed_on_reject,
    }
}

pub fn ha_budget_policy(
    window_tokens: usize,
    threshold_percent: usize,
    thinking_reserve_tokens: usize,
    rotation_interval_steps: usize,
    keep_recent_steps: usize,
    fail_closed_on_reject: bool,
) -> BudgetPolicyTable {
    ha_budget_policy_with_reserve(
        window_tokens,
        threshold_percent,
        thinking_reserve_tokens,
        rotation_interval_steps,
        keep_recent_steps,
        fail_closed_on_reject,
        default_output_reserve(),
    )
}

pub fn model_message_to_budget_ref(msg: &ModelMessage) -> BudgetMessageRef<'_> {
    BudgetMessageRef {
        role: native_budget::role_str(msg.role),
        content: &msg.content,
        image_count: msg.images.len(),
        tool_calls: msg
            .tool_calls
            .iter()
            .map(|tc| BudgetToolCallRef {
                call_id: &tc.call_id,
                name: &tc.name,
                arguments: &tc.arguments,
            })
            .collect(),
        tool_call_id: msg.tool_call_id.as_deref(),
    }
}

pub fn eval_budget_wasm(
    policy: &BudgetPolicyTable,
    input: &BudgetEvalInputRef<'_>,
) -> Result<BudgetStepPlan, WasmChipError> {
    native_budget::evaluate_budget_ref(policy, input).map_err(map_error_code)
}

pub fn estimate_text_tokens_wasm(text: &str) -> Result<usize, WasmChipError> {
    Ok(native_budget::estimate_text_tokens(text))
}

pub fn estimate_tools_tokens_wasm(tools: &[ToolDefinition]) -> Result<usize, WasmChipError> {
    Ok(native_budget::estimate_tools_tokens_direct(tools))
}

pub fn estimate_messages_tokens_wasm(
    tools_tokens: usize,
    messages: &[ModelMessage],
    prompt: Option<&ModelMessage>,
) -> Result<usize, WasmChipError> {
    Ok(native_budget::estimate_messages_tokens_direct(
        tools_tokens,
        messages,
        prompt,
    ))
}

pub fn compute_budget_bounds_wasm(policy: &BudgetPolicyTable) -> Result<(usize, usize), WasmChipError> {
    native_budget::compute_bounds(policy).map_err(map_error_code)
}
